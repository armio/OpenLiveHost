//! One plugin at a time: its own snapshots, its settings copied to another
//! plugin or kept in a file, and replacing it with another plugin.

use std::collections::HashSet;

use super::{Engine, EngineError, EngineEvent, Slot};
use crate::cues::{Cue, CueAction};
use crate::load::MarkerKind;
use crate::midi::ControlTarget;
use crate::plugin::{Event, PluginDescriptor};
use crate::session::{
    Blob, Dest, MidiRouteId, ParamValue, PluginSettings, PluginSnapshot, PluginSnapshotId,
    RecallMode, SlotId,
};

/// A parameter on its way from one value to another: `(plugin, parameter,
/// from, to)`.
pub(super) type ParamMove = (SlotId, u32, f64, f64);

impl Slot {
    /// Its settings now: the parameters a recall can set, and its complete
    /// state. A plugin missing on this computer gives the state it keeps.
    pub(super) fn capture_settings(&mut self) -> (Vec<ParamValue>, Option<Blob>) {
        match self.instance.as_mut() {
            Some(instance) => {
                let params = instance
                    .params()
                    .iter()
                    .filter(|p| p.is_recallable())
                    .filter_map(|p| instance.param_value(p.id).map(|v| ParamValue(p.id, v)))
                    .collect();
                (params, instance.save_state().ok().map(Blob))
            }
            None => (Vec::new(), self.saved_state.clone().map(Blob)),
        }
    }
}

impl Engine {
    /// Put settings back on a plugin: its complete state when `full_state`
    /// and there is one, otherwise the parameters (only those in `only`,
    /// if given) that differ from what it has. With `fade`, parameters are
    /// not set but returned, from and to, for a cue to move.
    pub(super) fn apply_settings(
        &mut self,
        slot: SlotId,
        params: &[ParamValue],
        state: Option<&Blob>,
        full_state: bool,
        only: Option<&[u32]>,
        fade: bool,
    ) -> Vec<ParamMove> {
        let mut moves = Vec::new();
        let Ok((ci, si)) = self.slot_pos(slot) else {
            return moves;
        };
        let full_state = full_state && only.is_none() && !fade;
        let slot_ref = &mut self.chains[ci].slots[si];
        let Some(instance) = slot_ref.instance.as_mut() else {
            // Missing on this computer: it keeps the state for when it is
            // back.
            if let (true, Some(state)) = (full_state, state) {
                slot_ref.saved_state = Some(state.0.clone());
            }
            return moves;
        };
        match (full_state, state) {
            (true, Some(state)) => {
                if let Err(err) = instance.load_state(&state.0) {
                    self.events.push(EngineEvent::Error(format!(
                        "{}: could not restore state: {err}",
                        slot_ref.name()
                    )));
                }
            }
            _ => {
                let mut changes = Vec::new();
                for &ParamValue(param, value) in params {
                    if only.is_some_and(|only| !only.contains(&param)) {
                        continue;
                    }
                    // Only what actually changes.
                    let current = instance.param_value(param);
                    if current.is_some_and(|now| (now - value).abs() < 1e-7) {
                        continue;
                    }
                    if fade {
                        moves.push((slot, param, current.unwrap_or(value), value));
                    } else {
                        instance.param_changed_by_host(param, value);
                        changes.push(Event::param(param, value));
                    }
                }
                for event in changes {
                    slot_ref.send(event);
                }
            }
        }
        self.events.push(EngineEvent::ParamsChanged { slot });
        moves
    }

    fn slot_mut_checked(&mut self, slot: SlotId) -> Result<&mut Slot, EngineError> {
        let (ci, si) = self.slot_pos(slot)?;
        Ok(&mut self.chains[ci].slots[si])
    }

    /// Give each snapshot a new id (for a copy of a plugin), and the active
    /// one the id its snapshot got.
    pub(super) fn renumber_plugin_snapshots(
        &mut self,
        mut snapshots: Vec<PluginSnapshot>,
        active: Option<PluginSnapshotId>,
    ) -> (Vec<PluginSnapshot>, Option<PluginSnapshotId>) {
        let mut new_active = None;
        for snapshot in &mut snapshots {
            let id = PluginSnapshotId(self.alloc_id());
            if Some(snapshot.id) == active {
                new_active = Some(id);
            }
            snapshot.id = id;
        }
        (snapshots, new_active)
    }

    // --- a plugin's own snapshots --------------------------------------------

    pub fn plugin_snapshots(&self, slot: SlotId) -> &[PluginSnapshot] {
        self.slot(slot).map_or(&[], |s| s.plugin_snapshots())
    }

    /// Store what a plugin is set to now as a new snapshot of it, at the end
    /// of its list. It becomes the active one.
    pub fn add_plugin_snapshot(
        &mut self,
        slot: SlotId,
        name: impl Into<String>,
    ) -> Result<PluginSnapshotId, EngineError> {
        self.slot_pos(slot)?;
        let id = PluginSnapshotId(self.alloc_id());
        let target = self.slot_mut_checked(slot)?;
        let (params, state) = target.capture_settings();
        target.snapshots.push(PluginSnapshot {
            id,
            name: name.into(),
            params,
            state,
        });
        target.active_snapshot = Some(id);
        self.modified = true;
        Ok(id)
    }

    /// Store what a plugin is set to now in one of its snapshots, which
    /// becomes the active one.
    pub fn update_plugin_snapshot(
        &mut self,
        slot: SlotId,
        id: PluginSnapshotId,
    ) -> Result<(), EngineError> {
        let target = self.slot_mut_checked(slot)?;
        let index = target
            .snapshots
            .iter()
            .position(|s| s.id == id)
            .ok_or(EngineError::NoSuchPluginSnapshot)?;
        let (params, state) = target.capture_settings();
        let snapshot = &mut target.snapshots[index];
        snapshot.params = params;
        snapshot.state = state;
        target.active_snapshot = Some(id);
        self.modified = true;
        Ok(())
    }

    /// Store what a plugin is set to now in its active snapshot. Returns
    /// it, or `None` if it has none.
    pub fn update_active_plugin_snapshot(
        &mut self,
        slot: SlotId,
    ) -> Result<Option<PluginSnapshotId>, EngineError> {
        let Some(id) = self.slot_mut_checked(slot)?.active_snapshot else {
            return Ok(None);
        };
        self.update_plugin_snapshot(slot, id)?;
        Ok(Some(id))
    }

    pub fn rename_plugin_snapshot(
        &mut self,
        slot: SlotId,
        id: PluginSnapshotId,
        name: impl Into<String>,
    ) -> Result<(), EngineError> {
        let target = self.slot_mut_checked(slot)?;
        let snapshot = target
            .snapshots
            .iter_mut()
            .find(|s| s.id == id)
            .ok_or(EngineError::NoSuchPluginSnapshot)?;
        snapshot.name = name.into();
        self.modified = true;
        Ok(())
    }

    /// Delete one of a plugin's snapshots. Cues that recalled it stay,
    /// recalling nothing.
    pub fn delete_plugin_snapshot(
        &mut self,
        slot: SlotId,
        id: PluginSnapshotId,
    ) -> Result<(), EngineError> {
        let target = self.slot_mut_checked(slot)?;
        let index = target
            .snapshots
            .iter()
            .position(|s| s.id == id)
            .ok_or(EngineError::NoSuchPluginSnapshot)?;
        target.snapshots.remove(index);
        if target.active_snapshot == Some(id) {
            target.active_snapshot = None;
        }
        self.forget_plugin_snapshots(|s| s == id);
        self.modified = true;
        Ok(())
    }

    /// Cues recalling the plugin snapshots `gone` says are gone recall
    /// nothing.
    fn forget_plugin_snapshots(&mut self, gone: impl Fn(PluginSnapshotId) -> bool + Copy) {
        fn forget(cues: &mut [Cue], gone: impl Fn(PluginSnapshotId) -> bool + Copy) {
            for cue in cues {
                match &mut cue.action {
                    CueAction::PluginSnapshot { snapshot, .. } if snapshot.is_some_and(gone) => {
                        *snapshot = None;
                    }
                    CueAction::Group { cues, .. } => forget(cues, gone),
                    _ => {}
                }
            }
        }
        for list in &mut self.cue_lists {
            forget(&mut list.cues, gone);
        }
    }

    /// Put one of a plugin's snapshots at another place in its list.
    pub fn move_plugin_snapshot(
        &mut self,
        slot: SlotId,
        id: PluginSnapshotId,
        to_index: usize,
    ) -> Result<(), EngineError> {
        let target = self.slot_mut_checked(slot)?;
        let index = target
            .snapshots
            .iter()
            .position(|s| s.id == id)
            .ok_or(EngineError::NoSuchPluginSnapshot)?;
        let snapshot = target.snapshots.remove(index);
        let to_index = to_index.min(target.snapshots.len());
        target.snapshots.insert(to_index, snapshot);
        self.modified = true;
        Ok(())
    }

    /// Recall one of a plugin's snapshots: its parameters, or its complete
    /// state when snapshots recall full state. Snapshot-safe or not, a
    /// plugin snapshot is recalled: it is asked for by name.
    pub fn recall_plugin_snapshot(
        &mut self,
        slot: SlotId,
        id: PluginSnapshotId,
    ) -> Result<(), EngineError> {
        let target = self.slot_mut_checked(slot)?;
        let snapshot = target
            .snapshots
            .iter()
            .find(|s| s.id == id)
            .cloned()
            .ok_or(EngineError::NoSuchPluginSnapshot)?;
        let name = format!("{}: {}", target.name(), snapshot.name);
        self.load_history.mark(MarkerKind::Snapshot, name);
        self.recall_plugin_snapshot_with(slot, &snapshot, None, false);
        Ok(())
    }

    /// Recall a plugin snapshot, only the parameters in `only` if given;
    /// with `fade`, return what to move instead of setting it.
    pub(super) fn recall_plugin_snapshot_with(
        &mut self,
        slot: SlotId,
        snapshot: &PluginSnapshot,
        only: Option<&[u32]>,
        fade: bool,
    ) -> Vec<ParamMove> {
        let full_state = self.recall_mode == RecallMode::FullState;
        let moves = self.apply_settings(
            slot,
            &snapshot.params,
            snapshot.state.as_ref(),
            full_state,
            only,
            fade,
        );
        if let Ok(target) = self.slot_mut_checked(slot) {
            target.active_snapshot = Some(snapshot.id);
        }
        self.modified = true;
        moves
    }

    // --- settings -------------------------------------------------------------

    /// Settings from another kind of plugin may be put on a plugin, their
    /// parameters matched by number. Off by default: a reverb's settings
    /// on a distortion mean nothing.
    pub fn allow_settings_across_kinds(&self) -> bool {
        self.settings_across_kinds
    }

    pub fn set_allow_settings_across_kinds(&mut self, allow: bool) {
        self.settings_across_kinds = allow;
    }

    /// A plugin's settings now, to keep in a file or put on another plugin.
    pub fn plugin_settings(&mut self, slot: SlotId) -> Result<PluginSettings, EngineError> {
        let target = self.slot_mut_checked(slot)?;
        let (params, state) = target.capture_settings();
        Ok(PluginSettings {
            plugin: target.descriptor.clone(),
            name: target.name().to_string(),
            params,
            state,
        })
    }

    /// Put settings on a plugin: its complete state if they are of the same
    /// kind of plugin. Settings of another kind are refused, unless
    /// [`allow_settings_across_kinds`](Self::allow_settings_across_kinds),
    /// and then only parameters are set, matched by number.
    pub fn apply_plugin_settings(
        &mut self,
        slot: SlotId,
        settings: &PluginSettings,
    ) -> Result<(), EngineError> {
        let across = self.settings_across_kinds;
        let target = self.slot_mut_checked(slot)?;
        let same_kind = target.descriptor.id == settings.plugin.id;
        if !same_kind && !across {
            return Err(EngineError::OtherKind(
                settings.plugin.name.clone(),
                target.descriptor.name.clone(),
            ));
        }
        if target.instance.is_none() && !same_kind {
            return Err(EngineError::PluginMissing);
        }
        self.apply_settings(
            slot,
            &settings.params,
            settings.state.as_ref(),
            same_kind,
            None,
            false,
        );
        self.modified = true;
        Ok(())
    }

    /// Put one plugin's settings on another (of the same kind, unless
    /// [`allow_settings_across_kinds`](Self::allow_settings_across_kinds)).
    pub fn copy_plugin_settings(&mut self, from: SlotId, to: SlotId) -> Result<(), EngineError> {
        let settings = self.plugin_settings(from)?;
        self.apply_plugin_settings(to, &settings)
    }

    // --- presets --------------------------------------------------------------

    /// The presets a plugin comes with, by name; none for a missing one.
    pub fn factory_presets(&mut self, slot: SlotId) -> Vec<String> {
        self.slot_mut_checked(slot)
            .ok()
            .and_then(|s| s.instance.as_mut())
            .map(|i| i.factory_presets())
            .unwrap_or_default()
    }

    /// Choose one of the presets a plugin comes with.
    pub fn load_factory_preset(&mut self, slot: SlotId, index: usize) -> Result<(), EngineError> {
        let target = self.slot_mut_checked(slot)?;
        let instance = target.instance.as_mut().ok_or(EngineError::PluginMissing)?;
        if let Some((param, value)) = instance.load_factory_preset(index)? {
            self.set_param(slot, param, value)?;
        }
        self.modified = true;
        self.events.push(EngineEvent::ParamsChanged { slot });
        Ok(())
    }

    /// Load a preset file of the plugin's format (`.aupreset`, `.vstpreset`).
    pub fn load_preset_file(&mut self, slot: SlotId, data: &[u8]) -> Result<(), EngineError> {
        let target = self.slot_mut_checked(slot)?;
        let instance = target.instance.as_mut().ok_or(EngineError::PluginMissing)?;
        instance.load_preset_file(data)?;
        self.modified = true;
        self.events.push(EngineEvent::ParamsChanged { slot });
        Ok(())
    }

    /// What a plugin is set to now, as a preset file of its format.
    pub fn save_preset_file(&mut self, slot: SlotId) -> Result<Vec<u8>, EngineError> {
        let target = self.slot_mut_checked(slot)?;
        let instance = target.instance.as_mut().ok_or(EngineError::PluginMissing)?;
        Ok(instance.save_preset_file()?)
    }

    // --- replacing ------------------------------------------------------------

    /// Put another plugin in a plugin's place. It keeps the place, its name
    /// if it was given one, its bypass, mute, on/off, safety and MIDI mute,
    /// the routing into its sidechain and its MIDI routes where the new
    /// plugin can take them, and every snapshot's filter. A plugin of the
    /// same kind (a missing plugin found again, say) also gets the settings
    /// and the snapshots of the one it replaces; another kind starts as it
    /// comes, and global snapshots no longer set its settings. Returns
    /// warnings.
    pub fn replace_plugin(
        &mut self,
        id: SlotId,
        descriptor: &PluginDescriptor,
    ) -> Result<Vec<String>, EngineError> {
        let mut warnings = Vec::new();
        let (ci, si) = self.slot_pos(id)?;
        let mut instance = self.loader.instantiate(descriptor)?;
        let old_kind = self.chains[ci].slots[si].descriptor.id.clone();
        let same_kind = old_kind == descriptor.id;
        if same_kind {
            let old = &mut self.chains[ci].slots[si];
            let state = match old.instance.as_mut() {
                Some(instance) => instance.save_state().ok(),
                None => old.saved_state.clone(),
            };
            if let Some(state) = state {
                if let Err(err) = instance.load_state(&state) {
                    warnings.push(format!(
                        "{}: its settings could not be restored ({err})",
                        descriptor.name
                    ));
                }
            }
        }
        let old = &self.chains[ci].slots[si];
        let mut slot = Slot::new(id, instance.descriptor().clone());
        slot.set_instance(instance);
        slot.label = old.label.clone();
        slot.bypass = old.bypass;
        slot.off = old.off;
        slot.mute = old.mute;
        slot.snapshot_safe = old.snapshot_safe;
        slot.midi_mute = old.midi_mute;
        if same_kind {
            slot.snapshots = old.snapshots.clone();
            slot.active_snapshot = old.active_snapshot;
        }

        // It only goes in if it can run at the width of the place.
        let chain = &mut self.chains[ci];
        let point_before = chain.stereo_from;
        chain.stereo_from = crate::layout::point_after_remove(&chain.caps(), point_before, id);
        let old = chain.slots.remove(si);
        let point = match Self::plan_insert(&self.chains[ci], &slot.caps(), si) {
            Ok(point) => point,
            Err(problem) => {
                let chain = &mut self.chains[ci];
                chain.slots.insert(si, old);
                chain.stereo_from = point_before;
                return Err(EngineError::Width(problem));
            }
        };
        let gone: HashSet<PluginSnapshotId> = old.snapshots.iter().map(|s| s.id).collect();
        self.begin_batch();
        self.retire_slot(old);
        let chain = &mut self.chains[ci];
        chain.slots.insert(si, slot);
        chain.stereo_from = point;
        let width = chain.width_at(si);
        let slot = &mut chain.slots[si];
        slot.probe_sidechain(width);
        let keys = slot.sidechain_inputs as u32;
        let dropped = self
            .routes
            .iter()
            .filter(|r| matches!(r.to, Dest::Sidechain { slot, channel } if slot == id && channel >= keys))
            .count();
        if dropped > 0 {
            warnings.push(format!(
                "{}: the routing into its sidechain was removed, as it has {}",
                descriptor.name,
                if keys == 0 {
                    "none".to_string()
                } else {
                    format!("only {keys} sidechain channels")
                }
            ));
        }
        self.routes.retain(
            |r| !matches!(r.to, Dest::Sidechain { slot, channel } if slot == id && channel >= keys),
        );
        self.sync_sidechains();

        // MIDI routes it can no longer take part in.
        let unfit: Vec<MidiRouteId> = self
            .midi_routes
            .iter()
            .filter(|r| r.to.slot() == Some(id) || r.from.slot() == Some(id))
            .filter(|r| self.validate_midi_route(r).is_err())
            .map(|r| r.id)
            .collect();
        if !unfit.is_empty() {
            warnings.push(format!(
                "{}: {} MIDI route(s) it cannot take part in were removed",
                descriptor.name,
                unfit.len()
            ));
        }
        for route in unfit {
            let _ = self.remove_midi_route(route);
        }

        if !same_kind {
            // Its parameters are another plugin's: controls of the old ones
            // go, and so do cues recalling its old snapshots; global
            // snapshots say what kind they stored, so they leave the new
            // one's settings alone.
            let of_old = |target: &ControlTarget| matches!(target, ControlTarget::Param { slot, .. } if *slot == id);
            self.mappings.retain(|m| !of_old(&m.target));
            // Controller maps too, and Touch'n turn's last parameter: a fader
            // that drove the old plugin's "Mix" must not move whatever the
            // new one has at that number (a delay's feedback, say).
            for map in &mut self.controller_maps {
                map.assignments.retain(|a| !of_old(&a.target));
            }
            if self
                .control_runtime
                .last_param
                .is_some_and(|(slot, _)| slot == id)
            {
                self.control_runtime.last_param = None;
            }
            self.forget_plugin_snapshots(|s| gone.contains(&s));
            for snapshot in &mut self.snapshots {
                for cs in &mut snapshot.chains {
                    for ss in cs.slots.iter_mut().filter(|ss| ss.slot == id) {
                        ss.plugin.get_or_insert_with(|| old_kind.clone());
                    }
                }
            }
        }
        self.settle_chain(ci);
        self.modified = true;
        self.commit_needed = true;
        self.end_batch();
        self.events.push(EngineEvent::ParamsChanged { slot: id });
        Ok(warnings)
    }
}
