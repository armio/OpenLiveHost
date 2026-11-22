//! Which chain widths each installed plugin can run at, kept between
//! launches, so the plugin list can say so without loading any plugin.
//!
//! A plugin's widths are only known once it has been loaded: a rescan asks
//! each plugin not asked before, in a scanner process (see
//! [`crate::scanner`]), and keeps the answer here; a plugin added to a chain
//! is asked anyway, and its answer kept too ([`remember`]). Entries are keyed
//! by format, id and version, so an update is asked again.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use olh_core::plugin::{PluginDescriptor, PluginFormat, Widths};
use serde::{Deserialize, Serialize};

/// The widths of every plugin asked so far, and whether it takes one channel
/// in and gives two out.
#[derive(Serialize, Deserialize, Default, Debug)]
pub(crate) struct Cache {
    #[serde(default)]
    plugins: BTreeMap<String, Widths>,
    /// Kept apart, so that files written before it still read.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    widens: BTreeMap<String, bool>,
}

impl Cache {
    pub fn load(file: &Path) -> Self {
        std::fs::read_to_string(file)
            .ok()
            .and_then(|json| serde_json::from_str(&json).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, file: &Path) {
        let result = (|| -> std::io::Result<()> {
            if let Some(folder) = file.parent() {
                std::fs::create_dir_all(folder)?;
            }
            let json = serde_json::to_string_pretty(self).map_err(std::io::Error::other)?;
            // Written whole, then put in place, so that a reader never sees
            // half a file.
            let partial = file.with_extension("partial");
            std::fs::write(&partial, json)?;
            std::fs::rename(&partial, file)
        })();
        if let Err(err) = result {
            log::warn!(
                "could not write the plugin widths {}: {err}",
                file.display()
            );
        }
    }

    pub fn get(&self, plugin: &PluginDescriptor) -> Option<Widths> {
        self.plugins.get(&key(plugin)).copied()
    }

    pub fn insert(&mut self, plugin: &PluginDescriptor, widths: Widths) {
        self.plugins.insert(key(plugin), widths);
    }

    pub fn get_widens(&self, plugin: &PluginDescriptor) -> Option<bool> {
        self.widens.get(&key(plugin)).copied()
    }

    pub fn insert_widens(&mut self, plugin: &PluginDescriptor, widens: bool) {
        self.widens.insert(key(plugin), widens);
    }
}

/// The key of a plugin: an update is a different plugin as far as its
/// widths go.
fn key(plugin: &PluginDescriptor) -> String {
    let format = match plugin.format {
        PluginFormat::Builtin => "builtin",
        PluginFormat::AudioUnit => "au",
        PluginFormat::Vst3 => "vst3",
        PluginFormat::Clap => "clap",
    };
    format!("{format}:{}:{}", plugin.id, plugin.version)
}

/// Where the widths are kept by default.
pub fn default_file() -> Option<PathBuf> {
    dirs::cache_dir().map(|dir| dir.join("OpenLiveHost").join("plugin-widths.json"))
}

/// Fill in the widths of the plugins that have none from what is kept.
pub fn apply(plugins: &mut [PluginDescriptor]) {
    if let Some(file) = default_file() {
        apply_from(&file, plugins);
    }
}

/// Like [`apply`], with a specific file.
pub fn apply_from(file: &Path, plugins: &mut [PluginDescriptor]) {
    let cache = Cache::load(file);
    for plugin in plugins.iter_mut() {
        if plugin.widths.is_none() {
            plugin.widths = cache.get(plugin);
        }
        if plugin.widens.is_none() {
            plugin.widens = cache.get_widens(plugin);
        }
    }
}

/// Keep what a loaded plugin said about its widths, if it said anything new.
pub fn remember(plugin: &PluginDescriptor) {
    if let Some(file) = default_file() {
        remember_in(&file, plugin);
    }
}

/// Like [`remember`], with a specific file.
pub fn remember_in(file: &Path, plugin: &PluginDescriptor) {
    if plugin.format == PluginFormat::Builtin {
        return;
    }
    let mut cache = Cache::load(file);
    let mut changed = false;
    if let Some(widths) = plugin.widths.filter(|w| cache.get(plugin) != Some(*w)) {
        cache.insert(plugin, widths);
        changed = true;
    }
    if let Some(widens) = plugin
        .widens
        .filter(|w| cache.get_widens(plugin) != Some(*w))
    {
        cache.insert_widens(plugin, widens);
        changed = true;
    }
    if changed {
        cache.save(file);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plugin(id: &str, version: &str) -> PluginDescriptor {
        PluginDescriptor {
            format: PluginFormat::Vst3,
            id: id.into(),
            name: id.to_uppercase(),
            vendor: String::new(),
            version: version.into(),
            category: String::new(),
            path: PathBuf::new(),
            is_instrument: false,
            widths: None,
            widens: None,
        }
    }

    fn scratch(tag: &str) -> PathBuf {
        let folder = std::env::temp_dir().join(format!(
            "olh-widths-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&folder).unwrap();
        folder.join("plugin-widths.json")
    }

    #[test]
    fn widths_learned_when_a_plugin_is_loaded_are_kept() {
        let file = scratch("learn");
        let mut known = plugin("c", "3");
        known.widths = Some(Widths::of([1, 2]));
        known.widens = Some(true);
        remember_in(&file, &known);
        // A launch fills them in without loading anything; an update is
        // not the same plugin.
        let mut listed = vec![plugin("c", "3"), plugin("c", "4")];
        apply_from(&file, &mut listed);
        assert_eq!(listed[0].widths, Some(Widths::of([1, 2])));
        assert_eq!(listed[0].widens, Some(true));
        assert_eq!(listed[1].widths, None);
        assert_eq!(listed[1].widens, None);
    }

    #[test]
    fn entries_of_older_versions_still_read() {
        let file = scratch("old");
        std::fs::write(
            &file,
            r#"{"plugins":{"vst3:c:3":"1-2"},"blocked":["au:x:1"]}"#,
        )
        .unwrap();
        assert_eq!(
            Cache::load(&file).get(&plugin("c", "3")),
            Some(Widths::of([1, 2]))
        );
    }
}
