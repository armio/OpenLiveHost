//! Hardware controllers: controls learned from the hardware, maps of what
//! they drive, transforms, feedback, Quick Assign, Touch'n turn, and maps
//! switched by snapshots and cues.

use olh_core::builtin::{self, gain, BuiltinLoader};
use olh_core::controllers::{
    ControlKind, ControlSource, ControllerKind, Relative, Transform, CONTROLLER_EXTENSION,
};
use olh_core::midi::ControlTarget;
use olh_core::osc::{OscArg, OscMessage};
use olh_core::session::{ControlId, ControllerId, ControllerMapId};
use olh_core::{ChainId, Cue, CueAction, CueId, Engine, EngineEvent, Session, SlotId};

struct Rig {
    engine: Engine,
    chain: ChainId,
    controller: ControllerId,
    map: ControllerMapId,
}

impl Rig {
    fn new() -> Self {
        let mut engine = Engine::new(Box::new(BuiltinLoader));
        let chain = engine.add_chain("Vox", 1);
        let controller = engine.add_controller(
            "Faders",
            ControllerKind::Midi {
                input: Some("Faders".into()),
                output: Some("Faders".into()),
            },
        );
        let map = engine.add_controller_map("Song 1");
        Self {
            engine,
            chain,
            controller,
            map,
        }
    }

    /// A control learned from a message.
    fn control(&mut self, kind: ControlKind, message: &[u8]) -> ControlId {
        let id = self.engine.add_control(self.controller, kind).unwrap();
        self.engine.learn_control(Some(id));
        self.engine.handle_midi_from("Faders", message);
        id
    }

    fn assign(&mut self, control: ControlId, target: ControlTarget) {
        self.engine
            .assign_control(self.map, control, target)
            .unwrap();
    }

    fn gain(&self) -> f32 {
        self.engine.chain(self.chain).unwrap().output_gain_db()
    }

    fn sent(&self) -> Vec<Vec<u8>> {
        let mut out = Vec::new();
        self.engine.midi_output().drain(|port, bytes| {
            assert_eq!(port, "Faders");
            out.push(bytes.to_vec());
        });
        out
    }
}

#[test]
fn a_learned_fader_drives_a_gain_through_its_transforms() {
    let mut rig = Rig::new();
    let fader = rig.control(ControlKind::Fader, &[0xB0, 7, 0]);
    let source = rig.engine.control(fader).unwrap().1.source.clone();
    assert_eq!(
        source,
        Some(ControlSource::Cc {
            channel: 0,
            controller: 7
        })
    );
    let output = ControlTarget::ChainOutputGain { chain: rig.chain };
    rig.assign(fader, output);
    rig.engine.handle_midi_from("Faders", &[0xB0, 7, 127]);
    assert_eq!(rig.gain(), olh_core::util::position_to_gain_db(1.0));
    // Kept to the bottom half of the gain's travel in this map.
    rig.engine
        .update_assignment(
            rig.map,
            0,
            olh_core::controllers::Assignment {
                control: fader,
                target: output,
                transform: Transform {
                    output_max: 0.5,
                    ..Transform::default()
                },
            },
        )
        .unwrap();
    rig.engine.handle_midi_from("Faders", &[0xB0, 7, 127]);
    assert_eq!(rig.gain(), olh_core::util::position_to_gain_db(0.5));
    // Another port's messages are not this controller's.
    rig.engine.handle_midi_from("Keys", &[0xB0, 7, 0]);
    assert_eq!(rig.gain(), olh_core::util::position_to_gain_db(0.5));
}

#[test]
fn buttons_switch_momentarily_or_toggle_and_fire_actions_once() {
    let mut rig = Rig::new();
    let button = rig.control(ControlKind::Button, &[0x90, 36, 127]);
    let mute = ControlTarget::ChainMute { chain: rig.chain };
    rig.assign(button, mute);
    let muted = |rig: &Rig| rig.engine.chain(rig.chain).unwrap().mute();
    rig.engine.handle_midi_from("Faders", &[0x90, 36, 127]);
    assert!(muted(&rig));
    rig.engine.handle_midi_from("Faders", &[0x80, 36, 0]);
    assert!(!muted(&rig));

    // As a toggle: each press switches it, releases do nothing.
    let mut control = rig.engine.controller(rig.controller).unwrap().clone();
    control.controls[0].transform.toggle = true;
    rig.engine.update_controller(control).unwrap();
    for (bytes, expect) in [
        ([0x90, 36, 127], true),
        ([0x80, 36, 0], true),
        ([0x90, 36, 127], false),
        ([0x80, 36, 0], false),
    ] {
        rig.engine.handle_midi_from("Faders", &bytes);
        assert_eq!(muted(&rig), expect);
    }

    // An action fires on the press only.
    let next = rig.control(ControlKind::Button, &[0x90, 37, 127]);
    rig.assign(next, ControlTarget::NextSnapshot);
    let first = rig.engine.capture_snapshot("One");
    let second = rig.engine.capture_snapshot("Two");
    rig.engine.handle_midi_from("Faders", &[0x90, 37, 127]);
    assert_eq!(rig.engine.last_recalled_snapshot(), Some(first));
    rig.engine.handle_midi_from("Faders", &[0x80, 37, 0]);
    assert_eq!(rig.engine.last_recalled_snapshot(), Some(first));
    rig.engine.handle_midi_from("Faders", &[0x90, 37, 127]);
    assert_eq!(rig.engine.last_recalled_snapshot(), Some(second));
}

fn trim(engine: &mut Engine, chain: ChainId) -> SlotId {
    engine
        .add_plugin(chain, None, &builtin::descriptor("gain").unwrap())
        .unwrap()
}

#[test]
fn a_relative_encoder_moves_a_parameter_from_where_it_is() {
    let mut rig = Rig::new();
    let slot = trim(&mut rig.engine, rig.chain);
    let knob = rig.control(ControlKind::Knob, &[0xB0, 16, 1]);
    let mut controller = rig.engine.controller(rig.controller).unwrap().clone();
    controller.controls[0].transform.relative = Some(Relative::SignedBit);
    rig.engine.update_controller(controller).unwrap();
    rig.assign(
        knob,
        ControlTarget::Param {
            slot,
            param: gain::GAIN,
        },
    );
    rig.engine.idle();
    let before = rig.engine.param_value(slot, gain::GAIN).unwrap();
    // Five steps up, then two down.
    rig.engine.handle_midi_from("Faders", &[0xB0, 16, 5]);
    rig.engine.idle();
    rig.engine.handle_midi_from("Faders", &[0xB0, 16, 66]);
    let after = rig.engine.param_value(slot, gain::GAIN).unwrap();
    assert!((after - (before + 0.03)).abs() < 1e-4, "{before} → {after}");
}

#[test]
fn the_hardware_is_shown_where_things_are() {
    let mut rig = Rig::new();
    let fader = rig.control(ControlKind::Fader, &[0xB0, 7, 0]);
    let button = rig.control(ControlKind::Button, &[0x90, 36, 127]);
    rig.assign(fader, ControlTarget::ChainOutputGain { chain: rig.chain });
    rig.assign(button, ControlTarget::ChainMute { chain: rig.chain });
    rig.sent();
    rig.engine.idle();
    let first = rig.sent();
    assert!(first.contains(&vec![0x90, 36, 0]), "{first:?}");
    assert!(first.iter().any(|m| m[0] == 0xB0 && m[1] == 7), "{first:?}");
    // Nothing changed, nothing sent.
    rig.engine.idle();
    assert!(rig.sent().is_empty());
    // Muted from the screen: the button lights.
    rig.engine.set_chain_mute(rig.chain, true).unwrap();
    rig.engine.idle();
    assert_eq!(rig.sent(), vec![vec![0x90, 36, 127]]);
    // Moved from the hardware: not sent back to it.
    rig.engine.handle_midi_from("Faders", &[0xB0, 7, 100]);
    rig.engine.idle();
    assert!(rig.sent().is_empty());
}

#[test]
fn snapshots_and_cues_switch_maps() {
    let mut rig = Rig::new();
    let fader = rig.control(ControlKind::Fader, &[0xB0, 7, 0]);
    let slot = trim(&mut rig.engine, rig.chain);
    rig.assign(fader, ControlTarget::ChainOutputGain { chain: rig.chain });
    let song_2 = rig.engine.add_controller_map("Song 2");
    rig.engine
        .assign_control(
            song_2,
            fader,
            ControlTarget::Param {
                slot,
                param: gain::GAIN,
            },
        )
        .unwrap();
    let first = rig.engine.capture_snapshot("Song 1");
    rig.engine.activate_controller_map(Some(song_2));
    let second = rig.engine.capture_snapshot("Song 2");

    rig.engine.recall_snapshot(first).unwrap();
    assert_eq!(rig.engine.active_controller_map(), Some(rig.map));
    rig.engine.recall_snapshot(second).unwrap();
    assert_eq!(rig.engine.active_controller_map(), Some(song_2));

    let list = rig.engine.add_cue_list("Show");
    rig.engine
        .add_cue(
            list,
            None,
            None,
            Cue::new(
                CueId(0),
                "",
                CueAction::ControllerMap { map: Some(rig.map) },
            ),
        )
        .unwrap();
    rig.engine.go().unwrap();
    assert_eq!(rig.engine.active_controller_map(), Some(rig.map));

    // A map removed: nothing chooses it any more.
    rig.engine.remove_controller_map(rig.map);
    assert_eq!(rig.engine.active_controller_map(), None);
    assert_eq!(rig.engine.snapshot(first).unwrap().controller_map, None);
}

#[test]
fn quick_assign_links_a_control_and_a_parameter_moved_together() {
    let mut rig = Rig::new();
    let slot = trim(&mut rig.engine, rig.chain);
    let knob = rig.control(ControlKind::Knob, &[0xB0, 20, 0]);
    rig.engine.set_quick_assign(true);
    rig.engine.handle_midi_from("Faders", &[0xB0, 20, 64]);
    rig.engine.param_touched(slot, gain::GAIN);
    let map = &rig.engine.controller_maps()[0];
    assert_eq!(map.assignments.len(), 1);
    assert_eq!(
        map.assignments[0].target,
        ControlTarget::Param {
            slot,
            param: gain::GAIN
        }
    );
    assert!(rig
        .engine
        .idle()
        .iter()
        .any(|e| matches!(e, EngineEvent::QuickAssigned { control, .. } if *control == knob)));
}

#[test]
fn touch_and_turn_follows_the_parameter_clicked_last() {
    let mut rig = Rig::new();
    let slot = trim(&mut rig.engine, rig.chain);
    let knob = rig.control(ControlKind::Knob, &[0xB0, 21, 0]);
    rig.engine.set_touch_and_turn(Some(knob));
    rig.engine.param_touched(slot, gain::GAIN);
    rig.engine.handle_midi_from("Faders", &[0xB0, 21, 127]);
    assert_eq!(rig.engine.param_value(slot, gain::GAIN), Some(1.0));
    rig.engine.param_touched(slot, gain::INVERT);
    rig.engine.handle_midi_from("Faders", &[0xB0, 21, 0]);
    assert_eq!(rig.engine.param_value(slot, gain::INVERT), Some(0.0));
    assert_eq!(rig.engine.param_value(slot, gain::GAIN), Some(1.0));
}

#[test]
fn a_mapping_is_copied_to_every_plugin_of_the_same_kind() {
    let mut rig = Rig::new();
    let a = trim(&mut rig.engine, rig.chain);
    let other = rig.engine.add_chain("Keys", 1);
    let b = trim(&mut rig.engine, other);
    rig.engine
        .add_plugin(other, None, &builtin::descriptor("delay").unwrap())
        .unwrap();
    let knob = rig.control(ControlKind::Knob, &[0xB0, 22, 0]);
    rig.assign(
        knob,
        ControlTarget::Param {
            slot: a,
            param: gain::GAIN,
        },
    );
    assert_eq!(
        rig.engine.copy_assignment_to_same_kind(rig.map, 0).unwrap(),
        1
    );
    rig.engine.handle_midi_from("Faders", &[0xB0, 22, 127]);
    assert_eq!(rig.engine.param_value(b, gain::GAIN), Some(1.0));
}

#[test]
fn osc_controls_move_and_are_shown_back() {
    let mut engine = Engine::new(Box::new(BuiltinLoader));
    let chain = engine.add_chain("Vox", 1);
    let tablet = engine.add_controller(
        "Tablet",
        ControllerKind::Osc {
            host: "10.0.0.5".into(),
            port: 9000,
        },
    );
    let map = engine.add_controller_map("Map");
    let fader = engine.add_control(tablet, ControlKind::Fader).unwrap();
    engine.learn_control(Some(fader));
    assert!(engine.handle_osc_control(&OscMessage::new("/1/fader1", vec![OscArg::Float(0.0)])));
    engine
        .assign_control(map, fader, ControlTarget::ChainOutputGain { chain })
        .unwrap();
    assert!(engine.handle_osc_control(&OscMessage::new("/1/fader1", vec![OscArg::Float(0.5)])));
    assert_eq!(
        engine.chain(chain).unwrap().output_gain_db(),
        olh_core::util::position_to_gain_db(0.5)
    );
    // Something else is not a control's.
    assert!(!engine.handle_osc_control(&OscMessage::new("/Init", vec![])));
    // Changed from the screen: the tablet is told.
    engine.set_chain_output_gain_db(chain, -20.0).unwrap();
    engine.idle();
    let out = engine.take_osc_out();
    assert!(out
        .iter()
        .any(|(to, m)| to.host == "10.0.0.5" && to.port == 9000 && m.address == "/1/fader1"));
}

/// A tablet script that divides by zero sends NaN: it must not throw a
/// chain to full gain (or unmute it).
#[test]
fn a_nan_from_an_osc_fader_is_ignored() {
    let mut engine = Engine::new(Box::new(BuiltinLoader));
    let chain = engine.add_chain("Vox", 1);
    let tablet = engine.add_controller(
        "Tablet",
        ControllerKind::Osc {
            host: String::new(),
            port: 0,
        },
    );
    let map = engine.add_controller_map("Map");
    let fader = engine.add_control(tablet, ControlKind::Fader).unwrap();
    engine.learn_control(Some(fader));
    engine.handle_osc_control(&OscMessage::new("/1/fader1", vec![OscArg::Float(0.2)]));
    engine
        .assign_control(map, fader, ControlTarget::ChainOutputGain { chain })
        .unwrap();
    engine.handle_osc_control(&OscMessage::new("/1/fader1", vec![OscArg::Float(0.2)]));
    let before = engine.chain(chain).unwrap().output_gain_db();
    for bad in [
        OscArg::Float(f32::NAN),
        OscArg::Float(f32::INFINITY),
        OscArg::Double(f64::NAN),
    ] {
        engine.handle_osc_control(&OscMessage::new("/1/fader1", vec![bad]));
        assert_eq!(engine.chain(chain).unwrap().output_gain_db(), before);
    }
    // And the gain law itself never turns NaN into full gain.
    assert_eq!(
        olh_core::util::position_to_gain_db(f32::NAN),
        olh_core::util::GAIN_MIN_DB
    );
}

#[test]
fn a_mackie_surface_shows_what_its_faders_drive() {
    let mut engine = Engine::new(Box::new(BuiltinLoader));
    let chain = engine.add_chain("Lead", 1);
    let surface = engine.add_controller(
        "X-Touch",
        ControllerKind::Mcu {
            input: None,
            output: Some("X-Touch".into()),
        },
    );
    let map = engine.add_controller_map("Map");
    let fader = engine
        .controller(surface)
        .unwrap()
        .controls
        .iter()
        .find(|c| c.name == "Fader 1")
        .unwrap()
        .id;
    engine
        .assign_control(map, fader, ControlTarget::ChainOutputGain { chain })
        .unwrap();
    // Its fader moves the gain from any input.
    engine.handle_midi_from("", &[0xE0, 0x7F, 0x7F]);
    assert_eq!(
        engine.chain(chain).unwrap().output_gain_db(),
        olh_core::util::position_to_gain_db(1.0)
    );
    engine.idle();
    let mut strips = Vec::new();
    engine.midi_output().drain(|_, bytes| {
        if bytes[0] == 0xF0 {
            strips.push(bytes.to_vec());
        }
    });
    assert_eq!(strips.len(), 1);
    assert_eq!(&strips[0][7..14], b"Lead   ");
}

#[test]
fn controllers_and_maps_are_saved_and_shared() {
    let mut rig = Rig::new();
    let fader = rig.control(ControlKind::Fader, &[0xB0, 7, 0]);
    rig.assign(fader, ControlTarget::ChainOutputGain { chain: rig.chain });
    rig.engine.set_touch_and_turn(Some(fader));
    let session = Session::from_json(&rig.engine.to_session().to_json().unwrap()).unwrap();
    assert_eq!(session.controllers.len(), 1);
    assert_eq!(session.controller_maps[0].assignments.len(), 1);
    assert_eq!(session.active_controller_map, Some(rig.map));
    assert_eq!(session.touch_and_turn, Some(fader));
    let mut other = Engine::new(Box::new(BuiltinLoader));
    other.load_session(session);
    other.handle_midi_from("Faders", &[0xB0, 7, 0]);
    assert_eq!(
        other.chain(rig.chain).unwrap().output_gain_db(),
        olh_core::util::position_to_gain_db(0.0)
    );

    // A controller in a file comes into another session with ids of its
    // own.
    let json = rig
        .engine
        .controller(rig.controller)
        .unwrap()
        .to_json()
        .unwrap();
    let mut third = Engine::new(Box::new(BuiltinLoader));
    third.add_chain("x", 1);
    let imported =
        third.import_controller(olh_core::controllers::Controller::from_json(&json).unwrap());
    assert_eq!(third.controller(imported).unwrap().controls.len(), 1);
    assert_eq!(CONTROLLER_EXTENSION, "olhcontroller");
}

/// Replacing a plugin with another kind (a reverb missing on this laptop,
/// swapped for a delay): a fader mapped to the old one's parameter must not
/// start moving whatever the new one has at that number.
#[test]
fn replacing_a_plugin_forgets_controls_of_its_parameters() {
    let mut rig = Rig::new();
    let slot = rig
        .engine
        .add_plugin(
            rig.chain,
            None,
            &olh_core::builtin::descriptor("gain").unwrap(),
        )
        .unwrap();
    let fader = rig.control(ControlKind::Fader, &[0xB0, 20, 0]);
    rig.assign(fader, ControlTarget::Param { slot, param: 0 });
    rig.engine.set_touch_and_turn(Some(fader));
    rig.engine.param_touched(slot, 0);
    rig.engine
        .replace_plugin(slot, &olh_core::builtin::descriptor("delay").unwrap())
        .unwrap();
    let map = rig
        .engine
        .controller_maps()
        .iter()
        .find(|m| m.id == rig.map)
        .unwrap();
    assert!(
        map.assignments
            .iter()
            .all(|a| !matches!(a.target, ControlTarget::Param { slot: s, .. } if s == slot)),
        "the map still drives the replaced plugin: {:?}",
        map.assignments
    );
    // Nor does Touch'n turn reach into it.
    let before = rig.engine.param_value(slot, 0).unwrap();
    rig.engine.handle_midi_from("Faders", &[0xB0, 20, 127]);
    assert_eq!(rig.engine.param_value(slot, 0).unwrap(), before);
}

/// A show with three cues, and how many GOs got through.
fn cue_rig() -> (Rig, impl Fn(&Engine) -> usize) {
    let mut rig = Rig::new();
    let list = rig.engine.add_cue_list("Show");
    for name in ["1", "2", "3", "4", "5", "6"] {
        rig.engine
            .add_cue(
                list,
                None,
                None,
                olh_core::Cue::new(olh_core::CueId(0), name, olh_core::CueAction::Note),
            )
            .unwrap();
    }
    let fired = move |engine: &Engine| {
        engine
            .last_fired_cue(list)
            .and_then(|id| engine.cue(id))
            .map_or(0, |(_, cue)| cue.name.parse::<usize>().unwrap())
    };
    (rig, fired)
}

/// An expression pedal (or a fader) learned to GO fires once per press,
/// not once for every value it sweeps through above the middle.
#[test]
fn a_continuous_control_fires_go_once_per_press() {
    let (mut rig, fired) = cue_rig();
    rig.engine.start_midi_learn(ControlTarget::NextCue);
    rig.engine.handle_midi(&[0xB0, 11, 0]);
    for value in [0u8, 70, 80, 127, 100, 64] {
        rig.engine.handle_midi(&[0xB0, 11, value]);
    }
    assert_eq!(fired(&rig.engine), 1, "one sweep up is one GO");
    // Back down and up again: the second press.
    for value in [30u8, 0, 90, 127] {
        rig.engine.handle_midi(&[0xB0, 11, value]);
    }
    assert_eq!(fired(&rig.engine), 2);
    // A controller fader mapped to GO, the same.
    let fader = rig.control(ControlKind::Fader, &[0xB0, 12, 0]);
    rig.assign(fader, ControlTarget::NextCue);
    for value in [0u8, 40, 70, 90, 127, 127, 80] {
        rig.engine.handle_midi_from("Faders", &[0xB0, 12, value]);
    }
    assert_eq!(fired(&rig.engine), 3);
}

/// A footswitch both learned to GO and mapped to GO on a controller fires
/// one GO per press, not two.
#[test]
fn one_press_mapped_twice_to_go_fires_once() {
    let (mut rig, fired) = cue_rig();
    let button = rig.control(ControlKind::Button, &[0x90, 60, 127]);
    rig.assign(button, ControlTarget::NextCue);
    rig.engine.start_midi_learn(ControlTarget::NextCue);
    rig.engine.handle_midi(&[0x90, 60, 127]);
    rig.engine.handle_midi_from("Faders", &[0x90, 60, 127]);
    rig.engine.handle_midi_from("Faders", &[0x80, 60, 0]);
    assert_eq!(fired(&rig.engine), 1);
}
