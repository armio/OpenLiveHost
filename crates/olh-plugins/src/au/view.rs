//! Audio Unit editor views (Cocoa). Main thread only.
//!
//! An Audio Unit can offer its editor in three ways, tried in this order:
//!
//! 1. v3 units: a view controller, requested asynchronously
//! 2. v2 units: a Cocoa view factory class in a bundle (`CocoaUI`)
//! 3. neither: the system's generic parameter view (`AUGenericView`)

use std::ffi::c_void;
use std::mem::size_of;
use std::ptr::NonNull;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use block2::RcBlock;
use objc2::rc::{autoreleasepool, Retained};
use objc2::runtime::{AnyClass, AnyObject, Sel};
use objc2::{msg_send, sel};
use objc2_app_kit::{NSAutoresizingMaskOptions, NSView, NSViewController};
use objc2_audio_toolbox::{
    kAudioUnitProperty_CocoaUI, kAudioUnitProperty_RequestViewController, kAudioUnitScope_Global,
    AudioUnit, AudioUnitGetProperty, AudioUnitSetProperty,
};
use objc2_core_foundation::{kCFRunLoopDefaultMode, CFRetained, CFRunLoop, CFString, CFURL};
use objc2_foundation::{NSBundle, NSPoint, NSSize, NSString, NSURL};
use olh_core::plugin::PluginError;

use super::property_info;

/// How long to wait for a v3 unit to deliver its view controller.
const VIEW_CONTROLLER_TIMEOUT: Duration = Duration::from_secs(5);

/// `objc_msgSend`, to be cast to the signature of the method being called.
///
/// Editor classes come from third-party bundles, some built against decade
/// old headers whose type encodings differ from today's. Calling them
/// through the raw entry point avoids `msg_send!`'s debug-build encoding
/// checks rejecting a perfectly valid plugin.
fn raw_msg_send() -> unsafe extern "C-unwind" fn() {
    objc2::ffi::objc_msgSend
}

/// An open Audio Unit editor, embedded in a host-provided parent view.
pub(super) struct AuEditor {
    view: Retained<NSView>,
    /// Keeps a v3 unit's view controller alive for as long as its view.
    _controller: Option<Retained<NSViewController>>,
    last_size: (u32, u32),
}

fn frame_size(view: &NSView) -> (u32, u32) {
    let size = view.frame().size;
    (
        size.width.round().max(1.0) as u32,
        size.height.round().max(1.0) as u32,
    )
}

impl AuEditor {
    /// Create the unit's editor view and add it to `parent`.
    ///
    /// # Safety
    /// Must be called on the main thread. `unit` must be a valid Audio Unit
    /// and `parent` a valid `NSView*`.
    pub unsafe fn open(
        unit: AudioUnit,
        is_v3: bool,
        parent: *mut c_void,
    ) -> Result<Self, PluginError> {
        let parent = NonNull::new(parent.cast::<NSView>())
            .ok_or_else(|| PluginError::failed("no parent view for the editor"))?;
        let parent: &NSView = parent.as_ref();

        let mut controller = None;
        let mut view = None;
        autoreleasepool(|_| {
            if is_v3 {
                if let Some(vc) = request_view_controller(unit) {
                    view = Some(vc.view());
                    controller = Some(vc);
                }
            }
            if view.is_none() {
                view = cocoa_view(unit);
            }
            if view.is_none() {
                view = generic_view(unit);
            }
        });
        let view =
            view.ok_or_else(|| PluginError::Unsupported("this Audio Unit has no editor".into()))?;

        view.setFrameOrigin(NSPoint::new(0.0, 0.0));
        parent.addSubview(&view);
        let last_size = frame_size(&view);
        Ok(Self {
            view,
            _controller: controller,
            last_size,
        })
    }

    pub fn size(&self) -> (u32, u32) {
        frame_size(&self.view)
    }

    /// Has the unit resized its own view since the last call?
    pub fn poll_resize(&mut self) -> Option<(u32, u32)> {
        let size = frame_size(&self.view);
        if size != self.last_size {
            self.last_size = size;
            Some(size)
        } else {
            None
        }
    }

    pub fn can_resize(&self) -> bool {
        let mask = self.view.autoresizingMask();
        mask.contains(NSAutoresizingMaskOptions::ViewWidthSizable)
            && mask.contains(NSAutoresizingMaskOptions::ViewHeightSizable)
    }

    pub fn set_size(&mut self, width: u32, height: u32) -> (u32, u32) {
        self.view
            .setFrameSize(NSSize::new(width as f64, height as f64));
        self.last_size = frame_size(&self.view);
        self.last_size
    }

    pub fn close(self) {
        self.view.removeFromSuperview();
    }
}

/// Ask a v3 unit for its view controller and wait for it on the run loop.
///
/// # Safety
/// Main thread only; `unit` must be valid.
unsafe fn request_view_controller(unit: AudioUnit) -> Option<Retained<NSViewController>> {
    let (size, _) = property_info(
        unit,
        kAudioUnitProperty_RequestViewController,
        kAudioUnitScope_Global,
        0,
    )?;
    if size as usize != size_of::<*const c_void>() {
        return None;
    }

    let (tx, rx) = mpsc::channel::<usize>();
    let block = RcBlock::new(move |controller: *mut NSViewController| {
        // The block may run on another thread: retain there and pass the
        // reference across as a plain address.
        let raw = Retained::retain(controller).map_or(0, |c| Retained::into_raw(c) as usize);
        let _ = tx.send(raw);
    });
    let block_ptr: *const c_void =
        (&*block as *const block2::Block<dyn Fn(*mut NSViewController)>).cast();
    let status = AudioUnitSetProperty(
        unit,
        kAudioUnitProperty_RequestViewController,
        kAudioUnitScope_Global,
        0,
        (&block_ptr as *const *const c_void).cast::<c_void>(),
        size_of::<*const c_void>() as u32,
    );
    if status != 0 {
        return None;
    }

    let deadline = Instant::now() + VIEW_CONTROLLER_TIMEOUT;
    loop {
        match rx.try_recv() {
            Ok(raw) => return Retained::from_raw(raw as *mut NSViewController),
            Err(mpsc::TryRecvError::Disconnected) => return None,
            Err(mpsc::TryRecvError::Empty) => {}
        }
        if Instant::now() >= deadline {
            log::warn!("timed out waiting for an Audio Unit view controller");
            return None;
        }
        CFRunLoop::run_in_mode(kCFRunLoopDefaultMode, 0.01, false);
    }
}

/// Create a v2 unit's custom Cocoa view through its view factory class.
///
/// # Safety
/// Main thread only; `unit` must be valid.
unsafe fn cocoa_view(unit: AudioUnit) -> Option<Retained<NSView>> {
    let pointer = size_of::<*const c_void>();
    let (size, _) = property_info(unit, kAudioUnitProperty_CocoaUI, kAudioUnitScope_Global, 0)?;
    if (size as usize) < 2 * pointer {
        return None;
    }

    // `AudioUnitCocoaViewInfo` is a bundle URL followed by one or more class
    // names: an array of pointers, all of which we own once the call returns.
    let mut storage = vec![0_usize; (size as usize).div_ceil(pointer)];
    let mut size_io = size;
    let status = AudioUnitGetProperty(
        unit,
        kAudioUnitProperty_CocoaUI,
        kAudioUnitScope_Global,
        0,
        NonNull::new_unchecked(storage.as_mut_ptr().cast::<c_void>()),
        NonNull::from(&mut size_io),
    );
    if status != 0 {
        return None;
    }
    let filled = (size_io as usize / pointer).min(storage.len());
    if filled < 2 {
        return None;
    }
    let url = NonNull::new(storage[0] as *mut CFURL).map(|p| CFRetained::from_raw(p));
    let class_names: Vec<CFRetained<CFString>> = storage[1..filled]
        .iter()
        .filter_map(|&p| NonNull::new(p as *mut CFString))
        .map(|p| CFRetained::from_raw(p))
        .collect();
    let url = url?;
    let class_name = class_names.first()?;

    // CFURL/NSURL and CFString/NSString are toll-free bridged.
    let ns_url: &NSURL = &*(CFRetained::as_ptr(&url).as_ptr() as *const NSURL);
    let ns_class_name: &NSString = &*(CFRetained::as_ptr(class_name).as_ptr() as *const NSString);

    let bundle = NSBundle::bundleWithURL(ns_url)?;
    // Looking a class up loads the bundle's code if necessary.
    let class = bundle.classNamed(ns_class_name)?;
    let factory: Option<Retained<AnyObject>> = msg_send![class, new];
    let factory = factory?;

    let selector = sel!(uiViewForAudioUnit:withSize:);
    let responds: bool = msg_send![&*factory, respondsToSelector: selector];
    if !responds {
        return None;
    }
    type UiViewFn =
        unsafe extern "C-unwind" fn(*mut AnyObject, Sel, AudioUnit, NSSize) -> *mut NSView;
    let send: UiViewFn = std::mem::transmute(raw_msg_send());
    let view = send(
        Retained::as_ptr(&factory) as *mut AnyObject,
        selector,
        unit,
        NSSize::new(0.0, 0.0),
    );
    // The method returns an autoreleased view; take our own reference.
    Retained::retain(view)
}

fn generic_view_class() -> Option<&'static AnyClass> {
    if let Some(class) = AnyClass::get(c"AUGenericView") {
        return Some(class);
    }
    let path = NSString::from_str("/System/Library/Frameworks/CoreAudioKit.framework");
    let bundle = NSBundle::bundleWithPath(&path)?;
    // SAFETY: `-[NSBundle load]` takes no arguments and returns a BOOL.
    let _loaded: bool = unsafe { msg_send![&*bundle, load] };
    AnyClass::get(c"AUGenericView")
}

/// Create the system's generic parameter view for a unit without an editor.
///
/// # Safety
/// Main thread only; `unit` must be valid.
unsafe fn generic_view(unit: AudioUnit) -> Option<Retained<NSView>> {
    let class = generic_view_class()?;
    type AllocFn = unsafe extern "C-unwind" fn(*const AnyClass, Sel) -> *mut AnyObject;
    type InitFn = unsafe extern "C-unwind" fn(*mut AnyObject, Sel, AudioUnit) -> *mut NSView;
    let alloc: AllocFn = std::mem::transmute(raw_msg_send());
    let init: InitFn = std::mem::transmute(raw_msg_send());
    let allocated = alloc(class, sel!(alloc));
    if allocated.is_null() {
        return None;
    }
    // `init` methods return an owned (+1) reference.
    Retained::from_raw(init(allocated, sel!(initWithAudioUnit:), unit))
}
