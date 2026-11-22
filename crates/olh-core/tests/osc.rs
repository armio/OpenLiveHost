//! Control from a network: LiveProfessor's OSC commands reaching the
//! engine, what a controller is told, cues fired by their own OSC
//! triggers, and send-OSC cues.

use olh_core::builtin::BuiltinLoader;
use olh_core::midi::{ControlTarget, MidiTrigger};
use olh_core::osc::{OscArg, OscMessage};
use olh_core::remote::{self, EngineCommand, Remote};
use olh_core::{Cue, CueAction, CueId, CueListId, Engine, EngineEvent, Session};

fn engine() -> Engine {
    let mut engine = Engine::new(Box::new(BuiltinLoader));
    engine.add_chain("Vox", 1);
    engine
}

/// What a message would do, done.
fn send(engine: &mut Engine, address: &str, args: Vec<OscArg>) {
    let message = OscMessage::new(address, args);
    if let Remote::Engine(command) = remote::parse(&message) {
        engine.run_remote(&command).unwrap();
    }
    engine.fire_osc_triggers(&message);
}

fn note(engine: &mut Engine, list: CueListId, number: &str, name: &str) -> CueId {
    let mut cue = Cue::new(CueId(0), name, CueAction::Note);
    cue.number = number.into();
    engine.add_cue(list, None, None, cue).unwrap()
}

#[test]
fn snapshots_are_recalled_by_place_name_and_steps() {
    let mut engine = engine();
    let verse = engine.capture_snapshot("Verse");
    let chorus = engine.capture_snapshot("Chorus");
    send(&mut engine, "/GlobalSnapshots/Recall", vec![OscArg::Int(1)]);
    assert_eq!(engine.last_recalled_snapshot(), Some(chorus));
    send(
        &mut engine,
        "/GlobalSnapshots/Recall",
        vec![OscArg::String("verse".into())],
    );
    assert_eq!(engine.last_recalled_snapshot(), Some(verse));
    send(
        &mut engine,
        "/Command/GlobalSnapshots/RecallNextGlobalSnapshot",
        vec![],
    );
    assert_eq!(engine.last_recalled_snapshot(), Some(chorus));
    send(
        &mut engine,
        "/command/globalsnapshots/addnewglobalsnapshot",
        vec![],
    );
    assert_eq!(engine.snapshots().len(), 3);
    // Asking for one that is not there says so.
    assert!(engine
        .run_remote(&EngineCommand::RecallSnapshotAt(9))
        .is_err());
}

#[test]
fn cues_are_recalled_by_number_or_name() {
    let mut engine = engine();
    let first = engine.add_cue_list("Show");
    let second = engine.add_cue_list("Encore");
    note(&mut engine, first, "1", "Doors");
    let two = note(&mut engine, first, "12.0", "Walk-in");
    let encore = note(&mut engine, second, "1", "Bows");

    // In the armed list, by number (12 finds 12.0) and by name.
    assert_eq!(engine.find_cue(None, "12"), Some(two));
    assert_eq!(engine.find_cue(None, "walk-in"), Some(two));
    // In a list by its number or name.
    assert_eq!(engine.find_cue(Some("2"), "1"), Some(encore));
    assert_eq!(engine.find_cue(Some("Encore"), "Bows"), Some(encore));
    assert_eq!(engine.find_cue(Some("3"), "1"), None);

    send(
        &mut engine,
        "/Cue/Recall",
        vec![OscArg::String("2".into()), OscArg::Int(1)],
    );
    assert_eq!(engine.last_fired_cue(second), Some(encore));
    send(&mut engine, "/Command/CueLists/FireNextCue", vec![]);
    assert!(engine.last_fired_cue(first).is_some());

    // A list without numbers: a number is a step's place.
    let plain = engine.add_cue_list("Plain");
    engine.arm_cue_list(plain).unwrap();
    note(&mut engine, plain, "", "One");
    let second_step = note(&mut engine, plain, "", "Two");
    assert_eq!(engine.find_cue(None, "2"), Some(second_step));
    assert_eq!(engine.find_cue(None, "3"), None);
}

#[test]
fn a_cue_fires_from_its_own_osc_trigger() {
    let mut engine = engine();
    let list = engine.add_cue_list("Show");
    let mut cue = Cue::new(CueId(0), "From the desk", CueAction::Note);
    cue.osc_trigger = Some("/desk/scene/3".into());
    let cue = engine.add_cue(list, None, None, cue).unwrap();
    send(&mut engine, "/desk/scene/2", vec![]);
    assert_eq!(engine.last_fired_cue(list), None);
    send(&mut engine, "/desk/scene/3", vec![OscArg::Float(1.0)]);
    assert_eq!(engine.last_fired_cue(list), Some(cue));
}

#[test]
fn triggers_can_be_kept_to_the_armed_list() {
    let mut engine = engine();
    let show = engine.add_cue_list("Show");
    let other = engine.add_cue_list("Other");
    let mut cue = Cue::new(CueId(0), "", CueAction::Note);
    cue.osc_trigger = Some("/go".into());
    let cue = engine.add_cue(other, None, None, cue).unwrap();
    engine.set_mapping(
        MidiTrigger::Note {
            channel: 0,
            note: 50,
        },
        ControlTarget::GoCue { cue },
    );
    engine.set_triggers_when_armed(other, true).unwrap();
    // Not armed: neither OSC nor MIDI fires it.
    send(&mut engine, "/go", vec![]);
    engine.handle_midi(&[0x90, 50, 100]);
    assert_eq!(engine.last_fired_cue(other), None);
    // Armed: both do.
    engine.arm_cue_list(other).unwrap();
    send(&mut engine, "/go", vec![]);
    assert_eq!(engine.last_fired_cue(other), Some(cue));
    let _ = show;
}

#[test]
fn a_send_osc_cue_sends_to_its_destination() {
    let mut engine = engine();
    let desk = engine.add_osc_destination("Desk", "192.168.1.20", 8000);
    let list = engine.add_cue_list("Show");
    engine
        .add_cue(
            list,
            None,
            None,
            Cue::new(
                CueId(0),
                "",
                CueAction::SendOsc {
                    destination: Some(desk),
                    message: r#"/eos/cue/fire 4 "go""#.into(),
                },
            ),
        )
        .unwrap();
    engine.go().unwrap();
    let out = engine.take_osc_out();
    assert_eq!(out.len(), 1);
    assert_eq!(out[0].0.host, "192.168.1.20");
    assert_eq!(
        out[0].1,
        OscMessage::new(
            "/eos/cue/fire",
            vec![OscArg::Int(4), OscArg::String("go".into())]
        )
    );
    assert!(engine.take_osc_out().is_empty());

    // Without a destination, it says so.
    engine.remove_osc_destination(desk);
    engine.go_back().ok();
    engine.go_to_top();
    engine.go().unwrap();
    assert!(engine.take_osc_out().is_empty());
    assert!(engine
        .idle()
        .iter()
        .any(|e| matches!(e, EngineEvent::Error(text) if text.contains("destination"))));
}

#[test]
fn a_controller_hears_of_every_recall_even_of_the_same_snapshot() {
    let mut engine = engine();
    let verse = engine.capture_snapshot("Verse");
    let before = engine.show_state();
    engine.recall_snapshot(verse).unwrap();
    let first = engine.show_state();
    assert_eq!(
        first.changes_since(&before)[0].address,
        "/GlobalSnapshots/Recalled"
    );
    engine.recall_snapshot(verse).unwrap();
    assert_eq!(
        engine.show_state().changes_since(&first)[0].address,
        "/GlobalSnapshots/Recalled"
    );
}

#[test]
fn osc_settings_are_saved_with_the_session() {
    let mut engine = engine();
    assert_eq!(engine.osc_settings().input_port, 50055);
    engine.set_osc_settings(true, 9000, 9001);
    let qlab = engine.add_osc_destination("QLab", "127.0.0.1", 53000);
    let session = Session::from_json(&engine.to_session().to_json().unwrap()).unwrap();
    assert!(session.osc.enabled);
    assert_eq!(session.osc.input_port, 9000);
    assert_eq!(session.osc.destinations[0].id, qlab);
    let mut other = Engine::new(Box::new(BuiltinLoader));
    other.load_session(session);
    assert_eq!(other.osc_settings().output_port, 9001);
}
