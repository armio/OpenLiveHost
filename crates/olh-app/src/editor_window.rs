//! Native windows that host plugin editors.
//!
//! Plugin editors are native views, so they cannot be drawn inside the
//! egui UI; each one gets its own window. On macOS that is an `NSWindow`
//! whose content view is the editor's parent. On other platforms native
//! editors are not available yet and the generic parameter window is used.

use olh_core::{Engine, EngineEvent, SlotId};

/// All open plugin editor windows.
#[derive(Default)]
pub struct EditorWindows {
    #[cfg(target_os = "macos")]
    windows: std::collections::HashMap<SlotId, macos::EditorWindow>,
    /// Where the next window goes, so that windows do not stack exactly.
    #[cfg(target_os = "macos")]
    cascade: Option<(f64, f64)>,
}

impl EditorWindows {
    /// Can this build open native editors at all?
    pub fn supported() -> bool {
        cfg!(target_os = "macos")
    }

    pub fn is_open(&self, slot: SlotId) -> bool {
        #[cfg(target_os = "macos")]
        {
            self.windows.contains_key(&slot)
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = slot;
            false
        }
    }

    /// Open the editor of `slot` in a new window, or bring it to the front
    /// if it is already open.
    pub fn open(&mut self, engine: &mut Engine, slot: SlotId, title: &str) -> Result<(), String> {
        #[cfg(target_os = "macos")]
        {
            if let Some(window) = self.windows.get(&slot) {
                window.focus();
                return Ok(());
            }
            // Start over from the centre once every window has been closed.
            if self.windows.is_empty() {
                self.cascade = None;
            }
            let window = macos::EditorWindow::open(engine, slot, title, &mut self.cascade)?;
            self.windows.insert(slot, window);
            Ok(())
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = (engine, slot, title);
            Err("plugin editor windows are only available on macOS for now".into())
        }
    }

    pub fn close(&mut self, engine: &mut Engine, slot: SlotId) {
        #[cfg(target_os = "macos")]
        if let Some(window) = self.windows.remove(&slot) {
            window.close(engine, slot);
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = (engine, slot);
        }
    }

    pub fn close_all(&mut self, engine: &mut Engine) {
        #[cfg(target_os = "macos")]
        for (slot, window) in self.windows.drain() {
            window.close(engine, slot);
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = engine;
        }
    }

    /// Per-frame housekeeping: notice windows the user closed or resized and
    /// windows whose plugin is gone.
    pub fn update(&mut self, engine: &mut Engine) {
        #[cfg(target_os = "macos")]
        {
            let gone: Vec<SlotId> = self
                .windows
                .iter_mut()
                .filter_map(|(slot, window)| (!window.update(engine, *slot)).then_some(*slot))
                .collect();
            for slot in gone {
                if let Some(window) = self.windows.remove(&slot) {
                    window.close(engine, slot);
                }
            }
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = engine;
        }
    }

    /// React to engine events that concern editor windows.
    pub fn handle_event(&mut self, engine: &mut Engine, event: &EngineEvent) {
        #[cfg(target_os = "macos")]
        match *event {
            EngineEvent::EditorResized {
                slot,
                width,
                height,
            } => {
                if let Some(window) = self.windows.get_mut(&slot) {
                    window.set_content_size(width, height);
                }
            }
            EngineEvent::EditorClosed { slot } => self.close(engine, slot),
            _ => {}
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = (engine, event);
        }
    }
}

#[cfg(target_os = "macos")]
mod macos {
    use std::ffi::c_void;

    use objc2::rc::Retained;
    use objc2::{MainThreadMarker, MainThreadOnly};
    use objc2_app_kit::{NSApplication, NSBackingStoreType, NSWindow, NSWindowStyleMask};
    use objc2_foundation::{NSPoint, NSRect, NSSize, NSString};
    use olh_core::{Engine, ParentWindow, SlotId};

    pub struct EditorWindow {
        window: Retained<NSWindow>,
        /// Content size we last agreed on with the plugin.
        size: (u32, u32),
        resizable: bool,
    }

    fn content_size(window: &NSWindow) -> Option<(u32, u32)> {
        let size = window.contentView()?.frame().size;
        Some((
            size.width.round().max(1.0) as u32,
            size.height.round().max(1.0) as u32,
        ))
    }

    impl EditorWindow {
        pub fn open(
            engine: &mut Engine,
            slot: SlotId,
            title: &str,
            cascade: &mut Option<(f64, f64)>,
        ) -> Result<Self, String> {
            let mtm = MainThreadMarker::new()
                .ok_or("plugin editors can only be opened from the main thread")?;
            let instance = engine
                .slot_mut(slot)
                .and_then(|s| s.instance_mut())
                .ok_or("the plugin is not loaded")?;
            if !instance.has_editor() {
                return Err("this plugin has no editor".into());
            }

            let rect = NSRect::new(NSPoint::new(160.0, 160.0), NSSize::new(480.0, 320.0));
            // SAFETY: standard window creation on the main thread. The
            // window is owned by `self`, not released by AppKit on close.
            let window = unsafe {
                let window = NSWindow::initWithContentRect_styleMask_backing_defer(
                    NSWindow::alloc(mtm),
                    rect,
                    NSWindowStyleMask::Titled
                        | NSWindowStyleMask::Closable
                        | NSWindowStyleMask::Miniaturizable,
                    NSBackingStoreType::Buffered,
                    false,
                );
                window.setReleasedWhenClosed(false);
                window
            };
            window.setTitle(&NSString::from_str(title));

            let content = window
                .contentView()
                .ok_or("the editor window has no content view")?;
            let parent = Retained::as_ptr(&content) as *mut c_void;
            let size = instance
                .open_editor(ParentWindow::Cocoa(parent))
                .map_err(|e| e.to_string())?;
            let resizable = instance.editor_can_resize();

            if resizable {
                window.setStyleMask(
                    NSWindowStyleMask::Titled
                        | NSWindowStyleMask::Closable
                        | NSWindowStyleMask::Miniaturizable
                        | NSWindowStyleMask::Resizable,
                );
            }
            window.setContentSize(NSSize::new(size.0 as f64, size.1 as f64));
            // The first window is centred; each further one is offset from
            // the previous so that none hides another completely.
            let next = match *cascade {
                Some((x, y)) => window.cascadeTopLeftFromPoint(NSPoint::new(x, y)),
                None => {
                    window.center();
                    window.cascadeTopLeftFromPoint(NSPoint::new(0.0, 0.0))
                }
            };
            *cascade = Some((next.x, next.y));
            window.makeKeyAndOrderFront(None);

            Ok(Self {
                window,
                size,
                resizable,
            })
        }

        pub fn focus(&self) {
            self.window.makeKeyAndOrderFront(None);
        }

        /// The plugin asked for a new editor size.
        pub fn set_content_size(&mut self, width: u32, height: u32) {
            self.size = (width, height);
            self.window
                .setContentSize(NSSize::new(width as f64, height as f64));
        }

        /// Returns false once the window should be torn down.
        pub fn update(&mut self, engine: &mut Engine, slot: SlotId) -> bool {
            // Hidden with the app (⌘H), a window is not visible either, but
            // it was not closed: only a window gone while the app is shown
            // was.
            let app_hidden = MainThreadMarker::new()
                .is_some_and(|mtm| NSApplication::sharedApplication(mtm).isHidden());
            if !app_hidden && !self.window.isVisible() && !self.window.isMiniaturized() {
                // The user closed the window.
                return false;
            }
            let Some(instance) = engine.slot_mut(slot).and_then(|s| s.instance_mut()) else {
                // The plugin was removed or the session replaced.
                return false;
            };
            if !instance.editor_is_open() {
                return false;
            }
            if self.resizable {
                if let Some(current) = content_size(&self.window) {
                    if current != self.size {
                        // The user dragged the window; let the plugin
                        // decide what size it actually takes.
                        let accepted = instance.resize_editor(current.0, current.1);
                        self.size = accepted;
                        if accepted != current {
                            self.window
                                .setContentSize(NSSize::new(accepted.0 as f64, accepted.1 as f64));
                        }
                    }
                }
            }
            true
        }

        pub fn close(self, engine: &mut Engine, slot: SlotId) {
            if let Some(instance) = engine.slot_mut(slot).and_then(|s| s.instance_mut()) {
                instance.close_editor();
            }
            self.window.close();
        }
    }
}
