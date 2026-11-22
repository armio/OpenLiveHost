//! OSC control while a session runs (in the app or `olh run`): the server
//! on the session's port, the controllers that have been heard from, what
//! they are told, and what send-OSC cues send.

use std::collections::{BTreeSet, VecDeque};
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::Instant;

use crate::osc::OscServer;
use olh_core::osc::{OscArg, OscMessage};
use olh_core::remote::{self, Remote, ShowState};
use olh_core::Engine;

/// How many incoming messages the OSC window shows.
const LOG_LENGTH: usize = 12;

/// Something the interface has to do about a message.
pub enum OscEvent {
    /// An application command, as LiveProfessor names it after `/Command/`,
    /// in lower case.
    App(String),
    /// A word for the status line.
    Status(String),
    Error(String),
}

#[derive(Default)]
pub struct OscControl {
    server: Option<OscServer>,
    /// The port it could not listen on, and why: not tried again until the
    /// port or the switch changes.
    failed: Option<(u16, String)>,
    /// Controllers that have sent something: they are told what changes.
    clients: BTreeSet<IpAddr>,
    /// The last messages that arrived: when, from where, what.
    log: VecDeque<(Instant, SocketAddr, String)>,
    /// What controllers were last told.
    told: ShowState,
}

impl OscControl {
    /// Listen on the session's port while OSC control is on, and only then.
    pub fn sync(&mut self, engine: &Engine, waker: Option<Arc<dyn Fn() + Send + Sync>>) {
        let settings = engine.osc_settings();
        if !settings.enabled {
            self.server = None;
            self.failed = None;
            return;
        }
        let port = settings.input_port;
        if self.server.as_ref().is_some_and(|s| s.port() == port) {
            return;
        }
        if self.failed.as_ref().is_some_and(|(p, _)| *p == port) {
            return;
        }
        self.server = None;
        match OscServer::open(port, waker) {
            Ok(server) => {
                self.server = Some(server);
                self.failed = None;
                // A new port: tell whoever sends to it everything.
                self.told = ShowState::default();
            }
            Err(err) => {
                log::warn!("OSC: cannot listen on UDP port {port}: {err}");
                self.failed = Some((port, err.to_string()));
            }
        }
    }

    /// The port being listened on, or why none is.
    pub fn status(&self) -> Result<Option<u16>, String> {
        match (&self.server, &self.failed) {
            (Some(server), _) => Ok(Some(server.port())),
            (None, Some((port, err))) => Err(format!("cannot listen on port {port}: {err}")),
            (None, None) => Ok(None),
        }
    }

    pub fn clients(&self) -> impl Iterator<Item = &IpAddr> {
        self.clients.iter()
    }

    /// The last messages that arrived, newest first.
    pub fn log(&self) -> impl Iterator<Item = &(Instant, SocketAddr, String)> {
        self.log.iter().rev()
    }

    /// Carry out what arrived. Returns what is left for the interface.
    pub fn poll(&mut self, engine: &mut Engine) -> Vec<OscEvent> {
        let Some(server) = &self.server else {
            return Vec::new();
        };
        let output_port = engine.osc_settings().output_port;
        let mut events = Vec::new();
        for received in server.take() {
            let message = received.message;
            self.clients.insert(received.from.ip());
            self.log
                .push_back((Instant::now(), received.from, message.to_string()));
            while self.log.len() > LOG_LENGTH {
                self.log.pop_front();
            }
            let reply_to = SocketAddr::new(received.from.ip(), output_port);
            let reply = |messages: Vec<OscMessage>| {
                for message in messages {
                    let _ = server.send_to(reply_to, &message);
                }
            };
            // A control of an OSC controller (or one learning) takes its
            // own messages.
            if engine.handle_osc_control(&message) {
                continue;
            }
            match remote::parse(&message) {
                Remote::Engine(command) => match engine.run_remote(&command) {
                    Ok(Some(text)) => events.push(OscEvent::Status(format!("OSC: {text}"))),
                    Ok(None) => {}
                    Err(err) => events.push(OscEvent::Error(format!("OSC {message}: {err}"))),
                },
                Remote::RefreshSnapshots => reply(engine.show_state().snapshot_names()),
                Remote::Init => reply(engine.show_state().everything()),
                Remote::StatusPoll => reply(vec![OscMessage::new(
                    "/DSPmeter",
                    vec![OscArg::Float(engine.stats().load)],
                )]),
                Remote::App(command) => events.push(OscEvent::App(command)),
                Remote::Unknown => {}
            }
            // Cues fire from their own address too, whatever else it does.
            engine.fire_osc_triggers(&message);
        }
        events
    }

    /// Tell controllers what changed, and send what send-OSC cues fired.
    /// Returns failures to send to a destination, for the status line.
    pub fn send(&mut self, engine: &mut Engine) -> Vec<String> {
        let outgoing = engine.take_osc_out();
        let Some(server) = &self.server else {
            return if outgoing.is_empty() {
                Vec::new()
            } else {
                vec!["A cue would send OSC, but OSC control is off (Setup → OSC)".to_string()]
            };
        };
        let mut failures = Vec::new();
        for (destination, message) in outgoing {
            if let Err(err) = server.send_host(&destination.host, destination.port, &message) {
                failures.push(format!(
                    "OSC to {} ({}:{}): {err}",
                    destination.name, destination.host, destination.port
                ));
            }
        }
        let now = engine.show_state();
        let changes = now.changes_since(&self.told);
        self.told = now;
        if !changes.is_empty() {
            let port = engine.osc_settings().output_port;
            for client in &self.clients {
                for message in &changes {
                    let _ = server.send_to(SocketAddr::new(*client, port), message);
                }
            }
        }
        failures
    }
}
