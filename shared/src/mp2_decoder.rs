//! MPEG-1 / MPEG-2 LSF Audio Layer II decoder (DAB), backed by symphonia.
//!
//! Input: complete frames as produced by [`crate::dab::mp2::Mp2Extractor`]
//! (header .. F-PAD). PAD / ancillary data is ignored by the decoder.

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
    ts: u64,
}

impl std::fmt::Debug for Mp2Decoder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Mp2Decoder").field("ts", &self.ts).finish()
    }
}

impl Mp2Decoder {
    pub fn new() -> Result<Self, Error> {
        let mut params = CodecParameters::new();
        params.for_codec(CODEC_TYPE_MP2);

        let decoder = symphonia::default::get_codecs().make(&params, &DecoderOptions::default())?;

        Ok(Self { decoder, ts: 0 })
    }

    /// Decode one complete Layer II frame (incl. header). The frame length has
    /// to match the header exactly, otherwise the decoder rejects it.
    pub fn decode(&mut self, frame: &[u8]) -> Result<DecodedAudio, Error> {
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

    pub fn reset(&mut self) {
        self.decoder.reset();
        self.ts = 0;
    }
}
