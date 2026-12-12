use crate::talk_key::TalkKey;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use zackig_audio::{AccessMode, StreamConfig};
use zackig_client::{AudioConfig, Controls, NoiseReduction, TalkMode};

/// Everything remembered between runs.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub name: String,
    pub server: String,
    pub microphone: DeviceChoice,
    pub headphones: DeviceChoice,
    pub talk_mode: SavedTalkMode,
    /// Level in dB below full scale at which voice activation opens.
    pub threshold_db: f32,
    pub talk_key: Option<TalkKey>,
    pub cancel_echo: bool,
    pub noise_reduction: SavedNoiseReduction,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct DeviceChoice {
    /// Follows the Windows default device if absent.
    pub id: Option<String>,
    pub exclusive: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SavedTalkMode {
    VoiceActivation,
    PushToTalk,
    AlwaysOn,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SavedNoiseReduction {
    Off,
    Fast,
    Strong,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            name: std::env::var("USERNAME").unwrap_or_default(),
            server: String::new(),
            microphone: DeviceChoice::default(),
            headphones: DeviceChoice::default(),
            talk_mode: SavedTalkMode::VoiceActivation,
            threshold_db: -36.0,
            talk_key: None,
            cancel_echo: false,
            noise_reduction: SavedNoiseReduction::Off,
        }
    }
}

impl Settings {
    /// Falls back to defaults if there are no readable settings yet.
    pub fn load() -> Self {
        path()
            .and_then(|path| std::fs::read_to_string(path).ok())
            .and_then(|text| toml::from_str(&text).ok())
            .unwrap_or_default()
    }

    /// Losing settings is no reason to interrupt a conversation, so errors are ignored.
    pub fn save(&self) {
        let (Some(path), Ok(text)) = (path(), toml::to_string_pretty(self)) else {
            return;
        };
        if let Some(folder) = path.parent() {
            let _ = std::fs::create_dir_all(folder);
        }
        let _ = std::fs::write(path, text);
    }

    pub fn audio_config(&self) -> AudioConfig {
        AudioConfig {
            capture: self.microphone.to_config(),
            render: self.headphones.to_config(),
        }
    }

    pub fn apply_to(&self, controls: &Controls) {
        controls.set_cancels_echo(self.cancel_echo);
        controls.set_noise_reduction(match self.noise_reduction {
            SavedNoiseReduction::Off => NoiseReduction::Off,
            SavedNoiseReduction::Fast => NoiseReduction::Fast,
            SavedNoiseReduction::Strong => NoiseReduction::Strong,
        });
        controls.set_threshold(10_f32.powf(self.threshold_db / 20.0));
        controls.set_talk_mode(match self.talk_mode {
            SavedTalkMode::VoiceActivation => TalkMode::VoiceActivation,
            SavedTalkMode::PushToTalk => TalkMode::PushToTalk,
            SavedTalkMode::AlwaysOn => TalkMode::AlwaysOn,
        });
    }
}

impl DeviceChoice {
    fn to_config(&self) -> StreamConfig {
        StreamConfig {
            device_id: self.id.clone(),
            access: if self.exclusive {
                AccessMode::Exclusive
            } else {
                AccessMode::Shared
            },
        }
    }
}

fn path() -> Option<PathBuf> {
    Some(folder()?.join("settings.toml"))
}

/// Where everything this program keeps is stored.
pub fn folder() -> Option<PathBuf> {
    Some(PathBuf::from(std::env::var_os("APPDATA")?).join("Zackig"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_survive_saving_and_accept_missing_entries() {
        let settings = Settings {
            name: "Jürgen".into(),
            talk_mode: SavedTalkMode::PushToTalk,
            talk_key: Some(TalkKey(5)),
            noise_reduction: SavedNoiseReduction::Strong,
            microphone: DeviceChoice {
                id: Some("{0.0.1}".into()),
                exclusive: true,
            },
            ..Settings::default()
        };
        let text = toml::to_string_pretty(&settings).unwrap();
        assert_eq!(toml::from_str::<Settings>(&text).unwrap(), settings);
        let old: Settings = toml::from_str("name = \"A\"").unwrap();
        assert_eq!(old.threshold_db, Settings::default().threshold_db);
        assert_eq!(old.noise_reduction, SavedNoiseReduction::Off);
    }
}
