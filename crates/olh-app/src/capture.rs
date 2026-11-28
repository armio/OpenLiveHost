//! Pictures of plugin editor windows, for the chains' thumbnails (macOS).
//!
//! Three ways, best first:
//! - ScreenCaptureKit (macOS 14.4 and later), asking only for this
//!   program's own windows, which needs no screen-recording permission;
//! - the window server's copy of the window (`CGWindowListCreateImage`),
//!   before that;
//! - and failing those, the editor view drawing itself into a bitmap, which
//!   misses what a plugin draws on the graphics card.
//!
//! ScreenCaptureKit answers on a queue of its own; the picture waits in a
//! [`Pending`] for the interface to collect.

use std::ffi::c_void;
use std::ptr::NonNull;
use std::sync::{Arc, Mutex};

use block2::RcBlock;
use objc2::runtime::AnyClass;
use objc2::{sel, AllocAnyThread};
use objc2_app_kit::NSWindow;
use objc2_core_foundation::{CFRetained, CGPoint, CGRect, CGSize};
use objc2_core_graphics::{
    CGColorSpace, CGContext, CGImage, CGWindowID, CGWindowImageOption, CGWindowListOption,
};
use objc2_foundation::NSError;
use objc2_screen_capture_kit::{
    SCContentFilter, SCScreenshotManager, SCShareableContent, SCStreamConfiguration,
};

use crate::thumbnails::{content_rows, Picture, KEEP_HEIGHT, KEEP_WIDTH};

/// A picture being taken: `Some(None)` once it is known there is none.
#[derive(Clone, Default)]
pub struct Pending(Arc<Mutex<Option<Option<Picture>>>>);

impl Pending {
    fn finish(&self, picture: Option<Picture>) {
        if let Ok(mut slot) = self.0.lock() {
            *slot = Some(picture);
        }
    }

    /// The outcome, once there is one.
    pub fn take(&self) -> Option<Option<Picture>> {
        self.0.lock().ok()?.take()
    }
}

/// The window's size and its content's (the editor's), in points.
#[derive(Clone, Copy)]
struct Geometry {
    number: CGWindowID,
    frame: CGSize,
    content_height: f64,
    /// Pixels to a point the picture is taken at.
    scale: f64,
    /// The width and height a picture is made to fit, for a thumbnail;
    /// `None` keeps it whole.
    keep: Option<(usize, usize)>,
}

/// Start taking a picture of an editor window's content, the size a
/// thumbnail is kept.
pub fn capture(window: &NSWindow) -> Pending {
    capture_sized(window, 1.0, Some((KEEP_WIDTH, KEEP_HEIGHT)))
}

/// Start taking a picture of a window's content as it is on screen, at the
/// screen's own resolution: for agents' pictures of the app.
pub fn capture_whole(window: &NSWindow) -> Pending {
    capture_sized(window, window.backingScaleFactor(), None)
}

fn capture_sized(window: &NSWindow, scale: f64, keep: Option<(usize, usize)>) -> Pending {
    let pending = Pending::default();
    let frame = window.frame().size;
    let Some(content) = window.contentView() else {
        pending.finish(None);
        return pending;
    };
    let geometry = Geometry {
        number: window.windowNumber() as CGWindowID,
        frame,
        content_height: content.frame().size.height,
        scale,
        keep,
    };
    if screen_capture_kit_available() {
        log::debug!(
            "picture of window {} through ScreenCaptureKit",
            geometry.number
        );
        with_screen_capture_kit(geometry, pending.clone());
        return pending;
    }
    let picture = from_window_server(geometry).or_else(|| {
        log::debug!("picture of window {} drawn by its view", geometry.number);
        from_view(window, keep)
    });
    pending.finish(picture);
    pending
}

/// macOS 14.4 or later: ScreenCaptureKit, for this program's windows.
fn screen_capture_kit_available() -> bool {
    // Weakly linked: on older systems the classes are not there at all.
    let content = AnyClass::get(c"SCShareableContent").is_some_and(|class| {
        class
            .metaclass()
            .responds_to(sel!(getCurrentProcessShareableContentWithCompletionHandler:))
    });
    content && AnyClass::get(c"SCScreenshotManager").is_some()
}

fn with_screen_capture_kit(geometry: Geometry, pending: Pending) {
    let found = pending.clone();
    let handler = RcBlock::new(
        move |content: *mut SCShareableContent, _error: *mut NSError| {
            // SAFETY: ScreenCaptureKit hands over a valid object or null.
            let Some(content) = (unsafe { content.as_ref() }) else {
                log::info!("ScreenCaptureKit lists no windows of this program");
                found.finish(None);
                return;
            };
            // SAFETY: plain property reads on a valid object.
            let window = unsafe { content.windows() }
                .iter()
                .find(|w| unsafe { w.windowID() } == geometry.number);
            let Some(window) = window else {
                found.finish(None);
                return;
            };
            // SAFETY: standard ScreenCaptureKit set-up; every object is
            // owned here and kept alive until the call returns.
            unsafe {
                let filter = SCContentFilter::initWithDesktopIndependentWindow(
                    SCContentFilter::alloc(),
                    &window,
                );
                let config = SCStreamConfiguration::new();
                // One pixel to a point is plenty for a thumbnail.
                let size = |points: f64| (points * geometry.scale).round().max(1.0) as usize;
                config.setWidth(size(geometry.frame.width));
                config.setHeight(size(geometry.frame.height));
                config.setShowsCursor(false);
                config.setIgnoreShadowsSingleWindow(true);
                let done = found.clone();
                let delivered = RcBlock::new(move |image: *mut CGImage, error: *mut NSError| {
                    if let Some(error) = error.as_ref() {
                        log::info!("ScreenCaptureKit took no picture: {error:?}");
                    }
                    let picture = image
                        .as_ref()
                        .and_then(picture_of)
                        .and_then(|whole| content_of(whole, geometry));
                    done.finish(picture);
                });
                SCScreenshotManager::captureImageWithFilter_configuration_completionHandler(
                    &filter,
                    &config,
                    Some(&delivered),
                );
            }
        },
    );
    // SAFETY: the handler owns everything it uses.
    unsafe { SCShareableContent::getCurrentProcessShareableContentWithCompletionHandler(&handler) };
}

/// Before macOS 14.4: the window server's copy of the window.
fn from_window_server(geometry: Geometry) -> Option<Picture> {
    // SAFETY: a constant defined by CoreGraphics.
    let everywhere = unsafe { objc2_core_graphics::CGRectNull };
    #[allow(deprecated)]
    let image = objc2_core_graphics::CGWindowListCreateImage(
        everywhere,
        CGWindowListOption::OptionIncludingWindow,
        geometry.number,
        if geometry.keep.is_some() {
            CGWindowImageOption::BoundsIgnoreFraming | CGWindowImageOption::NominalResolution
        } else {
            CGWindowImageOption::BoundsIgnoreFraming | CGWindowImageOption::BestResolution
        },
    )?;
    let whole = picture_of(&image)?;
    content_of(whole, geometry).filter(|p| !p.is_blank())
}

/// Last of all: the editor view draws itself into a bitmap.
fn from_view(window: &NSWindow, keep: Option<(usize, usize)>) -> Option<Picture> {
    let view = window.contentView()?;
    let bounds = view.bounds();
    let rep = view.bitmapImageRepForCachingDisplayInRect(bounds)?;
    view.cacheDisplayInRect_toBitmapImageRep(bounds, &rep);
    let image = rep.CGImage()?;
    picture_of(&image).map(|p| fit(p, keep))
}

/// A picture made to fit the size kept, if there is one.
fn fit(picture: Picture, keep: Option<(usize, usize)>) -> Picture {
    match keep {
        Some((width, height)) => picture.scaled_to_width(width, height),
        None => picture,
    }
}

/// The content's part of a picture of its whole window, made the size
/// kept.
fn content_of(whole: Picture, geometry: Geometry) -> Option<Picture> {
    let (top, rows) = content_rows(whole.height, geometry.frame.height, geometry.content_height);
    Some(fit(whole.rows(top, rows)?, geometry.keep))
}

/// `kCGImageAlphaPremultipliedLast | kCGBitmapByteOrder32Big`: bytes R, G,
/// B, A in memory.
const RGBA_PREMULTIPLIED: u32 = 1 | (4 << 12);

#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {
    fn CGBitmapContextCreate(
        data: *mut c_void,
        width: usize,
        height: usize,
        bits_per_component: usize,
        bytes_per_row: usize,
        space: Option<&CGColorSpace>,
        bitmap_info: u32,
    ) -> Option<NonNull<CGContext>>;
}

/// An image's pixels, whatever their layout, drawn into straight RGBA.
fn picture_of(image: &CGImage) -> Option<Picture> {
    let width = CGImage::width(Some(image));
    let height = CGImage::height(Some(image));
    if width == 0 || height == 0 || width > 16_384 || height > 16_384 {
        return None;
    }
    let mut rgba = vec![0u8; width * height * 4];
    let space = CGColorSpace::new_device_rgb()?;
    // SAFETY: the buffer is width × height × 4 bytes and outlives the
    // context, which is released at the end of this block.
    unsafe {
        let context = CGBitmapContextCreate(
            rgba.as_mut_ptr().cast(),
            width,
            height,
            8,
            width * 4,
            Some(&space),
            RGBA_PREMULTIPLIED,
        )?;
        let context: CFRetained<CGContext> = CFRetained::from_raw(context);
        let rect = CGRect::new(
            CGPoint::new(0.0, 0.0),
            CGSize::new(width as f64, height as f64),
        );
        CGContext::draw_image(Some(&context), rect, Some(image));
    }
    unpremultiply(&mut rgba);
    Picture::new(width, height, rgba)
}

fn unpremultiply(rgba: &mut [u8]) {
    for p in rgba.as_chunks_mut::<4>().0 {
        let a = p[3] as u32;
        if a > 0 && a < 255 {
            for c in &mut p[..3] {
                *c = ((*c as u32 * 255 + a / 2) / a).min(255) as u8;
            }
        }
    }
}
