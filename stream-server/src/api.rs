//! HTTP API, see README.md

use std::convert::Infallible;
use std::sync::Arc;
use std::time::Duration;

use axum::{
    body::Body,
    extract::{Path, State},
    http::{header, StatusCode},
    response::{
        sse::{Event, KeepAlive, Sse},
        IntoResponse, Response,
    },
    routing::get,
    Json, Router,
};
use bytes::Bytes;
use futures::{stream, Stream, StreamExt};
use shared::dab::Ensemble;
use tokio::sync::broadcast::{self, error::RecvError};

use crate::source::{Source, SourceEvent, SourceManager};
use crate::Config;

/// how long a request waits for a (new) source to deliver the ensemble
const ENSEMBLE_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Clone)]
pub struct AppState {
    pub config: Arc<Config>,
    pub sources: SourceManager,
}

pub fn router(state: AppState) -> Router {
    let source = "/api/v1/sources/{host}/{port}";
    let service = "/api/v1/sources/{host}/{port}/services/{sid}";

    Router::new()
        .route("/api/v1/health", get(|| async { "ok" }))
        .route(&format!("{source}/ensemble"), get(ensemble))
        .route(&format!("{source}/events"), get(source_events))
        .route(&format!("{service}/events"), get(service_events))
        .route(&format!("{service}/sls"), get(sls))
        .route(&format!("{service}/stream.aac"), get(stream_aac))
        .with_state(state)
}

pub struct ApiError(StatusCode, String);

impl ApiError {
    fn new(status: StatusCode, message: impl Into<String>) -> Self {
        Self(status, message.into())
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.0, Json(serde_json::json!({ "error": self.1 }))).into_response()
    }
}

fn source(state: &AppState, host: &str, port: u16) -> Result<Arc<Source>, ApiError> {
    if !state.config.is_allowed(host) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            format!("EDI host not allowed: {}", host),
        ));
    }
    Ok(state.sources.get(host, port))
}

/// Service ID: decimal, or hex with 0x prefix
fn parse_sid(s: &str) -> Result<u16, ApiError> {
    let parsed = match s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
        Some(hex) => u16::from_str_radix(hex, 16),
        None => s.parse::<u16>(),
    };
    parsed.map_err(|_| ApiError::new(StatusCode::BAD_REQUEST, format!("invalid service id: {}", s)))
}

/// Subchannel carrying the audio of service `sid`: its primary component, or
/// the first audio component if the primary one is not audio
async fn resolve_service(source: &Source, sid: u16) -> Result<u8, ApiError> {
    source
        .wait_for(ENSEMBLE_TIMEOUT, move |state| {
            let ensemble = state.ensemble.as_ref()?;
            let service = ensemble.services.iter().find(|s| s.sid == sid)?;
            service
                .primary_component()
                .filter(|c| c.audio_codec.is_some())
                .or_else(|| service.components.iter().find(|c| c.audio_codec.is_some()))
                .and_then(|c| c.subchannel_id)
        })
        .await
        .ok_or_else(|| {
            ApiError::new(
                StatusCode::NOT_FOUND,
                format!("audio service 0x{:04X} not found in ensemble", sid),
            )
        })
}

fn broadcast_stream<T: Clone + Send + 'static>(
    rx: broadcast::Receiver<T>,
) -> impl Stream<Item = T> + Send + 'static {
    stream::unfold(rx, |mut rx| async move {
        loop {
            match rx.recv().await {
                Ok(v) => return Some((v, rx)),
                Err(RecvError::Lagged(n)) => {
                    tracing::debug!("slow client: {} messages dropped", n);
                }
                Err(RecvError::Closed) => return None,
            }
        }
    })
}

/// GET .../ensemble - waits for the ensemble to be complete (at most ENSEMBLE_TIMEOUT)
async fn ensemble(
    State(state): State<AppState>,
    Path((host, port)): Path<(String, u16)>,
) -> Result<Json<Ensemble>, ApiError> {
    let src = source(&state, &host, port)?;

    let complete = src
        .wait_for(ENSEMBLE_TIMEOUT, |st| {
            st.ensemble.clone().filter(|e| e.complete)
        })
        .await;

    match complete.or_else(|| src.with_state(|st| st.ensemble.clone())) {
        Some(e) => Ok(Json(e.as_ref().clone())),
        None => Err(ApiError::new(
            StatusCode::GATEWAY_TIMEOUT,
            "no ensemble received from the EDI source",
        )),
    }
}

/// GET .../events - SSE: status, ensemble, stats, DL / SLS of all services
async fn source_events(
    State(state): State<AppState>,
    Path((host, port)): Path<(String, u16)>,
) -> Result<Response, ApiError> {
    let src = source(&state, &host, port)?;
    Ok(sse(&src, None).into_response())
}

/// GET .../services/{sid}/events - SSE: like the source events, DL / SLS of this service only
async fn service_events(
    State(state): State<AppState>,
    Path((host, port, sid)): Path<(String, u16, String)>,
) -> Result<Response, ApiError> {
    let sid = parse_sid(&sid)?;
    let src = source(&state, &host, port)?;
    let scid = resolve_service(&src, sid).await?;
    Ok(sse(&src, Some(scid)).into_response())
}

fn sse(src: &Source, scid: Option<u8>) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    // subscribe first: an update between snapshot and subscription is not lost
    let rx = src.subscribe();
    let initial = src.with_state(|st| st.snapshot(scid));

    let events = stream::iter(initial)
        .chain(broadcast_stream(rx))
        .filter_map(move |ev| {
            let event = to_sse(&ev, scid).map(Ok);
            async move { event }
        });

    Sse::new(events).keep_alive(KeepAlive::default())
}

fn to_sse(ev: &SourceEvent, scid: Option<u8>) -> Option<Event> {
    let wanted = |s: u8| match scid {
        Some(scid) => scid == s,
        None => true,
    };

    let event = match ev {
        SourceEvent::Status(s) => Event::default().event("status").json_data(s),
        SourceEvent::Ensemble(e) => Event::default().event("ensemble").json_data(e.as_ref()),
        SourceEvent::Stats(s) => Event::default().event("stats").json_data(s.as_ref()),
        SourceEvent::Dl(d) if wanted(d.scid) => Event::default().event("dl").json_data(d.as_ref()),
        SourceEvent::Sls(s) if wanted(s.scid) => {
            Event::default().event("sls").json_data(s.as_ref())
        }
        _ => return None,
    };

    event.ok()
}

/// GET .../services/{sid}/sls - latest slideshow image
async fn sls(
    State(state): State<AppState>,
    Path((host, port, sid)): Path<(String, u16, String)>,
) -> Result<Response, ApiError> {
    let sid = parse_sid(&sid)?;
    let src = source(&state, &host, port)?;
    let scid = resolve_service(&src, sid).await?;

    match src.with_state(|st| st.sls.get(&scid).cloned()) {
        Some((info, data)) => Ok((
            [
                (header::CONTENT_TYPE, info.mimetype.clone()),
                (header::CACHE_CONTROL, "no-cache".to_string()),
                (header::ETAG, format!("\"{}\"", info.md5)),
            ],
            data,
        )
            .into_response()),
        None => Err(ApiError::new(
            StatusCode::NOT_FOUND,
            "no slideshow image received (yet)",
        )),
    }
}

/// GET .../services/{sid}/stream.aac - live AAC (ADTS) stream
async fn stream_aac(
    State(state): State<AppState>,
    Path((host, port, sid)): Path<(String, u16, String)>,
) -> Result<Response, ApiError> {
    let sid = parse_sid(&sid)?;
    let src = source(&state, &host, port)?;
    let scid = resolve_service(&src, sid).await?;

    tracing::info!("{}:{} 0x{:04X}: new listener", host, port, sid);

    let rx = src.audio_stream(scid, &state.config.encoder);
    let body = Body::from_stream(broadcast_stream(rx).map(Ok::<Bytes, Infallible>));

    Ok((
        [
            (header::CONTENT_TYPE, "audio/aac"),
            (header::CACHE_CONTROL, "no-cache, no-store"),
        ],
        body,
    )
        .into_response())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sid() {
        assert_eq!(parse_sid("19919").ok(), Some(19919));
        assert_eq!(parse_sid("0x4DCF").ok(), Some(0x4DCF));
        assert_eq!(parse_sid("0X4dcf").ok(), Some(0x4DCF));
        assert!(parse_sid("4DCF").is_err());
        assert!(parse_sid("0x1FFFF").is_err());
    }
}
