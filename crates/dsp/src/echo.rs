use crate::SAMPLE_RATE;
use sonora::config::EchoCanceller as EchoConfig;
use sonora::{AudioProcessing, Config, StreamConfig};

/// Removes what the loudspeakers play from the microphone signal.
///
/// Only needed without headphones, and expensive: it works on 10 ms frames and delays
/// the voice by another [`Self::FILTER_DELAY`] samples.
pub struct EchoCanceller {
    processor: AudioProcessing,
    microphone: Frame,
    reference: Frame,
}

/// Collects samples until a whole frame is available.
struct Frame {
    samples: [f32; EchoCanceller::FRAME],
    len: usize,
}

impl Frame {
    fn new() -> Self {
        Self {
            samples: [0.0; EchoCanceller::FRAME],
            len: 0,
        }
    }

    /// Returns `true` when the frame is complete and has to be processed.
    fn push(&mut self, sample: f32) -> bool {
        self.samples[self.len] = sample;
        self.len = (self.len + 1) % EchoCanceller::FRAME;
        self.len == 0
    }
}

impl EchoCanceller {
    const FRAME: usize = SAMPLE_RATE as usize / 100;
    /// Delay of the filters inside (9 ms), on top of waiting for a full frame.
    pub const FILTER_DELAY: usize = 430;

    pub fn new() -> Self {
        let format = StreamConfig::new(SAMPLE_RATE, 1);
        let config = Config {
            echo_canceller: Some(EchoConfig::default()),
            ..Config::default()
        };
        Self {
            processor: AudioProcessing::builder()
                .config(config)
                .capture_config(format)
                .render_config(format)
                .build(),
            microphone: Frame::new(),
            reference: Frame::new(),
        }
    }

    /// Adds a sample that is about to be played by the loudspeakers.
    pub fn push_reference(&mut self, sample: f32) {
        if self.reference.push(sample) {
            let mut unused = [0.0; Self::FRAME];
            // Can only fail for wrong frame sizes, which the types here rule out.
            let _ = self
                .processor
                .process_render_f32(&[&self.reference.samples], &mut [&mut unused]);
        }
    }

    /// Adds recorded samples. Finished audio is appended to `output` in whole frames.
    pub fn process(&mut self, recorded: &[f32], output: &mut Vec<f32>) {
        for &sample in recorded {
            if self.microphone.push(sample) {
                let mut clean = [0.0; Self::FRAME];
                let _ = self
                    .processor
                    .process_capture_f32(&[&self.microphone.samples], &mut [&mut clean]);
                output.extend_from_slice(&clean);
            }
        }
    }

    /// Recorded samples waiting for their frame to fill up.
    pub fn buffered(&self) -> usize {
        self.microphone.len
    }
}

impl Default for EchoCanceller {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f32::consts::TAU;

    /// Noise in syllable-like bursts, which resembles speech to the canceller.
    fn voice(seconds: usize) -> Vec<f32> {
        let mut state = 1_u32;
        let mut smooth = 0.0;
        (0..seconds * SAMPLE_RATE as usize)
            .map(|n| {
                state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let noise = (state >> 16) as f32 / 32_768.0 - 1.0;
                smooth += (noise - smooth) * 0.3;
                let syllables = (TAU * 3.0 * n as f32 / SAMPLE_RATE as f32).sin().max(0.0);
                smooth * syllables * 0.5
            })
            .collect()
    }

    fn energy(samples: &[f32]) -> f32 {
        samples.iter().map(|s| s * s).sum::<f32>() / samples.len() as f32
    }

    /// The microphone hears `near` plus an echo of `far`, 35 ms later and from two paths.
    fn run(far: &[f32], near: &[f32]) -> Vec<f32> {
        let mut canceller = EchoCanceller::new();
        let mut output = Vec::new();
        let delayed = |n: usize, by: usize| if n >= by { far[n - by] } else { 0.0 };
        for start in (0..far.len()).step_by(128) {
            let range = start..(start + 128).min(far.len());
            range.clone().for_each(|n| canceller.push_reference(far[n]));
            let recorded: Vec<f32> = range
                .map(|n| near[n] + 0.4 * delayed(n, 1_680) + 0.15 * delayed(n, 2_100))
                .collect();
            canceller.process(&recorded, &mut output);
        }
        output
    }

    #[test]
    fn echo_is_removed() {
        let far = voice(10);
        let output = run(&far, &vec![0.0; far.len()]);
        let late = far.len() / 2..output.len();
        let reduction_db =
            10.0 * (energy(&far[late.clone()]) * 0.18 / energy(&output[late]).max(1e-12)).log10();
        println!("echo reduced by {reduction_db:.0} dB");
        assert!(reduction_db > 25.0, "only {reduction_db} dB");
    }

    #[test]
    fn own_voice_passes_with_known_delay() {
        let near = voice(4);
        let output = run(&vec![0.0; near.len()], &near);
        let range = 96_000..120_000;
        let best = (0..1_000)
            .map(|delay| {
                let pairs = range.clone().map(|n| output[n] * near[n - delay]);
                (delay, pairs.sum::<f32>())
            })
            .max_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(delay, _)| delay);
        println!("filter delay {best:?} samples");
        let kept = energy(&output[range.clone()]) / energy(&near[range]);
        assert!((0.5..2.0).contains(&kept), "volume changed by {kept}");
        assert!(best.is_some_and(|delay| delay.abs_diff(EchoCanceller::FILTER_DELAY) < 5));
    }
}
