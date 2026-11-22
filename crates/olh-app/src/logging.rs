//! Where the log goes. An app opened from the Finder has no terminal, so
//! the log is written to a file as well: `~/Library/Logs/OpenLiveHost` on
//! macOS (where Console finds it), the cache folder elsewhere. The run
//! before is kept beside it, for a look after a crash.

use std::fs::File;
use std::io::Write;
use std::path::PathBuf;

/// The log of this run.
pub fn file() -> Option<PathBuf> {
    let folder = if cfg!(target_os = "macos") {
        dirs::home_dir()?.join("Library/Logs/OpenLiveHost")
    } else {
        dirs::cache_dir()?.join("OpenLiveHost")
    };
    Some(folder.join("OpenLiveHost.log"))
}

/// Log to the terminal, if there is one, and to [`file`]. Panics are logged
/// too, so that what went wrong is in the file.
pub fn init() {
    let mut builder =
        env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info"));
    builder.format_timestamp_millis();
    if let Some(file) = open() {
        builder.target(env_logger::Target::Pipe(Box::new(Tee { file })));
    }
    builder.init();

    let default = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        log::error!("{info}");
        default(info);
    }));
}

fn open() -> Option<File> {
    let path = file()?;
    std::fs::create_dir_all(path.parent()?).ok()?;
    let _ = std::fs::rename(&path, path.with_extension("previous.log"));
    File::create(&path).ok()
}

/// Each record to the error output and to the file. Not buffered: what was
/// logged just before a crash must be in the file.
struct Tee {
    file: File,
}

impl Write for Tee {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let _ = std::io::stderr().write_all(buf);
        self.file.write_all(buf)?;
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.file.flush()
    }
}
