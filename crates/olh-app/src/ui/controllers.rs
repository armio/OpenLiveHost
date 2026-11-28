//! The Controllers window: hardware controllers and their controls, the
//! controller maps that say what the controls drive, Quick Assign and
//! Touch'n turn.

use std::rc::Rc;

use olh_core::controllers::{
    Assignment, Control, ControlKind, Controller, ControllerKind, ControllerMap, Relative,
    Transform,
};
use olh_core::midi::{ControlTarget, MidiTrigger};
use olh_core::session::{ChainId, ControlId, ControllerMapId, SlotId, SnapshotId};

use super::kit::{self, Kind, Led, Pill};
use super::transport::{live_field, percent_slider, typed_stepper, SlideFn};
use super::{theme, Action, UiState};

use gpui_kit::component::menu::{DropdownMenu, PopupMenu, PopupMenuItem};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    div, px, AnyElement, Context, Div, ElementId, InteractiveElement, IntoElement, ParentElement,
    SharedString, Stateful, StatefulInteractiveElement, Styled, Window,
};

use crate::ui::act::{Act, Frame};

/// Everything a control can be set to drive, by name.
#[derive(Default, Clone)]
pub struct TargetCatalog {
    pub chains: Vec<(ChainId, String)>,
    /// Plugins as `Plugin · Chain`, with their parameters' names when known.
    pub plugins: Vec<PluginTargets>,
    pub snapshots: Vec<(SnapshotId, String)>,
}

/// A plugin in the target menu.
#[derive(Clone)]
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
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Fields {
    toggle: bool,
    curve: bool,
    encoder: bool,
    input: bool,
    output: bool,
}

/// The parts of a control's own transform (`hardware`) or of an
/// assignment's that its kind of control can use.
fn control_fields(kind: ControlKind, hardware: bool) -> Fields {
    let button = kind == ControlKind::Button;
    Fields {
        toggle: button,
        curve: !button,
        encoder: hardware && kind == ControlKind::Knob,
        input: true,
        output: true,
    }
}

/// The parts of a MIDI-learned control's transform that fit the message
/// and what it drives; none for an action that fires when pressed.
fn mapping_fields(trigger: MidiTrigger, target: ControlTarget) -> Option<Fields> {
    if target.is_one_shot() {
        return None;
    }
    let knob = matches!(trigger, MidiTrigger::Cc { .. });
    let range = !target.is_switch();
    Some(Fields {
        toggle: true,
        curve: knob && range,
        encoder: knob && range,
        input: knob,
        output: range,
    })
}

/// The kinds of controller "Add controller" offers, as they start.
fn controller_kinds() -> Vec<(&'static str, ControllerKind)> {
    vec![
        (
            "MIDI controller",
            ControllerKind::Midi {
                input: None,
                output: None,
            },
        ),
        (
            "Mackie Control surface",
            ControllerKind::Mcu {
                input: None,
                output: None,
            },
        ),
        (
            "OSC controller",
            ControllerKind::Osc {
                host: String::new(),
                port: 9000,
            },
        ),
        (
            "Companion and Stream Deck",
            ControllerKind::Companion {
                host: "127.0.0.1".into(),
                port: 12321,
            },
        ),
    ]
}

/// `Drives 2 things in this map`: what a control's light means.
fn drives_text(count: usize) -> String {
    match count {
        0 => "Drives nothing in this map".to_string(),
        1 => "Drives 1 thing in this map".to_string(),
        n => format!("Drives {n} things in this map"),
    }
}

/// The controller with one of its controls changed.
fn with_control(
    controller: &Controller,
    control: ControlId,
    change: impl FnOnce(&mut Control),
) -> Controller {
    let mut whole = controller.clone();
    if let Some(c) = whole.controls.iter_mut().find(|c| c.id == control) {
        change(c);
    }
    whole
}

/// One line of quiet text, cut short when it does not fit.
fn hint_line(text: impl Into<SharedString>) -> Div {
    kit::hint(text)
        .min_w_0()
        .overflow_hidden()
        .whitespace_nowrap()
        .text_ellipsis()
}

/// One line of a name that stands out, cut short when it does not fit.
fn name_line(text: impl Into<SharedString>) -> Div {
    kit::line(text)
        .font_weight(theme::MEDIUM)
        .text_color(theme::INK)
}

/// A line between the columns.
fn divider() -> Div {
    div()
        .w(px(1.0))
        .h_full()
        .flex_none()
        .mx(px(theme::PAD))
        .bg(theme::HAIRLINE)
}

/// How tall the three columns are: each scrolls on its own within it.
const COLUMN_HEIGHT: f32 = 520.0;

/// The Controllers window, when open.
pub fn controllers_window(
    info: &ControllersInfo<'_>,
    state: &mut UiState,
    f: &mut Frame,
) -> Option<(usize, AnyElement)> {
    if !state.show_controllers {
        return None;
    }
    if state
        .selected_controller
        .is_none_or(|id| !info.controllers.iter().any(|c| c.id == id))
    {
        state.selected_controller = info.controllers.first().map(|c| c.id);
    }
    let bar = map_bar(info, state, f);
    let controller = state
        .selected_controller
        .and_then(|id| info.controllers.iter().find(|c| c.id == id));
    let mut columns = kit::row()
        .items_start()
        .h(px(COLUMN_HEIGHT))
        .child(
            div()
                .w(px(210.0))
                .flex_none()
                .h_full()
                .child(controllers_column(info, state, f)),
        )
        .child(divider());
    columns = match controller {
        None => columns.child(div().flex_1().child(kit::empty_state(
            "No controllers yet",
            "Add the MIDI or OSC hardware you play the show with: a fader box, a Mackie \
             Control surface, a tablet, Companion with a Stream Deck.",
        ))),
        Some(controller) => {
            let control = state
                .selected_control
                .and_then(|id| controller.controls.iter().find(|c| c.id == id));
            let right = match control {
                Some(control) => control_column(info, controller, control, f).into_any_element(),
                None => kit::empty_state(
                    "Choose a control",
                    "Choose a knob, fader or button to say what it drives.",
                )
                .into_any_element(),
            };
            columns
                .child(
                    div()
                        .w(px(380.0))
                        .flex_none()
                        .h_full()
                        .child(controller_column(info, controller, state, f)),
                )
                .child(divider())
                .child(div().flex_1().min_w_0().h_full().child(right))
        }
    };
    let content = kit::column()
        .w_full()
        .gap(px(theme::GAP))
        .child(bar)
        .child(columns);
    let learning = info.learning.is_some();
    Some(
        kit::Panel::new("controllers", "Controllers")
            .width(1062.0)
            .at(200.0, 70.0)
            .on_close(move |_, actions| {
                if learning {
                    actions.push(Action::LearnControl(None));
                }
            })
            .show(
                state,
                f.window,
                &f.act,
                |state| state.show_controllers = false,
                content,
            ),
    )
}

/// Finishing a map's new name: kept unless it is empty.
fn commit_rename(
    map: ControllerMapId,
) -> impl Fn(&mut UiState, &mut Vec<Action>, String) + 'static {
    move |state, actions, typed| {
        if state.renaming_map.as_ref().is_some_and(|(m, _)| *m == map) {
            let name = typed.trim().to_string();
            if !name.is_empty() {
                actions.push(Action::RenameControllerMap(map, name));
            }
            state.renaming_map = None;
        }
    }
}

/// The active map, the maps' own actions, Quick Assign and Touch'n turn.
fn map_bar(info: &ControllersInfo<'_>, state: &UiState, f: &mut Frame) -> Div {
    let mut bar = kit::row()
        .gap(px(theme::TOUCH_GAP))
        .child(kit::caption("Map"));
    if let Some((id, text)) = state.renaming_map.clone() {
        let field = live_field(
            f,
            ("controller-map-name", id.0),
            &text,
            "Map name",
            |state, _, typed| {
                if let Some((_, text)) = state.renaming_map.as_mut() {
                    *text = typed;
                }
            },
        )
        .on_enter(f, commit_rename(id))
        .on_blur(f, commit_rename(id))
        .focus_once(f);
        bar = bar.child(field.element(f.cx).w(px(180.0)));
    } else {
        let current = info
            .active()
            .map_or("No map".to_string(), |m| m.name.clone());
        let maps: Rc<Vec<(ControllerMapId, String)>> =
            Rc::new(info.maps.iter().map(|m| (m.id, m.name.clone())).collect());
        let active = info.active_map;
        let act = f.act.clone();
        bar = bar.child(
            Pill::new("controller-map", current)
                .min_width(160.0)
                .tooltip("The map the controls follow now; snapshots and cues switch it")
                .dropdown_menu(move |menu, _, _| {
                    let mut menu = menu.item(
                        PopupMenuItem::new("No map")
                            .checked(active.is_none())
                            .on_click(act.click(|| Action::ActivateControllerMap(None))),
                    );
                    for (id, name) in maps.iter() {
                        let id = *id;
                        menu = menu.item(
                            PopupMenuItem::new(name.clone())
                                .checked(active == Some(id))
                                .on_click(
                                    act.click(move || Action::ActivateControllerMap(Some(id))),
                                ),
                        );
                    }
                    menu
                }),
        );
    }
    bar = bar.child(
        Pill::new("controller-map-new", "New map").on_click(f.click(|| Action::AddControllerMap)),
    );
    if let Some(map) = info.active() {
        let (id, name) = (map.id, map.name.clone());
        let act = f.act.clone();
        bar =
            bar.child(
                kit::IconButton::new("controller-map-more", kit::Glyph::More, "Map actions")
                    .dropdown_menu(move |menu, _, _| {
                        let name = name.clone();
                        menu.item(PopupMenuItem::new("Rename").on_click(act.click_with(
                            move |state, _| state.renaming_map = Some((id, name.clone())),
                        )))
                        .item(
                            PopupMenuItem::new("Duplicate")
                                .on_click(act.click(move || Action::DuplicateControllerMap(id))),
                        )
                        .separator()
                        .item(
                            PopupMenuItem::new("Remove")
                                .on_click(act.click(move || Action::RemoveControllerMap(id))),
                        )
                    }),
            );
    }

    let quick_assign = info.quick_assign;
    bar = bar.child(
        kit::toggle_chip("quick-assign", quick_assign, "Quick Assign")
            .ml(px(theme::GAP))
            .w_auto()
            .px(px(14.0))
            .tooltip(kit::tooltip_text(
                "Move a control in a plugin's editor and a hardware control together: the \
                 active map links them (⌘⇧A)",
            ))
            .on_click(f.click(move || Action::SetQuickAssign(!quick_assign))),
    );

    let current = info
        .touch_turn
        .and_then(|id| info.control_name(id))
        .unwrap_or_else(|| "Off".to_string());
    let knobs: Rc<Vec<(ControlId, String)>> = Rc::new(
        info.controllers
            .iter()
            .flat_map(|controller| {
                controller
                    .controls
                    .iter()
                    .filter(|c| c.kind != ControlKind::Button)
                    .map(move |control| {
                        (
                            control.id,
                            format!("{} · {}", control.name, controller.name),
                        )
                    })
            })
            .collect(),
    );
    let touch_turn = info.touch_turn;
    let act = f.act.clone();
    bar.child(kit::caption("Touch'n turn").ml(px(theme::GAP)))
        .child(
            Pill::new("touch-turn", current)
                .tooltip("A knob that drives whichever plugin parameter was clicked last")
                .dropdown_menu(move |menu, _, _| {
                    let mut menu = menu.item(
                        PopupMenuItem::new("Off")
                            .checked(touch_turn.is_none())
                            .on_click(act.click(|| Action::SetTouchTurn(None))),
                    );
                    for (id, name) in knobs.iter() {
                        let id = *id;
                        menu = menu.item(
                            PopupMenuItem::new(name.clone())
                                .checked(touch_turn == Some(id))
                                .on_click(act.click(move || Action::SetTouchTurn(Some(id)))),
                        );
                    }
                    menu
                }),
        )
}

fn controllers_column(info: &ControllersInfo<'_>, state: &UiState, f: &mut Frame) -> Div {
    let act = f.act.clone();
    let add = Pill::new("controller-add", "Add controller").dropdown_menu(move |menu, _, _| {
        let mut menu = menu;
        for (label, kind) in controller_kinds() {
            menu = menu.item(
                PopupMenuItem::new(label)
                    .on_click(act.click(move || Action::AddController(kind.clone()))),
            );
        }
        menu.separator().item(
            PopupMenuItem::new("Load from a file…").on_click(act.click(|| Action::LoadController)),
        )
    });
    let rows = info.controllers.iter().map(|controller| {
        let id = controller.id;
        let selected = state.selected_controller == Some(id);
        kit::row_frame(selected, false)
            .id(("controller", id.0))
            .flex_none()
            .flex_col()
            .items_start()
            .justify_center()
            .gap(px(0.0))
            .py(px(6.0))
            .cursor_pointer()
            .child(name_line(controller.name.clone()).w_full())
            .child(
                hint_line(format!(
                    "{} · {} controls",
                    controller.kind.label(),
                    controller.controls.len()
                ))
                .w_full(),
            )
            .on_click(f.click_with(move |state, _| {
                state.selected_controller = Some(id);
                state.selected_control = None;
            }))
    });
    kit::column()
        .size_full()
        .gap(px(4.0))
        .child(kit::caption("Controllers"))
        .child(kit::row().child(add))
        .child(
            kit::column()
                .id("controllers-list")
                .mt(px(theme::GAP - 4.0))
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .gap(px(4.0))
                .children(rows),
        )
}

/// A MIDI port chosen from a list: `input` lists inputs (none chosen is
/// "Any input"), otherwise outputs (none chosen is "None"). `set` makes the
/// action for the port chosen.
fn port_picker(
    id: &'static str,
    label: &str,
    input: bool,
    current: &Option<String>,
    ports: &[String],
    act: &Act,
    set: impl Fn(Option<String>) -> Action + 'static,
) -> Div {
    let none = if input { "Any input" } else { "None" };
    let text = current.clone().unwrap_or_else(|| none.to_string());
    let ports: Rc<Vec<String>> = Rc::new(ports.to_vec());
    let current = current.clone();
    let set = Rc::new(set);
    let act = act.clone();
    kit::row()
        .gap(px(theme::TOUCH_GAP))
        .child(
            div()
                .w(px(90.0))
                .flex_none()
                .child(kit::body(label.to_string())),
        )
        .child(Pill::new(id, text).dropdown_menu(move |menu, _, _| {
            let set_none = set.clone();
            let mut menu = menu.item(
                PopupMenuItem::new(none)
                    .checked(current.is_none())
                    .on_click(act.click(move || set_none(None))),
            );
            for port in ports.iter() {
                let set = set.clone();
                let chosen = port.clone();
                menu = menu.item(
                    PopupMenuItem::new(port.clone())
                        .checked(current.as_deref() == Some(port.as_str()))
                        .on_click(act.click(move || set(Some(chosen.clone())))),
                );
            }
            // A port not connected now keeps its name.
            if let Some(name) = current.as_ref().filter(|n| !ports.contains(n)) {
                menu = menu.label(format!("{name} (not connected)"));
            }
            menu
        }))
}

fn controller_column(
    info: &ControllersInfo<'_>,
    controller: &Controller,
    state: &UiState,
    f: &mut Frame,
) -> Div {
    let id = controller.id;
    let name = {
        let controller = controller.clone();
        live_field(
            f,
            ("controller-name", id.0),
            &controller.name.clone(),
            "Name",
            move |_, actions, name| {
                actions.push(Action::UpdateController(Controller {
                    name,
                    ..controller.clone()
                }))
            },
        )
    };
    let act = f.act.clone();
    let more = kit::IconButton::new("controller-more", kit::Glyph::More, "Controller actions")
        .dropdown_menu(move |menu, _, _| {
            menu.item(
                PopupMenuItem::new("Save to a file…")
                    .on_click(act.click(move || Action::SaveController(id))),
            )
            .separator()
            .item(
                PopupMenuItem::new("Remove")
                    .on_click(act.click(move || Action::RemoveController(id))),
            )
        });
    let top = kit::row()
        .gap(px(theme::TOUCH_GAP))
        .child(name.element(f.cx).w(px(220.0)))
        .child(more);

    let kind = match &controller.kind {
        ControllerKind::Midi { input, output } | ControllerKind::Mcu { input, output } => {
            let picked_input = {
                let base = controller.clone();
                move |picked: Option<String>| {
                    let mut edited = base.clone();
                    if let ControllerKind::Midi { input, .. } | ControllerKind::Mcu { input, .. } =
                        &mut edited.kind
                    {
                        *input = picked;
                    }
                    Action::UpdateController(edited)
                }
            };
            let picked_output = {
                let base = controller.clone();
                move |picked: Option<String>| {
                    let mut edited = base.clone();
                    if let ControllerKind::Midi { output, .. }
                    | ControllerKind::Mcu { output, .. } = &mut edited.kind
                    {
                        *output = picked;
                    }
                    Action::UpdateController(edited)
                }
            };
            kit::column()
                .gap(px(4.0))
                .child(port_picker(
                    "controller-input",
                    "Input",
                    true,
                    input,
                    info.midi_inputs,
                    &f.act,
                    picked_input,
                ))
                .child(port_picker(
                    "controller-feedback",
                    "Feedback to",
                    false,
                    output,
                    info.midi_outputs,
                    &f.act,
                    picked_output,
                ))
        }
        ControllerKind::Osc { host, port } | ControllerKind::Companion { host, port } => {
            let set_host = {
                let base = controller.clone();
                move |_: &mut UiState, actions: &mut Vec<Action>, typed: String| {
                    let mut edited = base.clone();
                    if let ControllerKind::Osc { host, .. }
                    | ControllerKind::Companion { host, .. } = &mut edited.kind
                    {
                        *host = typed;
                    }
                    actions.push(Action::UpdateController(edited));
                }
            };
            let set_port = {
                let base = controller.clone();
                move |_: &mut UiState, actions: &mut Vec<Action>, n: i32| {
                    let mut edited = base.clone();
                    if let ControllerKind::Osc { port, .. }
                    | ControllerKind::Companion { port, .. } = &mut edited.kind
                    {
                        *port = n as u16;
                    }
                    actions.push(Action::UpdateController(edited));
                }
            };
            let host_field = live_field(
                f,
                ("controller-host", id.0),
                &host.clone(),
                "Its address",
                set_host,
            );
            let port_stepper = typed_stepper(
                f,
                format!("controller-port-{}", id.0),
                *port as i32,
                0..=65_535,
                "its port",
                |n| n.to_string(),
                |t| t.parse().ok(),
                set_port,
            );
            kit::column()
                .gap(px(4.0))
                .child(kit::hint(
                    "Its messages arrive on the OSC port (Setup → OSC). Feedback goes to:",
                ))
                .child(
                    kit::row()
                        .gap(px(theme::TOUCH_GAP))
                        .child(host_field.element(f.cx).w(px(150.0)))
                        .child(port_stepper),
                )
        }
    };

    let add_controls = [ControlKind::Button, ControlKind::Knob, ControlKind::Fader]
        .into_iter()
        .enumerate()
        .map(|(index, kind)| {
            Pill::new(("control-add", index), format!("+ {}", kind.label()))
                .kind(Kind::Ghost)
                .on_click(f.click(move || Action::AddControl(id, kind)))
        });
    let controls_header = kit::row()
        .gap(px(4.0))
        .child(kit::caption("Controls").mr(px(4.0)))
        .children(add_controls);

    let active = info.active();
    let rows = controller.controls.iter().map(|control| {
        let cid = control.id;
        let selected = state.selected_control == Some(cid);
        let learning = info.learning == Some(cid);
        let drives = active.map_or(0, |m| {
            m.assignments.iter().filter(|a| a.control == cid).count()
        });
        kit::row_frame(selected, false)
            .id(("control", cid.0))
            .flex_none()
            .cursor_pointer()
            .child(
                div()
                    .id(("control-light", cid.0))
                    .child(kit::led(if drives > 0 { Led::On } else { Led::Off }))
                    .tooltip(kit::tooltip_text(drives_text(drives))),
            )
            .child(
                div()
                    .w(px(130.0))
                    .flex_none()
                    .child(name_line(control.name.clone())),
            )
            .child(
                hint_line(match &control.source {
                    Some(source) => source.describe(),
                    None => "Not learned".to_string(),
                })
                .flex_1(),
            )
            .child(
                Pill::new(
                    ("control-learn", cid.0),
                    if learning { "Listening…" } else { "Learn" },
                )
                .kind(if learning { Kind::Caution } else { Kind::Ghost })
                .tooltip("Move the control on the hardware to give it its message")
                .on_click(f.click(move || Action::LearnControl((!learning).then_some(cid)))),
            )
            .on_click(f.click_with(move |state, _| state.selected_control = Some(cid)))
    });
    let list = kit::column()
        .id(("controls", id.0))
        .flex_1()
        .min_h_0()
        .overflow_y_scroll()
        .gap(px(2.0))
        .when(controller.controls.is_empty(), |this| {
            this.child(kit::hint(
                "Add a button, knob or fader, press Learn, and move it on the hardware.",
            ))
        })
        .children(rows);

    kit::column()
        .size_full()
        .gap(px(theme::TOUCH_GAP))
        .child(top)
        .child(kind)
        .child(controls_header.mt(px(theme::GAP)))
        .child(list)
}

fn control_column(
    info: &ControllersInfo<'_>,
    controller: &Controller,
    control: &Control,
    f: &mut Frame,
) -> Stateful<Div> {
    let cid = control.id;
    let name = {
        let controller = controller.clone();
        live_field(
            f,
            ("control-name", cid.0),
            &control.name.clone(),
            "Name",
            move |_, actions, name| {
                actions.push(Action::UpdateController(with_control(
                    &controller,
                    cid,
                    |c| c.name = name,
                )))
            },
        )
    };
    let kind = {
        let controller = controller.clone();
        kit::segmented(
            "control-kind",
            control.kind,
            &[
                (ControlKind::Button, "Button", ""),
                (ControlKind::Knob, "Knob", ""),
                (ControlKind::Fader, "Fader", ""),
            ],
            &f.act,
            move |_, actions, kind| {
                actions.push(Action::UpdateController(with_control(
                    &controller,
                    cid,
                    |c| c.kind = kind,
                )))
            },
        )
    };
    let hardware = {
        let controller = controller.clone();
        transform_editor(
            &format!("control-{}", cid.0),
            control.kind,
            control.transform,
            true,
            &f.act,
            Rc::new(move |_, actions, transform| {
                actions.push(Action::UpdateController(with_control(
                    &controller,
                    cid,
                    |c| c.transform = transform,
                )))
            }),
        )
    };
    let remove = {
        let mut without = controller.clone();
        without.controls.retain(|c| c.id != cid);
        Pill::new(("control-remove", cid.0), "Remove control")
            .kind(Kind::Ghost)
            .on_click(f.click(move || Action::UpdateController(without.clone())))
    };
    let column = kit::column()
        .id(("control-column", cid.0))
        .size_full()
        .overflow_y_scroll()
        .gap(px(theme::TOUCH_GAP))
        .child(
            kit::row()
                .flex_wrap()
                .gap(px(theme::TOUCH_GAP))
                .child(name.element(f.cx).w(px(150.0)))
                .child(kind),
        )
        .child(kit::section(
            "On the hardware",
            kit::column()
                .gap(px(theme::TOUCH_GAP))
                .child(hardware)
                .child(kit::row().child(remove)),
        ));

    let Some(map) = info.active() else {
        return column.child(kit::section(
            "Drives",
            kit::hint("No map is active: make one (New map above) to say what the controls drive."),
        ));
    };
    let mut drives = kit::column().gap(px(theme::TOUCH_GAP));
    for (index, assignment) in map.assignments.iter().enumerate() {
        if assignment.control != cid {
            continue;
        }
        let label = info.labels.get(index).cloned().unwrap_or_default();
        drives = drives.child(assignment_row(
            map.id,
            index,
            assignment,
            &label,
            control.kind,
            &f.act,
        ));
    }
    let catalog = Rc::new(info.catalog.clone());
    let (map_id, kind) = (map.id, control.kind);
    let act = f.act.clone();
    let add = Pill::new(("control-drive", cid.0), "Drive something")
        .kind(Kind::Signal)
        .dropdown_menu(move |menu, window, cx| {
            target_menu(
                menu,
                window,
                cx,
                &catalog,
                kind,
                &act,
                Rc::new(move |target| Action::AssignControl(map_id, cid, target)),
            )
        });
    drives = drives.child(kit::row().child(add));
    column.child(kit::section(&format!("Drives, in {}", map.name), drives))
}

fn assignment_row(
    map: ControllerMapId,
    index: usize,
    assignment: &Assignment,
    label: &str,
    kind: ControlKind,
    act: &Act,
) -> Div {
    let param = matches!(assignment.target, ControlTarget::Param { .. });
    let menu_act = act.clone();
    let more = kit::IconButton::new(
        ("assignment-more", index),
        kit::Glyph::More,
        "Assignment actions",
    )
    .dropdown_menu(move |menu, _, _| {
        menu.item(
            PopupMenuItem::element(|_, _| {
                kit::column()
                    .child(div().child("Copy to every plugin of this kind"))
                    .child(kit::hint(
                        "The control drives the same parameter of each one",
                    ))
            })
            .disabled(!param)
            .on_click(menu_act.click(move || Action::CopyAssignment(map, index))),
        )
        .item(
            PopupMenuItem::new("Remove")
                .on_click(menu_act.click(move || Action::RemoveAssignment(map, index))),
        )
    });
    let transform = {
        let assignment = assignment.clone();
        transform_editor(
            &format!("assignment-{}-{index}", map.0),
            kind,
            assignment.transform,
            false,
            act,
            Rc::new(move |_, actions, transform| {
                actions.push(Action::UpdateAssignment(
                    map,
                    index,
                    Assignment {
                        transform,
                        ..assignment.clone()
                    },
                ))
            }),
        )
    };
    kit::row_frame(false, true)
        .flex_col()
        .items_start()
        .gap(px(4.0))
        .py(px(6.0))
        .child(
            kit::row()
                .w_full()
                .gap(px(theme::TOUCH_GAP))
                .child(name_line(label.to_string()).flex_1())
                .child(more),
        )
        .child(transform.w_full())
}

/// What a transform editor does with the transform as changed.
type TransformFn = Rc<dyn Fn(&mut UiState, &mut Vec<Action>, Transform)>;

/// The transform of a control (`hardware`) or of an assignment.
fn transform_editor(
    id: &str,
    kind: ControlKind,
    transform: Transform,
    hardware: bool,
    act: &Act,
    change: TransformFn,
) -> Div {
    transform_fields(id, control_fields(kind, hardware), transform, act, change)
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
    let fields = mapping_fields(trigger, target)?;
    Some(transform_fields(id, fields, transform, act, Rc::new(change)).into_any_element())
}

fn transform_fields(
    id: &str,
    fields: Fields,
    transform: Transform,
    act: &Act,
    change: TransformFn,
) -> Div {
    // An encoder says how far it was turned: there is no part of its
    // travel to use, nor a curve along it.
    let relative = transform.relative.is_some();
    let check = |key: &str, on: bool, label: &str, tip: &str, set: fn(&mut Transform, bool)| {
        let change = change.clone();
        kit::check(
            ElementId::Name(format!("{id}-{key}").into()),
            on,
            label.to_string(),
            act,
            move |state, actions, on| {
                let mut t = transform;
                set(&mut t, on);
                change(state, actions, t)
            },
        )
        .tooltip(kit::tooltip_text(tip.to_string()))
    };
    let checks = kit::row()
        .flex_wrap()
        .gap_x(px(theme::GAP * 2.0))
        .child(check(
            "reverse",
            transform.reverse,
            "Reverse",
            "All the way down is all the way up; a button is on until pressed",
            |t, on| t.reverse = on,
        ))
        .when(fields.toggle, |this| {
            this.child(check(
                "toggle",
                transform.toggle,
                "Toggle",
                "Each press switches what it drives; releases do nothing",
                |t, on| t.toggle = on,
            ))
        })
        .when(fields.curve && !relative, |this| {
            this.child(check(
                "curve",
                transform.logarithmic,
                "Curve",
                "A logarithmic curve, for levels",
                |t, on| t.logarithmic = on,
            ))
        });

    let encoder = fields.encoder.then(|| {
        let change = change.clone();
        kit::row()
            .flex_wrap()
            .gap(px(theme::TOUCH_GAP))
            .child(kit::body("Encoder"))
            .child(kit::segmented(
                format!("{id}-encoder"),
                transform.relative,
                &[
                    (None, "Absolute", "It sends where it is"),
                    (
                        Some(Relative::TwosComplement),
                        "Relative",
                        "1–63 up, 127–65 down",
                    ),
                    (
                        Some(Relative::SignedBit),
                        "Signed bit",
                        "1–63 up, 65–127 down (Mackie V-pots)",
                    ),
                    (Some(Relative::BinaryOffset), "Offset 64", "64 is still"),
                ],
                act,
                move |state, actions, mode| {
                    let mut t = transform;
                    t.relative = mode;
                    change(state, actions, t)
                },
            ))
    });

    let range = |key: &str,
                 name: &str,
                 hint: &str,
                 (low, high): (f32, f32),
                 set: fn(&mut Transform, f32, f32)| {
        let slider = |end: usize, value: f32| {
            let change = change.clone();
            let set_end: SlideFn = Rc::new(move |state, actions, v| {
                let mut t = transform;
                if end == 0 {
                    set(&mut t, v, high);
                } else {
                    set(&mut t, low, v);
                }
                change(state, actions, t)
            });
            percent_slider(format!("{id}-{key}-{end}"), value, act, &set_end)
        };
        kit::row()
            .gap(px(theme::TOUCH_GAP))
            .child(
                div()
                    .id(ElementId::Name(format!("{id}-{key}-name").into()))
                    .w(px(52.0))
                    .flex_none()
                    .text_color(theme::INK_SOFT)
                    .child(name.to_string())
                    .tooltip(kit::tooltip_text(hint.to_string())),
            )
            .child(slider(0, low))
            .child(slider(1, high))
    };
    let input = (fields.input && !relative).then(|| {
        range(
            "input",
            "Input",
            "The part of what the hardware sends that is used",
            (transform.input_min, transform.input_max),
            |t, low, high| {
                t.input_min = low;
                t.input_max = high;
            },
        )
    });
    let output = fields.output.then(|| {
        range(
            "output",
            "Output",
            "The part of what it drives it moves through",
            (transform.output_min, transform.output_max),
            |t, low, high| {
                t.output_min = low;
                t.output_max = high;
            },
        )
    });

    kit::column()
        .gap(px(4.0))
        .child(checks)
        .children(encoder)
        .children(input)
        .children(output)
}

/// The things on a chain a control can drive.
fn chain_targets(chain: ChainId) -> [(&'static str, ControlTarget); 5] {
    [
        ("Input gain", ControlTarget::ChainInputGain { chain }),
        ("Output gain", ControlTarget::ChainOutputGain { chain }),
        ("Mute", ControlTarget::ChainMute { chain }),
        ("Bypass", ControlTarget::ChainBypass { chain }),
        ("MIDI mute", ControlTarget::ChainMidiMute { chain }),
    ]
}

/// The things about a plugin, besides its parameters, a control can drive.
fn plugin_targets(slot: SlotId) -> [(&'static str, ControlTarget); 4] {
    [
        ("Bypass", ControlTarget::SlotBypass { slot }),
        ("Processing on/off", ControlTarget::SlotOff { slot }),
        ("Mute", ControlTarget::SlotMute { slot }),
        ("MIDI mute", ControlTarget::SlotMidiMute { slot }),
    ]
}

/// What snapshots a control can step through or update.
const SNAPSHOT_TARGETS: [(&str, ControlTarget); 3] = [
    ("Next snapshot", ControlTarget::NextSnapshot),
    ("Previous snapshot", ControlTarget::PreviousSnapshot),
    ("Update the last recalled", ControlTarget::UpdateSnapshot),
];

/// The cue list's and the show's actions a control can fire.
const SHOW_TARGETS: [(&str, ControlTarget); 12] = [
    ("GO", ControlTarget::NextCue),
    ("Back", ControlTarget::PreviousCue),
    ("Step up", ControlTarget::CueStepUp),
    ("Step down", ControlTarget::CueStepDown),
    ("Go to top", ControlTarget::CueGoToTop),
    ("Stop all cues", ControlTarget::StopAllCues),
    ("Tap tempo", ControlTarget::TapTempo),
    ("Start and stop the transport", ControlTarget::TransportPlay),
    ("Stop the transport", ControlTarget::TransportStop),
    ("Return to zero", ControlTarget::ReturnToZero),
    ("Follow the MIDI clock on and off", ControlTarget::ClockSync),
    ("Stop all notes", ControlTarget::StopAllNotes),
];

/// The items of a list of targets, each asking for `pick`'s action.
fn target_items(
    mut menu: PopupMenu,
    targets: impl IntoIterator<Item = (impl Into<SharedString>, ControlTarget)>,
    act: &Act,
    pick: &Rc<dyn Fn(ControlTarget) -> Action>,
) -> PopupMenu {
    for (label, target) in targets {
        let pick = pick.clone();
        menu = menu.item(PopupMenuItem::new(label).on_click(act.click(move || pick(target))));
    }
    menu
}

/// What a control can drive, as a menu: `pick` makes the action for the
/// target chosen.
fn target_menu(
    menu: PopupMenu,
    window: &mut Window,
    cx: &mut Context<PopupMenu>,
    catalog: &Rc<TargetCatalog>,
    kind: ControlKind,
    act: &Act,
    pick: Rc<dyn Fn(ControlTarget) -> Action>,
) -> PopupMenu {
    let chains = {
        let (catalog, act, pick) = (catalog.clone(), act.clone(), pick.clone());
        move |mut menu: PopupMenu, window: &mut Window, cx: &mut Context<PopupMenu>| {
            for (chain, name) in &catalog.chains {
                let (chain, act, pick) = (*chain, act.clone(), pick.clone());
                menu = menu.submenu(name.clone(), window, cx, move |menu, _, _| {
                    target_items(menu, chain_targets(chain), &act, &pick)
                });
            }
            menu
        }
    };
    let plugins = {
        let (catalog, act, pick) = (catalog.clone(), act.clone(), pick.clone());
        move |mut menu: PopupMenu, window: &mut Window, cx: &mut Context<PopupMenu>| {
            for (index, plugin) in catalog.plugins.iter().enumerate() {
                let (catalog, act, pick) = (catalog.clone(), act.clone(), pick.clone());
                let slot = plugin.slot;
                menu = menu.submenu(plugin.name.clone(), window, cx, move |menu, window, cx| {
                    let menu = target_items(menu, plugin_targets(slot), &act, &pick);
                    let (catalog, act, pick) = (catalog.clone(), act.clone(), pick.clone());
                    menu.submenu("Parameters", window, cx, move |mut menu, _, _| {
                        let params = &catalog.plugins[index].params;
                        if params.is_empty() {
                            menu = menu.label("Missing, or still being asked");
                        }
                        let params = params.iter().map(|(param, label)| {
                            (
                                label.clone(),
                                ControlTarget::Param {
                                    slot,
                                    param: *param,
                                },
                            )
                        });
                        target_items(menu, params, &act, &pick)
                            .max_h(px(420.0))
                            .scrollable(true)
                    })
                });
            }
            menu
        }
    };
    let snapshots = {
        let (catalog, act, pick) = (catalog.clone(), act.clone(), pick.clone());
        move |menu: PopupMenu, _: &mut Window, _: &mut Context<PopupMenu>| {
            let menu = target_items(menu, SNAPSHOT_TARGETS, &act, &pick).separator();
            let recalls = catalog.snapshots.iter().map(|(snapshot, name)| {
                (
                    format!("Recall {name}"),
                    ControlTarget::RecallSnapshot {
                        snapshot: *snapshot,
                    },
                )
            });
            target_items(menu, recalls, &act, &pick)
                .max_h(px(420.0))
                .scrollable(true)
        }
    };
    let show = {
        let (act, pick) = (act.clone(), pick.clone());
        move |menu: PopupMenu, _: &mut Window, _: &mut Context<PopupMenu>| {
            target_items(menu, SHOW_TARGETS, &act, &pick)
        }
    };
    menu.submenu("Chains", window, cx, chains)
        .submenu("Plugins", window, cx, plugins)
        .submenu("Snapshots", window, cx, snapshots)
        .submenu("Cues and show", window, cx, show)
        .when(kind == ControlKind::Button, |menu| {
            menu.separator()
                .label("A button switches a switch, and fires an action.")
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_control_shows_what_its_kind_can_use() {
        let button = control_fields(ControlKind::Button, true);
        assert!(button.toggle && !button.curve && !button.encoder);
        let knob = control_fields(ControlKind::Knob, true);
        assert!(!knob.toggle && knob.curve && knob.encoder);
        // An assignment's transform has no encoder: that is the hardware's.
        assert!(!control_fields(ControlKind::Knob, false).encoder);
        assert!(!control_fields(ControlKind::Fader, true).encoder);
    }

    #[test]
    fn a_learned_action_that_fires_has_no_transform() {
        let cc = MidiTrigger::Cc {
            channel: 0,
            controller: 7,
        };
        assert_eq!(mapping_fields(cc, ControlTarget::NextCue), None);
        let level = mapping_fields(cc, ControlTarget::ChainInputGain { chain: ChainId(1) })
            .expect("a level has a transform");
        assert!(level.curve && level.encoder && level.input && level.output);
        let switch = mapping_fields(cc, ControlTarget::ChainMute { chain: ChainId(1) })
            .expect("a switch has a transform");
        assert!(switch.toggle && !switch.curve && !switch.output);
    }

    #[test]
    fn transforms_are_summed_up_in_a_few_words() {
        let cc = MidiTrigger::Cc {
            channel: 0,
            controller: 7,
        };
        let mut t = Transform::default();
        assert_eq!(mapping_transform_summary(cc, &t), "Unchanged");
        t.reverse = true;
        t.output_min = 0.2;
        t.output_max = 0.7;
        assert_eq!(mapping_transform_summary(cc, &t), "Reverse · Out 20–70 %");
        t = Transform {
            toggle: true,
            ..Transform::default()
        };
        assert_eq!(mapping_transform_summary(cc, &t), "Toggle");
    }

    #[test]
    fn the_menus_name_what_they_add_and_drive() {
        let kinds: Vec<&str> = controller_kinds().iter().map(|(l, _)| *l).collect();
        assert_eq!(
            kinds,
            [
                "MIDI controller",
                "Mackie Control surface",
                "OSC controller",
                "Companion and Stream Deck"
            ]
        );
        assert_eq!(drives_text(0), "Drives nothing in this map");
        assert_eq!(drives_text(1), "Drives 1 thing in this map");
        assert_eq!(drives_text(3), "Drives 3 things in this map");
        assert_eq!(SHOW_TARGETS[0], ("GO", ControlTarget::NextCue));
        assert_eq!(chain_targets(ChainId(4))[4].0, "MIDI mute");
    }
}
