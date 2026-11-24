//! An agent's view of the real program: a show built with `olh edit`, run
//! with `olh run`, and controlled from another process with `olh do` and
//! `olh mcp`, as a script or Claude would.

#![cfg(unix)]

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

use serde_json::Value;

fn olh() -> Command {
    Command::new(env!("CARGO_BIN_EXE_olh"))
}

fn folder(test: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("olh-agents-{test}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn ok(output: Output) -> Value {
    assert!(
        output.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap_or(Value::Null)
}

fn edit(show: &Path, args: &[&str]) -> Value {
    ok(olh().arg("edit").arg(show).args(args).output().unwrap())
}

fn send(socket: &Path, args: &[&str]) -> Output {
    olh()
        .arg("do")
        .args(args)
        .env("OLH_CONTROL_SOCKET", socket)
        .output()
        .unwrap()
}

#[test]
fn a_show_built_offline_is_run_and_controlled_from_outside() {
    let dir = folder("run");
    let show = dir.join("show.olh");
    let socket = dir.join("control.sock");

    // Built without audio, from nothing.
    edit(&show, &["add_chain", "name=Keys"]);
    edit(&show, &["add_plugin", "chain=Keys", "plugin=Test Synth"]);
    edit(&show, &["set_chain_output", "chain=Keys", "first=0"]);
    edit(&show, &["capture_snapshot", "name=Intro"]);
    let shown = edit(&show, &["get_show"]);
    assert_eq!(shown["chains"][0]["plugins"][0]["plugin"], "Test Synth");

    let run = olh()
        .args(["run"])
        .arg(&show)
        .args(["--null-audio", "--seconds", "60"])
        .env("OLH_CONTROL_SOCKET", &socket)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let started = Instant::now();
    while !socket.exists() && started.elapsed() < Duration::from_secs(20) {
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(socket.exists(), "olh run never took commands");

    let status = ok(send(&socket, &["get_status"]));
    assert_eq!(status["audio_running"], true, "{status}");
    let chain = ok(send(
        &socket,
        &["set_chain", "chain=Keys", "output_gain_db=-6"],
    ));
    assert_eq!(chain["output_gain_db"], -6.0);
    ok(send(&socket, &["send_midi", "data=90 3C 7F"]));
    let recalled = ok(send(&socket, &["recall_snapshot", "snapshot=Intro"]));
    assert_eq!(recalled["recalled"]["name"], "Intro");
    let failed = send(&socket, &["get_chain", "chain=Bass"]);
    assert!(!failed.status.success());
    assert!(String::from_utf8_lossy(&failed.stderr).contains("Bass"));

    // The same show, through MCP.
    let mut mcp = olh()
        .arg("mcp")
        .env("OLH_CONTROL_SOCKET", &socket)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    {
        let stdin = mcp.stdin.as_mut().unwrap();
        for message in [
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"test","version":"1"}}}"#,
            r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
            r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"set_tempo","arguments":{"bpm":132}}}"#,
        ] {
            writeln!(stdin, "{message}").unwrap();
        }
    }
    drop(mcp.stdin.take());
    let output = mcp.wait_with_output().unwrap();
    let replies: Vec<Value> = String::from_utf8_lossy(&output.stdout)
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(replies.len(), 2, "{replies:?}");
    assert_eq!(replies[1]["result"]["isError"], false, "{}", replies[1]);
    let transport = ok(send(&socket, &["get_transport"]));
    assert_eq!(transport["tempo"], 132.0);

    // An agent can stop it, but not throw away changes without saying so.
    let refused = send(&socket, &["quit"]);
    assert!(String::from_utf8_lossy(&refused.stderr).contains("unsaved"));
    ok(send(&socket, &["save_session"]));
    ok(send(&socket, &["quit"]));
    let finished = run.wait_with_output().unwrap();
    assert!(finished.status.success());
    let log = String::from_utf8_lossy(&finished.stdout);
    assert!(log.contains("agent: set_chain"), "{log}");
    assert!(!socket.exists(), "the socket is tidied away");

    // What was saved is what it was told.
    let saved = edit(&show, &["get_transport"]);
    assert_eq!(saved["tempo"], 132.0);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn commands_explain_themselves() {
    let out = olh().arg("commands").output().unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(text.contains("add_chain") && text.contains("recall_snapshot"));
    let out = olh().args(["commands", "set_param"]).output().unwrap();
    assert!(String::from_utf8_lossy(&out.stdout).contains("as the plugin shows it"));
    let dir = folder("commands");
    let socket = dir.join("nobody.sock");
    let out = send(&socket, &["get_show"]);
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("not running"));
}
