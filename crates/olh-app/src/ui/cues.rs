//! The Cue lists window: lists on the left, the chosen list's cues in the
//! middle (groups and the cues in them), the chosen cue's settings on the
//! right. Every change applies as it is made.

use std::collections::HashSet;

use olh_core::cues::{self, MuteSwitch, RouteSwitch};
use olh_core::session::{
    ControllerMapId, CueId, CueListId, MidiRouteId, OscDestinationId, PluginSnapshotId, SnapshotId,
};
use olh_core::transport::TimeSignature;
use olh_core::{ChainId, Cue, CueAction, CueList, CueTarget, GroupMode, PatchChange, SlotId};

use super::kit::{self, Glyph, Kind, Led, Pill, Tone};
use super::{theme, Action, UiState};

use gpui_kit::{AnyElement, IntoElement};

use crate::ui::act::Frame;

/// A kind of cue to add.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NewCue {
    Group,
    Snapshot,
    PluginSnapshot,
    Gain,
    State,
    MidiMute,
    MidiRoutes,
    Tempo,
    AudioRoute,
    ControllerMap,
    SendOsc,
    SendMidi,
    Note,
}

impl NewCue {
    pub const ALL: [NewCue; 13] = [
        NewCue::Group,
        NewCue::Snapshot,
        NewCue::PluginSnapshot,
        NewCue::Gain,
        NewCue::State,
        NewCue::MidiMute,
        NewCue::MidiRoutes,
        NewCue::Tempo,
        NewCue::AudioRoute,
        NewCue::ControllerMap,
        NewCue::SendOsc,
        NewCue::SendMidi,
        NewCue::Note,
    ];

    pub fn label(self) -> &'static str {
        match self {
            NewCue::Group => "Group",
            NewCue::Snapshot => "Snapshot",
            NewCue::PluginSnapshot => "Plugin snapshot",
            NewCue::Gain => "Gain",
            NewCue::State => "Processing state",
            NewCue::MidiMute => "MIDI mute",
            NewCue::MidiRoutes => "MIDI routes",
            NewCue::Tempo => "Tempo",
            NewCue::AudioRoute => "Audio patch",
            NewCue::ControllerMap => "Controller map",
            NewCue::SendOsc => "Send OSC",
            NewCue::SendMidi => "Send MIDI",
            NewCue::Note => "Note",
        }
    }
}

/// What the window needs besides the lists: names to show and pick from.
pub struct CueInfo<'a> {
    pub lists: &'a [CueList],
    pub armed: Option<CueListId>,
    /// For each list: the step GO fires next, and the one fired last.
    pub places: Vec<(CueListId, Option<CueId>, Option<CueId>)>,
    pub running: HashSet<CueId>,
    pub chains: Vec<(ChainId, String)>,
    /// Plugins as `Plugin · Chain`.
    pub plugins: Vec<(SlotId, String)>,
    pub snapshots: Vec<(SnapshotId, String)>,
    /// Each plugin's own snapshots.
    pub plugin_snapshots: Vec<(SlotId, Vec<(PluginSnapshotId, String)>)>,
    /// The parameters of the plugin the chosen cue recalls a snapshot of.
    pub params: &'a [(u32, String)],
    /// MIDI routes as `Keys → Piano`.
    pub routes: Vec<(MidiRouteId, String)>,
    /// Where send-OSC cues can send to.
    pub osc_destinations: Vec<(OscDestinationId, String)>,
    pub controller_maps: Vec<(ControllerMapId, String)>,
    pub outputs: &'a [String],
}

impl CueInfo<'_> {
    fn chain_name(&self, id: ChainId) -> String {
        self.chains
            .iter()
            .find(|(c, _)| *c == id)
            .map_or("a chain that is gone".into(), |(_, n)| n.clone())
    }

    fn target_name(&self, target: CueTarget) -> String {
        match target {
            CueTarget::Chain { chain } => self.chain_name(chain),
            CueTarget::Plugin { slot } => self
                .plugins
                .iter()
                .find(|(s, _)| *s == slot)
                .map_or("a plugin that is gone".into(), |(_, n)| n.clone()),
        }
    }

    fn plugin_snapshot_name(&self, slot: SlotId, id: Option<PluginSnapshotId>) -> String {
        let Some(id) = id else {
            return "None".into();
        };
        self.plugin_snapshots
            .iter()
            .find(|(s, _)| *s == slot)
            .and_then(|(_, list)| list.iter().find(|(p, _)| *p == id))
            .map_or("a snapshot that is gone".into(), |(_, n)| n.clone())
    }

    fn snapshot_name(&self, id: Option<SnapshotId>) -> String {
        match id {
            None => "None".into(),
            Some(id) => self
                .snapshots
                .iter()
                .find(|(s, _)| *s == id)
                .map_or("a snapshot that is gone".into(), |(_, n)| n.clone()),
        }
    }
}

/// What a cue does, in a few words: for the lists and tooltips.
pub fn cue_detail(cue: &Cue, info: &CueInfo<'_>) -> String {
    let what = match &cue.action {
        CueAction::Group { mode, cues } => match (mode, cues.len()) {
            (GroupMode::FireAll, 1) => "Fires 1 cue".to_string(),
            (GroupMode::FireAll, n) => format!("Fires {n} cues"),
            (GroupMode::StepInto, 1) => "1 cue, stepped through".to_string(),
            (GroupMode::StepInto, n) => format!("{n} cues, stepped through"),
        },
        CueAction::Snapshot { snapshot } => format!("Recalls {}", info.snapshot_name(*snapshot)),
        CueAction::PluginSnapshot {
            slot,
            snapshot,
            params,
        } => {
            let which = info.plugin_snapshot_name(*slot, *snapshot);
            let plugin = info.target_name(CueTarget::Plugin { slot: *slot });
            match params {
                Some(params) => format!(
                    "Recalls {which} on {plugin}, {} parameter{}",
                    params.len(),
                    if params.len() == 1 { "" } else { "s" }
                ),
                None => format!("Recalls {which} on {plugin}"),
            }
        }
        CueAction::Gain { chain, .. } => format!("Gain of {}", info.chain_name(*chain)),
        CueAction::State { target, .. } => format!("State of {}", info.target_name(*target)),
        CueAction::MidiMute { targets } => format!("MIDI mute of {}", targets.len()),
        CueAction::MidiRoutes { routes } => match routes.len() {
            1 => "Switches 1 MIDI route".to_string(),
            n => format!("Switches {n} MIDI routes"),
        },
        CueAction::Tempo {
            bpm,
            time_signature,
        } => match time_signature {
            Some(signature) => format!("Tempo {bpm:.1} bpm in {signature}"),
            None => format!("Tempo {bpm:.1} bpm"),
        },
        CueAction::AudioRoute { chain, .. } => format!("Patches {}", info.chain_name(*chain)),
        CueAction::SendMidi { port, .. } => format!("Sends MIDI to {port}"),
        CueAction::ControllerMap { map } => {
            match map.and_then(|id| info.controller_maps.iter().find(|(m, _)| *m == id)) {
                Some((_, name)) => format!("Controls follow {name}"),
                None => "Controls follow no map".to_string(),
            }
        }
        CueAction::SendOsc {
            destination,
            message,
        } => {
            let to = destination
                .and_then(|id| info.osc_destinations.iter().find(|(d, _)| *d == id))
                .map_or("nowhere".to_string(), |(_, name)| name.clone());
            let address = message.split_whitespace().next().unwrap_or("");
            format!("Sends {address} to {to}")
        }
        CueAction::Note => "A note".to_string(),
    };
    let mut times = Vec::new();
    if cue.pre_wait > 0.0 {
        times.push(format!("wait {}", seconds_text(cue.pre_wait)));
    }
    if cue.fade > 0.0 && cue.action.can_fade() {
        times.push(format!("fade {}", seconds_text(cue.fade)));
    }
    if cue.post_wait > 0.0 {
        times.push(format!("then {}", seconds_text(cue.post_wait)));
    }
    if times.is_empty() {
        what
    } else {
        format!("{what} · {}", times.join(" · "))
    }
}

/// `2.5 s`, `0 s`.
pub fn seconds_text(seconds: f64) -> String {
    let tenths = (seconds * 10.0).round() / 10.0;
    if tenths.fract() == 0.0 {
        format!("{tenths:.0} s")
    } else {
        format!("{tenths:.1} s")
    }
}

type Row<'a> = (&'a Cue, usize, Option<CueId>, usize, usize);

fn flatten<'a>(cues: &'a [Cue], depth: usize, parent: Option<CueId>, out: &mut Vec<Row<'a>>) {
    for (index, cue) in cues.iter().enumerate() {
        out.push((cue, depth, parent, index, cues.len()));
        flatten(cue.children(), depth + 1, Some(cue.id), out);
    }
}

struct RowContext {
    is_next: bool,
    is_last: bool,
    is_step: bool,
    running: bool,
}

/// The Cue lists window, when open.
pub fn cue_lists_window(
    info: &CueInfo<'_>,
    state: &mut UiState,
    f: &mut Frame,
) -> Option<(usize, AnyElement)> {
    let _ = (info, state, f);
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seconds_read_simply() {
        assert_eq!(seconds_text(0.0), "0 s");
        assert_eq!(seconds_text(2.5), "2.5 s");
        assert_eq!(seconds_text(3.04), "3 s");
        assert_eq!(seconds_text(12.0), "12 s");
    }

    #[test]
    fn cues_describe_what_they_do_and_when() {
        let info = CueInfo {
            lists: &[],
            armed: None,
            places: Vec::new(),
            running: HashSet::new(),
            chains: vec![(ChainId(1), "Vox".into())],
            plugins: vec![(SlotId(4), "Comp · Vox".into())],
            snapshots: vec![(SnapshotId(2), "Verse".into())],
            plugin_snapshots: vec![(SlotId(4), vec![(PluginSnapshotId(5), "Soft".into())])],
            params: &[],
            routes: Vec::new(),
            osc_destinations: Vec::new(),
            controller_maps: Vec::new(),
            outputs: &[],
        };
        let plugin = Cue::new(
            CueId(6),
            "",
            CueAction::PluginSnapshot {
                slot: SlotId(4),
                snapshot: Some(PluginSnapshotId(5)),
                params: Some(vec![0, 1]),
            },
        );
        assert_eq!(
            cue_detail(&plugin, &info),
            "Recalls Soft on Comp · Vox, 2 parameters"
        );
        let mut cue = Cue::new(
            CueId(3),
            "",
            CueAction::Snapshot {
                snapshot: Some(SnapshotId(2)),
            },
        );
        assert_eq!(cue_detail(&cue, &info), "Recalls Verse");
        cue.pre_wait = 1.0;
        cue.fade = 2.5;
        cue.post_wait = 3.0;
        assert_eq!(
            cue_detail(&cue, &info),
            "Recalls Verse · wait 1 s · fade 2.5 s · then 3 s"
        );
        let gone = Cue::new(
            CueId(4),
            "",
            CueAction::Gain {
                chain: ChainId(9),
                input_gain_db: None,
                output_gain_db: Some(-3.0),
                mute: None,
            },
        );
        assert_eq!(cue_detail(&gone, &info), "Gain of a chain that is gone");
    }
}
