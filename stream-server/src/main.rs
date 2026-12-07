mod api;
mod audio;
mod source;

use clap::Parser;
use std::sync::Arc;
use std::time::Duration;
use tower_http::cors::{Any, CorsLayer};

use audio::EncoderConfig;
use source::SourceManager;

/// EDInbark stream server: decodes DAB / DAB+ services and serves them as AAC
/// streams plus DL / SLS metadata over HTTP, for clients that cannot decode
/// EDI themselves (e.g. iOS / CarPlay apps)
#[derive(Parser, Debug)]
#[command(version, about, long_about = None)]
struct Args {
    /// Server listening address
    #[arg(long, default_value = "127.0.0.1")]
    host: String,

    /// Server listening port
    #[arg(long, default_value = "9002")]
    port: u16,

    /// EDI host clients may connect the server to (any port), repeat for multiple
    /// hosts. Without --allow any host is allowed: do not expose the server
    /// publicly like that
    #[arg(long = "allow")]
    allow: Vec<String>,

    /// ffmpeg binary, used to encode the AAC streams
    #[arg(long, default_value = "ffmpeg")]
    ffmpeg: String,

    /// AAC stream bitrate, in kbit/s
    #[arg(long, default_value = "128")]
    bitrate: u32,

    /// Seconds an EDI source is kept connected without clients
    #[arg(long = "idle-timeout", default_value = "30")]
    idle_timeout: u64,

    /// Verbose logging
    #[arg(long = "verbose", short = 'v')]
    verbose: bool,
}

pub struct Config {
    pub allow: Vec<String>,
    pub encoder: EncoderConfig,
}

impl Config {
    pub fn is_allowed(&self, host: &str) -> bool {
        self.allow.is_empty() || self.allow.iter().any(|h| h.eq_ignore_ascii_case(host))
    }
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let args = Args::parse();

    let log_level = if args.verbose { "debug" } else { "info" };

    tracing_subscriber::fmt()
        .with_env_filter(log_level)
        .with_target(false)
        .without_time()
        .init();

    if args.allow.is_empty() {
        tracing::warn!("No --allow given: clients can connect the server to any EDI host");
    }

    let config = Arc::new(Config {
        allow: args.allow,
        encoder: EncoderConfig {
            ffmpeg: args.ffmpeg,
            bitrate: args.bitrate,
        },
    });

    let sources = SourceManager::new(Duration::from_secs(args.idle_timeout));
    tokio::spawn(sources.clone().reaper());

    let app = api::router(api::AppState { config, sources }).layer(
        CorsLayer::new()
            .allow_origin(Any)
            .allow_methods(Any)
            .allow_headers(Any),
    );

    let addr = format!("{}:{}", args.host, args.port);
    let listener = tokio::net::TcpListener::bind(&addr).await?;

    tracing::info!("Listening on http://{}/api/v1/", addr);

    axum::serve(listener, app).await?;

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(allow: &[&str]) -> Config {
        Config {
            allow: allow.iter().map(|s| s.to_string()).collect(),
            encoder: EncoderConfig {
                ffmpeg: "ffmpeg".into(),
                bitrate: 128,
            },
        }
    }

    #[test]
    fn allowlist() {
        assert!(config(&[]).is_allowed("anything.example"));

        let c = config(&["10.3.75.10", "Edi.Example"]);
        assert!(c.is_allowed("10.3.75.10"));
        assert!(c.is_allowed("edi.example"));
        assert!(!c.is_allowed("10.3.75.11"));
    }
}
