//! MIDI input: every available port is opened and merged into one stream of
//! messages, and ports that appear later (a controller plugged in mid-show)
//! are picked up by [`MidiInputs::refresh`].
//!
//! Each message goes two ways: to the control thread, for MIDI learn and the
//! controls assigned with it ([`MidiInputs::try_recv`]), and, given the
//! engine's [`olh_core::MidiInput`], straight to the audio thread for the
//! MIDI routes, from the port's own thread.
//!
//! [`MidiOutputs`] does the reverse for the routes that send to output
//! ports: a thread of its own sends what the audio thread queued for them,
//! so the audio thread never calls into the MIDI system.

use std::collections::HashMap;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;

use midir::{Ignore, MidiInput, MidiInputConnection};
use olh_core::midi::{split_messages, transport_messages};

const CLIENT_NAME: &str = "OpenLiveHost";

/// A MIDI message with the name of the port it arrived on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MidiInputMessage {
    pub port: String,
    pub data: Vec<u8>,
    /// When it arrived, in microseconds from a start of the port's own:
    /// steady enough to tell a clock's tempo from.
    pub stamp: u64,
}

type Waker = Arc<dyn Fn() + Send + Sync>;

/// All open MIDI input ports.
pub struct MidiInputs {
    connections: HashMap<String, MidiInputConnection<()>>,
    tx: Sender<MidiInputMessage>,
    rx: Receiver<MidiInputMessage>,
    waker: Option<Waker>,
    /// Where the MIDI routes take their MIDI from, if they are fed.
    routes: Option<olh_core::MidiInput>,
    last_error: Option<String>,
}

impl MidiInputs {
    /// Open every MIDI input port. `waker`, if given, is called from the
    /// MIDI thread whenever a message arrives (use it to wake the UI loop).
    /// `routes`, if given, is fed every message for the MIDI routes.
    pub fn open(waker: Option<Waker>, routes: Option<olh_core::MidiInput>) -> Self {
        let (tx, rx) = mpsc::channel();
        let mut inputs = Self {
            connections: HashMap::new(),
            tx,
            rx,
            waker,
            routes,
            last_error: None,
        };
        inputs.refresh();
        inputs
    }

    /// Connect to ports that appeared and drop ports that went away.
    /// Cheap enough to call every second or two.
    pub fn refresh(&mut self) {
        let probe = match MidiInput::new(CLIENT_NAME) {
            Ok(probe) => probe,
            Err(err) => {
                self.last_error = Some(err.to_string());
                return;
            }
        };
        let ports = probe.ports();
        let mut present = Vec::with_capacity(ports.len());
        for port in &ports {
            let Ok(name) = probe.port_name(port) else {
                continue;
            };
            present.push(name.clone());
            if self.connections.contains_key(&name) {
                continue;
            }
            // Each connection consumes its own client.
            let mut input = match MidiInput::new(CLIENT_NAME) {
                Ok(input) => input,
                Err(err) => {
                    self.last_error = Some(err.to_string());
                    continue;
                }
            };
            // Active sensing would flood the queue, and SysEx is not used
            // for control; the beat clock is let through for following it.
            input.ignore(Ignore::SysexAndActiveSense);
            let tx = self.tx.clone();
            let waker = self.waker.clone();
            let route = self.routes.as_ref().map(|routes| routes.port(&name));
            let port_name = name.clone();
            let result = input.connect(
                port,
                "olh-in",
                move |stamp, data, _| {
                    let mut wake = false;
                    // A port can deliver several messages at once.
                    split_messages(data, |message| {
                        if let Some(route) = &route {
                            route.send(message);
                        }
                        let _ = tx.send(MidiInputMessage {
                            port: port_name.clone(),
                            data: message.to_vec(),
                            stamp,
                        });
                        wake = true;
                    });
                    // The clock goes to the control thread only. Its ticks
                    // (dozens a second) do not wake it: their stamps say
                    // when they came, and it looks often enough anyway.
                    transport_messages(data, |message| {
                        let _ = tx.send(MidiInputMessage {
                            port: port_name.clone(),
                            data: message.to_vec(),
                            stamp,
                        });
                        wake |= message[0] != 0xF8;
                    });
                    if wake {
                        if let Some(waker) = &waker {
                            waker();
                        }
                    }
                },
                (),
            );
            match result {
                Ok(connection) => {
                    log::info!("MIDI input connected: {name}");
                    self.connections.insert(name, connection);
                }
                Err(err) => self.last_error = Some(format!("{name}: {err}")),
            }
        }
        self.connections.retain(|name, _| {
            let keep = present.contains(name);
            if !keep {
                log::info!("MIDI input disconnected: {name}");
            }
            keep
        });
    }

    /// Names of the connected ports, sorted.
    pub fn port_names(&self) -> Vec<String> {
        let mut names: Vec<String> = self.connections.keys().cloned().collect();
        names.sort();
        names
    }

    /// Take the next received message, if any.
    pub fn try_recv(&self) -> Option<MidiInputMessage> {
        self.rx.try_recv().ok()
    }

    /// The most recent problem opening the MIDI system or a port.
    pub fn last_error(&self) -> Option<&str> {
        self.last_error.as_deref()
    }
}

/// How often the thread that sends to the output ports looks for MIDI the
/// routes queued: at most this late, which is well under what is heard.
const OUTPUT_POLL: std::time::Duration = std::time::Duration::from_millis(1);

/// All open MIDI output ports, and the thread that sends the MIDI routed to
/// them. Ports that appear later are picked up by
/// [`MidiOutputs::refresh`].
pub struct MidiOutputs {
    connections: Arc<std::sync::Mutex<HashMap<String, midir::MidiOutputConnection>>>,
    stop: Arc<std::sync::atomic::AtomicBool>,
    sender: Option<std::thread::JoinHandle<()>>,
    last_error: Option<String>,
}

impl MidiOutputs {
    /// Open every MIDI output port and start sending what the engine's
    /// routes queue for them.
    pub fn open(routes: olh_core::MidiOutput) -> Self {
        let connections: Arc<std::sync::Mutex<HashMap<String, midir::MidiOutputConnection>>> =
            Arc::default();
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let sender = {
            let connections = connections.clone();
            let stop = stop.clone();
            std::thread::Builder::new()
                .name("olh-midi-out".into())
                .spawn(move || {
                    while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                        {
                            let mut connections =
                                connections.lock().unwrap_or_else(|e| e.into_inner());
                            routes.drain(|port, message| {
                                if let Some(connection) = connections.get_mut(port) {
                                    let _ = connection.send(message);
                                }
                            });
                        }
                        std::thread::sleep(OUTPUT_POLL);
                    }
                })
                .ok()
        };
        let mut outputs = Self {
            connections,
            stop,
            sender,
            last_error: None,
        };
        outputs.refresh();
        outputs
    }

    /// Connect to ports that appeared and drop ports that went away.
    pub fn refresh(&mut self) {
        let probe = match midir::MidiOutput::new(CLIENT_NAME) {
            Ok(probe) => probe,
            Err(err) => {
                self.last_error = Some(err.to_string());
                return;
            }
        };
        let ports = probe.ports();
        let mut present = Vec::with_capacity(ports.len());
        let mut connections = self.connections.lock().unwrap_or_else(|e| e.into_inner());
        for port in &ports {
            let Ok(name) = probe.port_name(port) else {
                continue;
            };
            present.push(name.clone());
            if connections.contains_key(&name) {
                continue;
            }
            let output = match midir::MidiOutput::new(CLIENT_NAME) {
                Ok(output) => output,
                Err(err) => {
                    self.last_error = Some(err.to_string());
                    continue;
                }
            };
            match output.connect(port, "olh-out") {
                Ok(connection) => {
                    log::info!("MIDI output connected: {name}");
                    connections.insert(name, connection);
                }
                Err(err) => self.last_error = Some(format!("{name}: {err}")),
            }
        }
        connections.retain(|name, _| {
            let keep = present.contains(name);
            if !keep {
                log::info!("MIDI output disconnected: {name}");
            }
            keep
        });
    }

    /// Names of the connected output ports, sorted.
    pub fn port_names(&self) -> Vec<String> {
        let connections = self.connections.lock().unwrap_or_else(|e| e.into_inner());
        let mut names: Vec<String> = connections.keys().cloned().collect();
        names.sort();
        names
    }

    /// The most recent problem opening the MIDI system or a port.
    pub fn last_error(&self) -> Option<&str> {
        self.last_error.as_deref()
    }
}

impl Drop for MidiOutputs {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::Relaxed);
        if let Some(sender) = self.sender.take() {
            let _ = sender.join();
        }
    }
}
