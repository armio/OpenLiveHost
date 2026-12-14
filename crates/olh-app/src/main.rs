//! OpenLiveHost — a live sound plugin host.

mod agent;
mod app;
#[cfg(target_os = "macos")]
mod capture;
mod editor_window;
mod logging;
mod menus;
mod screenshot;
mod settings;
mod thumbnails;
mod ui;

use std::path::PathBuf;

use gpui_kit::{px, size, AppContext, QuitMode, TitlebarOptions, WindowBounds, WindowOptions};

const USAGE: &str = "\
OpenLiveHost — live sound plugin host

Usage: openlivehost [OPTIONS] [SESSION]

Arguments:
  [SESSION]            Session file to open (default: the last one used)

Options:
      --new            Start with an empty session
      --null-audio     Do not open an audio device
      --demo           Start with a small example session
  -h, --help           Print help
  -V, --version        Print version

Holding Shift while the app opens also starts with an empty session.
";

/// Whether Shift is held down right now.
#[cfg(target_os = "macos")]
fn shift_held() -> bool {
    use objc2_app_kit::{NSEvent, NSEventModifierFlags};
    NSEvent::modifierFlags_class().contains(NSEventModifierFlags::Shift)
}

#[cfg(not(target_os = "macos"))]
fn shift_held() -> bool {
    false
}

fn main() {
    // A rescan starts this program again to look at plugins out of harm's
    // way: nothing below is set up then.
    olh_plugins::scanner::serve_if_worker();
    // Plugins use up the 256 open files macOS allows by default.
    olh_plugins::raise_open_file_limit();
    logging::init();
    log::info!("OpenLiveHost {} starting", env!("CARGO_PKG_VERSION"));

    let mut options = app::Options::default();
    let mut window_size = [1320.0_f32, 820.0];
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-h" | "--help" => {
                print!("{USAGE}");
                return;
            }
            "-V" | "--version" => {
                println!("openlivehost {}", env!("CARGO_PKG_VERSION"));
                return;
            }
            // The Finder may say which process this is; nothing to do.
            psn if psn.starts_with("-psn_") => {}
            "--new" => options.new_session = true,
            "--null-audio" => options.null_audio = true,
            "--demo" => options.demo = true,
            // Undocumented aids for the automated launch check.
            "--open-editors" => options.open_editors = true,
            "--size" => {
                let parsed = args.next().and_then(|s| {
                    let (w, h) = s.split_once('x')?;
                    Some([w.parse::<f32>().ok()?, h.parse::<f32>().ok()?])
                });
                match parsed {
                    Some(size) => window_size = size,
                    None => {
                        eprintln!("--size needs WIDTHxHEIGHT");
                        std::process::exit(2);
                    }
                }
            }
            "--exit-after" => match args.next().and_then(|s| s.parse::<f64>().ok()) {
                Some(seconds) => options.exit_after = Some(seconds),
                None => {
                    eprintln!("--exit-after needs a number of seconds");
                    std::process::exit(2);
                }
            },
            other if other.starts_with('-') => {
                eprintln!("unknown option {other}\n\n{USAGE}");
                std::process::exit(2);
            }
            path => options.session = Some(PathBuf::from(path)),
        }
    }

    // The usual Mac way to start without the last session, for when one of
    // its plugins misbehaves: hold Shift while the app opens.
    options.shift_held = shift_held();
    if options.shift_held {
        log::info!("Shift held: starting with an empty session");
    }

    gpui_kit::application()
        .with_assets(gpui_kit::assets::Assets)
        // Closing the window quits, and the app tidies up as it does.
        .with_quit_mode(QuitMode::LastWindowClosed)
        .run(move |cx| {
            gpui_kit::init(cx);
            ui::theme::apply(cx);
            menus::init(cx);
            cx.activate(true);
            let window_options = WindowOptions {
                window_bounds: Some(WindowBounds::centered(
                    None,
                    size(px(window_size[0]), px(window_size[1])),
                    cx,
                )),
                window_min_size: Some(size(px(1024.0), px(740.0))),
                titlebar: Some(TitlebarOptions {
                    title: Some("OpenLiveHost".into()),
                    ..Default::default()
                }),
                app_id: Some("org.openlivehost.OpenLiveHost".into()),
                focus: true,
                // Meters keep moving when another app is in front.
                inactive_frame_interval: None,
                ..Default::default()
            };
            let opened = gpui_kit::open_window(window_options, cx, move |window, cx| {
                cx.new(|cx| {
                    let mut app = app::App::new(options, cx);
                    app.start_ticking(cx);
                    // The close button asks about unsaved changes first.
                    app.ask_before_closing(window, cx);
                    app
                })
            });
            if let Err(err) = opened {
                log::error!("the window could not be opened: {err}");
                cx.quit();
            }
        });
}
