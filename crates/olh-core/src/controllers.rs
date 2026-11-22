//! Hardware controllers: knobs, faders and buttons defined once, each with
//! the MIDI or OSC message the hardware sends, and controller maps that say
//! what each control drives. Maps are switched by snapshots and cues, so
//! the same hardware can do something else in every song.
//!
//! A control's value goes through two transforms: the control's own (for
//! the hardware: a fader that never quite reaches the top, a button wired
//! upside down) and the map's (for what it drives: a frequency knob kept to
//! 200 Hz – 2 kHz).

use serde::{Deserialize, Serialize};

use crate::midi::{ControlTarget, MidiMessage};
use crate::osc::OscMessage;
use crate::session::{ControlId, ControllerId, ControllerMapId};

/// What kind of hardware a controller is.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ControllerKind {
    /// A MIDI controller: its messages come from `input` (any input if
    /// none), and what it drives is shown back on `output`.
    Midi {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        input: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        output: Option<String>,
    },
    /// A Mackie Control (MCU) surface: a MIDI controller with its faders,
    /// V-pots and buttons defined by the protocol, and scribble strips.
    Mcu {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        input: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        output: Option<String>,
    },
    /// An OSC controller (TouchOSC, Lemur, a tablet): messages arrive on
    /// the session's OSC port; feedback goes to `host` on `port`.
    Osc {
        #[serde(default)]
        host: String,
        #[serde(default)]
        port: u16,
    },
    /// Bitfocus Companion with a Stream Deck: an OSC controller.
    Companion {
        #[serde(default)]
        host: String,
        #[serde(default)]
        port: u16,
    },
}

impl ControllerKind {
    pub fn label(&self) -> &'static str {
        match self {
            ControllerKind::Midi { .. } => "MIDI",
            ControllerKind::Mcu { .. } => "Mackie Control",
            ControllerKind::Osc { .. } => "OSC",
            ControllerKind::Companion { .. } => "Companion",
        }
    }

    /// The MIDI input it listens to (`None`: any), if it is a MIDI one.
    pub fn midi_input(&self) -> Option<Option<&str>> {
        match self {
            ControllerKind::Midi { input, .. } | ControllerKind::Mcu { input, .. } => {
                Some(input.as_deref())
            }
            _ => None,
        }
    }

    pub fn midi_output(&self) -> Option<&str> {
        match self {
            ControllerKind::Midi { output, .. } | ControllerKind::Mcu { output, .. } => {
                output.as_deref()
            }
            _ => None,
        }
    }

    /// Where OSC feedback goes, if it is an OSC one.
    pub fn osc_feedback(&self) -> Option<(&str, u16)> {
        match self {
            ControllerKind::Osc { host, port } | ControllerKind::Companion { host, port }
                if !host.trim().is_empty() && *port > 0 =>
            {
                Some((host.trim(), *port))
            }
            _ => None,
        }
    }
}

/// A knob, a fader or a button.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ControlKind {
    Button,
    Knob,
    Fader,
}

impl ControlKind {
    pub fn label(self) -> &'static str {
        match self {
            ControlKind::Button => "Button",
            ControlKind::Knob => "Knob",
            ControlKind::Fader => "Fader",
        }
    }
}

/// The message a control sends.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ControlSource {
    Cc {
        channel: u8,
        controller: u8,
    },
    Note {
        channel: u8,
        note: u8,
    },
    /// Pitch bend: the faders of a Mackie Control surface.
    PitchBend {
        channel: u8,
    },
    Program {
        channel: u8,
        program: u8,
    },
    Osc {
        address: String,
    },
}

/// How a control's value arrived.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ControlInput {
    /// Where it is: 0..=1.
    Absolute(f32),
    /// How far it was turned: a relative encoder's steps, as a fraction of
    /// the whole range.
    Delta(f32),
}

/// How a relative encoder writes how far it was turned.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Relative {
    /// 1–63 up, 127–65 down (two's complement).
    TwosComplement,
    /// 1–63 up, 65–127 down: Mackie Control's V-pots.
    SignedBit,
    /// 64 is still: 65 and over up, 63 and under down.
    BinaryOffset,
}

impl Relative {
    /// The steps a value means, signed.
    pub fn steps(self, value: u8) -> i32 {
        let value = value as i32;
        match self {
            Relative::TwosComplement => {
                if value >= 64 {
                    value - 128
                } else {
                    value
                }
            }
            Relative::SignedBit => {
                if value >= 64 {
                    -(value - 64)
                } else {
                    value
                }
            }
            Relative::BinaryOffset => value - 64,
        }
    }
}

/// How far one step of a relative encoder moves what it drives.
pub const RELATIVE_STEP: f32 = 1.0 / 100.0;

impl ControlSource {
    /// Does `message` come from this control, and where does it put it?
    /// A relative encoder's value is read as steps.
    pub fn read_midi(
        &self,
        message: &MidiMessage,
        relative: Option<Relative>,
    ) -> Option<ControlInput> {
        match (self, *message) {
            (
                ControlSource::Cc {
                    channel,
                    controller,
                },
                MidiMessage::ControlChange {
                    channel: c,
                    controller: n,
                    value,
                },
            ) if *channel == c && *controller == n => Some(match relative {
                Some(mode) => ControlInput::Delta(mode.steps(value) as f32 * RELATIVE_STEP),
                None => ControlInput::Absolute(value as f32 / 127.0),
            }),
            (
                ControlSource::Note { channel, note },
                MidiMessage::NoteOn {
                    channel: c,
                    note: n,
                    velocity,
                },
            ) if *channel == c && *note == n => {
                Some(ControlInput::Absolute(if velocity > 0 { 1.0 } else { 0.0 }))
            }
            (
                ControlSource::Note { channel, note },
                MidiMessage::NoteOff {
                    channel: c,
                    note: n,
                    ..
                },
            ) if *channel == c && *note == n => Some(ControlInput::Absolute(0.0)),
            (
                ControlSource::PitchBend { channel },
                MidiMessage::PitchBend { channel: c, value },
            ) if *channel == c => Some(ControlInput::Absolute(value as f32 / 16383.0)),
            (
                ControlSource::Program { channel, program },
                MidiMessage::ProgramChange {
                    channel: c,
                    program: p,
                },
            ) if *channel == c && *program == p => Some(ControlInput::Absolute(1.0)),
            _ => None,
        }
    }

    /// Does an OSC message come from this control? Its first argument is
    /// the value: 0..1, or 0..127 written as a whole number; none is a
    /// press.
    pub fn read_osc(&self, message: &OscMessage) -> Option<ControlInput> {
        let ControlSource::Osc { address } = self else {
            return None;
        };
        if !message.is(address.trim()) {
            return None;
        }
        let value = match message.args.first() {
            None => 1.0,
            Some(crate::osc::OscArg::Int(v)) if *v > 1 => *v as f32 / 127.0,
            Some(arg) => arg.number().unwrap_or(1.0) as f32,
        };
        // NaN or infinity (a script that divided by zero) says nothing about
        // where the control is: ignored, rather than read as full travel.
        if !value.is_finite() {
            return None;
        }
        Some(ControlInput::Absolute(value.clamp(0.0, 1.0)))
    }

    /// The source a message would be learned as.
    pub fn learn_midi(message: &MidiMessage) -> Option<Self> {
        Some(match *message {
            MidiMessage::ControlChange {
                channel,
                controller,
                ..
            } => ControlSource::Cc {
                channel,
                controller,
            },
            MidiMessage::NoteOn { channel, note, .. } => ControlSource::Note { channel, note },
            MidiMessage::PitchBend { channel, .. } => ControlSource::PitchBend { channel },
            MidiMessage::ProgramChange { channel, program } => {
                ControlSource::Program { channel, program }
            }
            MidiMessage::NoteOff { .. } => return None,
        })
    }

    /// The MIDI bytes that put the hardware at `value` (0..=1): a motor
    /// fader's position, a button's light.
    pub fn midi_feedback(&self, value: f32) -> Option<Vec<u8>> {
        let value = value.clamp(0.0, 1.0);
        match *self {
            ControlSource::Cc {
                channel,
                controller,
            } => Some(vec![
                0xB0 | (channel & 0x0F),
                controller & 0x7F,
                (value * 127.0).round() as u8,
            ]),
            ControlSource::Note { channel, note } => Some(vec![
                0x90 | (channel & 0x0F),
                note & 0x7F,
                if value >= 0.5 { 127 } else { 0 },
            ]),
            ControlSource::PitchBend { channel } => {
                let v = (value * 16383.0).round() as u16;
                Some(vec![
                    0xE0 | (channel & 0x0F),
                    (v & 0x7F) as u8,
                    (v >> 7) as u8,
                ])
            }
            ControlSource::Program { .. } | ControlSource::Osc { .. } => None,
        }
    }

    /// In a few words: `CC 7 on 1`, `/fader/1`.
    pub fn describe(&self) -> String {
        match self {
            ControlSource::Cc {
                channel,
                controller,
            } => format!("CC {controller} · ch {}", u16::from(*channel) + 1),
            ControlSource::Note { channel, note } => {
                format!(
                    "Note {} · ch {}",
                    crate::midi_route::note_name(*note),
                    u16::from(*channel) + 1
                )
            }
            ControlSource::PitchBend { channel } => {
                format!("Pitch bend · ch {}", u16::from(*channel) + 1)
            }
            ControlSource::Program { channel, program } => {
                format!(
                    "Program {} · ch {}",
                    u16::from(*program) + 1,
                    u16::from(*channel) + 1
                )
            }
            ControlSource::Osc { address } => address.clone(),
        }
    }
}

fn zero() -> f32 {
    0.0
}

fn one() -> f32 {
    1.0
}

fn is_zero(v: &f32) -> bool {
    *v == 0.0
}

fn is_one(v: &f32) -> bool {
    *v == 1.0
}

/// How a control's value is changed on the way.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
pub struct Transform {
    /// All the way down is all the way up; a button is on until pressed.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub reverse: bool,
    /// A button switches what it drives each time it is pressed.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub toggle: bool,
    /// A knob is a relative encoder that sends how far it was turned.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relative: Option<Relative>,
    /// The part of the incoming range that is used, 0..=1.
    #[serde(default = "zero", skip_serializing_if = "is_zero")]
    pub input_min: f32,
    #[serde(default = "one", skip_serializing_if = "is_one")]
    pub input_max: f32,
    /// The part of what it drives it moves through, 0..=1.
    #[serde(default = "zero", skip_serializing_if = "is_zero")]
    pub output_min: f32,
    #[serde(default = "one", skip_serializing_if = "is_one")]
    pub output_max: f32,
    /// A curve that makes a fader feel natural on a level.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub logarithmic: bool,
}

impl Default for Transform {
    fn default() -> Self {
        Self {
            reverse: false,
            toggle: false,
            relative: None,
            input_min: 0.0,
            input_max: 1.0,
            output_min: 0.0,
            output_max: 1.0,
            logarithmic: false,
        }
    }
}

impl Transform {
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }

    /// Where a value falls in the input range, 0..=1.
    fn normalize(&self, v: f32) -> f32 {
        let span = self.input_max - self.input_min;
        if span.abs() < 1e-6 {
            return if v >= self.input_min { 1.0 } else { 0.0 };
        }
        ((v - self.input_min) / span).clamp(0.0, 1.0)
    }

    /// A knob or fader's position through the transform.
    pub fn shape(&self, v: f32) -> f32 {
        let mut v = self.normalize(v);
        if self.reverse {
            v = 1.0 - v;
        }
        if self.logarithmic {
            v *= v;
        }
        self.output_min + v * (self.output_max - self.output_min)
    }

    /// Where the knob or fader must be for what it drives to be at `v`:
    /// for feedback.
    pub fn unshape(&self, v: f32) -> f32 {
        let span = self.output_max - self.output_min;
        let mut x = if span.abs() < 1e-6 {
            0.0
        } else {
            ((v - self.output_min) / span).clamp(0.0, 1.0)
        };
        if self.logarithmic {
            x = x.sqrt();
        }
        if self.reverse {
            x = 1.0 - x;
        }
        self.input_min + x * (self.input_max - self.input_min)
    }

    /// Whether a button counts as held down at this value.
    pub fn pressed(&self, v: f32) -> bool {
        (self.normalize(v) >= 0.5) != self.reverse
    }

    /// What a button gives what it drives: the top of the output range
    /// when on, the bottom when off.
    pub fn button_value(&self, on: bool) -> f32 {
        if on {
            self.output_max
        } else {
            self.output_min
        }
    }
}

/// A knob, fader or button of a controller.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Control {
    pub id: ControlId,
    pub name: String,
    pub kind: ControlKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<ControlSource>,
    /// For the hardware, whatever it drives.
    #[serde(default, skip_serializing_if = "Transform::is_default")]
    pub transform: Transform,
}

/// A piece of hardware and its controls.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Controller {
    pub id: ControllerId,
    pub name: String,
    #[serde(flatten)]
    pub kind: ControllerKind,
    #[serde(default)]
    pub controls: Vec<Control>,
}

/// What one control drives in a map.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Assignment {
    pub control: ControlId,
    pub target: ControlTarget,
    /// For what it drives, in this map only.
    #[serde(default, skip_serializing_if = "Transform::is_default")]
    pub transform: Transform,
}

/// What the controls drive, for a song or a part of the show.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct ControllerMap {
    pub id: ControllerMapId,
    pub name: String,
    #[serde(default)]
    pub assignments: Vec<Assignment>,
}

/// File extension of a controller saved on its own (without the dot).
pub const CONTROLLER_EXTENSION: &str = "olhcontroller";

impl Controller {
    pub fn to_json(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string_pretty(self)
    }

    pub fn from_json(json: &str) -> Result<Self, serde_json::Error> {
        // Numbers out of range (a damaged file) kept finite, as for a
        // session: an infinite transform would make the show unsavable.
        let mut value: serde_json::Value = serde_json::from_str(json)?;
        crate::session::keep_numbers_finite(&mut value);
        serde_json::from_value(value)
    }
}

/// The controls of a Mackie Control surface: eight channel strips (fader,
/// V-pot and its push, select, mute, solo, record), the master fader and
/// the transport. `next` gives each control an id.
pub fn mcu_controls(mut next: impl FnMut() -> ControlId) -> Vec<Control> {
    let mut controls = Vec::new();
    let mut add = |name: String, kind, source, relative: Option<Relative>| {
        controls.push(Control {
            id: next(),
            name,
            kind,
            source: Some(source),
            transform: Transform {
                relative,
                ..Transform::default()
            },
        });
    };
    for strip in 0..8u8 {
        let n = strip + 1;
        add(
            format!("Fader {n}"),
            ControlKind::Fader,
            ControlSource::PitchBend { channel: strip },
            None,
        );
        add(
            format!("V-pot {n}"),
            ControlKind::Knob,
            ControlSource::Cc {
                channel: 0,
                controller: 16 + strip,
            },
            Some(Relative::SignedBit),
        );
        for (name, base) in [
            ("V-pot push", 32u8),
            ("Rec", 0),
            ("Solo", 8),
            ("Mute", 16),
            ("Select", 24),
        ] {
            add(
                format!("{name} {n}"),
                ControlKind::Button,
                ControlSource::Note {
                    channel: 0,
                    note: base + strip,
                },
                None,
            );
        }
    }
    add(
        "Master fader".into(),
        ControlKind::Fader,
        ControlSource::PitchBend { channel: 8 },
        None,
    );
    for (name, note) in [
        ("Rewind", 91u8),
        ("Forward", 92),
        ("Stop", 93),
        ("Play", 94),
        ("Record", 95),
        ("Bank left", 46),
        ("Bank right", 47),
        ("Channel left", 48),
        ("Channel right", 49),
    ] {
        add(
            name.into(),
            ControlKind::Button,
            ControlSource::Note { channel: 0, note },
            None,
        );
    }
    controls
}

/// The SysEx that writes `text` on a Mackie Control surface's top scribble
/// strip row (56 characters, 7 per strip).
pub fn mcu_scribble(text: &str) -> Vec<u8> {
    let mut out = vec![0xF0, 0x00, 0x00, 0x66, 0x14, 0x12, 0x00];
    let mut chars: Vec<u8> = text
        .chars()
        .map(|c| {
            if c.is_ascii() && !c.is_ascii_control() {
                c as u8
            } else {
                b'?'
            }
        })
        .take(56)
        .collect();
    chars.resize(56, b' ');
    out.extend(chars);
    out.push(0xF7);
    out
}

/// Seven characters for a strip: a name cut, or padded, to fit.
pub fn strip_label(name: &str) -> String {
    let mut label: String = name.chars().filter(|c| c.is_ascii()).take(6).collect();
    while label.len() < 7 {
        label.push(' ');
    }
    label
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_transform_limits_reverses_and_curves() {
        let plain = Transform::default();
        assert_eq!(plain.shape(0.25), 0.25);
        let t = Transform {
            input_min: 0.1,
            input_max: 0.9,
            output_min: 0.2,
            output_max: 0.6,
            ..Transform::default()
        };
        assert!((t.shape(0.5) - 0.4).abs() < 1e-6);
        assert_eq!(t.shape(0.0), 0.2);
        assert_eq!(t.shape(1.0), 0.6);
        let reversed = Transform {
            reverse: true,
            ..Transform::default()
        };
        assert_eq!(reversed.shape(0.0), 1.0);
        let curved = Transform {
            logarithmic: true,
            ..Transform::default()
        };
        assert_eq!(curved.shape(0.5), 0.25);
        // Feedback puts the hardware back where it gives the value.
        for transform in [t, reversed, curved, plain] {
            for v in [0.0f32, 0.3, 0.7, 1.0] {
                let out = transform.shape(v);
                assert!((transform.shape(transform.unshape(out)) - out).abs() < 1e-4);
            }
        }
    }

    #[test]
    fn buttons_press_by_their_input_range_and_give_their_output_range() {
        let plain = Transform::default();
        assert!(plain.pressed(1.0) && !plain.pressed(0.0));
        let reversed = Transform {
            reverse: true,
            ..Transform::default()
        };
        assert!(reversed.pressed(0.0));
        // Only the top of a pressure-sensitive pad counts.
        let firm = Transform {
            input_min: 0.6,
            ..Transform::default()
        };
        assert!(!firm.pressed(0.7) && firm.pressed(0.9));
        let half = Transform {
            output_max: 0.5,
            ..Transform::default()
        };
        assert_eq!(half.button_value(true), 0.5);
        assert_eq!(half.button_value(false), 0.0);
    }

    #[test]
    fn relative_encoders_say_how_far_they_turned() {
        assert_eq!(Relative::TwosComplement.steps(1), 1);
        assert_eq!(Relative::TwosComplement.steps(127), -1);
        assert_eq!(Relative::SignedBit.steps(65), -1);
        assert_eq!(Relative::SignedBit.steps(3), 3);
        assert_eq!(Relative::BinaryOffset.steps(64), 0);
        assert_eq!(Relative::BinaryOffset.steps(62), -2);
        let knob = ControlSource::Cc {
            channel: 0,
            controller: 16,
        };
        let turned = MidiMessage::ControlChange {
            channel: 0,
            controller: 16,
            value: 66,
        };
        assert_eq!(
            knob.read_midi(&turned, Some(Relative::SignedBit)),
            Some(ControlInput::Delta(-2.0 * RELATIVE_STEP))
        );
        assert_eq!(
            knob.read_midi(&turned, None),
            Some(ControlInput::Absolute(66.0 / 127.0))
        );
    }

    #[test]
    fn controls_read_their_messages_and_light_up() {
        let fader = ControlSource::PitchBend { channel: 2 };
        assert_eq!(
            fader.read_midi(
                &MidiMessage::PitchBend {
                    channel: 2,
                    value: 16383
                },
                None
            ),
            Some(ControlInput::Absolute(1.0))
        );
        assert_eq!(fader.midi_feedback(1.0), Some(vec![0xE2, 0x7F, 0x7F]));
        let button = ControlSource::Note {
            channel: 0,
            note: 16,
        };
        let off = MidiMessage::NoteOff {
            channel: 0,
            note: 16,
            velocity: 0,
        };
        assert_eq!(
            button.read_midi(&off, None),
            Some(ControlInput::Absolute(0.0))
        );
        assert_eq!(button.midi_feedback(1.0), Some(vec![0x90, 16, 127]));
        let osc = ControlSource::Osc {
            address: "/fader/1".into(),
        };
        let message = OscMessage::new("/Fader/1", vec![crate::osc::OscArg::Float(0.25)]);
        assert_eq!(osc.read_osc(&message), Some(ControlInput::Absolute(0.25)));
        let midi_style = OscMessage::new("/fader/1", vec![crate::osc::OscArg::Int(127)]);
        assert_eq!(osc.read_osc(&midi_style), Some(ControlInput::Absolute(1.0)));
    }

    #[test]
    fn a_mackie_surface_comes_with_its_controls() {
        let mut n = 0;
        let controls = mcu_controls(|| {
            n += 1;
            ControlId(n)
        });
        assert_eq!(controls.len(), 8 * 7 + 1 + 9);
        assert!(controls
            .iter()
            .any(|c| c.name == "Fader 1"
                && c.source == Some(ControlSource::PitchBend { channel: 0 })));
        let vpot = controls.iter().find(|c| c.name == "V-pot 3").unwrap();
        assert_eq!(vpot.transform.relative, Some(Relative::SignedBit));
        let strip = mcu_scribble("Vox    Keys");
        assert_eq!(strip.len(), 7 + 56 + 1);
        assert_eq!(&strip[7..11], b"Vox ");
        assert_eq!(strip_label("Lead Vocal"), "Lead V ");
    }

    #[test]
    fn a_controller_is_kept_in_a_file() {
        let controller = Controller {
            id: ControllerId(1),
            name: "Faders".into(),
            kind: ControllerKind::Midi {
                input: Some("nanoKONTROL".into()),
                output: None,
            },
            controls: vec![Control {
                id: ControlId(2),
                name: "Fader 1".into(),
                kind: ControlKind::Fader,
                source: Some(ControlSource::Cc {
                    channel: 0,
                    controller: 0,
                }),
                transform: Transform {
                    logarithmic: true,
                    ..Transform::default()
                },
            }],
        };
        let json = controller.to_json().unwrap();
        assert!(json.contains("\"type\": \"midi\""), "{json}");
        assert_eq!(Controller::from_json(&json).unwrap(), controller);
    }
}
