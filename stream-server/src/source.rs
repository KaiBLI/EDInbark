//! EDI sources: one TCP connection and `DabSource` per EDI host:port, shared by
//! all clients. Started on first use, stopped when unused for `idle_timeout`.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use bytes::Bytes;
use serde::Serialize;
use tokio::io::AsyncReadExt;
use tokio::net::TcpStream;
use tokio::sync::{broadcast, mpsc};
use tokio::task::JoinHandle;

use shared::dab::bus::{scoped_events, DabEvent};
use shared::dab::msc::AudioResult;
use shared::dab::{DabSource, Ensemble, SourceStats};
use shared::edi_frame_extractor::EdiFrameExtractor;

use crate::audio::{self, EncoderConfig, Streams};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const RECONNECT_DELAY: Duration = Duration::from_secs(3);
const STATS_INTERVAL: Duration = Duration::from_secs(1);
const EVENTS_CAPACITY: usize = 128;
/// audio results of all subchannels: roughly 2s for a full ensemble
const AUDIO_CAPACITY: usize = 256;

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum Status {
    Connecting,
    Connected,
    Disconnected { reason: String },
}

/// Dynamic Label, `scid` is the subchannel ID
#[derive(Debug, Clone, Serialize)]
pub struct DlInfo {
    pub scid: u8,
    pub label: String,
    pub dl_plus: serde_json::Value,
}

/// Slideshow image metadata, the image itself is served separately
#[derive(Debug, Clone, Serialize)]
pub struct SlsInfo {
    pub scid: u8,
    pub mimetype: String,
    pub md5: String,
    pub len: usize,
}

#[derive(Debug, Clone)]
pub enum SourceEvent {
    Status(Status),
    Ensemble(Arc<Ensemble>),
    Dl(Arc<DlInfo>),
    Sls(Arc<SlsInfo>),
    Stats(Arc<SourceStats>),
}

/// Latest state, sent to clients when they connect
#[derive(Default)]
pub struct SourceState {
    pub status: Option<Status>,
    pub ensemble: Option<Arc<Ensemble>>,
    pub stats: Option<Arc<SourceStats>>,
    /// by subchannel ID
    pub dl: HashMap<u8, Arc<DlInfo>>,
    /// by subchannel ID
    pub sls: HashMap<u8, (Arc<SlsInfo>, Bytes)>,
}

impl SourceState {
    /// Current state as events. With `scid` DL / SLS of that subchannel only
    pub fn snapshot(&self, scid: Option<u8>) -> Vec<SourceEvent> {
        let wanted = |s: u8| match scid {
            Some(scid) => scid == s,
            None => true,
        };

        let mut events = Vec::new();
        if let Some(status) = &self.status {
            events.push(SourceEvent::Status(status.clone()));
        }
        if let Some(ensemble) = &self.ensemble {
            events.push(SourceEvent::Ensemble(ensemble.clone()));
        }
        if let Some(stats) = &self.stats {
            events.push(SourceEvent::Stats(stats.clone()));
        }
        for (s, dl) in &self.dl {
            if wanted(*s) {
                events.push(SourceEvent::Dl(dl.clone()));
            }
        }
        for (s, (sls, _)) in &self.sls {
            if wanted(*s) {
                events.push(SourceEvent::Sls(sls.clone()));
            }
        }
        events
    }
}

pub struct Source {
    host: String,
    port: u16,
    events: broadcast::Sender<SourceEvent>,
    audio: broadcast::Sender<Arc<AudioResult>>,
    state: Mutex<SourceState>,
    streams: Streams,
    last_used: Mutex<Instant>,
    task: Mutex<Option<JoinHandle<()>>>,
}

impl Source {
    fn new(host: &str, port: u16) -> Arc<Self> {
        let (events, _) = broadcast::channel(EVENTS_CAPACITY);
        let (audio, _) = broadcast::channel(AUDIO_CAPACITY);

        Arc::new(Self {
            host: host.to_string(),
            port,
            events,
            audio,
            state: Mutex::new(SourceState::default()),
            streams: Streams::default(),
            last_used: Mutex::new(Instant::now()),
            task: Mutex::new(None),
        })
    }

    pub fn subscribe(&self) -> broadcast::Receiver<SourceEvent> {
        self.touch();
        self.events.subscribe()
    }

    /// AAC (ADTS) stream of subchannel `scid`
    pub fn audio_stream(&self, scid: u8, cfg: &EncoderConfig) -> broadcast::Receiver<Bytes> {
        self.touch();
        audio::subscribe(&self.streams, scid, || self.audio.subscribe(), cfg)
    }

    pub fn with_state<R>(&self, f: impl FnOnce(&SourceState) -> R) -> R {
        f(&self.state.lock().unwrap())
    }

    /// Waits until `f` returns a value, at most `timeout`
    pub async fn wait_for<T, F>(&self, timeout: Duration, f: F) -> Option<T>
    where
        T: Send,
        F: Fn(&SourceState) -> Option<T> + Send,
    {
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(v) = self.with_state(&f) {
                return Some(v);
            }
            if Instant::now() >= deadline {
                return None;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    fn touch(&self) {
        *self.last_used.lock().unwrap() = Instant::now();
    }

    fn idle_for(&self) -> Duration {
        self.last_used.lock().unwrap().elapsed()
    }

    fn in_use(&self) -> bool {
        self.events.receiver_count() > 0 || audio::has_listeners(&self.streams)
    }

    fn stop(&self) {
        if let Some(task) = self.task.lock().unwrap().take() {
            task.abort();
        }
    }

    fn set_status(&self, status: Status) {
        self.state.lock().unwrap().status = Some(status.clone());
        let _ = self.events.send(SourceEvent::Status(status));
    }

    /// Connects, and reconnects, until stopped
    async fn run(self: Arc<Self>) {
        let addr = format!("{}:{}", self.host, self.port);
        loop {
            self.set_status(Status::Connecting);

            let reason = match self.receive(&addr).await {
                Ok(()) => "connection closed by peer".to_string(),
                Err(e) => e.to_string(),
            };

            tracing::warn!(
                "{}: {} - reconnecting in {}s",
                addr,
                reason,
                RECONNECT_DELAY.as_secs()
            );
            self.set_status(Status::Disconnected { reason });

            tokio::time::sleep(RECONNECT_DELAY).await;
        }
    }

    async fn receive(&self, addr: &str) -> anyhow::Result<()> {
        let mut stream = tokio::time::timeout(CONNECT_TIMEOUT, TcpStream::connect(addr))
            .await
            .map_err(|_| anyhow::anyhow!("timeout connecting"))??;

        tracing::info!("{}: connected", addr);
        self.set_status(Status::Connected);

        // fresh decoder state for every connection
        let mut dab = DabSource::new(None, None, None);
        dab.set_extract_pad_all(true);

        // events of this source only (the shared bus is global otherwise)
        let (bus_tx, mut bus_rx) = mpsc::unbounded_channel::<DabEvent>();

        let mut extractor = EdiFrameExtractor::new();
        let mut filled = 0;

        let mut stats_interval = tokio::time::interval(STATS_INTERVAL);

        loop {
            tokio::select! {
                n = stream.read(&mut extractor.frame.data[filled..]) => {
                    let n = n?;
                    if n == 0 {
                        return Ok(());
                    }
                    filled += n;
                    if filled < extractor.frame.data.len() {
                        continue;
                    }
                    match extractor.frame.find_sync_magic() {
                        Some(0) => {
                            if extractor.frame.check_completed() {
                                scoped_events(bus_tx.clone(), dab.feed(&extractor.frame.data)).await;
                                extractor.frame.reset();
                                filled = 0;

                                while let Ok(event) = bus_rx.try_recv() {
                                    self.handle_event(event);
                                }
                            }
                        }
                        Some(offset) => {
                            extractor.frame.data.copy_within(offset.., 0);
                            filled -= offset;
                        }
                        None => {
                            // no sync: keep the last byte, it may be the "A" of "AF"
                            let len = extractor.frame.data.len();
                            extractor.frame.data.copy_within(len - 1.., 0);
                            filled = 1;
                        }
                    }
                }

                _ = stats_interval.tick() => {
                    let stats = Arc::new(dab.stats());
                    self.state.lock().unwrap().stats = Some(stats.clone());
                    let _ = self.events.send(SourceEvent::Stats(stats));
                }
            }
        }
    }

    fn handle_event(&self, event: DabEvent) {
        match event {
            DabEvent::EnsembleUpdated(ensemble) => {
                let ensemble = Arc::new(ensemble);
                self.state.lock().unwrap().ensemble = Some(ensemble.clone());
                let _ = self.events.send(SourceEvent::Ensemble(ensemble));
            }

            DabEvent::AudioFramesExtracted(result) => {
                // only decoded while someone listens
                if self.audio.receiver_count() > 0 {
                    let _ = self.audio.send(Arc::new(result));
                }
            }

            DabEvent::DlObjectReceived(dl) => {
                let info = Arc::new(DlInfo {
                    scid: dl.scid,
                    label: dl.decode_label(),
                    dl_plus: serde_json::to_value(dl.get_dl_plus()).unwrap_or_default(),
                });

                {
                    let mut state = self.state.lock().unwrap();
                    // DL is repeated on air: forward changes only
                    if state.dl.get(&info.scid).is_some_and(|d| d.label == info.label) {
                        return;
                    }
                    state.dl.insert(info.scid, info.clone());
                }
                let _ = self.events.send(SourceEvent::Dl(info));
            }

            DabEvent::MotImageReceived(mut mot) => {
                let info = Arc::new(SlsInfo {
                    scid: mot.scid,
                    mimetype: mot.mimetype.clone(),
                    md5: mot.md5.iter().map(|b| format!("{:02x}", b)).collect(),
                    len: mot.data.len(),
                });
                let data = Bytes::from(std::mem::take(&mut mot.data));

                {
                    let mut state = self.state.lock().unwrap();
                    if state.sls.get(&info.scid).is_some_and(|(s, _)| s.md5 == info.md5) {
                        return;
                    }
                    state.sls.insert(info.scid, (info.clone(), data));
                }
                let _ = self.events.send(SourceEvent::Sls(info));
            }

            // sent once per second instead, see `STATS_INTERVAL`
            DabEvent::DabStatsUpdated(_) => {}
        }
    }
}

#[derive(Clone)]
pub struct SourceManager {
    sources: Arc<Mutex<HashMap<String, Arc<Source>>>>,
    idle_timeout: Duration,
}

impl SourceManager {
    pub fn new(idle_timeout: Duration) -> Self {
        Self {
            sources: Arc::default(),
            idle_timeout,
        }
    }

    /// The source for host:port, connected on first use
    pub fn get(&self, host: &str, port: u16) -> Arc<Source> {
        let key = format!("{}:{}", host, port);
        let mut sources = self.sources.lock().unwrap();

        if let Some(source) = sources.get(&key) {
            source.touch();
            return source.clone();
        }

        tracing::info!("{}: starting source", key);

        let source = Source::new(host, port);
        let task = tokio::spawn(source.clone().run());
        *source.task.lock().unwrap() = Some(task);
        sources.insert(key, source.clone());

        source
    }

    /// Stops sources without clients
    pub async fn reaper(self) {
        let mut interval = tokio::time::interval(Duration::from_secs(5));
        loop {
            interval.tick().await;
            {
                let mut sources = self.sources.lock().unwrap();
                sources.retain(|key, source| {
                    if source.in_use() {
                        source.touch();
                        return true;
                    }
                    if source.idle_for() < self.idle_timeout {
                        return true;
                    }
                    tracing::info!(
                        "{}: no clients for {}s - stopping source",
                        key,
                        self.idle_timeout.as_secs()
                    );
                    source.stop();
                    false
                });
            }
        }
    }
}
