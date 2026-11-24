//! The Controllers window: hardware controllers and their controls, the
//! controller maps that say what the controls drive, Quick Assign and
//! Touch'n turn.

use eframe::egui::{self, Align, Button, Label, Layout, RichText, ScrollArea, Slider, Ui, Window};
use olh_core::controllers::{
    Assignment, Control, ControlKind, Controller, ControllerKind, ControllerMap, Relative,
    Transform,
};
use olh_core::midi::{ControlTarget, MidiTrigger};
use olh_core::session::{ChainId, ControlId, ControllerMapId, SlotId, SnapshotId};

use super::kit::{self, Kind, Led, Pill};
use super::{theme, Action, UiState};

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

pub fn controllers_window(
    ctx: &egui::Context,
    info: &ControllersInfo<'_>,
    state: &mut UiState,
    actions: &mut Vec<Action>,
) {
    if !state.show_controllers {
        return;
    }
    if state
        .selected_controller
        .is_none_or(|id| !info.controllers.iter().any(|c| c.id == id))
    {
        state.selected_controller = info.controllers.first().map(|c| c.id);
    }
    let mut open = true;
    Window::new("Controllers")
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .default_pos([200.0, 70.0])
        .show(ctx, |ui| {
            ui.set_width(1000.0);
            map_bar(ui, info, state, actions);
            ui.add_space(theme::GAP);
            let height = 520.0;
            ui.horizontal_top(|ui| {
                ui.allocate_ui_with_layout(
                    egui::vec2(210.0, height),
                    Layout::top_down(Align::Min),
                    |ui| controllers_column(ui, info, state, actions),
                );
                divider(ui, height);
                let controller = state
                    .selected_controller
                    .and_then(|id| info.controllers.iter().find(|c| c.id == id));
                let Some(controller) = controller else {
                    kit::empty_state(
                        ui,
                        "No controllers yet",
                        "Add the MIDI or OSC hardware you play the show with: a fader box, a \
                         Mackie Control surface, a tablet, Companion with a Stream Deck.",
                    );
                    return;
                };
                ui.allocate_ui_with_layout(
                    egui::vec2(380.0, height),
                    Layout::top_down(Align::Min),
                    |ui| controller_column(ui, info, controller, state, actions),
                );
                divider(ui, height);
                ui.allocate_ui_with_layout(
                    egui::vec2(ui.available_width(), height),
                    Layout::top_down(Align::Min),
                    |ui| {
                        let control = state
                            .selected_control
                            .and_then(|id| controller.controls.iter().find(|c| c.id == id));
                        match control {
                            Some(control) => control_column(ui, info, controller, control, actions),
                            None => kit::empty_state(
                                ui,
                                "Choose a control",
                                "Choose a knob, fader or button to say what it drives.",
                            ),
                        }
                    },
                );
            });
        });
    if !open {
        state.show_controllers = false;
        if info.learning.is_some() {
            actions.push(Action::LearnControl(None));
        }
    }
}

fn divider(ui: &mut Ui, height: f32) {
    ui.add_sized(
        [12.0, height],
        egui::Separator::default().vertical().spacing(12.0),
    );
}

/// The active map, the maps' own actions, Quick Assign and Touch'n turn.
fn map_bar(
    ui: &mut Ui,
    info: &ControllersInfo<'_>,
    state: &mut UiState,
    actions: &mut Vec<Action>,
) {
    ui.horizontal(|ui| {
        ui.label(kit::caption("Map"));
        if let Some((id, text)) = state.renaming_map.as_mut() {
            let id = *id;
            let edit = ui.add(kit::text_field(text, "Map name").desired_width(180.0));
            if !edit.has_focus() && !edit.lost_focus() {
                edit.request_focus();
            }
            if edit.lost_focus() {
                let name = text.trim().to_string();
                if !name.is_empty() {
                    actions.push(Action::RenameControllerMap(id, name));
                }
                state.renaming_map = None;
            }
        } else {
            let current = info
                .active()
                .map_or("No map".to_string(), |m| m.name.clone());
            let pick = Pill::new(&current)
                .min_width(160.0)
                .show(ui)
                .on_hover_text("The map the controls follow now; snapshots and cues switch it");
            kit::menu(&pick, |ui| {
                if ui
                    .add(Button::selectable(info.active_map.is_none(), "No map"))
                    .clicked()
                {
                    actions.push(Action::ActivateControllerMap(None));
                    ui.close();
                }
                for map in info.maps {
                    if ui
                        .add(Button::selectable(
                            info.active_map == Some(map.id),
                            &map.name,
                        ))
                        .clicked()
                    {
                        actions.push(Action::ActivateControllerMap(Some(map.id)));
                        ui.close();
                    }
                }
            });
        }
        if Pill::new("New map").show(ui).clicked() {
            actions.push(Action::AddControllerMap);
        }
        if let Some(map) = info.active() {
            let more = kit::icon_button(ui, kit::Icon::More, "Map actions");
            kit::menu(&more, |ui| {
                if ui.button("Rename").clicked() {
                    state.renaming_map = Some((map.id, map.name.clone()));
                    ui.close();
                }
                if ui.button("Duplicate").clicked() {
                    actions.push(Action::DuplicateControllerMap(map.id));
                    ui.close();
                }
                ui.separator();
                if ui.button("Remove").clicked() {
                    actions.push(Action::RemoveControllerMap(map.id));
                    ui.close();
                }
            });
        }
        ui.add_space(theme::GAP);
        if kit::toggle_chip(ui, info.quick_assign, "Quick Assign", "Quick Assign")
            .on_hover_text(
                "Move a control in a plugin's editor and a hardware control together: the \
                 active map links them (⌘⇧A)",
            )
            .clicked()
        {
            actions.push(Action::SetQuickAssign(!info.quick_assign));
        }
        ui.add_space(theme::GAP);
        ui.label(kit::caption("Touch'n turn"));
        let current = info
            .touch_turn
            .and_then(|id| info.control_name(id))
            .unwrap_or_else(|| "Off".to_string());
        let pick = Pill::new(&current)
            .show(ui)
            .on_hover_text("A knob that drives whichever plugin parameter was clicked last");
        kit::menu(&pick, |ui| {
            if ui
                .add(Button::selectable(info.touch_turn.is_none(), "Off"))
                .clicked()
            {
                actions.push(Action::SetTouchTurn(None));
                ui.close();
            }
            for controller in info.controllers {
                for control in controller
                    .controls
                    .iter()
                    .filter(|c| c.kind != ControlKind::Button)
                {
                    let name = format!("{} · {}", control.name, controller.name);
                    if ui
                        .add(Button::selectable(
                            info.touch_turn == Some(control.id),
                            name,
                        ))
                        .clicked()
                    {
                        actions.push(Action::SetTouchTurn(Some(control.id)));
                        ui.close();
                    }
                }
            }
        });
    });
}

fn controllers_column(
    ui: &mut Ui,
    info: &ControllersInfo<'_>,
    state: &mut UiState,
    actions: &mut Vec<Action>,
) {
    ui.label(kit::caption("Controllers"));
    let add = Pill::new("Add controller").show(ui);
    kit::menu(&add, |ui| {
        for (label, kind) in [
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
        ] {
            if ui.button(label).clicked() {
                actions.push(Action::AddController(kind));
                ui.close();
            }
        }
        ui.separator();
        if ui.button("Load from a file…").clicked() {
            actions.push(Action::LoadController);
            ui.close();
        }
    });
    ui.add_space(theme::GAP);
    ScrollArea::vertical()
        .id_salt("controllers-list")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 4.0;
            for controller in info.controllers {
                let selected = state.selected_controller == Some(controller.id);
                let row = kit::row_frame(selected, false).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.set_min_height(theme::ROW_HEIGHT);
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 0.0;
                        ui.add(Label::new(kit::strong(&controller.name)).truncate());
                        ui.label(kit::hint(format!(
                            "{} · {} controls",
                            controller.kind.label(),
                            controller.controls.len()
                        )));
                    });
                });
                let response = ui.interact(
                    row.response.rect,
                    ui.scope_id().with(("controller", controller.id)),
                    egui::Sense::click(),
                );
                if response.clicked() {
                    state.selected_controller = Some(controller.id);
                    state.selected_control = None;
                }
            }
        });
}

fn port_picker(
    ui: &mut Ui,
    label: &str,
    current: &Option<String>,
    ports: &[String],
) -> Option<Option<String>> {
    let mut picked = None;
    ui.horizontal(|ui| {
        ui.label(label);
        let text = current.clone().unwrap_or_else(|| {
            if label.starts_with("In") {
                "Any input".into()
            } else {
                "None".into()
            }
        });
        let pick = Pill::new(&text).show(ui);
        kit::menu(&pick, |ui| {
            let none = if label.starts_with("In") {
                "Any input"
            } else {
                "None"
            };
            if ui
                .add(Button::selectable(current.is_none(), none))
                .clicked()
            {
                picked = Some(None);
                ui.close();
            }
            for port in ports {
                if ui
                    .add(Button::selectable(current.as_deref() == Some(port), port))
                    .clicked()
                {
                    picked = Some(Some(port.clone()));
                    ui.close();
                }
            }
            // A port not connected now keeps its name.
            if let Some(name) = current {
                if !ports.contains(name) {
                    ui.label(kit::hint(format!("{name} (not connected)")));
                }
            }
        });
    });
    picked
}

fn controller_column(
    ui: &mut Ui,
    info: &ControllersInfo<'_>,
    controller: &Controller,
    state: &mut UiState,
    actions: &mut Vec<Action>,
) {
    let mut edited = controller.clone();
    let mut changed = false;
    ui.horizontal(|ui| {
        changed |= ui
            .add(kit::text_field(&mut edited.name, "Name").desired_width(220.0))
            .changed();
        let more = kit::icon_button(ui, kit::Icon::More, "Controller actions");
        kit::menu(&more, |ui| {
            if ui.button("Save to a file…").clicked() {
                actions.push(Action::SaveController(controller.id));
                ui.close();
            }
            ui.separator();
            if ui.button("Remove").clicked() {
                actions.push(Action::RemoveController(controller.id));
                ui.close();
            }
        });
    });
    match &mut edited.kind {
        ControllerKind::Midi { input, output } | ControllerKind::Mcu { input, output } => {
            if let Some(picked) = port_picker(ui, "Input", input, info.midi_inputs) {
                *input = picked;
                changed = true;
            }
            if let Some(picked) = port_picker(ui, "Feedback to", output, info.midi_outputs) {
                *output = picked;
                changed = true;
            }
        }
        ControllerKind::Osc { host, port } | ControllerKind::Companion { host, port } => {
            ui.label(kit::hint(
                "Its messages arrive on the OSC port (Setup → OSC). Feedback goes to:",
            ));
            ui.horizontal(|ui| {
                changed |= ui
                    .add(kit::text_field(host, "Its address").desired_width(150.0))
                    .changed();
                let mut p = *port as i32;
                if kit::stepper(
                    ui,
                    &mut p,
                    0..=65_535,
                    "its port",
                    |n| n.to_string(),
                    |t| t.trim().parse().ok(),
                ) {
                    *port = p as u16;
                    changed = true;
                }
            });
        }
    }
    if changed {
        actions.push(Action::UpdateController(edited));
    }
    ui.add_space(theme::GAP);
    ui.horizontal(|ui| {
        ui.label(kit::caption("Controls"));
        for kind in [ControlKind::Button, ControlKind::Knob, ControlKind::Fader] {
            if Pill::new(&format!("+ {}", kind.label()))
                .kind(Kind::Ghost)
                .show(ui)
                .clicked()
            {
                actions.push(Action::AddControl(controller.id, kind));
            }
        }
    });
    ScrollArea::vertical()
        .id_salt(("controls", controller.id))
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            if controller.controls.is_empty() {
                ui.label(kit::hint(
                    "Add a button, knob or fader, press Learn, and move it on the hardware.",
                ));
            }
            let active = info.active();
            for control in &controller.controls {
                let selected = state.selected_control == Some(control.id);
                let learning = info.learning == Some(control.id);
                let drives = active.map_or(0, |m| {
                    m.assignments
                        .iter()
                        .filter(|a| a.control == control.id)
                        .count()
                });
                let row = kit::row_frame(selected, false).show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.set_height(theme::ROW_HEIGHT);
                        kit::led(ui, if drives > 0 { Led::On } else { Led::Off }).on_hover_text(
                            match drives {
                                0 => "Drives nothing in this map".to_string(),
                                1 => "Drives 1 thing in this map".to_string(),
                                n => format!("Drives {n} things in this map"),
                            },
                        );
                        ui.allocate_ui_with_layout(
                            egui::vec2(130.0, 18.0),
                            Layout::left_to_right(Align::Center),
                            |ui| ui.add(Label::new(kit::strong(&control.name)).truncate()),
                        );
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            let learn = Pill::new(if learning { "Listening…" } else { "Learn" })
                                .kind(if learning { Kind::Caution } else { Kind::Ghost })
                                .show(ui)
                                .on_hover_text(
                                    "Move the control on the hardware to give it its message",
                                );
                            if learn.clicked() {
                                actions
                                    .push(Action::LearnControl((!learning).then_some(control.id)));
                            }
                            ui.add(
                                Label::new(kit::hint(match &control.source {
                                    Some(source) => source.describe(),
                                    None => "Not learned".to_string(),
                                }))
                                .truncate(),
                            );
                        });
                    });
                });
                let response = ui.interact(
                    row.response.rect,
                    ui.scope_id().with(("control", control.id)),
                    egui::Sense::click(),
                );
                if response.clicked() {
                    state.selected_control = Some(control.id);
                }
            }
        });
}

fn control_column(
    ui: &mut Ui,
    info: &ControllersInfo<'_>,
    controller: &Controller,
    control: &Control,
    actions: &mut Vec<Action>,
) {
    ScrollArea::vertical()
        .id_salt(("control", control.id))
        .auto_shrink([false, false])
        .show(ui, |ui| {
            let mut edited = control.clone();
            let mut changed = false;
            ui.horizontal(|ui| {
                changed |= ui
                    .add(kit::text_field(&mut edited.name, "Name").desired_width(160.0))
                    .changed();
                if let Some(kind) = kit::segmented(
                    ui,
                    edited.kind,
                    &[
                        (ControlKind::Button, "Button", ""),
                        (ControlKind::Knob, "Knob", ""),
                        (ControlKind::Fader, "Fader", ""),
                    ],
                ) {
                    edited.kind = kind;
                    changed = true;
                }
            });
            kit::section(ui, "On the hardware", |ui| {
                changed |= transform_editor(ui, edited.kind, &mut edited.transform, true);
                if Pill::new("Remove control").kind(Kind::Ghost).show(ui).clicked() {
                    let mut without = controller.clone();
                    without.controls.retain(|c| c.id != control.id);
                    actions.push(Action::UpdateController(without));
                }
            });
            if changed {
                let mut whole = controller.clone();
                if let Some(c) = whole.controls.iter_mut().find(|c| c.id == control.id) {
                    *c = edited.clone();
                }
                actions.push(Action::UpdateController(whole));
            }

            let Some(map) = info.active() else {
                kit::section(ui, "Drives", |ui| {
                    ui.label(kit::hint(
                        "No map is active: make one (New map above) to say what the controls drive.",
                    ));
                });
                return;
            };
            kit::section(ui, &format!("Drives, in {}", map.name), |ui| {
                for (index, assignment) in map.assignments.iter().enumerate() {
                    if assignment.control != control.id {
                        continue;
                    }
                    let label = info.labels.get(index).cloned().unwrap_or_default();
                    assignment_row(ui, map.id, index, assignment, &label, control.kind, actions);
                }
                let add = Pill::new("Drive something").kind(Kind::Signal).show(ui);
                kit::menu(&add, |ui| {
                    target_menu(ui, info.catalog, control.kind, |target| {
                        actions.push(Action::AssignControl(map.id, control.id, target));
                    });
                });
            });
        });
}

fn assignment_row(
    ui: &mut Ui,
    map: ControllerMapId,
    index: usize,
    assignment: &Assignment,
    label: &str,
    kind: ControlKind,
    actions: &mut Vec<Action>,
) {
    kit::row_frame(false, true).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal(|ui| {
            ui.add(Label::new(kit::strong(label)).truncate());
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let more = kit::icon_button(ui, kit::Icon::More, "Assignment actions");
                kit::menu(&more, |ui| {
                    let param = matches!(assignment.target, ControlTarget::Param { .. });
                    if ui
                        .add_enabled(param, Button::new("Copy to every plugin of this kind"))
                        .on_hover_text("The control drives the same parameter of each one")
                        .clicked()
                    {
                        actions.push(Action::CopyAssignment(map, index));
                        ui.close();
                    }
                    if ui.button("Remove").clicked() {
                        actions.push(Action::RemoveAssignment(map, index));
                        ui.close();
                    }
                });
            });
        });
        let mut transform = assignment.transform;
        if transform_editor(ui, kind, &mut transform, false) {
            actions.push(Action::UpdateAssignment(
                map,
                index,
                Assignment {
                    transform,
                    ..assignment.clone()
                },
            ));
        }
    });
}

/// The transform of a control (`hardware`) or of an assignment. Returns
/// whether it changed.
fn transform_editor(
    ui: &mut Ui,
    kind: ControlKind,
    transform: &mut Transform,
    hardware: bool,
) -> bool {
    let button = kind == ControlKind::Button;
    transform_fields(
        ui,
        Fields {
            toggle: button,
            curve: !button,
            encoder: hardware && kind == ControlKind::Knob,
            input: true,
            output: true,
        },
        transform,
    )
}

/// The transform of a control learned by MIDI learn, with what fits the
/// message and what it drives: none for an action such as a recall or GO,
/// which fires when pressed. Returns whether it changed.
pub fn mapping_transform_editor(
    ui: &mut Ui,
    trigger: MidiTrigger,
    target: ControlTarget,
    transform: &mut Transform,
) -> bool {
    if target.is_one_shot() {
        return false;
    }
    let knob = matches!(trigger, MidiTrigger::Cc { .. });
    let range = !target.is_switch();
    transform_fields(
        ui,
        Fields {
            toggle: true,
            curve: knob && range,
            encoder: knob && range,
            input: knob,
            output: range,
        },
        transform,
    )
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

fn transform_fields(ui: &mut Ui, fields: Fields, transform: &mut Transform) -> bool {
    // An encoder says how far it was turned: there is no part of its
    // travel to use, nor a curve along it.
    let relative = transform.relative.is_some();
    let mut changed = false;
    ui.horizontal_wrapped(|ui| {
        changed |= kit::check(ui, &mut transform.reverse, "Reverse")
            .on_hover_text("All the way down is all the way up; a button is on until pressed")
            .changed();
        if fields.toggle {
            changed |= kit::check(ui, &mut transform.toggle, "Toggle")
                .on_hover_text("Each press switches what it drives; releases do nothing")
                .changed();
        }
        if fields.curve && !relative {
            changed |= kit::check(ui, &mut transform.logarithmic, "Curve")
                .on_hover_text("A logarithmic curve, for levels")
                .changed();
        }
    });
    if fields.encoder {
        ui.horizontal(|ui| {
            ui.label("Encoder");
            if let Some(mode) = kit::segmented(
                ui,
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
            ) {
                transform.relative = mode;
                changed = true;
            }
        });
    }
    let range = |ui: &mut Ui, name: &str, low: &mut f32, high: &mut f32, hint: &str| {
        let mut changed = false;
        ui.horizontal(|ui| {
            ui.add_sized(
                [70.0, 18.0],
                Label::new(RichText::new(name).color(theme::INK_SOFT)),
            )
            .on_hover_text(hint);
            let mut lo = *low * 100.0;
            let mut hi = *high * 100.0;
            changed |= ui
                .add(
                    Slider::new(&mut lo, 0.0..=100.0)
                        .suffix(" %")
                        .fixed_decimals(0),
                )
                .changed();
            changed |= ui
                .add(
                    Slider::new(&mut hi, 0.0..=100.0)
                        .suffix(" %")
                        .fixed_decimals(0),
                )
                .changed();
            if changed {
                *low = lo / 100.0;
                *high = hi / 100.0;
            }
        });
        changed
    };
    if fields.input && !relative {
        changed |= range(
            ui,
            "Input",
            &mut transform.input_min,
            &mut transform.input_max,
            "The part of what the hardware sends that is used",
        );
    }
    if fields.output {
        changed |= range(
            ui,
            "Output",
            &mut transform.output_min,
            &mut transform.output_max,
            "The part of what it drives it moves through",
        );
    }
    changed
}

/// What a control can drive, as a menu.
fn target_menu(
    ui: &mut Ui,
    catalog: &TargetCatalog,
    kind: ControlKind,
    mut pick: impl FnMut(ControlTarget),
) {
    kit::menu_spacing(ui);
    let mut chosen = None;
    ui.menu_button("Chains", |ui| {
        kit::menu_spacing(ui);
        for (chain, name) in &catalog.chains {
            ui.menu_button(name, |ui| {
                kit::menu_spacing(ui);
                for (label, target) in [
                    (
                        "Input gain",
                        ControlTarget::ChainInputGain { chain: *chain },
                    ),
                    (
                        "Output gain",
                        ControlTarget::ChainOutputGain { chain: *chain },
                    ),
                    ("Mute", ControlTarget::ChainMute { chain: *chain }),
                    ("Bypass", ControlTarget::ChainBypass { chain: *chain }),
                    ("MIDI mute", ControlTarget::ChainMidiMute { chain: *chain }),
                ] {
                    if ui.button(label).clicked() {
                        chosen = Some(target);
                        ui.close();
                    }
                }
            });
        }
    });
    ui.menu_button("Plugins", |ui| {
        kit::menu_spacing(ui);
        for PluginTargets { slot, name, params } in &catalog.plugins {
            ui.menu_button(name, |ui| {
                kit::menu_spacing(ui);
                for (label, target) in [
                    ("Bypass", ControlTarget::SlotBypass { slot: *slot }),
                    ("Processing on/off", ControlTarget::SlotOff { slot: *slot }),
                    ("Mute", ControlTarget::SlotMute { slot: *slot }),
                    ("MIDI mute", ControlTarget::SlotMidiMute { slot: *slot }),
                ] {
                    if ui.button(label).clicked() {
                        chosen = Some(target);
                        ui.close();
                    }
                }
                ui.menu_button("Parameters", |ui| {
                    kit::menu_spacing(ui);
                    if params.is_empty() {
                        ui.label(kit::hint("Missing, or still being asked"));
                    }
                    ScrollArea::vertical().max_height(420.0).show(ui, |ui| {
                        for (param, label) in params {
                            if ui.button(label).clicked() {
                                chosen = Some(ControlTarget::Param {
                                    slot: *slot,
                                    param: *param,
                                });
                                ui.close();
                            }
                        }
                    });
                });
            });
        }
    });
    ui.menu_button("Snapshots", |ui| {
        kit::menu_spacing(ui);
        for (label, target) in [
            ("Next snapshot", ControlTarget::NextSnapshot),
            ("Previous snapshot", ControlTarget::PreviousSnapshot),
            ("Update the last recalled", ControlTarget::UpdateSnapshot),
        ] {
            if ui.button(label).clicked() {
                chosen = Some(target);
                ui.close();
            }
        }
        ui.separator();
        for (snapshot, name) in &catalog.snapshots {
            if ui.button(format!("Recall {name}")).clicked() {
                chosen = Some(ControlTarget::RecallSnapshot {
                    snapshot: *snapshot,
                });
                ui.close();
            }
        }
    });
    ui.menu_button("Cues and show", |ui| {
        kit::menu_spacing(ui);
        for (label, target) in [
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
        ] {
            if ui.button(label).clicked() {
                chosen = Some(target);
                ui.close();
            }
        }
    });
    if kind == ControlKind::Button {
        ui.label(kit::hint(
            "A button switches a switch, and fires an action.",
        ));
    }
    if let Some(target) = chosen {
        pick(target);
    }
}
