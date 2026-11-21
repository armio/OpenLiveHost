//! VST3 hosting.
//!
//! * [`scan`] finds the VST3 plugins installed on the machine. Finding out
//!   what a bundle contains means loading its code, which is slow and can
//!   crash, so results are cached and a crash guard blocks a bundle that
//!   took the host down last time.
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
        })
        .collect()
}

/// Load one bundle and list the plugins in it.
pub fn scan_bundle(path: &Path) -> Result<Vec<PluginDescriptor>, PluginError> {
    Ok(describe(&Module::load(path)?))
}

#[derive(Serialize, Deserialize, Clone, Debug)]
struct CachedBundle {
    path: PathBuf,
    /// Modification time when it was scanned, in seconds.
    modified: u64,
    plugins: Vec<PluginDescriptor>,
}

#[derive(Serialize, Deserialize, Default, Debug)]
struct Cache {
    #[serde(default)]
    bundles: Vec<CachedBundle>,
    /// Bundles that crashed the host while being scanned.
    #[serde(default)]
    blocked: Vec<PathBuf>,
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
                "could not write the VST3 scan cache {}: {err}",
                file.display()
            );
        }
    }
}

fn modified_seconds(path: &Path) -> u64 {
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

fn marker_file(cache_file: &Path) -> PathBuf {
    cache_file.with_extension("scanning")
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

/// The outcome of a scan.
#[derive(Debug, Default)]
pub struct ScanReport {
    pub plugins: Vec<PluginDescriptor>,
    /// Bundles that could not be loaded, with the reason.
    pub failed: Vec<(PathBuf, String)>,
    /// Bundles skipped because they crashed an earlier scan.
    pub blocked: Vec<PathBuf>,
}

/// Scan the standard folders. `progress` is called with each bundle before
/// it is loaded.
pub fn scan(progress: &mut dyn FnMut(&Path)) -> ScanReport {
    match default_cache_file() {
        Some(file) => scan_in(&search_paths(), &file, progress),
        None => ScanReport::default(),
    }
}

/// Scan specific folders with a specific cache file.
///
/// Bundles that have not changed since they were last scanned are taken
/// from the cache. Before a bundle is loaded its path is written to a
/// marker file; if the host dies while loading it, the next scan finds the
/// marker and blocks that bundle instead of crashing again.
pub fn scan_in(
    folders: &[PathBuf],
    cache_file: &Path,
    progress: &mut dyn FnMut(&Path),
) -> ScanReport {
    let mut cache = Cache::load(cache_file);
    let marker = marker_file(cache_file);
    if let Ok(crashed) = std::fs::read_to_string(&marker) {
        let crashed = PathBuf::from(crashed.trim());
        log::warn!(
            "{} crashed the previous scan and will be skipped",
            crashed.display()
        );
        if !cache.blocked.contains(&crashed) {
            cache.blocked.push(crashed);
        }
        let _ = std::fs::remove_file(&marker);
        cache.save(cache_file);
    }

    let mut report = ScanReport::default();
    let mut bundles = Vec::new();
    for path in find_bundles(folders) {
        if cache.blocked.contains(&path) {
            report.blocked.push(path);
            continue;
        }
        let modified = modified_seconds(&path);
        let known = cache
            .bundles
            .iter()
            .find(|b| b.path == path && b.modified == modified);
        let entry = match known {
            Some(entry) => entry.clone(),
            None => {
                progress(&path);
                if let Some(folder) = marker.parent() {
                    let _ = std::fs::create_dir_all(folder);
                }
                let _ = std::fs::write(&marker, path.display().to_string());
                let result = scan_bundle(&path);
                let _ = std::fs::remove_file(&marker);
                match result {
                    Ok(plugins) => CachedBundle {
                        path,
                        modified,
                        plugins,
                    },
                    Err(err) => {
                        report.failed.push((path, err.to_string()));
                        continue;
                    }
                }
            }
        };
        report.plugins.extend(entry.plugins.iter().cloned());
        bundles.push(entry);
    }
    cache.bundles = bundles;
    cache.save(cache_file);
    report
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

    #[test]
    fn a_bundle_that_crashed_the_last_scan_is_blocked() {
        let root = std::env::temp_dir().join(format!("olh-vst3-guard-{}", std::process::id()));
        let bundle = root.join("plugins").join("Crashy.vst3");
        std::fs::create_dir_all(&bundle).unwrap();
        let cache_file = root.join("cache.json");
        // Simulate a host that died while loading the bundle.
        std::fs::write(marker_file(&cache_file), bundle.display().to_string()).unwrap();

        let mut loaded = Vec::new();
        let report = scan_in(&[root.join("plugins")], &cache_file, &mut |p| {
            loaded.push(p.to_path_buf())
        });
        assert!(loaded.is_empty(), "the bundle must not be loaded again");
        assert_eq!(report.blocked, vec![bundle.clone()]);
        assert!(!marker_file(&cache_file).exists());

        // The block is remembered.
        let report = scan_in(&[root.join("plugins")], &cache_file, &mut |_| {});
        assert_eq!(report.blocked, vec![bundle]);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn empty_bundles_fail_without_taking_the_scan_down() {
        let root = std::env::temp_dir().join(format!("olh-vst3-empty-{}", std::process::id()));
        std::fs::create_dir_all(root.join("plugins").join("Empty.vst3")).unwrap();
        let cache_file = root.join("cache.json");
        let report = scan_in(&[root.join("plugins")], &cache_file, &mut |_| {});
        assert!(report.plugins.is_empty());
        assert_eq!(report.failed.len(), 1);
        assert!(cached_in(&cache_file).is_empty());
        std::fs::remove_dir_all(&root).unwrap();
    }
}
