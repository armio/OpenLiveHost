//! One plugin at a time: processing off, audio mute, a name of its own,
//! its own snapshots, settings copied or kept in a file, and replacing it.

use std::cell::Cell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use olh_core::builtin::{self, delay, gain, BuiltinLoader};
use olh_core::midi::{ControlTarget, MidiTrigger};
use olh_core::session::{PluginSettings, Session};
use olh_core::util::db_to_gain;
use olh_core::{
    AudioConfig, ChainId, Cue, CueAction, CueId, CueTarget, Engine, EngineError, RtProcessor,
    SlotId,
};

const BLOCK: usize = 64;

fn config() -> AudioConfig {
    AudioConfig {
        sample_rate: 48_000.0,
        max_block: BLOCK,
        inputs: 1,
        outputs: 1,
    }
}

fn engine() -> Engine {
    Engine::new(Box::new(BuiltinLoader))
}

/// A mono chain from input 1 to output 1.
fn chain(engine: &mut Engine) -> ChainId {
    let chain = engine.add_chain("Vox", 1);
    engine.set_chain_input(chain, Some(0)).unwrap();
    engine.set_chain_output(chain, Some(0)).unwrap();
    chain
}

fn trim(engine: &mut Engine, chain: ChainId, db: f64) -> SlotId {
    let slot = engine
        .add_plugin(chain, None, &builtin::descriptor("gain").unwrap())
        .unwrap();
    set_trim(engine, slot, db);
    slot
}

fn set_trim(engine: &mut Engine, slot: SlotId, db: f64) {
    engine
        .set_param(slot, gain::GAIN, gain::db_to_normalized(db))
        .unwrap();
}

fn trim_db(engine: &mut Engine, slot: SlotId) -> f64 {
    gain::normalized_to_db(engine.param_value(slot, gain::GAIN).unwrap())
}

/// Run blocks of a constant input, letting the engine catch up between
/// them, and return the last sample out.
fn run(engine: &mut Engine, rt: &mut RtProcessor, blocks: usize) -> f32 {
    let mut last = 0.0;
    for _ in 0..blocks {
        let hw_in = rt.begin_block(BLOCK);
        hw_in.channel_mut(0).fill(0.5);
        rt.process_block();
        last = rt.output().channel(0)[BLOCK - 1];
        engine.idle();
    }
    last
}

fn close(a: f32, b: f32) -> bool {
    (a - b).abs() < 1e-4
}

#[test]
fn a_plugin_switched_off_leaves_the_signal_path_and_comes_back() {
    let mut engine = engine();
    let chain = chain(&mut engine);
    let slot = trim(&mut engine, chain, -6.0);
    let mut rt = engine.start(config()).unwrap();
    assert!(close(run(&mut engine, &mut rt, 60), 0.5 * db_to_gain(-6.0)));

    engine.set_plugin_off(slot, true).unwrap();
    assert!(close(run(&mut engine, &mut rt, 10), 0.5));
    let state = engine.slot(slot).unwrap();
    assert!(state.off() && !state.is_active());

    // Its settings still change while it is off, and are there when it is
    // on again.
    set_trim(&mut engine, slot, -12.0);
    engine.set_plugin_off(slot, false).unwrap();
    assert!(close(
        run(&mut engine, &mut rt, 60),
        0.5 * db_to_gain(-12.0)
    ));
    assert!(engine.slot(slot).unwrap().is_active());

    // Saved with the session, and started off when opened.
    engine.set_plugin_off(slot, true).unwrap();
    let session = Session::from_json(&engine.to_session().to_json().unwrap()).unwrap();
    assert!(session.chains[0].slots[0].off);
    let mut other = olh_core::Engine::new(Box::new(BuiltinLoader));
    let _rt = other.start(config()).unwrap();
    other.load_session(session);
    assert!(!other.slot(slot).unwrap().is_active());
}

#[test]
fn a_muted_plugin_is_silent_and_keeps_running() {
    let mut engine = engine();
    let chain = chain(&mut engine);
    let slot = trim(&mut engine, chain, 0.0);
    let mut rt = engine.start(config()).unwrap();
    assert!(close(run(&mut engine, &mut rt, 10), 0.5));
    engine.set_plugin_mute(slot, true).unwrap();
    // A 10 ms ramp, then silence.
    assert!(close(run(&mut engine, &mut rt, 20), 0.0));
    assert!(engine.slot(slot).unwrap().is_active());
    engine.set_plugin_mute(slot, false).unwrap();
    assert!(close(run(&mut engine, &mut rt, 20), 0.5));
}

#[test]
fn a_plugin_can_be_given_a_name_of_its_own() {
    let mut engine = engine();
    let chain = chain(&mut engine);
    let slot = trim(&mut engine, chain, 0.0);
    assert_eq!(engine.slot(slot).unwrap().name(), "Trim");
    engine
        .rename_plugin(slot, Some("  Lead trim ".into()))
        .unwrap();
    assert_eq!(engine.slot(slot).unwrap().name(), "Lead trim");
    let session = engine.to_session();
    assert_eq!(
        session.chains[0].slots[0].label.as_deref(),
        Some("Lead trim")
    );
    // An empty name goes back to the plugin's.
    engine.rename_plugin(slot, Some(" ".into())).unwrap();
    assert_eq!(engine.slot(slot).unwrap().name(), "Trim");
}

#[test]
fn a_plugin_keeps_snapshots_of_its_own() {
    let mut engine = engine();
    let chain = chain(&mut engine);
    let slot = trim(&mut engine, chain, -6.0);
    let soft = engine.add_plugin_snapshot(slot, "Soft").unwrap();
    set_trim(&mut engine, slot, 6.0);
    let loud = engine.add_plugin_snapshot(slot, "Loud").unwrap();
    assert_eq!(engine.slot(slot).unwrap().active_snapshot(), Some(loud));

    engine.recall_plugin_snapshot(slot, soft).unwrap();
    assert!((trim_db(&mut engine, slot) + 6.0).abs() < 1e-6);
    assert_eq!(engine.slot(slot).unwrap().active_snapshot(), Some(soft));

    // Update the active one; rename and reorder.
    set_trim(&mut engine, slot, -3.0);
    assert_eq!(
        engine.update_active_plugin_snapshot(slot).unwrap(),
        Some(soft)
    );
    engine.rename_plugin_snapshot(slot, soft, "Verse").unwrap();
    engine.move_plugin_snapshot(slot, loud, 0).unwrap();
    let names: Vec<_> = engine
        .plugin_snapshots(slot)
        .iter()
        .map(|s| s.name.clone())
        .collect();
    assert_eq!(names, ["Loud", "Verse"]);
    set_trim(&mut engine, slot, 0.0);
    engine.recall_plugin_snapshot(slot, soft).unwrap();
    assert!((trim_db(&mut engine, slot) + 3.0).abs() < 1e-6);

    // Saved with the session.
    let session = Session::from_json(&engine.to_session().to_json().unwrap()).unwrap();
    assert_eq!(session.chains[0].slots[0].snapshots.len(), 2);
    assert_eq!(session.chains[0].slots[0].active_snapshot, Some(soft));

    // A copy of the plugin gets copies of its snapshots, with ids of their
    // own; so does a duplicated chain.
    let copy = engine.copy_plugin(slot, chain, 1).unwrap();
    let copied = engine.plugin_snapshots(copy).to_vec();
    assert_eq!(copied.len(), 2);
    assert!(copied.iter().all(|s| s.id != soft && s.id != loud));
    let (twin, _) = engine.duplicate_chain(chain).unwrap();
    let twin_slot = engine.chain(twin).unwrap().slots()[0].id();
    assert!(engine
        .plugin_snapshots(twin_slot)
        .iter()
        .all(|s| s.id != soft && s.id != loud));

    // Deleting one leaves its cues recalling nothing.
    let list = engine.add_cue_list("Show");
    let cue = engine
        .add_cue(
            list,
            None,
            None,
            Cue::new(
                CueId(0),
                "",
                CueAction::PluginSnapshot {
                    slot,
                    snapshot: Some(loud),
                    params: None,
                },
            ),
        )
        .unwrap();
    engine.delete_plugin_snapshot(slot, loud).unwrap();
    assert_eq!(
        engine.cue(cue).unwrap().1.action,
        CueAction::PluginSnapshot {
            slot,
            snapshot: None,
            params: None,
        }
    );
}

#[test]
fn a_plugin_snapshot_cue_can_fade_some_parameters() {
    let mut engine = engine();
    let now = Rc::new(Cell::new(Instant::now()));
    let clock = now.clone();
    engine.set_clock(Box::new(move || clock.get()));
    let chain = chain(&mut engine);
    let slot = trim(&mut engine, chain, -24.0);
    engine.set_param(slot, gain::INVERT, 1.0).unwrap();
    let target = engine.add_plugin_snapshot(slot, "Up").unwrap();
    set_trim(&mut engine, slot, 0.0);
    engine.set_param(slot, gain::INVERT, 0.0).unwrap();
    let start = engine.param_value(slot, gain::GAIN).unwrap();
    let end = gain::db_to_normalized(-24.0);

    let list = engine.add_cue_list("Show");
    let mut cue = Cue::new(
        CueId(0),
        "",
        CueAction::PluginSnapshot {
            slot,
            snapshot: Some(target),
            params: Some(vec![gain::GAIN]),
        },
    );
    cue.fade = 2.0;
    engine.add_cue(list, None, None, cue).unwrap();
    engine.go().unwrap();
    now.set(now.get() + Duration::from_secs(1));
    engine.idle();
    let half = engine.param_value(slot, gain::GAIN).unwrap();
    assert!((half - (start + end) / 2.0).abs() < 1e-6);
    now.set(now.get() + Duration::from_secs(2));
    engine.idle();
    assert!((engine.param_value(slot, gain::GAIN).unwrap() - end).abs() < 1e-6);
    // The parameter left out stays as it was.
    assert_eq!(engine.param_value(slot, gain::INVERT), Some(0.0));
}

#[test]
fn settings_go_from_one_plugin_to_another_of_the_same_kind() {
    let mut engine = engine();
    let chain = chain(&mut engine);
    let a = trim(&mut engine, chain, -9.0);
    let b = trim(&mut engine, chain, 0.0);
    engine.copy_plugin_settings(a, b).unwrap();
    assert!((trim_db(&mut engine, b) + 9.0).abs() < 1e-6);

    // Through a file.
    set_trim(&mut engine, a, 3.0);
    let json = engine.plugin_settings(a).unwrap().to_json().unwrap();
    let settings = PluginSettings::from_json(&json).unwrap();
    assert_eq!(settings.plugin.id, "gain");
    engine.apply_plugin_settings(b, &settings).unwrap();
    assert!((trim_db(&mut engine, b) - 3.0).abs() < 1e-6);

    // Not onto another kind, unless allowed, and then by parameter number.
    let echo = engine
        .add_plugin(chain, None, &builtin::descriptor("delay").unwrap())
        .unwrap();
    assert!(matches!(
        engine.copy_plugin_settings(a, echo),
        Err(EngineError::OtherKind(..))
    ));
    engine.set_allow_settings_across_kinds(true);
    engine.copy_plugin_settings(a, echo).unwrap();
    assert!(
        (engine.param_value(echo, delay::TIME).unwrap() - gain::db_to_normalized(3.0)).abs() < 1e-6
    );
}

#[test]
fn a_plugin_replaced_by_one_of_the_same_kind_keeps_everything() {
    let mut engine = engine();
    let chain = chain(&mut engine);
    let slot = trim(&mut engine, chain, -6.0);
    engine.set_bypass(slot, true).unwrap();
    engine.rename_plugin(slot, Some("Lead".into())).unwrap();
    let mine = engine.add_plugin_snapshot(slot, "Mine").unwrap();
    let warnings = engine
        .replace_plugin(slot, &builtin::descriptor("gain").unwrap())
        .unwrap();
    assert!(warnings.is_empty(), "{warnings:?}");
    let replaced = engine.slot(slot).unwrap();
    assert!(replaced.bypass());
    assert_eq!(replaced.name(), "Lead");
    assert_eq!(replaced.plugin_snapshots()[0].id, mine);
    assert!((trim_db(&mut engine, slot) + 6.0).abs() < 1e-6);
}

#[test]
fn a_plugin_replaced_by_another_kind_starts_afresh() {
    let mut engine = engine();
    let chain = chain(&mut engine);
    let slot = trim(&mut engine, chain, -6.0);
    engine.add_plugin_snapshot(slot, "Mine").unwrap();
    let snapshot = engine.capture_snapshot("Verse");
    engine.set_mapping(
        MidiTrigger::Cc {
            channel: 0,
            controller: 7,
        },
        ControlTarget::Param {
            slot,
            param: gain::GAIN,
        },
    );
    engine.set_mapping(
        MidiTrigger::Cc {
            channel: 0,
            controller: 8,
        },
        ControlTarget::SlotBypass { slot },
    );
    let mut rt = engine.start(config()).unwrap();
    engine
        .replace_plugin(slot, &builtin::descriptor("delay").unwrap())
        .unwrap();
    run(&mut engine, &mut rt, 4);
    let replaced = engine.slot(slot).unwrap();
    assert_eq!(replaced.descriptor().id, "delay");
    assert!(replaced.is_active());
    assert!(replaced.plugin_snapshots().is_empty());
    // Controls of its old parameters are gone; its bypass control stays.
    assert_eq!(engine.mappings().len(), 1);
    let before = engine.param_value(slot, delay::TIME);
    // A global snapshot taken before leaves the new kind's settings alone,
    // but still sets its bypass.
    engine.set_bypass(slot, true).unwrap();
    engine.recall_snapshot(snapshot).unwrap();
    assert_eq!(engine.param_value(slot, delay::TIME), before);
    assert!(!engine.slot(slot).unwrap().bypass());
}

#[test]
fn a_missing_plugin_can_be_replaced() {
    let mut engine = engine();
    let chain = chain(&mut engine);
    let slot = trim(&mut engine, chain, -6.0);
    engine.set_bypass(slot, true).unwrap();
    // Opened where the plugin is not installed.
    let mut session = engine.to_session();
    session.chains[0].slots[0].plugin.id = "not.on.this.computer".into();
    engine.load_session(session);
    assert!(!engine.slot(slot).unwrap().is_loaded());
    engine
        .replace_plugin(slot, &builtin::descriptor("gain").unwrap())
        .unwrap();
    let replaced = engine.slot(slot).unwrap();
    assert!(replaced.is_loaded() && replaced.bypass());
    // Another kind (by id): it starts as it comes.
    assert!(trim_db(&mut engine, slot).abs() < 1e-6);
}

#[test]
fn snapshots_and_cues_switch_plugins_off_and_mute_them() {
    let mut engine = engine();
    let chain = chain(&mut engine);
    let slot = trim(&mut engine, chain, 0.0);
    let snapshot = engine.capture_snapshot("Verse");
    engine.set_plugin_off(slot, true).unwrap();
    engine.set_plugin_mute(slot, true).unwrap();
    engine.recall_snapshot(snapshot).unwrap();
    let state = engine.slot(slot).unwrap();
    assert!(!state.off() && !state.mute());

    let list = engine.add_cue_list("Show");
    engine
        .add_cue(
            list,
            None,
            None,
            Cue::new(
                CueId(0),
                "",
                CueAction::State {
                    target: CueTarget::Plugin { slot },
                    bypass: None,
                    off: Some(true),
                    mute: Some(true),
                    midi_mute: None,
                },
            ),
        )
        .unwrap();
    engine.go().unwrap();
    let state = engine.slot(slot).unwrap();
    assert!(state.off() && state.mute());

    // From a controller: the on/off control is lit while it processes.
    let button = MidiTrigger::Note {
        channel: 0,
        note: 40,
    };
    engine.set_mapping(button, ControlTarget::SlotOff { slot });
    engine.handle_midi(&[0x90, 40, 100]);
    assert!(!engine.slot(slot).unwrap().off());
}

/// A plugin that cannot take back its saved state (it was updated since,
/// say): saving the show again must not write its defaults over the
/// settings in the file. Once it is really changed, the new state is saved.
#[test]
fn a_state_a_plugin_rejects_is_kept_until_the_plugin_is_changed() {
    let mut engine = Engine::new(Box::new(BuiltinLoader));
    let chain = engine.add_chain("Vox", 1);
    let slot = engine
        .add_plugin(chain, None, &olh_core::builtin::descriptor("gain").unwrap())
        .unwrap();
    let mut session = engine.to_session();
    let unreadable = vec![0xDE, 0xAD, 0xBE];
    session.chains[0].slots[0].state = Some(olh_core::session::Blob(unreadable.clone()));
    let warnings = engine.load_session(session);
    assert!(
        warnings.iter().any(|w| w.contains("could not be restored")),
        "{warnings:?}"
    );
    // Saved again untouched: the file's state, not the defaults.
    let saved = engine.to_session();
    assert_eq!(
        saved.chains[0].slots[0].state.as_ref().map(|b| b.0.clone()),
        Some(unreadable.clone())
    );
    // Changed by hand: what it has now.
    engine
        .set_param(slot, olh_core::builtin::gain::GAIN, 0.25)
        .unwrap();
    let saved = engine.to_session();
    let state = saved.chains[0].slots[0].state.as_ref().unwrap().0.clone();
    assert_ne!(state, unreadable);
}
