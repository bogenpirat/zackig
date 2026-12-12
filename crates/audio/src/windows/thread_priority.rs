use windows::Win32::Foundation::HANDLE;
use windows::Win32::System::Threading::{
    AvRevertMmThreadCharacteristics, AvSetMmThreadCharacteristicsW,
};
use windows::core::w;

/// Runs the current thread at Windows "Pro Audio" priority until dropped.
pub struct RealtimeGuard {
    handle: Option<HANDLE>,
}

impl RealtimeGuard {
    /// Falls back to normal priority if Windows refuses, for example because the
    /// multimedia scheduler service is disabled. Audio still works, less robustly.
    pub fn enter() -> Self {
        let mut task_index = 0;
        let handle =
            unsafe { AvSetMmThreadCharacteristicsW(w!("Pro Audio"), &mut task_index) }.ok();
        Self { handle }
    }

    pub fn is_active(&self) -> bool {
        self.handle.is_some()
    }
}

impl Drop for RealtimeGuard {
    fn drop(&mut self) {
        if let Some(handle) = self.handle {
            let _ = unsafe { AvRevertMmThreadCharacteristics(handle) };
        }
    }
}
