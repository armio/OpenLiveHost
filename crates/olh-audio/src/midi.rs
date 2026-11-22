//! MIDI input: every available port is opened and merged into one stream of
//! messages, and ports that appear later (a controller plugged in mid-show)
//! are picked up by [`MidiInputs::refresh`].
//!
//! Each message goes two ways: to the control thread, for MIDI learn and the
//! controls assigned with it ([`MidiInputs::try_recv`]), and, given the
//! engine's [`olh_core::MidiInput`], straight to the audio thread for the
//! MIDI routes, from the port's own thread.

use std::collections::HashMap;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;

use midir::{Ignore, MidiInput, MidiInputConnection};
use olh_core::midi::split_messages;

const CLIENT_NAME: &str = "OpenLiveHost";

/// A MIDI message with the name of the port it arrived on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MidiInputMessage {
    pub port: String,
    pub data: Vec<u8>,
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
            // Clock and active sensing would flood the queue; sysex is not
            // used for control.
            input.ignore(Ignore::All);
            let tx = self.tx.clone();
            let waker = self.waker.clone();
            let route = self.routes.as_ref().map(|routes| routes.port(&name));
            let port_name = name.clone();
            let result = input.connect(
                port,
                "olh-in",
                move |_timestamp, data, _| {
                    // A port can deliver several messages at once.
                    split_messages(data, |message| {
                        if let Some(route) = &route {
                            route.send(message);
                        }
                        let _ = tx.send(MidiInputMessage {
                            port: port_name.clone(),
                            data: message.to_vec(),
                        });
                    });
                    if let Some(waker) = &waker {
                        waker();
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
