//! The show as JSON, for the commands that read it: plain values an agent
//! can act on, with the ids the other commands take.

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::{format_code, Host};
use crate::controllers::Transform;
use crate::engine::{ChainMeters, Engine, HardwarePatch, SidechainPatch, SidechainSource};
use crate::midi::{ControlTarget, MidiMapping, MidiTrigger};
use crate::plugin::{ParamInfo, PluginDescriptor};
use crate::session::{ChainId, CueListId, SlotId, SnapshotId};
use crate::snapshots::SnapshotItem;

fn patch(patch: HardwarePatch) -> Value {
    match patch {
        HardwarePatch::None => Value::Null,
        HardwarePatch::Consecutive(first) => json!(first),
        HardwarePatch::Custom => json!("custom"),
    }
}

/// A linear peak in dBFS; silence is null.
fn db(peak: f32) -> Value {
    if peak > 0.0 && peak.is_finite() {
        json!((20.0 * peak.log10() * 10.0).round() / 10.0)
    } else {
        Value::Null
    }
}

pub fn descriptor(p: &PluginDescriptor) -> Value {
    let mut value = json!({
        "name": p.name,
        "vendor": p.vendor,
        "format": format_code(p.format),
        "id": p.id,
        "instrument": p.is_instrument,
    });
    if !p.category.is_empty() {
        value["category"] = json!(p.category);
    }
    if let Some(widths) = p.widths {
        value["widths"] = json!(widths.describe());
    }
    value
}

/// A plugin in a line.
pub fn plugin_summary(engine: &Engine, id: SlotId) -> Value {
    let Some(slot) = engine.slot(id) else {
        return Value::Null;
    };
    let d = slot.descriptor();
    let mut value = json!({
        "slot": id,
        "name": slot.name(),
        "plugin": d.name,
        "format": format_code(d.format),
        "bypass": slot.bypass(),
        "off": slot.off(),
        "mute": slot.mute(),
        "midi_mute": slot.midi_mute(),
        "snapshot_safe": slot.snapshot_safe(),
        "running": slot.is_active(),
        "latency_samples": slot.latency(),
    });
    if let Some(error) = slot.error() {
        value["error"] = json!(error);
    }
    if !slot.is_loaded() {
        value["loaded"] = json!(false);
    }
    value
}

/// A plugin in full.
pub fn plugin(engine: &Engine, id: SlotId) -> Value {
    let mut value = plugin_summary(engine, id);
    let Some(slot) = engine.slot(id) else {
        return value;
    };
    value["chain"] = json!(engine.chain_of(id));
    value["descriptor"] = descriptor(slot.descriptor());
    value["takes_midi"] = json!(engine.takes_midi(id));
    value["produces_midi"] = json!(engine.produces_midi(id));
    value["restarting"] = json!(slot.is_restarting());
    value["sidechain_inputs"] = json!(slot.sidechain_inputs());
    value["sidechain"] = match engine.sidechain(id) {
        SidechainPatch::None => Value::Null,
        SidechainPatch::From(SidechainSource::Hardware(channel)) => {
            json!({ "type": "hardware", "channel": channel })
        }
        SidechainPatch::From(SidechainSource::Chain(chain)) => {
            json!({ "type": "chain", "chain": chain })
        }
        SidechainPatch::Custom => json!("custom"),
    };
    value["plugin_snapshots"] = json!(slot
        .plugin_snapshots()
        .iter()
        .map(|s| json!({ "id": s.id, "name": s.name }))
        .collect::<Vec<_>>());
    value["active_plugin_snapshot"] = json!(slot.active_snapshot());
    value
}

/// A chain in a line, with its plugins.
pub fn chain_summary(engine: &Engine, id: ChainId) -> Value {
    let Some(chain) = engine.chain(id) else {
        return Value::Null;
    };
    json!({
        "chain": id,
        "name": chain.name(),
        "color": chain.color().map(|c| c.name()),
        "inputs": chain.input_channels(),
        "outputs": chain.channels(),
        "input": patch(engine.chain_input(id)),
        "output": patch(engine.chain_output(id)),
        "input_gain_db": chain.input_gain_db(),
        "output_gain_db": chain.output_gain_db(),
        "mute": chain.mute(),
        "bypass": chain.bypass(),
        "midi_mute": chain.midi_mute(),
        "snapshot_safe": chain.snapshot_safe(),
        "pinned": engine.pinned_chain() == Some(id),
        "plugins": chain
            .slots()
            .iter()
            .map(|s| plugin_summary(engine, s.id()))
            .collect::<Vec<_>>(),
    })
}

/// A chain in full.
pub fn chain(engine: &Engine, id: ChainId) -> Value {
    let mut value = chain_summary(engine, id);
    let Some(chain) = engine.chain(id) else {
        return value;
    };
    value["stereo_from"] = json!(chain.stereo_from());
    value["fed_by"] = json!(engine.chain_feeds(id));
    value["latency_samples"] = json!(chain.latency());
    value["plugins"] = json!(chain
        .slots()
        .iter()
        .map(|s| plugin(engine, s.id()))
        .collect::<Vec<_>>());
    value
}

pub fn snapshot_brief(engine: &Engine, id: SnapshotId) -> Value {
    match engine.snapshot(id) {
        Some(s) => json!({ "id": s.id, "name": s.name }),
        None => Value::Null,
    }
}

/// Everything at a glance.
pub fn show(engine: &Engine, host: &dyn Host) -> Value {
    let armed = engine.armed_cue_list();
    json!({
        "name": engine.name(),
        "file": host.session_path(),
        "unsaved_changes": engine.is_modified(),
        "tempo": engine.tempo(),
        "time_signature": engine.time_signature(),
        "playing": engine.is_playing(),
        "position": engine.position_text(),
        "recall_mode": engine.recall_mode(),
        "latency_compensation": engine.latency_compensation(),
        "settings_across_kinds": engine.allow_settings_across_kinds(),
        "audio_running": engine.is_running(),
        "chains": engine
            .chains()
            .iter()
            .map(|c| chain_summary(engine, c.id()))
            .collect::<Vec<_>>(),
        "snapshots": engine
            .snapshots()
            .iter()
            .map(|s| json!({ "id": s.id, "name": s.name, "folder": s.folder }))
            .collect::<Vec<_>>(),
        "last_recalled_snapshot": engine.last_recalled_snapshot().map(|id| snapshot_brief(engine, id)),
        "cue_lists": engine
            .cue_lists()
            .iter()
            .map(|l| json!({
                "id": l.id,
                "name": l.name,
                "number": l.number,
                "armed": Some(l.id) == armed,
                "steps": l.cues.len(),
            }))
            .collect::<Vec<_>>(),
        "cue_position": cue_position(engine),
        "midi_routes": engine.midi_routes().len(),
        "controllers": engine
            .controllers()
            .iter()
            .map(|c| json!({ "id": c.id, "name": c.name, "kind": c.kind.label() }))
            .collect::<Vec<_>>(),
        "controller_maps": engine
            .controller_maps()
            .iter()
            .map(|m| json!({ "id": m.id, "name": m.name }))
            .collect::<Vec<_>>(),
        "active_controller_map": engine.active_controller_map(),
        "osc": engine.osc_settings().enabled,
        "midi_learning": engine.midi_learn_target(),
    })
}

pub fn status(engine: &mut Engine, host: &mut dyn Host) -> Value {
    let stats = host.stats(engine);
    let mut value = json!({
        "audio_running": stats.running,
        "sample_rate": stats.config.map(|c| c.sample_rate),
        "max_block": stats.config.map(|c| c.max_block),
        "inputs": stats.config.map(|c| c.inputs),
        "outputs": stats.config.map(|c| c.outputs),
        "dsp_load_percent": (stats.load * 1000.0).round() / 10.0,
        "dsp_load_peak_percent": (stats.load_peak * 1000.0).round() / 10.0,
        "processing_ms": stats.processing_time * 1000.0,
        "processing_peak_ms": stats.processing_peak * 1000.0,
        "buffer_ms": stats.buffer_time * 1000.0,
        "threads": stats.threads,
        "midi_dropped": engine.midi_input().dropped(),
    });
    super::merge(&mut value, &host.status(engine));
    value
}

pub fn meters(engine: &Engine, id: ChainId, meters: Option<ChainMeters>) -> Value {
    let name = engine.chain(id).map(|c| c.name().to_string());
    let Some(meters) = meters else {
        return json!({ "chain": id, "name": name, "running": false });
    };
    json!({
        "chain": id,
        "name": name,
        "input": meters.input.iter().map(|p| db(*p)).collect::<Vec<_>>(),
        "output": meters.output.iter().map(|p| db(*p)).collect::<Vec<_>>(),
        "blocks_silenced": meters.faults,
        "plugins": meters.plugins.iter().map(|p| json!({
            "slot": p.slot,
            "name": engine.slot(p.slot).map(|s| s.name().to_string()),
            "input": p.input.iter().map(|v| db(*v)).collect::<Vec<_>>(),
            "output": p.output.iter().map(|v| db(*v)).collect::<Vec<_>>(),
        })).collect::<Vec<_>>(),
    })
}

/// Take plugins' saved states (base64, often large) out of a session or
/// snapshot written as JSON.
pub fn strip_state(value: &mut Value) {
    match value {
        Value::Object(map) => {
            let had = map.remove("state").is_some();
            if had {
                map.insert("state_omitted".into(), json!(true));
            }
            for child in map.values_mut() {
                strip_state(child);
            }
        }
        Value::Array(items) => items.iter_mut().for_each(strip_state),
        _ => {}
    }
}

pub fn param(engine: &mut Engine, slot: SlotId, p: &ParamInfo) -> Value {
    let value = engine.param_value(slot, p.id);
    let text = value.map(|v| engine.param_text(slot, p.id, v));
    let mut out = json!({
        "id": p.id,
        "name": p.name,
        "value": value,
        "text": text,
    });
    if !p.unit.is_empty() {
        out["unit"] = json!(p.unit);
    }
    if !p.group.is_empty() {
        out["group"] = json!(p.group);
    }
    if p.steps > 0 {
        out["steps"] = json!(p.steps);
    }
    if !p.is_recallable() {
        out["recalled_by_snapshots"] = json!(false);
    }
    if p.read_only {
        out["read_only"] = json!(true);
    }
    if p.is_bypass {
        out["is_bypass"] = json!(true);
    }
    out
}

pub fn params(
    engine: &mut Engine,
    slot: SlotId,
    filter: Option<&str>,
    include_hidden: bool,
) -> Result<Value, String> {
    let filter = filter.map(str::to_lowercase);
    let params = engine.params(slot).map_err(|e| e.to_string())?;
    let mut out = Vec::new();
    for p in params {
        if p.hidden && !include_hidden {
            continue;
        }
        if let Some(f) = &filter {
            if !p.name.to_lowercase().contains(f) && !p.group.to_lowercase().contains(f) {
                continue;
            }
        }
        out.push(param(engine, slot, &p));
    }
    Ok(json!(out))
}

pub fn routes(engine: &Engine) -> Value {
    json!({
        "routes": engine.routes(),
        "chains": engine.chains().iter().map(|c| json!({
            "chain": c.id(),
            "name": c.name(),
            "input": patch(engine.chain_input(c.id())),
            "output": patch(engine.chain_output(c.id())),
            "fed_by": engine.chain_feeds(c.id()),
        })).collect::<Vec<_>>(),
    })
}

pub fn snapshots(engine: &Engine) -> Value {
    let line = |id: SnapshotId| match engine.snapshot(id) {
        Some(s) => json!({ "id": s.id, "name": s.name, "filter": s.filter }),
        None => Value::Null,
    };
    let items: Vec<Value> = engine
        .snapshot_items()
        .into_iter()
        .map(|item| match item {
            SnapshotItem::Snapshot(id) => line(id),
            SnapshotItem::Folder(folder, ids) => {
                let f = engine.snapshot_folders().iter().find(|f| f.id == folder);
                json!({
                    "folder": folder,
                    "name": f.map(|f| f.name.clone()),
                    "collapsed": f.is_some_and(|f| f.collapsed),
                    "snapshots": ids.into_iter().map(line).collect::<Vec<_>>(),
                })
            }
        })
        .collect();
    json!({
        "list": items,
        "last_recalled": engine.last_recalled_snapshot().map(|id| snapshot_brief(engine, id)),
        "recall_mode": engine.recall_mode(),
        "default_filter": engine.default_snapshot_filter(),
        "options": engine.snapshot_options(),
    })
}

/// Where GO is in the armed list.
pub fn cue_position(engine: &Engine) -> Value {
    let Some(list) = engine.armed_cue_list() else {
        return json!({ "armed_list": null });
    };
    let title = |id| {
        engine
            .cue(id)
            .map(|(_, c)| json!({ "id": id, "title": c.title() }))
    };
    json!({
        "armed_list": list,
        "next": engine.next_cue(list).and_then(title),
        "last_fired": engine.last_fired_cue(list).and_then(title),
    })
}

pub fn cue_list(engine: &Engine, id: CueListId) -> Value {
    let Some(list) = engine.cue_list(id) else {
        return Value::Null;
    };
    let running: Vec<_> = engine
        .cue_steps(id)
        .iter()
        .filter(|s| engine.cue_is_running(s.cue))
        .map(|s| s.cue)
        .collect();
    json!({
        "id": list.id,
        "name": list.name,
        "number": list.number,
        "armed": engine.armed_cue_list() == Some(id),
        "triggers_when_armed": list.triggers_when_armed,
        "next": engine.next_cue(id),
        "last_fired": engine.last_fired_cue(id),
        "running": running,
        "cues": list.cues,
    })
}

pub fn cue_lists(engine: &Engine) -> Value {
    json!({
        "armed": engine.armed_cue_list(),
        "lists": engine
            .cue_lists()
            .iter()
            .map(|l| cue_list(engine, l.id))
            .collect::<Vec<_>>(),
    })
}

pub fn transport(engine: &Engine) -> Value {
    json!({
        "tempo": engine.tempo(),
        "time_signature": engine.time_signature(),
        "playing": engine.is_playing(),
        "position": engine.position_text(),
        "beats": engine.transport_beats(),
        "midi_clock": engine.midi_clock(),
        "clock_arriving": engine.clock_arriving(),
        "tap": engine.tap_settings(),
    })
}

/// A MIDI learn mapping with its whole transform, which a session file
/// leaves out when it is the one MIDI learn gives.
#[derive(Serialize, Deserialize)]
pub struct Mapping {
    pub trigger: MidiTrigger,
    pub target: ControlTarget,
    #[serde(default)]
    pub transform: Transform,
}

impl From<MidiMapping> for Mapping {
    fn from(m: MidiMapping) -> Self {
        Mapping {
            trigger: m.trigger,
            target: m.target,
            transform: m.transform,
        }
    }
}

impl From<Mapping> for MidiMapping {
    fn from(m: Mapping) -> Self {
        MidiMapping {
            trigger: m.trigger,
            target: m.target,
            transform: m.transform,
        }
    }
}

pub fn midi(engine: &Engine) -> Value {
    let mappings: Vec<Mapping> = engine
        .mappings()
        .iter()
        .copied()
        .map(Mapping::from)
        .collect();
    json!({
        "routes": engine.midi_routes(),
        "port_labels": engine.midi_port_labels(),
        "mappings": mappings,
        "learning": engine.midi_learn_target(),
    })
}

pub fn controllers(engine: &Engine) -> Value {
    json!({
        "controllers": engine.controllers(),
        "maps": engine.controller_maps(),
        "active_map": engine.active_controller_map(),
        "touch_and_turn": engine.touch_and_turn(),
        "quick_assign": engine.quick_assign(),
        "learning_control": engine.control_learning(),
        "last_touched_param": engine.touched_param(),
    })
}
