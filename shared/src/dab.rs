pub mod bus;
mod ensemble;
mod fic;
mod frame;
pub mod mp2;
pub mod msc;
pub mod pad;
mod tables;

use derive_more::Debug;
pub use ensemble::{Ensemble, Subchannel};
use frame::Frame;
use frame::Tag;
use log;
use crate::utils;
use msc::{AudioCodec, AudioExtractor, FeedResult};
pub use msc::SubchannelStats;
use serde::Serialize;

use bus::{emit_event, DabEvent};

/// A single audio frame: DAB+ AU or DAB (MP2) frame, see `codec`.
#[derive(Debug, Serialize)]
pub struct AudioFrame {
    pub scid: u8,
    pub codec: AudioCodec,
    pub data: Vec<u8>,
}

/// Kept for compatibility - frames are no longer AAC only.
pub type AacpFrame = AudioFrame;

impl AudioFrame {
    pub fn from_bytes(scid: u8, codec: AudioCodec, data: Vec<u8>) -> Self {
        AudioFrame { scid, codec, data }
    }
}

impl Drop for AudioFrame {
    fn drop(&mut self) {
        self.data.clear();
    }
}

#[derive(Debug)]
pub struct DabSubchannel {
    scid: u8,
    audio_extractor: AudioExtractor,
}

impl DabSubchannel {
    pub fn new(scid: u8, codec: AudioCodec) -> Self {
        DabSubchannel {
            scid,
            audio_extractor: AudioExtractor::new(scid, codec),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct DabStats {
    pub rx_rate: usize,
    pub rx_bytes: u64,
    pub rx_frames: u64,
    /// AF frames that could not be decoded
    pub af_errors: u64,
    /// AF frames with a CRC mismatch (only checked if the frame carries a CRC)
    pub af_crc_errors: u64,
    /// AF frames missing according to the AF sequence numbers
    pub af_seq_gaps: u64,
    /// FIBs received / discarded due to a CRC mismatch
    pub fib_count: u64,
    pub fib_crc_errors: u64,
    #[serde(skip)]
    last_seq: Option<u16>,
}

impl Default for DabStats {
    fn default() -> Self {
        Self::new()
    }
}

/// AF packet header (ETSI TS 102 821): SYNC "AF" (2), LEN (4), SEQ (2), AR (1), PT (1)
const AF_HEADER_LEN: usize = 10;
const AF_CRC_LEN: usize = 2;

impl DabStats {
    pub fn new() -> Self {
        DabStats {
            rx_rate: 0,
            rx_bytes: 0,
            rx_frames: 0,
            af_errors: 0,
            af_crc_errors: 0,
            af_seq_gaps: 0,
            fib_count: 0,
            fib_crc_errors: 0,
            last_seq: None,
        }
    }
    pub fn feed(&mut self, data: &[u8]) {
        let bytes = data.len();

        self.rx_bytes += bytes as u64;
        self.rx_frames += 1;

        self.check_af(data);

        emit_event(DabEvent::DabStatsUpdated(self.clone()));
    }

    /// AF sequence number and CRC checks
    fn check_af(&mut self, data: &[u8]) {
        if data.len() < AF_HEADER_LEN || &data[..2] != b"AF" {
            return;
        }

        let seq = u16::from_be_bytes([data[6], data[7]]);
        if let Some(last) = self.last_seq {
            // wrapping difference: duplicates / large jumps back (e.g. source
            // restarted) are not counted as missing frames
            let missing = seq.wrapping_sub(last.wrapping_add(1));
            if missing < 0x8000 {
                self.af_seq_gaps += missing as u64;
            }
        }
        self.last_seq = Some(seq);

        let has_crc = data[8] & 0x80 != 0;
        if has_crc {
            let len = u32::from_be_bytes([data[2], data[3], data[4], data[5]]) as usize;
            let crc_pos = AF_HEADER_LEN + len;
            if data.len() < crc_pos + AF_CRC_LEN {
                self.af_crc_errors += 1;
                return;
            }
            let crc_stored = u16::from_be_bytes([data[crc_pos], data[crc_pos + 1]]);
            if crc_stored != utils::calc_crc16_ccitt(&data[..crc_pos]) {
                self.af_crc_errors += 1;
            }
        }
    }
}

/// Snapshot of all reception statistics of a source.
#[derive(Debug, Clone, Serialize)]
pub struct SourceStats {
    pub edi: DabStats,
    pub subchannels: Vec<SubchannelStats>,
}

pub type EnsembleUpdateCallback = Box<dyn FnMut(&Ensemble) + Send>;

pub type AacpSegmentCallback = Box<dyn FnMut(&AudioFrame) + Send>;

#[derive(Debug)]
pub struct DabSource {
    ensemble: Ensemble,
    subchannels: Vec<DabSubchannel>,
    scid: u8,
    /// extract PAD (DL / SLS) for all audio subchannels, not only `scid`
    pad_all: bool,
    #[debug(skip)]
    on_ensemble_update: Option<EnsembleUpdateCallback>,
    #[debug(skip)]
    on_aac_segment: Option<AacpSegmentCallback>,
    stats: DabStats,
}

impl DabSource {
    pub fn new(
        scid: Option<u8>,
        on_ensemble_update: Option<EnsembleUpdateCallback>,
        on_aac_segment: Option<AacpSegmentCallback>,
    ) -> Self {
        let stats = DabStats::new();
        DabSource {
            ensemble: Ensemble::new(),
            subchannels: Vec::new(),
            scid: scid.unwrap_or(0),
            pad_all: false,
            on_ensemble_update,
            on_aac_segment,
            stats,
        }
    }

    pub async fn feed(&mut self, data: &[u8]) {
        self.stats.feed(data);

        match Frame::from_bytes(data) {
            Ok(frame) => {
                for tag in &frame.tags {
                    match tag {
                        Tag::Deti(tag) => {
                            self.stats.fib_count += tag.fib_count as u64;
                            self.stats.fib_crc_errors += tag.fib_crc_errors as u64;

                            if self.ensemble.feed(tag).await {
                                if let Some(ref mut callback) = self.on_ensemble_update {
                                    callback(&self.ensemble);
                                }
                            }
                        }

                        // MSC subchannel data (DAB+ superframe / DAB MP2 slices)
                        Tag::Est(tag) => {
                            let scid = tag.value[0] >> 2;

                            let slice_data = &tag.value[3..];
                            let slice_len = (tag.len / 8).saturating_sub(3);

                            // the extractor depends on the codec signalled in FIG 0/2 (ASCTy).
                            // until it is known (or for non-audio subchannels) data is skipped.
                            let Some(codec) = self.ensemble.audio_codec(scid) else {
                                continue;
                            };

                            let extract_pad = self.pad_all || self.scid == scid;

                            let sc = match self.subchannels.iter_mut().position(|x| x.scid == scid)
                            {
                                Some(idx) => {
                                    let sc = &mut self.subchannels[idx];
                                    if sc.audio_extractor.codec() != codec {
                                        log::info!(
                                            "SubCh {}: audio codec changed to {:?}",
                                            scid,
                                            codec
                                        );
                                        *sc = DabSubchannel::new(scid, codec);
                                        sc.audio_extractor.set_extract_pad(extract_pad);
                                    }
                                    sc
                                }
                                None => {
                                    let mut sc = DabSubchannel::new(scid, codec);
                                    sc.audio_extractor.set_extract_pad(extract_pad);
                                    self.subchannels.push(sc);
                                    self.subchannels.last_mut().unwrap()
                                }
                            };

                            match sc
                                .audio_extractor
                                // .feed(&slice_data, slice_len)
                                .feed(&slice_data[..slice_len], slice_len)
                                .await
                            {
                                Ok(FeedResult::Complete(r)) => {
                                    // "inject" audio format into ensemble
                                    self.ensemble.update_audio_format(r.scid, r.audio_format);

                                    // audio frames
                                    for frame in r.frames {
                                        let audio_frame = AudioFrame::from_bytes(scid, codec, frame);
                                        if let Some(ref mut callback) = self.on_aac_segment {
                                            callback(&audio_frame);
                                        }
                                    }
                                }
                                Ok(FeedResult::Buffering) => {
                                    continue;
                                }
                                Err(err) => {
                                    log::warn!("Error feeding frame: {}", err);
                                }
                            }
                        }

                        // ignored tags
                        Tag::Ptr(_tag) => {}
                        Tag::Dmy(_tag) => {}

                        // unknown tags (at least to me...)
                        Tag::Fsst(_tag) => {}
                        Tag::Fptt(_tag) => {}
                        Tag::Fsid(_tag) => {} // unsupported tags
                                              /*
                                              tag => {
                                                  log::warn!("Unsupported tag: {:?}", tag);
                                              }
                                              */
                    }
                }
            }
            Err(err) => {
                self.stats.af_errors += 1;
                log::warn!("Error decoding frame: {:?}", err);
            }
        }
    }

    pub fn set_scid(&mut self, scid: u8) {
        self.scid = scid;
    }

    /// Extract PAD (DL / SLS) for all audio subchannels, not only the selected one.
    /// Applies to subchannels seen from now on, so call it before feeding data.
    pub fn set_extract_pad_all(&mut self, pad_all: bool) {
        self.pad_all = pad_all;
    }

    /// Reception statistics: EDI / AF layer and per audio subchannel.
    pub fn stats(&self) -> SourceStats {
        let mut subchannels: Vec<SubchannelStats> = self
            .subchannels
            .iter()
            .map(|sc| sc.audio_extractor.stats().clone())
            .collect();
        subchannels.sort_by_key(|s| s.scid);

        SourceStats {
            edi: self.stats.clone(),
            subchannels,
        }
    }

    pub fn reset(&mut self) {
        log::info!("DabSource: reset");
        self.ensemble.reset();
        self.subchannels.clear();
        self.stats = DabStats::new();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// AF packet with the given sequence number and payload, optionally with CRC
    fn af_frame(seq: u16, payload: &[u8], crc: bool) -> Vec<u8> {
        let mut f = b"AF".to_vec();
        f.extend_from_slice(&(payload.len() as u32).to_be_bytes());
        f.extend_from_slice(&seq.to_be_bytes());
        f.push(if crc { 0x90 } else { 0x10 }); // AR: CF flag, revision 1.0
        f.push(b'T'); // PT: tag items
        f.extend_from_slice(payload);
        if crc {
            let c = utils::calc_crc16_ccitt(&f);
            f.extend_from_slice(&c.to_be_bytes());
        }
        f
    }

    #[test]
    fn af_seq_gaps() {
        let mut s = DabStats::new();
        for seq in [10u16, 11, 12, 15, 16] {
            s.check_af(&af_frame(seq, &[0; 8], false));
        }
        assert_eq!(s.af_seq_gaps, 2); // 13, 14

        // wrap-around is continuous
        let mut s = DabStats::new();
        for seq in [0xFFFE, 0xFFFF, 0, 1] {
            s.check_af(&af_frame(seq, &[0; 8], false));
        }
        assert_eq!(s.af_seq_gaps, 0);

        // duplicate / restart (jump back) is not counted
        let mut s = DabStats::new();
        for seq in [100u16, 100, 5, 6] {
            s.check_af(&af_frame(seq, &[0; 8], false));
        }
        assert_eq!(s.af_seq_gaps, 0);
    }

    #[test]
    fn af_crc() {
        let mut s = DabStats::new();
        s.check_af(&af_frame(1, &[1, 2, 3, 4], true));
        assert_eq!(s.af_crc_errors, 0);

        let mut bad = af_frame(2, &[1, 2, 3, 4], true);
        bad[11] ^= 0x01; // corrupt payload
        s.check_af(&bad);
        assert_eq!(s.af_crc_errors, 1);

        // no CRC flag: not checked
        s.check_af(&af_frame(3, &[1, 2, 3, 4], false));
        assert_eq!(s.af_crc_errors, 1);
    }
}
