//! Audio Unit behaviour that needs the main thread and a running AppKit:
//! asynchronous (v3-style) instantiation and editor views.
//!
//! This is a plain binary (`harness = false`) because the default test
//! harness runs tests on worker threads.

#[cfg(not(target_os = "macos"))]
fn main() {
    println!("Audio Unit main-thread tests only run on macOS");
}

#[cfg(target_os = "macos")]
fn main() {
    macos::run();
    println!("au_main_thread: all checks passed");
}

#[cfg(target_os = "macos")]
mod macos {
    use std::ffi::c_void;

    use objc2::rc::Retained;
    use objc2::{MainThreadMarker, MainThreadOnly};
    use objc2_app_kit::{
        NSApplication, NSApplicationActivationPolicy, NSBackingStoreType, NSWindow,
        NSWindowStyleMask,
    };
    use objc2_foundation::{NSPoint, NSRect, NSSize};
    use olh_core::plugin::{
        ActivateConfig, EventQueue, ParentWindow, PluginDescriptor, PluginFormat, PluginInstance,
        ProcessContext, Transport,
    };
    use olh_core::AudioBuffer;
    use olh_plugins::au;

    fn apple(kind: &str, subtype: &str) -> PluginDescriptor {
        PluginDescriptor {
            format: PluginFormat::AudioUnit,
            id: format!("{kind}:{subtype}:appl"),
            name: format!("Apple {subtype}"),
            vendor: "Apple".into(),
            version: String::new(),
            category: String::new(),
            path: Default::default(),
            is_instrument: false,
            widths: None,
            widens: None,
        }
    }

    fn render_a_few_blocks(instance: &mut dyn PluginInstance) {
        let mut processor = instance
            .activate(&ActivateConfig {
                sample_rate: 48_000.0,
                max_block: 256,
                channels: 2,
                input_channels: 2,
                sidechain_channels: 0,
            })
            .expect("activate");
        let mut audio = AudioBuffer::new(2, 256);
        let mut out_events = EventQueue::with_capacity(16);
        let transport = Transport::default();
        for _ in 0..8 {
            audio.set_frames(256);
            audio.channel_mut(0).fill(0.25);
            audio.channel_mut(1).fill(0.25);
            processor.process(&mut ProcessContext {
                audio: &mut audio,
                sidechain: None,
                events_in: &[],
                events_out: &mut out_events,
                transport: &transport,
            });
            assert!(audio.channel(0).iter().all(|s| s.is_finite()));
        }
        instance.deactivate(processor);
    }

    fn make_window(mtm: MainThreadMarker) -> Retained<NSWindow> {
        let rect = NSRect::new(NSPoint::new(100.0, 100.0), NSSize::new(480.0, 320.0));
        // SAFETY: standard window creation on the main thread; the window is
        // kept alive by the returned reference, not by AppKit on close.
        unsafe {
            let window = NSWindow::initWithContentRect_styleMask_backing_defer(
                NSWindow::alloc(mtm),
                rect,
                NSWindowStyleMask::Titled | NSWindowStyleMask::Closable,
                NSBackingStoreType::Buffered,
                false,
            );
            window.setReleasedWhenClosed(false);
            window
        }
    }

    pub fn run() {
        let mtm = MainThreadMarker::new().expect("must run on the main thread");
        let app = NSApplication::sharedApplication(mtm);
        app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);

        // 1. The asynchronous instantiation path (required by v3 units)
        //    yields a working unit.
        println!("instantiating AUDelay asynchronously...");
        let mut delay = au::instantiate_async(&apple("aufx", "dely")).expect("async instantiate");
        assert!(!delay.params().is_empty());
        render_a_few_blocks(delay.as_mut());

        // 2. An editor opens inside a host window. Apple's effects have no
        //    custom view, so this exercises the generic-view fallback.
        println!("opening an editor...");
        let window = make_window(mtm);
        let content = window.contentView().expect("content view");
        let parent = Retained::as_ptr(&content) as *mut c_void;

        assert!(delay.has_editor());
        assert!(!delay.editor_is_open());
        let (width, height) = delay
            .open_editor(ParentWindow::Cocoa(parent))
            .expect("open editor");
        println!("editor size: {width} x {height}");
        assert!(width > 1 && height > 1);
        assert!(delay.editor_is_open());
        assert_eq!(content.subviews().len(), 1);

        let mut events = Vec::new();
        delay.idle(&mut events);
        println!("events while open: {events:?}");

        if delay.editor_can_resize() {
            let (w, h) = delay.resize_editor(width + 40, height + 20);
            println!("resized to {w} x {h}");
        }

        // The unit keeps rendering with its editor open.
        render_a_few_blocks(delay.as_mut());

        delay.close_editor();
        assert!(!delay.editor_is_open());
        assert_eq!(content.subviews().len(), 0);

        // 3. Re-opening works, and dropping a unit with its editor open
        //    cleans the view up.
        delay
            .open_editor(ParentWindow::Cocoa(parent))
            .expect("reopen editor");
        drop(delay);
        assert_eq!(content.subviews().len(), 0);

        // 4. An instrument through the same paths.
        let mut synth = au::instantiate(&apple("aumu", "dls ")).expect("DLSMusicDevice");
        let size = synth
            .open_editor(ParentWindow::Cocoa(parent))
            .expect("synth editor");
        println!("synth editor size: {} x {}", size.0, size.1);
        synth.close_editor();
        drop(synth);

        window.close();
    }
}
