use serde::Deserialize;
use std::path::Path;
use zackig_proto::{ChannelId, ChannelInfo, DEFAULT_PORT};

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    #[serde(default = "default_port")]
    pub port: u16,
    #[serde(default = "default_channels", rename = "channel")]
    channels: Vec<ChannelConfig>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ChannelConfig {
    name: String,
    #[serde(default)]
    echo: bool,
}

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("cannot read {path}: {source}")]
    Read {
        path: String,
        source: std::io::Error,
    },
    #[error("{0}")]
    Parse(#[from] toml::de::Error),
    #[error("the configuration must contain at least one [[channel]]")]
    NoChannels,
}

impl Config {
    pub fn load(path: &Path) -> Result<Self, ConfigError> {
        let text = std::fs::read_to_string(path).map_err(|source| ConfigError::Read {
            path: path.display().to_string(),
            source,
        })?;
        Self::parse(&text)
    }

    fn parse(text: &str) -> Result<Self, ConfigError> {
        let config: Self = toml::from_str(text)?;
        if config.channels.is_empty() {
            return Err(ConfigError::NoChannels);
        }
        Ok(config)
    }

    /// The defaults on any free port, for tests and tools.
    pub fn on_free_port() -> Self {
        Self {
            port: 0,
            ..Self::default()
        }
    }

    pub fn channels(&self) -> Vec<ChannelInfo> {
        (0..)
            .zip(&self.channels)
            .map(|(id, channel)| ChannelInfo {
                id: ChannelId(id),
                name: channel.name.clone(),
                echo: channel.echo,
            })
            .collect()
    }
}

impl Default for Config {
    fn default() -> Self {
        Self {
            port: default_port(),
            channels: default_channels(),
        }
    }
}

fn default_port() -> u16 {
    DEFAULT_PORT
}

fn default_channels() -> Vec<ChannelConfig> {
    vec![
        ChannelConfig {
            name: "Lobby".into(),
            echo: false,
        },
        ChannelConfig {
            name: "Echo test".into(),
            echo: true,
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_file_means_defaults() {
        let config = Config::parse("").unwrap();
        assert_eq!(config.port, DEFAULT_PORT);
        assert_eq!(config.channels().len(), 2);
    }

    #[test]
    fn channels_are_numbered_in_order() {
        let text = "port = 5000\n[[channel]]\nname = \"A\"\n[[channel]]\nname = \"B\"\necho = true";
        let channels = Config::parse(text).unwrap().channels();
        assert_eq!((channels[1].id, channels[1].echo), (ChannelId(1), true));
    }

    #[test]
    fn mistakes_are_reported() {
        assert!(Config::parse("prot = 5000").is_err());
        assert!(matches!(
            Config::parse("channel = []"),
            Err(ConfigError::NoChannels)
        ));
    }
}
