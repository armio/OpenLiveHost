//! The Controllers window: hardware controllers and their controls, the
//! controller maps that say what the controls drive, Quick Assign and
//! Touch'n turn.

use olh_core::controllers::{
    Assignment, Control, ControlKind, Controller, ControllerKind, ControllerMap, Relative,
    Transform,
};
use olh_core::midi::{ControlTarget, MidiTrigger};
use olh_core::session::{ChainId, ControlId, ControllerMapId, SlotId, SnapshotId};

use super::kit::{self, Kind, Led, Pill};
use super::{theme, Action, UiState};

use gpui_kit::{AnyElement, IntoElement};

use crate::ui::act::Frame;

/// Everything a control can be set to drive, by name.
#[derive(Default)]
pub struct TargetCatalog {
    pub chains: Vec<(ChainId, String)>,
    /// Plugins as `Plugin · Chain`, with their parameters' names when known.
    pub plugins: Vec<PluginTargets>,
    pub snapshots: Vec<(SnapshotId, String)>,
}

/// A plugin in the target menu.
pub struct PluginTargets {
    pub slot: SlotId,
    pub name: String,
    pub params: Vec<(u32, String)>,
}

pub struct ControllersInfo<'a> {
    pub controllers: &'a [Controller],
    pub maps: &'a [ControllerMap],
    pub active_map: Option<ControllerMapId>,
    /// The control a learn waits on.
    pub learning: Option<ControlId>,
    pub touch_turn: Option<ControlId>,
    pub quick_assign: bool,
    pub midi_inputs: &'a [String],
    pub midi_outputs: &'a [String],
    pub catalog: &'a TargetCatalog,
    /// What each assignment of the active map drives, in words, in order.
    pub labels: Vec<String>,
}

impl ControllersInfo<'_> {
    fn active(&self) -> Option<&ControllerMap> {
        self.active_map
            .and_then(|id| self.maps.iter().find(|m| m.id == id))
    }

    fn control_name(&self, id: ControlId) -> Option<String> {
        self.controllers.iter().find_map(|c| {
            c.controls
                .iter()
                .find(|k| k.id == id)
                .map(|k| format!("{} · {}", k.name, c.name))
        })
    }
}

/// A learned control's transform in a few words, for a list: "Toggle",
/// "Reverse · Out 20–70 %", "Unchanged".
pub fn mapping_transform_summary(trigger: MidiTrigger, transform: &Transform) -> String {
    let percent = |v: f32| (v * 100.0).round() as i32;
    let mut parts: Vec<String> = Vec::new();
    if let Some(mode) = transform.relative {
        parts.push(
            match mode {
                Relative::TwosComplement => "Relative encoder",
                Relative::SignedBit => "Signed-bit encoder",
                Relative::BinaryOffset => "Offset-64 encoder",
            }
            .into(),
        );
    }
    if transform.reverse {
        parts.push("Reverse".into());
    }
    match (transform.toggle, trigger) {
        (true, _) => parts.push("Toggle".into()),
        (false, MidiTrigger::Note { .. } | MidiTrigger::Program { .. }) => {
            parts.push("Held".into())
        }
        (false, MidiTrigger::Cc { .. }) => {}
    }
    if transform.logarithmic {
        parts.push("Curve".into());
    }
    if (transform.input_min, transform.input_max) != (0.0, 1.0) {
        parts.push(format!(
            "In {}–{} %",
            percent(transform.input_min),
            percent(transform.input_max)
        ));
    }
    if (transform.output_min, transform.output_max) != (0.0, 1.0) {
        parts.push(format!(
            "Out {}–{} %",
            percent(transform.output_min),
            percent(transform.output_max)
        ));
    }
    if parts.is_empty() {
        "Unchanged".into()
    } else {
        parts.join(" · ")
    }
}

/// Which parts of a transform an editor shows.
struct Fields {
    toggle: bool,
    curve: bool,
    encoder: bool,
    input: bool,
    output: bool,
}

/// The Controllers window, when open.
pub fn controllers_window(
    info: &ControllersInfo<'_>,
    state: &mut UiState,
    f: &mut Frame,
) -> Option<(usize, AnyElement)> {
    let _ = (info, state, f);
    None
}

/// The transform of a control learned by MIDI learn, with what fits the
/// message and what it drives; `None` for an action such as a recall or GO,
/// which fires when pressed. `change` runs with the transform as changed.
pub fn mapping_transform_editor(
    id: &str,
    trigger: MidiTrigger,
    target: ControlTarget,
    transform: Transform,
    act: &crate::ui::act::Act,
    change: impl Fn(&mut UiState, &mut Vec<crate::ui::Action>, Transform) + 'static,
) -> Option<AnyElement> {
    let _ = (id, trigger, transform, act, change);
    if target.is_one_shot() {
        return None;
    }
    Some(crate::ui::kit::hint("Transform (being ported to GPUI)").into_any_element())
}
