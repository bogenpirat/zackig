use std::f64::consts::PI;

const TAPS: usize = 16;
const PHASES: usize = 256;

/// Windowed-sinc resampler whose ratio can change from one sample to the next.
/// Delays the signal by 8 input samples (0.17 ms at 48 kHz).
pub struct Resampler {
    kernels: Box<[[f32; TAPS]]>,
    /// The last `TAPS` inputs, stored twice so that they are always contiguous somewhere.
    history: [f32; TAPS * 2],
    newest: usize,
    /// Position between two inputs. At 1.0 and above, more input is needed first.
    position: f64,
}

impl Resampler {
    /// `step` is the approximate input rate divided by the output rate.
    pub fn new(step: f64) -> Self {
        // Reducing the rate needs a lower cutoff, or high frequencies would fold back.
        let cutoff = (1.0 / step).min(1.0);
        Self {
            kernels: (0..=PHASES)
                .map(|phase| kernel(phase as f64 / PHASES as f64, cutoff))
                .collect(),
            history: [0.0; TAPS * 2],
            newest: 0,
            position: 1.0,
        }
    }

    /// Produces one output sample, taking as many inputs from `source` as it needs.
    pub fn next(&mut self, step: f64, mut source: impl FnMut() -> f32) -> f32 {
        while self.position >= 1.0 {
            self.push(source());
            self.position -= 1.0;
        }
        let output = self.interpolate();
        self.position += step;
        output
    }

    /// Converts a whole block, passing each output sample to `sink`.
    pub fn process(&mut self, step: f64, input: &[f32], mut sink: impl FnMut(f32)) {
        for &sample in input {
            self.push(sample);
            self.position -= 1.0;
            while self.position < 1.0 {
                sink(self.interpolate());
                self.position += step;
            }
        }
    }

    fn push(&mut self, sample: f32) {
        self.newest = (self.newest + 1) % TAPS;
        self.history[self.newest] = sample;
        self.history[self.newest + TAPS] = sample;
    }

    fn interpolate(&self) -> f32 {
        let phase = self.position * PHASES as f64;
        let index = phase as usize;
        let blend = (phase - index as f64) as f32;
        let window = &self.history[self.newest + 1..=self.newest + TAPS];
        let (a, b) = (&self.kernels[index], &self.kernels[index + 1]);
        let mut sum = 0.0;
        for tap in 0..TAPS {
            sum += window[tap] * (a[tap] + (b[tap] - a[tap]) * blend);
        }
        sum
    }
}

fn kernel(fraction: f64, cutoff: f64) -> [f32; TAPS] {
    let half = TAPS as f64 / 2.0;
    let taps: [f64; TAPS] = std::array::from_fn(|tap| {
        let x = tap as f64 - (half - 1.0) - fraction;
        // Blackman window, zero at both ends of the kernel.
        let w = (x / half).clamp(-1.0, 1.0) * PI;
        let window = 0.42 + 0.5 * w.cos() + 0.08 * (2.0 * w).cos();
        sinc(x * cutoff) * window
    });
    // Unit gain at every phase, otherwise the phase would modulate the volume.
    let sum: f64 = taps.iter().sum();
    taps.map(|tap| (tap / sum) as f32)
}

fn sinc(x: f64) -> f64 {
    if x == 0.0 {
        1.0
    } else {
        (PI * x).sin() / (PI * x)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Resamples a 1 kHz tone and returns the largest deviation from the ideal result.
    fn worst_error(input_rate: f64, output_rate: f64) -> f64 {
        let step = input_rate / output_rate;
        let mut resampler = Resampler::new(step);
        let mut n = 0.0;
        let mut worst: f64 = 0.0;
        for out in 0..5_000 {
            let actual = resampler.next(step, || {
                let sample = (2.0 * PI * 1_000.0 * n / input_rate).sin() as f32;
                n += 1.0;
                sample
            });
            // The first output is the first input delayed by half the kernel.
            let time = f64::from(out) / output_rate - (TAPS as f64 / 2.0) / input_rate;
            if time > 0.01 {
                let ideal = (2.0 * PI * 1_000.0 * time).sin();
                worst = worst.max((f64::from(actual) - ideal).abs());
            }
        }
        worst
    }

    #[test]
    fn tone_is_preserved_across_rates() {
        for (input, output) in [
            (48_000.0, 48_000.0),
            (44_100.0, 48_000.0),
            (48_000.0, 44_100.0),
            (48_000.0, 48_024.0),
            (96_000.0, 48_000.0),
        ] {
            let error = worst_error(input, output);
            assert!(error < 0.002, "{input} -> {output}: error {error}");
        }
    }

    #[test]
    fn block_conversion_yields_the_expected_amount() {
        let step = 44_100.0 / 48_000.0;
        let mut resampler = Resampler::new(step);
        let mut produced = 0;
        for _ in 0..100 {
            resampler.process(step, &[0.0; 441], |_| produced += 1);
        }
        assert!((47_999..=48_001).contains(&produced), "{produced}");
    }
}
