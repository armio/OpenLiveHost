//! Names to ids: the chain called "Vox", the plugin "Vox/Pro-Q 3", the cue
//! numbered "12". Exact names first, then names in any case; a name that
//! fits several things is an error that lists them.

use crate::cues::Cue;
use crate::engine::Engine;
use crate::midi::ControlTarget;
use crate::plugin::ParamInfo;
use crate::session::{
    ChainId, ControlId, ControllerId, ControllerMapId, CueId, CueListId, OscDestinationId,
    PluginSnapshotId, SlotId, SnapshotFolderId, SnapshotId,
};

use super::Ref;

/// Pick one of `items` (id, name, value) by `wanted`.
fn pick<T: Copy>(what: &str, wanted: &Ref, items: Vec<(u64, String, T)>) -> Result<T, String> {
    match wanted {
        Ref::Id(id) => items
            .iter()
            .find(|(i, _, _)| i == id)
            .map(|(_, _, v)| *v)
            .ok_or_else(|| format!("There is no {what} with id {id}{}", known(&items))),
        Ref::Name(name) => by_name(what, name, &items),
    }
}

fn by_name<T: Copy>(what: &str, name: &str, items: &[(u64, String, T)]) -> Result<T, String> {
    let exact: Vec<&(u64, String, T)> = items.iter().filter(|(_, n, _)| n == name).collect();
    let found = if exact.is_empty() {
        let lower = name.trim().to_lowercase();
        items
            .iter()
            .filter(|(_, n, _)| n.trim().to_lowercase() == lower)
            .collect()
    } else {
        exact
    };
    match found.as_slice() {
        [one] => Ok(one.2),
        [] => {
            // An id written as text.
            if let Ok(id) = name.trim().parse::<u64>() {
                if let Some((_, _, v)) = items.iter().find(|(i, _, _)| *i == id) {
                    return Ok(*v);
                }
            }
            Err(format!(
                "There is no {what} called “{name}”{}",
                known(items)
            ))
        }
        several => Err(format!(
            "Several {what}s are called “{name}”: name one by its id ({})",
            several
                .iter()
                .map(|(id, _, _)| id.to_string())
                .collect::<Vec<_>>()
                .join(", ")
        )),
    }
}

/// What there is, to put the right name within reach.
fn known<T>(items: &[(u64, String, T)]) -> String {
    if items.is_empty() {
        return " (there are none)".to_string();
    }
    let mut names: Vec<String> = items
        .iter()
        .take(20)
        .map(|(id, name, _)| {
            if name.is_empty() {
                id.to_string()
            } else {
                format!("{name} ({id})")
            }
        })
        .collect();
    if items.len() > 20 {
        names.push(format!("and {} more", items.len() - 20));
    }
    format!("; there are: {}", names.join(", "))
}

pub fn chain(engine: &Engine, wanted: &Ref) -> Result<ChainId, String> {
    let items = engine
        .chains()
        .iter()
        .map(|c| (c.id().0, c.name().to_string(), c.id()))
        .collect();
    pick("chain", wanted, items)
}

/// A plugin by its slot id, its name (its own, or its plugin's), or
/// "Chain/Plugin".
pub fn slot(engine: &Engine, wanted: &Ref) -> Result<SlotId, String> {
    let all = || -> Vec<(u64, String, SlotId)> {
        engine
            .chains()
            .iter()
            .flat_map(|c| c.slots())
            .map(|s| (s.id().0, s.name().to_string(), s.id()))
            .collect()
    };
    let name = match wanted {
        Ref::Id(_) => return pick("plugin", wanted, all()),
        Ref::Name(name) => name,
    };
    let items = all();
    match by_name("plugin", name, &items) {
        Ok(slot) => return Ok(slot),
        // Two of the same plugin on different chains: say which, below.
        Err(err) if err.starts_with("Several") => {
            return Err(format!(
                "Several plugins are called “{name}”: name one as \"Chain/Plugin\" or by its id ({})",
                engine
                    .chains()
                    .iter()
                    .flat_map(|c| c
                        .slots()
                        .iter()
                        .filter(|s| s.name().eq_ignore_ascii_case(name.trim()))
                        .map(move |s| format!("{}/{} = {}", c.name(), s.name(), s.id())))
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }
        Err(_) => {}
    }
    // By the plugin's own name, where it was given another.
    let plugins: Vec<(u64, String, SlotId)> = engine
        .chains()
        .iter()
        .flat_map(|c| c.slots())
        .map(|s| (s.id().0, s.descriptor().name.clone(), s.id()))
        .collect();
    if let Ok(slot) = by_name("plugin", name, &plugins) {
        return Ok(slot);
    }
    // "Chain/Plugin".
    if let Some((chain_name, plugin)) = name.split_once('/') {
        let chain = chain(engine, &Ref::Name(chain_name.to_string()))?;
        let items: Vec<(u64, String, SlotId)> = engine
            .chain(chain)
            .map(|c| {
                c.slots()
                    .iter()
                    .map(|s| (s.id().0, s.name().to_string(), s.id()))
                    .collect()
            })
            .unwrap_or_default();
        return by_name("plugin", plugin, &items).map_err(|e| format!("{chain_name}: {e}"));
    }
    Err(format!(
        "There is no plugin called “{name}”{}",
        known(&items)
    ))
}

pub fn snapshot(engine: &Engine, wanted: &Ref) -> Result<SnapshotId, String> {
    let items = engine
        .snapshots()
        .iter()
        .map(|s| (s.id.0, s.name.clone(), s.id))
        .collect();
    pick("snapshot", wanted, items)
}

pub fn folder(engine: &Engine, wanted: &Ref) -> Result<SnapshotFolderId, String> {
    let items = engine
        .snapshot_folders()
        .iter()
        .map(|f| (f.id.0, f.name.clone(), f.id))
        .collect();
    pick("snapshot folder", wanted, items)
}

pub fn plugin_snapshot(
    engine: &Engine,
    slot: SlotId,
    wanted: &Ref,
) -> Result<PluginSnapshotId, String> {
    let items = engine
        .plugin_snapshots(slot)
        .iter()
        .map(|s| (s.id.0, s.name.clone(), s.id))
        .collect();
    pick("plugin snapshot", wanted, items)
}

pub fn cue_list(engine: &Engine, wanted: &Ref) -> Result<CueListId, String> {
    let items = engine
        .cue_lists()
        .iter()
        .map(|l| (l.id.0, l.name.clone(), l.id))
        .collect();
    pick("cue list", wanted, items)
}

/// A cue by its id, or by its number or name: in `list` if given, else in
/// any list (the armed one first). "List/Number" names the list too.
pub fn cue_in(engine: &Engine, list: Option<CueListId>, wanted: &Ref) -> Result<CueId, String> {
    let name = match wanted {
        Ref::Id(id) => {
            let id = CueId(*id);
            return match engine.cue(id) {
                Some((l, _)) if list.is_none_or(|list| list == l) => Ok(id),
                Some(_) => Err(format!("Cue {} is in another list", id.0)),
                None => Err(format!("There is no cue with id {}", id.0)),
            };
        }
        Ref::Name(name) => name.trim(),
    };
    let lists: Vec<CueListId> = match list {
        Some(list) => vec![list],
        None => {
            let mut lists: Vec<CueListId> = engine.cue_lists().iter().map(|l| l.id).collect();
            if let Some(armed) = engine.armed_cue_list() {
                lists.retain(|l| *l != armed);
                lists.insert(0, armed);
            }
            lists
        }
    };
    let matches = |list: CueListId, by: &dyn Fn(&Cue) -> bool| -> Vec<CueId> {
        let mut found = Vec::new();
        if let Some(list) = engine.cue_list(list) {
            for cue in &list.cues {
                cue.walk(&mut |c| {
                    if by(c) {
                        found.push(c.id);
                    }
                });
            }
        }
        found
    };
    let lower = name.to_lowercase();
    let tests: [&dyn Fn(&Cue) -> bool; 3] = [
        &|c: &Cue| c.number == name,
        &|c: &Cue| c.name == name,
        &|c: &Cue| c.name.to_lowercase() == lower,
    ];
    for test in tests {
        for list in &lists {
            match matches(*list, test).as_slice() {
                [] => {}
                [one] => return Ok(*one),
                several => {
                    return Err(format!(
                        "Several cues are “{name}”: name one by its id ({})",
                        several
                            .iter()
                            .map(|id| id.0.to_string())
                            .collect::<Vec<_>>()
                            .join(", ")
                    ))
                }
            }
        }
    }
    if let Ok(id) = name.parse::<u64>() {
        if engine.cue(CueId(id)).is_some() {
            return cue_in(engine, list, &Ref::Id(id));
        }
    }
    if let Some((list_name, cue)) = name.split_once('/') {
        if let Ok(list) = cue_list(engine, &Ref::Name(list_name.to_string())) {
            return cue_in(engine, Some(list), &Ref::Name(cue.to_string()));
        }
    }
    Err(format!(
        "There is no cue numbered or called “{name}”; get_cue_lists lists them"
    ))
}

pub fn controller(engine: &Engine, wanted: &Ref) -> Result<ControllerId, String> {
    let items = engine
        .controllers()
        .iter()
        .map(|c| (c.id.0, c.name.clone(), c.id))
        .collect();
    pick("controller", wanted, items)
}

/// A control by its id, its name, or "Controller/Control".
pub fn control(engine: &Engine, wanted: &Ref) -> Result<ControlId, String> {
    let items: Vec<(u64, String, ControlId)> = engine
        .controllers()
        .iter()
        .flat_map(|c| c.controls.iter().map(|k| (k.id.0, k.name.clone(), k.id)))
        .collect();
    match (wanted, pick("control", wanted, items.clone())) {
        (_, Ok(id)) => Ok(id),
        (Ref::Name(name), Err(err)) => match name.split_once('/') {
            Some((controller_name, control)) => {
                let id = controller(engine, &Ref::Name(controller_name.to_string()))?;
                let items: Vec<(u64, String, ControlId)> = engine
                    .controller(id)
                    .map(|c| {
                        c.controls
                            .iter()
                            .map(|k| (k.id.0, k.name.clone(), k.id))
                            .collect()
                    })
                    .unwrap_or_default();
                by_name("control", control, &items)
            }
            None => Err(err),
        },
        (_, Err(err)) => Err(err),
    }
}

pub fn map(engine: &Engine, wanted: &Ref) -> Result<ControllerMapId, String> {
    let items = engine
        .controller_maps()
        .iter()
        .map(|m| (m.id.0, m.name.clone(), m.id))
        .collect();
    pick("controller map", wanted, items)
}

pub fn osc_destination(engine: &Engine, wanted: &Ref) -> Result<OscDestinationId, String> {
    let items = engine
        .osc_settings()
        .destinations
        .iter()
        .map(|d| (d.id.0, d.name.clone(), d.id))
        .collect();
    pick("OSC destination", wanted, items)
}

/// A plugin's parameter by its id or its name (exact, any case, or the one
/// whose name contains it).
pub fn param(engine: &mut Engine, slot: SlotId, wanted: &Ref) -> Result<ParamInfo, String> {
    let params = engine.params(slot).map_err(|e| e.to_string())?;
    let plugin = engine
        .slot(slot)
        .map(|s| s.name().to_string())
        .unwrap_or_default();
    match wanted {
        Ref::Id(id) => params
            .into_iter()
            .find(|p| u64::from(p.id) == *id)
            .ok_or_else(|| format!("{plugin} has no parameter {id}; get_params lists them")),
        Ref::Name(name) => {
            let lower = name.trim().to_lowercase();
            let tests: [&dyn Fn(&ParamInfo) -> bool; 3] = [
                &|p: &ParamInfo| p.name == *name,
                &|p: &ParamInfo| p.name.trim().to_lowercase() == lower,
                &|p: &ParamInfo| {
                    p.name.to_lowercase().contains(&lower)
                        || format!("{} {}", p.group, p.name)
                            .to_lowercase()
                            .contains(&lower)
                },
            ];
            for test in tests {
                let found: Vec<&ParamInfo> = params.iter().filter(|p| test(p)).collect();
                match found.as_slice() {
                    [] => {}
                    [one] => return Ok((*one).clone()),
                    several => {
                        return Err(format!(
                            "Several parameters of {plugin} match “{name}”: {}",
                            several
                                .iter()
                                .take(15)
                                .map(|p| format!("{} ({})", p.name, p.id))
                                .collect::<Vec<_>>()
                                .join(", ")
                        ))
                    }
                }
            }
            if let Ok(id) = name.trim().parse::<u64>() {
                if let Some(p) = params.iter().find(|p| u64::from(p.id) == id) {
                    return Ok(p.clone());
                }
            }
            Err(format!(
                "{plugin} has no parameter called “{name}”; get_params lists them"
            ))
        }
    }
}

/// Check that what a target names exists.
pub fn target(engine: &Engine, target: &ControlTarget) -> Result<(), String> {
    use ControlTarget as T;
    let chain = |id: ChainId| -> Result<(), String> {
        engine
            .chain(id)
            .map(|_| ())
            .ok_or_else(|| format!("There is no chain with id {}", id.0))
    };
    let slot = |id: SlotId| -> Result<(), String> {
        engine
            .slot(id)
            .map(|_| ())
            .ok_or_else(|| format!("There is no plugin with id {}", id.0))
    };
    match *target {
        T::ChainInputGain { chain: c }
        | T::ChainOutputGain { chain: c }
        | T::ChainMute { chain: c }
        | T::ChainBypass { chain: c }
        | T::ChainMidiMute { chain: c } => chain(c),
        T::SlotMidiMute { slot: s }
        | T::SlotBypass { slot: s }
        | T::SlotOff { slot: s }
        | T::SlotMute { slot: s }
        | T::Param { slot: s, .. } => slot(s),
        T::RecallSnapshot { snapshot } => engine
            .snapshot(snapshot)
            .map(|_| ())
            .ok_or_else(|| format!("There is no snapshot with id {}", snapshot.0)),
        T::GoCue { cue } => engine
            .cue(cue)
            .map(|_| ())
            .ok_or_else(|| format!("There is no cue with id {}", cue.0)),
        _ => Ok(()),
    }
}

/// A number and its unit as a plugin shows it, made comparable: `1.2 kHz`
/// is `1200 hz`, `250 ms` is `0.25 s`. `-inf dB` is minus infinity.
fn reading(text: &str) -> Option<(f64, String)> {
    let text = text.trim().replace('\u{2212}', "-");
    let lower = text.to_lowercase();
    let (number, rest) = if lower.starts_with("-inf") || lower.starts_with("-∞") {
        let rest = lower
            .trim_start_matches("-inf")
            .trim_start_matches("inity")
            .trim_start_matches("-∞");
        (f64::NEG_INFINITY, rest.to_string())
    } else {
        let end = text
            .char_indices()
            .find(|(i, c)| {
                !(c.is_ascii_digit() || *c == '.' || ((*c == '-' || *c == '+') && *i == 0))
            })
            .map_or(text.len(), |(i, _)| i);
        let number: f64 = text[..end].parse().ok()?;
        (number, lower[end..].to_string())
    };
    let unit = rest.trim().to_string();
    Some(match unit.as_str() {
        "khz" | "k" => (number * 1000.0, "hz".to_string()),
        "ms" => (number / 1000.0, "s".to_string()),
        "sec" | "secs" | "seconds" => (number, "s".to_string()),
        _ => (number, unit),
    })
}

/// The normalized value at which a plugin shows `text`.
pub fn value_for_text(
    engine: &mut Engine,
    slot: SlotId,
    param: &ParamInfo,
    text: &str,
) -> Result<f64, String> {
    let wanted = text.trim();
    let squash = |s: &str| s.split_whitespace().collect::<String>().to_lowercase();
    let wanted_squashed = squash(wanted);
    // What the plugin shows, read as a number: a bare number is in the
    // parameter's unit.
    let unit_of_param = param.unit.trim().to_string();
    let shown = |t: &str| -> Option<(f64, String)> {
        let (n, u) = reading(t)?;
        if u.is_empty() && !unit_of_param.is_empty() {
            reading(&format!("{t} {unit_of_param}")).or(Some((n, u)))
        } else {
            Some((n, u))
        }
    };
    let fits = |target_unit: &str, unit: &str| {
        target_unit.is_empty() || unit.is_empty() || target_unit == unit
    };

    // A switch or a list: try every state.
    if param.steps > 0 && param.steps <= 1000 {
        let states: Vec<(f64, String)> = (0..=param.steps)
            .map(|k| {
                let v = f64::from(k) / f64::from(param.steps);
                (v, engine.param_text(slot, param.id, v))
            })
            .collect();
        if let Some((v, _)) = states
            .iter()
            .find(|(_, t)| squash(t) == wanted_squashed)
            .or_else(|| {
                states
                    .iter()
                    .find(|(_, t)| squash(t).starts_with(&wanted_squashed))
            })
        {
            return Ok(*v);
        }
        if let Some((target, unit)) = reading(wanted) {
            if let Some((v, _)) = states.iter().find(|(_, t)| {
                shown(t).is_some_and(|(n, u)| {
                    fits(&unit, &u) && (n - target).abs() <= 1e-6 * target.abs().max(1.0)
                })
            }) {
                return Ok(*v);
            }
        }
        return Err(format!(
            "{} has no state shown as “{wanted}”; its states are: {}",
            param.name,
            states
                .iter()
                .take(40)
                .map(|(_, t)| t.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }

    // Continuous: look along the range, then narrow down.
    const SAMPLES: usize = 200;
    let samples: Vec<(f64, String)> = (0..=SAMPLES)
        .map(|i| {
            let v = i as f64 / SAMPLES as f64;
            (v, engine.param_text(slot, param.id, v))
        })
        .collect();
    if let Some((v, _)) = samples.iter().find(|(_, t)| squash(t) == wanted_squashed) {
        return Ok(*v);
    }
    let Some((target, unit)) = reading(wanted) else {
        return Err(format!(
            "“{wanted}” is not a value {} shows (it shows values like “{}”)",
            param.name,
            samples[SAMPLES / 2].1
        ));
    };
    let read = |t: &str| shown(t).filter(|(_, u)| fits(&unit, u));
    let points: Vec<(f64, f64)> = samples
        .iter()
        .filter_map(|(v, t)| read(t).map(|(n, _)| (*v, n)))
        .collect();
    if points.is_empty() {
        return Err(format!(
            "{} does not show values in “{unit}” (it shows values like “{}”)",
            param.name,
            samples[SAMPLES / 2].1
        ));
    }
    // A neighbouring pair of samples the wanted value lies between.
    let bracket = points.windows(2).find(|w| {
        let (a, b) = (w[0].1, w[1].1);
        (a <= target && target <= b) || (b <= target && target <= a)
    });
    let Some(pair) = bracket else {
        let (low, high) = points
            .iter()
            .fold((f64::INFINITY, f64::NEG_INFINITY), |acc, p| {
                (acc.0.min(p.1), acc.1.max(p.1))
            });
        return Err(format!(
            "{} goes from {low} to {high}{}; {target} is outside that",
            param.name,
            if unit.is_empty() {
                String::new()
            } else {
                format!(" {unit}")
            }
        ));
    };
    let (mut lo, mut hi) = (pair[0], pair[1]);
    for _ in 0..40 {
        let mid = (lo.0 + hi.0) / 2.0;
        let Some((n, _)) = read(&engine.param_text(slot, param.id, mid)) else {
            break;
        };
        // Keep the half the target is in.
        if (lo.1 <= target) == (n <= target) && lo.1 != target {
            lo = (mid, n);
        } else {
            hi = (mid, n);
        }
    }
    let best = if (lo.1 - target).abs() <= (hi.1 - target).abs() {
        lo.0
    } else {
        hi.0
    };
    Ok(best)
}
