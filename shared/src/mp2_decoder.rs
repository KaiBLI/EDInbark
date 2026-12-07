//! MPEG-1 / MPEG-2 LSF Audio Layer II decoder (DAB), backed by symphonia.
//!
//! Input: complete frames as produced by [`crate::dab::mp2::Mp2Extractor`]
//! (header .. F-PAD). PAD / ancillary data is ignored by the decoder.

use crate::dab::mp2::Mp2Header;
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

        let packet = Packet::new_from_slice(0, self.ts, FRAME_SAMPLES, frame);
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
