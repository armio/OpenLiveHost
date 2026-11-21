//! OpenLiveHost — a live sound plugin host.

mod app;
mod audio;
mod editor_window;
mod settings;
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
";

fn main() -> eframe::Result {
    // A rescan starts this program again to look at plugins out of harm's
    // way: nothing below is set up then.
    olh_plugins::scanner::serve_if_worker();
    // Plugins use up the 256 open files macOS allows by default.
    olh_plugins::raise_open_file_limit();
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info"))
        .format_timestamp_millis()
        .init();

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

    let native_options = eframe::NativeOptions {
        renderer,
        viewport: egui::ViewportBuilder::default()
            .with_title("OpenLiveHost")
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
