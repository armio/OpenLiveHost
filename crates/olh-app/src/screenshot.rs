//! Pictures of the app's own window, for agents.
//!
//! On macOS the picture comes from the window server, as for plugin
//! thumbnails (see `capture`), and arrives a moment after it is asked for.
//! Elsewhere (Linux, where the app is developed and tested) it is taken
//! with ImageMagick's `import`, when that is installed.

use gpui_kit::Window;

use crate::thumbnails::Picture;

/// A picture of the window being taken.
pub struct Taking {
    #[cfg(target_os = "macos")]
    pending: crate::capture::Pending,
    #[cfg(not(target_os = "macos"))]
    done: Option<Result<Picture, String>>,
}

impl Taking {
    /// The picture, once it has been taken.
    pub fn take(&mut self) -> Option<Result<Picture, String>> {
        #[cfg(target_os = "macos")]
        {
            self.pending
                .take()
                .map(|picture| picture.ok_or_else(|| "No picture of the window".to_string()))
        }
        #[cfg(not(target_os = "macos"))]
        {
            self.done.take()
        }
    }
}

/// Start taking a picture of `window`.
pub fn start(window: &Window) -> Result<Taking, String> {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    let handle = HasWindowHandle::window_handle(window)
        .map_err(|e| format!("The window cannot be found: {e}"))?
        .as_raw();
    #[cfg(target_os = "macos")]
    {
        use objc2_app_kit::NSView;
        let RawWindowHandle::AppKit(handle) = handle else {
            return Err("The window is not an AppKit window".into());
        };
        // SAFETY: the handle comes from the live window, on the main thread.
        let view: &NSView = unsafe { handle.ns_view.cast().as_ref() };
        let window = view.window().ok_or("The window is not on screen")?;
        Ok(Taking {
            pending: crate::capture::capture_whole(&window),
        })
    }
    #[cfg(not(target_os = "macos"))]
    {
        let id: u64 = match handle {
            RawWindowHandle::Xcb(handle) => u64::from(handle.window.get()),
            RawWindowHandle::Xlib(handle) => handle.window,
            _ => return Err("Pictures of the window need X11 here".into()),
        };
        Ok(Taking {
            done: Some(with_import(id)),
        })
    }
}

/// The window `id` through ImageMagick's `import`.
#[cfg(not(target_os = "macos"))]
fn with_import(id: u64) -> Result<Picture, String> {
    let file = std::env::temp_dir().join(format!("olh-window-{}.png", std::process::id()));
    let status = std::process::Command::new("import")
        .arg("-window")
        .arg(format!("0x{id:x}"))
        .arg(format!("PNG32:{}", file.display()))
        .status()
        .map_err(|e| format!("Could not run import (ImageMagick): {e}"))?;
    if !status.success() {
        return Err(format!("import (ImageMagick) failed: {status}"));
    }
    let bytes = std::fs::read(&file).map_err(|e| e.to_string())?;
    let _ = std::fs::remove_file(&file);
    Picture::from_png(&bytes).ok_or_else(|| "The picture could not be read".to_string())
}
