//! Cue lists: a show built as a running order of cues, theatre style.
//!
//! A [`CueList`] is a list of cues. Most are groups: firing a group fires
//! the cues in it, each after its own wait, so one press of GO can recall a
//! snapshot, fade a gain, switch MIDI routes and change the tempo. The cues
//! that do something ([`CueAction`]) recall snapshots, set or fade gains,
//! switch processing states, MIDI mutes and MIDI routes, change the tempo
//! or an audio patch, send MIDI, or hold a note for the operator.
//!
//! **Timing.** Each cue in a group has a pre-wait, which delays it alone,
//! a fade time, for what can fade (a snapshot, a gain, the tempo), and a
//! post-wait: the cues after it in the group wait until its pre-wait, fade
//! and post-wait are done, which makes a sequence.
//!
//! **Stepping.** GO fires the list's next step and moves on to the one
//! after. A step is a cue at the top of the list, or, inside a group set to
//! *step into*, each of its cues in turn, like a list within the list.
//! [`steps`] lays a list out as its steps.

use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::session::{
    ChainId, ControllerMapId, CueId, CueListId, MidiRouteId, OscDestinationId, PluginSnapshotId,
    SlotId, SnapshotId,
};

/// One cue list.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct CueList {
    pub id: CueListId,
    pub name: String,
    /// Its number, for MIDI Show Control and OSC.
    #[serde(default)]
    pub number: u32,
    /// Cues fire from their own MIDI and OSC triggers only while the list
    /// is armed.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub triggers_when_armed: bool,
    #[serde(default)]
    pub cues: Vec<Cue>,
}

/// One cue: what it does, and when.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Cue {
    pub id: CueId,
    /// Free text, `1` or `12.5` or `A`: what the operator calls it.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub number: String,
    #[serde(default)]
    pub name: String,
    #[serde(flatten)]
    pub action: CueAction,
    /// Seconds it waits before it fires, counted from when its group did.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub pre_wait: f64,
    /// Seconds a fade takes, for what can fade; what cannot happens at once.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub fade: f64,
    /// Seconds after its pre-wait and fade that the cues after it in its
    /// group wait. Without one, they do not wait for it.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub post_wait: f64,
    /// An OSC address that fires it, whatever the message's arguments.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub osc_trigger: Option<String>,
}

fn is_zero(value: &f64) -> bool {
    *value == 0.0
}

/// How a group fires.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum GroupMode {
    /// One step: every cue in it fires, and the list moves on.
    #[default]
    FireAll,
    /// Each cue in it is a step of its own, like a list within the list.
    StepInto,
}

/// A chain or a plugin, as a cue sets it.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum CueTarget {
    Chain { chain: ChainId },
    Plugin { slot: SlotId },
}

/// What happens to a chain's audio patch.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum PatchChange {
    /// Left as it is.
    #[default]
    Unchanged,
    /// Patched to nothing.
    Off,
    /// Patched from (or to) this hardware channel on, 0-based.
    Channel(u32),
}

/// A MIDI route switched on or off by a cue.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub struct RouteSwitch {
    pub route: MidiRouteId,
    pub enabled: bool,
}

/// A chain or plugin MIDI muted, or not, by a cue.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub struct MuteSwitch {
    pub target: CueTarget,
    pub mute: bool,
}

/// What a cue does when it fires.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum CueAction {
    /// Cues fired together, each after its own wait.
    Group {
        #[serde(default)]
        mode: GroupMode,
        #[serde(default)]
        cues: Vec<Cue>,
    },
    /// Recall a snapshot; with a fade, move there gradually (parameters
    /// and gains: what a plugin keeps only in its full state cannot fade).
    Snapshot {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        snapshot: Option<SnapshotId>,
    },
    /// Set a chain's gains (with a fade) and mute.
    Gain {
        chain: ChainId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        input_gain_db: Option<f32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        output_gain_db: Option<f32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        mute: Option<bool>,
    },
    /// Recall one of a plugin's own snapshots; with a fade, its parameters
    /// move there gradually.
    PluginSnapshot {
        slot: SlotId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        snapshot: Option<PluginSnapshotId>,
        /// Only these parameters are recalled; absent, all of it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        params: Option<Vec<u32>>,
    },
    /// Set a chain's or plugin's bypass, mute, MIDI mute and (plugins)
    /// processing on or off.
    State {
        target: CueTarget,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        bypass: Option<bool>,
        /// Processing switched off (plugins only).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        off: Option<bool>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        mute: Option<bool>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        midi_mute: Option<bool>,
    },
    /// MIDI mute several chains and plugins at once: a keyboard player
    /// moves from one sound to another while held notes ring on.
    MidiMute {
        #[serde(default)]
        targets: Vec<MuteSwitch>,
    },
    /// Switch MIDI routes on and off.
    MidiRoutes {
        #[serde(default)]
        routes: Vec<RouteSwitch>,
    },
    /// Set the tempo, with a fade, and the time signature.
    Tempo {
        bpm: f64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        time_signature: Option<crate::transport::TimeSignature>,
    },
    /// Patch a chain's input and output.
    AudioRoute {
        chain: ChainId,
        #[serde(default)]
        input: PatchChange,
        #[serde(default)]
        output: PatchChange,
    },
    /// Make a controller map the one the controls follow, or none.
    ControllerMap {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        map: Option<ControllerMapId>,
    },
    /// Send an OSC message, written as text (`/eos/key go 1 0.5 "text"`),
    /// to one of the session's OSC destinations.
    SendOsc {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        destination: Option<OscDestinationId>,
        #[serde(default)]
        message: String,
    },
    /// Send MIDI to an output: messages written in hexadecimal, separated
    /// by semicolons (`C0 05; B0 07 64`). SysEx too.
    SendMidi {
        port: String,
        #[serde(default)]
        messages: String,
    },
    /// Does nothing: a note for the operator ("wait for the drummer").
    Note,
}

impl CueAction {
    /// Its kind, in a word or two.
    pub fn kind_label(&self) -> &'static str {
        match self {
            CueAction::Group {
                mode: GroupMode::FireAll,
                ..
            } => "Group",
            CueAction::Group {
                mode: GroupMode::StepInto,
                ..
            } => "Group, stepped into",
            CueAction::Snapshot { .. } => "Snapshot",
            CueAction::PluginSnapshot { .. } => "Plugin snapshot",
            CueAction::Gain { .. } => "Gain",
            CueAction::State { .. } => "Processing state",
            CueAction::MidiMute { .. } => "MIDI mute",
            CueAction::MidiRoutes { .. } => "MIDI routes",
            CueAction::Tempo { .. } => "Tempo",
            CueAction::AudioRoute { .. } => "Audio patch",
            CueAction::SendOsc { .. } => "Send OSC",
            CueAction::ControllerMap { .. } => "Controller map",
            CueAction::SendMidi { .. } => "Send MIDI",
            CueAction::Note => "Note",
        }
    }

    /// Whether a fade time means anything for it.
    pub fn can_fade(&self) -> bool {
        matches!(
            self,
            CueAction::Snapshot { .. }
                | CueAction::PluginSnapshot { .. }
                | CueAction::Gain { .. }
                | CueAction::Tempo { .. }
        )
    }

    pub fn is_group(&self) -> bool {
        matches!(self, CueAction::Group { .. })
    }
}

impl Cue {
    pub fn new(id: CueId, name: impl Into<String>, action: CueAction) -> Self {
        Self {
            id,
            number: String::new(),
            name: name.into(),
            action,
            pre_wait: 0.0,
            fade: 0.0,
            post_wait: 0.0,
            osc_trigger: None,
        }
    }

    /// The cues in it, if it is a group.
    pub fn children(&self) -> &[Cue] {
        match &self.action {
            CueAction::Group { cues, .. } => cues,
            _ => &[],
        }
    }

    pub fn children_mut(&mut self) -> Option<&mut Vec<Cue>> {
        match &mut self.action {
            CueAction::Group { cues, .. } => Some(cues),
            _ => None,
        }
    }

    /// `12 · Verse`, or just the name or number it has.
    pub fn title(&self) -> String {
        match (self.number.is_empty(), self.name.is_empty()) {
            (false, false) => format!("{} · {}", self.number, self.name),
            (false, true) => self.number.clone(),
            (true, false) => self.name.clone(),
            (true, true) => self.action.kind_label().to_string(),
        }
    }

    /// Waits and fade brought within reason: not negative, not over an
    /// hour, never NaN.
    pub fn normalized(mut self) -> Self {
        let tidy = |v: f64| {
            if v.is_finite() {
                v.clamp(0.0, 3600.0)
            } else {
                0.0
            }
        };
        self.pre_wait = tidy(self.pre_wait);
        self.fade = tidy(self.fade);
        self.post_wait = tidy(self.post_wait);
        if let Some(children) = self.children_mut() {
            for child in children.iter_mut() {
                *child =
                    std::mem::replace(child, Cue::new(CueId(0), "", CueAction::Note)).normalized();
            }
        }
        self
    }

    /// Every cue in it, itself first, depth first.
    /// This cue and every cue inside it, to change.
    pub fn walk_mut(&mut self, f: &mut impl FnMut(&mut Cue)) {
        f(self);
        if let CueAction::Group { cues, .. } = &mut self.action {
            for cue in cues {
                cue.walk_mut(f);
            }
        }
    }

    pub fn walk(&self, f: &mut impl FnMut(&Cue)) {
        f(self);
        for child in self.children() {
            child.walk(f);
        }
    }
}

/// One step of a list, as GO goes through it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Step {
    pub cue: CueId,
    /// How deep it sits: 0 at the top of the list, 1 inside a group
    /// stepped into, and so on.
    pub depth: usize,
}

/// A list laid out as the steps GO goes through, in order: every cue at
/// the top, except that a group set to step into is replaced by its own
/// steps.
pub fn steps(cues: &[Cue]) -> Vec<Step> {
    fn walk(cues: &[Cue], depth: usize, out: &mut Vec<Step>) {
        for cue in cues {
            match &cue.action {
                CueAction::Group {
                    mode: GroupMode::StepInto,
                    cues,
                } => walk(cues, depth + 1, out),
                _ => out.push(Step { cue: cue.id, depth }),
            }
        }
    }
    let mut out = Vec::new();
    walk(cues, 0, &mut out);
    out
}

/// When each cue a step fires goes off, after the step itself: the cues
/// that do something (not the groups), with how long after the step each
/// waits, in the order they go off.
pub fn schedule(cue: &Cue) -> Vec<(Duration, Cue)> {
    fn walk(cue: &Cue, start: f64, out: &mut Vec<(f64, Cue)>) {
        let at = start + cue.pre_wait;
        match &cue.action {
            CueAction::Group { cues, .. } => {
                // Each cue counts its pre-wait from the moment the one
                // before it let the group go on.
                let mut from = at;
                for child in cues {
                    walk(child, from, out);
                    if child.post_wait > 0.0 {
                        from += child.pre_wait + child.fade + child.post_wait;
                    }
                }
            }
            _ => out.push((at, cue.clone())),
        }
    }
    let mut out = Vec::new();
    // The step's own pre-wait counts too.
    walk(cue, 0.0, &mut out);
    out.sort_by(|a, b| a.0.total_cmp(&b.0));
    out.into_iter()
        .map(|(at, cue)| (Duration::from_secs_f64(at.max(0.0)), cue))
        .collect()
}

/// Read the messages of a Send MIDI cue: bytes in hexadecimal, separated
/// by spaces, messages by semicolons or new lines.
pub fn parse_midi_messages(text: &str) -> Result<Vec<Vec<u8>>, String> {
    let mut messages = Vec::new();
    for part in text.split([';', '\n']) {
        let bytes: Vec<&str> = part.split_whitespace().collect();
        if bytes.is_empty() {
            continue;
        }
        let mut message = Vec::with_capacity(bytes.len());
        for byte in bytes {
            let value = u8::from_str_radix(byte.trim_start_matches("0x"), 16)
                .map_err(|_| format!("“{byte}” is not a byte in hexadecimal (00–FF)"))?;
            message.push(value);
        }
        if message[0] < 0x80 {
            return Err(format!(
                "“{}” does not start with a status byte (80–FF)",
                part.trim()
            ));
        }
        messages.push(message);
    }
    Ok(messages)
}

/// Find a cue anywhere in a list of cues.
pub fn find(cues: &[Cue], id: CueId) -> Option<&Cue> {
    for cue in cues {
        if cue.id == id {
            return Some(cue);
        }
        if let Some(found) = find(cue.children(), id) {
            return Some(found);
        }
    }
    None
}

/// Find a cue anywhere in a list of cues, to change it.
pub fn find_mut(cues: &mut [Cue], id: CueId) -> Option<&mut Cue> {
    for cue in cues.iter_mut() {
        if cue.id == id {
            return Some(cue);
        }
        if let Some(children) = cue.children_mut() {
            if let Some(found) = find_mut(children, id) {
                return Some(found);
            }
        }
    }
    None
}

/// Take a cue out of a list of cues, wherever it is, and return it.
pub fn take(cues: &mut Vec<Cue>, id: CueId) -> Option<Cue> {
    if let Some(index) = cues.iter().position(|c| c.id == id) {
        return Some(cues.remove(index));
    }
    for cue in cues.iter_mut() {
        if let Some(children) = cue.children_mut() {
            if let Some(found) = take(children, id) {
                return Some(found);
            }
        }
    }
    None
}

/// Where a cue sits: the group it is in (`None` at the top of the list)
/// and its place there.
pub fn position(cues: &[Cue], id: CueId) -> Option<(Option<CueId>, usize)> {
    fn walk(cues: &[Cue], parent: Option<CueId>, id: CueId) -> Option<(Option<CueId>, usize)> {
        for (index, cue) in cues.iter().enumerate() {
            if cue.id == id {
                return Some((parent, index));
            }
            if let Some(found) = walk(cue.children(), Some(cue.id), id) {
                return Some(found);
            }
        }
        None
    }
    walk(cues, None, id)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn note(id: u64) -> Cue {
        Cue::new(CueId(id), format!("Cue {id}"), CueAction::Note)
    }

    fn group(id: u64, mode: GroupMode, cues: Vec<Cue>) -> Cue {
        Cue::new(
            CueId(id),
            format!("Group {id}"),
            CueAction::Group { mode, cues },
        )
    }

    fn waits(mut cue: Cue, pre: f64, fade: f64, post: f64) -> Cue {
        cue.pre_wait = pre;
        cue.fade = fade;
        cue.post_wait = post;
        cue
    }

    #[test]
    fn steps_go_into_groups_set_to_step_into() {
        let list = vec![
            group(1, GroupMode::FireAll, vec![note(2), note(3)]),
            group(
                4,
                GroupMode::StepInto,
                vec![note(5), group(6, GroupMode::FireAll, vec![note(7)])],
            ),
            note(8),
        ];
        let ids: Vec<(u64, usize)> = steps(&list).iter().map(|s| (s.cue.0, s.depth)).collect();
        assert_eq!(ids, [(1, 0), (5, 1), (6, 1), (8, 0)]);
    }

    #[test]
    fn cues_in_a_group_fire_together_each_after_its_pre_wait() {
        let step = group(
            1,
            GroupMode::FireAll,
            vec![waits(note(2), 0.0, 0.0, 0.0), waits(note(3), 1.5, 0.0, 0.0)],
        );
        let at: Vec<(f64, u64)> = schedule(&step)
            .iter()
            .map(|(d, c)| (d.as_secs_f64(), c.id.0))
            .collect();
        assert_eq!(at, [(0.0, 2), (1.5, 3)]);
    }

    #[test]
    fn a_post_wait_makes_the_cues_after_it_wait_their_turn() {
        // A recalls at once and fades for 2 s, then waits 1 s more; B and C
        // only start counting their own waits once A is done.
        let step = waits(
            group(
                1,
                GroupMode::FireAll,
                vec![
                    waits(note(2), 0.5, 2.0, 1.0),
                    waits(note(3), 0.0, 0.0, 0.0),
                    waits(note(4), 0.25, 0.0, 0.0),
                ],
            ),
            1.0,
            0.0,
            0.0,
        );
        let at: Vec<(f64, u64)> = schedule(&step)
            .iter()
            .map(|(d, c)| (d.as_secs_f64(), c.id.0))
            .collect();
        assert_eq!(at, [(1.5, 2), (4.5, 3), (4.75, 4)]);
    }

    #[test]
    fn groups_inside_groups_fire_all_their_cues() {
        let step = group(
            1,
            GroupMode::FireAll,
            vec![
                waits(
                    group(
                        2,
                        GroupMode::StepInto,
                        vec![note(3), waits(note(4), 1.0, 0.0, 0.0)],
                    ),
                    2.0,
                    0.0,
                    0.0,
                ),
                note(5),
            ],
        );
        let at: Vec<(f64, u64)> = schedule(&step)
            .iter()
            .map(|(d, c)| (d.as_secs_f64(), c.id.0))
            .collect();
        assert_eq!(at, [(0.0, 5), (2.0, 3), (3.0, 4)]);
        // A cue on its own fires after its own pre-wait.
        let alone = waits(note(9), 0.75, 0.0, 0.0);
        assert_eq!(schedule(&alone)[0].0, Duration::from_millis(750));
    }

    #[test]
    fn cues_are_found_moved_and_taken_anywhere_in_a_list() {
        let mut list = vec![
            group(
                1,
                GroupMode::FireAll,
                vec![note(2), group(3, GroupMode::FireAll, vec![note(4)])],
            ),
            note(5),
        ];
        assert_eq!(find(&list, CueId(4)).unwrap().name, "Cue 4");
        assert_eq!(position(&list, CueId(4)), Some((Some(CueId(3)), 0)));
        assert_eq!(position(&list, CueId(5)), Some((None, 1)));
        find_mut(&mut list, CueId(2)).unwrap().name = "Two".into();
        assert_eq!(find(&list, CueId(2)).unwrap().name, "Two");
        let taken = take(&mut list, CueId(3)).unwrap();
        assert_eq!(taken.children().len(), 1);
        assert!(find(&list, CueId(4)).is_none());
        assert!(take(&mut list, CueId(99)).is_none());
    }

    #[test]
    fn midi_to_send_is_read_from_hexadecimal() {
        assert_eq!(
            parse_midi_messages("C0 05; b0 07 64\nF0 7E 7F 06 01 F7").unwrap(),
            [
                vec![0xC0, 5],
                vec![0xB0, 7, 0x64],
                vec![0xF0, 0x7E, 0x7F, 6, 1, 0xF7]
            ]
        );
        assert!(parse_midi_messages("").unwrap().is_empty());
        assert!(parse_midi_messages("C0 GG").is_err());
        assert!(parse_midi_messages("07 64").is_err());
    }

    #[test]
    fn cues_save_only_what_they_use() {
        let mut cue = Cue::new(
            CueId(3),
            "Verse",
            CueAction::Snapshot {
                snapshot: Some(SnapshotId(1)),
            },
        );
        cue.fade = 2.5;
        let json = serde_json::to_value(&cue).unwrap();
        assert_eq!(
            json,
            serde_json::json!({"id": 3, "name": "Verse", "type": "snapshot", "snapshot": 1, "fade": 2.5})
        );
        assert_eq!(serde_json::from_value::<Cue>(json).unwrap(), cue);
        let list = CueList {
            id: CueListId(1),
            name: "Show".into(),
            number: 1,
            triggers_when_armed: false,
            cues: vec![group(2, GroupMode::StepInto, vec![note(4)])],
        };
        let json = serde_json::to_string(&list).unwrap();
        assert_eq!(serde_json::from_str::<CueList>(&json).unwrap(), list);
    }

    #[test]
    fn cues_have_titles_and_tidy_waits() {
        let mut cue = note(1);
        assert_eq!(cue.title(), "Cue 1");
        cue.number = "12.5".into();
        assert_eq!(cue.title(), "12.5 · Cue 1");
        cue.name.clear();
        assert_eq!(cue.title(), "12.5");
        cue.number.clear();
        assert_eq!(cue.title(), "Note");
        let cue = waits(note(2), -1.0, f64::NAN, 1e9).normalized();
        assert_eq!((cue.pre_wait, cue.fade, cue.post_wait), (0.0, 0.0, 3600.0));
    }
}
