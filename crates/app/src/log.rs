use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::Path;
use std::sync::{Mutex, PoisonError};
use windows::Win32::System::SystemInformation::GetLocalTime;

/// Larger files are set aside when the program starts.
const MAX_SIZE: u64 = 1024 * 1024;

/// A text file that tells afterwards what went wrong. Users only appear with their number.
pub struct LogFile {
    /// Missing if the file cannot be written. That must not keep anyone from talking.
    file: Mutex<Option<File>>,
}

impl LogFile {
    pub fn open(folder: Option<&Path>) -> Self {
        let file = folder.and_then(|folder| {
            let path = folder.join("log.txt");
            std::fs::create_dir_all(folder).ok()?;
            if std::fs::metadata(&path).is_ok_and(|file| file.len() > MAX_SIZE) {
                let _ = std::fs::rename(&path, folder.join("log.old.txt"));
            }
            OpenOptions::new().create(true).append(true).open(path).ok()
        });
        Self {
            file: Mutex::new(file),
        }
    }

    pub fn write(&self, event: &str) {
        let line = format!("{}  {event}\n", timestamp());
        let mut file = self.file.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(file) = &mut *file {
            let _ = file.write_all(line.as_bytes());
        }
    }
}

fn timestamp() -> String {
    let now = unsafe { GetLocalTime() };
    format!(
        "{}-{:02}-{:02} {:02}:{:02}:{:02}",
        now.wYear, now.wMonth, now.wDay, now.wHour, now.wMinute, now.wSecond
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn events_are_appended_and_large_files_set_aside() {
        let folder = std::env::temp_dir().join(format!("zackig-log-{}", std::process::id()));
        LogFile::open(Some(&folder)).write("first");
        LogFile::open(Some(&folder)).write("second");
        let path = folder.join("log.txt");
        let text = std::fs::read_to_string(&path).unwrap();
        let events: Vec<&str> = text.lines().map(|line| &line[21..]).collect();
        assert_eq!(events, ["first", "second"]);

        std::fs::write(&path, vec![b'x'; MAX_SIZE as usize + 1]).unwrap();
        LogFile::open(Some(&folder)).write("third");
        assert!(folder.join("log.old.txt").exists());
        assert!(std::fs::metadata(&path).unwrap().len() < 100);
        std::fs::remove_dir_all(folder).unwrap();
    }
}
