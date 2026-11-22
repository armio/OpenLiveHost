//! The engine's side of global snapshots: storing them, recalling them
//! (at once, or faded by a cue), the filter that says what a recall puts
//! back, and the list they are kept in, with its folders.
//!
//! A snapshot stores everything: every chain and plugin, the audio patch,
//! the MIDI routes, the order of chains and plugins, the tempo. A recall
//! puts back what the snapshot's filter lets through, and never touches
//! chains and plugins marked snapshot-safe.

use std::collections::HashSet;

use super::{Engine, EngineError, EngineEvent};
use crate::cues::{Cue, CueAction};
use crate::load::MarkerKind;
use crate::midi::ControlTarget;
use crate::plugin::Event;
use crate::session::{
    Blob, ChainId, ChainSnapshot, Dest, ParamValue, RecallMode, Route, SlotId, SlotSnapshot,
    Snapshot, SnapshotFolderId, SnapshotId, Source,
};
use crate::snapshots::{
    self, NewPluginFilter, SnapshotFilter, SnapshotFolder, SnapshotItem, SnapshotOptions,
    SnapshotPart, UnknownPlugins,
};

/// What a faded recall moves gradually, from where it is to where the
/// snapshot has it.
#[derive(Default)]
pub(super) struct SnapshotMoves {
    pub gains: Vec<GainMove>,
    /// `(plugin, parameter, from, to)`.
    pub params: Vec<(SlotId, u32, f64, f64)>,
    pub tempo: Option<(f64, f64)>,
}

/// A chain's input gain (when the snapshot has one) and output gain, from
/// and to.
pub(super) struct GainMove {
    pub chain: ChainId,
    pub input: Option<(f32, f32)>,
    pub output: (f32, f32),
}

impl Engine {
    // --- the list -------------------------------------------------------------

    /// Every snapshot, in the order of the list.
    pub fn snapshots(&self) -> &[Snapshot] {
        &self.snapshots
    }

    pub fn snapshot(&self, id: SnapshotId) -> Option<&Snapshot> {
        self.snapshots.iter().find(|s| s.id == id)
    }

    fn snapshot_mut(&mut self, id: SnapshotId) -> Result<&mut Snapshot, EngineError> {
        self.snapshots
            .iter_mut()
            .find(|s| s.id == id)
            .ok_or(EngineError::NoSuchSnapshot(id))
    }

    pub fn snapshot_folders(&self) -> &[SnapshotFolder] {
        &self.snapshot_folders
    }

    /// The list as it is shown: snapshots, and folders with theirs.
    pub fn snapshot_items(&self) -> Vec<SnapshotItem> {
        snapshots::snapshot_items(&self.snapshots, &self.snapshot_folders)
    }

    /// A new, empty folder, shown at the end of the list.
    pub fn add_snapshot_folder(&mut self, name: impl Into<String>) -> SnapshotFolderId {
        let id = SnapshotFolderId(self.alloc_id());
        self.snapshot_folders.push(SnapshotFolder {
            id,
            name: name.into(),
            collapsed: false,
        });
        self.modified = true;
        id
    }

    fn folder_mut(&mut self, id: SnapshotFolderId) -> Result<&mut SnapshotFolder, EngineError> {
        self.snapshot_folders
            .iter_mut()
            .find(|f| f.id == id)
            .ok_or(EngineError::NoSuchSnapshotFolder(id))
    }

    pub fn rename_snapshot_folder(
        &mut self,
        id: SnapshotFolderId,
        name: impl Into<String>,
    ) -> Result<(), EngineError> {
        self.folder_mut(id)?.name = name.into();
        self.modified = true;
        Ok(())
    }

    /// Show a folder open or closed in the list.
    pub fn set_snapshot_folder_collapsed(
        &mut self,
        id: SnapshotFolderId,
        collapsed: bool,
    ) -> Result<(), EngineError> {
        self.folder_mut(id)?.collapsed = collapsed;
        self.modified = true;
        Ok(())
    }

    /// Remove a folder. Its snapshots stay where they are, out of folders.
    pub fn remove_snapshot_folder(&mut self, id: SnapshotFolderId) -> Result<(), EngineError> {
        let index = self
            .snapshot_folders
            .iter()
            .position(|f| f.id == id)
            .ok_or(EngineError::NoSuchSnapshotFolder(id))?;
        self.snapshot_folders.remove(index);
        for snapshot in &mut self.snapshots {
            if snapshot.folder == Some(id) {
                snapshot.folder = None;
            }
        }
        self.modified = true;
        Ok(())
    }

    /// Put a snapshot at `index` among the lines of `folder`, or of the list
    /// itself when `folder` is `None` (a folder there counts as one line).
    pub fn move_snapshot(
        &mut self,
        id: SnapshotId,
        folder: Option<SnapshotFolderId>,
        index: usize,
    ) -> Result<(), EngineError> {
        if let Some(folder) = folder {
            self.folder_mut(folder)?;
        }
        let from = self
            .snapshots
            .iter()
            .position(|s| s.id == id)
            .ok_or(EngineError::NoSuchSnapshot(id))?;
        let mut snapshot = self.snapshots.remove(from);
        let at = snapshots::insertion_index(&self.snapshots, &self.snapshot_folders, folder, index);
        snapshot.folder = folder;
        self.snapshots.insert(at, snapshot);
        self.modified = true;
        Ok(())
    }

    /// Put a folder, with its snapshots, at `index` among the lines of the
    /// list.
    pub fn move_snapshot_folder(
        &mut self,
        id: SnapshotFolderId,
        index: usize,
    ) -> Result<(), EngineError> {
        self.folder_mut(id)?;
        let (members, rest): (Vec<Snapshot>, Vec<Snapshot>) = std::mem::take(&mut self.snapshots)
            .into_iter()
            .partition(|s| s.folder == Some(id));
        self.snapshots = rest;
        if members.is_empty() {
            // An empty folder is shown at the end, after the others that
            // are empty: its place among them is its place in the folders.
            let from = self
                .snapshot_folders
                .iter()
                .position(|f| f.id == id)
                .expect("checked above");
            let folder = self.snapshot_folders.remove(from);
            let to = index.min(self.snapshot_folders.len());
            self.snapshot_folders.insert(to, folder);
        } else {
            let at =
                snapshots::insertion_index(&self.snapshots, &self.snapshot_folders, None, index);
            self.snapshots.splice(at..at, members);
        }
        self.modified = true;
        Ok(())
    }

    // --- storing --------------------------------------------------------------

    /// What every chain and plugin looks like now. Plugins missing on this
    /// computer are included with the state they keep, so the snapshot
    /// knows them.
    fn capture_chains(&mut self) -> Vec<ChainSnapshot> {
        self.chains
            .iter_mut()
            .map(|chain| ChainSnapshot {
                chain: chain.id,
                name: Some(chain.name.clone()),
                input_gain_db: Some(chain.input_gain_db),
                output_gain_db: chain.output_gain_db,
                mute: chain.mute,
                bypass: Some(chain.bypass),
                midi_mute: Some(chain.midi_mute),
                slots: chain
                    .slots
                    .iter_mut()
                    .map(|slot| {
                        let (params, state) = match slot.instance.as_mut() {
                            Some(instance) => {
                                let params = instance
                                    .params()
                                    .iter()
                                    .filter(|p| p.is_recallable())
                                    .filter_map(|p| {
                                        instance.param_value(p.id).map(|v| ParamValue(p.id, v))
                                    })
                                    .collect();
                                (params, instance.save_state().ok().map(Blob))
                            }
                            None => (Vec::new(), slot.saved_state.clone().map(Blob)),
                        };
                        SlotSnapshot {
                            slot: slot.id,
                            bypass: slot.bypass,
                            midi_mute: Some(slot.midi_mute),
                            params,
                            state,
                        }
                    })
                    .collect(),
            })
            .collect()
    }

    /// Store everything there is to store in `snapshot`, keeping its name,
    /// filter and folder.
    fn capture_into(&mut self, snapshot: &mut Snapshot) {
        snapshot.chains = self.capture_chains();
        snapshot.chain_order = Some(self.chains.iter().map(|c| c.id).collect());
        snapshot.routes = Some(self.routes.clone());
        snapshot.midi_routes = Some(self.midi_routes.clone());
        snapshot.tempo_bpm = Some(self.tempo());
    }

    /// Store what is set now as a new snapshot at the end of the list, with
    /// the default filter.
    pub fn capture_snapshot(&mut self, name: impl Into<String>) -> SnapshotId {
        let id = SnapshotId(self.alloc_id());
        let mut snapshot = Snapshot {
            id,
            name: name.into(),
            filter: self.default_snapshot_filter.clone(),
            ..Default::default()
        };
        self.capture_into(&mut snapshot);
        self.snapshots.push(snapshot);
        self.modified = true;
        id
    }

    /// Store what is set now in an existing snapshot. Its name, filter and
    /// folder stay.
    pub fn update_snapshot(&mut self, id: SnapshotId) -> Result<(), EngineError> {
        let index = self
            .snapshots
            .iter()
            .position(|s| s.id == id)
            .ok_or(EngineError::NoSuchSnapshot(id))?;
        let mut snapshot = std::mem::take(&mut self.snapshots[index]);
        self.capture_into(&mut snapshot);
        self.snapshots[index] = snapshot;
        self.modified = true;
        Ok(())
    }

    /// Store what is set now in the snapshot recalled last. Returns it, or
    /// `None` if none has been recalled.
    pub fn update_last_snapshot(&mut self) -> Option<SnapshotId> {
        let id = self.last_recalled?;
        self.update_snapshot(id).ok().map(|()| id)
    }

    pub fn rename_snapshot(
        &mut self,
        id: SnapshotId,
        name: impl Into<String>,
    ) -> Result<(), EngineError> {
        self.snapshot_mut(id)?.name = name.into();
        self.modified = true;
        Ok(())
    }

    pub fn delete_snapshot(&mut self, id: SnapshotId) -> Result<(), EngineError> {
        let index = self
            .snapshots
            .iter()
            .position(|s| s.id == id)
            .ok_or(EngineError::NoSuchSnapshot(id))?;
        self.snapshots.remove(index);
        if self.last_recalled == Some(id) {
            self.last_recalled = None;
        }
        // Cues that recalled it stay, recalling nothing.
        fn forget(cues: &mut [Cue], id: SnapshotId) {
            for cue in cues {
                match &mut cue.action {
                    CueAction::Snapshot { snapshot } if *snapshot == Some(id) => *snapshot = None,
                    CueAction::Group { cues, .. } => forget(cues, id),
                    _ => {}
                }
            }
        }
        for list in &mut self.cue_lists {
            forget(&mut list.cues, id);
        }
        self.mappings
            .retain(|m| m.target != ControlTarget::RecallSnapshot { snapshot: id });
        self.commit();
        self.modified = true;
        Ok(())
    }

    // --- filters and options -------------------------------------------------

    /// Change what a snapshot puts back when it is recalled.
    pub fn set_snapshot_filter(
        &mut self,
        id: SnapshotId,
        filter: SnapshotFilter,
    ) -> Result<(), EngineError> {
        self.snapshot_mut(id)?.filter = filter;
        self.modified = true;
        Ok(())
    }

    /// The filter new snapshots start with.
    pub fn default_snapshot_filter(&self) -> &SnapshotFilter {
        &self.default_snapshot_filter
    }

    pub fn set_default_snapshot_filter(&mut self, filter: SnapshotFilter) {
        self.default_snapshot_filter = filter;
        self.modified = true;
    }

    pub fn snapshot_options(&self) -> SnapshotOptions {
        self.snapshot_options
    }

    pub fn set_snapshot_options(&mut self, options: SnapshotOptions) {
        self.snapshot_options = options;
        self.modified = true;
    }

    /// File a plugin just added to the show in the snapshots there are, as
    /// the options say.
    pub(super) fn file_new_plugin(&mut self, slot: SlotId) {
        let Some(chain) = self.chain_of(slot) else {
            return;
        };
        let rule = self.snapshot_options.new_plugins;
        for snapshot in &mut self.snapshots {
            let filtered = match rule {
                NewPluginFilter::Recalled => false,
                NewPluginFilter::Filtered => true,
                NewPluginFilter::SameAsChain => !snapshot.filter.recalls_chain(chain),
            };
            if filtered {
                snapshot.filter.set_plugin(slot, false);
            }
        }
    }

    /// Forget chains and plugins that are gone from every filter.
    pub(super) fn tidy_snapshot_filters(&mut self) {
        let chains: HashSet<ChainId> = self.chains.iter().map(|c| c.id).collect();
        let slots: HashSet<SlotId> = self
            .chains
            .iter()
            .flat_map(|c| c.slots.iter().map(|s| s.id))
            .collect();
        for filter in self
            .snapshots
            .iter_mut()
            .map(|s| &mut s.filter)
            .chain(std::iter::once(&mut self.default_snapshot_filter))
        {
            filter.retain(|c| chains.contains(&c), |s| slots.contains(&s));
        }
    }

    // --- recalling ------------------------------------------------------------

    /// Apply a snapshot, as its filter says. Chains and plugins marked
    /// snapshot-safe are left alone.
    pub fn recall_snapshot(&mut self, id: SnapshotId) -> Result<(), EngineError> {
        self.recall(id, true)
    }

    /// Recall the snapshot after the one recalled last in the list, or the
    /// first if none has been. Returns it, or `None` at the end of the list.
    pub fn recall_next_snapshot(&mut self) -> Option<SnapshotId> {
        let next = match self.last_recalled_index() {
            Some(index) => self.snapshots.get(index + 1),
            None => self.snapshots.first(),
        }?
        .id;
        self.recall_snapshot(next).ok().map(|()| next)
    }

    /// Recall the snapshot before the one recalled last in the list.
    /// Returns it, or `None` at the top of the list or if none has been
    /// recalled.
    pub fn recall_previous_snapshot(&mut self) -> Option<SnapshotId> {
        let index = self.last_recalled_index()?.checked_sub(1)?;
        let previous = self.snapshots[index].id;
        self.recall_snapshot(previous).ok().map(|()| previous)
    }

    fn last_recalled_index(&self) -> Option<usize> {
        let id = self.last_recalled?;
        self.snapshots.iter().position(|s| s.id == id)
    }

    /// Recall a snapshot; `mark` puts it on the load timeline (a cue that
    /// recalls a snapshot is marked as the cue instead).
    pub(super) fn recall(&mut self, id: SnapshotId, mark: bool) -> Result<(), EngineError> {
        let snapshot = self
            .snapshot(id)
            .cloned()
            .ok_or(EngineError::NoSuchSnapshot(id))?;
        if mark {
            self.load_history
                .mark(MarkerKind::Snapshot, format!("Snapshot: {}", snapshot.name));
        }
        self.apply_snapshot(&snapshot, false);
        self.modified = true;
        self.last_recalled = Some(id);
        self.events
            .push(EngineEvent::SnapshotRecalled { snapshot: id });
        Ok(())
    }

    /// The snapshot that was recalled last, whether from the list, a cue or
    /// a MIDI control. What is heard may have been changed since.
    pub fn last_recalled_snapshot(&self) -> Option<SnapshotId> {
        self.last_recalled
    }

    /// Is this chain's own settings left alone by a recall with `filter`?
    fn chain_kept(&self, ci: usize, filter: &SnapshotFilter) -> bool {
        let chain = &self.chains[ci];
        chain.snapshot_safe || !filter.recalls_chain(chain.id)
    }

    /// Is this plugin left alone by a recall with `filter`?
    fn slot_kept(&self, ci: usize, si: usize, filter: &SnapshotFilter) -> bool {
        let chain = &self.chains[ci];
        let slot = &chain.slots[si];
        chain.snapshot_safe || slot.snapshot_safe || !filter.recalls_plugin(slot.id)
    }

    fn plugin_kept(&self, slot: SlotId, filter: &SnapshotFilter) -> bool {
        self.slot_pos(slot)
            .is_ok_and(|(ci, si)| self.slot_kept(ci, si, filter))
    }

    fn chain_id_kept(&self, chain: ChainId, filter: &SnapshotFilter) -> bool {
        self.chain_index(chain)
            .is_ok_and(|ci| self.chain_kept(ci, filter))
    }

    /// Put back what `snapshot`'s filter lets through. With `fade`, gains,
    /// parameters and the tempo are not set but returned, from and to, for
    /// a cue to move gradually; a plugin's full state is never loaded then,
    /// since it cannot move gradually.
    pub(super) fn apply_snapshot(&mut self, snapshot: &Snapshot, fade: bool) -> SnapshotMoves {
        let filter = &snapshot.filter;
        let part = |p: SnapshotPart| filter.recalls(p);
        let mut moves = SnapshotMoves::default();
        // One new graph for everything that changes.
        self.begin_batch();

        if part(SnapshotPart::Tempo) {
            if let Some(bpm) = snapshot.tempo_bpm {
                let from = self.tempo();
                if !fade {
                    self.set_tempo(bpm);
                } else if (from - bpm).abs() > 1e-9 {
                    moves.tempo = Some((from, bpm));
                }
            }
        }

        if part(SnapshotPart::Order) {
            if let Some(order) = &snapshot.chain_order {
                let current: Vec<ChainId> = self.chains.iter().map(|c| c.id).collect();
                let kept: HashSet<ChainId> = (0..self.chains.len())
                    .filter(|&ci| self.chain_kept(ci, filter))
                    .map(|ci| self.chains[ci].id)
                    .collect();
                let wanted = snapshots::restore_order(&current, order, |c| !kept.contains(&c));
                if wanted != current {
                    self.chains
                        .sort_by_key(|c| wanted.iter().position(|id| *id == c.id));
                    self.commit();
                }
            }
        }

        for cs in &snapshot.chains {
            let Ok(ci) = self.chain_index(cs.chain) else {
                continue;
            };
            if !self.chain_kept(ci, filter) {
                self.apply_chain(cs, snapshot, fade, &mut moves);
            }
            for ss in &cs.slots {
                // Plugins may have been moved to another chain since.
                let Ok((ci, si)) = self.slot_pos(ss.slot) else {
                    continue;
                };
                if !self.slot_kept(ci, si, filter) {
                    self.apply_slot(ss, filter, fade, &mut moves);
                }
            }
        }

        // Plugins the snapshot does not know were added after it.
        if part(SnapshotPart::Processing)
            && self.snapshot_options.unknown_plugins == UnknownPlugins::Bypass
        {
            let known: HashSet<SlotId> = snapshot
                .chains
                .iter()
                .flat_map(|c| c.slots.iter().map(|s| s.slot))
                .collect();
            let unknown: Vec<SlotId> = (0..self.chains.len())
                .flat_map(|ci| (0..self.chains[ci].slots.len()).map(move |si| (ci, si)))
                .filter(|&(ci, si)| {
                    !known.contains(&self.chains[ci].slots[si].id)
                        && !self.slot_kept(ci, si, filter)
                })
                .map(|(ci, si)| self.chains[ci].slots[si].id)
                .collect();
            for slot in unknown {
                let _ = self.set_bypass(slot, true);
            }
        }

        if part(SnapshotPart::AudioRouting) {
            if let Some(routes) = &snapshot.routes {
                self.apply_routes(routes, filter);
            }
        }

        // MIDI routes that still exist go back to how they were, unless the
        // plugin they play is left alone.
        if part(SnapshotPart::MidiRouting) {
            if let Some(routes) = &snapshot.midi_routes {
                for route in routes {
                    let kept = route
                        .to
                        .slot()
                        .is_some_and(|slot| self.plugin_kept(slot, filter));
                    if !kept && self.midi_route(route.id).is_some() {
                        let _ = self.update_midi_route(route.clone());
                    }
                }
            }
        }

        self.end_batch();
        moves
    }

    /// A chain's own settings.
    fn apply_chain(
        &mut self,
        cs: &ChainSnapshot,
        snapshot: &Snapshot,
        fade: bool,
        moves: &mut SnapshotMoves,
    ) {
        let filter = &snapshot.filter;
        let part = |p: SnapshotPart| filter.recalls(p);
        let Ok(ci) = self.chain_index(cs.chain) else {
            return;
        };
        if part(SnapshotPart::Gains) {
            let chain = &self.chains[ci];
            if fade {
                moves.gains.push(GainMove {
                    chain: cs.chain,
                    input: cs.input_gain_db.map(|to| (chain.input_gain_db, to)),
                    output: (chain.output_gain_db, cs.output_gain_db),
                });
            } else {
                if let Some(input) = cs.input_gain_db {
                    let _ = self.set_chain_input_gain_db(cs.chain, input);
                }
                let _ = self.set_chain_output_gain_db(cs.chain, cs.output_gain_db);
            }
        }
        if part(SnapshotPart::Processing) {
            let _ = self.set_chain_mute(cs.chain, cs.mute);
            if let Some(bypass) = cs.bypass {
                let _ = self.set_chain_bypass(cs.chain, bypass);
            }
        }
        if part(SnapshotPart::MidiMute) {
            if let Some(mute) = cs.midi_mute {
                let _ = self.set_chain_midi_mute(cs.chain, mute);
            }
        }
        if part(SnapshotPart::ChainNames) {
            if let Some(name) = &cs.name {
                if *name != self.chains[ci].name {
                    let _ = self.rename_chain(cs.chain, name.clone());
                }
            }
        }
        // Snapshots taken before they stored the order list their plugins
        // in order too, but were never meant to put it back.
        if part(SnapshotPart::Order) && snapshot.chain_order.is_some() {
            let current: Vec<SlotId> = self.chains[ci].slots.iter().map(|s| s.id).collect();
            let stored: Vec<SlotId> = cs.slots.iter().map(|s| s.slot).collect();
            let kept: HashSet<SlotId> = (0..current.len())
                .filter(|&si| self.slot_kept(ci, si, filter))
                .map(|si| current[si])
                .collect();
            let wanted = snapshots::restore_order(&current, &stored, |s| !kept.contains(&s));
            for (index, id) in wanted.into_iter().enumerate() {
                let Ok(ci) = self.chain_index(cs.chain) else {
                    return;
                };
                if self.chains[ci].slots.get(index).map(|s| s.id) != Some(id) {
                    // A plugin that cannot run at that place (a mono-in
                    // chain's widths) stays where it is.
                    let _ = self.move_plugin(id, cs.chain, index);
                }
            }
        }
    }

    /// A plugin's bypass, MIDI mute and settings.
    fn apply_slot(
        &mut self,
        ss: &SlotSnapshot,
        filter: &SnapshotFilter,
        fade: bool,
        moves: &mut SnapshotMoves,
    ) {
        let part = |p: SnapshotPart| filter.recalls(p);
        if part(SnapshotPart::Processing) {
            let _ = self.set_bypass(ss.slot, ss.bypass);
        }
        if part(SnapshotPart::MidiMute) {
            if let Some(mute) = ss.midi_mute {
                let _ = self.set_slot_midi_mute(ss.slot, mute);
            }
        }
        if !part(SnapshotPart::PluginSettings) {
            return;
        }
        let Ok((ci, si)) = self.slot_pos(ss.slot) else {
            return;
        };
        let full_state =
            self.recall_mode == RecallMode::FullState && part(SnapshotPart::PluginState) && !fade;
        let slot = &mut self.chains[ci].slots[si];
        let Some(instance) = slot.instance.as_mut() else {
            // Missing on this computer: it keeps the state for when it is
            // back.
            if let (true, Some(state)) = (full_state, &ss.state) {
                slot.saved_state = Some(state.0.clone());
            }
            return;
        };
        match (full_state, &ss.state) {
            (true, Some(state)) => {
                if let Err(err) = instance.load_state(&state.0) {
                    self.events.push(EngineEvent::Error(format!(
                        "{}: could not restore state: {err}",
                        slot.descriptor.name
                    )));
                }
            }
            _ => {
                let mut changes = Vec::new();
                for &ParamValue(param, value) in &ss.params {
                    // Only what actually changes.
                    let current = instance.param_value(param);
                    if current.is_some_and(|now| (now - value).abs() < 1e-7) {
                        continue;
                    }
                    if fade {
                        moves
                            .params
                            .push((ss.slot, param, current.unwrap_or(value), value));
                    } else {
                        instance.param_changed_by_host(param, value);
                        changes.push(Event::param(param, value));
                    }
                }
                for event in changes {
                    slot.send(event);
                }
            }
        }
        self.events
            .push(EngineEvent::ParamsChanged { slot: ss.slot });
    }

    /// Put the audio patch back, except connections into and out of chains
    /// and plugins left alone, which stay as they are. Connections whose
    /// chain or plugin is gone, or that would now make a loop, are dropped.
    fn apply_routes(&mut self, routes: &[Route], filter: &SnapshotFilter) {
        let kept = |route: &Route| -> bool {
            let from = matches!(route.from,
                Source::Chain { chain, .. } if self.chain_id_kept(chain, filter));
            let to = match route.to {
                Dest::Hardware { .. } => false,
                Dest::Chain { chain, .. } => self.chain_id_kept(chain, filter),
                Dest::Sidechain { slot, .. } => self.plugin_kept(slot, filter),
            };
            from || to
        };
        let staying: Vec<Route> = self.routes.iter().filter(|r| kept(r)).copied().collect();
        let coming: Vec<Route> = routes.iter().filter(|r| !kept(r)).copied().collect();
        let before = std::mem::replace(&mut self.routes, staying);
        for route in coming {
            if !self.has_route(route.from, route.to) && self.validate_route(&route).is_ok() {
                self.routes.push(route);
            }
        }
        let unchanged =
            before.len() == self.routes.len() && self.routes.iter().all(|r| before.contains(r));
        if unchanged {
            self.routes = before;
            return;
        }
        self.sync_sidechains();
        self.modified = true;
        self.commit();
    }
}
