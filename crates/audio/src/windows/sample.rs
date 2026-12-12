//! Conversion between device sample layouts and mono `f32`.

use super::{Error, Result};
use wasapi::{SampleType, WaveFormat};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Encoding {
    F32,
    I16,
    I24,
    /// Also covers 24-bit samples stored in the upper bits of 32.
    I32,
}

/// How samples are laid out in a device buffer.
#[derive(Debug, Clone, Copy)]
pub struct Layout {
    encoding: Encoding,
    channels: usize,
}

impl Layout {
    pub fn of(format: &WaveFormat) -> Result<Self> {
        let kind = format.get_subformat()?;
        let encoding = match (kind, format.get_bitspersample()) {
            (SampleType::Float, 32) => Encoding::F32,
            (SampleType::Int, 16) => Encoding::I16,
            (SampleType::Int, 24) => Encoding::I24,
            (SampleType::Int, 32) => Encoding::I32,
            _ => return Err(Error::UnsupportedFormat),
        };
        Ok(Self {
            encoding,
            channels: usize::from(format.get_nchannels()),
        })
    }

    pub fn bytes_per_frame(self) -> usize {
        self.channels * self.encoding.bytes()
    }

    /// Averages all channels of each frame into `mono`.
    pub fn decode_to_mono(self, bytes: &[u8], mono: &mut [f32]) {
        let scale = 1.0 / self.channels as f32;
        let frames = bytes.chunks_exact(self.bytes_per_frame());
        for (out, frame) in mono.iter_mut().zip(frames) {
            let samples = frame.chunks_exact(self.encoding.bytes());
            *out = scale * samples.map(|s| self.encoding.read(s)).sum::<f32>();
        }
    }

    /// Writes `mono` to the front left and right channels and silences the rest.
    pub fn encode_from_mono(self, mono: &[f32], bytes: &mut [u8]) {
        let frames = bytes.chunks_exact_mut(self.bytes_per_frame());
        for (&value, frame) in mono.iter().zip(frames) {
            let samples = frame.chunks_exact_mut(self.encoding.bytes());
            for (channel, sample) in samples.enumerate() {
                self.encoding
                    .write(if channel < 2 { value } else { 0.0 }, sample);
            }
        }
    }
}

impl Encoding {
    fn bytes(self) -> usize {
        match self {
            Self::I16 => 2,
            Self::I24 => 3,
            Self::F32 | Self::I32 => 4,
        }
    }

    fn read(self, b: &[u8]) -> f32 {
        match self {
            Self::F32 => f32::from_le_bytes([b[0], b[1], b[2], b[3]]),
            Self::I16 => f32::from(i16::from_le_bytes([b[0], b[1]])) / 32_768.0,
            Self::I24 => i32::from_le_bytes([0, b[0], b[1], b[2]]) as f32 / 2_147_483_648.0,
            Self::I32 => i32::from_le_bytes([b[0], b[1], b[2], b[3]]) as f32 / 2_147_483_648.0,
        }
    }

    fn write(self, value: f32, out: &mut [u8]) {
        // Float-to-int casts saturate, so full scale cannot wrap around.
        let full_scale_i32 = (f64::from(value) * 2_147_483_648.0) as i32;
        match self {
            Self::F32 => out.copy_from_slice(&value.to_le_bytes()),
            Self::I16 => out.copy_from_slice(&((value * 32_768.0) as i16).to_le_bytes()),
            Self::I24 => out.copy_from_slice(&full_scale_i32.to_le_bytes()[1..]),
            Self::I32 => out.copy_from_slice(&full_scale_i32.to_le_bytes()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn layout(encoding: Encoding, channels: usize) -> Layout {
        Layout { encoding, channels }
    }

    #[test]
    fn every_encoding_survives_a_round_trip() {
        let input = [0.0, 0.5, -0.5, 0.25, -1.0];
        for encoding in [Encoding::F32, Encoding::I16, Encoding::I24, Encoding::I32] {
            let layout = layout(encoding, 2);
            let mut bytes = vec![0; input.len() * layout.bytes_per_frame()];
            let mut output = [9.0; 5];
            layout.encode_from_mono(&input, &mut bytes);
            layout.decode_to_mono(&bytes, &mut output);
            assert_eq!(output, input, "{encoding:?}");
        }
    }

    #[test]
    fn overload_saturates_instead_of_wrapping() {
        for encoding in [Encoding::I16, Encoding::I24, Encoding::I32] {
            let layout = layout(encoding, 1);
            let mut bytes = vec![0; layout.bytes_per_frame()];
            let mut output = [0.0];
            layout.encode_from_mono(&[1.5], &mut bytes);
            layout.decode_to_mono(&bytes, &mut output);
            assert!(output[0] > 0.999, "{encoding:?} gave {}", output[0]);
        }
    }

    #[test]
    fn surround_devices_only_play_on_the_front_pair() {
        let layout = layout(Encoding::I16, 8);
        let mut bytes = vec![0xFF; layout.bytes_per_frame()];
        layout.encode_from_mono(&[0.5], &mut bytes);
        let channels: Vec<i16> = bytes
            .as_chunks::<2>()
            .0
            .iter()
            .map(|b| i16::from_le_bytes([b[0], b[1]]))
            .collect();
        assert_eq!(channels, [16_384, 16_384, 0, 0, 0, 0, 0, 0]);
    }
}
