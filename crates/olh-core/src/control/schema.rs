//! What each command argument looks like, as JSON Schema: for the MCP
//! tools an agent sees and for `olh commands`.

use serde_json::{json, Value};

use super::Ref;

/// A type a command takes as an argument.
pub trait Arg {
    /// Whether a command must be given it.
    const REQUIRED: bool = true;
    /// The JSON Schema of its values.
    fn schema() -> Value;
}

impl<T: Arg> Arg for Option<T> {
    const REQUIRED: bool = false;
    fn schema() -> Value {
        T::schema()
    }
}

impl<T: Arg> Arg for Vec<T> {
    fn schema() -> Value {
        json!({ "type": "array", "items": T::schema() })
    }
}

impl Arg for String {
    fn schema() -> Value {
        json!({ "type": "string" })
    }
}

impl Arg for bool {
    fn schema() -> Value {
        json!({ "type": "boolean" })
    }
}

macro_rules! numbers {
    ($kind:literal, $min:expr; $($t:ty),*) => {$(
        impl Arg for $t {
            fn schema() -> Value {
                let mut schema = json!({ "type": $kind });
                if let Some(min) = $min {
                    schema["minimum"] = json!(min);
                }
                schema
            }
        }
    )*};
}
numbers!("number", None::<f64>; f32, f64);
numbers!("integer", Some(0); u8, u16, u32, u64, usize);
numbers!("integer", None::<i64>; i32, i64, isize);

impl Arg for Value {
    fn schema() -> Value {
        json!({})
    }
}

impl Arg for Ref {
    fn schema() -> Value {
        json!({ "type": ["integer", "string"] })
    }
}

/// An object whose fields are described in words: `example` shows one.
fn object(about: &str, example: Value) -> Value {
    json!({
        "type": "object",
        "description": format!("{about} Example: {example}"),
    })
}

/// One of several objects told apart by their `type`.
fn tagged(variants: &[(&str, Value)]) -> Value {
    let one_of: Vec<Value> = variants
        .iter()
        .map(|(tag, fields)| {
            let mut properties = serde_json::Map::new();
            properties.insert("type".into(), json!({ "const": tag }));
            let mut required = vec![json!("type")];
            if let Value::Object(fields) = fields {
                for (name, schema) in fields {
                    properties.insert(name.clone(), schema.clone());
                    required.push(json!(name));
                }
            }
            json!({
                "type": "object",
                "properties": properties,
                "required": required,
            })
        })
        .collect();
    json!({ "oneOf": one_of })
}

fn id() -> Value {
    json!({ "type": "integer", "minimum": 0 })
}

impl Arg for crate::session::Source {
    fn schema() -> Value {
        tagged(&[
            ("hardware", json!({ "channel": id() })),
            ("chain", json!({ "chain": id(), "channel": id() })),
        ])
    }
}

impl Arg for crate::session::Dest {
    fn schema() -> Value {
        tagged(&[
            ("hardware", json!({ "channel": id() })),
            ("chain", json!({ "chain": id(), "channel": id() })),
            ("sidechain", json!({ "slot": id(), "channel": id() })),
        ])
    }
}

impl Arg for crate::midi_route::MidiSource {
    fn schema() -> Value {
        tagged(&[
            ("all_inputs", json!({})),
            ("port", json!({ "name": { "type": "string" } })),
            ("plugin", json!({ "slot": id() })),
        ])
    }
}

impl Arg for crate::midi_route::MidiDest {
    fn schema() -> Value {
        tagged(&[
            ("plugin", json!({ "slot": id() })),
            ("port", json!({ "name": { "type": "string" } })),
        ])
    }
}

impl Arg for crate::midi::MidiTrigger {
    fn schema() -> Value {
        let byte = json!({ "type": "integer", "minimum": 0, "maximum": 127 });
        let channel = json!({ "type": "integer", "minimum": 0, "maximum": 15 });
        tagged(&[
            ("cc", json!({ "channel": channel, "controller": byte })),
            ("note", json!({ "channel": channel, "note": byte })),
            ("program", json!({ "channel": channel, "program": byte })),
        ])
    }
}

impl Arg for crate::midi::ControlTarget {
    fn schema() -> Value {
        let chain = || json!({ "chain": id() });
        let slot = || json!({ "slot": id() });
        let none = || json!({});
        tagged(&[
            ("chain_input_gain", chain()),
            ("chain_output_gain", chain()),
            ("chain_mute", chain()),
            ("chain_bypass", chain()),
            ("chain_midi_mute", chain()),
            ("slot_midi_mute", slot()),
            ("slot_bypass", slot()),
            ("slot_off", slot()),
            ("slot_mute", slot()),
            ("param", json!({ "slot": id(), "param": id() })),
            ("recall_snapshot", json!({ "snapshot": id() })),
            ("next_snapshot", none()),
            ("previous_snapshot", none()),
            ("update_snapshot", none()),
            ("go_cue", json!({ "cue": id() })),
            ("next_cue", none()),
            ("previous_cue", none()),
            ("cue_step_up", none()),
            ("cue_step_down", none()),
            ("cue_go_to_top", none()),
            ("stop_all_cues", none()),
            ("tap_tempo", none()),
            ("stop_all_notes", none()),
            ("transport_play", none()),
            ("transport_stop", none()),
            ("return_to_zero", none()),
            ("clock_sync", none()),
        ])
    }
}

impl Arg for crate::session::RecallMode {
    fn schema() -> Value {
        json!({ "type": "string", "enum": ["parameters", "full_state"] })
    }
}

impl Arg for crate::controllers::ControlKind {
    fn schema() -> Value {
        json!({ "type": "string", "enum": ["button", "knob", "fader"] })
    }
}

impl Arg for crate::controllers::ControllerKind {
    fn schema() -> Value {
        let port = json!({ "type": "string" });
        let midi = json!({ "input": port, "output": port });
        let osc = json!({ "host": { "type": "string" }, "port": id() });
        let mut schema = tagged(&[
            ("midi", json!({})),
            ("mcu", json!({})),
            ("osc", osc.clone()),
            ("companion", osc),
        ]);
        schema["description"] = json!(format!(
            "midi and mcu take optional input and output port names {midi}; \
             osc and companion a feedback host and port"
        ));
        schema
    }
}

impl Arg for crate::snapshots::SnapshotFilter {
    fn schema() -> Value {
        object(
            "What a recall leaves alone. skip lists parts of the show: processing, \
             plugin_settings, plugin_state, gains, audio_routing, midi_routing, \
             midi_mute, chain_names, order, tempo, controller_map; skip_chains and \
             skip_plugins list chain and plugin ids.",
            json!({ "skip": ["tempo", "audio_routing"], "skip_chains": [3], "skip_plugins": [7] }),
        )
    }
}

impl Arg for crate::snapshots::SnapshotOptions {
    fn schema() -> Value {
        object(
            "unknown_plugins: leave or bypass; new_plugins: recalled, filtered or \
             same_as_chain.",
            serde_json::to_value(crate::snapshots::SnapshotOptions::default()).unwrap_or_default(),
        )
    }
}

impl Arg for crate::transport::TimeSignature {
    fn schema() -> Value {
        json!({
            "type": "object",
            "properties": { "num": id(), "den": id() },
            "required": ["num", "den"],
        })
    }
}

impl Arg for crate::transport::MidiClockSettings {
    fn schema() -> Value {
        object(
            "source (a MIDI input name or null), sync, offset_ms, averaging \
             (clock ticks), ignore_transport.",
            serde_json::to_value(crate::transport::MidiClockSettings::default())
                .unwrap_or_default(),
        )
    }
}

impl Arg for crate::transport::TapSettings {
    fn schema() -> Value {
        object(
            "average: the last so many taps; wait: change only once that many \
             have come.",
            serde_json::to_value(crate::transport::TapSettings::default()).unwrap_or_default(),
        )
    }
}

impl Arg for super::SidechainFrom {
    fn schema() -> Value {
        json!({
            "oneOf": [
                {
                    "type": "object",
                    "properties": {
                        "type": { "const": "hardware" },
                        "channel": id(),
                    },
                    "required": ["type", "channel"],
                },
                {
                    "type": "object",
                    "properties": {
                        "type": { "const": "chain" },
                        "chain": Ref::schema(),
                    },
                    "required": ["type", "chain"],
                },
            ],
        })
    }
}

impl Arg for super::KeyEnd {
    fn schema() -> Value {
        json!({ "type": "string", "enum": ["lowest", "highest"] })
    }
}

impl Arg for super::Window {
    fn schema() -> Value {
        let names: Vec<&str> = super::Window::ALL.iter().map(|w| w.name()).collect();
        json!({ "type": "string", "enum": names })
    }
}
