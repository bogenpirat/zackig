//! Removes background noise from a voice, using the low-latency version of DeepFilterNet3.
//!
//! The model needs whole frames and a lot of computing time. There are two ways to use it:
//!
//! - Play what [`Denoiser`] returns. This is the cleanest result, but it arrives late.
//! - Send the voice through a [`LiveFilter`], which adds no delay, and let the model adjust
//!   that filter through a [`FilterDesigner`]. Noise that starts suddenly gets through until
//!   the next adjustment.

mod denoiser;
mod filter;

pub use denoiser::Denoiser;
pub use filter::{Filter, FilterDesigner, LiveFilter};

use zackig_dsp::SAMPLE_RATE;

/// Samples the model processes at a time (10 ms).
pub const FRAME: usize = SAMPLE_RATE as usize / 100;

pub type Frame = [f32; FRAME];

#[cfg(test)]
mod tests;
