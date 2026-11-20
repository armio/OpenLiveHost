//! Loading VST3 modules (the code inside a `.vst3` bundle).

use std::ffi::c_void;
use std::path::{Path, PathBuf};

use olh_core::plugin::PluginError;
use vst3::Steinberg::*;
use vst3::{ComPtr, Interface};

use super::com::chars_to_string;

/// `GetPluginFactory`, exported by every VST3 module.
type GetFactoryFn = unsafe extern "system" fn() -> *mut IPluginFactory;

/// One class exported by a module's factory.
#[derive(Clone, Debug)]
pub(crate) struct ClassInfo {
    pub cid: TUID,
    pub name: String,
    /// `Audio Module Class` for processors.
    pub category: String,
    /// E.g. `Fx|Dynamics` or `Instrument|Synth`.
    pub sub_categories: String,
    pub vendor: String,
    pub version: String,
}

/// A loaded VST3 module and its factory.
///
/// Modules are never unloaded while the host runs: plugin binaries commonly
/// register Objective-C classes or keep global state that does not survive
/// being unloaded and loaded again.
pub(crate) struct Module {
    factory: ComPtr<IPluginFactory>,
    path: PathBuf,
    _library: platform::Library,
}

impl Module {
    /// Load the module of the bundle at `bundle`.
    pub fn load(bundle: &Path) -> Result<Self, PluginError> {
        if !bundle.exists() {
            return Err(PluginError::NotFound(bundle.display().to_string()));
        }
        // SAFETY: loading a plugin runs its initialization code; that is
        // inherent to hosting plugins. The symbols are called with the
        // signatures the VST3 module interface defines.
        unsafe {
            let (library, get_factory) = platform::Library::open(bundle)?;
            let factory = ComPtr::from_raw(get_factory()).ok_or_else(|| {
                PluginError::Load(format!("{} has no plugin factory", bundle.display()))
            })?;
            Ok(Self {
                factory,
                path: bundle.to_path_buf(),
                _library: library,
            })
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Every class the factory exports.
    pub fn classes(&self) -> Vec<ClassInfo> {
        // SAFETY: the factory is valid for the lifetime of `self`; the info
        // structs are plain data, valid when zeroed.
        unsafe {
            let mut factory_info: PFactoryInfo = std::mem::zeroed();
            let factory_vendor = if self.factory.getFactoryInfo(&mut factory_info) == kResultOk {
                chars_to_string(&factory_info.vendor)
            } else {
                String::new()
            };
            let factory2 = self.factory.cast::<IPluginFactory2>();

            let count = self.factory.countClasses().max(0);
            let mut classes = Vec::with_capacity(count as usize);
            for index in 0..count {
                if let Some(factory2) = &factory2 {
                    let mut info: PClassInfo2 = std::mem::zeroed();
                    if factory2.getClassInfo2(index, &mut info) == kResultOk {
                        let vendor = chars_to_string(&info.vendor);
                        classes.push(ClassInfo {
                            cid: info.cid,
                            name: chars_to_string(&info.name),
                            category: chars_to_string(&info.category),
                            sub_categories: chars_to_string(&info.subCategories),
                            vendor: if vendor.is_empty() {
                                factory_vendor.clone()
                            } else {
                                vendor
                            },
                            version: chars_to_string(&info.version),
                        });
                        continue;
                    }
                }
                let mut info: PClassInfo = std::mem::zeroed();
                if self.factory.getClassInfo(index, &mut info) == kResultOk {
                    classes.push(ClassInfo {
                        cid: info.cid,
                        name: chars_to_string(&info.name),
                        category: chars_to_string(&info.category),
                        sub_categories: String::new(),
                        vendor: factory_vendor.clone(),
                        version: String::new(),
                    });
                }
            }
            classes
        }
    }

    /// Instantiate class `cid` and return its `I` interface.
    pub fn create<I: Interface>(&self, cid: &TUID) -> Result<ComPtr<I>, PluginError> {
        let mut object: *mut c_void = std::ptr::null_mut();
        // SAFETY: both ids are 16-byte arrays, as `createInstance` expects.
        let result = unsafe {
            self.factory.createInstance(
                cid.as_ptr() as FIDString,
                I::IID.as_ptr() as FIDString,
                &mut object,
            )
        };
        // SAFETY: on success the factory returned an owned `I` pointer.
        unsafe { ComPtr::from_raw(object.cast::<I>()) }
            .filter(|_| result == kResultOk)
            .ok_or_else(|| PluginError::Load("the plugin could not be instantiated".into()))
    }
}

#[cfg(target_os = "macos")]
mod platform {
    use std::ffi::c_void;
    use std::path::Path;

    use objc2_core_foundation::{CFBundle, CFRetained, CFString, CFURL};
    use olh_core::plugin::PluginError;

    use super::GetFactoryFn;

    type BundleEntryFn = unsafe extern "system" fn(*mut c_void) -> bool;
    type BundleExitFn = unsafe extern "system" fn() -> bool;

    pub struct Library {
        bundle: CFRetained<CFBundle>,
    }

    impl Library {
        fn symbol(&self, name: &str) -> *mut c_void {
            self.bundle
                .function_pointer_for_name(Some(&CFString::from_str(name)))
        }

        pub unsafe fn open(path: &Path) -> Result<(Self, GetFactoryFn), PluginError> {
            let fail = |what: &str| PluginError::Load(format!("{}: {what}", path.display()));
            let url = CFURL::from_directory_path(path).ok_or_else(|| fail("not a valid path"))?;
            let bundle = CFBundle::new(None, Some(&url)).ok_or_else(|| fail("not a bundle"))?;
            if !bundle.load_executable() {
                return Err(fail("the plugin's code could not be loaded"));
            }
            let library = Self { bundle };

            let get_factory = library.symbol("GetPluginFactory");
            if get_factory.is_null() {
                return Err(fail("not a VST3 module (no GetPluginFactory)"));
            }
            let entry = library.symbol("bundleEntry");
            if !entry.is_null() {
                let entry: BundleEntryFn = std::mem::transmute(entry);
                let bundle_ref = CFRetained::as_ptr(&library.bundle)
                    .as_ptr()
                    .cast::<c_void>();
                if !entry(bundle_ref) {
                    return Err(fail("the plugin refused to initialize"));
                }
            }
            Ok((
                library,
                std::mem::transmute::<*mut c_void, GetFactoryFn>(get_factory),
            ))
        }
    }

    impl Drop for Library {
        fn drop(&mut self) {
            let exit = self.symbol("bundleExit");
            if !exit.is_null() {
                // SAFETY: `bundleExit` takes no arguments; the factory has
                // been released before the library is dropped.
                unsafe {
                    let exit: BundleExitFn = std::mem::transmute(exit);
                    exit();
                }
            }
            // The executable itself stays loaded (see `Module`).
        }
    }
}

#[cfg(not(target_os = "macos"))]
mod platform {
    use std::ffi::c_void;
    use std::path::{Path, PathBuf};

    use olh_core::plugin::PluginError;

    use super::GetFactoryFn;

    type ExitFn = unsafe extern "system" fn() -> bool;

    pub struct Library {
        library: Option<libloading::Library>,
    }

    /// The shared library inside a bundle directory (or the path itself for
    /// single-file plugins).
    fn binary_path(bundle: &Path) -> PathBuf {
        if bundle.is_file() {
            return bundle.to_path_buf();
        }
        let stem = bundle.file_stem().unwrap_or_default();
        let (folder, extension) = if cfg!(target_os = "windows") {
            (format!("{}-win", std::env::consts::ARCH), "vst3")
        } else {
            (format!("{}-linux", std::env::consts::ARCH), "so")
        };
        bundle
            .join("Contents")
            .join(folder)
            .join(stem)
            .with_extension(extension)
    }

    impl Library {
        pub unsafe fn open(path: &Path) -> Result<(Self, GetFactoryFn), PluginError> {
            let binary = binary_path(path);
            let fail = |what: String| PluginError::Load(format!("{}: {what}", binary.display()));
            let library = libloading::Library::new(&binary).map_err(|e| fail(e.to_string()))?;

            let get_factory = *library
                .get::<GetFactoryFn>(b"GetPluginFactory\0")
                .map_err(|_| fail("not a VST3 module (no GetPluginFactory)".into()))?;

            #[cfg(unix)]
            {
                type EntryFn = unsafe extern "system" fn(*mut c_void) -> bool;
                if let Ok(entry) = library.get::<EntryFn>(b"ModuleEntry\0") {
                    let entry = *entry;
                    // `ModuleEntry` receives the library handle.
                    let raw = libloading::os::unix::Library::from(library).into_raw();
                    let ok = entry(raw);
                    let library =
                        libloading::Library::from(libloading::os::unix::Library::from_raw(raw));
                    if !ok {
                        return Err(fail("the plugin refused to initialize".into()));
                    }
                    return Ok((
                        Self {
                            library: Some(library),
                        },
                        get_factory,
                    ));
                }
            }
            #[cfg(windows)]
            {
                type InitFn = unsafe extern "system" fn() -> bool;
                if let Ok(init) = library.get::<InitFn>(b"InitDll\0") {
                    if !(*init)() {
                        return Err(fail("the plugin refused to initialize".into()));
                    }
                }
            }
            let _ = std::ptr::null::<c_void>();
            Ok((
                Self {
                    library: Some(library),
                },
                get_factory,
            ))
        }
    }

    impl Drop for Library {
        fn drop(&mut self) {
            if let Some(library) = self.library.take() {
                let name: &[u8] = if cfg!(windows) {
                    b"ExitDll\0"
                } else {
                    b"ModuleExit\0"
                };
                // SAFETY: the exit function takes no arguments; the factory
                // has been released before the library is dropped.
                unsafe {
                    if let Ok(exit) = library.get::<ExitFn>(name) {
                        (*exit)();
                    }
                }
                // Keep the code mapped (see `Module`).
                std::mem::forget(library);
            }
        }
    }
}
