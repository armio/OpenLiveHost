//! `olh mcp`: the show's commands as the tools of a Model Context Protocol
//! server, over standard input and output, for Claude and other agents.
//!
//! Each command is a tool with the same name, its arguments described by
//! JSON Schema. The tools act on the show running in the app or in `olh
//! run` (through its local socket), or, with `--session`, on a show file
//! edited without audio.

use std::io::{BufRead, Write};
use std::path::PathBuf;

use anyhow::Result;
use olh_core::control;
use serde_json::{json, Value};

use crate::agent::OfflineShow;

/// The protocol versions this server speaks, newest first.
const VERSIONS: [&str; 4] = ["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];

/// What the tools act on.
pub enum Target {
    /// The running app or `olh run`, through its socket.
    Live {
        socket: PathBuf,
        #[cfg(unix)]
        client: Option<control::server::Client>,
    },
    /// A show file, edited without audio.
    Offline {
        show: Box<OfflineShow>,
        file: PathBuf,
    },
}

impl Target {
    pub fn live(socket: PathBuf) -> Target {
        Target::Live {
            socket,
            #[cfg(unix)]
            client: None,
        }
    }

    fn call(&mut self, command: Value) -> Result<Value, String> {
        match self {
            Target::Offline { show, .. } => show.run(command),
            #[cfg(unix)]
            Target::Live { socket, client } => {
                // One try on the connection there is, one on a new one: the
                // app may have been restarted since the last call.
                for _ in 0..2 {
                    if client.is_none() {
                        *client = Some(control::server::Client::connect(socket)?);
                    }
                    let connection = client.as_mut().expect("just connected");
                    match connection.request(&command) {
                        Ok(result) => return result,
                        Err(_) => *client = None,
                    }
                }
                Err("lost the connection to OpenLiveHost".into())
            }
            #[cfg(not(unix))]
            Target::Live { .. } => {
                Err("controlling a running show needs macOS or Linux for now".into())
            }
        }
    }

    fn instructions(&self) -> String {
        let mut text = String::from(
            "OpenLiveHost is a live plugin host for concerts: chains of audio plugins, \
             snapshots that recall their settings, and cue lists fired with GO. These tools do \
             everything a person can do in the app.\n\n\
             Start with get_show: it lists the chains, plugins, snapshots and cue lists with \
             their ids. Chains, plugins, snapshots, cue lists, controllers and controls are named \
             by id or by name (\"Vox\"; a plugin on a chain as \"Vox/Pro-Q 3\"). Find plugins to \
             add with list_plugins. Set parameters with set_param, normalized (0–1) or as the \
             plugin shows them (\"-6 dB\", \"2.5 s\", \"On\"); get_params lists them. Hardware \
             channels are counted from 0. At the top of a cue list each step is a group: add_cue \
             puts a cue in a group of its own. Changes made with update_cue, update_midi_route \
             and the other update_ tools give only the fields to change.\n\n",
        );
        match self {
            Target::Live { .. } => text.push_str(
                "These tools act on the show running now: what changes is heard at once. When \
                 an audience may be listening, be careful with gains, mutes, bypass, recalls \
                 and GO, and say what you are about to do first. Changes are kept only when \
                 the show is saved (save_session). screenshot shows the app's window as the \
                 person at the computer sees it.",
            ),
            Target::Offline { file, .. } => text.push_str(&format!(
                "These tools edit the show file {} without audio: nothing is heard. \
                 save_session writes the changes to it.",
                file.display()
            )),
        }
        text
    }
}

fn tools() -> Vec<Value> {
    control::catalogue()
        .iter()
        .map(|info| {
            let destructive = info.name.starts_with("remove_")
                || info.name.starts_with("delete_")
                || matches!(
                    info.name,
                    "new_session" | "open_session" | "quit" | "replace_plugin"
                );
            let mut title = info.name.replace('_', " ");
            if let Some(first) = title.get_mut(0..1) {
                first.make_ascii_uppercase();
            }
            json!({
                "name": info.name,
                "title": title,
                "description": info.doc,
                "inputSchema": info.input_schema(),
                "annotations": {
                    "title": title,
                    "readOnlyHint": info.reads,
                    "destructiveHint": destructive,
                    "openWorldHint": false,
                },
            })
        })
        .collect()
}

/// A PNG file, as base64 for an image in a tool's answer.
fn picture(path: &str) -> Option<String> {
    use base64::Engine as _;
    let bytes = std::fs::read(path).ok()?;
    Some(base64::engine::general_purpose::STANDARD.encode(bytes))
}

fn reply(id: Value, result: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "result": result })
}

fn error(id: Value, code: i64, message: impl Into<String>) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message.into() } })
}

/// Answer one message; `None` for a notification.
pub fn handle(target: &mut Target, message: &Value) -> Option<Value> {
    let id = message.get("id").cloned();
    let method = message.get("method").and_then(Value::as_str).unwrap_or("");
    let params = message.get("params").cloned().unwrap_or(json!({}));
    // A notification wants no answer.
    let id = id?;
    Some(match method {
        "initialize" => {
            let asked = params
                .get("protocolVersion")
                .and_then(Value::as_str)
                .unwrap_or(VERSIONS[1]);
            let version = VERSIONS
                .iter()
                .find(|v| **v == asked)
                .copied()
                .unwrap_or(VERSIONS[1]);
            reply(
                id,
                json!({
                    "protocolVersion": version,
                    "capabilities": { "tools": { "listChanged": false } },
                    "serverInfo": {
                        "name": "openlivehost",
                        "title": "OpenLiveHost",
                        "version": env!("CARGO_PKG_VERSION"),
                    },
                    "instructions": target.instructions(),
                }),
            )
        }
        "ping" => reply(id, json!({})),
        "tools/list" => reply(id, json!({ "tools": tools() })),
        "tools/call" => {
            let Some(name) = params.get("name").and_then(Value::as_str) else {
                return Some(error(id, -32602, "tools/call needs a tool name"));
            };
            if !control::catalogue().iter().any(|c| c.name == name) {
                return Some(error(id, -32602, format!("There is no tool “{name}”")));
            }
            let mut command = match params.get("arguments") {
                Some(Value::Object(arguments)) => Value::Object(arguments.clone()),
                None | Some(Value::Null) => json!({}),
                Some(_) => return Some(error(id, -32602, "arguments is an object")),
            };
            command["command"] = json!(name);
            let (text, is_error, picture) = match target.call(command) {
                Ok(result) => (
                    serde_json::to_string_pretty(&result).unwrap_or_else(|_| result.to_string()),
                    false,
                    // The agent sees the picture, not just where it is.
                    (name == "screenshot")
                        .then(|| result["path"].as_str().map(picture))
                        .flatten()
                        .flatten(),
                ),
                Err(err) => (err, true, None),
            };
            let mut content = vec![json!({ "type": "text", "text": text })];
            if let Some(data) = picture {
                content.push(json!({ "type": "image", "data": data, "mimeType": "image/png" }));
            }
            reply(
                id,
                json!({
                    "content": content,
                    "isError": is_error,
                }),
            )
        }
        "resources/list" => reply(id, json!({ "resources": [] })),
        "prompts/list" => reply(id, json!({ "prompts": [] })),
        other => error(id, -32601, format!("unknown method {other}")),
    })
}

/// Serve over standard input and output until the client goes.
pub fn serve(mut target: Target) -> Result<()> {
    let stdin = std::io::stdin();
    let mut stdout = std::io::stdout().lock();
    for line in stdin.lock().lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let answer = match serde_json::from_str::<Value>(&line) {
            Ok(message) => handle(&mut target, &message),
            Err(e) => Some(error(Value::Null, -32700, format!("not JSON: {e}"))),
        };
        if let Some(answer) = answer {
            writeln!(stdout, "{answer}")?;
            stdout.flush()?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn offline() -> Target {
        let file = std::env::temp_dir().join(format!("olh-mcp-{}.olh", std::process::id()));
        let _ = std::fs::remove_file(&file);
        let (show, _) = OfflineShow::open(&file).unwrap();
        Target::Offline {
            show: Box::new(show),
            file,
        }
    }

    #[test]
    fn an_agent_can_start_list_and_call_the_tools() {
        let mut target = offline();
        let init = handle(
            &mut target,
            &json!({"jsonrpc": "2.0", "id": 1, "method": "initialize",
                    "params": {"protocolVersion": "2025-06-18", "capabilities": {},
                               "clientInfo": {"name": "test", "version": "1"}}}),
        )
        .unwrap();
        assert_eq!(init["result"]["protocolVersion"], "2025-06-18");
        assert!(init["result"]["instructions"]
            .as_str()
            .unwrap()
            .contains("get_show"));
        assert!(handle(
            &mut target,
            &json!({"jsonrpc": "2.0", "method": "notifications/initialized"})
        )
        .is_none());

        let list = handle(
            &mut target,
            &json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}),
        )
        .unwrap();
        let tools = list["result"]["tools"].as_array().unwrap();
        assert!(tools.len() > 120);
        let add_chain = tools.iter().find(|t| t["name"] == "add_chain").unwrap();
        assert_eq!(add_chain["inputSchema"]["type"], "object");
        assert!(add_chain["inputSchema"]["properties"]["name"].is_object());

        let call = |target: &mut Target, id: u64, name: &str, arguments: Value| {
            handle(
                target,
                &json!({"jsonrpc": "2.0", "id": id, "method": "tools/call",
                        "params": {"name": name, "arguments": arguments}}),
            )
            .unwrap()
        };
        let added = call(&mut target, 3, "add_chain", json!({"name": "Vox"}));
        assert_eq!(added["result"]["isError"], false);
        let show = call(&mut target, 4, "get_show", json!({}));
        let text = show["result"]["content"][0]["text"].as_str().unwrap();
        assert!(text.contains("\"Vox\""), "{text}");
        let failed = call(&mut target, 5, "get_chain", json!({"chain": "Drums"}));
        assert_eq!(failed["result"]["isError"], true);
        let unknown = call(&mut target, 6, "make_coffee", json!({}));
        assert_eq!(unknown["error"]["code"], -32602);
    }

    #[test]
    fn a_newer_protocol_than_known_is_answered_with_one_known() {
        let mut target = offline();
        let init = handle(
            &mut target,
            &json!({"jsonrpc": "2.0", "id": 1, "method": "initialize",
                    "params": {"protocolVersion": "2099-01-01"}}),
        )
        .unwrap();
        assert!(VERSIONS.contains(&init["result"]["protocolVersion"].as_str().unwrap()));
    }

    #[test]
    fn without_a_running_show_the_tools_say_so() {
        let mut target = Target::live(std::env::temp_dir().join("olh-nobody-here.sock"));
        let call = handle(
            &mut target,
            &json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call",
                    "params": {"name": "get_show", "arguments": {}}}),
        )
        .unwrap();
        assert_eq!(call["result"]["isError"], true);
        let text = call["result"]["content"][0]["text"].as_str().unwrap();
        assert!(
            text.contains("not running") || text.contains("macOS"),
            "{text}"
        );
    }
}
