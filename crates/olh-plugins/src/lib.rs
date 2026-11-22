//! # olh-plugins
//!
//! The plugin formats OpenLiveHost can host, behind the format-independent
//! traits of `olh-core`:
//!
//! * **Audio Units** (macOS) — [`au`]
//! * **VST3** — [`vst3`]
//! * built-in utilities — re-exported from `olh-core`
//!
//! [`HostLoader`] instantiates any supported plugin from its descriptor,
//! [`scan`] lists what is installed, and a [`scanner::Rescan`] looks at new
//! plugins in scanner processes, never in the host.

use olh_core::builtin::{self, BuiltinLoader};
use olh_core::plugin::{PluginDescriptor, PluginError, PluginFormat, PluginInstance, PluginLoader};

#[cfg(target_os = "macos")]
pub mod au;
pub mod au_id;
pub mod presets;
pub mod scanner;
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
/// by the last rescan, each with the chain widths it can run at where a
/// rescan or an earlier load found them out. No plugin code is loaded.
pub fn scan() -> Vec<PluginDescriptor> {
    let mut plugins = builtins_and_audio_units();
    plugins.extend(vst3::cached());
    widths::apply(&mut plugins);
    plugins
}

/// Allow this process more open files than the system's default.
///
/// macOS starts programs with a limit of 256 open files, and plugins use
/// them up quickly: many open several as they load (threads waiting on
/// network or file events, licence checks). Once the limit is reached, the
/// next plugin to need one fails, and some plugins crash when that happens.
/// The limit is raised as far as the system allows, up to 10 240. Returns
/// the limit now in force, if it could be read.
pub fn raise_open_file_limit() -> Option<u64> {
    #[cfg(unix)]
    {
        // SAFETY: getrlimit and setrlimit with a valid, initialized struct.
        unsafe {
            let mut limit: libc::rlimit = std::mem::zeroed();
            if libc::getrlimit(libc::RLIMIT_NOFILE, &mut limit) != 0 {
                return None;
            }
            let wanted = limit.rlim_max.min(10_240);
            if limit.rlim_cur < wanted {
                let raised = libc::rlimit {
                    rlim_cur: wanted,
                    rlim_max: limit.rlim_max,
                };
                if libc::setrlimit(libc::RLIMIT_NOFILE, &raised) == 0 {
                    return Some(wanted);
                }
            }
            Some(limit.rlim_cur)
        }
    }
    #[cfg(not(unix))]
    None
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
            widens: None,
        };
        let err = HostLoader::new().instantiate(&descriptor).err().unwrap();
        assert!(err.to_string().contains("macOS"), "{err}");
    }
}
