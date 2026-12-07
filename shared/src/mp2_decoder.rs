//! MPEG-1 / MPEG-2 LSF Audio Layer II decoder (DAB), backed by symphonia.
//!
//! Input: complete frames as produced by [`crate::dab::mp2::Mp2Extractor`]
//! (header .. F-PAD). PAD / ancillary data is ignored by the decoder.

use std::borrow::Cow;

use crate::dab::mp2::{Mp2Header, BITRATES_MPEG2_L2};
use symphonia::core::audio::SampleBuffer;
use symphonia::core::codecs::{CodecParameters, Decoder, DecoderOptions, CODEC_TYPE_MP2};
use symphonia::core::errors::Error;
use symphonia::core::formats::Packet;

/// Samples per Layer II frame.
const FRAME_SAMPLES: u64 = 1152;

#[derive(Debug, Clone)]
pub struct DecodedAudio {
    pub samplerate: u32,
    pub channels: usize,
    /// interleaved
    pub samples: Vec<f32>,
}

pub struct Mp2Decoder {
    decoder: Box<dyn Decoder>,
    /// (samplerate, channels) the current decoder instance was used with
    spec: Option<(u32, u8)>,
    ts: u64,
}

impl std::fmt::Debug for Mp2Decoder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Mp2Decoder")
            .field("spec", &self.spec)
            .field("ts", &self.ts)
            .finish()
    }
}

impl Mp2Decoder {
    pub fn new() -> Result<Self, Error> {
        Ok(Self {
            decoder: Self::make_decoder()?,
            spec: None,
            ts: 0,
        })
    }

    fn make_decoder() -> Result<Box<dyn Decoder>, Error> {
        let mut params = CodecParameters::new();
        params.for_codec(CODEC_TYPE_MP2);
        symphonia::default::get_codecs().make(&params, &DecoderOptions::default())
    }

    /// Decode one complete Layer II frame (incl. header). The frame length has
    /// to match the header exactly, otherwise the decoder rejects it.
    pub fn decode(&mut self, frame: &[u8]) -> Result<DecodedAudio, Error> {
        // symphonia locks its output buffer to the signal spec of the first frame
        // and rejects any other spec afterwards ("invalid audio buffer signal spec
        // for packet") - `Decoder::reset` does not clear it. so a new decoder is
        // created whenever sample rate or channel count change (e.g. switching
        // from a 24 kHz to a 48 kHz service, or mono to stereo).
        if let Some(h) = Mp2Header::parse(frame) {
            let spec = (h.samplerate, h.channels());
            if self.spec != Some(spec) {
                if self.spec.is_some() {
                    self.decoder = Self::make_decoder()?;
                    self.ts = 0;
                }
                self.spec = Some(spec);
            }
        }

        let frame = lsf_bitrate_workaround(frame);
        let packet = Packet::new_from_slice(0, self.ts, FRAME_SAMPLES, &frame);
        self.ts += FRAME_SAMPLES;

        let decoded = self.decoder.decode(&packet)?;

        let spec = *decoded.spec();
        let mut buf = SampleBuffer::<f32>::new(decoded.capacity() as u64, spec);
        buf.copy_interleaved_ref(decoded);

        Ok(DecodedAudio {
            samplerate: spec.rate,
            channels: spec.channels.count(),
            samples: buf.samples().to_vec(),
        })
    }

    /// Start over - e.g. when switching services. Creates a fresh decoder
    /// instance, as `Decoder::reset` keeps the locked signal spec.
    pub fn reset(&mut self) {
        match Self::make_decoder() {
            Ok(decoder) => self.decoder = decoder,
            Err(_) => self.decoder.reset(),
        }
        self.spec = None;
        self.ts = 0;
    }
}

/// Work around symphonia (0.5.4 - 0.6.1) rejecting valid MPEG-2 LSF frames.
///
/// symphonia applies MPEG-1's Layer II rule "no stereo at 32 / 48 / 56 / 80 kbit/s"
/// to MPEG-2 LSF (24 kHz) frames too, where these combinations are legal. Such
/// frames fail with "invalid Layer 2 bitrate for non-mono channel mode" (= silence).
///
/// For LSF, the bitrate only determines the frame length - the bit allocation
/// table is fixed (ISO/IEC 13818-3, B.1). So the header's bitrate is rewritten to
/// the next accepted one and the frame is zero-padded to the matching length;
/// the decoder ignores the trailing (ancillary) bytes and does not check the CRC.
fn lsf_bitrate_workaround(frame: &[u8]) -> Cow<'_, [u8]> {
    let Some(h) = Mp2Header::parse(frame) else {
        return Cow::Borrowed(frame);
    };

    if h.mpeg1 || h.channels() == 1 {
        return Cow::Borrowed(frame);
    }

    let replacement: u16 = match h.bitrate {
        32 => 40,
        48 | 56 => 64,
        80 => 96,
        _ => return Cow::Borrowed(frame),
    };

    let Some(idx) = BITRATES_MPEG2_L2.iter().position(|&b| b == replacement) else {
        return Cow::Borrowed(frame);
    };

    let new_len = Mp2Header {
        bitrate: replacement,
        ..h
    }
    .frame_len();

    let mut patched = frame.to_vec();
    patched[2] = ((idx as u8) << 4) | (patched[2] & 0x0F);
    patched.resize(new_len.max(frame.len()), 0);

    Cow::Owned(patched)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// MPEG-2 LSF, Layer II, CRC, 24 kHz, given bitrate index & mode bits
    fn lsf_frame(br_idx: u8, mode: u8) -> Vec<u8> {
        let h = [0xFF, 0xF4, (br_idx << 4) | (1 << 2), mode << 6];
        let len = Mp2Header::parse(&h).unwrap().frame_len();
        let mut f = vec![0xAB; len];
        f[..4].copy_from_slice(&h);
        f
    }

    #[test]
    fn patches_lsf_joint_stereo_48() {
        let f = lsf_frame(6, 0b01); // 48 kbit/s joint stereo, 288 bytes
        assert_eq!(f.len(), 288);

        let p = lsf_bitrate_workaround(&f);
        let h = Mp2Header::parse(&p).unwrap();
        assert_eq!(h.bitrate, 64);
        assert_eq!(h.mode, f_mode(&f));
        assert_eq!(p.len(), h.frame_len()); // 384
        assert_eq!(&p[4..288], &f[4..288]); // payload untouched
        assert!(p[288..].iter().all(|&b| b == 0));
    }

    fn f_mode(f: &[u8]) -> crate::dab::mp2::ChannelMode {
        Mp2Header::parse(f).unwrap().mode
    }

    #[test]
    fn patches_all_affected_rates() {
        for (idx, expected) in [(4u8, 40u16), (6, 64), (7, 64), (9, 96)] {
            let f = lsf_frame(idx, 0b00);
            let p = lsf_bitrate_workaround(&f);
            let h = Mp2Header::parse(&p).unwrap();
            assert_eq!(h.bitrate, expected);
            assert_eq!(p.len(), h.frame_len());
        }
    }

    #[test]
    fn leaves_other_frames_alone() {
        // LSF 64 kbit/s stereo - accepted by symphonia
        let f = lsf_frame(8, 0b00);
        assert!(matches!(lsf_bitrate_workaround(&f), Cow::Borrowed(_)));
        // LSF 48 kbit/s mono
        let f = lsf_frame(6, 0b11);
        assert!(matches!(lsf_bitrate_workaround(&f), Cow::Borrowed(_)));
        // MPEG-1 48 kHz 128 kbit/s stereo
        let f = [0xFF, 0xFD, 0x84, 0x00];
        assert!(matches!(lsf_bitrate_workaround(&f), Cow::Borrowed(_)));
    }
}
