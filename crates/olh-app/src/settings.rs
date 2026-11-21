//! Application preferences that are not part of a session: the audio
//! device setup of this machine and the session to reopen.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct AppSettings {
    /// Device id; `None` follows the system default output device.
    #[serde(default)]
    pub device: Option<String>,
    #[serde(default)]
    pub sample_rate: Option<f64>,
    #[serde(default)]
    pub buffer_size: Option<u32>,
    /// Session reopened on launch.
    #[serde(default)]
    pub last_session: Option<PathBuf>,
    /// Whether the CPU timeline panel is shown.
    #[serde(default = "shown")]
    pub show_cpu_timeline: bool,
    /// Whether the plugin list beside the chains is shown.
    #[serde(default = "shown")]
    pub show_plugin_list: bool,
}

fn shown() -> bool {
    true
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            device: None,
            sample_rate: None,
            buffer_size: None,
            last_session: None,
            show_cpu_timeline: true,
            show_plugin_list: true,
        }
    }
}

impl AppSettings {
    fn path() -> Option<PathBuf> {
        dirs::config_dir().map(|dir| dir.join("OpenLiveHost").join("settings.json"))
    }

    /// Load the preferences, falling back to defaults if there are none or
    /// they cannot be read.
    pub fn load() -> Self {
        let Some(path) = Self::path() else {
            return Self::default();
        };
        match std::fs::read_to_string(&path) {
            Ok(json) => serde_json::from_str(&json).unwrap_or_else(|err| {
                log::warn!("ignoring unreadable settings at {}: {err}", path.display());
                Self::default()
            }),
            Err(_) => Self::default(),
        }
    }

    pub fn save(&self) {
        let Some(path) = Self::path() else {
            return;
        };
        let result = (|| -> std::io::Result<()> {
            if let Some(dir) = path.parent() {
                std::fs::create_dir_all(dir)?;
            }
            let json = serde_json::to_string_pretty(self).map_err(std::io::Error::other)?;
            std::fs::write(&path, json)
        })();
        if let Err(err) = result {
            log::warn!("could not save settings to {}: {err}", path.display());
        }
    }
}
