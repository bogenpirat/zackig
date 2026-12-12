const HISTORY: usize = 1_024;
/// Fundamental frequencies from 80 to 500 Hz, which covers human voices.
const PERIODS: std::ops::Range<usize> = 96..600;
const COMPARED: usize = 240;
/// Repeating a waveform for longer than this sounds robotic.
const FADE_OUT: usize = 960;
const CROSSFADE: usize = 64;

/// Hides missing audio by repeating the last pitch period while fading it out.
pub struct Concealer {
    recent: [f32; HISTORY],
    next: usize,
    /// The last audio before the gap, oldest first.
    frozen: [f32; HISTORY],
    period: usize,
    /// Samples synthesised in the current gap. Zero outside of gaps.
    concealed: usize,
    /// Samples left until real audio has fully taken over again.
    crossfade: usize,
}

impl Concealer {
    pub fn new() -> Self {
        Self {
            recent: [0.0; HISTORY],
            next: 0,
            frozen: [0.0; HISTORY],
            period: PERIODS.start,
            concealed: 0,
            crossfade: 0,
        }
    }

    /// Passes a sample through, or invents one if it is missing.
    pub fn next(&mut self, sample: Option<f32>) -> f32 {
        let output = match sample {
            Some(sample) if self.concealed == 0 => sample,
            Some(sample) => {
                let weight = self.crossfade as f32 / CROSSFADE as f32;
                let mixed = sample + (self.synthesise() - sample) * weight;
                self.crossfade = self.crossfade.saturating_sub(1);
                if self.crossfade == 0 {
                    self.concealed = 0;
                }
                mixed
            }
            None => {
                if self.concealed == 0 {
                    self.begin_gap();
                }
                self.crossfade = CROSSFADE;
                self.synthesise()
            }
        };
        self.recent[self.next] = output;
        self.next = (self.next + 1) % HISTORY;
        output
    }

    fn begin_gap(&mut self) {
        let (newer, older) = self.recent.split_at(self.next);
        self.frozen[..older.len()].copy_from_slice(older);
        self.frozen[older.len()..].copy_from_slice(newer);
        self.period = pitch_period(&self.frozen);
    }

    fn synthesise(&mut self) -> f32 {
        let start = HISTORY - self.period;
        let sample = self.frozen[start + self.concealed % self.period];
        let gain = 1.0 - self.concealed as f32 / FADE_OUT as f32;
        self.concealed += 1;
        sample * gain.max(0.0)
    }
}

/// The distance at which the end of `audio` resembles itself most.
fn pitch_period(audio: &[f32; HISTORY]) -> usize {
    let similarity = |period: usize| {
        let end = &audio[HISTORY - COMPARED..];
        let earlier = &audio[HISTORY - COMPARED - period..][..COMPARED];
        let (mut product, mut energy) = (0.0, 1e-9);
        // Every other sample is enough to find the pitch and halves the work.
        for (a, b) in end.iter().zip(earlier).step_by(2) {
            product += a * b;
            energy += b * b;
        }
        product / energy.sqrt()
    };
    PERIODS
        .step_by(2)
        .map(|period| (period, similarity(period)))
        .max_by(|a, b| a.1.total_cmp(&b.1))
        .map_or(PERIODS.start, |(period, _)| period)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f32::consts::TAU;

    fn tone(n: usize) -> f32 {
        (TAU * 200.0 * n as f32 / 48_000.0).sin()
    }

    #[test]
    fn intact_audio_is_untouched() {
        let mut concealer = Concealer::new();
        for n in 0..5_000 {
            assert_eq!(concealer.next(Some(tone(n))), tone(n));
        }
    }

    #[test]
    fn short_gap_in_a_tone_is_filled_without_clicks() {
        let mut concealer = Concealer::new();
        let output: Vec<f32> = (0..5_000)
            .map(|n| concealer.next((!(3_000..3_128).contains(&n)).then(|| tone(n))))
            .collect();
        // The steepest step of the clean tone is 0.026 per sample.
        for pair in output[1_000..].windows(2) {
            assert!((pair[1] - pair[0]).abs() < 0.06, "click of {pair:?}");
        }
        let gap_peak = output[3_000..3_128]
            .iter()
            .fold(0.0_f32, |m, s| m.max(s.abs()));
        assert!(gap_peak > 0.5, "gap was left silent");
        assert_eq!(output[4_000], tone(4_000));
    }

    #[test]
    fn long_gap_fades_to_silence() {
        let mut concealer = Concealer::new();
        for n in 0..2_000 {
            concealer.next(Some(tone(n)));
        }
        let last = (0..FADE_OUT + 10).map(|_| concealer.next(None)).last();
        assert_eq!(last.map(f32::abs), Some(0.0));
    }
}
