//! The engine's side of cue lists: editing them, firing and stepping
//! through them, and the waits and fades that go on after a cue fires.
//!
//! Waits and fades run on the control thread, moved on by
//! [`Engine::idle`]: a fade sets its values a little further every time,
//! and the gains and parameters it sets glide between those steps on the
//! audio thread as any change does.

use std::collections::HashSet;
use std::time::{Duration, Instant};

use super::{Engine, EngineError, EngineEvent};
use crate::cues::{self, Cue, CueAction, CueList, CueTarget, GroupMode, PatchChange, Step};
use crate::load::MarkerKind;
use crate::midi::ControlTarget;
use crate::session::{ChainId, CueId, CueListId, SlotId, SnapshotId};

/// Where a list has got to.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct ListState {
    /// The step GO fires next, once one has been set or fired.
    pub next: Option<CueId>,
    /// The step fired last.
    pub last: Option<CueId>,
}

/// A cue waiting for its moment.
struct Pending {
    at: Instant,
    /// The step that fired it, which shows as running until it is done.
    step: CueId,
    cue: Cue,
}

/// Values on their way from where they were to where a cue sends them.
struct Fade {
    step: CueId,
    start: Instant,
    length: Duration,
    kind: FadeKind,
}

enum FadeKind {
    Gain {
        chain: ChainId,
        input: Option<(f32, f32)>,
        output: Option<(f32, f32)>,
    },
    Tempo {
        from: f64,
        to: f64,
    },
    Snapshot {
        snapshot: SnapshotId,
        gains: Vec<GainFade>,
        params: Vec<(SlotId, u32, f64, f64)>,
    },
}

/// A chain's input gain (when the snapshot has one) and output gain, from
/// and to.
struct GainFade {
    chain: ChainId,
    input: Option<(f32, f32)>,
    output: (f32, f32),
}

/// The waits and fades going on.
#[derive(Default)]
pub(crate) struct CuePlayer {
    pending: Vec<Pending>,
    fades: Vec<Fade>,
}

/// Where the engine gets the time from: the system clock, or a test's.
pub type Clock = Box<dyn Fn() -> Instant>;

fn lerp(from: f64, to: f64, t: f64) -> f64 {
    from + (to - from) * t
}

impl Engine {
    // --- lists ---------------------------------------------------------------

    pub fn cue_lists(&self) -> &[CueList] {
        &self.cue_lists
    }

    pub fn cue_list(&self, id: CueListId) -> Option<&CueList> {
        self.cue_lists.iter().find(|l| l.id == id)
    }

    fn cue_list_index(&self, id: CueListId) -> Result<usize, EngineError> {
        self.cue_lists
            .iter()
            .position(|l| l.id == id)
            .ok_or(EngineError::NoSuchCueList(id))
    }

    /// A new, empty cue list, numbered after the others. The first one is
    /// armed.
    pub fn add_cue_list(&mut self, name: impl Into<String>) -> CueListId {
        let id = CueListId(self.alloc_id());
        let number = self.cue_lists.iter().map(|l| l.number).max().unwrap_or(0) + 1;
        self.cue_lists.push(CueList {
            id,
            name: name.into(),
            number,
            cues: Vec::new(),
        });
        if self.armed_list.is_none() {
            self.armed_list = Some(id);
        }
        self.modified = true;
        id
    }

    pub fn rename_cue_list(
        &mut self,
        id: CueListId,
        name: impl Into<String>,
    ) -> Result<(), EngineError> {
        let index = self.cue_list_index(id)?;
        self.cue_lists[index].name = name.into();
        self.modified = true;
        Ok(())
    }

    pub fn set_cue_list_number(&mut self, id: CueListId, number: u32) -> Result<(), EngineError> {
        let index = self.cue_list_index(id)?;
        self.cue_lists[index].number = number;
        self.modified = true;
        Ok(())
    }

    /// Remove a list and its cues; what they were waiting to do is
    /// forgotten.
    pub fn remove_cue_list(&mut self, id: CueListId) -> Result<(), EngineError> {
        let index = self.cue_list_index(id)?;
        let list = self.cue_lists.remove(index);
        let mut gone = HashSet::new();
        for cue in &list.cues {
            cue.walk(&mut |c| {
                gone.insert(c.id);
            });
        }
        self.forget_cues(&gone);
        self.cue_state.remove(&id);
        if self.armed_list == Some(id) {
            self.armed_list = self.cue_lists.first().map(|l| l.id);
        }
        self.modified = true;
        Ok(())
    }

    pub fn move_cue_list(&mut self, id: CueListId, to_index: usize) -> Result<(), EngineError> {
        let index = self.cue_list_index(id)?;
        let list = self.cue_lists.remove(index);
        let to_index = to_index.min(self.cue_lists.len());
        self.cue_lists.insert(to_index, list);
        self.modified = true;
        Ok(())
    }

    /// The list GO, the keyboard and MIDI controls act on.
    pub fn armed_cue_list(&self) -> Option<CueListId> {
        self.armed_list
    }

    pub fn arm_cue_list(&mut self, id: CueListId) -> Result<(), EngineError> {
        self.cue_list_index(id)?;
        self.armed_list = Some(id);
        self.modified = true;
        Ok(())
    }

    // --- cues ----------------------------------------------------------------

    /// A cue anywhere in any list, with the list it is in.
    pub fn cue(&self, id: CueId) -> Option<(CueListId, &Cue)> {
        self.cue_lists
            .iter()
            .find_map(|l| cues::find(&l.cues, id).map(|c| (l.id, c)))
    }

    fn list_of_cue(&self, id: CueId) -> Result<usize, EngineError> {
        self.cue_lists
            .iter()
            .position(|l| cues::find(&l.cues, id).is_some())
            .ok_or(EngineError::NoSuchCue)
    }

    fn assign_cue_ids(&mut self, cue: &mut Cue) {
        cue.id = CueId(self.alloc_id());
        if let Some(children) = cue.children_mut() {
            for child in children.iter_mut() {
                self.assign_cue_ids(child);
            }
        }
    }

    /// Put a cue (and any cues in it) into a list: at the top of the list,
    /// or into the group `parent`, at `index` (the end if `None`). It and
    /// its cues are given new ids; the new id is returned.
    pub fn add_cue(
        &mut self,
        list: CueListId,
        parent: Option<CueId>,
        index: Option<usize>,
        mut cue: Cue,
    ) -> Result<CueId, EngineError> {
        let li = self.cue_list_index(list)?;
        self.assign_cue_ids(&mut cue);
        let id = cue.id;
        let cue = cue.normalized();
        let target = match parent {
            None => &mut self.cue_lists[li].cues,
            Some(parent) => cues::find_mut(&mut self.cue_lists[li].cues, parent)
                .ok_or(EngineError::NoSuchCue)?
                .children_mut()
                .ok_or(EngineError::NotAGroup)?,
        };
        let index = index.unwrap_or(target.len()).min(target.len());
        target.insert(index, cue);
        self.modified = true;
        Ok(id)
    }

    /// Add a cue that recalls a snapshot to the end of the armed list (a
    /// new list if there is none): a group named `name`, holding the recall.
    pub fn add_snapshot_cue(
        &mut self,
        name: impl Into<String>,
        snapshot: Option<SnapshotId>,
    ) -> CueId {
        let list = match self.armed_list {
            Some(list) => list,
            None => self.add_cue_list("Cues"),
        };
        let recall = Cue::new(CueId(0), "", CueAction::Snapshot { snapshot });
        let group = Cue::new(
            CueId(0),
            name,
            CueAction::Group {
                mode: GroupMode::FireAll,
                cues: vec![recall],
            },
        );
        self.add_cue(list, None, None, group)
            .expect("the armed list exists")
    }

    /// Replace a cue's settings (its id says which); for a group, the cues
    /// in it are replaced too.
    pub fn update_cue(&mut self, cue: Cue) -> Result<(), EngineError> {
        let li = self.list_of_cue(cue.id)?;
        let target =
            cues::find_mut(&mut self.cue_lists[li].cues, cue.id).ok_or(EngineError::NoSuchCue)?;
        let cue = cue.normalized();
        if *target != cue {
            *target = cue;
            self.modified = true;
        }
        Ok(())
    }

    /// Remove a cue, and any cues in it.
    pub fn remove_cue(&mut self, id: CueId) -> Result<(), EngineError> {
        let li = self.list_of_cue(id)?;
        let list_id = self.cue_lists[li].id;
        // Where GO was, by place, so it stays there if its step goes.
        let before = cues::steps(&self.cue_lists[li].cues);
        let state = self.cue_state.get(&list_id).copied().unwrap_or_default();
        let next_at = state
            .next
            .and_then(|next| before.iter().position(|s| s.cue == next));

        let removed = cues::take(&mut self.cue_lists[li].cues, id).ok_or(EngineError::NoSuchCue)?;
        let mut gone = HashSet::new();
        removed.walk(&mut |c| {
            gone.insert(c.id);
        });
        self.forget_cues(&gone);

        let after = cues::steps(&self.cue_lists[li].cues);
        let state = self.cue_state.entry(list_id).or_default();
        if state.next.is_some_and(|n| gone.contains(&n)) {
            state.next = next_at.and_then(|at| after.get(at)).map(|s| s.cue);
            if state.next.is_none() && state.last.is_none() {
                state.next = after.first().map(|s| s.cue);
            }
        }
        if state.last.is_some_and(|l| gone.contains(&l)) {
            state.last = None;
        }
        self.modified = true;
        Ok(())
    }

    /// Forget what removed cues were waiting to do, and their controls.
    fn forget_cues(&mut self, gone: &HashSet<CueId>) {
        self.player.pending.retain(|p| !gone.contains(&p.step));
        self.player.fades.retain(|f| !gone.contains(&f.step));
        self.mappings
            .retain(|m| !matches!(m.target, ControlTarget::GoCue { cue } if gone.contains(&cue)));
        self.commit();
    }

    /// Move a cue: to the top of `list`, or into the group `parent`, at
    /// `index` (counted once it has been taken out).
    pub fn move_cue(
        &mut self,
        id: CueId,
        list: CueListId,
        parent: Option<CueId>,
        index: usize,
    ) -> Result<(), EngineError> {
        let from = self.list_of_cue(id)?;
        let to = self.cue_list_index(list)?;
        if let Some(parent) = parent {
            // Not into itself, nor into a group inside it.
            let moved = cues::find(&self.cue_lists[from].cues, id).ok_or(EngineError::NoSuchCue)?;
            if cues::find(std::slice::from_ref(moved), parent).is_some() {
                return Err(EngineError::NotAGroup);
            }
            let group =
                cues::find(&self.cue_lists[to].cues, parent).ok_or(EngineError::NoSuchCue)?;
            if !group.action.is_group() {
                return Err(EngineError::NotAGroup);
            }
        }
        let cue = cues::take(&mut self.cue_lists[from].cues, id).ok_or(EngineError::NoSuchCue)?;
        let target = match parent {
            None => &mut self.cue_lists[to].cues,
            Some(parent) => cues::find_mut(&mut self.cue_lists[to].cues, parent)
                .and_then(Cue::children_mut)
                .expect("checked above"),
        };
        let index = index.min(target.len());
        target.insert(index, cue);
        self.modified = true;
        Ok(())
    }

    /// Put a copy of a cue (and any cues in it, with new ids) at a place;
    /// returns the copy's id.
    pub fn copy_cue(
        &mut self,
        id: CueId,
        list: CueListId,
        parent: Option<CueId>,
        index: usize,
    ) -> Result<CueId, EngineError> {
        let (_, cue) = self.cue(id).ok_or(EngineError::NoSuchCue)?;
        let copy = cue.clone();
        self.add_cue(list, parent, Some(index), copy)
    }

    /// The steps GO goes through in a list.
    pub fn cue_steps(&self, list: CueListId) -> Vec<Step> {
        self.cue_list(list)
            .map(|l| cues::steps(&l.cues))
            .unwrap_or_default()
    }

    /// The step GO fires next in a list: the first until one has fired,
    /// none once the last has.
    pub fn next_cue(&self, list: CueListId) -> Option<CueId> {
        let steps = self.cue_steps(list);
        let state = self.cue_state.get(&list).copied().unwrap_or_default();
        match state.next {
            Some(next) if steps.iter().any(|s| s.cue == next) => Some(next),
            _ if state.last.is_none() => steps.first().map(|s| s.cue),
            _ => None,
        }
    }

    /// The step fired last in a list.
    pub fn last_fired_cue(&self, list: CueListId) -> Option<CueId> {
        self.cue_state.get(&list).and_then(|s| s.last)
    }

    /// Whether a step is still waiting to finish something it fired, or
    /// fading.
    pub fn cue_is_running(&self, step: CueId) -> bool {
        self.player.pending.iter().any(|p| p.step == step)
            || self.player.fades.iter().any(|f| f.step == step)
    }

    // --- going through a list ------------------------------------------------

    /// Fire the armed list's next step. Does nothing at the end of the list.
    pub fn go(&mut self) -> Result<(), EngineError> {
        let Some(list) = self.armed_list else {
            return Ok(());
        };
        match self.next_cue(list) {
            Some(next) => self.fire_cue(next),
            None => Ok(()),
        }
    }

    /// Fire the step before the one fired last in the armed list. Does
    /// nothing at its start.
    pub fn go_back(&mut self) -> Result<(), EngineError> {
        let Some(list) = self.armed_list else {
            return Ok(());
        };
        let steps = self.cue_steps(list);
        let Some(last) = self.last_fired_cue(list) else {
            return Ok(());
        };
        match steps.iter().position(|s| s.cue == last) {
            Some(index) if index > 0 => self.fire_cue(steps[index - 1].cue),
            _ => Ok(()),
        }
    }

    /// Move what GO fires next in the armed list `by` steps, without firing
    /// anything.
    pub fn step_cue(&mut self, by: isize) {
        let Some(list) = self.armed_list else {
            return;
        };
        let steps = self.cue_steps(list);
        if steps.is_empty() {
            return;
        }
        let at = match self.next_cue(list) {
            Some(next) => steps.iter().position(|s| s.cue == next).unwrap_or(0) as isize,
            // Past the end: one step up is the last.
            None => steps.len() as isize,
        };
        let to = (at + by).clamp(0, steps.len() as isize - 1) as usize;
        self.cue_state.entry(list).or_default().next = Some(steps[to].cue);
    }

    /// GO fires the armed list's first step next.
    pub fn go_to_top(&mut self) {
        let Some(list) = self.armed_list else {
            return;
        };
        let first = self.cue_steps(list).first().map(|s| s.cue);
        self.cue_state.entry(list).or_default().next = first;
    }

    /// GO fires this step of its list next.
    pub fn set_next_cue(&mut self, id: CueId) -> Result<(), EngineError> {
        let li = self.list_of_cue(id)?;
        let list = self.cue_lists[li].id;
        if !self.cue_steps(list).iter().any(|s| s.cue == id) {
            return Err(EngineError::NotAStep);
        }
        self.cue_state.entry(list).or_default().next = Some(id);
        Ok(())
    }

    /// Stop everything cues are still waiting to do, and every fade where
    /// it is.
    pub fn stop_all_cues(&mut self) {
        self.player.pending.clear();
        self.player.fades.clear();
    }

    /// Fire a cue: its cues go off, each after its own wait. If it is a
    /// step of its list, GO fires the step after it next.
    pub fn fire_cue(&mut self, id: CueId) -> Result<(), EngineError> {
        let li = self.list_of_cue(id)?;
        let list = self.cue_lists[li].id;
        let cue = cues::find(&self.cue_lists[li].cues, id)
            .ok_or(EngineError::NoSuchCue)?
            .clone();
        let steps = cues::steps(&self.cue_lists[li].cues);
        if let Some(index) = steps.iter().position(|s| s.cue == id) {
            let state = self.cue_state.entry(list).or_default();
            state.last = Some(id);
            state.next = steps.get(index + 1).map(|s| s.cue);
        }
        self.load_history
            .mark(MarkerKind::Cue, format!("Cue {}", cue.title()));
        self.events.push(EngineEvent::CueFired { list, cue: id });

        let now = (self.clock)();
        for (delay, leaf) in cues::schedule(&cue) {
            if delay.is_zero() {
                self.run_cue(id, &leaf, now);
            } else {
                self.player.pending.push(Pending {
                    at: now + delay,
                    step: id,
                    cue: leaf,
                });
            }
        }
        Ok(())
    }

    /// Let the engine take its time from somewhere else than the system
    /// clock: for tests, and for rendering a show faster than it plays.
    pub fn set_clock(&mut self, clock: Clock) {
        self.clock = clock;
    }

    /// Move waits and fades on to now. Called by [`Engine::idle`].
    pub(crate) fn advance_cues(&mut self) {
        if self.player.pending.is_empty() && self.player.fades.is_empty() {
            return;
        }
        let now = (self.clock)();
        // What is due goes off in the order it was due.
        loop {
            let due = self
                .player
                .pending
                .iter()
                .enumerate()
                .filter(|(_, p)| p.at <= now)
                .min_by_key(|(_, p)| p.at)
                .map(|(i, _)| i);
            let Some(index) = due else {
                break;
            };
            let pending = self.player.pending.remove(index);
            self.run_cue(pending.step, &pending.cue, pending.at);
        }
        let fades = std::mem::take(&mut self.player.fades);
        for fade in fades {
            let elapsed = now.saturating_duration_since(fade.start);
            let t = if fade.length.is_zero() {
                1.0
            } else {
                (elapsed.as_secs_f64() / fade.length.as_secs_f64()).min(1.0)
            };
            self.apply_fade(&fade.kind, t);
            if t < 1.0 {
                self.player.fades.push(fade);
            } else {
                self.finish_fade(&fade.kind);
            }
        }
    }

    fn apply_fade(&mut self, kind: &FadeKind, t: f64) {
        match kind {
            FadeKind::Gain {
                chain,
                input,
                output,
            } => {
                if let Some((from, to)) = input {
                    let db = lerp(*from as f64, *to as f64, t) as f32;
                    let _ = self.set_chain_input_gain_db(*chain, db);
                }
                if let Some((from, to)) = output {
                    let db = lerp(*from as f64, *to as f64, t) as f32;
                    let _ = self.set_chain_output_gain_db(*chain, db);
                }
            }
            FadeKind::Tempo { from, to } => self.set_tempo(lerp(*from, *to, t)),
            FadeKind::Snapshot { gains, params, .. } => {
                for GainFade {
                    chain,
                    input,
                    output: (from, to),
                } in gains
                {
                    if let Some((a, b)) = input {
                        let _ = self
                            .set_chain_input_gain_db(*chain, lerp(*a as f64, *b as f64, t) as f32);
                    }
                    let _ = self
                        .set_chain_output_gain_db(*chain, lerp(*from as f64, *to as f64, t) as f32);
                }
                for (slot, param, from, to) in params {
                    let _ = self.set_param(*slot, *param, lerp(*from, *to, t));
                }
            }
        }
    }

    fn finish_fade(&mut self, kind: &FadeKind) {
        if let FadeKind::Snapshot { snapshot, .. } = kind {
            self.last_recalled = Some(*snapshot);
            self.events.push(EngineEvent::SnapshotRecalled {
                snapshot: *snapshot,
            });
        }
    }

    /// Carry out what one cue does.
    fn run_cue(&mut self, step: CueId, cue: &Cue, now: Instant) {
        let fade =
            (cue.fade > 0.0 && cue.action.can_fade()).then(|| Duration::from_secs_f64(cue.fade));
        match &cue.action {
            CueAction::Group { .. } | CueAction::Note => {}
            CueAction::Snapshot { snapshot: None } => {}
            CueAction::Snapshot {
                snapshot: Some(snapshot),
            } => match fade {
                None => {
                    let _ = self.recall(*snapshot, false);
                }
                Some(length) => self.start_snapshot_fade(step, *snapshot, now, length),
            },
            CueAction::Gain {
                chain,
                input_gain_db,
                output_gain_db,
                mute,
            } => {
                if let Some(mute) = mute {
                    let _ = self.set_chain_mute(*chain, *mute);
                }
                match fade {
                    None => {
                        if let Some(db) = input_gain_db {
                            let _ = self.set_chain_input_gain_db(*chain, *db);
                        }
                        if let Some(db) = output_gain_db {
                            let _ = self.set_chain_output_gain_db(*chain, *db);
                        }
                    }
                    Some(length) => {
                        let Some(current) = self.chain(*chain) else {
                            return;
                        };
                        let (now_in, now_out) = (current.input_gain_db(), current.output_gain_db());
                        self.player.fades.push(Fade {
                            step,
                            start: now,
                            length,
                            kind: FadeKind::Gain {
                                chain: *chain,
                                input: input_gain_db.map(|to| (now_in, to)),
                                output: output_gain_db.map(|to| (now_out, to)),
                            },
                        });
                    }
                }
            }
            CueAction::State {
                target,
                bypass,
                mute,
                midi_mute,
            } => match *target {
                CueTarget::Chain { chain } => {
                    if let Some(bypass) = bypass {
                        let _ = self.set_chain_bypass(chain, *bypass);
                    }
                    if let Some(mute) = mute {
                        let _ = self.set_chain_mute(chain, *mute);
                    }
                    if let Some(mute) = midi_mute {
                        let _ = self.set_chain_midi_mute(chain, *mute);
                    }
                }
                CueTarget::Plugin { slot } => {
                    if let Some(bypass) = bypass {
                        let _ = self.set_bypass(slot, *bypass);
                    }
                    if let Some(mute) = midi_mute {
                        let _ = self.set_slot_midi_mute(slot, *mute);
                    }
                }
            },
            CueAction::MidiMute { targets } => {
                self.begin_batch();
                for switch in targets {
                    let _ = match switch.target {
                        CueTarget::Chain { chain } => self.set_chain_midi_mute(chain, switch.mute),
                        CueTarget::Plugin { slot } => self.set_slot_midi_mute(slot, switch.mute),
                    };
                }
                self.end_batch();
            }
            CueAction::MidiRoutes { routes } => {
                self.begin_batch();
                for switch in routes {
                    let _ = self.set_midi_route_enabled(switch.route, switch.enabled);
                }
                self.end_batch();
            }
            CueAction::Tempo { bpm } => match fade {
                None => self.set_tempo(*bpm),
                Some(length) => {
                    let from = self.tempo();
                    self.player.fades.push(Fade {
                        step,
                        start: now,
                        length,
                        kind: FadeKind::Tempo { from, to: *bpm },
                    });
                }
            },
            CueAction::AudioRoute {
                chain,
                input,
                output,
            } => {
                match input {
                    PatchChange::Unchanged => {}
                    PatchChange::Off => {
                        let _ = self.set_chain_input(*chain, None);
                    }
                    PatchChange::Channel(first) => {
                        let _ = self.set_chain_input(*chain, Some(*first));
                    }
                }
                match output {
                    PatchChange::Unchanged => {}
                    PatchChange::Off => {
                        let _ = self.set_chain_output(*chain, None);
                    }
                    PatchChange::Channel(first) => {
                        let _ = self.set_chain_output(*chain, Some(*first));
                    }
                }
            }
            CueAction::SendMidi { port, messages } => match cues::parse_midi_messages(messages) {
                Ok(messages) => {
                    for message in messages {
                        self.midi_output.send_now(port, &message);
                    }
                }
                Err(err) => self
                    .events
                    .push(EngineEvent::Error(format!("Cue {}: {err}", cue.title()))),
            },
        }
    }

    /// Start moving to a snapshot over `length`: what can fade (gains and
    /// parameters) glides there, what cannot (bypasses, mutes, MIDI) is set
    /// at once.
    fn start_snapshot_fade(
        &mut self,
        step: CueId,
        snapshot: SnapshotId,
        now: Instant,
        length: Duration,
    ) {
        let Some(target) = self.snapshots.iter().find(|s| s.id == snapshot).cloned() else {
            return;
        };
        let mut gains = Vec::new();
        let mut params = Vec::new();
        for cs in &target.chains {
            let Ok(ci) = self.chain_index(cs.chain) else {
                continue;
            };
            let chain = &self.chains[ci];
            if !chain.snapshot_safe {
                gains.push(GainFade {
                    chain: cs.chain,
                    input: cs.input_gain_db.map(|to| (chain.input_gain_db, to)),
                    output: (chain.output_gain_db, cs.output_gain_db),
                });
                let _ = self.set_chain_mute(cs.chain, cs.mute);
                if let Some(bypass) = cs.bypass {
                    let _ = self.set_chain_bypass(cs.chain, bypass);
                }
                if let Some(mute) = cs.midi_mute {
                    let _ = self.set_chain_midi_mute(cs.chain, mute);
                }
            }
            for ss in &cs.slots {
                let Ok((ci, si)) = self.slot_pos(ss.slot) else {
                    continue;
                };
                if self.chains[ci].snapshot_safe || self.chains[ci].slots[si].snapshot_safe {
                    continue;
                }
                let _ = self.set_bypass(ss.slot, ss.bypass);
                if let Some(mute) = ss.midi_mute {
                    let _ = self.set_slot_midi_mute(ss.slot, mute);
                }
                for &crate::session::ParamValue(param, to) in &ss.params {
                    let from = self.param_value(ss.slot, param).unwrap_or(to);
                    if (from - to).abs() > 1e-7 {
                        params.push((ss.slot, param, from, to));
                    }
                }
            }
        }
        if let Some(routes) = target.midi_routes {
            self.begin_batch();
            for route in routes {
                if self.midi_route(route.id).is_some() {
                    let _ = self.update_midi_route(route);
                }
            }
            self.end_batch();
        }
        // A fade moves parameters, whatever the recall mode: a plugin's
        // full state cannot move gradually.
        self.player.fades.push(Fade {
            step,
            start: now,
            length,
            kind: FadeKind::Snapshot {
                snapshot,
                gains,
                params,
            },
        });
    }
}
