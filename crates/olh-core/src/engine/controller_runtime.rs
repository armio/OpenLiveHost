//! The engine's side of hardware controllers: the controllers and maps of
//! the session, what a control's move does, what the hardware is shown back,
//! Quick Assign and Touch'n turn.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use super::{Engine, EngineError, EngineEvent, OneShotSource};
use crate::controllers::{
    self, Assignment, Control, ControlInput, ControlKind, ControlSource, Controller,
    ControllerKind, ControllerMap, Transform,
};
use crate::midi::{ControlTarget, MidiMessage, TriggerValue};
use crate::osc::{OscArg, OscMessage};
use crate::session::{ControlId, ControllerId, ControllerMapId, SlotId};
use crate::util::gain_db_to_position;

/// How close together a hardware move and a plugin change must be for
/// Quick Assign to link them.
const QUICK_ASSIGN_WINDOW: Duration = Duration::from_secs(2);

/// What the engine keeps about controls while it runs.
#[derive(Default)]
pub(crate) struct ControlRuntime {
    /// Buttons held down, for telling a press from a release.
    held: HashMap<ControlId, bool>,
    /// Toggling buttons' state, per control.
    toggled: HashMap<ControlId, bool>,
    /// What each control was last shown, so only changes are sent.
    shown: HashMap<ControlId, f32>,
    /// The scribble strips each Mackie surface shows.
    strips: HashMap<ControllerId, String>,
    /// The control a learn is waiting on.
    pub(crate) learning: Option<ControlId>,
    pub(crate) quick_assign: bool,
    moved: Option<(ControlId, Instant)>,
    touched: Option<(SlotId, u32, Instant)>,
    /// The parameter clicked last, for Touch'n turn.
    pub(crate) last_param: Option<(SlotId, u32)>,
}

impl Engine {
    // --- controllers ------------------------------------------------------------

    pub fn controllers(&self) -> &[Controller] {
        &self.controllers
    }

    pub fn controller(&self, id: ControllerId) -> Option<&Controller> {
        self.controllers.iter().find(|c| c.id == id)
    }

    /// The control and the controller it belongs to.
    pub fn control(&self, id: ControlId) -> Option<(&Controller, &Control)> {
        self.controllers
            .iter()
            .find_map(|c| c.controls.iter().find(|k| k.id == id).map(|k| (c, k)))
    }

    /// A new controller. A Mackie Control surface comes with its controls.
    pub fn add_controller(
        &mut self,
        name: impl Into<String>,
        kind: ControllerKind,
    ) -> ControllerId {
        let id = ControllerId(self.alloc_id());
        let controls = if matches!(kind, ControllerKind::Mcu { .. }) {
            let mut ids = Vec::new();
            for _ in 0..80 {
                ids.push(ControlId(self.alloc_id()));
            }
            let mut ids = ids.into_iter();
            controllers::mcu_controls(|| ids.next().expect("enough ids"))
        } else {
            Vec::new()
        };
        self.controllers.push(Controller {
            id,
            name: name.into(),
            kind,
            controls,
        });
        self.modified = true;
        id
    }

    /// A controller loaded from a file, with ids of its own in this
    /// session.
    pub fn import_controller(&mut self, mut controller: Controller) -> ControllerId {
        controller.id = ControllerId(self.alloc_id());
        for control in &mut controller.controls {
            control.id = ControlId(self.alloc_id());
        }
        let id = controller.id;
        self.controllers.push(controller);
        self.modified = true;
        id
    }

    /// Change a controller: its name, kind, ports and controls. Controls
    /// that are gone are taken out of every map.
    pub fn update_controller(&mut self, controller: Controller) -> Result<(), EngineError> {
        let index = self
            .controllers
            .iter()
            .position(|c| c.id == controller.id)
            .ok_or_else(|| EngineError::NotFound("such controller".into()))?;
        self.controllers[index] = controller;
        self.forget_missing_controls();
        self.modified = true;
        Ok(())
    }

    pub fn remove_controller(&mut self, id: ControllerId) {
        self.controllers.retain(|c| c.id != id);
        self.forget_missing_controls();
        self.modified = true;
    }

    /// A new control on a controller, of a kind, waiting to be learned.
    pub fn add_control(
        &mut self,
        controller: ControllerId,
        kind: ControlKind,
    ) -> Result<ControlId, EngineError> {
        let id = ControlId(self.alloc_id());
        let target = self
            .controllers
            .iter_mut()
            .find(|c| c.id == controller)
            .ok_or_else(|| EngineError::NotFound("such controller".into()))?;
        let n = target.controls.iter().filter(|c| c.kind == kind).count() + 1;
        target.controls.push(Control {
            id,
            name: format!("{} {n}", kind.label()),
            kind,
            source: None,
            transform: Transform::default(),
        });
        self.modified = true;
        Ok(id)
    }

    fn forget_missing_controls(&mut self) {
        let exists = |id: ControlId, controllers: &[Controller]| {
            controllers
                .iter()
                .any(|c| c.controls.iter().any(|k| k.id == id))
        };
        let controllers = std::mem::take(&mut self.controllers);
        for map in &mut self.controller_maps {
            map.assignments.retain(|a| exists(a.control, &controllers));
        }
        if self.touch_turn.is_some_and(|id| !exists(id, &controllers)) {
            self.touch_turn = None;
        }
        self.controllers = controllers;
    }

    /// Give a control the next MIDI or OSC message that arrives, or stop
    /// waiting (`None`).
    pub fn learn_control(&mut self, control: Option<ControlId>) {
        self.control_runtime.learning = control;
    }

    pub fn control_learning(&self) -> Option<ControlId> {
        self.control_runtime.learning
    }

    fn learned(&mut self, source: ControlSource) {
        let Some(id) = self.control_runtime.learning.take() else {
            return;
        };
        for controller in &mut self.controllers {
            if let Some(control) = controller.controls.iter_mut().find(|c| c.id == id) {
                // A note learned for a knob or fader is still a button's.
                if matches!(
                    source,
                    ControlSource::Note { .. } | ControlSource::Program { .. }
                ) {
                    control.kind = ControlKind::Button;
                }
                control.source = Some(source);
                self.modified = true;
                self.events
                    .push(EngineEvent::ControlLearned { control: id });
                return;
            }
        }
    }

    // --- maps -----------------------------------------------------------------

    pub fn controller_maps(&self) -> &[ControllerMap] {
        &self.controller_maps
    }

    pub fn active_controller_map(&self) -> Option<ControllerMapId> {
        self.active_map
    }

    /// A new, empty map. The first is made active.
    pub fn add_controller_map(&mut self, name: impl Into<String>) -> ControllerMapId {
        let id = ControllerMapId(self.alloc_id());
        self.controller_maps.push(ControllerMap {
            id,
            name: name.into(),
            assignments: Vec::new(),
        });
        if self.active_map.is_none() {
            self.active_map = Some(id);
        }
        self.modified = true;
        id
    }

    /// A copy of a map, to make a variation of it.
    pub fn duplicate_controller_map(
        &mut self,
        id: ControllerMapId,
    ) -> Result<ControllerMapId, EngineError> {
        let mut copy = self
            .controller_maps
            .iter()
            .find(|m| m.id == id)
            .cloned()
            .ok_or_else(|| EngineError::NotFound("such controller map".into()))?;
        copy.id = ControllerMapId(self.alloc_id());
        copy.name = format!("{} copy", copy.name);
        let new = copy.id;
        self.controller_maps.push(copy);
        self.modified = true;
        Ok(new)
    }

    fn map_mut(&mut self, id: ControllerMapId) -> Result<&mut ControllerMap, EngineError> {
        self.controller_maps
            .iter_mut()
            .find(|m| m.id == id)
            .ok_or_else(|| EngineError::NotFound("such controller map".into()))
    }

    pub fn rename_controller_map(
        &mut self,
        id: ControllerMapId,
        name: impl Into<String>,
    ) -> Result<(), EngineError> {
        self.map_mut(id)?.name = name.into();
        self.modified = true;
        Ok(())
    }

    /// Remove a map. If it was active, no map is; snapshots and cues that
    /// chose it choose none.
    pub fn remove_controller_map(&mut self, id: ControllerMapId) {
        self.controller_maps.retain(|m| m.id != id);
        if self.active_map == Some(id) {
            self.active_map = None;
        }
        for snapshot in &mut self.snapshots {
            if snapshot.controller_map == Some(id) {
                snapshot.controller_map = None;
            }
        }
        fn forget(cues: &mut [crate::cues::Cue], id: ControllerMapId) {
            for cue in cues {
                match &mut cue.action {
                    crate::cues::CueAction::ControllerMap { map } if *map == Some(id) => {
                        *map = None
                    }
                    crate::cues::CueAction::Group { cues, .. } => forget(cues, id),
                    _ => {}
                }
            }
        }
        for list in &mut self.cue_lists {
            forget(&mut list.cues, id);
        }
        self.modified = true;
    }

    /// Make a map the one the controls follow, or none.
    pub fn activate_controller_map(&mut self, id: Option<ControllerMapId>) {
        if id.is_none_or(|id| self.controller_maps.iter().any(|m| m.id == id)) {
            self.active_map = id;
            self.control_runtime.shown.clear();
            self.control_runtime.toggled.clear();
            self.modified = true;
        }
    }

    /// Let a control drive something too, in a map.
    pub fn assign_control(
        &mut self,
        map: ControllerMapId,
        control: ControlId,
        target: ControlTarget,
    ) -> Result<(), EngineError> {
        let map = self.map_mut(map)?;
        if !map
            .assignments
            .iter()
            .any(|a| a.control == control && a.target == target)
        {
            map.assignments.push(Assignment {
                control,
                target,
                transform: Transform::default(),
            });
        }
        self.modified = true;
        Ok(())
    }

    pub fn update_assignment(
        &mut self,
        map: ControllerMapId,
        index: usize,
        assignment: Assignment,
    ) -> Result<(), EngineError> {
        let map = self.map_mut(map)?;
        let slot = map
            .assignments
            .get_mut(index)
            .ok_or_else(|| EngineError::NotFound("such assignment".into()))?;
        *slot = assignment;
        self.modified = true;
        Ok(())
    }

    pub fn remove_assignment(
        &mut self,
        map: ControllerMapId,
        index: usize,
    ) -> Result<(), EngineError> {
        let map = self.map_mut(map)?;
        if index < map.assignments.len() {
            map.assignments.remove(index);
        }
        self.modified = true;
        Ok(())
    }

    /// Let an assignment of a plugin's parameter drive the same parameter
    /// of every other plugin of the same kind. Returns how many were added.
    pub fn copy_assignment_to_same_kind(
        &mut self,
        map: ControllerMapId,
        index: usize,
    ) -> Result<usize, EngineError> {
        let assignment = self
            .controller_maps
            .iter()
            .find(|m| m.id == map)
            .and_then(|m| m.assignments.get(index))
            .cloned()
            .ok_or_else(|| EngineError::NotFound("such assignment".into()))?;
        let ControlTarget::Param { slot, param } = assignment.target else {
            return Ok(0);
        };
        let kind = self
            .slot(slot)
            .map(|s| s.descriptor().id.clone())
            .ok_or(EngineError::NoSuchSlot(slot))?;
        let others: Vec<SlotId> = self
            .chains
            .iter()
            .flat_map(|c| c.slots.iter())
            .filter(|s| s.id != slot && s.descriptor.id == kind)
            .map(|s| s.id)
            .collect();
        let map = self.map_mut(map)?;
        let mut added = 0;
        for other in others {
            let target = ControlTarget::Param { slot: other, param };
            if !map
                .assignments
                .iter()
                .any(|a| a.control == assignment.control && a.target == target)
            {
                map.assignments.push(Assignment {
                    target,
                    ..assignment.clone()
                });
                added += 1;
            }
        }
        self.modified = true;
        Ok(added)
    }

    /// The control that follows the parameter clicked last, or none.
    pub fn touch_and_turn(&self) -> Option<ControlId> {
        self.touch_turn
    }

    pub fn set_touch_and_turn(&mut self, control: Option<ControlId>) {
        self.touch_turn = control;
        self.modified = true;
    }

    /// The parameter Touch'n turn drives now.
    pub fn touched_param(&self) -> Option<(SlotId, u32)> {
        self.control_runtime.last_param
    }

    pub fn quick_assign(&self) -> bool {
        self.control_runtime.quick_assign
    }

    /// Quick Assign: move a plugin's control and a hardware control
    /// together, and the active map links them.
    pub fn set_quick_assign(&mut self, on: bool) {
        let runtime = &mut self.control_runtime;
        runtime.quick_assign = on;
        runtime.moved = None;
        runtime.touched = None;
    }

    // --- input ------------------------------------------------------------------

    /// A plugin parameter was changed by hand (in its editor or the
    /// parameter window): for Touch'n turn and Quick Assign.
    pub fn param_touched(&mut self, slot: SlotId, param: u32) {
        let now = (self.clock)();
        self.control_runtime.last_param = Some((slot, param));
        self.control_runtime.touched = Some((slot, param, now));
        self.try_quick_assign();
    }

    fn try_quick_assign(&mut self) {
        let runtime = &self.control_runtime;
        if !runtime.quick_assign {
            return;
        }
        let (Some((control, moved)), Some((slot, param, touched))) =
            (runtime.moved, runtime.touched)
        else {
            return;
        };
        let apart = if moved > touched {
            moved - touched
        } else {
            touched - moved
        };
        if apart > QUICK_ASSIGN_WINDOW {
            return;
        }
        let map = match self.active_map {
            Some(map) => map,
            None => self.add_controller_map("Map 1"),
        };
        let target = ControlTarget::Param { slot, param };
        if self.assign_control(map, control, target).is_ok() {
            self.control_runtime.moved = None;
            self.control_runtime.touched = None;
            self.events
                .push(EngineEvent::QuickAssigned { control, target });
        }
    }

    /// MIDI from a port: through controllers first, then MIDI learn and the
    /// mappings ([`Engine::handle_midi`]).
    pub fn handle_midi_from(&mut self, port: &str, bytes: &[u8]) {
        let Some(message) = MidiMessage::parse(bytes) else {
            return;
        };
        if self.control_runtime.learning.is_some() {
            if let Some(source) = ControlSource::learn_midi(&message) {
                self.learned(source);
            }
            return;
        }
        self.driven.clear();
        let mut moved = Vec::new();
        for controller in &self.controllers {
            let Some(input) = controller.kind.midi_input() else {
                continue;
            };
            if input.is_some_and(|name| !port.is_empty() && name != port) {
                continue;
            }
            for control in &controller.controls {
                let Some(source) = &control.source else {
                    continue;
                };
                if let Some(input) = source.read_midi(&message, control.transform.relative) {
                    moved.push((control.id, input));
                }
            }
        }
        for (control, input) in moved {
            self.control_moved(control, input);
        }
        // MIDI learn mappings skip what a controller's control already
        // drove from this message: one press, one GO.
        self.handle_midi(bytes);
        self.driven.clear();
    }

    /// An OSC message for a control of an OSC controller, or to learn.
    /// Returns whether a control took it.
    pub fn handle_osc_control(&mut self, message: &OscMessage) -> bool {
        if self.control_runtime.learning.is_some() {
            self.learned(ControlSource::Osc {
                address: message.address.clone(),
            });
            return true;
        }
        let mut moved = Vec::new();
        for controller in &self.controllers {
            if !matches!(
                controller.kind,
                ControllerKind::Osc { .. } | ControllerKind::Companion { .. }
            ) {
                continue;
            }
            for control in &controller.controls {
                if let Some(input) = control.source.as_ref().and_then(|s| s.read_osc(message)) {
                    moved.push((control.id, input));
                }
            }
        }
        let took = !moved.is_empty();
        for (control, input) in moved {
            self.control_moved(control, input);
        }
        took
    }

    /// What a control's move does: Touch'n turn, then what the active map
    /// says it drives.
    fn control_moved(&mut self, id: ControlId, input: ControlInput) {
        let Some((_, control)) = self.control(id) else {
            return;
        };
        let control = control.clone();
        let now = (self.clock)();
        self.control_runtime.moved = Some((id, now));

        let assignments: Vec<Assignment> = self
            .active_map
            .and_then(|map| self.controller_maps.iter().find(|m| m.id == map))
            .map(|m| {
                m.assignments
                    .iter()
                    .filter(|a| a.control == id)
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();

        if control.kind == ControlKind::Button {
            let raw = match input {
                ControlInput::Absolute(v) => v,
                ControlInput::Delta(d) => {
                    if d > 0.0 {
                        1.0
                    } else {
                        0.0
                    }
                }
            };
            let down = control.transform.pressed(raw);
            let was = self.control_runtime.held.insert(id, down).unwrap_or(false);
            if down == was {
                return;
            }
            for assignment in assignments {
                self.button_drives(&control, &assignment, down);
            }
            return;
        }

        // A knob or fader: Touch'n turn, then its assignments.
        if self.touch_turn == Some(id) {
            if let Some((slot, param)) = self.control_runtime.last_param {
                let target = ControlTarget::Param { slot, param };
                let value = self.knob_value(&control, &Transform::default(), target, input);
                if let Some(value) = value {
                    let _ = self.set_param(slot, param, value as f64);
                }
            }
        }
        for assignment in &assignments {
            if let Some(value) =
                self.knob_value(&control, &assignment.transform, assignment.target, input)
            {
                // A fader or pedal on a GO, a recall or a tap fires once per
                // push past the middle, not for every value beyond it.
                if is_one_shot(assignment.target)
                    && !self.one_shot_rises(OneShotSource::Control(id), assignment.target, value)
                {
                    continue;
                }
                self.driven.push(assignment.target);
                let _ = self.apply_control(assignment.target, TriggerValue::Continuous(value));
                // The hardware is where it was moved to: no need to send it
                // back there.
                if let Some(shown) = self.feedback_value(&control, assignment) {
                    self.control_runtime.shown.insert(id, shown);
                }
            }
        }
        self.try_quick_assign();
    }

    /// What a knob or fader's move sets a target to, through both
    /// transforms; a relative move goes from where the target is.
    fn knob_value(
        &self,
        control: &Control,
        map: &Transform,
        target: ControlTarget,
        input: ControlInput,
    ) -> Option<f32> {
        match input {
            ControlInput::Absolute(raw) => Some(map.shape(control.transform.shape(raw))),
            ControlInput::Delta(delta) => {
                let now = self.control_value(target)?;
                let delta = if control.transform.reverse != map.reverse {
                    -delta
                } else {
                    delta
                };
                let low = map.output_min.min(map.output_max);
                let high = map.output_min.max(map.output_max);
                Some((now + delta).clamp(low, high))
            }
        }
    }

    /// What a button's press or release does to what it drives.
    fn button_drives(&mut self, control: &Control, assignment: &Assignment, down: bool) {
        let target = assignment.target;
        let toggle = control.transform.toggle || assignment.transform.toggle;
        // One-shot actions fire on the press.
        if is_one_shot(target) {
            if down {
                self.driven.push(target);
                let _ = self.apply_control(target, TriggerValue::Press);
            }
            return;
        }
        let on = if toggle {
            if !down {
                return;
            }
            let state = self
                .control_runtime
                .toggled
                .entry(control.id)
                .or_insert_with(|| false);
            *state = !*state;
            *state
        } else {
            down
        };
        let value = assignment
            .transform
            .button_value(on != assignment.transform.reverse);
        let _ = self.apply_control(target, TriggerValue::Continuous(value));
    }

    /// Where a target is now, 0..=1, if it has a place (gains, switches,
    /// parameters); one-shot actions have none.
    pub fn control_value(&self, target: ControlTarget) -> Option<f32> {
        let on = |b: bool| if b { 1.0 } else { 0.0 };
        match target {
            ControlTarget::ChainInputGain { chain } => self
                .chain(chain)
                .map(|c| gain_db_to_position(c.input_gain_db())),
            ControlTarget::ChainOutputGain { chain } => self
                .chain(chain)
                .map(|c| gain_db_to_position(c.output_gain_db())),
            ControlTarget::ChainMute { chain } => self.chain(chain).map(|c| on(c.mute())),
            ControlTarget::ChainBypass { chain } => self.chain(chain).map(|c| on(c.bypass())),
            ControlTarget::ChainMidiMute { chain } => self.chain(chain).map(|c| on(c.midi_mute())),
            ControlTarget::SlotBypass { slot } => self.slot(slot).map(|s| on(s.bypass())),
            ControlTarget::SlotMidiMute { slot } => self.slot(slot).map(|s| on(s.midi_mute())),
            ControlTarget::SlotOff { slot } => self.slot(slot).map(|s| on(!s.off())),
            ControlTarget::SlotMute { slot } => self.slot(slot).map(|s| on(s.mute())),
            ControlTarget::Param { slot, param } => {
                // Kept by `refresh_param_cache`: asking the plugin needs it
                // mutable.
                self.param_cache.get(&(slot, param)).copied()
            }
            _ => None,
        }
    }

    /// Where a control must be to show where its assignment's target is.
    fn feedback_value(&self, control: &Control, assignment: &Assignment) -> Option<f32> {
        let value = self.control_value(assignment.target)?;
        if control.kind == ControlKind::Button {
            let on = (value
                >= 0.5 * (assignment.transform.output_min + assignment.transform.output_max))
                != assignment.transform.reverse;
            return Some(if on != control.transform.reverse {
                1.0
            } else {
                0.0
            });
        }
        Some(
            control
                .transform
                .unshape(assignment.transform.unshape(value)),
        )
    }

    // --- feedback ----------------------------------------------------------------

    /// Show the hardware where what it drives is: motor faders, lit
    /// buttons, OSC controls, Mackie scribble strips. Only changes are
    /// sent.
    pub(super) fn controller_feedback(&mut self) {
        self.refresh_param_cache();
        let Some(map) = self
            .active_map
            .and_then(|map| self.controller_maps.iter().find(|m| m.id == map))
            .cloned()
        else {
            return;
        };
        let mut midi: Vec<(String, Vec<u8>)> = Vec::new();
        let mut osc: Vec<(String, u16, OscMessage)> = Vec::new();
        for controller in &self.controllers {
            for control in &controller.controls {
                // The first thing it drives is what it shows.
                let Some(assignment) = map.assignments.iter().find(|a| a.control == control.id)
                else {
                    continue;
                };
                let Some(value) = self.feedback_value(control, assignment) else {
                    continue;
                };
                let shown = self.control_runtime.shown.get(&control.id).copied();
                if shown.is_some_and(|s| (s - value).abs() < 0.5 / 127.0) {
                    continue;
                }
                self.control_runtime.shown.insert(control.id, value);
                let Some(source) = &control.source else {
                    continue;
                };
                if let (Some(port), Some(bytes)) =
                    (controller.kind.midi_output(), source.midi_feedback(value))
                {
                    midi.push((port.to_string(), bytes));
                }
                if let (Some((host, port)), ControlSource::Osc { address }) =
                    (controller.kind.osc_feedback(), source)
                {
                    osc.push((
                        host.to_string(),
                        port,
                        OscMessage::new(address.trim(), vec![OscArg::Float(value)]),
                    ));
                }
            }
            // A Mackie surface shows what its eight faders drive.
            if let (ControllerKind::Mcu { .. }, Some(port)) =
                (&controller.kind, controller.kind.midi_output())
            {
                let text: String = (1..=8)
                    .map(|n| {
                        let name = format!("Fader {n}");
                        let target = controller
                            .controls
                            .iter()
                            .find(|c| c.name == name)
                            .and_then(|c| map.assignments.iter().find(|a| a.control == c.id))
                            .map(|a| self.target_short_name(a.target))
                            .unwrap_or_default();
                        controllers::strip_label(&target)
                    })
                    .collect();
                if self.control_runtime.strips.get(&controller.id) != Some(&text) {
                    midi.push((port.to_string(), controllers::mcu_scribble(&text)));
                    self.control_runtime.strips.insert(controller.id, text);
                }
            }
        }
        for (port, bytes) in midi {
            self.midi_output.send_now(&port, &bytes);
        }
        for (host, port, message) in osc {
            self.osc_out.push((
                crate::remote::OscDestination {
                    id: crate::session::OscDestinationId(0),
                    name: "controller".into(),
                    host,
                    port,
                },
                message,
            ));
        }
    }

    /// A target's name in a word or two, for a scribble strip.
    fn target_short_name(&self, target: ControlTarget) -> String {
        match target {
            ControlTarget::ChainInputGain { chain }
            | ControlTarget::ChainOutputGain { chain }
            | ControlTarget::ChainMute { chain }
            | ControlTarget::ChainBypass { chain }
            | ControlTarget::ChainMidiMute { chain } => self
                .chain(chain)
                .map(|c| c.name().to_string())
                .unwrap_or_default(),
            ControlTarget::SlotBypass { slot }
            | ControlTarget::SlotMidiMute { slot }
            | ControlTarget::SlotOff { slot }
            | ControlTarget::SlotMute { slot }
            | ControlTarget::Param { slot, .. } => self
                .slot(slot)
                .map(|s| s.name().to_string())
                .unwrap_or_default(),
            _ => String::new(),
        }
    }

    /// Keep the values of the parameters the active map and Touch'n turn
    /// drive, so feedback and relative moves need not ask plugins all the
    /// time.
    fn refresh_param_cache(&mut self) {
        let mut wanted: Vec<(SlotId, u32)> = self
            .active_map
            .and_then(|map| self.controller_maps.iter().find(|m| m.id == map))
            .map(|m| {
                m.assignments
                    .iter()
                    .filter_map(|a| match a.target {
                        ControlTarget::Param { slot, param } => Some((slot, param)),
                        _ => None,
                    })
                    .collect()
            })
            .unwrap_or_default();
        if let Some(touched) = self.control_runtime.last_param {
            wanted.push(touched);
        }
        let mut cache = HashMap::with_capacity(wanted.len());
        for (slot, param) in wanted {
            if let Some(value) = self.param_value(slot, param) {
                cache.insert((slot, param), value as f32);
            }
        }
        self.param_cache = cache;
    }
}

/// Whether a target is an action that happens (a recall, GO) rather than
/// something with a place (a gain, a switch, a parameter).
pub(super) fn is_one_shot(target: ControlTarget) -> bool {
    !matches!(
        target,
        ControlTarget::ChainInputGain { .. }
            | ControlTarget::ChainOutputGain { .. }
            | ControlTarget::ChainMute { .. }
            | ControlTarget::ChainBypass { .. }
            | ControlTarget::ChainMidiMute { .. }
            | ControlTarget::SlotBypass { .. }
            | ControlTarget::SlotMidiMute { .. }
            | ControlTarget::SlotOff { .. }
            | ControlTarget::SlotMute { .. }
            | ControlTarget::Param { .. }
    )
}
