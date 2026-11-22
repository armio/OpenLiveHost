//! The local socket the app and `olh run` take commands on, and the client
//! `olh do` and `olh mcp` send them with.
//!
//! A Unix socket in a folder only the user can open: nothing on the
//! network reaches it, and no other user of the computer either. One JSON
//! request per line, one JSON reply per line:
//!
//! ```text
//! → {"id": 1, "command": "set_chain", "chain": "Vox", "mute": true}
//! ← {"id": 1, "ok": true, "result": {...}}
//! ```
//!
//! The socket's own threads only read and write lines; the commands run
//! where the engine lives, when the host calls [`Server::serve`].

use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::Arc;
use std::thread::JoinHandle;

use serde_json::{json, Value};

/// The longest request line taken, in bytes.
const MAX_REQUEST: u64 = 16 * 1024 * 1024;

/// Where the program listens unless told otherwise: `OLH_CONTROL_SOCKET`,
/// or a file in the user's own application folder.
pub fn default_socket_path() -> PathBuf {
    if let Some(path) = std::env::var_os("OLH_CONTROL_SOCKET").filter(|p| !p.is_empty()) {
        return PathBuf::from(path);
    }
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let folder = if cfg!(target_os = "macos") {
        home.map(|h| h.join("Library/Application Support/OpenLiveHost"))
    } else {
        std::env::var_os("XDG_RUNTIME_DIR")
            .filter(|p| !p.is_empty())
            .map(|p| PathBuf::from(p).join("openlivehost"))
            .or_else(|| home.map(|h| h.join(".local/state/openlivehost")))
    };
    folder
        .unwrap_or_else(|| {
            let user = std::env::var("USER").unwrap_or_else(|_| "user".into());
            std::env::temp_dir().join(format!("openlivehost-{user}"))
        })
        .join("control.sock")
}

/// A request waiting for its answer.
pub struct Request {
    /// The command, as JSON.
    pub command: Value,
    id: Option<Value>,
    reply: mpsc::SyncSender<Value>,
}

impl Request {
    /// Send the answer back.
    pub fn answer(self, result: Result<Value, String>) {
        let mut reply = match result {
            Ok(result) => json!({ "ok": true, "result": result }),
            Err(error) => json!({ "ok": false, "error": error }),
        };
        if let Some(id) = self.id {
            reply["id"] = id;
        }
        let _ = self.reply.send(reply);
    }
}

/// Called when a request arrives, to wake the thread that serves them.
pub type Wake = Arc<dyn Fn() + Send + Sync>;

/// The listening socket.
pub struct Server {
    path: PathBuf,
    requests: mpsc::Receiver<Request>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Server {
    /// Listen at `path`. Fails if another program is listening there.
    pub fn start(path: &Path, wake: Option<Wake>) -> Result<Server, String> {
        if let Some(folder) = path.parent() {
            std::fs::create_dir_all(folder)
                .map_err(|e| format!("could not make {}: {e}", folder.display()))?;
        }
        if path.exists() {
            if UnixStream::connect(path).is_ok() {
                return Err(format!(
                    "another OpenLiveHost is already taking commands at {}",
                    path.display()
                ));
            }
            // Left behind by a program that stopped without tidying up.
            let _ = std::fs::remove_file(path);
        }
        let listener = UnixListener::bind(path)
            .map_err(|e| format!("could not listen at {}: {e}", path.display()))?;
        // Only this user may connect.
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));

        let (tx, requests) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let thread = {
            let stop = stop.clone();
            std::thread::Builder::new()
                .name("olh-control".into())
                .spawn(move || accept(listener, tx, stop, wake))
                .map_err(|e| format!("could not start: {e}"))?
        };
        Ok(Server {
            path: path.to_path_buf(),
            requests,
            stop,
            thread: Some(thread),
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The next request waiting, if any.
    pub fn try_next(&self) -> Option<Request> {
        self.requests.try_recv().ok()
    }

    /// Answer every request waiting.
    pub fn serve(&self, mut run: impl FnMut(Value) -> Result<Value, String>) -> usize {
        let mut served = 0;
        while let Some(request) = self.try_next() {
            let result = run(request.command.clone());
            request.answer(result);
            served += 1;
        }
        served
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        // Wake the accepting thread so it sees the stop.
        let _ = UnixStream::connect(&self.path);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
        let _ = std::fs::remove_file(&self.path);
    }
}

fn accept(
    listener: UnixListener,
    tx: mpsc::Sender<Request>,
    stop: Arc<AtomicBool>,
    wake: Option<Wake>,
) {
    for stream in listener.incoming() {
        if stop.load(Ordering::SeqCst) {
            break;
        }
        let Ok(stream) = stream else {
            continue;
        };
        let tx = tx.clone();
        let wake = wake.clone();
        let _ = std::thread::Builder::new()
            .name("olh-control-client".into())
            .spawn(move || serve_client(stream, tx, wake));
    }
}

fn serve_client(stream: UnixStream, tx: mpsc::Sender<Request>, wake: Option<Wake>) {
    let Ok(writer) = stream.try_clone() else {
        return;
    };
    let mut writer = writer;
    let mut reader = BufReader::new(stream);
    loop {
        let mut line = String::new();
        match (&mut reader).take(MAX_REQUEST).read_line(&mut line) {
            Ok(0) | Err(_) => return,
            Ok(_) => {}
        }
        if line.trim().is_empty() {
            continue;
        }
        let reply = match serde_json::from_str::<Value>(&line) {
            Err(e) => json!({ "ok": false, "error": format!("not JSON: {e}") }),
            Ok(mut value) => {
                let id = value.as_object_mut().and_then(|o| o.remove("id"));
                let (reply_tx, reply_rx) = mpsc::sync_channel(1);
                let request = Request {
                    command: value,
                    id: id.clone(),
                    reply: reply_tx,
                };
                if tx.send(request).is_err() {
                    return;
                }
                if let Some(wake) = &wake {
                    wake();
                }
                match reply_rx.recv() {
                    Ok(reply) => reply,
                    Err(_) => {
                        let mut reply = json!({
                            "ok": false,
                            "error": "the show stopped before answering",
                        });
                        if let Some(id) = id {
                            reply["id"] = id;
                        }
                        reply
                    }
                }
            }
        };
        let mut text = reply.to_string();
        text.push('\n');
        if writer.write_all(text.as_bytes()).is_err() {
            return;
        }
    }
}

/// A connection to a running show.
pub struct Client {
    writer: UnixStream,
    reader: BufReader<UnixStream>,
    next_id: u64,
}

impl Client {
    pub fn connect(path: &Path) -> Result<Client, String> {
        let stream = UnixStream::connect(path).map_err(|e| {
            format!(
                "OpenLiveHost is not running (nothing is taking commands at {}: {e}). \
                 Open the app, or start a show with `olh run`",
                path.display()
            )
        })?;
        let writer = stream
            .try_clone()
            .map_err(|e| format!("could not talk to OpenLiveHost: {e}"))?;
        Ok(Client {
            writer,
            reader: BufReader::new(stream),
            next_id: 1,
        })
    }

    /// Send a command and wait for its answer: `Err` if the connection
    /// failed, `Ok(Err)` if the command did.
    pub fn request(&mut self, command: &Value) -> std::io::Result<Result<Value, String>> {
        let id = self.next_id;
        self.next_id += 1;
        let mut request = command.clone();
        if let Some(object) = request.as_object_mut() {
            object.insert("id".into(), json!(id));
        }
        let mut text = request.to_string();
        text.push('\n');
        self.writer.write_all(text.as_bytes())?;
        let mut line = String::new();
        if self.reader.read_line(&mut line)? == 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                "OpenLiveHost closed the connection",
            ));
        }
        let reply: Value = serde_json::from_str(&line)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        Ok(if reply.get("ok").and_then(Value::as_bool) == Some(true) {
            Ok(reply.get("result").cloned().unwrap_or(Value::Null))
        } else {
            Err(reply
                .get("error")
                .and_then(Value::as_str)
                .unwrap_or("it failed, without saying why")
                .to_string())
        })
    }

    /// Send a command and wait for its answer.
    pub fn call(&mut self, command: &Value) -> Result<Value, String> {
        self.request(command)
            .map_err(|e| format!("lost the connection to OpenLiveHost: {e}"))?
    }
}
