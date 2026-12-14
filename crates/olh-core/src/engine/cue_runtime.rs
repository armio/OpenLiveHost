//! The engine's side of cue lists: editing them, firing and stepping
//! through them, and the waits and fades that go on after a cue fires.
//!
//! Waits and fades run on the control thread, moved on by
//! [`Engine::idle`]: a fade sets its values a little further every time,
//! and the gains and parameters it sets glide between those steps on the
//! audio thread as any change does.

use std::collections::HashSet;
use std::time::{Duration, Instant};

use super::plugin_runtime::ParamMove;
use super::snapshot_runtime::{Claimed, GainMove, SnapshotMoves};
use super::{Engine, EngineError, EngineEvent};
use crate::cues::{self, Cue, CueAction, CueList, CueTarget, GroupMode, PatchChange, Step};
use crate::load::MarkerKind;
use crate::midi::ControlTarget;
use crate::session::{ChainId, CueId, CueListId, PluginSnapshotId, SlotId, SnapshotId};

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
        moves: SnapshotMoves,
    },
    /// A plugin snapshot's parameters.
    Params {
        moves: Vec<ParamMove>,
    },
}

impl FadeKind {
    /// What it sets.
    fn claims(&self) -> Claimed {
        let mut claimed = Claimed::default();
        match self {
            FadeKind::Gain {
                chain,
                input,
                output,
            } => {
                if input.is_some() {
                    claimed.input_gains.insert(*chain);
                }
                if output.is_some() {
                    claimed.output_gains.insert(*chain);
                }
            }
            FadeKind::Tempo { .. } => claimed.tempo = true,
            FadeKind::Snapshot { moves } => {
                claimed.tempo = moves.tempo.is_some();
                for gain in &moves.gains {
                    claimed.output_gains.insert(gain.chain);
                    if gain.input.is_some() {
                        claimed.input_gains.insert(gain.chain);
                    }
                }
                claimed.plugins = moves.params.iter().map(|(slot, ..)| *slot).collect();
            }
            FadeKind::Params { moves } => {
                claimed.plugins = moves.iter().map(|(slot, ..)| *slot).collect();
            }
        }
        claimed
    }

    /// Give up what something newer set; whether anything is left to fade.
    fn release(&mut self, claimed: &Claimed) -> bool {
        match self {
            FadeKind::Gain {
                chain,
                input,
                output,
            } => {
                if claimed.input_gains.contains(chain) {
                    *input = None;
                }
                if claimed.output_gains.contains(chain) {
                    *output = None;
                }
                input.is_some() || output.is_some()
            }
            FadeKind::Tempo { .. } => !claimed.tempo,
            FadeKind::Snapshot { moves } => {
                if claimed.tempo {
                    moves.tempo = None;
                }
                for gain in &mut moves.gains {
                    if claimed.input_gains.contains(&gain.chain) {
                        gain.input = None;
                    }
                }
                moves
                    .gains
                    .retain(|gain| !claimed.output_gains.contains(&gain.chain));
                moves
                    .params
                    .retain(|(slot, ..)| !claimed.plugins.contains(slot));
                moves.tempo.is_some() || !moves.gains.is_empty() || !moves.params.is_empty()
            }
            FadeKind::Params { moves } => {
                moves.retain(|(slot, ..)| !claimed.plugins.contains(slot));
                !moves.is_empty()
            }
        }
    }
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
            triggers_when_armed: false,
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

    /// Let cues of a list fire from their own MIDI and OSC triggers only
    /// while it is armed, or always.
    pub fn set_triggers_when_armed(
        &mut self,
        list: CueListId,
        only_armed: bool,
    ) -> Result<(), EngineError> {
        let list = self
            .cue_lists
            .iter_mut()
            .find(|l| l.id == list)
            .ok_or(EngineError::NoSuchCueList(list))?;
        list.triggers_when_armed = only_armed;
        self.modified = true;
        Ok(())
    }

    /// Add a cue that recalls a snapshot to the end of the armed list (a
    /// new list if there is none): a group named `name`, holding the recall.
    pub fn add_snapshot_cue(
        &mut self,
        name: impl Into<String>,
        snapshot: Option<SnapshotId>,
    ) -> CueId {
        self.add_recall_cue(name, CueAction::Snapshot { snapshot })
    }

    /// Add a cue that recalls one of a plugin's snapshots to the end of the
    /// armed list, the same way.
    pub fn add_plugin_snapshot_cue(
        &mut self,
        name: impl Into<String>,
        slot: SlotId,
        snapshot: PluginSnapshotId,
    ) -> CueId {
        self.add_recall_cue(
            name,
            CueAction::PluginSnapshot {
                slot,
                snapshot: Some(snapshot),
                params: None,
            },
        )
    }

    fn add_recall_cue(&mut self, name: impl Into<String>, action: CueAction) -> CueId {
        let list = match self.armed_list {
            Some(list) => list,
            None => self.add_cue_list("Cues"),
        };
        let recall = Cue::new(CueId(0), "", action);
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
        self.player
            .pending
            .retain(|p| !gone.contains(&p.step) && !gone.contains(&p.cue.id));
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
            // The next step was moved away or stopped being one: the step
            // after the one fired last. (If that one is gone too, GO stays
            // put rather than guess: a jump back to the top mid-show is
            // worse than a GO that does nothing.)
            _ => state
                .last
                .and_then(|last| steps.iter().position(|s| s.cue == last))
                .and_then(|at| steps.get(at + 1))
                .map(|s| s.cue),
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
        let to = at.saturating_add(by).clamp(0, steps.len() as isize - 1) as usize;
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

    /// Whether any cue is still waiting to do something, or fading: what
    /// Stop cues would stop.
    pub fn cues_running(&self) -> bool {
        !self.player.pending.is_empty() || !self.player.fades.is_empty()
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
            // The cue as it is now: deleted while it waited, it does not
            // fire; edited, it fires as edited.
            let Some(cue) = self.cue(pending.cue.id).map(|(_, c)| c.clone()) else {
                continue;
            };
            self.run_cue(pending.step, &cue, pending.at);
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
            }
        }
    }

    /// Fades still running give up what something newer set.
    pub(super) fn release_fades(&mut self, claimed: &Claimed) {
        self.player
            .fades
            .retain_mut(|fade| fade.kind.release(claimed));
    }

    /// Start a fade: the fades before it give up what it moves.
    fn start_fade(&mut self, fade: Fade) {
        self.release_fades(&fade.kind.claims());
        self.player.fades.push(fade);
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
            FadeKind::Params { moves } => {
                for (slot, param, from, to) in moves {
                    let _ = self.set_param(*slot, *param, lerp(*from, *to, t));
                }
            }
            FadeKind::Snapshot { moves, .. } => {
                if let Some((from, to)) = moves.tempo {
                    self.set_tempo(lerp(from, to, t));
                }
                for GainMove {
                    chain,
                    input,
                    output: (from, to),
                } in &moves.gains
                {
                    if let Some((a, b)) = input {
                        let _ = self
                            .set_chain_input_gain_db(*chain, lerp(*a as f64, *b as f64, t) as f32);
                    }
                    let _ = self
                        .set_chain_output_gain_db(*chain, lerp(*from as f64, *to as f64, t) as f32);
                }
                for (slot, param, from, to) in &moves.params {
                    let _ = self.set_param(*slot, *param, lerp(*from, *to, t));
                }
            }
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
                        let mut claimed = Claimed::default();
                        if let Some(db) = input_gain_db {
                            let _ = self.set_chain_input_gain_db(*chain, *db);
                            claimed.input_gains.insert(*chain);
                        }
                        if let Some(db) = output_gain_db {
                            let _ = self.set_chain_output_gain_db(*chain, *db);
                            claimed.output_gains.insert(*chain);
                        }
                        self.release_fades(&claimed);
                    }
                    Some(length) => {
                        let Some(current) = self.chain(*chain) else {
                            return;
                        };
                        let (now_in, now_out) = (current.input_gain_db(), current.output_gain_db());
                        self.start_fade(Fade {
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
            CueAction::PluginSnapshot {
                slot,
                snapshot: Some(snapshot),
                params,
            } => {
                let found = self
                    .slot(*slot)
                    .and_then(|s| s.plugin_snapshots().iter().find(|p| p.id == *snapshot))
                    .cloned();
                if let Some(found) = found {
                    let moves = self.recall_plugin_snapshot_with(
                        *slot,
                        &found,
                        params.as_deref(),
                        fade.is_some(),
                    );
                    if let (Some(length), false) = (fade, moves.is_empty()) {
                        self.start_fade(Fade {
                            step,
                            start: now,
                            length,
                            kind: FadeKind::Params { moves },
                        });
                    } else {
                        let mut claimed = Claimed::default();
                        claimed.plugins.insert(*slot);
                        self.release_fades(&claimed);
                    }
                }
            }
            CueAction::PluginSnapshot { snapshot: None, .. } => {}
            CueAction::State {
                target,
                bypass,
                off,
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
                    if let Some(off) = off {
                        let _ = self.set_plugin_off(slot, *off);
                    }
                    if let Some(mute) = mute {
                        let _ = self.set_plugin_mute(slot, *mute);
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
            CueAction::Tempo {
                bpm,
                time_signature,
            } => match fade {
                None => {
                    if let Some(signature) = time_signature {
                        self.set_time_signature(*signature);
                    }
                    self.set_tempo(*bpm);
                    self.release_fades(&Claimed {
                        tempo: true,
                        ..Claimed::default()
                    });
                }
                Some(length) => {
                    if let Some(signature) = time_signature {
                        self.set_time_signature(*signature);
                    }
                    let from = self.tempo();
                    self.start_fade(Fade {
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
            CueAction::ControllerMap { map } => self.activate_controller_map(*map),
            CueAction::SendOsc {
                destination,
                message,
            } => {
                let found = destination.and_then(|id| {
                    self.osc_settings
                        .destinations
                        .iter()
                        .find(|d| d.id == id)
                        .cloned()
                });
                match (found, crate::osc::parse_message(message)) {
                    (Some(destination), Ok(message)) => self.osc_out.push((destination, message)),
                    (None, _) => self.events.push(EngineEvent::Error(format!(
                        "Cue {}: it has no OSC destination",
                        cue.title()
                    ))),
                    (_, Err(err)) => self
                        .events
                        .push(EngineEvent::Error(format!("Cue {}: {err}", cue.title()))),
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

    /// Recall a snapshot as its filter says, moving its gains, parameters
    /// and tempo there over `length`; everything that cannot move
    /// gradually (bypass, mutes, routing, a plugin's full state, which is
    /// not loaded) changes at once.
    fn start_snapshot_fade(
        &mut self,
        step: CueId,
        snapshot: SnapshotId,
        now: Instant,
        length: Duration,
    ) {
        let Some(target) = self.snapshot(snapshot).cloned() else {
            return;
        };
        let moves = self.apply_snapshot(&target, true);
        // The snapshot being faded to is the one recalled from now on:
        // Update stores into it, Next steps on from it, controllers show it.
        self.last_recalled = Some(snapshot);
        self.snapshot_recalls += 1;
        self.events.push(EngineEvent::SnapshotRecalled { snapshot });
        // Older fades give up all this recall set, faded or not.
        self.release_fades(&moves.claimed);
        self.start_fade(Fade {
            step,
            start: now,
            length,
            kind: FadeKind::Snapshot { moves },
        });
    }
}
