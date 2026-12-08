//! Per-service audio: decodes DAB+ (faad2) / DAB (MP2) to PCM and encodes it to
//! AAC (ADTS) with ffmpeg. One decoder / encoder per subchannel, shared by all
//! listeners, running while someone listens.
//!
//! The decoders are not `Send` (faad2), so each stream runs on its own thread.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use bytes::Bytes;
use faad2::Decoder as AacDecoder;
use tokio::sync::broadcast::{self, error::RecvError};

use shared::dab::msc::{AudioCodec, AudioFormat, AudioResult};
use shared::mp2_decoder::Mp2Decoder;

/// Running streams by subchannel ID
pub type Streams = Arc<Mutex<HashMap<u8, broadcast::Sender<Bytes>>>>;

/// ADTS frames, ~1000 frames: ~20s at 48 kHz
const STREAM_CAPACITY: usize = 1024;
/// keep a stream running this long after the last listener left (e.g. reconnects)
const IDLE_GRACE: Duration = Duration::from_secs(15);
/// output sample rate, independent of the service (32 / 48 kHz, MP2 24 / 48 kHz)
const OUTPUT_SAMPLERATE: u32 = 48_000;
const ADTS_HEADER_LEN: usize = 7;

#[derive(Debug, Clone)]
pub struct EncoderConfig {
    pub ffmpeg: String,
    /// kbit/s
    pub bitrate: u32,
}

pub fn has_listeners(streams: &Streams) -> bool {
    streams
        .lock()
        .unwrap()
        .values()
        .any(|tx| tx.receiver_count() > 0)
}

/// Subscribes to the AAC stream of subchannel `scid`, starting it if needed.
/// `audio` is only called to start a stream.
pub fn subscribe(
    streams: &Streams,
    scid: u8,
    audio: impl FnOnce() -> broadcast::Receiver<Arc<AudioResult>>,
    cfg: &EncoderConfig,
) -> broadcast::Receiver<Bytes> {
    let mut map = streams.lock().unwrap();
    if let Some(tx) = map.get(&scid) {
        return tx.subscribe();
    }

    let (tx, rx) = broadcast::channel(STREAM_CAPACITY);
    map.insert(scid, tx.clone());

    let audio_rx = audio();
    let streams = streams.clone();
    let cfg = cfg.clone();

    tracing::info!("[{:2}] starting audio stream", scid);

    let spawned = thread::Builder::new()
        .name(format!("stream-{}", scid))
        .spawn(move || {
            run(scid, audio_rx, &tx, &streams, &cfg);
            tracing::info!("[{:2}] audio stream stopped", scid);
        });

    if let Err(e) = spawned {
        tracing::error!("[{:2}] could not start stream thread: {}", scid, e);
        map.remove(&scid);
    }

    rx
}

fn remove_stream(streams: &Streams, scid: u8, tx: &broadcast::Sender<Bytes>) {
    let mut map = streams.lock().unwrap();
    if map.get(&scid).is_some_and(|t| t.same_channel(tx)) {
        map.remove(&scid);
    }
}

fn run(
    scid: u8,
    mut audio: broadcast::Receiver<Arc<AudioResult>>,
    out: &broadcast::Sender<Bytes>,
    streams: &Streams,
    cfg: &EncoderConfig,
) {
    let mut decoder: Option<(AudioFormat, CodecDecoder)> = None;
    let mut encoder: Option<Encoder> = None;
    let mut idle_since: Option<Instant> = None;

    'run: loop {
        if out.receiver_count() == 0 {
            let since = *idle_since.get_or_insert_with(Instant::now);
            if since.elapsed() >= IDLE_GRACE {
                // check again under the lock: `subscribe` may just have added a listener
                let mut map = streams.lock().unwrap();
                if out.receiver_count() == 0 {
                    if map.get(&scid).is_some_and(|t| t.same_channel(out)) {
                        map.remove(&scid);
                    }
                    return;
                }
            }
        } else {
            idle_since = None;
        }

        let result = match audio.blocking_recv() {
            Ok(result) => result,
            Err(RecvError::Lagged(n)) => {
                tracing::warn!("[{:2}] decoder lagging: {} audio results dropped", scid, n);
                continue;
            }
            Err(RecvError::Closed) => break,
        };

        if result.scid != scid {
            continue;
        }

        let Some(format) = result.audio_format.as_ref() else {
            continue;
        };

        let reconfigure = match &decoder {
            Some((current, _)) => current != format,
            None => true,
        };
        if reconfigure {
            tracing::info!("[{:2}] audio format: {}", scid, format);
            decoder = match CodecDecoder::new(format) {
                Ok(d) => Some((format.clone(), d)),
                Err(e) => {
                    tracing::warn!("[{:2}] {}", scid, e);
                    None
                }
            };
        }

        let Some((_, dec)) = decoder.as_mut() else {
            continue;
        };

        for frame in &result.frames {
            let Some((samplerate, pcm)) = dec.decode(frame) else {
                continue;
            };

            // (re)start ffmpeg when the input sample rate changes
            if encoder.as_ref().map(|e| e.samplerate) != Some(samplerate) {
                // stop the old ffmpeg first: it flushes its output to `out`
                drop(encoder.take());
                match Encoder::spawn(samplerate, out.clone(), cfg) {
                    Ok(e) => encoder = Some(e),
                    Err(e) => {
                        tracing::error!("[{:2}] could not start {}: {}", scid, cfg.ffmpeg, e);
                        break 'run;
                    }
                }
            }

            if let Some(enc) = encoder.as_mut() {
                if let Err(e) = enc.write(&pcm) {
                    tracing::warn!("[{:2}] encoder: {} - restarting", scid, e);
                    encoder = None;
                }
            }
        }
    }

    remove_stream(streams, scid, out);
}

/// DAB+ (faad2) or DAB (MPEG Audio Layer II) decoder
enum CodecDecoder {
    Aac(AacDecoder),
    Mp2(Mp2Decoder),
}

impl CodecDecoder {
    fn new(format: &AudioFormat) -> anyhow::Result<Self> {
        Ok(match format.kind {
            AudioCodec::Aac => CodecDecoder::Aac(
                AacDecoder::new(&format.asc)
                    .map_err(|_| anyhow::anyhow!("AAC decoder error"))?,
            ),
            AudioCodec::Mp2 => CodecDecoder::Mp2(
                Mp2Decoder::new().map_err(|e| anyhow::anyhow!("MP2 decoder error: {}", e))?,
            ),
        })
    }

    /// Decodes one AU / frame to (sample rate, interleaved stereo samples)
    fn decode(&mut self, frame: &[u8]) -> Option<(u32, Vec<f32>)> {
        let (channels, samplerate, samples): (usize, u32, Vec<f32>) = match self {
            CodecDecoder::Aac(d) => match d.decode(frame) {
                Ok(r) => (r.channels, r.sample_rate as u32, r.samples.to_vec()),
                Err(e) => {
                    tracing::debug!("AAC decode: {}", e);
                    return None;
                }
            },
            CodecDecoder::Mp2(d) => match d.decode(frame) {
                Ok(r) => (r.channels, r.samplerate, r.samples),
                Err(e) => {
                    tracing::debug!("MP2 decode: {}", e);
                    return None;
                }
            },
        };

        let stereo = match channels {
            0 => return None,
            1 => samples.iter().flat_map(|&s| [s, s]).collect(),
            2 => samples,
            n => samples.chunks(n).flat_map(|c| [c[0], c[1]]).collect(),
        };

        Some((samplerate, stereo))
    }
}

/// ffmpeg process: f32le stereo PCM in, AAC (ADTS) out
struct Encoder {
    samplerate: u32,
    child: Child,
    stdin: Option<ChildStdin>,
    buf: Vec<u8>,
}

impl Encoder {
    fn spawn(
        samplerate: u32,
        out: broadcast::Sender<Bytes>,
        cfg: &EncoderConfig,
    ) -> std::io::Result<Self> {
        let args: Vec<String> = vec![
            "-hide_banner".into(),
            "-loglevel".into(),
            "error".into(),
            // input
            "-f".into(),
            "f32le".into(),
            "-ar".into(),
            samplerate.to_string(),
            "-ac".into(),
            "2".into(),
            "-i".into(),
            "pipe:0".into(),
            // output
            "-c:a".into(),
            "aac".into(),
            "-b:a".into(),
            format!("{}k", cfg.bitrate),
            "-ar".into(),
            OUTPUT_SAMPLERATE.to_string(),
            "-f".into(),
            "adts".into(),
            "-flush_packets".into(),
            "1".into(),
            "pipe:1".into(),
        ];

        let mut child = Command::new(&cfg.ffmpeg)
            .args(&args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()?;

        let stdin = child.stdin.take();
        let stdout = child.stdout.take().expect("ffmpeg stdout is piped");

        thread::Builder::new()
            .name("stream-out".into())
            .spawn(move || read_adts(stdout, out))?;

        Ok(Self {
            samplerate,
            child,
            stdin,
            buf: Vec::new(),
        })
    }

    fn write(&mut self, pcm: &[f32]) -> std::io::Result<()> {
        self.buf.clear();
        for s in pcm {
            self.buf.extend_from_slice(&s.to_le_bytes());
        }
        match self.stdin.as_mut() {
            Some(stdin) => stdin.write_all(&self.buf),
            None => Err(std::io::Error::other("stdin closed")),
        }
    }
}

impl Drop for Encoder {
    fn drop(&mut self) {
        // closing stdin lets ffmpeg flush and exit, `read_adts` then sees EOF
        self.stdin = None;
        let _ = self.child.wait();
    }
}

/// Forwards ffmpeg's output as whole ADTS frames, so listeners joining at any
/// time start on a frame boundary
fn read_adts(mut stdout: ChildStdout, out: broadcast::Sender<Bytes>) {
    let mut buf = Vec::with_capacity(16 * 1024);
    let mut chunk = [0u8; 4096];
    loop {
        let n = match stdout.read(&mut chunk) {
            Ok(0) | Err(_) => break,
            Ok(n) => n,
        };
        buf.extend_from_slice(&chunk[..n]);
        for frame in take_adts_frames(&mut buf) {
            // no receivers is fine: nobody listening right now
            let _ = out.send(frame);
        }
    }
}

/// Removes complete ADTS frames from the start of `buf`, skipping bytes that do
/// not start a frame. An incomplete frame at the end is kept
fn take_adts_frames(buf: &mut Vec<u8>) -> Vec<Bytes> {
    let mut frames = Vec::new();
    let mut pos = 0;

    while buf.len() - pos >= ADTS_HEADER_LEN {
        let d = &buf[pos..];

        // syncword 0xFFF, layer 00
        if d[0] != 0xFF || d[1] & 0xF6 != 0xF0 {
            pos += 1;
            continue;
        }

        let len = ((d[3] as usize & 0x03) << 11) | ((d[4] as usize) << 3) | (d[5] as usize >> 5);
        if len < ADTS_HEADER_LEN {
            pos += 1;
            continue;
        }
        if d.len() < len {
            break;
        }

        frames.push(Bytes::copy_from_slice(&d[..len]));
        pos += len;
    }

    buf.drain(..pos);
    frames
}

#[cfg(test)]
mod tests {
    use super::*;

    /// ADTS frame (no CRC) of `len` bytes in total
    fn adts(len: usize, fill: u8) -> Vec<u8> {
        let mut f = vec![
            0xFF,
            0xF1,
            0x4C,
            0x80 | ((len >> 11) & 0x03) as u8,
            ((len >> 3) & 0xFF) as u8,
            (((len & 0x07) << 5) | 0x1F) as u8,
            0xFC,
        ];
        f.resize(len, fill);
        f
    }

    #[test]
    fn whole_frames() {
        let mut buf = [adts(20, 1), adts(30, 2)].concat();
        let frames = take_adts_frames(&mut buf);
        assert_eq!(frames.len(), 2);
        assert_eq!(frames[0].len(), 20);
        assert_eq!(frames[1].len(), 30);
        assert!(buf.is_empty());
    }

    #[test]
    fn partial_frame_kept() {
        let second = adts(30, 2);
        let mut buf = [adts(20, 1), second[..10].to_vec()].concat();
        assert_eq!(take_adts_frames(&mut buf).len(), 1);
        assert_eq!(buf, second[..10]);

        buf.extend_from_slice(&second[10..]);
        assert_eq!(take_adts_frames(&mut buf).len(), 1);
        assert!(buf.is_empty());
    }

    #[test]
    fn resync_after_garbage() {
        let mut buf = [vec![0x00, 0x12, 0xFF, 0x00], adts(20, 1)].concat();
        let frames = take_adts_frames(&mut buf);
        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0][..2], [0xFF, 0xF1]);
        assert!(buf.is_empty());
    }
}
