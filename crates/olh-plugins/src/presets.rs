//! Where preset files of Audio Units and VST3 plugins are kept, and
//! finding them.
//!
//! Both formats keep their presets in folders named after the plugin's
//! maker and the plugin: `~/Library/Audio/Presets/<maker>/<plugin>/` on a
//! Mac (and the same under `/Library` for every user), `~/.vst3/presets/`
//! on Linux. Subfolders are categories.

use std::path::{Path, PathBuf};

use olh_core::plugin::{PluginDescriptor, PluginFormat};

/// A preset file found for a plugin.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PresetFile {
    /// Its name: the file's, without the extension.
    pub name: String,
    /// The subfolder it is in, if any: a category.
    pub category: Option<String>,
    pub path: PathBuf,
}

/// The extension of a format's preset files (without the dot), if it has
/// them.
pub fn extension(format: PluginFormat) -> Option<&'static str> {
    match format {
        PluginFormat::AudioUnit => Some("aupreset"),
        PluginFormat::Vst3 => Some("vstpreset"),
        PluginFormat::Builtin | PluginFormat::Clap => None,
    }
}

/// A file or folder name that is safe on every system.
fn folder_name(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| if "/\\:*?\"<>|".contains(c) { '_' } else { c })
        .collect();
    cleaned.trim().trim_matches('.').to_string()
}

/// The folders a plugin's presets are looked for in, the user's own first.
pub fn folders(plugin: &PluginDescriptor) -> Vec<PathBuf> {
    if extension(plugin.format).is_none() {
        return Vec::new();
    }
    let maker = folder_name(&plugin.vendor);
    let name = folder_name(&plugin.name);
    let mut roots = Vec::new();
    if cfg!(target_os = "macos") {
        if let Some(home) = dirs::home_dir() {
            roots.push(home.join("Library/Audio/Presets"));
        }
        roots.push(PathBuf::from("/Library/Audio/Presets"));
    } else if plugin.format == PluginFormat::Vst3 {
        if let Some(home) = dirs::home_dir() {
            roots.push(home.join(".vst3/presets"));
        }
        roots.push(PathBuf::from("/usr/share/vst3/presets"));
        roots.push(PathBuf::from("/usr/local/share/vst3/presets"));
    }
    roots
        .into_iter()
        .map(|root| root.join(&maker).join(&name))
        .collect()
}

/// Where a preset saved by the user goes: the first of the [`folders`].
pub fn user_folder(plugin: &PluginDescriptor) -> Option<PathBuf> {
    folders(plugin).into_iter().next()
}

/// Every preset file found for a plugin, sorted by category and name.
pub fn find(plugin: &PluginDescriptor) -> Vec<PresetFile> {
    let Some(ext) = extension(plugin.format) else {
        return Vec::new();
    };
    let mut found = Vec::new();
    for folder in folders(plugin) {
        collect(&folder, None, ext, 0, &mut found);
    }
    found.sort_by(|a, b| {
        (a.category.as_deref(), a.name.to_lowercase())
            .cmp(&(b.category.as_deref(), b.name.to_lowercase()))
    });
    found.dedup_by(|a, b| a.path == b.path);
    found
}

fn collect(
    folder: &Path,
    category: Option<&str>,
    ext: &str,
    depth: usize,
    found: &mut Vec<PresetFile>,
) {
    let Ok(entries) = std::fs::read_dir(folder) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            if depth < 3 {
                let name = entry.file_name().to_string_lossy().into_owned();
                let sub = match category {
                    Some(parent) => format!("{parent}/{name}"),
                    None => name,
                };
                collect(&path, Some(&sub), ext, depth + 1, found);
            }
        } else if path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case(ext))
        {
            found.push(PresetFile {
                name: path
                    .file_stem()
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_default(),
                category: category.map(str::to_string),
                path,
            });
        }
    }
}

/// Where a preset of this name is saved for a plugin, its folders made if
/// need be.
pub fn path_for(plugin: &PluginDescriptor, name: &str) -> std::io::Result<PathBuf> {
    let ext = extension(plugin.format).ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "this kind of plugin has no preset files",
        )
    })?;
    let folder = user_folder(plugin).ok_or_else(|| {
        std::io::Error::new(std::io::ErrorKind::NotFound, "there is no home folder")
    })?;
    std::fs::create_dir_all(&folder)?;
    let name = folder_name(name);
    let name = if name.is_empty() {
        "Preset".to_string()
    } else {
        name
    };
    Ok(folder.join(format!("{name}.{ext}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plugin(format: PluginFormat) -> PluginDescriptor {
        PluginDescriptor {
            format,
            id: "x".into(),
            name: "Echo: Tape".into(),
            vendor: "Acme".into(),
            version: String::new(),
            category: String::new(),
            path: Default::default(),
            is_instrument: false,
            widths: None,
            widens: None,
        }
    }

    #[test]
    fn presets_are_kept_under_the_maker_and_the_plugin() {
        let folders = folders(&plugin(PluginFormat::Vst3));
        assert!(!folders.is_empty());
        assert!(folders[0].ends_with("Acme/Echo_ Tape"));
        assert!(folders_for_builtins_are_none());
        assert_eq!(extension(PluginFormat::AudioUnit), Some("aupreset"));
    }

    fn folders_for_builtins_are_none() -> bool {
        folders(&plugin(PluginFormat::Builtin)).is_empty()
    }

    #[test]
    fn presets_are_found_in_categories() {
        let root = std::env::temp_dir().join(format!("olh-presets-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("Warm")).unwrap();
        std::fs::write(root.join("Clean.vstpreset"), b"x").unwrap();
        std::fs::write(root.join("Warm/Dark.VSTPRESET"), b"x").unwrap();
        std::fs::write(root.join("notes.txt"), b"x").unwrap();
        let mut found = Vec::new();
        collect(&root, None, "vstpreset", 0, &mut found);
        found.sort_by(|a, b| a.name.cmp(&b.name));
        let names: Vec<_> = found
            .iter()
            .map(|p| (p.category.clone(), p.name.clone()))
            .collect();
        assert_eq!(
            names,
            [
                (None, "Clean".to_string()),
                (Some("Warm".to_string()), "Dark".to_string())
            ]
        );
        let _ = std::fs::remove_dir_all(&root);
    }
}
