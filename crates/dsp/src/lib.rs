//! Audio processing without any device or network access.
//!
//! Nothing here allocates after construction, so all of it may run on audio threads.

mod conceal;
mod echo;
mod gate;
mod jitter;
mod limiter;
mod resample;

pub use echo::EchoCanceller;
pub use gate::{Gate, GateMode, Transmit};
pub use jitter::{JitterBuffer, JitterStats};
pub use limiter::Limiter;
pub use resample::Resampler;

/// Sample rate used for everything except the devices themselves.
pub const SAMPLE_RATE: u32 = 48_000;
