use std::path::PathBuf;

use serde::{Deserialize, Serialize};

/// User settings, persisted as TOML in
/// `~/Library/Application Support/frame-audio/config.toml`.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub enabled: bool,
    pub input_device: Option<String>,
    pub output_device: Option<String>,
    /// 0-based input channels to route.
    pub input_channels: Vec<u16>,
    pub volume_db: f32,
    pub limiter_enabled: bool,
    pub limiter_ceiling_db: f32,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            enabled: false,
            input_device: None,
            output_device: None,
            input_channels: vec![0, 1],
            volume_db: -6.0,
            limiter_enabled: true,
            limiter_ceiling_db: -1.0,
        }
    }
}

impl Config {
    pub fn path() -> Option<PathBuf> {
        Some(dirs::config_dir()?.join("frame-audio").join("config.toml"))
    }

    pub fn load() -> Self {
        Self::path()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .and_then(|s| toml::from_str(&s).ok())
            .unwrap_or_default()
    }

    pub fn save(&self) -> anyhow::Result<()> {
        let path = Self::path().ok_or_else(|| anyhow::anyhow!("no config directory"))?;
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(path, toml::to_string_pretty(self)?)?;
        Ok(())
    }
}
