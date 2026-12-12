//! Push-to-talk that works while another program, such as a game, has the focus.

use serde::{Deserialize, Serialize};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU16, Ordering::Relaxed};
use std::thread;
use std::time::Duration;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, GetKeyNameTextW, MAPVK_VK_TO_VSC_EX, MapVirtualKeyW,
};
use zackig_client::Controls;

/// Short enough that nobody notices it, long enough to cost nothing.
const POLL_INTERVAL: Duration = Duration::from_millis(3);
const IDLE_INTERVAL: Duration = Duration::from_millis(100);
/// Left and right mouse button, which the window itself needs.
const RESERVED: std::ops::RangeInclusive<u16> = 1..=2;
const ESCAPE: u16 = 0x1B;
/// Codes for "any shift" and the like, which accompany the specific left or right key.
const GENERIC_MODIFIERS: std::ops::RangeInclusive<u16> = 0x10..=0x12;

/// A keyboard key or mouse button, as a Windows virtual key code.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TalkKey(pub u16);

impl TalkKey {
    /// The first suitable key being held right now.
    pub fn currently_pressed() -> Option<Self> {
        (1..=254)
            .filter(|code| {
                !RESERVED.contains(code) && !GENERIC_MODIFIERS.contains(code) && *code != ESCAPE
            })
            .map(Self)
            .find(|key| key.is_pressed())
    }

    fn is_pressed(self) -> bool {
        // The highest bit, and thereby the sign, tells whether the key is down.
        unsafe { GetAsyncKeyState(i32::from(self.0)) < 0 }
    }

    /// The name in the language of the keyboard layout.
    pub fn name(self) -> String {
        match self.0 {
            4 => return "Middle mouse button".into(),
            5 => return "Mouse button 4".into(),
            6 => return "Mouse button 5".into(),
            _ => {}
        }
        let scan_code = unsafe { MapVirtualKeyW(u32::from(self.0), MAPVK_VK_TO_VSC_EX) };
        let is_extended = scan_code & 0xFF00 != 0;
        let description = (scan_code & 0xFF) << 16 | u32::from(is_extended) << 24;
        let mut name = [0; 64];
        let len = unsafe { GetKeyNameTextW(description as i32, &mut name) };
        match usize::try_from(len) {
            Ok(len) if len > 0 => String::from_utf16_lossy(&name[..len]),
            _ => format!("Key {}", self.0),
        }
    }
}

/// Watches the talk key in the background for as long as it exists.
pub struct TalkKeyWatcher {
    /// Virtual key code, 0 while there is nothing to watch.
    code: Arc<AtomicU16>,
    stop: Arc<AtomicBool>,
}

impl TalkKeyWatcher {
    pub fn start(controls: Arc<Controls>) -> Self {
        let code = Arc::new(AtomicU16::new(0));
        let stop = Arc::new(AtomicBool::new(false));
        let watcher = Self {
            code: Arc::clone(&code),
            stop: Arc::clone(&stop),
        };
        // Without this thread push-to-talk stays silent, the other modes still work.
        let _ = thread::Builder::new()
            .name("talk-key".into())
            .spawn(move || {
                while !stop.load(Relaxed) {
                    let code = code.load(Relaxed);
                    controls.set_talk_pressed(code != 0 && TalkKey(code).is_pressed());
                    thread::sleep(if code == 0 {
                        IDLE_INTERVAL
                    } else {
                        POLL_INTERVAL
                    });
                }
            });
        watcher
    }

    pub fn watch(&self, key: Option<TalkKey>) {
        self.code.store(key.map_or(0, |key| key.0), Relaxed);
    }
}

impl Drop for TalkKeyWatcher {
    fn drop(&mut self) {
        self.stop.store(true, Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_have_names() {
        assert_eq!(TalkKey(5).name(), "Mouse button 4");
        assert_eq!(TalkKey(u16::from(b'V')).name(), "V");
        assert!(!TalkKey(0x70).name().is_empty());
    }
}
