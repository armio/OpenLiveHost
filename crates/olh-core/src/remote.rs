//! Control from a network: what OSC messages ask for, using the addresses
//! LiveProfessor documents (so Bitfocus Companion, a Stream Deck, QLab or
//! TouchOSC set up for it work as they are), and the messages that tell a
//! controller what has changed.
//!
//! Addresses are matched without regard to case: controllers write
//! `/Command/CueLists/GoToTop` and `/Command/CueLists/Gototop` alike.

use serde::{Deserialize, Serialize};

use crate::osc::{OscArg, OscMessage};
use crate::session::SnapshotId;

/// What the engine does for a message.
#[derive(Clone, Debug, PartialEq)]
pub enum EngineCommand {
    /// The snapshot at this place in the list, counted from 0.
    RecallSnapshotAt(usize),
    RecallSnapshotNamed(String),
    AddSnapshot,
    /// Store what is set now in the snapshot recalled last.
    UpdateSnapshot,
    NextSnapshot,
    PreviousSnapshot,
    /// A cue by its number (or name), in the list with this number, or the
    /// armed list.
    RecallCue {
        list: Option<String>,
        cue: String,
    },
    NextCue,
    PreviousCue,
    StepUp,
    StepDown,
    GoToTop,
    StopAllCues,
    TapTempo,
    /// Set the tempo, in beats per minute.
    Tempo(f64),
    /// Start the transport, or stop it if it is playing.
    StartStopTransport,
    ReturnToZero,
    /// Follow the MIDI clock, or stop following it.
    ClockSyncOnOff,
    StopAllNotes,
}

/// What an incoming message asks for.
#[derive(Clone, Debug, PartialEq)]
pub enum Remote {
    Engine(EngineCommand),
    /// Every snapshot's name, so a controller can rebuild its list.
    RefreshSnapshots,
    /// Everything a controller shows: the snapshot names and what is
    /// current.
    Init,
    /// The DSP meter.
    StatusPoll,
    /// An application command for the interface, as LiveProfessor names it
    /// after `/Command/`, in lower case: `project/saveproject`.
    App(String),
    /// Nothing this program knows; a cue's own OSC trigger may still want
    /// it.
    Unknown,
}

/// What a message asks for.
pub fn parse(message: &OscMessage) -> Remote {
    let address = message.address.to_ascii_lowercase();
    let first = message.args.first();
    let engine = |command| Remote::Engine(command);
    match address.as_str() {
        "/globalsnapshots/recall" => match first {
            Some(OscArg::String(name)) => match name.trim().parse::<usize>() {
                // A number sent as text is still a number.
                Ok(index) if name.trim() == index.to_string() => {
                    engine(EngineCommand::RecallSnapshotAt(index))
                }
                _ => engine(EngineCommand::RecallSnapshotNamed(name.clone())),
            },
            Some(arg) => match arg.number() {
                Some(n) if n >= 0.0 => engine(EngineCommand::RecallSnapshotAt(n.round() as usize)),
                _ => Remote::Unknown,
            },
            None => Remote::Unknown,
        },
        "/globalsnapshots/refresh" => Remote::RefreshSnapshots,
        "/command/globalsnapshots/addnewglobalsnapshot" => engine(EngineCommand::AddSnapshot),
        "/command/globalsnapshots/updateactiveglobalsnapshot" => {
            engine(EngineCommand::UpdateSnapshot)
        }
        "/command/globalsnapshots/recallnextglobalsnapshot" => engine(EngineCommand::NextSnapshot),
        "/command/globalsnapshots/recallpreviousglobalsnapshot" => {
            engine(EngineCommand::PreviousSnapshot)
        }
        "/cue/recall" => {
            let texts: Vec<String> = message.args.iter().filter_map(OscArg::text).collect();
            match texts.as_slice() {
                [cue] => engine(EngineCommand::RecallCue {
                    list: None,
                    cue: cue.clone(),
                }),
                [list, cue, ..] => engine(EngineCommand::RecallCue {
                    list: Some(list.clone()),
                    cue: cue.clone(),
                }),
                [] => Remote::Unknown,
            }
        }
        "/command/cuelists/firenextcue" => engine(EngineCommand::NextCue),
        "/command/cuelists/firepreviouscue" => engine(EngineCommand::PreviousCue),
        "/command/cuelists/stepup" => engine(EngineCommand::StepUp),
        "/command/cuelists/stepdown" => engine(EngineCommand::StepDown),
        "/command/cuelists/gototop" => engine(EngineCommand::GoToTop),
        "/command/cuelists/stopallcues" => engine(EngineCommand::StopAllCues),
        "/command/transport&tempo/tempotap" => engine(EngineCommand::TapTempo),
        "/command/transport&tempo/startstoptransport" => engine(EngineCommand::StartStopTransport),
        "/command/transport&tempo/returntozero" => engine(EngineCommand::ReturnToZero),
        "/command/transport&tempo/midiclocksynconoff" => engine(EngineCommand::ClockSyncOnOff),
        "/command/general/midipanic" => engine(EngineCommand::StopAllNotes),
        // Set the tempo outright; `/Tempo` is the older form.
        "/transport/tempo" | "/tempo" => match message.number() {
            Some(bpm) if bpm.is_finite() && bpm > 0.0 => engine(EngineCommand::Tempo(bpm)),
            _ => Remote::Unknown,
        },
        "/init" => Remote::Init,
        "/statuspoll" => Remote::StatusPoll,
        _ => match address.strip_prefix("/command/") {
            Some(command) if !command.is_empty() => Remote::App(command.to_string()),
            _ => Remote::Unknown,
        },
    }
}

/// OSC control as a session keeps it: whether it is on, the ports, and the
/// places send-OSC cues send to.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct OscSettings {
    #[serde(default)]
    pub enabled: bool,
    /// The UDP port messages are listened for on.
    #[serde(default = "default_input_port")]
    pub input_port: u16,
    /// The port feedback is sent to, on each controller that has sent
    /// something.
    #[serde(default = "default_output_port")]
    pub output_port: u16,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub destinations: Vec<OscDestination>,
}

/// LiveProfessor's port, so a controller set up for it needs no change.
pub const DEFAULT_INPUT_PORT: u16 = 50055;
pub const DEFAULT_OUTPUT_PORT: u16 = 50056;

fn default_input_port() -> u16 {
    DEFAULT_INPUT_PORT
}

fn default_output_port() -> u16 {
    DEFAULT_OUTPUT_PORT
}

impl Default for OscSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            input_port: DEFAULT_INPUT_PORT,
            output_port: DEFAULT_OUTPUT_PORT,
            destinations: Vec::new(),
        }
    }
}

impl OscSettings {
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

/// Somewhere OSC is sent: a lighting desk, QLab, another computer.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct OscDestination {
    pub id: crate::session::OscDestinationId,
    pub name: String,
    /// A host name or IP address.
    pub host: String,
    pub port: u16,
}

/// What a controller shows, to tell it what changed.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ShowState {
    /// Every snapshot, in the order of the list.
    pub snapshots: Vec<(SnapshotId, String)>,
    /// The snapshot recalled last, and how many recalls there have been (a
    /// recall of the same snapshot again is news too).
    pub recalled: Option<(SnapshotId, u64)>,
    /// The cue GO fires next, and the one fired last, by title.
    pub next_cue: Option<String>,
    pub active_cue: Option<String>,
    pub tempo: f64,
    pub playing: bool,
}

fn tempo_message(tempo: f64) -> OscMessage {
    OscMessage::new("/Transport/Tempo", vec![OscArg::Float(tempo as f32)])
}

fn playing_message(playing: bool) -> OscMessage {
    OscMessage::new("/Transport/Playing", vec![OscArg::Int(playing as i32)])
}

fn named(address: &str, name: &str, index: usize) -> OscMessage {
    OscMessage::new(
        address,
        vec![OscArg::String(name.to_string()), OscArg::Int(index as i32)],
    )
}

impl ShowState {
    /// `/GlobalSnapshots/Name` for every snapshot.
    pub fn snapshot_names(&self) -> Vec<OscMessage> {
        self.snapshots
            .iter()
            .enumerate()
            .map(|(index, (_, name))| named("/GlobalSnapshots/Name", name, index))
            .collect()
    }

    /// Everything a controller shows, for `/Init`.
    pub fn everything(&self) -> Vec<OscMessage> {
        let mut out = self.snapshot_names();
        if let Some((id, _)) = self.recalled {
            if let Some(index) = self.snapshots.iter().position(|(s, _)| *s == id) {
                out.push(named(
                    "/GlobalSnapshots/Recalled",
                    &self.snapshots[index].1,
                    index,
                ));
            }
        }
        out.push(OscMessage::new(
            "/CueLists/NextCue",
            vec![OscArg::String(self.next_cue.clone().unwrap_or_default())],
        ));
        out.push(OscMessage::new(
            "/CueLists/ActiveCue",
            vec![OscArg::String(self.active_cue.clone().unwrap_or_default())],
        ));
        out.push(tempo_message(self.tempo));
        out.push(playing_message(self.playing));
        out
    }

    /// The messages that tell a controller what changed since `before`.
    pub fn changes_since(&self, before: &ShowState) -> Vec<OscMessage> {
        let mut out = Vec::new();
        let old = &before.snapshots;
        let new = &self.snapshots;
        if new.is_empty() && !old.is_empty() {
            out.push(OscMessage::new("/GlobalSnapshots/Cleared", vec![]));
        } else {
            for (index, (id, name)) in old.iter().enumerate() {
                if !new.iter().any(|(n, _)| n == id) {
                    out.push(named("/GlobalSnapshots/Removed", name, index));
                }
            }
            for (index, (id, name)) in new.iter().enumerate() {
                match old.iter().find(|(o, _)| o == id) {
                    None => out.push(named("/GlobalSnapshots/Added", name, index)),
                    Some((_, was)) if was != name => {
                        out.push(named("/GlobalSnapshots/Changed", name, index))
                    }
                    Some(_) => {}
                }
            }
            // The ones in both, in another order.
            let kept_old: Vec<SnapshotId> = old
                .iter()
                .map(|(id, _)| *id)
                .filter(|id| new.iter().any(|(n, _)| n == id))
                .collect();
            let kept_new: Vec<SnapshotId> = new
                .iter()
                .map(|(id, _)| *id)
                .filter(|id| old.iter().any(|(o, _)| o == id))
                .collect();
            if kept_old != kept_new {
                out.push(OscMessage::new("/GlobalSnapshots/Moved", vec![]));
            }
        }
        if self.recalled != before.recalled {
            if let Some((id, _)) = self.recalled {
                if let Some(index) = new.iter().position(|(s, _)| *s == id) {
                    out.push(named("/GlobalSnapshots/Recalled", &new[index].1, index));
                }
            }
        }
        if self.next_cue != before.next_cue {
            out.push(OscMessage::new(
                "/CueLists/NextCue",
                vec![OscArg::String(self.next_cue.clone().unwrap_or_default())],
            ));
        }
        if self.active_cue != before.active_cue {
            out.push(OscMessage::new(
                "/CueLists/ActiveCue",
                vec![OscArg::String(self.active_cue.clone().unwrap_or_default())],
            ));
        }
        if (self.tempo - before.tempo).abs() > 1e-6 {
            out.push(tempo_message(self.tempo));
        }
        if self.playing != before.playing {
            out.push(playing_message(self.playing));
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message(address: &str, args: Vec<OscArg>) -> OscMessage {
        OscMessage::new(address, args)
    }

    #[test]
    fn liveprofessors_addresses_are_understood_in_any_case() {
        assert_eq!(
            parse(&message("/Command/CueLists/Gototop", vec![])),
            Remote::Engine(EngineCommand::GoToTop)
        );
        assert_eq!(
            parse(&message("/command/cuelists/FIRENEXTCUE", vec![])),
            Remote::Engine(EngineCommand::NextCue)
        );
        assert_eq!(
            parse(&message("/Command/Project/SaveProject", vec![])),
            Remote::App("project/saveproject".into())
        );
        assert_eq!(parse(&message("/Init", vec![])), Remote::Init);
        assert_eq!(parse(&message("/eos/out/x", vec![])), Remote::Unknown);
    }

    #[test]
    fn snapshots_are_recalled_by_place_or_name() {
        let recall = |arg| parse(&message("/GlobalSnapshots/Recall", vec![arg]));
        assert_eq!(
            recall(OscArg::Int(0)),
            Remote::Engine(EngineCommand::RecallSnapshotAt(0))
        );
        assert_eq!(
            recall(OscArg::Float(2.0)),
            Remote::Engine(EngineCommand::RecallSnapshotAt(2))
        );
        assert_eq!(
            recall(OscArg::String("3".into())),
            Remote::Engine(EngineCommand::RecallSnapshotAt(3))
        );
        assert_eq!(
            recall(OscArg::String("Verse".into())),
            Remote::Engine(EngineCommand::RecallSnapshotNamed("Verse".into()))
        );
        assert_eq!(recall(OscArg::Int(-1)), Remote::Unknown);
    }

    #[test]
    fn cues_are_recalled_by_list_and_number() {
        assert_eq!(
            parse(&message("/Cue/Recall", vec![OscArg::Int(2)])),
            Remote::Engine(EngineCommand::RecallCue {
                list: None,
                cue: "2".into()
            })
        );
        assert_eq!(
            parse(&message(
                "/Cue/Recall",
                vec![OscArg::String("1".into()), OscArg::Float(12.5)]
            )),
            Remote::Engine(EngineCommand::RecallCue {
                list: Some("1".into()),
                cue: "12.5".into()
            })
        );
    }

    #[test]
    fn a_controller_is_told_what_changed() {
        let before = ShowState {
            snapshots: vec![
                (SnapshotId(1), "Verse".into()),
                (SnapshotId(2), "Chorus".into()),
                (SnapshotId(3), "Bridge".into()),
            ],
            recalled: Some((SnapshotId(1), 4)),
            next_cue: Some("2 Chorus".into()),
            active_cue: Some("1 Verse".into()),
            tempo: 120.0,
            playing: false,
        };
        let after = ShowState {
            snapshots: vec![
                (SnapshotId(2), "Refrain".into()),
                (SnapshotId(1), "Verse".into()),
                (SnapshotId(4), "Outro".into()),
            ],
            recalled: Some((SnapshotId(1), 5)),
            next_cue: Some("2 Chorus".into()),
            active_cue: Some("2 Chorus".into()),
            tempo: 96.0,
            playing: true,
        };
        let sent: Vec<String> = after
            .changes_since(&before)
            .iter()
            .map(|m| m.to_string())
            .collect();
        assert_eq!(
            sent,
            [
                r#"/GlobalSnapshots/Removed "Bridge" 2"#,
                r#"/GlobalSnapshots/Changed "Refrain" 0"#,
                r#"/GlobalSnapshots/Added "Outro" 2"#,
                "/GlobalSnapshots/Moved",
                r#"/GlobalSnapshots/Recalled "Verse" 1"#,
                r#"/CueLists/ActiveCue "2 Chorus""#,
                "/Transport/Tempo 96.0",
                "/Transport/Playing 1",
            ]
        );
        assert!(after.changes_since(&after).is_empty());
        let cleared = ShowState {
            tempo: 96.0,
            playing: true,
            ..ShowState::default()
        };
        assert_eq!(
            cleared.changes_since(&after)[0].address,
            "/GlobalSnapshots/Cleared"
        );
    }
}
