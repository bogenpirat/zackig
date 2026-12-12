use std::sync::OnceLock;
use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};

/// The system's high-resolution clock in 100 ns units.
///
/// WASAPI stamps captured audio with the same clock, so the two can be subtracted.
pub fn now_hns() -> u64 {
    static FREQUENCY: OnceLock<u64> = OnceLock::new();
    let frequency = *FREQUENCY.get_or_init(|| {
        let mut value = 0;
        // Cannot fail on any Windows version this program supports.
        let _ = unsafe { QueryPerformanceFrequency(&mut value) };
        (value as u64).max(1)
    });
    let mut ticks = 0;
    let _ = unsafe { QueryPerformanceCounter(&mut ticks) };
    (ticks as u128 * 10_000_000 / u128::from(frequency)) as u64
}
