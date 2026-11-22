//! MIDI routing end to end: messages from input ports, through the routes
//! on the audio "thread" (driven by hand), into plugins that take MIDI.

use std::any::Any;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use olh_core::engine::{Engine, EngineError};
use olh_core::midi::{ControlTarget, MidiTrigger};
use olh_core::midi_route::{MidiDest, MidiSource, ValueRange};
use olh_core::plugin::{
    ActivateConfig, Event, EventKind, ParamInfo, PluginDescriptor, PluginError, PluginFormat,
    PluginInstance, PluginLoader, PluginProcessor, ProcessContext,
};
use olh_core::{AudioConfig, ChainId, RtProcessor, Session, SlotId};

const BLOCK: usize = 64;

/// What each recording plugin was given, by its name.
type Heard = Arc<Mutex<HashMap<String, Vec<[u8; 3]>>>>;

/// A plugin that takes MIDI (`test.synth`) and writes down every message,
/// one that does not (`test.fx`), or one that also sends every note it is
/// given back out a fifth higher (`test.echo`).
struct TestPlugin {
    descriptor: PluginDescriptor,
    heard: Heard,
}

struct Recorder {
    name: String,
    heard: Heard,
    echo: bool,
}

impl PluginInstance for TestPlugin {
    fn descriptor(&self) -> &PluginDescriptor {
        &self.descriptor
    }

    fn activate(
        &mut self,
        _config: &ActivateConfig,
    ) -> Result<Box<dyn PluginProcessor>, PluginError> {
        Ok(Box::new(Recorder {
            name: self.descriptor.name.clone(),
            heard: self.heard.clone(),
            echo: self.descriptor.id == "test.echo",
        }))
    }

    fn deactivate(&mut self, _processor: Box<dyn PluginProcessor>) {}

    fn accepts_midi(&self) -> bool {
        self.descriptor.id == "test.synth" || self.descriptor.id == "test.echo"
    }

    fn produces_midi(&self) -> bool {
        self.descriptor.id == "test.echo"
    }

    fn params(&mut self) -> Vec<ParamInfo> {
        Vec::new()
    }

    fn param_value(&mut self, _id: u32) -> Option<f64> {
        None
    }

    fn param_text(&mut self, _id: u32, _value: f64) -> String {
        String::new()
    }

    fn param_changed_by_host(&mut self, _id: u32, _value: f64) {}

    fn save_state(&mut self) -> Result<Vec<u8>, PluginError> {
        Ok(Vec::new())
    }

    fn load_state(&mut self, _data: &[u8]) -> Result<(), PluginError> {
        Ok(())
    }
}

impl PluginProcessor for Recorder {
    fn process(&mut self, ctx: &mut ProcessContext<'_>) {
        let midi: Vec<[u8; 3]> = ctx
            .events_in
            .iter()
            .filter_map(|e| match e.kind {
                EventKind::Midi(data) => Some(data),
                _ => None,
            })
            .collect();
        if self.echo {
            for [status, note, velocity] in &midi {
                if matches!(status & 0xF0, 0x80 | 0x90) {
                    ctx.events_out
                        .push(Event::midi(0, [*status, note + 7, *velocity]));
                }
            }
        }
        if !midi.is_empty() {
            let mut heard = self.heard.lock().unwrap();
            heard.entry(self.name.clone()).or_default().extend(midi);
        }
    }

    fn into_any(self: Box<Self>) -> Box<dyn Any + Send> {
        self
    }
}

struct Loader {
    heard: Heard,
}

impl PluginLoader for Loader {
    fn instantiate(
        &mut self,
        descriptor: &PluginDescriptor,
    ) -> Result<Box<dyn PluginInstance>, PluginError> {
        match descriptor.id.as_str() {
            "test.synth" | "test.fx" | "test.echo" => Ok(Box::new(TestPlugin {
                descriptor: descriptor.clone(),
                heard: self.heard.clone(),
            })),
            _ => Err(PluginError::NotFound(descriptor.id.clone())),
        }
    }
}

fn plugin(id: &str, name: &str) -> PluginDescriptor {
    PluginDescriptor {
        format: PluginFormat::Clap,
        id: id.into(),
        name: name.into(),
        vendor: String::new(),
        version: String::new(),
        category: String::new(),
        path: Default::default(),
        is_instrument: false,
        widths: None,
        widens: None,
    }
}

struct Rig {
    engine: Engine,
    heard: Heard,
    chain: ChainId,
}

impl Rig {
    fn new() -> Self {
        let heard = Heard::default();
        let mut engine = Engine::new(Box::new(Loader {
            heard: heard.clone(),
        }));
        let chain = engine.add_chain("Keys", 2);
        Self {
            engine,
            heard,
            chain,
        }
    }

    fn add(&mut self, id: &str, name: &str) -> SlotId {
        self.engine
            .add_plugin(self.chain, None, &plugin(id, name))
            .unwrap()
    }

    fn start(&mut self) -> RtProcessor {
        self.engine
            .start(AudioConfig {
                sample_rate: 48_000.0,
                max_block: BLOCK,
                inputs: 2,
                outputs: 2,
            })
            .unwrap()
    }

    /// What `name` was given since this was last asked.
    fn heard(&self, name: &str) -> Vec<[u8; 3]> {
        self.heard.lock().unwrap().remove(name).unwrap_or_default()
    }
}

fn block(rt: &mut RtProcessor) {
    rt.begin_block(BLOCK);
    rt.process_block();
}

fn all_inputs_to(slot: SlotId) -> (MidiSource, MidiDest) {
    (MidiSource::AllInputs, MidiDest::Plugin { slot })
}

fn port(name: &str) -> MidiSource {
    MidiSource::Port { name: name.into() }
}

#[test]
fn midi_reaches_the_plugins_its_routes_play() {
    let mut rig = Rig::new();
    let piano = rig.add("test.synth", "Piano");
    let pad = rig.add("test.synth", "Pad");
    let (from, to) = all_inputs_to(piano);
    rig.engine.add_midi_route(from, to).unwrap();
    rig.engine
        .add_midi_route(port("Keys"), MidiDest::Plugin { slot: pad })
        .unwrap();
    let mut rt = rig.start();
    let input = rig.engine.midi_input();
    let keys = input.port("Keys");
    let drums = input.port("Drums");

    keys.send(&[0x90, 60, 100]);
    drums.send(&[0x99, 36, 90]);
    block(&mut rt);
    assert_eq!(rig.heard("Piano"), [[0x90, 60, 100], [0x99, 36, 90]]);
    assert_eq!(rig.heard("Pad"), [[0x90, 60, 100]]);

    // Nothing more arrives in the next block.
    block(&mut rt);
    assert!(rig.heard("Piano").is_empty());
}

#[test]
fn only_plugins_that_take_midi_can_be_played() {
    let mut rig = Rig::new();
    let fx = rig.add("test.fx", "Reverb");
    let (from, to) = all_inputs_to(fx);
    assert!(matches!(
        rig.engine.add_midi_route(from.clone(), to),
        Err(EngineError::NoMidiInput(name)) if name == "Reverb"
    ));
    assert!(matches!(
        rig.engine
            .add_midi_route(from, MidiDest::Plugin { slot: SlotId(999) }),
        Err(EngineError::NoSuchSlot(_))
    ));
    assert!(rig.engine.midi_routes().is_empty());
    assert!(!rig.engine.takes_midi(fx));
}

#[test]
fn one_keyboard_split_and_layered_across_plugins() {
    let mut rig = Rig::new();
    let bass = rig.add("test.synth", "Bass");
    let strings = rig.add("test.synth", "Strings");
    let brass = rig.add("test.synth", "Brass");

    // Below middle C: bass, an octave down.
    let id = rig
        .engine
        .add_midi_route(port("Keys"), MidiDest::Plugin { slot: bass })
        .unwrap();
    let mut route = rig.engine.midi_route(id).unwrap().clone();
    route.filter.notes = ValueRange::new(0, 59);
    route.transform.transpose = -12;
    rig.engine.update_midi_route(route).unwrap();
    // Middle C and up: strings, gently.
    let id = rig
        .engine
        .add_midi_route(port("Keys"), MidiDest::Plugin { slot: strings })
        .unwrap();
    let mut route = rig.engine.midi_route(id).unwrap().clone();
    route.filter.notes = ValueRange::new(60, 127);
    route.transform.velocities = ValueRange::new(30, 70);
    rig.engine.update_midi_route(route).unwrap();
    // Played hard, the top half brings in brass on channel 2.
    let id = rig
        .engine
        .add_midi_route(port("Keys"), MidiDest::Plugin { slot: brass })
        .unwrap();
    let mut route = rig.engine.midi_route(id).unwrap().clone();
    route.filter.notes = ValueRange::new(60, 127);
    route.filter.velocities = ValueRange::new(100, 127);
    route.transform.channel = Some(1);
    rig.engine.update_midi_route(route).unwrap();

    let mut rt = rig.start();
    let keys = rig.engine.midi_input().port("Keys");
    for msg in [[0x90, 48, 80], [0x90, 72, 64], [0x90, 74, 127]] {
        keys.send(&msg);
    }
    block(&mut rt);
    assert_eq!(rig.heard("Bass"), [[0x90, 36, 80]]);
    assert_eq!(rig.heard("Strings"), [[0x90, 72, 50], [0x90, 74, 70]]);
    assert_eq!(rig.heard("Brass"), [[0x91, 74, 127]]);

    for msg in [[0x80, 48, 0], [0x80, 72, 0], [0x80, 74, 0]] {
        keys.send(&msg);
    }
    block(&mut rt);
    assert_eq!(rig.heard("Bass"), [[0x80, 36, 0]]);
    assert_eq!(rig.heard("Strings"), [[0x80, 72, 0], [0x80, 74, 0]]);
    assert_eq!(rig.heard("Brass"), [[0x81, 74, 0]]);
}

#[test]
fn changing_a_route_never_leaves_a_note_hanging() {
    let mut rig = Rig::new();
    let piano = rig.add("test.synth", "Piano");
    let organ = rig.add("test.synth", "Organ");
    let (from, to) = all_inputs_to(piano);
    let id = rig.engine.add_midi_route(from, to).unwrap();
    let mut rt = rig.start();
    let keys = rig.engine.midi_input().port("Keys");

    // Switched off with a key and the pedal down: both let go at once.
    keys.send(&[0x90, 60, 100]);
    keys.send(&[0xB0, 64, 127]);
    block(&mut rt);
    rig.heard("Piano");
    rig.engine.set_midi_route_enabled(id, false).unwrap();
    block(&mut rt);
    assert_eq!(rig.heard("Piano"), [[0x80, 60, 0], [0xB0, 64, 0]]);
    // Off, it passes nothing, and the key coming up later adds nothing.
    keys.send(&[0x80, 60, 0]);
    keys.send(&[0x90, 62, 100]);
    block(&mut rt);
    assert!(rig.heard("Piano").is_empty());

    // Sent to another plugin with a key down: stopped on the first.
    rig.engine.set_midi_route_enabled(id, true).unwrap();
    keys.send(&[0x90, 64, 100]);
    block(&mut rt);
    assert_eq!(rig.heard("Piano"), [[0x90, 64, 100]]);
    let mut route = rig.engine.midi_route(id).unwrap().clone();
    route.to = MidiDest::Plugin { slot: organ };
    rig.engine.update_midi_route(route).unwrap();
    block(&mut rt);
    assert_eq!(rig.heard("Piano"), [[0x80, 64, 0]]);
    assert!(rig.heard("Organ").is_empty());

    // Transposed while a key is down: it stops where it started.
    keys.send(&[0x90, 65, 100]);
    block(&mut rt);
    let mut route = rig.engine.midi_route(id).unwrap().clone();
    route.transform.transpose = 7;
    rig.engine.update_midi_route(route).unwrap();
    keys.send(&[0x80, 65, 0]);
    block(&mut rt);
    assert_eq!(rig.heard("Organ"), [[0x90, 65, 100], [0x80, 65, 0]]);

    // Removed with a key down.
    keys.send(&[0x90, 67, 100]);
    block(&mut rt);
    rig.engine.remove_midi_route(id).unwrap();
    block(&mut rt);
    assert_eq!(rig.heard("Organ"), [[0x90, 74, 100], [0x80, 74, 0]]);
}

#[test]
fn a_bypassed_plugin_still_hears_the_end_of_a_note() {
    let mut rig = Rig::new();
    let piano = rig.add("test.synth", "Piano");
    let (from, to) = all_inputs_to(piano);
    rig.engine.add_midi_route(from, to).unwrap();
    let mut rt = rig.start();
    let keys = rig.engine.midi_input().port("Keys");
    keys.send(&[0x90, 60, 100]);
    block(&mut rt);
    rig.engine.set_bypass(piano, true).unwrap();
    for _ in 0..40 {
        block(&mut rt);
    }
    rig.heard("Piano");
    keys.send(&[0x80, 60, 0]);
    block(&mut rt);
    assert_eq!(rig.heard("Piano"), [[0x80, 60, 0]]);
}

#[test]
fn midi_that_drives_a_control_plays_nothing() {
    let mut rig = Rig::new();
    let piano = rig.add("test.synth", "Piano");
    let (from, to) = all_inputs_to(piano);
    rig.engine.add_midi_route(from, to).unwrap();
    let mut rt = rig.start();
    let keys = rig.engine.midi_input().port("Keys");

    keys.send(&[0x90, 36, 100]);
    block(&mut rt);
    assert_eq!(rig.heard("Piano"), [[0x90, 36, 100]]);

    // The lowest C now steps through the cue list. Held down when it was
    // learned, it is still let go on the plugin.
    rig.engine.set_mapping(
        MidiTrigger::Note {
            channel: 0,
            note: 36,
        },
        ControlTarget::NextCue,
    );
    keys.send(&[0x80, 36, 0]);
    keys.send(&[0x90, 36, 100]);
    keys.send(&[0x90, 38, 100]);
    keys.send(&[0x80, 36, 0]);
    block(&mut rt);
    assert_eq!(rig.heard("Piano"), [[0x80, 36, 0], [0x90, 38, 100]]);

    rig.engine.remove_mapping(ControlTarget::NextCue);
    keys.send(&[0x90, 36, 100]);
    block(&mut rt);
    assert_eq!(rig.heard("Piano"), [[0x90, 36, 100]]);
}

#[test]
fn every_note_can_be_stopped_at_once() {
    let mut rig = Rig::new();
    let piano = rig.add("test.synth", "Piano");
    let organ = rig.add("test.synth", "Organ");
    for slot in [piano, organ] {
        let (from, to) = all_inputs_to(slot);
        rig.engine.add_midi_route(from, to).unwrap();
    }
    // A second route into the piano: it is still told to stop only once.
    let id = rig
        .engine
        .add_midi_route(port("Pads"), MidiDest::Plugin { slot: piano })
        .unwrap();
    let mut route = rig.engine.midi_route(id).unwrap().clone();
    route.transform.channel = Some(5);
    rig.engine.update_midi_route(route).unwrap();
    let mut rt = rig.start();
    let pads = rig.engine.midi_input().port("Pads");
    pads.send(&[0x90, 60, 100]);
    block(&mut rt);
    rig.heard("Piano");
    rig.heard("Organ");

    rig.engine.stop_all_notes();
    block(&mut rt);
    let piano_heard = rig.heard("Piano");
    let stop_all: Vec<[u8; 3]> = (0..16)
        .flat_map(|ch| [[0xB0 | ch, 64, 0], [0xB0 | ch, 123, 0]])
        .collect();
    // The piano heard the note on channel 1 (all inputs) and 6 (pads).
    let mut expected = vec![[0x80, 60, 0]];
    expected.extend(stop_all.iter().copied());
    expected.push([0x85, 60, 0]);
    assert_eq!(piano_heard, expected);
    let mut expected = vec![[0x80, 60, 0]];
    expected.extend(stop_all.iter().copied());
    assert_eq!(rig.heard("Organ"), expected);

    // Nothing is left for the keys coming up.
    pads.send(&[0x80, 60, 0]);
    block(&mut rt);
    assert!(rig.heard("Piano").is_empty());
}

#[test]
fn midi_played_while_audio_is_stopped_is_dropped() {
    let mut rig = Rig::new();
    let piano = rig.add("test.synth", "Piano");
    let (from, to) = all_inputs_to(piano);
    rig.engine.add_midi_route(from, to).unwrap();
    let keys = rig.engine.midi_input().port("Keys");
    keys.send(&[0x90, 60, 100]);
    let mut rt = rig.start();
    block(&mut rt);
    assert!(rig.heard("Piano").is_empty());

    drop(rt);
    rig.engine.stop().unwrap();
    keys.send(&[0x90, 62, 100]);
    let mut rt = rig.start();
    keys.send(&[0x90, 64, 100]);
    block(&mut rt);
    assert_eq!(rig.heard("Piano"), [[0x90, 64, 100]]);
}

#[test]
fn a_route_counts_what_it_lets_through() {
    let mut rig = Rig::new();
    let piano = rig.add("test.synth", "Piano");
    let id = rig
        .engine
        .add_midi_route(port("Keys"), MidiDest::Plugin { slot: piano })
        .unwrap();
    let mut rt = rig.start();
    let input = rig.engine.midi_input();
    assert_eq!(rig.engine.midi_route_activity(id), 0);
    input.port("Other").send(&[0x90, 60, 100]);
    block(&mut rt);
    assert_eq!(rig.engine.midi_route_activity(id), 0);
    input.port("Keys").send(&[0x90, 60, 100]);
    input.port("Keys").send(&[0x80, 60, 0]);
    block(&mut rt);
    assert_eq!(rig.engine.midi_route_activity(id), 2);
}

#[test]
fn routes_are_saved_and_follow_their_plugins() {
    let mut rig = Rig::new();
    let piano = rig.add("test.synth", "Piano");
    let id = rig
        .engine
        .add_midi_route(port("Keys"), MidiDest::Plugin { slot: piano })
        .unwrap();
    let mut route = rig.engine.midi_route(id).unwrap().clone();
    route.filter.notes = ValueRange::new(0, 59);
    route.transform.transpose = 12;
    route.enabled = false;
    rig.engine.update_midi_route(route.clone()).unwrap();

    let session = rig.engine.to_session();
    let json = session.to_json().unwrap();
    assert!(json.contains("\"midi_routes\""));
    let loaded = Session::from_json(&json).unwrap();
    assert_eq!(loaded.midi_routes, [route.clone()]);
    let mut other = Rig::new();
    assert!(other.engine.load_session(loaded).is_empty());
    assert_eq!(other.engine.midi_routes(), [route.clone()]);
    // Ids go on from the largest in the file.
    let organ = other.add("test.synth", "Organ");
    assert!(organ.0 > id.0);

    // A session without routes does not mention them.
    let empty = Rig::new().engine.to_session().to_json().unwrap();
    assert!(!empty.contains("midi_routes"));

    // A route to a plugin that is gone, or does not take MIDI, is dropped
    // with a warning.
    let mut session = rig.engine.to_session();
    session.midi_routes[0].to = MidiDest::Plugin { slot: SlotId(4242) };
    let mut other = Rig::new();
    let warnings = other.engine.load_session(session);
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert!(other.engine.midi_routes().is_empty());

    // Duplicating the chain duplicates its routes, to the copies.
    rig.engine.set_midi_route_enabled(id, true).unwrap();
    let (copy, _) = rig.engine.duplicate_chain(rig.chain).unwrap();
    assert_eq!(rig.engine.midi_routes().len(), 2);
    let copied = &rig.engine.midi_routes()[1];
    let copy_slot = rig.engine.chain(copy).unwrap().slots()[0].id();
    assert_eq!(copied.to, MidiDest::Plugin { slot: copy_slot });
    assert_ne!(copied.id, id);
    assert_eq!(copied.filter, route.filter);

    // Moving a plugin to another chain keeps its routes; removing it, or
    // its chain, removes them.
    let other_chain = rig.engine.add_chain("Other", 2);
    rig.engine.move_plugin(piano, other_chain, 0).unwrap();
    assert_eq!(rig.engine.midi_routes().len(), 2);
    let mut rt = rig.start();
    rig.engine.midi_input().port("Keys").send(&[0x90, 40, 100]);
    block(&mut rt);
    // The piano, moved, and its copy (also called Piano) both play.
    assert_eq!(rig.heard("Piano"), [[0x90, 52, 100], [0x90, 52, 100]]);
    rig.engine.remove_plugin(piano).unwrap();
    assert_eq!(rig.engine.midi_routes().len(), 1);
    rig.engine.remove_chain(copy).unwrap();
    assert!(rig.engine.midi_routes().is_empty());
}

#[test]
fn routes_can_be_reordered_and_a_bad_id_is_refused() {
    let mut rig = Rig::new();
    let piano = rig.add("test.synth", "Piano");
    let a = rig
        .engine
        .add_midi_route(port("A"), MidiDest::Plugin { slot: piano })
        .unwrap();
    let b = rig
        .engine
        .add_midi_route(port("B"), MidiDest::Plugin { slot: piano })
        .unwrap();
    rig.engine.move_midi_route(b, 0).unwrap();
    let order: Vec<_> = rig.engine.midi_routes().iter().map(|r| r.id).collect();
    assert_eq!(order, [b, a]);
    rig.engine.remove_midi_route(a).unwrap();
    assert!(matches!(
        rig.engine.remove_midi_route(a),
        Err(EngineError::NoSuchMidiRoute(_))
    ));
    assert!(rig.engine.set_midi_route_enabled(a, false).is_err());
}

#[test]
fn a_keyboard_plays_the_test_synth_out_of_the_speakers() {
    use olh_core::builtin::{self, BuiltinLoader};
    let mut engine = Engine::new(Box::new(BuiltinLoader));
    let keys = engine.add_chain("Keys", 2);
    engine.set_chain_output(keys, Some(0)).unwrap();
    let synth = engine
        .add_plugin(keys, None, &builtin::descriptor("synth").unwrap())
        .unwrap();
    assert!(engine.takes_midi(synth));
    let (from, to) = all_inputs_to(synth);
    engine.add_midi_route(from, to).unwrap();
    let mut rt = engine
        .start(AudioConfig {
            sample_rate: 48_000.0,
            max_block: BLOCK,
            inputs: 2,
            outputs: 2,
        })
        .unwrap();
    let peak = |rt: &mut RtProcessor, blocks: usize| {
        let mut peak = 0.0_f32;
        for _ in 0..blocks {
            block(rt);
            for ch in 0..2 {
                peak = rt
                    .output()
                    .channel(ch)
                    .iter()
                    .fold(peak, |p, s| p.max(s.abs()));
            }
        }
        peak
    };
    assert_eq!(peak(&mut rt, 4), 0.0);
    let keyboard = engine.midi_input().port("Keyboard");
    keyboard.send(&[0x90, 60, 127]);
    assert!(peak(&mut rt, 20) > 0.1);
    keyboard.send(&[0x80, 60, 0]);
    // Let go, it is gone within a second.
    peak(&mut rt, 750);
    assert!(peak(&mut rt, 4) < 1e-3);
}

#[test]
fn midi_mute_starts_nothing_new_and_lets_held_notes_ring() {
    let mut rig = Rig::new();
    let piano = rig.add("test.synth", "Piano");
    let (from, to) = all_inputs_to(piano);
    rig.engine.add_midi_route(from, to).unwrap();
    let mut rt = rig.start();
    let keys = rig.engine.midi_input().port("Keys");

    keys.send(&[0x90, 60, 100]);
    keys.send(&[0xB0, 64, 127]);
    block(&mut rt);
    rig.heard("Piano");

    // Muted with a key and the pedal down: nothing is cut off...
    rig.engine.set_slot_midi_mute(piano, true).unwrap();
    assert!(rig.engine.midi_muted(piano));
    block(&mut rt);
    assert!(rig.heard("Piano").is_empty());
    // ...nothing new starts, and letting go still lets go.
    keys.send(&[0x90, 62, 100]);
    keys.send(&[0xB0, 1, 50]);
    keys.send(&[0x80, 62, 0]);
    keys.send(&[0x80, 60, 0]);
    keys.send(&[0xB0, 64, 0]);
    block(&mut rt);
    assert_eq!(rig.heard("Piano"), [[0x80, 60, 0], [0xB0, 64, 0]]);

    // The chain's MIDI mute does the same for all its plugins.
    rig.engine.set_slot_midi_mute(piano, false).unwrap();
    rig.engine.set_chain_midi_mute(rig.chain, true).unwrap();
    assert!(rig.engine.midi_muted(piano));
    keys.send(&[0x90, 64, 100]);
    block(&mut rt);
    assert!(rig.heard("Piano").is_empty());
    rig.engine.set_chain_midi_mute(rig.chain, false).unwrap();
    keys.send(&[0x90, 64, 100]);
    block(&mut rt);
    assert_eq!(rig.heard("Piano"), [[0x90, 64, 100]]);

    // Both are saved, recalled by snapshots and assignable to controls.
    rig.engine.set_slot_midi_mute(piano, true).unwrap();
    let muted = rig.engine.capture_snapshot("Muted");
    rig.engine.set_slot_midi_mute(piano, false).unwrap();
    rig.engine.recall_snapshot(muted).unwrap();
    assert!(rig.engine.slot(piano).unwrap().midi_mute());
    let session = rig.engine.to_session();
    assert!(session.chains[0].slots[0].midi_mute);
    let mut other = Rig::new();
    other.engine.load_session(session);
    assert!(other.engine.midi_muted(piano));

    rig.engine.set_mapping(
        MidiTrigger::Cc {
            channel: 0,
            controller: 80,
        },
        ControlTarget::SlotMidiMute { slot: piano },
    );
    rig.engine.handle_midi(&[0xB0, 80, 0]);
    assert!(!rig.engine.slot(piano).unwrap().midi_mute());
    rig.engine.set_mapping(
        MidiTrigger::Note {
            channel: 0,
            note: 20,
        },
        ControlTarget::ChainMidiMute { chain: rig.chain },
    );
    rig.engine.handle_midi(&[0x90, 20, 100]);
    assert!(rig.engine.chain(rig.chain).unwrap().midi_mute());
}

fn out_port(name: &str) -> MidiDest {
    MidiDest::Port { name: name.into() }
}

/// What the routes sent to the output ports, by port.
fn sent(engine: &Engine) -> Vec<(String, Vec<u8>)> {
    let mut out = Vec::new();
    engine
        .midi_output()
        .drain(|port, msg| out.push((port.to_string(), msg.to_vec())));
    out
}

#[test]
fn routes_send_to_midi_outputs_filtered_and_changed() {
    let mut rig = Rig::new();
    // MIDI thru from the keyboard to a hardware synth, an octave up, on
    // channel 3.
    let id = rig
        .engine
        .add_midi_route(port("Keys"), out_port("Synth"))
        .unwrap();
    let mut route = rig.engine.midi_route(id).unwrap().clone();
    route.transform.transpose = 12;
    route.transform.channel = Some(2);
    rig.engine.update_midi_route(route).unwrap();
    let mut rt = rig.start();
    let keys = rig.engine.midi_input().port("Keys");
    keys.send(&[0x90, 60, 100]);
    keys.send(&[0xC0, 5]);
    block(&mut rt);
    assert_eq!(
        sent(&rig.engine),
        [
            ("Synth".to_string(), vec![0x92, 72, 100]),
            ("Synth".to_string(), vec![0xC2, 5]),
        ]
    );
    assert_eq!(rig.engine.midi_route_activity(id), 2);

    // Removed with the key down: the synth is told to stop the note.
    rig.engine.remove_midi_route(id).unwrap();
    block(&mut rt);
    assert_eq!(
        sent(&rig.engine),
        [("Synth".to_string(), vec![0x82, 72, 0])]
    );

    // Stop all notes reaches outputs too.
    rig.engine
        .add_midi_route(port("Keys"), out_port("Synth"))
        .unwrap();
    block(&mut rt);
    rig.engine.stop_all_notes();
    block(&mut rt);
    let stopped = sent(&rig.engine);
    assert_eq!(stopped.len(), 32);
    assert!(stopped.contains(&("Synth".to_string(), vec![0xB5, 123, 0])));

    // Nothing is queued while audio is stopped.
    drop(rt);
    rig.engine.stop().unwrap();
    assert!(sent(&rig.engine).is_empty());
}

#[test]
fn midi_never_goes_round_in_a_loop() {
    let mut rig = Rig::new();
    // An input routed to the output of the same name is refused...
    assert!(matches!(
        rig.engine
            .add_midi_route(port("IAC Bus 1"), out_port("IAC Bus 1")),
        Err(EngineError::InvalidRoute(_))
    ));
    assert!(rig
        .engine
        .add_midi_route(port("Keys"), out_port(""))
        .is_err());
    // ...and every input to an output takes nothing from the input of the
    // same name, which would bring it back.
    rig.engine
        .add_midi_route(MidiSource::AllInputs, out_port("IAC Bus 1"))
        .unwrap();
    let mut rt = rig.start();
    let input = rig.engine.midi_input();
    input.port("IAC Bus 1").send(&[0x90, 60, 100]);
    input.port("Keys").send(&[0x90, 62, 100]);
    block(&mut rt);
    assert_eq!(
        sent(&rig.engine),
        [("IAC Bus 1".to_string(), vec![0x90, 62, 100])]
    );
}

#[test]
fn midi_from_a_plugin_plays_other_plugins_and_outputs() {
    let mut rig = Rig::new();
    let echo = rig.add("test.echo", "Echo");
    let piano = rig.add("test.synth", "Piano");
    let synth = rig.add("test.synth", "Synth");
    assert!(rig.engine.produces_midi(echo));
    assert!(!rig.engine.produces_midi(piano));
    rig.engine
        .add_midi_route(port("Keys"), MidiDest::Plugin { slot: echo })
        .unwrap();
    let from_echo = MidiSource::Plugin { slot: echo };
    let id = rig
        .engine
        .add_midi_route(from_echo.clone(), MidiDest::Plugin { slot: piano })
        .unwrap();
    rig.engine
        .add_midi_route(from_echo.clone(), out_port("Hardware"))
        .unwrap();
    let mut rt = rig.start();
    let keys = rig.engine.midi_input().port("Keys");

    keys.send(&[0x90, 60, 100]);
    block(&mut rt);
    assert_eq!(rig.heard("Echo"), [[0x90, 60, 100]]);
    // What the echo sent arrives in the next block.
    assert!(rig.heard("Piano").is_empty());
    assert_eq!(
        sent(&rig.engine),
        [("Hardware".to_string(), vec![0x90, 67, 100])]
    );
    block(&mut rt);
    assert_eq!(rig.heard("Piano"), [[0x90, 67, 100]]);
    assert_eq!(rig.engine.midi_route_activity(id), 1);

    // Plugins that send no MIDI cannot be a source.
    assert!(rig
        .engine
        .add_midi_route(
            MidiSource::Plugin { slot: piano },
            MidiDest::Plugin { slot: synth }
        )
        .is_err());
    // MIDI never comes back to the plugin that sent it.
    assert!(rig
        .engine
        .add_midi_route(from_echo.clone(), MidiDest::Plugin { slot: echo })
        .is_err());
    let echo2 = rig.add("test.echo", "Echo 2");
    rig.engine
        .add_midi_route(from_echo, MidiDest::Plugin { slot: echo2 })
        .unwrap();
    assert!(rig
        .engine
        .add_midi_route(
            MidiSource::Plugin { slot: echo2 },
            MidiDest::Plugin { slot: echo }
        )
        .is_err());

    // Routes from a plugin go with it.
    rig.engine.remove_plugin(echo).unwrap();
    assert!(rig
        .engine
        .midi_routes()
        .iter()
        .all(|r| r.from.slot() != Some(echo) && r.to.slot() != Some(echo)));
}

#[test]
fn snapshots_recall_the_midi_routes() {
    let mut rig = Rig::new();
    let piano = rig.add("test.synth", "Piano");
    let organ = rig.add("test.synth", "Organ");
    let to_piano = rig
        .engine
        .add_midi_route(port("Keys"), MidiDest::Plugin { slot: piano })
        .unwrap();
    let to_organ = rig
        .engine
        .add_midi_route(port("Keys"), MidiDest::Plugin { slot: organ })
        .unwrap();
    // Song 1: the piano. Song 2: the organ, an octave down.
    rig.engine.set_midi_route_enabled(to_organ, false).unwrap();
    let song1 = rig.engine.capture_snapshot("Song 1");
    rig.engine.set_midi_route_enabled(to_piano, false).unwrap();
    let mut route = rig.engine.midi_route(to_organ).unwrap().clone();
    route.enabled = true;
    route.transform.transpose = -12;
    rig.engine.update_midi_route(route).unwrap();
    let song2 = rig.engine.capture_snapshot("Song 2");

    let mut rt = rig.start();
    let keys = rig.engine.midi_input().port("Keys");
    rig.engine.recall_snapshot(song1).unwrap();
    keys.send(&[0x90, 60, 100]);
    keys.send(&[0x80, 60, 0]);
    block(&mut rt);
    assert_eq!(rig.heard("Piano"), [[0x90, 60, 100], [0x80, 60, 0]]);
    assert!(rig.heard("Organ").is_empty());

    rig.engine.recall_snapshot(song2).unwrap();
    keys.send(&[0x90, 60, 100]);
    block(&mut rt);
    assert!(rig.heard("Piano").is_empty());
    assert_eq!(rig.heard("Organ"), [[0x90, 48, 100]]);

    // A route to a snapshot-safe plugin is left alone.
    rig.engine.set_slot_snapshot_safe(organ, true).unwrap();
    rig.engine.recall_snapshot(song1).unwrap();
    assert!(rig.engine.midi_route(to_organ).unwrap().enabled);
    assert!(rig.engine.midi_route(to_piano).unwrap().enabled);
    // Routes made after a snapshot, or removed since, are no trouble.
    rig.engine.remove_midi_route(to_piano).unwrap();
    rig.engine.recall_snapshot(song2).unwrap();
    assert!(rig.engine.midi_route(to_piano).is_none());
}

#[test]
fn midi_devices_can_be_named_and_replaced() {
    let mut rig = Rig::new();
    let piano = rig.add("test.synth", "Piano");
    let id = rig
        .engine
        .add_midi_route(port("Keystation 49 MK3"), MidiDest::Plugin { slot: piano })
        .unwrap();
    rig.engine
        .add_midi_route(port("Pads"), out_port("Keystation 49 MK3"))
        .unwrap();
    rig.engine
        .set_midi_port_label("Keystation 49 MK3", " Keys ");
    assert_eq!(rig.engine.midi_port_label("Keystation 49 MK3"), "Keys");
    assert_eq!(rig.engine.midi_port_label("Pads"), "Pads");
    let session = rig.engine.to_session();
    assert_eq!(session.midi_port_labels["Keystation 49 MK3"], "Keys");

    // The keyboard broke; the spare is called something else.
    assert_eq!(rig.engine.move_midi_port("Keystation 49 MK3", "Spare"), 2);
    assert_eq!(
        rig.engine.midi_route(id).unwrap().from,
        MidiSource::Port {
            name: "Spare".into()
        }
    );
    assert_eq!(rig.engine.midi_port_label("Spare"), "Keys");
    // A route that would then loop stays where it was.
    assert_eq!(rig.engine.move_midi_port("Pads", "Spare"), 0);

    rig.engine.set_midi_port_label("Spare", "");
    assert_eq!(rig.engine.midi_port_label("Spare"), "Spare");
    let mut other = Rig::new();
    other.engine.load_session(session);
    assert_eq!(other.engine.midi_port_label("Keystation 49 MK3"), "Keys");
}
