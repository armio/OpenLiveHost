//! OpenLiveHost — a live sound plugin host.

mod agent;
mod app;
#[cfg(target_os = "macos")]
mod capture;
mod editor_window;
mod logging;
mod settings;
mod thumbnails;
mod ui;

use std::path::PathBuf;

use eframe::egui;

const USAGE: &str = "\
OpenLiveHost — live sound plugin host

Usage: openlivehost [OPTIONS] [SESSION]

Arguments:
  [SESSION]            Session file to open (default: the last one used)

Options:
      --new            Start with an empty session
      --null-audio     Do not open an audio device
      --demo           Start with a small example session
      --renderer <R>   Graphics backend: wgpu (default) or glow
  -h, --help           Print help
  -V, --version        Print version

Holding Shift while the app opens also starts with an empty session.
";

/// The app's icon, for the window and the Dock (the app bundle has its own
/// copy). Drawn by `packaging/macos/make_icon.py`.
fn app_icon() -> egui::IconData {
    eframe::icon_data::from_png_bytes(include_bytes!("../assets/icon-256.png")).unwrap_or_default()
}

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

fn main() -> eframe::Result {
    // A rescan starts this program again to look at plugins out of harm's
    // way: nothing below is set up then.
    olh_plugins::scanner::serve_if_worker();
    // Plugins use up the 256 open files macOS allows by default.
    olh_plugins::raise_open_file_limit();
    logging::init();
    log::info!("OpenLiveHost {} starting", env!("CARGO_PKG_VERSION"));

    let mut options = app::Options::default();
    let mut renderer = eframe::Renderer::Wgpu;
    let mut window_size = [1320.0_f32, 820.0];
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-h" | "--help" => {
                print!("{USAGE}");
                return Ok(());
            }
            "-V" | "--version" => {
                println!("openlivehost {}", env!("CARGO_PKG_VERSION"));
                return Ok(());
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
            "--renderer" => match args.next().as_deref() {
                Some("glow") => renderer = eframe::Renderer::Glow,
                Some("wgpu") => renderer = eframe::Renderer::Wgpu,
                other => {
                    eprintln!("unknown renderer {other:?}; expected wgpu or glow");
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

    let native_options = eframe::NativeOptions {
        renderer,
        viewport: egui::ViewportBuilder::default()
            .with_title("OpenLiveHost")
            .with_icon(app_icon())
            .with_inner_size(window_size)
            .with_min_inner_size([1024.0, 740.0]),
        ..Default::default()
    };
    eframe::run_native(
        "OpenLiveHost",
        native_options,
        Box::new(move |cc| Ok(Box::new(app::App::new(cc, options)))),
    )
}
