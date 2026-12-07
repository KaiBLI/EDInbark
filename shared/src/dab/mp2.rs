//! DAB (legacy) audio: MPEG-1 / MPEG-2 LSF Audio Layer II frame extraction.
//!
//! In contrast to DAB+, there is no superframe / RS layer: the subchannel carries
//! plain Layer II frames. At 48 kHz one frame (1152 samples = 24 ms) fills exactly
//! one logical frame (= one EDI EST slice), at 24 kHz a frame spans two slices.
//! Frames are reassembled from the slice stream by sync-word / header parsing, so
//! both cases (and any misalignment) are handled the same way.
//!
//! Frame layout (ETSI EN 300 401, clause 7.4):
//!
//! ```text
//! | header (4) | CRC (2) | audio data ... | X-PAD (var.) | ScF-CRC (2/4) | F-PAD (2) |
//! ```

use super::bus::{emit_event, DabEvent};
use super::msc::{AudioCodec, AudioFormat, AudioResult, FeedError, FeedResult, SubchannelStats};
use super::pad::PadDecoder;
use derive_more::Debug;
use log;

const HEADER_LEN: usize = 4;
const HEADER_CRC_LEN: usize = 2;
const FPAD_LEN: usize = 2;

/// Max X-PAD: 4 CI bytes + 4 subfields of 48 bytes (long X-PAD).
const MAX_XPAD_LEN: usize = 4 + 4 * 48;

/// Largest possible Layer II frame: 384 kbit/s @ 32 kHz (+ padding).
const MAX_FRAME_LEN: usize = 144 * 384_000 / 32_000 + 1;

/// Number of frames collected before a result / event is emitted.
/// 5 * 24 ms = 120 ms, which matches the DAB+ superframe cadence and keeps the
/// event rate (esp. into WASM / JS) at the same level as for DAB+.
const FRAMES_PER_RESULT: usize = 5;

const BITRATES_MPEG1_L2: [u16; 15] = [
    0, 32, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320, 384,
];
pub(crate) const BITRATES_MPEG2_L2: [u16; 15] = [0, 8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160];
const SAMPLERATES_MPEG1: [u32; 3] = [44_100, 48_000, 32_000];
const SAMPLERATES_MPEG2: [u32; 3] = [22_050, 24_000, 16_000];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChannelMode {
    Stereo,
    JointStereo,
    DualChannel,
    Mono,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Mp2Header {
    /// true: MPEG-1 (48 kHz in DAB), false: MPEG-2 LSF (24 kHz in DAB)
    pub mpeg1: bool,
    pub protected: bool,
    /// kbit/s
    pub bitrate: u16,
    /// Hz
    pub samplerate: u32,
    pub padding: bool,
    pub mode: ChannelMode,
}

impl Mp2Header {
    /// Parse a Layer II frame header. Returns `None` for anything that is not a
    /// valid (non free-format) MPEG-1 / MPEG-2 Layer II header.
    pub fn parse(h: &[u8]) -> Option<Self> {
        if h.len() < HEADER_LEN {
            return None;
        }

        // 12 bit sync word (MPEG-2.5 is not used in DAB)
        if h[0] != 0xFF || (h[1] & 0xF0) != 0xF0 {
            return None;
        }

        // layer bits: 0b10 = Layer II
        if (h[1] >> 1) & 0x03 != 0b10 {
            return None;
        }

        let mpeg1 = (h[1] & 0x08) != 0;
        let protected = (h[1] & 0x01) == 0;

        let br_idx = (h[2] >> 4) as usize;
        let sr_idx = ((h[2] >> 2) & 0x03) as usize;

        // 0: free format (unsupported), 15: invalid
        if br_idx == 0 || br_idx == 15 || sr_idx == 3 {
            return None;
        }

        let (bitrate, samplerate) = if mpeg1 {
            (BITRATES_MPEG1_L2[br_idx], SAMPLERATES_MPEG1[sr_idx])
        } else {
            (BITRATES_MPEG2_L2[br_idx], SAMPLERATES_MPEG2[sr_idx])
        };

        let padding = (h[2] & 0x02) != 0;

        let mode = match h[3] >> 6 {
            0b00 => ChannelMode::Stereo,
            0b01 => ChannelMode::JointStereo,
            0b10 => ChannelMode::DualChannel,
            _ => ChannelMode::Mono,
        };

        Some(Self {
            mpeg1,
            protected,
            bitrate,
            samplerate,
            padding,
            mode,
        })
    }

    /// Complete frame length in bytes (incl. header).
    /// Layer II: 1152 samples per frame for MPEG-1 and MPEG-2 LSF alike.
    pub fn frame_len(&self) -> usize {
        144 * self.bitrate as usize * 1000 / self.samplerate as usize + self.padding as usize
    }

    pub fn channels(&self) -> u8 {
        match self.mode {
            ChannelMode::Mono => 1,
            _ => 2,
        }
    }

    /// Length of the ScF-CRC field preceding the F-PAD (EN 300 401, 7.4.2 / 7.4.3):
    /// - 48 kHz (MPEG-1): 2 bytes below 56 kbit/s per channel, 4 bytes otherwise
    /// - 24 kHz (MPEG-2 LSF): always 4 bytes
    ///
    /// Same rule as ODR-AudioEnc (toolame-dab) and dablin.
    pub fn scf_crc_len(&self) -> usize {
        if !self.mpeg1 {
            return 4;
        }
        let per_channel = self.bitrate / self.channels() as u16;
        if per_channel >= 56 {
            4
        } else {
            2
        }
    }

    /// Two headers belong to the same stream (for sync confirmation / tracking).
    fn is_compatible(&self, other: &Self) -> bool {
        self.mpeg1 == other.mpeg1
            && self.samplerate == other.samplerate
            && self.bitrate == other.bitrate
    }
}

impl AudioFormat {
    pub fn from_mp2_header(h: &Mp2Header) -> Self {
        Self {
            kind: AudioCodec::Mp2,
            sbr: false,
            ps: false,
            codec: "MP2".to_string(),
            samplerate: (h.samplerate / 1000) as u8,
            bitrate: h.bitrate as usize,
            au_count: 1,
            channels: h.channels(),
            asc: Vec::new(),
        }
    }
}

#[derive(Debug)]
pub struct Mp2Extractor {
    scid: u8,
    #[debug("{} bytes", buf.len())]
    buf: Vec<u8>,
    /// header of the last emitted frame - `Some` while in sync
    sync: Option<Mp2Header>,
    audio_format: Option<AudioFormat>,
    #[debug("{}", frames.len())]
    frames: Vec<Vec<u8>>,
    pad_decoder: PadDecoder,
    pub extract_pad: bool,
    pub stats: SubchannelStats,
}

impl Mp2Extractor {
    pub fn new(scid: u8) -> Self {
        Self {
            stats: SubchannelStats::new(scid, AudioCodec::Mp2),
            scid,
            buf: Vec::with_capacity(2 * MAX_FRAME_LEN),
            sync: None,
            audio_format: None,
            frames: Vec::new(),
            pad_decoder: PadDecoder::new(scid),
            extract_pad: false,
        }
    }

    pub fn feed(&mut self, data: &[u8]) -> Result<FeedResult, FeedError> {
        if data.is_empty() {
            return Err(FeedError::FrameLengtInvalid { l: 0 });
        }

        self.buf.extend_from_slice(data);

        while let Some(frame) = self.next_frame() {
            if let Some(h) = Mp2Header::parse(&frame) {
                let af = AudioFormat::from_mp2_header(&h);
                if self.audio_format.as_ref() != Some(&af) {
                    log::debug!("[{:2}] MP2 format: {}", self.scid, af);
                    self.audio_format = Some(af);
                }
                self.extract_pad(&h, &frame);
            }
            self.frames.push(frame);
            self.stats.frames += 1;
            self.stats.sync_ok();
        }

        // never let garbage accumulate (e.g. a non-audio subchannel)
        if self.buf.len() > 2 * MAX_FRAME_LEN {
            let excess = self.buf.len() - MAX_FRAME_LEN;
            self.buf.drain(..excess);
            self.skipped(excess);
            self.sync = None;
            self.stats.sync_lost();
        }

        if self.frames.len() < FRAMES_PER_RESULT {
            return Ok(FeedResult::Buffering);
        }

        let result = AudioResult::new(
            self.scid,
            self.audio_format.clone(),
            std::mem::take(&mut self.frames),
        );

        emit_event(DabEvent::AudioFramesExtracted(result.clone()));

        Ok(FeedResult::Complete(result))
    }

    /// Take the next complete frame from the buffer, (re-)syncing if needed.
    fn next_frame(&mut self) -> Option<Vec<u8>> {
        loop {
            if self.buf.len() < HEADER_LEN {
                return None;
            }

            if let Some(prev) = self.sync {
                // in sync: the next frame must start right here
                match Mp2Header::parse(&self.buf) {
                    Some(h) if h.is_compatible(&prev) => {
                        let len = h.frame_len();
                        if self.buf.len() < len {
                            return None;
                        }
                        self.sync = Some(h);
                        return Some(self.buf.drain(..len).collect());
                    }
                    _ => {
                        log::debug!("[{:2}] MP2 sync lost", self.scid);
                        self.sync = None;
                        self.stats.sync_lost();
                        self.buf.drain(..1);
                        self.skipped(1);
                        continue;
                    }
                }
            }

            // not in sync: search for a header that is followed by a compatible
            // header exactly one frame later (avoids locking onto 0xFFF patterns
            // inside audio data).
            let pos = (0..=self.buf.len() - HEADER_LEN)
                .find(|&i| Mp2Header::parse(&self.buf[i..]).is_some());

            let Some(pos) = pos else {
                // keep the tail - a header could be split across slices
                let keep = HEADER_LEN - 1;
                let drop = self.buf.len() - keep;
                self.buf.drain(..drop);
                self.skipped(drop);
                return None;
            };

            self.buf.drain(..pos);
            self.skipped(pos);

            let h = Mp2Header::parse(&self.buf).unwrap();
            let len = h.frame_len();

            if self.buf.len() < len + HEADER_LEN {
                // wait for more data to confirm
                return None;
            }

            match Mp2Header::parse(&self.buf[len..]) {
                Some(next) if next.is_compatible(&h) => {
                    log::debug!(
                        "[{:2}] MP2 sync: {} kbit/s @ {} Hz",
                        self.scid,
                        h.bitrate,
                        h.samplerate
                    );
                    self.sync = Some(h);
                    return Some(self.buf.drain(..len).collect());
                }
                _ => {
                    // false sync - skip this byte and keep searching
                    self.buf.drain(..1);
                    self.skipped(1);
                }
            }
        }
    }

    /// count bytes dropped while (re-)syncing - not during the initial sync
    fn skipped(&mut self, bytes: usize) {
        if self.stats.counting() {
            self.stats.skipped_bytes += bytes as u64;
        }
    }

    fn extract_pad(&mut self, h: &Mp2Header, frame: &[u8]) {
        let min_len = HEADER_LEN + HEADER_CRC_LEN + h.scf_crc_len() + FPAD_LEN;
        if frame.len() < min_len {
            return;
        }

        let fpad_start = frame.len() - FPAD_LEN;
        let xpad_end = fpad_start - h.scf_crc_len();
        let xpad_start = xpad_end
            .saturating_sub(MAX_XPAD_LEN)
            .max(HEADER_LEN + HEADER_CRC_LEN);

        self.pad_decoder
            .feed_unbounded(&frame[fpad_start..], &frame[xpad_start..xpad_end]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn header(mpeg1: bool, br_idx: u8, sr_idx: u8, mono: bool) -> [u8; 4] {
        // sync, ID, layer II, protection bit 0 (CRC present)
        let b1 = 0xF0 | if mpeg1 { 0x08 } else { 0x00 } | 0b100;
        let b2 = (br_idx << 4) | (sr_idx << 2);
        let b3 = if mono { 0b1100_0000 } else { 0 };
        [0xFF, b1, b2, b3]
    }

    fn frame(h: [u8; 4]) -> Vec<u8> {
        let len = Mp2Header::parse(&h).unwrap().frame_len();
        let mut f = vec![0u8; len];
        f[..4].copy_from_slice(&h);
        f
    }

    #[test]
    fn parse_48k_128() {
        // 0xFF 0xFD: MPEG-1, Layer II, CRC
        let h = Mp2Header::parse(&header(true, 8, 1, false)).unwrap();
        assert!(h.mpeg1 && h.protected);
        assert_eq!(h.bitrate, 128);
        assert_eq!(h.samplerate, 48_000);
        // 24 ms @ 128 kbit/s = 384 bytes = one logical frame
        assert_eq!(h.frame_len(), 384);
        assert_eq!(h.scf_crc_len(), 4); // 64 kbit/s per channel (>= 56)
    }

    #[test]
    fn scf_crc_len() {
        let h = Mp2Header::parse(&header(true, 11, 1, false)).unwrap(); // 224 stereo
        assert_eq!(h.scf_crc_len(), 4);
        let h = Mp2Header::parse(&header(true, 4, 1, true)).unwrap(); // 64 mono
        assert_eq!(h.scf_crc_len(), 4);
        let h = Mp2Header::parse(&header(true, 3, 1, false)).unwrap(); // 56 stereo
        assert_eq!(h.scf_crc_len(), 2);
        let h = Mp2Header::parse(&header(false, 8, 1, false)).unwrap(); // LSF 64 stereo
        assert_eq!(h.scf_crc_len(), 4);
        let h = Mp2Header::parse(&header(false, 3, 1, true)).unwrap(); // LSF 24 mono
        assert_eq!(h.scf_crc_len(), 4);
        let h = Mp2Header::parse(&header(true, 5, 1, true)).unwrap(); // 80 mono
        assert_eq!(h.scf_crc_len(), 4);
        let h = Mp2Header::parse(&header(true, 2, 1, true)).unwrap(); // 48 mono
        assert_eq!(h.scf_crc_len(), 2);
        let h = Mp2Header::parse(&header(true, 7, 1, false)).unwrap(); // 112 stereo
        assert_eq!(h.scf_crc_len(), 4);
    }

    #[test]
    fn parse_24k_lsf() {
        let h = Mp2Header::parse(&header(false, 8, 1, false)).unwrap();
        assert!(!h.mpeg1);
        assert_eq!(h.bitrate, 64);
        assert_eq!(h.samplerate, 24_000);
        // 48 ms @ 64 kbit/s = 384 bytes = two logical frames of 192
        assert_eq!(h.frame_len(), 384);
    }

    #[test]
    fn reject_non_layer2() {
        assert!(Mp2Header::parse(&[0xFF, 0xFB, 0x90, 0x00]).is_none()); // layer III
        assert!(Mp2Header::parse(&[0xFF, 0xFD, 0xF4, 0x00]).is_none()); // bitrate idx 15
        assert!(Mp2Header::parse(&[0xFF, 0xFD, 0x0C, 0x00]).is_none()); // sr idx 3
    }

    #[test]
    fn extract_aligned_48k() {
        let f = frame(header(true, 8, 1, false));
        let mut x = Mp2Extractor::new(1);
        let mut n = 0;
        for _ in 0..12 {
            if let Ok(FeedResult::Complete(r)) = x.feed(&f) {
                assert!(r.frames.iter().all(|fr| fr.len() == 384));
                assert_eq!(r.audio_format.as_ref().unwrap().kind, AudioCodec::Mp2);
                n += r.frames.len();
            }
        }
        // 12 frames extracted, results are emitted per 5 frames -> 2 still pending
        assert_eq!(n, 10);
    }

    #[test]
    fn extract_split_24k_with_garbage() {
        let f = frame(header(false, 8, 1, false));
        let mut stream = vec![0x12, 0xFF, 0xF0, 0x00]; // leading junk incl. partial sync
        for _ in 0..12 {
            stream.extend_from_slice(&f);
        }
        let mut x = Mp2Extractor::new(1);
        let mut n = 0;
        // 24 kHz: frames span two 192 byte slices
        for slice in stream.chunks(192) {
            if let Ok(FeedResult::Complete(r)) = x.feed(slice) {
                assert!(r.frames.iter().all(|fr| fr.len() == 384));
                n += r.frames.len();
            }
        }
        assert_eq!(n, 10);
    }
}
