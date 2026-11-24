use serde_json::json;

use super::*;
use crate::builtin::BuiltinLoader;
use crate::graph::AudioConfig;

fn show() -> (Engine, BareHost) {
    (Engine::new(Box::new(BuiltinLoader)), BareHost::default())
}

fn run(engine: &mut Engine, host: &mut BareHost, command: Value) -> Value {
    let name = command["command"].clone();
    match run_json(engine, host, command) {
        Ok(reply) => reply,
        Err(err) => panic!("{name}: {err}"),
    }
}

fn fails(engine: &mut Engine, host: &mut BareHost, command: Value) -> String {
    run_json(engine, host, command).expect_err("it should fail")
}

fn temp_file(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("olh-control-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir.join(name)
}

/// What a person builds in the app, built by commands alone, saved, and
/// opened again.
#[test]
fn a_show_can_be_built_saved_and_opened_by_commands() {
    let (mut engine, mut host) = show();
    let vox = run(
        &mut engine,
        &mut host,
        json!({"command": "add_chain", "name": "Vox", "inputs": 1, "outputs": 2}),
    );
    assert_eq!(vox["name"], "Vox");
    let trim = run(
        &mut engine,
        &mut host,
        json!({"command": "add_plugin", "chain": "Vox", "plugin": "trim"}),
    );
    assert_eq!(trim["plugin"], "Trim");
    run(
        &mut engine,
        &mut host,
        json!({"command": "set_chain_input", "chain": "Vox", "first": 0}),
    );
    run(
        &mut engine,
        &mut host,
        json!({"command": "set_chain_output", "chain": "Vox", "first": 0}),
    );
    let set = run(
        &mut engine,
        &mut host,
        json!({"command": "set_param", "slot": "Vox/Trim", "param": "gain", "text": "-6 dB"}),
    );
    assert_eq!(set["text"], "-6.0", "{set}");
    let chain = run(
        &mut engine,
        &mut host,
        json!({"command": "set_chain", "chain": "Vox", "output_gain_db": -3.0, "mute": true}),
    );
    assert_eq!(chain["mute"], true);
    assert_eq!(chain["output_gain_db"], -3.0);
    assert_eq!(chain["input"], 0);

    let verse = run(
        &mut engine,
        &mut host,
        json!({"command": "capture_snapshot", "name": "Verse"}),
    );
    run(
        &mut engine,
        &mut host,
        json!({"command": "add_snapshot_cue", "snapshot": "Verse"}),
    );
    let cue = run(
        &mut engine,
        &mut host,
        json!({
            "command": "add_cue",
            "cue": {"type": "gain", "chain": vox["chain"], "output_gain_db": -10.0, "fade": 2.0, "name": "Down", "number": "2"},
        }),
    );
    let list = run(&mut engine, &mut host, json!({"command": "get_cue_list"}));
    assert_eq!(list["cues"].as_array().unwrap().len(), 2);
    assert_eq!(list["cues"][1]["name"], "Down", "the group takes the name");
    assert_eq!(
        list["cues"][1]["cues"][0]["fade"], 2.0,
        "the cue keeps its fade"
    );
    assert!(cue["group"].is_number());

    let path = temp_file("built.olh");
    let saved = run(
        &mut engine,
        &mut host,
        json!({"command": "save_session", "path": path}),
    );
    assert_eq!(saved["path"], json!(path));

    let (mut again, mut host2) = show();
    let opened = run(
        &mut again,
        &mut host2,
        json!({"command": "open_session", "path": path}),
    );
    assert_eq!(opened["chains"][0]["name"], "Vox");
    assert_eq!(opened["chains"][0]["inputs"], 1);
    assert_eq!(opened["chains"][0]["plugins"][0]["plugin"], "Trim");
    assert_eq!(opened["snapshots"][0]["id"], verse["snapshot"]);
    let param = run(
        &mut again,
        &mut host2,
        json!({"command": "get_param", "slot": "Trim", "param": "Gain"}),
    );
    assert_eq!(param["text"], "-6.0");
    // GO fires the cues.
    let go = run(&mut again, &mut host2, json!({"command": "go"}));
    assert_eq!(go["last_fired"]["title"], "Verse");
}

#[test]
fn unsaved_changes_are_not_thrown_away_unless_asked() {
    let (mut engine, mut host) = show();
    run(&mut engine, &mut host, json!({"command": "add_chain"}));
    let err = fails(&mut engine, &mut host, json!({"command": "new_session"}));
    assert!(err.contains("unsaved"), "{err}");
    assert_eq!(engine.chains().len(), 1);
    run(
        &mut engine,
        &mut host,
        json!({"command": "new_session", "discard_changes": true}),
    );
    assert!(engine.chains().is_empty());
}

#[test]
fn things_are_found_by_id_or_name_and_ambiguity_is_explained() {
    let (mut engine, mut host) = show();
    for name in ["Gtr", "Keys"] {
        run(
            &mut engine,
            &mut host,
            json!({"command": "add_chain", "name": name}),
        );
        run(
            &mut engine,
            &mut host,
            json!({"command": "add_plugin", "chain": name, "plugin": "Trim"}),
        );
    }
    let err = fails(
        &mut engine,
        &mut host,
        json!({"command": "get_plugin", "slot": "Trim"}),
    );
    assert!(
        err.contains("Gtr/Trim") && err.contains("Keys/Trim"),
        "{err}"
    );
    let keys = run(
        &mut engine,
        &mut host,
        json!({"command": "get_plugin", "slot": "keys/trim"}),
    );
    assert_eq!(keys["plugin"], "Trim");
    // By id, and by a name given its own.
    let id = keys["slot"].as_u64().unwrap();
    run(
        &mut engine,
        &mut host,
        json!({"command": "rename_plugin", "slot": id, "name": "Keys Level"}),
    );
    let renamed = run(
        &mut engine,
        &mut host,
        json!({"command": "get_plugin", "slot": "Keys Level"}),
    );
    assert_eq!(renamed["slot"], id);
    let err = fails(
        &mut engine,
        &mut host,
        json!({"command": "get_chain", "chain": "Drums"}),
    );
    assert!(
        err.contains("Gtr") && err.contains("Keys"),
        "names what there is: {err}"
    );
}

#[test]
fn mistakes_in_a_command_are_explained() {
    let (mut engine, mut host) = show();
    let err = fails(&mut engine, &mut host, json!({"command": "add_chian"}));
    assert!(err.contains("add_chain"), "{err}");
    let err = fails(
        &mut engine,
        &mut host,
        json!({"command": "add_chain", "nmae": "Vox"}),
    );
    assert!(
        err.contains("unknown field") && err.contains("nmae"),
        "{err}"
    );
    let err = fails(
        &mut engine,
        &mut host,
        json!({"command": "rename_chain", "chain": 1}),
    );
    assert!(
        err.contains("missing field") || err.contains("no chain"),
        "{err}"
    );
    let err = fails(&mut engine, &mut host, json!({"name": "Vox"}));
    assert!(err.contains("\"command\""), "{err}");
    let err = fails(
        &mut engine,
        &mut host,
        json!({"command": "add_plugin", "chain": 99, "plugin": "Trim"}),
    );
    assert!(err.contains("99"), "{err}");
    let err = fails(
        &mut engine,
        &mut host,
        json!({"command": "open_editor", "slot": 1}),
    );
    assert!(err.contains("no plugin") || err.contains("app"), "{err}");
}

#[test]
fn every_command_in_the_catalogue_is_one_the_parser_knows() {
    let commands = catalogue();
    assert!(commands.len() > 120, "{}", commands.len());
    let mut names = std::collections::HashSet::new();
    for info in &commands {
        assert!(names.insert(info.name), "{} twice", info.name);
        assert!(!info.doc.is_empty(), "{} has no description", info.name);
        // A name serde does not know is "unknown variant"; a known one
        // without its arguments is "missing field", or parses.
        if let Err(err) = serde_json::from_value::<Command>(json!({"command": info.name})) {
            assert!(
                !err.to_string().contains("unknown variant"),
                "{}: {err}",
                info.name
            );
        }
        let schema = info.input_schema();
        let properties = schema["properties"].as_object().unwrap();
        for required in schema["required"].as_array().unwrap() {
            assert!(properties.contains_key(required.as_str().unwrap()));
        }
        for arg in &info.args {
            assert!(
                !arg.doc.is_empty(),
                "{}.{} has no description",
                info.name,
                arg.name
            );
        }
    }
}

#[test]
fn cues_and_routes_are_changed_field_by_field() {
    let (mut engine, mut host) = show();
    run(
        &mut engine,
        &mut host,
        json!({"command": "add_chain", "name": "Vox"}),
    );
    let added = run(
        &mut engine,
        &mut host,
        json!({"command": "add_cue", "cue": {"type": "gain", "chain": 1, "output_gain_db": -6.0}}),
    );
    let cue = added["cue"].clone();
    let changed = run(
        &mut engine,
        &mut host,
        json!({"command": "update_cue", "cue": cue, "changes": {"fade": 2.5, "output_gain_db": -3.0, "colour": "red"}}),
    );
    assert_eq!(changed["cue"]["fade"], 2.5);
    assert_eq!(changed["cue"]["output_gain_db"], -3.0);
    let notes = changed["not_applied"].to_string();
    assert!(notes.contains("colour"), "{changed}");

    run(
        &mut engine,
        &mut host,
        json!({"command": "add_plugin", "chain": "Vox", "plugin": "Test Synth"}),
    );
    let midi = run(&mut engine, &mut host, json!({"command": "get_midi"}));
    let route = midi["routes"][0]["id"].clone();
    assert!(route.is_number(), "an instrument gets a route: {midi}");
    let changed = run(
        &mut engine,
        &mut host,
        json!({"command": "update_midi_route", "route": route, "changes": {"enabled": false}}),
    );
    assert_eq!(changed["route"]["enabled"], false);
    let err = fails(
        &mut engine,
        &mut host,
        json!({"command": "update_midi_route", "route": route, "changes": {"id": 99}}),
    );
    assert!(err.contains("id"), "{err}");
}

#[test]
fn a_switch_parameter_is_set_by_what_it_shows() {
    let (mut engine, mut host) = show();
    run(
        &mut engine,
        &mut host,
        json!({"command": "add_chain", "name": "A"}),
    );
    run(
        &mut engine,
        &mut host,
        json!({"command": "add_plugin", "chain": "A", "plugin": "Trim"}),
    );
    let set = run(
        &mut engine,
        &mut host,
        json!({"command": "set_param", "slot": "Trim", "param": "mute", "text": "on"}),
    );
    assert_eq!(set["value"], 1.0);
    assert_eq!(set["text"], "On");
    let err = fails(
        &mut engine,
        &mut host,
        json!({"command": "set_param", "slot": "Trim", "param": "mute", "text": "loud"}),
    );
    assert!(err.contains("On") && err.contains("Off"), "{err}");
    let err = fails(
        &mut engine,
        &mut host,
        json!({"command": "set_param", "slot": "Trim", "param": "Gain", "text": "+90 dB"}),
    );
    assert!(err.contains("outside"), "{err}");
}

#[test]
fn a_batch_stops_at_the_first_failure_unless_told_otherwise() {
    let (mut engine, mut host) = show();
    let reply = run(
        &mut engine,
        &mut host,
        json!({"command": "batch", "commands": [
            {"command": "add_chain", "name": "A"},
            {"command": "rename_chain", "chain": "Nope", "name": "B"},
            {"command": "add_chain", "name": "C"},
        ]}),
    );
    assert_eq!(reply["results"].as_array().unwrap().len(), 2);
    assert!(reply["error"].is_string());
    assert_eq!(engine.chains().len(), 1);
    let reply = run(
        &mut engine,
        &mut host,
        json!({"command": "batch", "keep_going": true, "commands": [
            {"command": "rename_chain", "chain": "Nope", "name": "B"},
            {"command": "add_chain", "name": "C"},
        ]}),
    );
    assert_eq!(reply["results"].as_array().unwrap().len(), 2);
    assert_eq!(engine.chains().len(), 2);
}

#[test]
fn midi_sent_by_a_command_plays_an_instrument() {
    let (mut engine, mut host) = show();
    run(
        &mut engine,
        &mut host,
        json!({"command": "add_chain", "name": "Keys"}),
    );
    run(
        &mut engine,
        &mut host,
        json!({"command": "set_chain_output", "chain": "Keys", "first": 0}),
    );
    run(
        &mut engine,
        &mut host,
        json!({"command": "add_plugin", "chain": "Keys", "plugin": "Test Synth"}),
    );
    let mut rt = engine
        .start(AudioConfig {
            sample_rate: 48_000.0,
            max_block: 64,
            inputs: 2,
            outputs: 2,
        })
        .unwrap();
    run(
        &mut engine,
        &mut host,
        json!({"command": "send_midi", "data": "90 3C 7F"}),
    );
    let mut peak = 0.0_f32;
    for _ in 0..20 {
        rt.begin_block(64);
        rt.process_block();
        peak = rt
            .output()
            .channel(0)
            .iter()
            .fold(peak, |p, s| p.max(s.abs()));
    }
    assert!(peak > 0.1, "{peak}");
    let meters = run(
        &mut engine,
        &mut host,
        json!({"command": "get_meters", "chain": "Keys"}),
    );
    assert!(meters["chains"][0]["output"][0].is_number(), "{meters}");
    let err = fails(
        &mut engine,
        &mut host,
        json!({"command": "send_midi", "data": "3C 7F"}),
    );
    assert!(err.contains("status"), "{err}");
}

#[test]
fn controllers_maps_and_osc_by_commands() {
    let (mut engine, mut host) = show();
    run(
        &mut engine,
        &mut host,
        json!({"command": "add_chain", "name": "Vox"}),
    );
    let added = run(
        &mut engine,
        &mut host,
        json!({"command": "add_controller", "kind": {"type": "midi"}, "name": "Pad"}),
    );
    assert_eq!(added["name"], "Pad");
    run(
        &mut engine,
        &mut host,
        json!({"command": "add_control", "controller": "Pad", "kind": "fader", "name": "F1"}),
    );
    run(
        &mut engine,
        &mut host,
        json!({"command": "add_controller_map", "name": "Song 1"}),
    );
    run(
        &mut engine,
        &mut host,
        json!({"command": "assign_control", "control": "Pad/F1", "target": {"type": "chain_output_gain", "chain": 1}}),
    );
    let controllers = run(
        &mut engine,
        &mut host,
        json!({"command": "get_controllers"}),
    );
    assert_eq!(
        controllers["maps"][0]["assignments"][0]["target"]["type"],
        "chain_output_gain"
    );
    let err = fails(
        &mut engine,
        &mut host,
        json!({"command": "assign_control", "control": "F1", "target": {"type": "chain_mute", "chain": 42}}),
    );
    assert!(err.contains("42"), "{err}");

    run(
        &mut engine,
        &mut host,
        json!({"command": "set_osc", "enabled": true, "input_port": 9000}),
    );
    run(
        &mut engine,
        &mut host,
        json!({"command": "add_osc_destination", "name": "QLab", "port": 53000}),
    );
    let changed = run(
        &mut engine,
        &mut host,
        json!({"command": "update_osc_destination", "destination": "QLab", "changes": {"host": "10.0.0.5"}}),
    );
    assert_eq!(changed["destination"]["host"], "10.0.0.5");
    let osc = run(&mut engine, &mut host, json!({"command": "get_osc"}));
    assert_eq!(osc["input_port"], 9000);
}

#[test]
fn what_needs_the_app_says_so() {
    let (mut engine, mut host) = show();
    let err = fails(&mut engine, &mut host, json!({"command": "screenshot"}));
    assert!(err.contains("app"), "{err}");
    let err = fails(
        &mut engine,
        &mut host,
        json!({"command": "list_audio_devices"}),
    );
    assert!(err.contains("audio"), "{err}");
}

#[test]
fn hex_midi_is_read_in_its_usual_spellings() {
    assert_eq!(
        parse_midi("90 3C 64; 80 3c 00").unwrap(),
        vec![vec![0x90, 0x3C, 0x64], vec![0x80, 0x3C, 0x00]]
    );
    assert_eq!(
        parse_midi("0xB0 0x07 0x64").unwrap(),
        vec![vec![0xB0, 7, 100]]
    );
    assert_eq!(parse_midi("C005").unwrap(), vec![vec![0xC0, 5]]);
    assert!(parse_midi("").is_err());
    assert!(parse_midi("9").is_err());
}

#[test]
fn installed_plugins_are_found_audio_units_first() {
    let mut au = crate::builtin::descriptor("gain").unwrap();
    au.format = PluginFormat::AudioUnit;
    au.id = "aufx:trim:olh_".into();
    let builtin = crate::builtin::descriptor("gain").unwrap();
    let plugins = vec![builtin, au];
    assert_eq!(
        find_plugin(&plugins, "Trim", None).unwrap().format,
        PluginFormat::AudioUnit
    );
    assert_eq!(
        find_plugin(&plugins, "trim", Some("builtin"))
            .unwrap()
            .format,
        PluginFormat::Builtin
    );
    assert!(find_plugin(&plugins, "Reverb", None).is_err());
}

#[cfg(unix)]
#[test]
fn commands_reach_the_show_over_the_socket() {
    let path = temp_file("control.sock");
    let server = server::Server::start(&path, None).unwrap();
    // A second program does not steal the socket.
    assert!(server::Server::start(&path, None).is_err());
    let (mut engine, mut host) = show();
    let client = std::thread::spawn({
        let path = path.clone();
        move || {
            let mut client = server::Client::connect(&path).unwrap();
            let added = client
                .call(&json!({"command": "add_chain", "name": "Vox"}))
                .unwrap();
            let err = client
                .call(&json!({"command": "get_chain", "chain": "Bass"}))
                .unwrap_err();
            let show = client.call(&json!({"command": "get_show"})).unwrap();
            (added, err, show)
        }
    });
    let start = std::time::Instant::now();
    while !client.is_finished() && start.elapsed().as_secs() < 10 {
        server.serve(|command| run_json(&mut engine, &mut host, command));
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    let (added, err, show) = client.join().unwrap();
    assert_eq!(added["name"], "Vox");
    assert!(err.contains("Bass"));
    assert_eq!(show["chains"][0]["name"], "Vox");
    drop(server);
    assert!(!path.exists(), "the socket is tidied away");
    assert!(server::Client::connect(&path).is_err());
}

/// docs/AGENTS.md lists every command, so what agents and people read
/// cannot fall behind.
#[test]
fn the_guide_for_agents_lists_every_command() {
    let guide = include_str!("../../../../docs/AGENTS.md");
    let missing: Vec<&str> = catalogue()
        .iter()
        .map(|c| c.name)
        .filter(|name| !guide.contains(&format!("| `{name}` |")))
        .collect();
    assert!(
        missing.is_empty(),
        "docs/AGENTS.md does not list: {missing:?}"
    );
}

/// Found by fuzzing agent commands (debug builds): numbers far past
/// anything a show uses overflowed the position and the cue stepping, one
/// of them on the audio thread.
#[test]
fn absurd_positions_and_steps_are_held_in_range() {
    let (mut engine, mut host) = show();
    run(
        &mut engine,
        &mut host,
        json!({"command": "add_cue", "cue": {"type": "note"}}),
    );
    run(
        &mut engine,
        &mut host,
        json!({"command": "add_cue", "cue": {"type": "note"}}),
    );
    let mut rt = engine
        .start(AudioConfig {
            sample_rate: 48_000.0,
            max_block: 64,
            inputs: 2,
            outputs: 2,
        })
        .unwrap();
    run(&mut engine, &mut host, json!({"command": "play"}));
    for beats in [1e300, 9.223_372_036_854_776e18, f64::MAX] {
        run(
            &mut engine,
            &mut host,
            json!({"command": "seek", "beats": beats}),
        );
        for _ in 0..4 {
            rt.begin_block(64);
            rt.process_block();
        }
        let transport = run(&mut engine, &mut host, json!({"command": "get_transport"}));
        assert!(transport["beats"].as_f64().unwrap() <= crate::transport::MAX_BEATS + 1.0);
    }
    for by in [isize::MAX, isize::MIN, 1] {
        run(
            &mut engine,
            &mut host,
            json!({"command": "step_cue", "by": by}),
        );
    }
    let text = crate::transport::TimeSignature::default().position_text(f64::MAX);
    assert!(!text.is_empty());
}

#[test]
fn a_chain_is_given_a_colour_by_its_name() {
    let (mut engine, mut host) = show();
    let added = run(
        &mut engine,
        &mut host,
        json!({"command": "add_chain", "name": "Vox", "color": "pink"}),
    );
    let chain = run(
        &mut engine,
        &mut host,
        json!({"command": "get_chain", "chain": added["chain"]}),
    );
    assert_eq!(chain["color"], "pink");
    let set = run(
        &mut engine,
        &mut host,
        json!({"command": "set_chain", "chain": "Vox", "color": "None"}),
    );
    assert_eq!(set["color"], Value::Null);
    let err = fails(
        &mut engine,
        &mut host,
        json!({"command": "set_chain", "chain": "Vox", "color": "red"}),
    );
    assert!(err.contains("sage") && err.contains("none"), "{err}");
}

#[test]
fn a_learned_control_is_changed_field_by_field() {
    let (mut engine, mut host) = show();
    let added = run(
        &mut engine,
        &mut host,
        json!({"command": "add_chain", "name": "Vox"}),
    );
    let mute = json!({"type": "chain_mute", "chain": added["chain"]});
    run(
        &mut engine,
        &mut host,
        json!({"command": "set_mapping", "trigger": {"type": "note", "channel": 0, "note": 36}, "target": mute}),
    );
    // As learned, a pad switches what it drives each press.
    let midi = run(&mut engine, &mut host, json!({"command": "get_midi"}));
    assert_eq!(midi["mappings"][0]["transform"], json!({"toggle": true}));

    let changed = run(
        &mut engine,
        &mut host,
        json!({"command": "update_mapping", "target": mute, "changes": {"transform": {"reverse": true, "curve": true}}}),
    );
    assert!(
        changed["not_applied"].to_string().contains("curve"),
        "{changed}"
    );
    let midi = run(&mut engine, &mut host, json!({"command": "get_midi"}));
    assert_eq!(
        midi["mappings"][0]["transform"],
        json!({"toggle": true, "reverse": true}),
        "the rest of the transform is kept"
    );

    run(
        &mut engine,
        &mut host,
        json!({"command": "update_mapping", "target": mute, "changes": {"trigger": {"type": "cc", "channel": 0, "controller": 64}}}),
    );
    let midi = run(&mut engine, &mut host, json!({"command": "get_midi"}));
    assert_eq!(midi["mappings"][0]["trigger"]["type"], "cc");
    assert_eq!(midi["mappings"].as_array().unwrap().len(), 1);

    let err = fails(
        &mut engine,
        &mut host,
        json!({"command": "update_mapping", "target": {"type": "chain_bypass", "chain": added["chain"]}, "changes": {}}),
    );
    assert!(err.contains("set_mapping"), "{err}");
}
