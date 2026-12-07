use super::bus::{emit_event, DabEvent};
pub use super::mp2::Mp2Extractor;
use super::pad::PadDecoder;
use crate::utils;
use derive_more::Debug;
use log;
use serde::Serialize;
use std::fmt;
use thiserror::Error;

const FPAD_LEN: usize = 2;

#[derive(Debug, Error)]
pub enum FormatError {
    #[error("AU start values are zero")]
    StartValuesZero,
}

/// Audio coding used in a (stream mode) audio subchannel.
///
/// Signalled in FIG 0/2 via ASCTy: 0 = DAB (MPEG Audio Layer II), 63 = DAB+ (HE-AAC v2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum AudioCodec {
    /// DAB+ - HE-AAC v2 superframes (ETSI TS 102 563)
    Aac,
    /// DAB - MPEG-1 / MPEG-2 (LSF) Audio Layer II (ETSI EN 300 401, clause 7)
    Mp2,
}

impl AudioCodec {
    pub fn from_ascty(ascty: u8) -> Option<Self> {
        match ascty {
            0 => Some(AudioCodec::Mp2),
            63 => Some(AudioCodec::Aac),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct AudioFormat {
    pub kind: AudioCodec,
    pub sbr: bool,
    pub ps: bool,
    pub codec: String,
    pub samplerate: u8,
    pub bitrate: usize,
    pub au_count: usize,
    pub channels: u8,
    pub asc: Vec<u8>,
}

impl AudioFormat {
    pub fn from_bytes(sf: &[u8], sf_len: usize) -> Result<Self, FormatError> {
        if sf[3] == 0x00 && sf[4] == 0x00 {
            return Err(FormatError::StartValuesZero);
        }

        let h = sf[2];

        let dac_mode = (h & 0x40) != 0;
        let sbr = (h & 0x20) != 0;
        let ps = (h & 0x08) != 0;
        let channel_mode = (h & 0x10) != 0;

        let codec = match (sbr, ps) {
            (true, true) => "HE-AAC-v2",
            (true, false) => "HE-AAC",
            (false, _) => "AAC-LC",
        }
        .to_string();

        let samplerate = if dac_mode { 48 } else { 32 };
        let bitrate = sf_len / 120 * 8;

        let au_count = match (samplerate, sbr) {
            (48, true) => 3,
            (48, false) => 6,
            (_, true) => 2,
            (_, false) => 4,
        };

        let channels = if channel_mode || ps { 2 } else { 1 };

        // it would likely be better to actually "build" the ASC ;)
        let asc = match (samplerate, sbr, ps) {
            (48, false, false) => vec![0x11, 0x8C], // 1 channel
            (48, true, false) => vec![0x13, 0x14, 0x56, 0xe5, 0x98],
            (48, false, true) => vec![],
            (48, true, true) => vec![0x13, 0x0C, 0x56, 0xE5, 0x9D, 0x48, 0x80],
            (_, false, false) => vec![],
            (_, true, false) => vec![],
            (_, false, true) => vec![],
            (_, true, true) => vec![0x14, 0x0C, 0x56, 0xE5, 0xAD, 0x48, 0x80],
        };

        Ok(Self {
            kind: AudioCodec::Aac,
            sbr,
            ps,
            codec,
            samplerate,
            bitrate,
            au_count,
            channels,
            //
            asc,
        })
    }
}

impl fmt::Display for AudioFormat {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // channels: show "Stereo" or "Mono"
        let channels_str = match self.channels {
            2 => "S",
            1 => "M",
            _ => "-",
        };

        write!(
            f,
            "{:<10} {} kHz @ {} kbit/s {}",
            self.codec, self.samplerate, self.bitrate, channels_str
        )
    }
}

/// Audio frames extracted from one subchannel.
///
/// `frames` are DAB+ access units (without CRC) for [`AudioCodec::Aac`],
/// or complete MPEG Audio Layer II frames (incl. header & PAD) for [`AudioCodec::Mp2`].
/// See `audio_format.kind`.
#[derive(Debug, Clone, Serialize)]
pub struct AudioResult {
    pub scid: u8,
    pub audio_format: Option<AudioFormat>,
    #[debug("{}", frames.len())]
    pub frames: Vec<Vec<u8>>,
}

/// Kept for compatibility - the result is no longer AAC specific.
pub type AacpResult = AudioResult;

impl AudioResult {
    pub fn new(scid: u8, audio_format: Option<AudioFormat>, frames: Vec<Vec<u8>>) -> Self {
        Self {
            scid,
            audio_format,
            frames,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct PadResult {
    pub fpad: Vec<u8>,
    #[debug("{} bytes", xpad.len())]
    pub xpad: Vec<u8>,
}

impl PadResult {
    pub fn new(fpad: Vec<u8>, xpad: Vec<u8>) -> Self {
        Self { fpad, xpad }
    }
}

#[derive(Debug, Error)]
pub enum FeedError {
    #[error("Frame length mismatch: {l1} != {l2}")]
    FrameLengtMismatch { l1: usize, l2: usize },

    #[error("Frame length invalid: {l}")]
    FrameLengtInvalid { l: usize },
}

#[derive(Debug)]
pub enum FeedResult {
    Complete(AudioResult),
    Buffering,
}

/// Reception statistics of one audio subchannel.
///
/// Errors are only counted after the first successful sync, so the normal
/// search for the first superframe / frame does not show up as errors.
#[derive(Debug, Clone, Default, Serialize)]
pub struct SubchannelStats {
    pub scid: u8,
    pub codec: Option<AudioCodec>,
    pub in_sync: bool,
    /// audio frames passed on: DAB+ AUs / MP2 frames
    pub frames: u64,
    /// DAB+: AUs discarded (CRC mismatch, invalid AU position)
    pub frame_errors: u64,
    /// DAB+: superframes failing the Fire code check
    pub superframe_errors: u64,
    /// superframe (DAB+) / frame (MP2) sync lost
    pub sync_losses: u64,
    /// MP2: bytes skipped while re-syncing
    pub skipped_bytes: u64,
    #[serde(skip)]
    synced_once: bool,
}

impl SubchannelStats {
    pub(crate) fn new(scid: u8, codec: AudioCodec) -> Self {
        Self {
            scid,
            codec: Some(codec),
            ..Default::default()
        }
    }

    pub(crate) fn sync_ok(&mut self) {
        self.in_sync = true;
        self.synced_once = true;
    }

    pub(crate) fn sync_lost(&mut self) {
        if self.in_sync {
            self.sync_losses += 1;
        }
        self.in_sync = false;
    }

    /// true once the first sync was achieved - errors count from then on
    pub(crate) fn counting(&self) -> bool {
        self.synced_once
    }
}

/// Per-subchannel audio extractor - DAB+ or DAB, depending on the signalled codec.
#[derive(Debug)]
pub enum AudioExtractor {
    Aac(AacpExctractor),
    Mp2(Mp2Extractor),
}

impl AudioExtractor {
    pub fn new(scid: u8, codec: AudioCodec) -> Self {
        match codec {
            AudioCodec::Aac => AudioExtractor::Aac(AacpExctractor::new(scid)),
            AudioCodec::Mp2 => AudioExtractor::Mp2(Mp2Extractor::new(scid)),
        }
    }

    pub fn codec(&self) -> AudioCodec {
        match self {
            AudioExtractor::Aac(_) => AudioCodec::Aac,
            AudioExtractor::Mp2(_) => AudioCodec::Mp2,
        }
    }

    pub fn set_extract_pad(&mut self, extract_pad: bool) {
        match self {
            AudioExtractor::Aac(x) => x.extract_pad = extract_pad,
            AudioExtractor::Mp2(x) => x.extract_pad = extract_pad,
        }
    }

    pub async fn feed(&mut self, data: &[u8], f_len: usize) -> Result<FeedResult, FeedError> {
        match self {
            AudioExtractor::Aac(x) => x.feed(data, f_len).await,
            AudioExtractor::Mp2(x) => x.feed(&data[..f_len.min(data.len())]),
        }
    }

    pub fn stats(&self) -> &SubchannelStats {
        match self {
            AudioExtractor::Aac(x) => &x.stats,
            AudioExtractor::Mp2(x) => &x.stats,
        }
    }
}

#[derive(Debug)]
pub struct AacpExctractor {
    scid: u8,
    f_len: usize,
    f_count: usize,
    f_sync: usize,
    sf_len: usize,
    sf_raw: Vec<u8>,
    sf_buff: Vec<u8>,
    au_count: usize,
    au_start: Vec<usize>,
    audio_format: Option<AudioFormat>,
    au_frames: Vec<Vec<u8>>,
    pad_decoder: PadDecoder,
    pub extract_pad: bool,
    pub stats: SubchannelStats,
}

impl AacpExctractor {
    pub fn new(scid: u8) -> Self {
        Self {
            stats: SubchannelStats::new(scid, AudioCodec::Aac),
            scid,
            f_len: 0,
            f_count: 0,
            f_sync: 0,
            sf_len: 0,
            sf_raw: Vec::new(),
            sf_buff: Vec::new(),
            au_count: 0,
            au_start: vec![0; 7],
            audio_format: None,
            au_frames: Vec::new(),
            pad_decoder: PadDecoder::new(scid),
            extract_pad: false,
        }
    }
    pub async fn feed(&mut self, data: &[u8], f_len: usize) -> Result<FeedResult, FeedError> {
        self.au_frames.clear();

        if self.f_len != 0 {
            if self.f_len != f_len {
                return Err(FeedError::FrameLengtMismatch {
                    l1: f_len,
                    l2: self.f_len,
                });
            }
        } else {
            if f_len < 10 {
                return Err(FeedError::FrameLengtInvalid { l: f_len });
            }

            if (5 * f_len) % 120 != 0 {
                return Err(FeedError::FrameLengtInvalid { l: f_len });
            }

            self.f_len = f_len;
            self.sf_len = 5 * f_len;

            self.sf_raw.clear();
            self.sf_buff.clear();

            self.sf_raw.resize(self.sf_len, 0);
            self.sf_buff.resize(self.sf_len, 0);
        }

        if self.f_count == 5 {
            self.sf_raw.copy_within(self.f_len.., 0);
        } else {
            self.f_count += 1;
        }

        let start = (self.f_count - 1) * self.f_len;
        let end = start + self.f_len;
        self.sf_raw[start..end].copy_from_slice(&data[..self.f_len]);

        if self.f_count < 5 {
            return Ok(FeedResult::Buffering);
        }

        self.sf_buff.copy_from_slice(&self.sf_raw[0..self.sf_len]);

        if !self.re_sync() {
            self.au_count = 0;
            if self.f_sync == 0 {
                // log::debug!("SF sync START - SCID: {}", self.scid);
            }
            self.f_sync += 1;

            if self.stats.counting() {
                self.stats.superframe_errors += 1;
            }
            self.stats.sync_lost();

            return Ok(FeedResult::Buffering);
        }

        if self.f_sync > 0 {
            self.f_sync = 0;
        }
        self.stats.sync_ok();

        if self.audio_format.is_none() && self.sf_buff.len() >= 11 {
            match AudioFormat::from_bytes(&self.sf_buff, self.sf_len) {
                Ok(af) => {
                    self.audio_format = Some(af);
                }
                Err(err) => {
                    // silenced log for the moment
                    log::warn!("Format error: {} {:?}", self.scid, err);
                }
            }
        }

        for i in 0..self.au_count {
            let start = self.au_start[i];
            let end = self.au_start[i + 1];

            if end > self.sf_len || end <= start + 2 {
                log::warn!("AU[{}]: invalid bounds {}..{}", i, start, end);
                self.stats.frame_errors += 1;
                continue;
            }

            // check if this is correct
            let au_data = &self.sf_buff[self.au_start[i]..self.au_start[i + 1]];
            let au_len = self.au_start[i + 1] - self.au_start[i];

            let au_crc_stored = ((au_data[au_len - 2] as u16) << 8) | au_data[au_len - 1] as u16;
            let au_crc_calced = utils::calc_crc16_ccitt(&au_data[0..au_len - 2]);

            if au_crc_stored != au_crc_calced {
                log::warn!("AD: AU CRC mismatch!");
                self.stats.frame_errors += 1;
                continue;
            }

            // copy AU frames to buffer. do not forget to remove last two bytes (CRC)
            self.au_frames.push(au_data[..au_len - 2].to_vec());
            self.stats.frames += 1;

            let pad = Self::extract_pad(&au_data[..au_len - 2]);
            if let Some(pad) = pad {
                self.pad_decoder.feed(&pad.fpad, &pad.xpad);
            }
        }

        let result: AudioResult =
            AudioResult::new(self.scid, self.audio_format.clone(), self.au_frames.clone());

        emit_event(DabEvent::AudioFramesExtracted(result.clone()));

        self.f_count = 0;

        self.au_frames.clear();

        Ok(FeedResult::Complete(result))
    }
    fn re_sync(&mut self) -> bool {
        let crc_stored = u16::from_be_bytes([self.sf_buff[0], self.sf_buff[1]]);
        let crc_calculated = utils::calc_crc_fire_code(&self.sf_buff[2..11]);

        if crc_stored != crc_calculated {
            return false;
        }

        // abort processing if no audio format is set
        if self.audio_format.is_none() {
            // log::debug!("AD: no audio format yet");
            return true;
        }

        // is this how it should be done??
        let sf_format = self.audio_format.as_ref().unwrap();

        // set / update values for current sub-frame
        self.au_count = sf_format.au_count;

        // check if this is correct
        self.au_start[0] = match (sf_format.samplerate, sf_format.sbr) {
            (48, true) => 6,
            (48, false) => 11,
            (_, true) => 5,
            (_, false) => 8,
        };

        self.au_start[self.au_count] = self.sf_len / 120 * 110;

        self.au_start[1] = ((self.sf_buff[3] as usize) << 4) | ((self.sf_buff[4] >> 4) as usize);

        if self.au_count >= 3 {
            self.au_start[2] =
                (((self.sf_buff[4] & 0x0F) as usize) << 8) | (self.sf_buff[5] as usize);
        }

        if self.au_count >= 4 {
            self.au_start[3] =
                ((self.sf_buff[6] as usize) << 4) | ((self.sf_buff[7] >> 4) as usize);
        }

        if self.au_count == 6 {
            self.au_start[4] =
                (((self.sf_buff[7] & 0x0F) as usize) << 8) | (self.sf_buff[8] as usize);
            self.au_start[5] =
                ((self.sf_buff[9] as usize) << 4) | ((self.sf_buff[10] >> 4) as usize);
        }

        for i in 0..self.au_count {
            if self.au_start[i] >= self.au_start[i + 1] {
                log::warn!("AD: AU start values are invalid!");
                return false;
            }
        }

        true
    }
    fn extract_pad(au_data: &[u8]) -> Option<PadResult> {
        if au_data.len() < 3 {
            return None;
        }

        if (au_data[0] >> 5) != 4 {
            // only process if AU Stream ID indicates DAB+ (0b100)
            return None;
        }

        let mut pad_start = 2;
        let mut pad_len = au_data[1] as usize;

        if pad_len == 255 {
            // actual length is 255 + next byte
            if au_data.len() < 4 {
                return None;
            }
            pad_len += au_data[2] as usize;
            pad_start += 1;
        }

        if pad_len < 2 || au_data.len() < pad_start + pad_len {
            return None;
        }

        let xpad_data = &au_data[pad_start..pad_start + pad_len - FPAD_LEN];
        let fpad_data = &au_data[pad_start + pad_len - FPAD_LEN..pad_start + pad_len];

        let pad = PadResult::new(fpad_data.to_vec(), xpad_data.to_vec());

        Some(pad)
    }
}
