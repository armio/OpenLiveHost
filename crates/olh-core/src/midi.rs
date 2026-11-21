//! MIDI message parsing and controller mappings.

use serde::{Deserialize, Serialize};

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
            } => format!("CC {controller} · ch {}", channel + 1),
            MidiTrigger::Note { channel, note } => format!("Note {note} · ch {}", channel + 1),
            MidiTrigger::Program { channel, program } => {
                format!("Program {} · ch {}", program + 1, channel + 1)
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
    SlotBypass {
        slot: SlotId,
    },
    Param {
        slot: SlotId,
        param: u32,
    },
    RecallSnapshot {
        snapshot: SnapshotId,
    },
    GoCue {
        cue: CueId,
    },
    NextCue,
    PreviousCue,
    TapTempo,
}

/// A controller assignment.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub struct MidiMapping {
    pub trigger: MidiTrigger,
    pub target: ControlTarget,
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

#[cfg(test)]
mod tests {
    use super::*;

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
