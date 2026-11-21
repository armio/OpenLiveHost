//! # olh-plugins
//!
//! The plugin formats OpenLiveHost can host, behind the format-independent
//! traits of `olh-core`:
//!
//! * **Audio Units** (macOS) — [`au`]
//! * **VST3** — [`vst3`]
//! * built-in utilities — re-exported from `olh-core`
//!
//! [`HostLoader`] instantiates any supported plugin from its descriptor and
//! [`scan`] lists what is installed.

use olh_core::builtin::{self, BuiltinLoader};
use olh_core::plugin::{PluginDescriptor, PluginError, PluginFormat, PluginInstance, PluginLoader};

#[cfg(target_os = "macos")]
pub mod au;
pub mod au_id;
pub mod vst3;
pub mod widths;

/// Instantiates plugins of every supported format.
#[derive(Default)]
pub struct HostLoader {
    builtin: BuiltinLoader,
    vst3: vst3::Vst3Loader,
}

impl HostLoader {
    pub fn new() -> Self {
        Self::default()
    }
}

impl PluginLoader for HostLoader {
    fn instantiate(
        &mut self,
        descriptor: &PluginDescriptor,
    ) -> Result<Box<dyn PluginInstance>, PluginError> {
        match descriptor.format {
            PluginFormat::Builtin => self.builtin.instantiate(descriptor),
            PluginFormat::AudioUnit => {
                #[cfg(target_os = "macos")]
                {
                    au::instantiate(descriptor)
                }
                #[cfg(not(target_os = "macos"))]
                {
                    Err(PluginError::Unsupported(
                        "Audio Units are only available on macOS".into(),
                    ))
                }
            }
            PluginFormat::Vst3 => self.vst3.instantiate(descriptor),
            PluginFormat::Clap => Err(PluginError::Unsupported(
                "CLAP hosting is not implemented yet".into(),
            )),
        }
    }
}

fn builtins_and_audio_units() -> Vec<PluginDescriptor> {
    #[cfg(target_os = "macos")]
    {
        let mut plugins = builtin::descriptors();
        plugins.extend(au::scan());
        plugins
    }
    #[cfg(not(target_os = "macos"))]
    {
        builtin::descriptors()
    }
}

/// List the plugins the host can load on this machine, quickly: the
/// built-ins, all installed Audio Units (macOS), and the VST3 plugins found
/// by the last [`rescan`], each with the chain widths it can run at where a
/// rescan or an earlier load found them out. No plugin code is loaded.
pub fn scan() -> Vec<PluginDescriptor> {
    let mut plugins = builtins_and_audio_units();
    plugins.extend(vst3::cached());
    widths::apply(&mut plugins);
    plugins
}

/// Like [`scan`], but looks through the VST3 folders again. New and changed
/// VST3 bundles are loaded to find out what they contain, and every plugin
/// whose widths are not known yet is loaded once to ask (see [`widths`]),
/// which can take a while; `progress` is called with each bundle before it
/// is loaded. Plugins that could not be asked are reported with the
/// bundles that failed.
pub fn rescan(
    progress: &mut dyn FnMut(&std::path::Path),
) -> (Vec<PluginDescriptor>, vst3::ScanReport) {
    let mut plugins = builtins_and_audio_units();
    let mut report = vst3::scan(progress);
    plugins.extend(report.plugins.iter().cloned());
    // Every plugin not asked before is loaded once and asked which widths
    // it can run at, so the list can say so from then on.
    if let Some(file) = widths::default_file() {
        let mut loader = HostLoader::new();
        let failed = widths::probe_missing(&file, &mut plugins, &mut loader, &mut |plugin| {
            log::info!("asking {} which widths it takes", plugin.name);
        });
        for (name, reason) in failed {
            report.failed.push((name.into(), reason));
        }
    }
    (plugins, report)
}

/// Let the platform's main event loop run for up to `seconds`.
///
/// Audio Units deliver parameter notifications and asynchronous callbacks
/// through the main thread's run loop. A GUI application runs that loop
/// anyway; a headless host must call this regularly from its main thread.
/// On other platforms it simply sleeps.
pub fn run_main_loop(seconds: f64) {
    #[cfg(target_os = "macos")]
    {
        use objc2_core_foundation::{kCFRunLoopDefaultMode, CFRunLoop};
        // SAFETY: reading an immutable CoreFoundation constant.
        let mode = unsafe { kCFRunLoopDefaultMode };
        CFRunLoop::run_in_mode(mode, seconds, false);
    }
    #[cfg(not(target_os = "macos"))]
    std::thread::sleep(std::time::Duration::from_secs_f64(seconds.max(0.0)));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtins_are_always_available() {
        let plugins = scan();
        let trim = plugins
            .iter()
            .find(|p| p.format == PluginFormat::Builtin && p.id == "gain")
            .expect("built-in trim");
        let mut loader = HostLoader::new();
        let mut instance = loader.instantiate(trim).unwrap();
        assert!(!instance.params().is_empty());
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn audio_units_report_a_clear_error_off_macos() {
        let descriptor = PluginDescriptor {
            format: PluginFormat::AudioUnit,
            id: "aufx:dely:appl".into(),
            name: "AUDelay".into(),
            vendor: String::new(),
            version: String::new(),
            category: String::new(),
            path: Default::default(),
            is_instrument: false,
            widths: None,
        };
        let err = HostLoader::new().instantiate(&descriptor).err().unwrap();
        assert!(err.to_string().contains("macOS"), "{err}");
    }
}
