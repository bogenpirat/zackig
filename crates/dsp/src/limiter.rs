const CEILING: f32 = 0.98;
/// Share of the missing gain recovered per sample; about 50 ms at 48 kHz.
const RECOVERY: f32 = 1.0 / 2_400.0;

/// Turns the volume down when several loud voices add up, instead of distorting.
/// Reacts instantly and therefore adds no delay.
pub struct Limiter {
    gain: f32,
}

impl Limiter {
    pub fn new() -> Self {
        Self { gain: 1.0 }
    }

    pub fn process(&mut self, samples: &mut [f32]) {
        for sample in samples {
            self.gain += (1.0 - self.gain) * RECOVERY;
            let peak = sample.abs();
            if peak * self.gain > CEILING {
                self.gain = CEILING / peak;
            }
            *sample *= self.gain;
        }
    }
}

impl Default for Limiter {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quiet_audio_passes_unchanged_and_loud_audio_stays_in_range() {
        let mut limiter = Limiter::new();
        let mut quiet = [0.1, -0.9, 0.5];
        limiter.process(&mut quiet);
        assert_eq!(quiet, [0.1, -0.9, 0.5]);
        let mut loud: Vec<f32> = (0..1_000).map(|n| (n as f32 * 0.1).sin() * 8.0).collect();
        limiter.process(&mut loud);
        assert!(loud.iter().all(|s| s.abs() <= CEILING + 1e-4));
    }
}
