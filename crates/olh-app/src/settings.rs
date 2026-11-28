//! Application preferences that are not part of a session: the audio
//! device setup of this machine and the session to reopen.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct AppSettings {
    /// Where the inputs come from: a device id, the null id for none, or
    /// `None` for the system's default input.
    #[serde(default)]
    pub input_device: Option<String>,
    /// Where the outputs go, the same way.
    #[serde(default)]
    pub output_device: Option<String>,
    /// Settings saved before input and output could be two devices name
    /// one device for both; read on loading, never written.
    #[serde(default, skip_serializing)]
    device: Option<String>,
    #[serde(default)]
    pub sample_rate: Option<f64>,
    #[serde(default)]
    pub buffer_size: Option<u32>,
    /// Cores to process audio on; `None` for automatic.
    #[serde(default)]
    pub processing_threads: Option<usize>,
    /// Session reopened on launch.
    #[serde(default)]
    pub last_session: Option<PathBuf>,
    /// Whether the CPU timeline panel is shown.
    #[serde(default = "shown")]
    pub show_cpu_timeline: bool,
    /// Whether the plugin list beside the chains is shown.
    #[serde(default = "shown")]
    pub show_plugin_list: bool,
    /// Whether the chains show pictures of plugin editors.
    #[serde(default = "shown")]
    pub show_plugin_thumbnails: bool,
    /// Settings of one kind of plugin may be put on another, parameter by
    /// parameter.
    #[serde(default)]
    pub settings_across_kinds: bool,
    /// Agents and scripts on this computer may control the show through
    /// its local socket (`olh mcp`, `olh do`).
    #[serde(default = "shown")]
    pub agent_control: bool,
    /// How tall the CPU timeline is, and how wide the plugin list and the
    /// cues and snapshots are, as they were left.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeline_height: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plugin_list_width: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub show_column_width: Option<f32>,
    /// Look for a new version as the app opens (where it can update).
    #[serde(default = "shown")]
    pub check_for_updates: bool,
}

fn shown() -> bool {
    true
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            input_device: None,
            output_device: None,
            device: None,
            sample_rate: None,
            buffer_size: None,
            processing_threads: None,
            last_session: None,
            show_cpu_timeline: true,
            show_plugin_list: true,
            show_plugin_thumbnails: true,
            settings_across_kinds: false,
            agent_control: true,
            timeline_height: None,
            plugin_list_width: None,
            show_column_width: None,
            check_for_updates: true,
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
            Ok(json) => Self::from_json(&json).unwrap_or_else(|err| {
                log::warn!("ignoring unreadable settings at {}: {err}", path.display());
                Self::default()
            }),
            Err(_) => Self::default(),
        }
    }

    fn from_json(json: &str) -> serde_json::Result<Self> {
        let mut settings: Self = serde_json::from_str(json)?;
        // One device for both directions, as settings used to say.
        if let Some(device) = settings.device.take() {
            if settings.input_device.is_none() && settings.output_device.is_none() {
                settings.input_device = Some(device.clone());
                settings.output_device = Some(device);
            }
        }
        Ok(settings)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_from_before_two_devices_use_their_one_device_both_ways() {
        let old = AppSettings::from_json(r#"{"device": "scarlett", "buffer_size": 128}"#).unwrap();
        assert_eq!(old.input_device.as_deref(), Some("scarlett"));
        assert_eq!(old.output_device.as_deref(), Some("scarlett"));
        assert_eq!(old.buffer_size, Some(128));
        // And they are written back the new way only.
        let json = serde_json::to_string(&old).unwrap();
        assert!(!json.contains("\"device\""), "{json}");
        assert!(json.contains("input_device") && json.contains("output_device"));
        let again = AppSettings::from_json(&json).unwrap();
        assert_eq!(again, old);
        // The system's defaults stay the defaults.
        let fresh = AppSettings::from_json("{}").unwrap();
        assert_eq!(fresh.input_device, None);
        assert_eq!(fresh.output_device, None);
    }
}
