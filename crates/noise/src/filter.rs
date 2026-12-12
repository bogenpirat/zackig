use crate::{Denoiser, FRAME, Frame};
use rustfft::num_complex::Complex32;
use rustfft::{Fft, FftPlanner};
use std::f32::consts::PI;
use std::sync::Arc;

const TAPS: usize = 256;
const FFT_SIZE: usize = 1_024;
const BINS: usize = FFT_SIZE / 2 + 1;
/// Audio that one adjustment looks at.
const WINDOW: usize = 2 * FRAME;
/// Samples after which a new filter has fully replaced the previous one.
const FADE: usize = 120;
/// Full removal sounds unnatural when it constantly comes and goes (-30 dB).
const LOWEST_GAIN: f32 = 0.03;

/// The weights of a [`LiveFilter`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Filter([f32; TAPS]);

impl Filter {
    /// Lets everything through unchanged.
    pub const PASS: Self = {
        let mut taps = [0.0; TAPS];
        taps[0] = 1.0;
        Self(taps)
    };
}

/// Filters audio without delaying it. Never allocates.
pub struct LiveFilter {
    current: Filter,
    next: Filter,
    /// Samples since `next` was set.
    faded: usize,
    /// The latest inputs, each stored twice so that a whole run of them is always in a row.
    history: [f32; 2 * TAPS],
    position: usize,
}

impl LiveFilter {
    pub fn new() -> Self {
        Self {
            current: Filter::PASS,
            next: Filter::PASS,
            faded: FADE,
            history: [0.0; 2 * TAPS],
            position: 0,
        }
    }

    /// Whether the previous adjustment is complete, so that another one may follow.
    pub fn is_settled(&self) -> bool {
        self.faded >= FADE
    }

    /// Changes over to `filter` gradually.
    pub fn adjust(&mut self, filter: Filter) {
        self.current = self.next;
        self.next = filter;
        self.faded = 0;
    }

    pub fn process(&mut self, samples: &mut [f32]) {
        for sample in samples {
            // Moving backwards puts the newest sample first.
            self.position = (self.position + TAPS - 1) % TAPS;
            self.history[self.position] = *sample;
            self.history[self.position + TAPS] = *sample;
            let recent = &self.history[self.position..self.position + TAPS];
            *sample = apply(&self.next, recent);
            if self.faded < FADE {
                self.faded += 1;
                let share = self.faded as f32 / FADE as f32;
                let previous = apply(&self.current, recent);
                *sample = previous + (*sample - previous) * share;
            }
        }
    }
}

impl Default for LiveFilter {
    fn default() -> Self {
        Self::new()
    }
}

/// Written so that the compiler can calculate several products at once.
fn apply(filter: &Filter, recent: &[f32]) -> f32 {
    let mut sums = [0.0; 8];
    let blocks = filter.0.as_chunks::<8>().0.iter();
    for (taps, samples) in blocks.zip(recent.as_chunks::<8>().0) {
        for ((sum, tap), sample) in sums.iter_mut().zip(taps).zip(samples) {
            *sum += tap * sample;
        }
    }
    sums.iter().sum()
}

/// Compares audio before and after noise removal and builds a filter with the same effect.
pub struct FilterDesigner {
    noisy: [f32; WINDOW + Denoiser::DELAY],
    clean: [f32; WINDOW],
    window: [f32; WINDOW],
    forward: Arc<dyn Fft<f32>>,
    inverse: Arc<dyn Fft<f32>>,
}

impl FilterDesigner {
    pub fn new() -> Self {
        let mut planner = FftPlanner::new();
        Self {
            noisy: [0.0; WINDOW + Denoiser::DELAY],
            clean: [0.0; WINDOW],
            window: std::array::from_fn(|n| (PI * (n as f32 + 0.5) / WINDOW as f32).sin().powi(2)),
            forward: planner.plan_fft_forward(FFT_SIZE),
            inverse: planner.plan_fft_inverse(FFT_SIZE),
        }
    }

    /// Takes the input and the output of one [`Denoiser::process`] call.
    pub fn design(&mut self, noisy: &Frame, clean: &Frame) -> Filter {
        append(&mut self.noisy, noisy);
        append(&mut self.clean, clean);
        // The same moment in both signals: the cleaned one lags behind.
        let before = self.power(&self.noisy[..WINDOW]);
        let after = self.power(&self.clean);
        let mut log_gains = [Complex32::ZERO; FFT_SIZE];
        for bin in 0..BINS {
            // Wider bands at high frequencies, like human hearing.
            let reach = 1 + bin / 12;
            let band = bin.saturating_sub(reach)..(bin + reach + 1).min(BINS);
            let before: f32 = before[band.clone()].iter().sum();
            let after: f32 = after[band].iter().sum();
            let gain = (after / (before + 1e-9)).sqrt().clamp(LOWEST_GAIN, 1.0);
            log_gains[bin].re = gain.ln();
            log_gains[(FFT_SIZE - bin) % FFT_SIZE].re = gain.ln();
        }
        self.minimum_phase(log_gains)
    }

    fn power(&self, samples: &[f32]) -> [f32; BINS] {
        let mut spectrum = [Complex32::ZERO; FFT_SIZE];
        for ((bin, sample), weight) in spectrum.iter_mut().zip(samples).zip(&self.window) {
            bin.re = sample * weight;
        }
        self.forward.process(&mut spectrum);
        std::array::from_fn(|bin| spectrum[bin].norm_sqr())
    }

    /// Of all filters with these gains, builds the one that delays the signal least. The
    /// textbook method: fold the cepstrum so that only its causal part remains.
    fn minimum_phase(&self, mut spectrum: [Complex32; FFT_SIZE]) -> Filter {
        self.inverse.process(&mut spectrum);
        for (n, value) in spectrum.iter_mut().enumerate() {
            let folded = match n {
                0 => 1.0,
                _ if n == FFT_SIZE / 2 => 1.0,
                _ if n < FFT_SIZE / 2 => 2.0,
                _ => 0.0,
            };
            *value = Complex32::new(value.re * folded / FFT_SIZE as f32, 0.0);
        }
        self.forward.process(&mut spectrum);
        spectrum.iter_mut().for_each(|value| *value = value.exp());
        self.inverse.process(&mut spectrum);
        Filter(std::array::from_fn(|n| spectrum[n].re / FFT_SIZE as f32))
    }
}

impl Default for FilterDesigner {
    fn default() -> Self {
        Self::new()
    }
}

/// Moves older samples out at the front.
fn append(samples: &mut [f32], frame: &Frame) {
    samples.copy_within(FRAME.., 0);
    let start = samples.len() - FRAME;
    samples[start..].copy_from_slice(frame);
}
