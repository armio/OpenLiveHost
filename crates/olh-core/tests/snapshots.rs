//! Global snapshots: what they store, what their filter lets a recall put
//! back, plugins added after them, folders, and next and previous.

use std::cell::Cell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use olh_core::builtin::{self, gain, BuiltinLoader};
use olh_core::midi::{ControlTarget, MidiTrigger};
use olh_core::{
    ChainId, Cue, CueAction, CueId, Dest, Engine, NewPluginFilter, RecallMode, Route, Session,
    SlotId, SnapshotFilter, SnapshotItem, SnapshotOptions, SnapshotPart, Source, UnknownPlugins,
};

fn engine() -> Engine {
    Engine::new(Box::new(BuiltinLoader))
}

fn trim(engine: &mut Engine, chain: ChainId) -> SlotId {
    engine
        .add_plugin(chain, None, &builtin::descriptor("gain").unwrap())
        .unwrap()
}

fn set_trim(engine: &mut Engine, slot: SlotId, db: f64) {
    engine
        .set_param(slot, gain::GAIN, gain::db_to_normalized(db))
        .unwrap();
}

fn trim_db(engine: &mut Engine, slot: SlotId) -> f64 {
    gain::normalized_to_db(engine.param_value(slot, gain::GAIN).unwrap())
}

fn chain_names(engine: &Engine) -> Vec<String> {
    engine
        .chains()
        .iter()
        .map(|c| c.name().to_string())
        .collect()
}

fn slot_order(engine: &Engine, chain: ChainId) -> Vec<SlotId> {
    engine
        .chain(chain)
        .unwrap()
        .slots()
        .iter()
        .map(|s| s.id())
        .collect()
}

fn feed(from: ChainId, to: ChainId) -> Route {
    Route::new(
        Source::Chain {
            chain: from,
            channel: 0,
        },
        Dest::Chain {
            chain: to,
            channel: 0,
        },
    )
}

fn skipping(parts: &[SnapshotPart]) -> SnapshotFilter {
    let mut filter = SnapshotFilter::default();
    for &part in parts {
        filter.set_part(part, false);
    }
    filter
}

#[test]
fn a_snapshot_puts_back_names_order_routing_and_tempo() {
    let mut engine = engine();
    let a = engine.add_chain("Vox", 1);
    let b = engine.add_chain("Keys", 1);
    let first = trim(&mut engine, a);
    let second = trim(&mut engine, a);
    engine.add_route(feed(a, b)).unwrap();
    engine.set_tempo(90.0);
    let snapshot = engine.capture_snapshot("Song");

    engine.rename_chain(a, "Lead").unwrap();
    engine.move_chain(b, 0).unwrap();
    engine.move_plugin(second, a, 0).unwrap();
    engine.remove_route(
        Source::Chain {
            chain: a,
            channel: 0,
        },
        Dest::Chain {
            chain: b,
            channel: 0,
        },
    );
    engine.add_route(feed(b, a)).unwrap();
    engine.set_tempo(128.0);

    engine.recall_snapshot(snapshot).unwrap();
    assert_eq!(chain_names(&engine), ["Vox", "Keys"]);
    assert_eq!(slot_order(&engine, a), [first, second]);
    assert_eq!(engine.routes(), [feed(a, b)]);
    assert_eq!(engine.tempo(), 90.0);
}

#[test]
fn the_filter_says_which_parts_a_recall_puts_back() {
    let mut engine = engine();
    let chain = engine.add_chain("Vox", 1);
    let slot = trim(&mut engine, chain);
    engine.set_tempo(100.0);
    let snapshot = engine.capture_snapshot("Verse");
    engine
        .set_snapshot_filter(
            snapshot,
            skipping(&[
                SnapshotPart::Gains,
                SnapshotPart::Tempo,
                SnapshotPart::ChainNames,
            ]),
        )
        .unwrap();

    engine.set_chain_output_gain_db(chain, -12.0).unwrap();
    engine.set_bypass(slot, true).unwrap();
    engine.set_tempo(140.0);
    engine.rename_chain(chain, "Choir").unwrap();
    set_trim(&mut engine, slot, 6.0);

    engine.recall_snapshot(snapshot).unwrap();
    let c = engine.chain(chain).unwrap();
    // Left alone: gains, tempo, name.
    assert_eq!(c.output_gain_db(), -12.0);
    assert_eq!(engine.tempo(), 140.0);
    assert_eq!(c.name(), "Choir");
    // Put back: bypass and the plugin's settings.
    assert!(!engine.slot(slot).unwrap().bypass());
    assert!(trim_db(&mut engine, slot).abs() < 1e-6);

    // Without plugin settings, the trim stays too.
    engine
        .set_snapshot_filter(snapshot, skipping(&[SnapshotPart::PluginSettings]))
        .unwrap();
    set_trim(&mut engine, slot, 6.0);
    engine.recall_snapshot(snapshot).unwrap();
    assert!((trim_db(&mut engine, slot) - 6.0).abs() < 1e-6);
    // The filter is saved with the snapshot.
    let session = Session::from_json(&engine.to_session().to_json().unwrap()).unwrap();
    assert_eq!(
        session.snapshots[0].filter.skip,
        [SnapshotPart::PluginSettings]
    );
}

#[test]
fn a_chain_left_out_keeps_its_settings_and_its_plugins_are_left_out_one_by_one() {
    let mut engine = engine();
    let chain = engine.add_chain("Vox", 1);
    let kept = trim(&mut engine, chain);
    let recalled = trim(&mut engine, chain);
    let snapshot = engine.capture_snapshot("Verse");
    let mut filter = SnapshotFilter::default();
    filter.set_chain(chain, false);
    filter.set_plugin(kept, false);
    engine.set_snapshot_filter(snapshot, filter).unwrap();

    engine.set_chain_output_gain_db(chain, -12.0).unwrap();
    engine.set_chain_mute(chain, true).unwrap();
    set_trim(&mut engine, kept, 6.0);
    set_trim(&mut engine, recalled, 6.0);

    engine.recall_snapshot(snapshot).unwrap();
    let c = engine.chain(chain).unwrap();
    assert_eq!(c.output_gain_db(), -12.0);
    assert!(c.mute());
    assert!((trim_db(&mut engine, kept) - 6.0).abs() < 1e-6);
    assert!(trim_db(&mut engine, recalled).abs() < 1e-6);

    // Snapshot-safe wins over any filter.
    engine
        .set_snapshot_filter(snapshot, SnapshotFilter::default())
        .unwrap();
    engine.set_slot_snapshot_safe(recalled, true).unwrap();
    set_trim(&mut engine, recalled, 6.0);
    engine.recall_snapshot(snapshot).unwrap();
    assert!((trim_db(&mut engine, recalled) - 6.0).abs() < 1e-6);
    assert_eq!(engine.chain(chain).unwrap().output_gain_db(), 0.0);
}

#[test]
fn new_snapshots_start_with_the_default_filter() {
    let mut engine = engine();
    engine.add_chain("Vox", 1);
    let filter = skipping(&[SnapshotPart::Tempo]);
    engine.set_default_snapshot_filter(filter.clone());
    let snapshot = engine.capture_snapshot("Verse");
    assert_eq!(engine.snapshot(snapshot).unwrap().filter, filter);
    let session = Session::from_json(&engine.to_session().to_json().unwrap()).unwrap();
    assert_eq!(session.default_snapshot_filter, filter);
}

#[test]
fn plugins_added_after_a_snapshot_are_left_or_bypassed() {
    let mut engine = engine();
    let chain = engine.add_chain("Vox", 1);
    trim(&mut engine, chain);
    let snapshot = engine.capture_snapshot("Verse");
    let added = trim(&mut engine, chain);

    engine.recall_snapshot(snapshot).unwrap();
    assert!(!engine.slot(added).unwrap().bypass());

    engine.set_snapshot_options(SnapshotOptions {
        unknown_plugins: UnknownPlugins::Bypass,
        ..Default::default()
    });
    engine.recall_snapshot(snapshot).unwrap();
    assert!(engine.slot(added).unwrap().bypass());

    // Not when the snapshot leaves it, or bypass, alone.
    engine.set_bypass(added, false).unwrap();
    engine
        .set_snapshot_filter(snapshot, skipping(&[SnapshotPart::Processing]))
        .unwrap();
    engine.recall_snapshot(snapshot).unwrap();
    assert!(!engine.slot(added).unwrap().bypass());

    // Updating the snapshot makes it known.
    engine
        .set_snapshot_filter(snapshot, SnapshotFilter::default())
        .unwrap();
    engine.update_snapshot(snapshot).unwrap();
    engine.recall_snapshot(snapshot).unwrap();
    assert!(!engine.slot(added).unwrap().bypass());
}

#[test]
fn new_plugins_are_filtered_in_existing_snapshots_as_the_options_say() {
    let mut engine = engine();
    let a = engine.add_chain("Vox", 1);
    let b = engine.add_chain("Keys", 1);
    let left_out = engine.capture_snapshot("Chain left out");
    let mut filter = SnapshotFilter::default();
    filter.set_chain(a, false);
    engine.set_snapshot_filter(left_out, filter).unwrap();
    let plain = engine.capture_snapshot("Plain");
    let filters = |engine: &Engine, slot| {
        [left_out, plain].map(|s| engine.snapshot(s).unwrap().filter.recalls_plugin(slot))
    };

    // Recalled everywhere, the default.
    let one = trim(&mut engine, a);
    assert_eq!(filters(&engine, one), [true, true]);

    engine.set_snapshot_options(SnapshotOptions {
        new_plugins: NewPluginFilter::Filtered,
        ..Default::default()
    });
    let two = trim(&mut engine, b);
    assert_eq!(filters(&engine, two), [false, false]);

    engine.set_snapshot_options(SnapshotOptions {
        new_plugins: NewPluginFilter::SameAsChain,
        ..Default::default()
    });
    let three = trim(&mut engine, a);
    let four = trim(&mut engine, b);
    assert_eq!(filters(&engine, three), [false, true]);
    assert_eq!(filters(&engine, four), [true, true]);

    // A copy is a new plugin too.
    let copy = engine.copy_plugin(three, a, 0).unwrap();
    assert_eq!(filters(&engine, copy), [false, true]);

    // A plugin that is gone is forgotten by the filters.
    engine.remove_plugin(three).unwrap();
    assert!(!engine
        .snapshot(left_out)
        .unwrap()
        .filter
        .skip_plugins
        .contains(&three));
}

#[test]
fn plugin_order_comes_back_around_plugins_it_does_not_know() {
    let mut engine = engine();
    let chain = engine.add_chain("Vox", 1);
    let a = trim(&mut engine, chain);
    let b = trim(&mut engine, chain);
    let c = trim(&mut engine, chain);
    let snapshot = engine.capture_snapshot("Verse");
    // Reversed, with a new plugin in the middle.
    engine.move_plugin(c, chain, 0).unwrap();
    engine.move_plugin(a, chain, 2).unwrap();
    let new = engine
        .add_plugin(chain, Some(1), &builtin::descriptor("gain").unwrap())
        .unwrap();
    assert_eq!(slot_order(&engine, chain), [c, new, b, a]);
    engine.recall_snapshot(snapshot).unwrap();
    assert_eq!(slot_order(&engine, chain), [a, new, b, c]);

    // Not when the order is left out.
    engine.move_plugin(c, chain, 0).unwrap();
    engine
        .set_snapshot_filter(snapshot, skipping(&[SnapshotPart::Order]))
        .unwrap();
    engine.recall_snapshot(snapshot).unwrap();
    assert_eq!(slot_order(&engine, chain)[0], c);
}

#[test]
fn routing_into_a_chain_left_out_stays_as_it_is() {
    let mut engine = engine();
    let a = engine.add_chain("A", 1);
    let b = engine.add_chain("B", 1);
    let c = engine.add_chain("C", 1);
    engine.add_route(feed(a, b)).unwrap();
    let snapshot = engine.capture_snapshot("Verse");
    let mut filter = SnapshotFilter::default();
    filter.set_chain(c, false);
    engine.set_snapshot_filter(snapshot, filter).unwrap();

    engine.add_route(feed(a, c)).unwrap();
    engine.add_route(feed(b, c)).unwrap();
    engine.recall_snapshot(snapshot).unwrap();
    // Into C: kept. A into B: put back.
    let routes = engine.routes();
    assert!(routes.contains(&feed(a, b)));
    assert!(routes.contains(&feed(a, c)));
    assert!(routes.contains(&feed(b, c)));

    // With routing left out, nothing changes.
    engine
        .set_snapshot_filter(snapshot, skipping(&[SnapshotPart::AudioRouting]))
        .unwrap();
    engine.remove_route(
        Source::Chain {
            chain: a,
            channel: 0,
        },
        Dest::Chain {
            chain: b,
            channel: 0,
        },
    );
    engine.recall_snapshot(snapshot).unwrap();
    assert!(!engine.routes().contains(&feed(a, b)));
}

#[test]
fn older_snapshots_leave_what_they_did_not_store_alone() {
    let mut engine = engine();
    let a = engine.add_chain("Vox", 1);
    let b = engine.add_chain("Keys", 1);
    let first = trim(&mut engine, a);
    let second = trim(&mut engine, a);
    let mut session = engine.to_session();
    // A snapshot as an older version stored it: no names, order, routing
    // or tempo.
    session.snapshots = vec![serde_json::from_str(&format!(
        r#"{{"id": 50, "name": "Old", "chains": [
            {{"chain": {a}, "output_gain_db": -6.0,
              "slots": [{{"slot": {second}}}, {{"slot": {first}}}]}}]}}"#
    ))
    .unwrap()];
    engine.load_session(session);
    engine.rename_chain(a, "Lead").unwrap();
    engine.move_chain(b, 0).unwrap();
    engine.set_tempo(77.0);
    engine.add_route(feed(a, b)).unwrap();

    engine.recall_snapshot(olh_core::SnapshotId(50)).unwrap();
    assert_eq!(engine.chain(a).unwrap().output_gain_db(), -6.0);
    assert_eq!(chain_names(&engine), ["Keys", "Lead"]);
    assert_eq!(slot_order(&engine, a), [first, second]);
    assert_eq!(engine.tempo(), 77.0);
    assert_eq!(engine.routes(), [feed(a, b)]);
}

#[test]
fn a_missing_plugin_is_known_to_the_snapshots_taken_with_it() {
    let mut engine = engine();
    let chain = engine.add_chain("Vox", 1);
    trim(&mut engine, chain);
    let missing = trim(&mut engine, chain);
    let mut session = engine.to_session();
    session.chains[0].slots[1].plugin.id = "not.on.this.computer".into();
    engine.load_session(session);
    assert!(!engine.slot(missing).unwrap().is_loaded());

    engine.set_snapshot_options(SnapshotOptions {
        unknown_plugins: UnknownPlugins::Bypass,
        ..Default::default()
    });
    let snapshot = engine.capture_snapshot("Verse");
    let stored = &engine.snapshot(snapshot).unwrap().chains[0].slots;
    assert_eq!(stored.len(), 2);
    engine.recall_snapshot(snapshot).unwrap();
    assert!(!engine.slot(missing).unwrap().bypass());
}

#[test]
fn next_and_previous_walk_the_list_as_it_is_shown() {
    let mut engine = engine();
    engine.add_chain("Vox", 1);
    let one = engine.capture_snapshot("One");
    let two = engine.capture_snapshot("Two");
    let three = engine.capture_snapshot("Three");
    // Nothing recalled yet: previous does nothing, next is the first.
    assert_eq!(engine.recall_previous_snapshot(), None);
    assert_eq!(engine.recall_next_snapshot(), Some(one));
    assert_eq!(engine.recall_next_snapshot(), Some(two));
    assert_eq!(engine.recall_next_snapshot(), Some(three));
    assert_eq!(engine.recall_next_snapshot(), None);
    assert_eq!(engine.last_recalled_snapshot(), Some(three));
    assert_eq!(engine.recall_previous_snapshot(), Some(two));

    // A folder moved to the top comes first.
    let folder = engine.add_snapshot_folder("Encore");
    engine.move_snapshot(three, Some(folder), 0).unwrap();
    engine.move_snapshot_folder(folder, 0).unwrap();
    assert_eq!(
        engine.snapshot_items(),
        [
            SnapshotItem::Folder(folder, vec![three]),
            SnapshotItem::Snapshot(one),
            SnapshotItem::Snapshot(two),
        ]
    );
    assert_eq!(engine.recall_previous_snapshot(), Some(one));
    assert_eq!(engine.recall_previous_snapshot(), Some(three));

    // From a controller.
    let next = MidiTrigger::Note {
        channel: 0,
        note: 60,
    };
    engine.set_mapping(next, ControlTarget::NextSnapshot);
    engine.handle_midi(&[0x90, 60, 100]);
    assert_eq!(engine.last_recalled_snapshot(), Some(one));
}

#[test]
fn folders_keep_their_snapshots_together_and_are_saved() {
    let mut engine = engine();
    engine.add_chain("Vox", 1);
    let one = engine.capture_snapshot("One");
    let two = engine.capture_snapshot("Two");
    let three = engine.capture_snapshot("Three");
    let folder = engine.add_snapshot_folder("Act 1");
    // An empty folder is shown at the end.
    assert_eq!(
        engine.snapshot_items().last(),
        Some(&SnapshotItem::Folder(folder, vec![]))
    );
    engine.move_snapshot(three, Some(folder), 0).unwrap();
    engine.move_snapshot(one, Some(folder), 0).unwrap();
    assert_eq!(
        engine.snapshot_items(),
        [
            SnapshotItem::Snapshot(two),
            SnapshotItem::Folder(folder, vec![one, three]),
        ]
    );
    // Out of the folder, to the top of the list.
    engine.move_snapshot(three, None, 0).unwrap();
    assert_eq!(
        engine.snapshot_items(),
        [
            SnapshotItem::Snapshot(three),
            SnapshotItem::Snapshot(two),
            SnapshotItem::Folder(folder, vec![one]),
        ]
    );
    engine.rename_snapshot_folder(folder, "Encore").unwrap();
    engine.set_snapshot_folder_collapsed(folder, true).unwrap();

    let session = Session::from_json(&engine.to_session().to_json().unwrap()).unwrap();
    let mut other = olh_core::Engine::new(Box::new(BuiltinLoader));
    other.load_session(session);
    assert_eq!(other.snapshot_items(), engine.snapshot_items());
    assert_eq!(other.snapshot_folders()[0].name, "Encore");
    assert!(other.snapshot_folders()[0].collapsed);

    // Removing a folder keeps its snapshots.
    other.remove_snapshot_folder(folder).unwrap();
    assert_eq!(other.snapshots().len(), 3);
    assert!(other.snapshots().iter().all(|s| s.folder.is_none()));
}

#[test]
fn update_keeps_the_name_filter_and_folder() {
    let mut engine = engine();
    let chain = engine.add_chain("Vox", 1);
    let slot = trim(&mut engine, chain);
    let snapshot = engine.capture_snapshot("Verse");
    let folder = engine.add_snapshot_folder("Act 1");
    engine.move_snapshot(snapshot, Some(folder), 0).unwrap();
    let filter = skipping(&[SnapshotPart::Tempo]);
    engine
        .set_snapshot_filter(snapshot, filter.clone())
        .unwrap();

    // Nothing recalled yet: nothing to update.
    assert_eq!(engine.update_last_snapshot(), None);
    engine.recall_snapshot(snapshot).unwrap();
    set_trim(&mut engine, slot, -6.0);
    assert_eq!(engine.update_last_snapshot(), Some(snapshot));
    set_trim(&mut engine, slot, 0.0);
    engine.recall_snapshot(snapshot).unwrap();
    assert!((trim_db(&mut engine, slot) + 6.0).abs() < 1e-6);
    let stored = engine.snapshot(snapshot).unwrap();
    assert_eq!(stored.name, "Verse");
    assert_eq!(stored.filter, filter);
    assert_eq!(stored.folder, Some(folder));
}

#[test]
fn a_faded_recall_keeps_to_the_filter_and_fades_the_tempo() {
    let mut engine = engine();
    let now = Rc::new(Cell::new(Instant::now()));
    let clock = now.clone();
    engine.set_clock(Box::new(move || clock.get()));
    let chain = engine.add_chain("Vox", 1);
    engine.set_tempo(100.0);
    engine.set_chain_output_gain_db(chain, -20.0).unwrap();
    let snapshot = engine.capture_snapshot("Verse");
    engine
        .set_snapshot_filter(snapshot, skipping(&[SnapshotPart::Gains]))
        .unwrap();
    engine.set_tempo(120.0);
    engine.set_chain_output_gain_db(chain, 0.0).unwrap();

    let list = engine.add_cue_list("Show");
    let mut cue = Cue::new(
        CueId(0),
        "Fade",
        CueAction::Snapshot {
            snapshot: Some(snapshot),
        },
    );
    cue.fade = 2.0;
    engine.add_cue(list, None, None, cue).unwrap();
    engine.go().unwrap();
    now.set(now.get() + Duration::from_secs(1));
    engine.idle();
    assert!((engine.tempo() - 110.0).abs() < 1e-6);
    now.set(now.get() + Duration::from_secs(2));
    engine.idle();
    assert!((engine.tempo() - 100.0).abs() < 1e-6);
    // Gains were left out.
    assert_eq!(engine.chain(chain).unwrap().output_gain_db(), 0.0);
    assert_eq!(engine.last_recalled_snapshot(), Some(snapshot));
}

#[test]
fn full_state_can_be_left_out_for_parameters_only() {
    let mut engine = engine();
    let chain = engine.add_chain("Vox", 1);
    let slot = trim(&mut engine, chain);
    engine.set_recall_mode(RecallMode::FullState);
    set_trim(&mut engine, slot, -3.0);
    let snapshot = engine.capture_snapshot("Verse");
    engine
        .set_snapshot_filter(snapshot, skipping(&[SnapshotPart::PluginState]))
        .unwrap();
    set_trim(&mut engine, slot, 9.0);
    engine.recall_snapshot(snapshot).unwrap();
    assert!((trim_db(&mut engine, slot) + 3.0).abs() < 1e-6);
}

/// A session file with a number too big for its field (damaged, or edited
/// by hand): it opens, and what is saved from it opens again. Before, the
/// value became infinity, was saved as `null`, and the saved show no
/// longer opened.
#[test]
fn what_is_saved_from_a_damaged_file_opens_again() {
    let mut engine = Engine::new(Box::new(BuiltinLoader));
    let chain = engine.add_chain("Vox", 1);
    engine.capture_snapshot("Verse");
    let text = engine.to_session().to_json().unwrap();
    let mut json: serde_json::Value = serde_json::from_str(&text).unwrap();
    json["snapshots"][0]["chains"][0]["output_gain_db"] = serde_json::json!(1e300);
    let session = Session::from_json(&json.to_string()).unwrap();
    engine.load_session(session);
    let saved = engine.to_session().to_json().unwrap();
    let reopened = Session::from_json(&saved).expect("the saved show opens again");
    engine.load_session(reopened);
    let verse = engine.snapshots()[0].id;
    engine.recall_snapshot(verse).unwrap();
    assert!(engine.chain(chain).unwrap().output_gain_db().is_finite());
    // And a file that would not open again is never written.
    let dir = std::env::temp_dir().join(format!("olh-save-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("show.olh");
    engine.to_session().save(&path).unwrap();
    assert!(Session::load(&path).is_ok());
    let _ = std::fs::remove_dir_all(&dir);
}
