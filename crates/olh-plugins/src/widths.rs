//! Which chain widths each installed plugin can run at, kept between
//! launches, so the plugin list can say so without loading any plugin.
//!
//! A plugin's widths are only known once it has been loaded: a *Rescan*
//! loads each plugin not seen before once, asks it, and writes the answer
//! here; a plugin added to a chain is asked anyway, and its answer kept too
//! ([`remember`]). Entries are keyed by format, id and version, so an
//! update is asked again. Like the VST3 scan, a probe writes the plugin it
//! is about to load to a marker file first: a plugin that takes the host
//! down is skipped from then on.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use olh_core::plugin::{PluginDescriptor, PluginFormat, PluginLoader, Widths};
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize, Default, Debug)]
struct Cache {
    #[serde(default)]
    plugins: BTreeMap<String, Widths>,
    /// Plugins that took the host down while being asked.
    #[serde(default)]
    blocked: Vec<String>,
}

impl Cache {
    fn load(file: &Path) -> Self {
        std::fs::read_to_string(file)
            .ok()
            .and_then(|json| serde_json::from_str(&json).ok())
            .unwrap_or_default()
    }

    fn save(&self, file: &Path) {
        let result = (|| -> std::io::Result<()> {
            if let Some(folder) = file.parent() {
                std::fs::create_dir_all(folder)?;
            }
            let json = serde_json::to_string_pretty(self).map_err(std::io::Error::other)?;
            std::fs::write(file, json)
        })();
        if let Err(err) = result {
            log::warn!(
                "could not write the plugin widths {}: {err}",
                file.display()
            );
        }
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

fn marker_file(file: &Path) -> PathBuf {
    file.with_extension("probing")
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
    for plugin in plugins.iter_mut().filter(|p| p.widths.is_none()) {
        plugin.widths = cache.plugins.get(&key(plugin)).copied();
    }
}

/// Keep the widths a loaded plugin gave, if it gave any and they are new.
pub fn remember(plugin: &PluginDescriptor) {
    if let Some(file) = default_file() {
        remember_in(&file, plugin);
    }
}

/// Like [`remember`], with a specific file.
pub fn remember_in(file: &Path, plugin: &PluginDescriptor) {
    let Some(widths) = plugin.widths else {
        return;
    };
    if plugin.format == PluginFormat::Builtin {
        return;
    }
    let mut cache = Cache::load(file);
    if cache.plugins.get(&key(plugin)) != Some(&widths) {
        cache.plugins.insert(key(plugin), widths);
        cache.save(file);
    }
}

/// Load each plugin whose widths are not known yet, ask it, and keep the
/// answer, filling it into `plugins`. `progress` is called with each plugin
/// before it is loaded. Returns the plugins that could not be loaded, with
/// why.
pub fn probe_missing(
    file: &Path,
    plugins: &mut [PluginDescriptor],
    loader: &mut dyn PluginLoader,
    progress: &mut dyn FnMut(&PluginDescriptor),
) -> Vec<(String, String)> {
    let mut cache = Cache::load(file);
    let marker = marker_file(file);
    // The plugin being asked when the host last went down.
    if let Ok(crashed) = std::fs::read_to_string(&marker) {
        let crashed = crashed.trim().to_string();
        log::warn!("{crashed} took the host down while being asked its widths; skipping it");
        if !cache.blocked.contains(&crashed) {
            cache.blocked.push(crashed);
        }
        let _ = std::fs::remove_file(&marker);
    }
    let mut failed = Vec::new();
    for plugin in plugins.iter_mut() {
        if plugin.widths.is_some() || plugin.format == PluginFormat::Builtin {
            continue;
        }
        let key = key(plugin);
        if let Some(widths) = cache.plugins.get(&key) {
            plugin.widths = Some(*widths);
            continue;
        }
        if cache.blocked.contains(&key) {
            continue;
        }
        progress(plugin);
        if let Some(folder) = marker.parent() {
            let _ = std::fs::create_dir_all(folder);
        }
        let _ = std::fs::write(&marker, &key);
        let asked = loader
            .instantiate(plugin)
            .map(|mut instance| instance.channel_widths());
        let _ = std::fs::remove_file(&marker);
        match asked {
            Ok(Some(widths)) => {
                plugin.widths = Some(widths);
                cache.plugins.insert(key, widths);
            }
            Ok(None) => {}
            Err(err) => failed.push((plugin.name.clone(), err.to_string())),
        }
    }
    cache.save(file);
    failed
}

#[cfg(test)]
mod tests {
    use olh_core::plugin::{PluginError, PluginInstance};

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

    /// Says every plugin is stereo only, without loading anything; counts
    /// the plugins it is asked to load.
    struct Asker {
        loaded: Vec<String>,
    }

    struct Stereo(PluginDescriptor);

    impl PluginInstance for Stereo {
        fn descriptor(&self) -> &PluginDescriptor {
            &self.0
        }
        fn activate(
            &mut self,
            _: &olh_core::plugin::ActivateConfig,
        ) -> Result<Box<dyn olh_core::plugin::PluginProcessor>, PluginError> {
            Err(PluginError::failed("not for running"))
        }
        fn deactivate(&mut self, _: Box<dyn olh_core::plugin::PluginProcessor>) {}
        fn params(&mut self) -> Vec<olh_core::plugin::ParamInfo> {
            Vec::new()
        }
        fn param_value(&mut self, _: u32) -> Option<f64> {
            None
        }
        fn param_text(&mut self, _: u32, _: f64) -> String {
            String::new()
        }
        fn param_changed_by_host(&mut self, _: u32, _: f64) {}
        fn save_state(&mut self) -> Result<Vec<u8>, PluginError> {
            Ok(Vec::new())
        }
        fn load_state(&mut self, _: &[u8]) -> Result<(), PluginError> {
            Ok(())
        }
        fn channel_widths(&mut self) -> Option<Widths> {
            Some(Widths::of([2]))
        }
    }

    impl PluginLoader for Asker {
        fn instantiate(
            &mut self,
            descriptor: &PluginDescriptor,
        ) -> Result<Box<dyn PluginInstance>, PluginError> {
            self.loaded.push(descriptor.id.clone());
            if descriptor.id == "broken" {
                return Err(PluginError::NotFound("broken".into()));
            }
            Ok(Box::new(Stereo(descriptor.clone())))
        }
    }

    #[test]
    fn each_plugin_is_asked_once_and_the_answer_kept() {
        let file = scratch("once");
        let mut plugins = vec![plugin("a", "1"), plugin("broken", "1")];
        let mut asker = Asker { loaded: Vec::new() };
        let failed = probe_missing(&file, &mut plugins, &mut asker, &mut |_| {});
        assert_eq!(plugins[0].widths, Some(Widths::of([2])));
        assert_eq!(failed.len(), 1);
        assert_eq!(failed[0].0, "BROKEN");

        // A later rescan loads nothing it already knows.
        let mut again = vec![plugin("a", "1")];
        let mut asker = Asker { loaded: Vec::new() };
        probe_missing(&file, &mut again, &mut asker, &mut |_| {});
        assert!(asker.loaded.is_empty());
        assert_eq!(again[0].widths, Some(Widths::of([2])));

        // A launch fills them in without loading anything; an update is
        // not the same plugin.
        let mut listed = vec![plugin("a", "1"), plugin("a", "2")];
        apply_from(&file, &mut listed);
        assert_eq!(listed[0].widths, Some(Widths::of([2])));
        assert_eq!(listed[1].widths, None);
    }

    #[test]
    fn a_plugin_that_took_the_host_down_is_skipped() {
        let file = scratch("crash");
        let mut plugins = vec![plugin("crashy", "1"), plugin("b", "1")];
        std::fs::write(marker_file(&file), key(&plugins[0])).unwrap();
        let mut asker = Asker { loaded: Vec::new() };
        probe_missing(&file, &mut plugins, &mut asker, &mut |_| {});
        assert_eq!(asker.loaded, vec!["b".to_string()]);
        assert_eq!(plugins[0].widths, None);
        assert!(!marker_file(&file).exists());
    }

    #[test]
    fn widths_learned_when_a_plugin_is_loaded_are_kept() {
        let file = scratch("learn");
        let mut known = plugin("c", "3");
        known.widths = Some(Widths::of([1, 2]));
        remember_in(&file, &known);
        let mut listed = vec![plugin("c", "3")];
        apply_from(&file, &mut listed);
        assert_eq!(listed[0].widths, Some(Widths::of([1, 2])));
    }
}
