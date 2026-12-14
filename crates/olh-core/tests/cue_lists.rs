//! Cue lists end to end: groups, waits, fades and stepping, on a clock the
//! test moves by hand.

use std::cell::Cell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use olh_core::builtin::{self, gain, BuiltinLoader};
use olh_core::cues::{MuteSwitch, RouteSwitch};
use olh_core::midi::{ControlTarget, MidiTrigger};
use olh_core::midi_route::{MidiDest, MidiSource};
use olh_core::{
    ChainId, Cue, CueAction, CueId, CueListId, CueTarget, Engine, GroupMode, PatchChange, Session,
    SlotId,
};

/// An engine on a clock that only moves when told to.
struct Rig {
    engine: Engine,
    now: Rc<Cell<Instant>>,
    chain: ChainId,
    list: CueListId,
}

impl Rig {
    fn new() -> Self {
        let mut engine = Engine::new(Box::new(BuiltinLoader));
        let now = Rc::new(Cell::new(Instant::now()));
        let clock = now.clone();
        engine.set_clock(Box::new(move || clock.get()));
        let chain = engine.add_chain("Main", 2);
        let list = engine.add_cue_list("Show");
        Self {
            engine,
            now,
            chain,
            list,
        }
    }

    /// Let `seconds` pass, and the engine catch up.
    fn wait(&mut self, seconds: f64) {
        self.now
            .set(self.now.get() + Duration::from_secs_f64(seconds));
        self.engine.idle();
    }

    fn output_gain(&self) -> f32 {
        self.engine.chain(self.chain).unwrap().output_gain_db()
    }

    fn add(&mut self, parent: Option<CueId>, cue: Cue) -> CueId {
        self.engine.add_cue(self.list, parent, None, cue).unwrap()
    }
}

fn cue(action: CueAction) -> Cue {
    Cue::new(CueId(0), "", action)
}

fn group(name: &str, mode: GroupMode) -> Cue {
    Cue::new(
        CueId(0),
        name,
        CueAction::Group {
            mode,
            cues: Vec::new(),
        },
    )
}

fn output_gain(chain: ChainId, db: f32) -> CueAction {
    CueAction::Gain {
        chain,
        input_gain_db: None,
        output_gain_db: Some(db),
        mute: None,
    }
}

fn timed(mut cue: Cue, pre: f64, fade: f64, post: f64) -> Cue {
    cue.pre_wait = pre;
    cue.fade = fade;
    cue.post_wait = post;
    cue
}

#[test]
fn a_group_fires_its_cues_each_after_its_wait() {
    let mut rig = Rig::new();
    let chain = rig.chain;
    let step = rig.add(None, group("Song 1", GroupMode::FireAll));
    rig.add(Some(step), cue(output_gain(chain, -6.0)));
    // Two seconds later, the next sets -12; it holds the rest back for a
    // second more.
    rig.add(
        Some(step),
        timed(cue(output_gain(chain, -12.0)), 2.0, 0.0, 1.0),
    );
    rig.add(
        Some(step),
        timed(cue(output_gain(chain, -18.0)), 0.5, 0.0, 0.0),
    );

    rig.engine.go().unwrap();
    assert_eq!(rig.output_gain(), -6.0);
    assert!(rig.engine.cue_is_running(step));
    rig.wait(1.9);
    assert_eq!(rig.output_gain(), -6.0);
    rig.wait(0.2);
    assert_eq!(rig.output_gain(), -12.0);
    // The last waits for the post-wait (until 3 s) and its own 0.5 s.
    rig.wait(1.2);
    assert_eq!(rig.output_gain(), -12.0);
    rig.wait(0.3);
    assert_eq!(rig.output_gain(), -18.0);
    assert!(!rig.engine.cue_is_running(step));
}

#[test]
fn gains_and_the_tempo_fade() {
    let mut rig = Rig::new();
    let chain = rig.chain;
    rig.engine.set_tempo(100.0);
    let step = rig.add(None, group("Fade", GroupMode::FireAll));
    rig.add(
        Some(step),
        timed(cue(output_gain(chain, -20.0)), 0.0, 4.0, 0.0),
    );
    rig.add(
        Some(step),
        timed(
            cue(CueAction::Tempo {
                bpm: 140.0,
                time_signature: None,
            }),
            0.0,
            2.0,
            0.0,
        ),
    );
    rig.engine.go().unwrap();
    rig.wait(1.0);
    assert!(
        (rig.output_gain() - -5.0).abs() < 0.01,
        "{}",
        rig.output_gain()
    );
    assert!((rig.engine.tempo() - 120.0).abs() < 0.01);
    rig.wait(1.0);
    assert!((rig.engine.tempo() - 140.0).abs() < 0.01);
    rig.wait(5.0);
    assert_eq!(rig.output_gain(), -20.0);
    assert!(!rig.engine.cue_is_running(step));
}

#[test]
fn a_snapshot_cue_can_fade_parameters_and_gains() {
    let mut rig = Rig::new();
    let chain = rig.chain;
    let trim = rig
        .engine
        .add_plugin(chain, None, &builtin::descriptor("gain").unwrap())
        .unwrap();
    rig.engine
        .set_param(trim, gain::GAIN, gain::db_to_normalized(-24.0))
        .unwrap();
    rig.engine.set_chain_output_gain_db(chain, -10.0).unwrap();
    let start = rig.engine.param_value(trim, gain::GAIN).unwrap();
    let quiet = rig.engine.capture_snapshot("Quiet");
    rig.engine
        .set_param(trim, gain::GAIN, gain::db_to_normalized(0.0))
        .unwrap();
    rig.engine.set_chain_output_gain_db(chain, 0.0).unwrap();
    let end = rig.engine.param_value(trim, gain::GAIN).unwrap();

    let step = rig.add(None, group("To quiet", GroupMode::FireAll));
    rig.add(
        Some(step),
        timed(
            cue(CueAction::Snapshot {
                snapshot: Some(quiet),
            }),
            0.0,
            2.0,
            0.0,
        ),
    );
    rig.engine.go().unwrap();
    rig.wait(1.0);
    let half = rig.engine.param_value(trim, gain::GAIN).unwrap();
    assert!((half - (start + end) / 2.0).abs() < 1e-3, "{half}");
    assert!((rig.output_gain() - -5.0).abs() < 0.01);
    // The snapshot faded to is the one recalled from the start of the fade
    // (so Update during the fade does not store into the previous one).
    assert_eq!(rig.engine.last_recalled_snapshot(), Some(quiet));
    rig.wait(1.5);
    assert!((rig.engine.param_value(trim, gain::GAIN).unwrap() - start).abs() < 1e-6);
    assert_eq!(rig.output_gain(), -10.0);
    assert_eq!(rig.engine.last_recalled_snapshot(), Some(quiet));
}

#[test]
fn go_steps_into_groups_set_to_step_into() {
    let mut rig = Rig::new();
    let chain = rig.chain;
    let intro = rig.add(None, group("Intro", GroupMode::FireAll));
    rig.add(Some(intro), cue(output_gain(chain, -1.0)));
    let song = rig.add(None, group("Song", GroupMode::StepInto));
    let verse = rig.add(Some(song), cue(output_gain(chain, -2.0)));
    let chorus = rig.add(Some(song), cue(output_gain(chain, -3.0)));
    let outro = rig.add(None, group("Outro", GroupMode::FireAll));
    rig.add(Some(outro), cue(output_gain(chain, -4.0)));

    let steps: Vec<_> = rig
        .engine
        .cue_steps(rig.list)
        .iter()
        .map(|s| s.cue)
        .collect();
    assert_eq!(steps, [intro, verse, chorus, outro]);
    for expected in [-1.0, -2.0, -3.0, -4.0] {
        rig.engine.go().unwrap();
        assert_eq!(rig.output_gain(), expected);
    }
    assert_eq!(rig.engine.next_cue(rig.list), None);

    // Step up and down move what fires next without firing it.
    rig.engine.step_cue(-1);
    assert_eq!(rig.engine.next_cue(rig.list), Some(outro));
    rig.engine.step_cue(-2);
    assert_eq!(rig.engine.next_cue(rig.list), Some(verse));
    rig.engine.step_cue(-9);
    assert_eq!(rig.engine.next_cue(rig.list), Some(intro));
    assert_eq!(rig.output_gain(), -4.0);
    rig.engine.set_next_cue(chorus).unwrap();
    rig.engine.go().unwrap();
    assert_eq!(rig.output_gain(), -3.0);
    rig.engine.go_to_top();
    assert_eq!(rig.engine.next_cue(rig.list), Some(intro));
    // A cue inside a group that fires all is not a step of its own.
    let inside = rig.engine.cue(intro).unwrap().1.children()[0].id;
    assert!(rig.engine.set_next_cue(inside).is_err());
}

#[test]
fn stop_all_cues_leaves_everything_where_it_is() {
    let mut rig = Rig::new();
    let chain = rig.chain;
    let step = rig.add(None, group("Long", GroupMode::FireAll));
    rig.add(
        Some(step),
        timed(cue(output_gain(chain, -40.0)), 0.0, 10.0, 0.0),
    );
    rig.add(
        Some(step),
        timed(cue(output_gain(chain, 6.0)), 20.0, 0.0, 0.0),
    );
    rig.engine.go().unwrap();
    rig.wait(2.5);
    let held = rig.output_gain();
    assert!((held - -10.0).abs() < 0.01, "{held}");
    rig.engine.stop_all_cues();
    rig.wait(30.0);
    assert_eq!(rig.output_gain(), held);
    assert!(!rig.engine.cue_is_running(step));
}

#[test]
fn cues_set_states_mutes_routes_and_patches_and_send_midi() {
    let mut rig = Rig::new();
    let chain = rig.chain;
    let synth = rig
        .engine
        .add_plugin(chain, None, &builtin::descriptor("synth").unwrap())
        .unwrap();
    let route = rig
        .engine
        .add_midi_route(MidiSource::AllInputs, MidiDest::Plugin { slot: synth })
        .unwrap();
    let step = rig.add(None, group("Everything", GroupMode::FireAll));
    rig.add(
        Some(step),
        cue(CueAction::State {
            target: CueTarget::Chain { chain },
            bypass: Some(true),
            off: None,
            mute: Some(true),
            midi_mute: None,
        }),
    );
    rig.add(
        Some(step),
        cue(CueAction::MidiMute {
            targets: vec![MuteSwitch {
                target: CueTarget::Plugin { slot: synth },
                mute: true,
            }],
        }),
    );
    rig.add(
        Some(step),
        cue(CueAction::MidiRoutes {
            routes: vec![RouteSwitch {
                route,
                enabled: false,
            }],
        }),
    );
    rig.add(
        Some(step),
        cue(CueAction::AudioRoute {
            chain,
            input: PatchChange::Channel(2),
            output: PatchChange::Off,
        }),
    );
    rig.add(
        Some(step),
        cue(CueAction::SendMidi {
            port: "Lights".into(),
            messages: "C0 05; F0 7E 7F 06 01 F7".into(),
        }),
    );
    rig.add(Some(step), cue(CueAction::Note));
    rig.engine.fire_cue(step).unwrap();

    let main = rig.engine.chain(chain).unwrap();
    assert!(main.bypass() && main.mute());
    assert!(rig.engine.slot(synth).unwrap().midi_mute());
    assert!(!rig.engine.midi_route(route).unwrap().enabled);
    let mut sent = Vec::new();
    rig.engine
        .midi_output()
        .drain(|port, msg| sent.push((port.to_string(), msg.to_vec())));
    assert_eq!(
        sent,
        [
            ("Lights".to_string(), vec![0xC0, 5]),
            ("Lights".to_string(), vec![0xF0, 0x7E, 0x7F, 6, 1, 0xF7]),
        ]
    );
    // Malformed MIDI is reported, not sent.
    let bad = rig.add(
        None,
        cue(CueAction::SendMidi {
            port: "Lights".into(),
            messages: "XX".into(),
        }),
    );
    rig.engine.fire_cue(bad).unwrap();
    assert!(rig
        .engine
        .idle()
        .iter()
        .any(|e| matches!(e, olh_core::EngineEvent::Error(_))));
    // A cue for a plugin that is gone does nothing, harmlessly.
    let ghost = rig.add(
        None,
        cue(CueAction::State {
            target: CueTarget::Plugin { slot: SlotId(9999) },
            bypass: Some(true),
            off: None,
            mute: None,
            midi_mute: None,
        }),
    );
    rig.engine.fire_cue(ghost).unwrap();
}

#[test]
fn midi_controls_drive_the_armed_list() {
    let mut rig = Rig::new();
    let chain = rig.chain;
    let one = rig.add(None, cue(output_gain(chain, -1.0)));
    let two = rig.add(None, cue(output_gain(chain, -2.0)));
    let three = rig.add(None, cue(output_gain(chain, -3.0)));
    let mut assign = |controller: u8, target: ControlTarget| {
        rig.engine.set_mapping(
            MidiTrigger::Cc {
                channel: 0,
                controller,
            },
            target,
        );
    };
    assign(1, ControlTarget::NextCue);
    assign(2, ControlTarget::PreviousCue);
    assign(3, ControlTarget::CueStepDown);
    assign(4, ControlTarget::CueStepUp);
    assign(5, ControlTarget::CueGoToTop);
    assign(6, ControlTarget::GoCue { cue: three });
    let press = |rig: &mut Rig, controller: u8| rig.engine.handle_midi(&[0xB0, controller, 127]);

    press(&mut rig, 1);
    assert_eq!(rig.engine.last_fired_cue(rig.list), Some(one));
    press(&mut rig, 3);
    assert_eq!(rig.engine.next_cue(rig.list), Some(three));
    press(&mut rig, 4);
    assert_eq!(rig.engine.next_cue(rig.list), Some(two));
    press(&mut rig, 6);
    assert_eq!(rig.output_gain(), -3.0);
    press(&mut rig, 2);
    assert_eq!(rig.engine.last_fired_cue(rig.list), Some(two));
    press(&mut rig, 5);
    assert_eq!(rig.engine.next_cue(rig.list), Some(one));

    // Only the armed list answers.
    let other = rig.engine.add_cue_list("Spare");
    rig.engine.arm_cue_list(other).unwrap();
    press(&mut rig, 1);
    assert_eq!(rig.engine.last_fired_cue(rig.list), Some(two));
    // Removing a cue removes the controls that fired it.
    rig.engine.remove_cue(three).unwrap();
    assert!(rig
        .engine
        .mappings()
        .iter()
        .all(|m| m.target != ControlTarget::GoCue { cue: three }));
    // Removing the armed list arms another.
    rig.engine.remove_cue_list(other).unwrap();
    assert_eq!(rig.engine.armed_cue_list(), Some(rig.list));
}

#[test]
fn cues_are_moved_copied_and_saved() {
    let mut rig = Rig::new();
    let chain = rig.chain;
    let a = rig.add(None, group("A", GroupMode::FireAll));
    let inner = rig.add(Some(a), cue(output_gain(chain, -1.0)));
    let b = rig.add(None, group("B", GroupMode::FireAll));
    // Into another group, and not into itself.
    rig.engine.move_cue(inner, rig.list, Some(b), 0).unwrap();
    assert_eq!(rig.engine.cue(b).unwrap().1.children()[0].id, inner);
    assert!(rig.engine.move_cue(b, rig.list, Some(inner), 0).is_err());
    assert!(rig.engine.move_cue(b, rig.list, Some(b), 0).is_err());
    let copy = rig.engine.copy_cue(b, rig.list, None, 0).unwrap();
    let copied = rig.engine.cue(copy).unwrap().1.clone();
    assert_ne!(copied.children()[0].id, inner);
    assert_eq!(copied.name, "B");
    let mut renamed = copied.clone();
    renamed.name = "B again".into();
    renamed.number = "2".into();
    renamed.post_wait = -3.0;
    rig.engine.update_cue(renamed).unwrap();
    let saved = rig.engine.cue(copy).unwrap().1;
    assert_eq!(
        (saved.title().as_str(), saved.post_wait),
        ("2 · B again", 0.0)
    );

    let second = rig.engine.add_cue_list("Encore");
    let session = rig.engine.to_session();
    assert_eq!(session.cue_lists.len(), 2);
    assert_eq!(session.cue_lists[1].number, 2);
    let mut other = Engine::new(Box::new(BuiltinLoader));
    other.load_session(Session::from_json(&session.to_json().unwrap()).unwrap());
    assert_eq!(other.cue_lists(), rig.engine.cue_lists());
    assert_eq!(other.armed_cue_list(), Some(rig.list));
    assert!(other.cue_list(second).is_some());
}

#[test]
fn the_cue_list_of_an_older_session_becomes_a_list_of_groups() {
    let json = r#"{
        "version": 2,
        "snapshots": [{"id": 3, "name": "Verse", "chains": []}],
        "cues": [{"id": 4, "name": "Song 1", "snapshot": 3}, {"id": 5, "name": "Talk"}],
        "midi_mappings": [{"trigger": {"type": "note", "channel": 0, "note": 36},
                           "target": {"type": "go_cue", "cue": 4}}]
    }"#;
    let mut engine = Engine::new(Box::new(BuiltinLoader));
    assert!(engine
        .load_session(Session::from_json(json).unwrap())
        .is_empty());
    let list = engine.armed_cue_list().unwrap();
    let cues = &engine.cue_list(list).unwrap().cues;
    assert_eq!(cues.len(), 2);
    assert_eq!(cues[0].id, CueId(4));
    assert_eq!(cues[0].name, "Song 1");
    assert_eq!(
        cues[0].children()[0].action,
        CueAction::Snapshot {
            snapshot: Some(olh_core::SnapshotId(3))
        }
    );
    // The MIDI control that fired the cue still does.
    engine.handle_midi(&[0x90, 36, 100]);
    assert_eq!(engine.last_fired_cue(list), Some(CueId(4)));
    assert_eq!(
        engine.last_recalled_snapshot(),
        Some(olh_core::SnapshotId(3))
    );
    // Saved again, it is a cue list.
    let json = engine.to_session().to_json().unwrap();
    assert!(json.contains("\"cue_lists\""));
    assert!(!json.contains(
        "\"cues\": [\n    {\n      \"id\": 4,\n      \"name\": \"Song 1\",\n      \"snapshot\""
    ));
}

/// Two snapshots with the output gain at `a` and `b` dB.
fn two_snapshots(rig: &mut Rig, a: f32, b: f32) -> (olh_core::SnapshotId, olh_core::SnapshotId) {
    let chain = rig.chain;
    rig.engine.set_chain_output_gain_db(chain, a).unwrap();
    let first = rig.engine.capture_snapshot("A");
    rig.engine.set_chain_output_gain_db(chain, b).unwrap();
    let second = rig.engine.capture_snapshot("B");
    (first, second)
}

fn snapshot_cue(snapshot: olh_core::SnapshotId, fade: f64) -> Cue {
    Cue {
        fade,
        ..cue(CueAction::Snapshot {
            snapshot: Some(snapshot),
        })
    }
}

/// A quick fade fired during a long one wins: when it ends, the long one
/// does not take the gain back, and the show ends where the last cue put
/// it.
#[test]
fn a_newer_fade_takes_over_from_an_older_one() {
    let mut rig = Rig::new();
    let (verse, chorus) = two_snapshots(&mut rig, -30.0, 0.0);
    rig.engine
        .set_chain_output_gain_db(rig.chain, -10.0)
        .unwrap();
    rig.add(None, snapshot_cue(verse, 10.0));
    rig.add(None, snapshot_cue(chorus, 1.0));
    rig.engine.go().unwrap();
    rig.wait(2.0);
    rig.engine.go().unwrap();
    rig.wait(0.5);
    rig.wait(1.0);
    assert_eq!(
        rig.output_gain(),
        0.0,
        "the newer fade has ended at its value"
    );
    // The long fade's remaining 7 seconds do not pull it back.
    for _ in 0..10 {
        rig.wait(1.0);
        assert_eq!(rig.output_gain(), 0.0);
    }
    assert_eq!(rig.engine.last_recalled_snapshot(), Some(chorus));
}

/// A snapshot recalled directly (a "kill" button) during a fade sticks.
#[test]
fn a_direct_recall_during_a_fade_sticks() {
    let mut rig = Rig::new();
    let (verse, kill) = two_snapshots(&mut rig, 0.0, -60.0);
    rig.engine
        .set_chain_output_gain_db(rig.chain, -20.0)
        .unwrap();
    rig.add(None, snapshot_cue(verse, 10.0));
    rig.engine.go().unwrap();
    rig.wait(2.0);
    rig.engine.recall_snapshot(kill).unwrap();
    for _ in 0..12 {
        rig.wait(1.0);
        assert_eq!(rig.output_gain(), -60.0);
    }
    assert_eq!(rig.engine.last_recalled_snapshot(), Some(kill));
}

/// While a cue fades to a snapshot, that snapshot is the one recalled:
/// Update stores into it, and Next steps on from it.
#[test]
fn a_fading_snapshot_is_the_one_recalled() {
    let mut rig = Rig::new();
    let (verse, chorus) = two_snapshots(&mut rig, -30.0, 0.0);
    rig.engine.recall_snapshot(verse).unwrap();
    rig.add(None, snapshot_cue(chorus, 4.0));
    rig.engine.go().unwrap();
    rig.wait(1.0);
    assert_eq!(rig.engine.last_recalled_snapshot(), Some(chorus));
    // Deleted while it fades: the end of the fade does not bring it back.
    rig.engine.delete_snapshot(chorus).unwrap();
    rig.wait(5.0);
    assert_eq!(rig.engine.last_recalled_snapshot(), None);
}

/// A gain set directly by a cue during a fade on the same chain sticks.
#[test]
fn a_direct_gain_cue_during_a_fade_sticks() {
    let mut rig = Rig::new();
    let chain = rig.chain;
    rig.engine.set_chain_output_gain_db(chain, -40.0).unwrap();
    rig.add(
        None,
        Cue {
            fade: 10.0,
            ..cue(output_gain(chain, 0.0))
        },
    );
    rig.add(None, cue(output_gain(chain, -6.0)));
    rig.engine.go().unwrap();
    rig.wait(2.0);
    rig.engine.go().unwrap();
    rig.wait(0.1);
    for _ in 0..10 {
        rig.wait(1.0);
        assert_eq!(rig.output_gain(), -6.0);
    }
}

/// GO after the next cue was moved away still goes on: to the cue after
/// the one fired last, rather than doing nothing.
#[test]
fn go_after_the_next_cue_is_moved_away_goes_on() {
    let mut rig = Rig::new();
    let chain = rig.chain;
    let a = rig.add(None, cue(output_gain(chain, -1.0)));
    let b = rig.add(None, cue(output_gain(chain, -2.0)));
    let c = rig.add(None, cue(output_gain(chain, -3.0)));
    rig.engine.go().unwrap();
    assert_eq!(rig.engine.next_cue(rig.list), Some(b));
    // B goes to another list.
    let other = rig.engine.add_cue_list("Encore");
    rig.engine.move_cue(b, other, None, 0).unwrap();
    assert_eq!(rig.engine.next_cue(rig.list), Some(c));
    rig.engine.arm_cue_list(rig.list).unwrap();
    rig.engine.go().unwrap();
    assert_eq!(rig.output_gain(), -3.0);
    let _ = a;
}

/// A cue deleted while it waits in a running group does not fire; one
/// edited meanwhile fires as edited.
#[test]
fn a_waiting_cue_deleted_or_edited_follows_the_change() {
    let mut rig = Rig::new();
    let chain = rig.chain;
    rig.engine.set_chain_output_gain_db(chain, 0.0).unwrap();
    let step = rig.add(None, group("Song 4", GroupMode::FireAll));
    let blackout = rig.add(
        Some(step),
        timed(cue(output_gain(chain, -60.0)), 30.0, 0.0, 0.0),
    );
    let lower = rig.add(
        Some(step),
        timed(cue(output_gain(chain, -6.0)), 20.0, 0.0, 0.0),
    );
    rig.engine.go().unwrap();
    rig.wait(10.0);
    rig.engine.remove_cue(blackout).unwrap();
    // Edited while it waits: -12 instead of -6.
    let mut edited = rig.engine.cue(lower).unwrap().1.clone();
    edited.action = output_gain(chain, -12.0);
    rig.engine.update_cue(edited).unwrap();
    rig.wait(15.0);
    assert_eq!(rig.output_gain(), -12.0);
    rig.wait(10.0);
    assert_eq!(
        rig.output_gain(),
        -12.0,
        "the deleted blackout did not fire"
    );
}

/// A session with a cue id twice (a cue block copied in the file by
/// hand): GO goes through each cue once, it does not loop.
#[test]
fn a_cue_id_twice_in_a_file_does_not_make_go_loop() {
    let mut rig = Rig::new();
    let chain = rig.chain;
    for db in [-1.0, -2.0, -3.0] {
        rig.add(None, cue(output_gain(chain, db)));
    }
    let mut session = rig.engine.to_session();
    let copied = session.cue_lists[0].cues[0].clone();
    session.cue_lists[0].cues.insert(2, copied);
    let warnings = rig.engine.load_session(session);
    assert!(
        warnings.iter().any(|w| w.contains("same id")),
        "{warnings:?}"
    );
    let mut heard = Vec::new();
    for _ in 0..6 {
        let _ = rig.engine.go();
        heard.push(rig.output_gain());
    }
    assert_eq!(heard, [-1.0, -2.0, -1.0, -3.0, -3.0, -3.0]);
}

/// A file with an id at the very top of the range: new things still get
/// ids of their own.
#[test]
fn an_absurd_id_in_a_file_does_not_make_ids_collide() {
    let mut rig = Rig::new();
    let mut session = rig.engine.to_session();
    session.next_id = u64::MAX;
    rig.engine.load_session(session);
    let a = rig.engine.add_chain("A", 1);
    let b = rig.engine.add_chain("B", 1);
    assert_ne!(a, rig.chain);
    assert_ne!(b, rig.chain);
    assert_ne!(a, b);
}

/// Two fades and a wait running: Stop cues stops all of them in one go,
/// fires nothing, and leaves GO where it was.
#[test]
fn stop_cues_stops_two_fades_and_a_wait_without_firing_another() {
    let mut rig = Rig::new();
    let chain = rig.chain;
    let other = rig.engine.add_chain("Keys", 2);
    let first = rig.add(None, group("Song 1 · verse", GroupMode::FireAll));
    rig.add(
        Some(first),
        timed(cue(output_gain(chain, -40.0)), 0.0, 10.0, 0.0),
    );
    rig.add(
        Some(first),
        timed(cue(output_gain(other, -40.0)), 0.0, 8.0, 0.0),
    );
    rig.add(
        Some(first),
        timed(cue(output_gain(chain, 6.0)), 20.0, 0.0, 0.0),
    );
    // The next step begins with the same words.
    let second = rig.add(None, group("Song 1 · verse 2", GroupMode::FireAll));
    rig.add(Some(second), cue(output_gain(chain, -3.0)));

    assert!(!rig.engine.cues_running());
    rig.engine.go().unwrap();
    rig.wait(2.0);
    assert!(rig.engine.cues_running());
    let held = (
        rig.output_gain(),
        rig.engine.chain(other).unwrap().output_gain_db(),
    );

    rig.engine.stop_all_cues();
    assert!(!rig.engine.cues_running());
    rig.wait(30.0);
    assert_eq!(
        (
            rig.output_gain(),
            rig.engine.chain(other).unwrap().output_gain_db()
        ),
        held,
        "both fades stopped where they were, and the wait never fired"
    );
    // Nothing else was fired: GO still has the second step next.
    assert_eq!(rig.engine.last_fired_cue(rig.list), Some(first));
    assert_eq!(rig.engine.next_cue(rig.list), Some(second));
}
