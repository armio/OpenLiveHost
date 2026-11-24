//! MIDI message parsing and controller mappings.

use serde::{Deserialize, Serialize};

use crate::controllers::Transform;
use crate::session::{ChainId, CueId, SlotId, SnapshotId};

/// A decoded channel voice message. Channels are 0-based.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MidiMessage {
    NoteOn {
        channel: u8,
        note: u8,
        velocity: u8,
    },
    NoteOff {
        channel: u8,
        note: u8,
        velocity: u8,
    },
    ControlChange {
        channel: u8,
        controller: u8,
        value: u8,
    },
    ProgramChange {
        channel: u8,
        program: u8,
    },
    PitchBend {
        channel: u8,
        value: u16,
    },
}

impl MidiMessage {
    /// Decode a channel voice message. Returns `None` for system messages,
    /// truncated data and anything else that cannot drive a mapping.
    pub fn parse(bytes: &[u8]) -> Option<Self> {
        let status = *bytes.first()?;
        if !(0x80..0xF0).contains(&status) {
            return None;
        }
        let channel = status & 0x0F;
        let d1 = bytes.get(1).copied().filter(|b| *b < 0x80);
        let d2 = bytes.get(2).copied().filter(|b| *b < 0x80);
        Some(match status & 0xF0 {
            0x80 => MidiMessage::NoteOff {
                channel,
                note: d1?,
                velocity: d2?,
            },
            0x90 => {
                let (note, velocity) = (d1?, d2?);
                // Running-status style note-off.
                if velocity == 0 {
                    MidiMessage::NoteOff {
                        channel,
                        note,
                        velocity,
                    }
                } else {
                    MidiMessage::NoteOn {
                        channel,
                        note,
                        velocity,
                    }
                }
            }
            0xB0 => MidiMessage::ControlChange {
                channel,
                controller: d1?,
                value: d2?,
            },
            0xC0 => MidiMessage::ProgramChange {
                channel,
                program: d1?,
            },
            0xE0 => MidiMessage::PitchBend {
                channel,
                value: (d1? as u16) | ((d2? as u16) << 7),
            },
            _ => return None,
        })
    }
}

/// The MIDI message that drives a mapping.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum MidiTrigger {
    Cc { channel: u8, controller: u8 },
    Note { channel: u8, note: u8 },
    Program { channel: u8, program: u8 },
}

/// How a trigger fired.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum TriggerValue {
    /// A continuous controller value, 0..=1.
    Continuous(f32),
    /// A button-like source was pressed.
    Press,
    /// A button-like source was released.
    Release,
}

impl MidiTrigger {
    /// The trigger a message would be learned as, if any.
    pub fn from_message(msg: &MidiMessage) -> Option<Self> {
        match *msg {
            MidiMessage::ControlChange {
                channel,
                controller,
                ..
            } => Some(MidiTrigger::Cc {
                channel,
                controller,
            }),
            MidiMessage::NoteOn { channel, note, .. } => Some(MidiTrigger::Note { channel, note }),
            MidiMessage::ProgramChange { channel, program } => {
                Some(MidiTrigger::Program { channel, program })
            }
            MidiMessage::NoteOff { .. } | MidiMessage::PitchBend { .. } => None,
        }
    }

    /// Does `msg` fire this trigger, and with what value?
    pub fn matches(&self, msg: &MidiMessage) -> Option<TriggerValue> {
        match (*self, *msg) {
            (
                MidiTrigger::Cc {
                    channel,
                    controller,
                },
                MidiMessage::ControlChange {
                    channel: c,
                    controller: n,
                    value,
                },
            ) if channel == c && controller == n => {
                Some(TriggerValue::Continuous(value as f32 / 127.0))
            }
            (
                MidiTrigger::Note { channel, note },
                MidiMessage::NoteOn {
                    channel: c,
                    note: n,
                    ..
                },
            ) if channel == c && note == n => Some(TriggerValue::Press),
            (
                MidiTrigger::Note { channel, note },
                MidiMessage::NoteOff {
                    channel: c,
                    note: n,
                    ..
                },
            ) if channel == c && note == n => Some(TriggerValue::Release),
            (
                MidiTrigger::Program { channel, program },
                MidiMessage::ProgramChange {
                    channel: c,
                    program: p,
                },
            ) if channel == c && program == p => Some(TriggerValue::Press),
            _ => None,
        }
    }

    pub fn label(&self) -> String {
        match *self {
            MidiTrigger::Cc {
                channel,
                controller,
            } => format!("CC {controller} · ch {}", u16::from(channel) + 1),
            MidiTrigger::Note { channel, note } => {
                format!("Note {note} · ch {}", u16::from(channel) + 1)
            }
            MidiTrigger::Program { channel, program } => {
                format!(
                    "Program {} · ch {}",
                    u16::from(program) + 1,
                    u16::from(channel) + 1
                )
            }
        }
    }
}

/// Something in the session that a controller can drive.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ControlTarget {
    /// The gain before a chain's plugins.
    ChainInputGain {
        chain: ChainId,
    },
    /// The gain after a chain's plugins. Sessions from before chains had two
    /// gains call this `chain_gain`.
    #[serde(alias = "chain_gain")]
    ChainOutputGain {
        chain: ChainId,
    },
    ChainMute {
        chain: ChainId,
    },
    /// Every plugin of a chain.
    ChainBypass {
        chain: ChainId,
    },
    /// MIDI mute of every plugin of a chain.
    ChainMidiMute {
        chain: ChainId,
    },
    SlotMidiMute {
        slot: SlotId,
    },
    SlotBypass {
        slot: SlotId,
    },
    /// A plugin's processing on (lit) or off.
    SlotOff {
        slot: SlotId,
    },
    /// A plugin's audio mute.
    SlotMute {
        slot: SlotId,
    },
    Param {
        slot: SlotId,
        param: u32,
    },
    RecallSnapshot {
        snapshot: SnapshotId,
    },
    /// The snapshot after the one recalled last.
    NextSnapshot,
    PreviousSnapshot,
    /// Store what is set now in the snapshot recalled last.
    UpdateSnapshot,
    GoCue {
        cue: CueId,
    },
    NextCue,
    PreviousCue,
    /// Move what GO fires next up or down a step, without firing.
    CueStepUp,
    CueStepDown,
    /// GO fires the first step next.
    CueGoToTop,
    /// Stop every wait and fade cues have going.
    StopAllCues,
    TapTempo,
    /// Stop every note the MIDI routes are playing.
    StopAllNotes,
    /// Start the transport, or stop it if it plays.
    TransportPlay,
    TransportStop,
    /// The transport back to the start.
    ReturnToZero,
    /// Follow the MIDI clock, or not.
    ClockSync,
}

impl ControlTarget {
    /// Whether it is on or off (a mute, a bypass), rather than somewhere
    /// along a range.
    pub fn is_switch(&self) -> bool {
        matches!(
            self,
            ControlTarget::ChainMute { .. }
                | ControlTarget::ChainBypass { .. }
                | ControlTarget::ChainMidiMute { .. }
                | ControlTarget::SlotBypass { .. }
                | ControlTarget::SlotMidiMute { .. }
                | ControlTarget::SlotOff { .. }
                | ControlTarget::SlotMute { .. }
        )
    }

    /// Whether it is an action that happens (a recall, GO) rather than
    /// something with a place (a gain, a switch, a parameter).
    pub fn is_one_shot(&self) -> bool {
        !self.is_switch()
            && !matches!(
                self,
                ControlTarget::ChainInputGain { .. }
                    | ControlTarget::ChainOutputGain { .. }
                    | ControlTarget::Param { .. }
            )
    }
}

/// A control assigned by MIDI learn: the message, what it drives, and how
/// its value is changed on the way (scaled, reversed, limited, curved, a
/// relative encoder, a toggle), as for a hardware controller's controls.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
#[serde(from = "StoredMapping", into = "StoredMapping")]
pub struct MidiMapping {
    pub trigger: MidiTrigger,
    pub target: ControlTarget,
    pub transform: Transform,
}

impl MidiMapping {
    /// A mapping as MIDI learn makes it.
    pub fn new(trigger: MidiTrigger, target: ControlTarget) -> Self {
        Self {
            trigger,
            target,
            transform: Self::learned_transform(trigger),
        }
    }

    /// How a newly learned control changes its value: not at all for a
    /// knob or fader; a key, a pad or a program change switches what it
    /// drives each time it is pressed, as it always has.
    pub fn learned_transform(trigger: MidiTrigger) -> Transform {
        match trigger {
            MidiTrigger::Cc { .. } => Transform::default(),
            MidiTrigger::Note { .. } | MidiTrigger::Program { .. } => Transform {
                toggle: true,
                ..Transform::default()
            },
        }
    }

    /// Whether the mapping does what a newly learned one does.
    pub fn as_learned(&self) -> bool {
        self.transform == Self::learned_transform(self.trigger)
    }
}

/// A mapping as a session file has it: no transform when it is the one MIDI
/// learn gives, which is also what files from before transforms mean.
#[derive(Serialize, Deserialize)]
struct StoredMapping {
    trigger: MidiTrigger,
    target: ControlTarget,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    transform: Option<Transform>,
}

impl From<StoredMapping> for MidiMapping {
    fn from(stored: StoredMapping) -> Self {
        let mut mapping = MidiMapping::new(stored.trigger, stored.target);
        if let Some(transform) = stored.transform {
            mapping.transform = transform;
        }
        mapping
    }
}

impl From<MidiMapping> for StoredMapping {
    fn from(mapping: MidiMapping) -> Self {
        StoredMapping {
            trigger: mapping.trigger,
            target: mapping.target,
            transform: (!mapping.as_learned()).then_some(mapping.transform),
        }
    }
}

/// Interpret a trigger value for an on/off target, given its current state.
///
/// Continuous sources set the state directly (≥ 50 % is on); button-like
/// sources toggle on press and ignore the release.
pub fn switch_state(value: TriggerValue, current: bool) -> Option<bool> {
    match value {
        TriggerValue::Continuous(v) => Some(v >= 0.5),
        TriggerValue::Press => Some(!current),
        TriggerValue::Release => None,
    }
}

/// Does this trigger value fire a one-shot action (recall, next cue, tap)?
pub fn fires(value: TriggerValue) -> bool {
    match value {
        TriggerValue::Continuous(v) => v >= 0.5,
        TriggerValue::Press => true,
        TriggerValue::Release => false,
    }
}

/// Bytes in a channel message with this status byte, the status included.
pub fn message_len(status: u8) -> usize {
    match status & 0xF0 {
        0xC0 | 0xD0 => 2,
        _ => 3,
    }
}

/// The messages a beat clock is made of, out of what a port delivered in
/// one go: its ticks, start, continue and stop (one byte each), and song
/// positions (three). Everything else is left out.
pub fn transport_messages(bytes: &[u8], mut f: impl FnMut(&[u8])) {
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            0xF8 | 0xFA | 0xFB | 0xFC => f(&bytes[i..i + 1]),
            0xF2 => {
                if let Some(message) = bytes.get(i..i + 3) {
                    if message[1] < 0x80 && message[2] < 0x80 {
                        f(message);
                    }
                }
                i += 2;
            }
            // SysEx says nothing about the clock.
            0xF0 => {
                while i + 1 < bytes.len() && bytes[i + 1] != 0xF7 {
                    i += 1;
                }
            }
            _ => {}
        }
        i += 1;
    }
}

/// Whether a message is one [`transport_messages`] gives.
pub fn is_transport_message(message: &[u8]) -> bool {
    matches!(message.first(), Some(0xF8 | 0xFA | 0xFB | 0xFC | 0xF2))
}

/// Split what a MIDI port delivered in one go into its channel messages,
/// and give each, complete with its status byte, to `f`. A port can deliver
/// several at once (the notes of a chord, say), and may leave out repeated
/// status bytes ("running status"). System messages, real-time messages and
/// SysEx are skipped, and so is anything malformed.
pub fn split_messages(bytes: &[u8], mut f: impl FnMut(&[u8])) {
    let mut running: Option<u8> = None;
    let mut i = 0;
    while i < bytes.len() {
        let byte = bytes[i];
        // Real-time messages are one byte and may come anywhere.
        if byte >= 0xF8 {
            i += 1;
            continue;
        }
        if byte == 0xF0 {
            running = None;
            i += 1;
            while i < bytes.len() && bytes[i] != 0xF7 {
                i += 1;
            }
            i += 1;
            continue;
        }
        if byte >= 0xF0 {
            running = None;
            i += 1 + match byte {
                0xF1 | 0xF3 => 1,
                0xF2 => 2,
                _ => 0,
            };
            continue;
        }
        let status = if byte >= 0x80 {
            i += 1;
            running = Some(byte);
            byte
        } else {
            match running {
                Some(status) => status,
                None => {
                    i += 1;
                    continue;
                }
            }
        };
        let len = message_len(status) - 1;
        let Some(data) = bytes.get(i..i + len) else {
            break;
        };
        if let Some(bad) = data.iter().position(|d| *d >= 0x80) {
            // Cut short by another status byte: start again from there.
            i += bad;
            continue;
        }
        let mut message = [status, 0, 0];
        message[1..=len].copy_from_slice(data);
        f(&message[..=len]);
        i += len;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn split(bytes: &[u8]) -> Vec<Vec<u8>> {
        let mut out = Vec::new();
        split_messages(bytes, |m| out.push(m.to_vec()));
        out
    }

    #[test]
    fn splits_what_a_port_delivers_into_messages() {
        // A chord, with running status, a clock tick in the middle and a
        // two-byte message.
        assert_eq!(
            split(&[0x90, 60, 100, 64, 100, 0xF8, 67, 100, 0xC1, 5, 0xB0, 7, 90]),
            [
                vec![0x90, 60, 100],
                vec![0x90, 64, 100],
                vec![0x90, 67, 100],
                vec![0xC1, 5],
                vec![0xB0, 7, 90],
            ]
        );
        // SysEx and system common messages are skipped, and end running
        // status.
        assert_eq!(
            split(&[0xF0, 1, 2, 3, 0xF7, 0x91, 1, 2, 0xF2, 0, 0, 3, 4, 0xD0, 9]),
            [vec![0x91, 1, 2], vec![0xD0, 9]]
        );
        // Truncated and interrupted messages are dropped.
        assert_eq!(split(&[0x90, 60]), Vec::<Vec<u8>>::new());
        assert_eq!(split(&[0x90, 60, 0xB0, 1, 2]), [vec![0xB0, 1, 2]]);
        assert_eq!(split(&[5, 6, 0xE0, 0, 64]), [vec![0xE0, 0, 64]]);
    }

    #[test]
    fn parses_channel_voice_messages() {
        assert_eq!(
            MidiMessage::parse(&[0xB2, 7, 100]),
            Some(MidiMessage::ControlChange {
                channel: 2,
                controller: 7,
                value: 100
            })
        );
        assert_eq!(
            MidiMessage::parse(&[0x90, 60, 0]),
            Some(MidiMessage::NoteOff {
                channel: 0,
                note: 60,
                velocity: 0
            })
        );
        assert_eq!(
            MidiMessage::parse(&[0xC5, 3]),
            Some(MidiMessage::ProgramChange {
                channel: 5,
                program: 3
            })
        );
        assert_eq!(
            MidiMessage::parse(&[0xE0, 0, 0x40]),
            Some(MidiMessage::PitchBend {
                channel: 0,
                value: 8192
            })
        );
        assert_eq!(MidiMessage::parse(&[0xF8]), None);
        assert_eq!(MidiMessage::parse(&[0xB0, 7]), None);
        assert_eq!(MidiMessage::parse(&[0xB0, 0x80, 0]), None);
        assert_eq!(MidiMessage::parse(&[]), None);
    }

    #[test]
    fn triggers_match_only_their_source() {
        let cc = MidiTrigger::Cc {
            channel: 0,
            controller: 7,
        };
        let msg = MidiMessage::parse(&[0xB0, 7, 127]).unwrap();
        assert_eq!(cc.matches(&msg), Some(TriggerValue::Continuous(1.0)));
        assert_eq!(MidiTrigger::from_message(&msg), Some(cc));
        let other = MidiMessage::parse(&[0xB1, 7, 127]).unwrap();
        assert_eq!(cc.matches(&other), None);

        let note = MidiTrigger::Note {
            channel: 0,
            note: 36,
        };
        let on = MidiMessage::parse(&[0x90, 36, 90]).unwrap();
        let off = MidiMessage::parse(&[0x80, 36, 0]).unwrap();
        assert_eq!(note.matches(&on), Some(TriggerValue::Press));
        assert_eq!(note.matches(&off), Some(TriggerValue::Release));
        assert_eq!(MidiTrigger::from_message(&off), None);
    }

    #[test]
    fn switch_and_fire_semantics() {
        assert_eq!(
            switch_state(TriggerValue::Continuous(0.9), false),
            Some(true)
        );
        assert_eq!(
            switch_state(TriggerValue::Continuous(0.1), true),
            Some(false)
        );
        assert_eq!(switch_state(TriggerValue::Press, true), Some(false));
        assert_eq!(switch_state(TriggerValue::Release, true), None);
        assert!(fires(TriggerValue::Press));
        assert!(!fires(TriggerValue::Release));
        assert!(!fires(TriggerValue::Continuous(0.0)));
    }
}
