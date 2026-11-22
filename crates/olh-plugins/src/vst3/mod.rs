//! VST3 hosting.
//!
//! * [`find_bundles`] finds the VST3 bundles installed on the machine, and
//!   [`cached`] lists the plugins in them as the last rescan found them.
//!   Finding out what a bundle contains means loading its code, which is
//!   slow and can crash, so it is only done by a rescan, in scanner
//!   processes (see [`crate::scanner`]).
//! * [`Vst3Loader`] instantiates plugins and keeps their modules loaded.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::UNIX_EPOCH;

use olh_core::plugin::{PluginDescriptor, PluginError, PluginFormat, PluginInstance};
use serde::{Deserialize, Serialize};
use vst3::Steinberg::TUID;

mod com;
mod instance;
mod module;
pub mod preset;

pub use instance::Vst3Instance;
use module::Module;

/// Category of the classes that are audio processors.
const AUDIO_MODULE_CLASS: &str = "Audio Module Class";

/// The plugin id of a VST3 class: its 16-byte class id as 32 hex digits.
fn id_from_cid(cid: &TUID) -> String {
    cid.iter()
        .map(|byte| format!("{:02X}", *byte as u8))
        .collect()
}

fn cid_from_id(id: &str) -> Option<TUID> {
    if id.len() != 32 || !id.is_ascii() {
        return None;
    }
    let mut cid: TUID = [0; 16];
    for (index, slot) in cid.iter_mut().enumerate() {
        *slot = u8::from_str_radix(&id[index * 2..index * 2 + 2], 16).ok()? as _;
    }
    Some(cid)
}

/// The standard places VST3 plugins are installed in.
pub fn search_paths() -> Vec<PathBuf> {
    let mut paths = Vec::new();
    let home = dirs::home_dir();
    if cfg!(target_os = "macos") {
        if let Some(home) = &home {
            paths.push(home.join("Library/Audio/Plug-Ins/VST3"));
        }
        paths.push(PathBuf::from("/Library/Audio/Plug-Ins/VST3"));
        paths.push(PathBuf::from("/Network/Library/Audio/Plug-Ins/VST3"));
    } else if cfg!(target_os = "windows") {
        if let Some(common) = std::env::var_os("CommonProgramFiles") {
            paths.push(PathBuf::from(common).join("VST3"));
        }
        if let Some(local) = dirs::data_local_dir() {
            paths.push(local.join("Programs/Common/VST3"));
        }
    } else {
        if let Some(home) = &home {
            paths.push(home.join(".vst3"));
        }
        paths.push(PathBuf::from("/usr/lib/vst3"));
        paths.push(PathBuf::from("/usr/local/lib/vst3"));
    }
    paths
}

/// Every `.vst3` bundle below the given folders (sub-folders included).
pub fn find_bundles(folders: &[PathBuf]) -> Vec<PathBuf> {
    fn visit(folder: &Path, depth: usize, found: &mut Vec<PathBuf>) {
        let Ok(entries) = std::fs::read_dir(folder) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let is_bundle = path
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("vst3"));
            if is_bundle {
                found.push(path);
            } else if path.is_dir() && depth < 4 {
                // Vendors like to group their plugins in sub-folders.
                visit(&path, depth + 1, found);
            }
        }
    }
    let mut found = Vec::new();
    for folder in folders {
        visit(folder, 0, &mut found);
    }
    found.sort();
    found.dedup();
    found
}

fn describe(module: &Module) -> Vec<PluginDescriptor> {
    module
        .classes()
        .into_iter()
        .filter(|class| class.category == AUDIO_MODULE_CLASS)
        .map(|class| PluginDescriptor {
            format: PluginFormat::Vst3,
            id: id_from_cid(&class.cid),
            name: class.name,
            vendor: class.vendor,
            version: class.version,
            is_instrument: class.sub_categories.contains("Instrument"),
            category: class.sub_categories,
            path: module.path().to_path_buf(),
            widths: None,
            widens: None,
        })
        .collect()
}

/// Load one bundle into this process and list the plugins in it. The bundle
/// stays loaded; the host leaves this to scanner processes.
pub fn scan_bundle(path: &Path) -> Result<Vec<PluginDescriptor>, PluginError> {
    Ok(describe(&Module::load(path)?))
}

/// What a bundle contained when it was last looked at.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub(crate) struct CachedBundle {
    pub path: PathBuf,
    /// Modification time when it was looked at, in seconds.
    pub modified: u64,
    pub plugins: Vec<PluginDescriptor>,
}

/// What each installed bundle contains, kept between launches.
#[derive(Serialize, Deserialize, Default, Debug)]
pub(crate) struct Cache {
    #[serde(default)]
    pub bundles: Vec<CachedBundle>,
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
            // Written whole, then put in place: a rescan saves as it goes,
            // and a reader must never see half a file.
            let partial = file.with_extension("partial");
            std::fs::write(&partial, json)?;
            std::fs::rename(&partial, file)
        })();
        if let Err(err) = result {
            log::warn!(
                "could not write the VST3 scan cache {}: {err}",
                file.display()
            );
        }
    }
}

pub(crate) fn modified_seconds(path: &Path) -> u64 {
    let stamp = |p: &Path| {
        std::fs::metadata(p)
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map_or(0, |d| d.as_secs())
    };
    // Updating a bundle may only touch the folders inside it.
    stamp(path).max(stamp(&path.join("Contents")))
}

/// Where the scan cache lives by default.
pub fn default_cache_file() -> Option<PathBuf> {
    dirs::cache_dir().map(|dir| dir.join("OpenLiveHost").join("vst3-plugins.json"))
}

/// The VST3 plugins found by the last scan, without touching any plugin.
pub fn cached() -> Vec<PluginDescriptor> {
    default_cache_file().map_or_else(Vec::new, |file| cached_in(&file))
}

/// Like [`cached`], for a specific cache file.
pub fn cached_in(cache_file: &Path) -> Vec<PluginDescriptor> {
    Cache::load(cache_file)
        .bundles
        .into_iter()
        .filter(|bundle| bundle.path.exists())
        .flat_map(|bundle| bundle.plugins)
        .collect()
}

/// Instantiates VST3 plugins. Modules stay loaded for the lifetime of the
/// loader so that every instance of a plugin shares one copy of its code.
#[derive(Default)]
pub struct Vst3Loader {
    modules: HashMap<PathBuf, Arc<Module>>,
}

impl Vst3Loader {
    fn module(&mut self, path: &Path) -> Result<Arc<Module>, PluginError> {
        if let Some(module) = self.modules.get(path) {
            return Ok(module.clone());
        }
        let module = Arc::new(Module::load(path)?);
        self.modules.insert(path.to_path_buf(), module.clone());
        Ok(module)
    }

    /// Load a bundle, keeping it loaded, and list the plugins in it.
    pub fn describe(&mut self, path: &Path) -> Result<Vec<PluginDescriptor>, PluginError> {
        Ok(describe(&*self.module(path)?))
    }

    pub fn instantiate(
        &mut self,
        descriptor: &PluginDescriptor,
    ) -> Result<Box<dyn PluginInstance>, PluginError> {
        let cid = cid_from_id(&descriptor.id).ok_or_else(|| {
            PluginError::NotFound(format!("invalid VST3 class id {}", descriptor.id))
        })?;

        // Sessions travel between machines: if the bundle is not where the
        // session says, look the plugin up by id in the last scan.
        let path = if descriptor.path.exists() {
            descriptor.path.clone()
        } else {
            cached()
                .into_iter()
                .find(|p| p.id == descriptor.id)
                .map(|p| p.path)
                .ok_or_else(|| PluginError::NotFound(format!("{} (VST3)", descriptor.name)))?
        };

        let module = self.module(&path)?;
        let mut resolved = descriptor.clone();
        resolved.path = path;
        Ok(Box::new(Vst3Instance::create(module, &resolved, &cid)?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn class_ids_round_trip() {
        let id = "0A1B2C3D4E5F60718293A4B5C6D7E8F9";
        let cid = cid_from_id(id).unwrap();
        assert_eq!(cid[0] as u8, 0x0A);
        assert_eq!(cid[15] as u8, 0xF9);
        assert_eq!(id_from_cid(&cid), id);
        assert_eq!(cid_from_id("0a1b2c3d4e5f60718293a4b5c6d7e8f9"), Some(cid));
        assert_eq!(cid_from_id("short"), None);
        assert_eq!(cid_from_id("ZZ1B2C3D4E5F60718293A4B5C6D7E8F9"), None);
    }

    #[test]
    fn bundles_are_found_in_subfolders() {
        let root = std::env::temp_dir().join(format!("olh-vst3-find-{}", std::process::id()));
        let nested = root.join("Vendor").join("Suite");
        std::fs::create_dir_all(nested.join("Deep.vst3")).unwrap();
        std::fs::create_dir_all(root.join("Top.VST3")).unwrap();
        std::fs::create_dir_all(root.join("NotAPlugin")).unwrap();
        std::fs::write(root.join("readme.txt"), "x").unwrap();
        let found = find_bundles(&[root.clone(), root.join("missing")]);
        assert_eq!(found.len(), 2, "{found:?}");
        assert!(found.iter().any(|p| p.ends_with("Top.VST3")));
        assert!(found.iter().any(|p| p.ends_with("Deep.vst3")));
        std::fs::remove_dir_all(&root).unwrap();
    }
}
