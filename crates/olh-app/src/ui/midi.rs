//! The MIDI routing window: which MIDI reaches which plugin, and what is
//! let through and changed on the way.
//!
//! Routes are listed on the left, each with a light that flickers when MIDI
//! gets through; the one chosen is edited on the right. Every change is
//! applied as it is made.

use eframe::egui::{self, Align, Button, Label, Layout, RichText, ScrollArea, Sense, Ui, Window};
use olh_core::midi_route::{
    note_name, parse_note, Channels, Controllers, MessageKind, MidiDest, MidiRoute, MidiSource,
    ValueRange, MAX_TRANSPOSE,
};
use olh_core::session::MidiRouteId;
use olh_core::{ControlTarget, SlotId};

use super::kit::{self, Icon, Kind, Led, Pill, Tone};
use super::{theme, windows, Action, SlotView, UiState};

/// What the window needs to know about a route.
pub struct RouteView {
    pub route: MidiRoute,
    /// Where it takes MIDI from: an input, every input, or a plugin's name.
    pub from: String,
    /// Where it sends MIDI: the plugin's name or the output's, and the
    /// plugin's chain or *MIDI output*.
    pub to: String,
    pub place: String,
    /// Why it cannot play now, if it cannot: its plugin is not loaded, or
    /// its output is not connected.
    pub resting: Option<String>,
    /// Its plugin, or that plugin's chain, is MIDI muted.
    pub muted: bool,
    /// MIDI got through a moment ago.
    pub active: bool,
}

/// A plugin a route can play.
pub struct MidiTarget {
    pub slot: SlotId,
    pub plugin: String,
    pub chain: String,
}

/// The end of a key zone being learned from the next key played.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyEnd {
    Lowest,
    Highest,
}

/// Everything the window shows.
pub struct MidiInfo<'a> {
    pub routes: &'a [RouteView],
    pub targets: &'a [MidiTarget],
    /// The MIDI inputs connected now.
    pub ports: &'a [String],
    /// The MIDI outputs connected now.
    pub outputs: &'a [String],
    /// Plugins that send MIDI out, which a route can take MIDI from.
    pub sources: &'a [MidiTarget],
    /// Names given to MIDI devices, by port name.
    pub labels: &'a std::collections::BTreeMap<String, String>,
}

/// A MIDI port as the lists show it: its name, and the port's own when it
/// was given another.
pub fn port_text(labels: &std::collections::BTreeMap<String, String>, port: &str) -> String {
    match labels.get(port) {
        Some(label) => format!("{label} · {port}"),
        None => port.to_string(),
    }
}

/// `Keys → Piano`
pub fn route_title(from: &str, to: &str) -> String {
    format!("{from} → {to}")
}

/// What a route holds back and changes, in a few words.
pub fn route_summary(route: &MidiRoute) -> String {
    let mut words = route.filter.describe();
    words.extend(route.transform.describe());
    if words.is_empty() {
        "Everything, unchanged".to_string()
    } else {
        let mut text = words.join(" · ");
        if let Some(first) = text.get(..1) {
            let upper = first.to_uppercase();
            text.replace_range(..1, &upper);
        }
        text
    }
}

/// `+12`, `−12`, `0`: a transposition in semitones.
pub fn transpose_text(semitones: i32) -> String {
    match semitones {
        0 => "0".to_string(),
        n if n > 0 => format!("+{n}"),
        n => format!("−{}", -n),
    }
}

fn parse_number(text: &str) -> Option<i32> {
    text.replace('−', "-").replace('+', "").trim().parse().ok()
}

pub fn midi_routing_window(
    ctx: &egui::Context,
    info: &MidiInfo<'_>,
    state: &mut UiState,
    actions: &mut Vec<Action>,
) {
    if !state.show_midi_routing {
        return;
    }
    // A route that is gone is no longer chosen, and nothing is learned for it.
    let exists = |id: MidiRouteId| info.routes.iter().any(|r| r.route.id == id);
    if state.selected_midi_route.is_some_and(|id| !exists(id)) {
        state.selected_midi_route = None;
    }
    if state.key_learn.is_some_and(|(id, _)| !exists(id)) {
        state.key_learn = None;
    }
    if state.selected_midi_route.is_none() {
        state.selected_midi_route = info.routes.first().map(|r| r.route.id);
    }

    let mut open = state.show_midi_routing;
    Window::new("MIDI routing")
        .open(&mut open)
        .collapsible(false)
        .default_pos([280.0, 90.0])
        .default_size([780.0, 600.0])
        .show(ctx, |ui| {
            ui.horizontal(|ui| {
                if let Some(devices) = kit::segmented(
                    ui,
                    state.midi_devices_view,
                    &[
                        (false, "Routes", "Which MIDI goes where"),
                        (
                            true,
                            "Devices",
                            "Name MIDI devices; replace one that is missing",
                        ),
                    ],
                ) {
                    state.midi_devices_view = devices;
                }
                // The notice takes what the switch and Stop all notes leave.
                const STOP_WIDTH: f32 = 140.0;
                let notice_width = (ui.available_width() - STOP_WIDTH - theme::GAP).max(120.0);
                ui.allocate_ui_with_layout(
                    egui::vec2(notice_width, theme::TOUCH),
                    Layout::top_down(Align::Min),
                    |ui| {
                        ui.set_max_width(notice_width);
                        windows::midi_inputs_notice(ui, info.ports);
                    },
                );
                if Pill::new("Stop all notes")
                    .min_width(STOP_WIDTH)
                    .show(ui)
                    .on_hover_text(
                        "Stop every note the routes are playing and lift the sustain pedal on \
                         every plugin they play",
                    )
                    .clicked()
                {
                    actions.push(Action::StopAllNotes);
                }
            });
            ui.add_space(theme::GAP);

            if state.midi_devices_view {
                ScrollArea::vertical()
                    .id_salt("midi-devices")
                    .auto_shrink([false, false])
                    .show(ui, |ui| devices_view(ui, info, state, actions));
                return;
            }
            let height = ui.available_height();
            ui.horizontal_top(|ui| {
                ui.allocate_ui_with_layout(
                    egui::vec2(LIST_WIDTH, height),
                    Layout::top_down(Align::Min),
                    |ui| route_list(ui, info, state, actions),
                );
                ui.separator();
                ui.vertical(|ui| {
                    let chosen = state
                        .selected_midi_route
                        .and_then(|id| info.routes.iter().position(|r| r.route.id == id));
                    match chosen {
                        Some(index) => {
                            ScrollArea::vertical()
                                .id_salt("midi-route-editor")
                                .auto_shrink([false, false])
                                .show(ui, |ui| editor(ui, info, index, state, actions));
                        }
                        None if info.routes.is_empty() => kit::empty_state(
                            ui,
                            "No MIDI routes yet",
                            "A route plays an instrument from a keyboard, or sends a \
                             controller to a plugin. Add one on the left.",
                        ),
                        None => kit::empty_state(
                            ui,
                            "Choose a route",
                            "Choose a route on the left to change what it lets through.",
                        ),
                    }
                });
            });
        });
    state.show_midi_routing = open;
    if !open {
        state.key_learn = None;
    }
}

const LIST_WIDTH: f32 = 280.0;

fn route_list(ui: &mut Ui, info: &MidiInfo<'_>, state: &mut UiState, actions: &mut Vec<Action>) {
    ui.label(kit::caption(match info.routes.len() {
        0 => "Routes".to_string(),
        n => format!("Routes · {n}"),
    }));
    ui.add_space(2.0);
    let add = Pill::new("Add route")
        .enabled(!info.targets.is_empty() || !info.outputs.is_empty())
        .show(ui)
        .on_disabled_hover_text(
            "Add an instrument, or a plugin that takes MIDI, to a chain first, or connect a \
             MIDI output: a route plays one of those",
        );
    kit::menu(&add, |ui| {
        if !info.targets.is_empty() {
            ui.label(kit::caption("Play from all MIDI inputs"));
        }
        for target in info.targets {
            if ui
                .button(format!("{} · {}", target.plugin, target.chain))
                .clicked()
            {
                let to = MidiDest::Plugin { slot: target.slot };
                actions.push(Action::AddMidiRoute(MidiSource::AllInputs, to));
                ui.close();
            }
        }
        if !info.outputs.is_empty() {
            ui.label(kit::caption("Send all MIDI inputs to an output"));
        }
        for name in info.outputs {
            if ui.button(port_text(info.labels, name)).clicked() {
                let to = MidiDest::Port { name: name.clone() };
                actions.push(Action::AddMidiRoute(MidiSource::AllInputs, to));
                ui.close();
            }
        }
    });
    ui.add_space(theme::GAP);
    ScrollArea::vertical()
        .id_salt("midi-routes")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 4.0;
            for view in info.routes {
                let selected = state.selected_midi_route == Some(view.route.id);
                let quiet = !view.route.enabled || view.resting.is_some();
                let title = route_title(&view.from, &view.to);
                let frame = kit::row_frame(selected, quiet).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.set_min_height(theme::ROW_HEIGHT);
                    ui.spacing_mut().item_spacing.y = 0.0;
                    kit::text_row(ui, |ui| {
                        let light = if view.active && view.route.enabled && view.resting.is_none() {
                            Led::On
                        } else {
                            Led::Off
                        };
                        kit::led(ui, light);
                        let text = if selected {
                            kit::strong(&title)
                        } else {
                            RichText::new(&title).color(theme::INK_BODY)
                        };
                        ui.add(Label::new(text).truncate().selectable(false));
                    });
                    let word = if let Some(why) = &view.resting {
                        why.clone()
                    } else if !view.route.enabled {
                        "Off".to_string()
                    } else if view.muted {
                        format!("{} is MIDI muted", view.to)
                    } else {
                        route_summary(&view.route)
                    };
                    ui.add(Label::new(kit::hint(word)).truncate().selectable(false));
                });
                let row = frame.response.interact(Sense::click());
                row.widget_info(|| {
                    egui::WidgetInfo::selected(egui::Role::Button, true, selected, &title)
                });
                if row.clicked() {
                    state.selected_midi_route = Some(view.route.id);
                    state.controllers_draft = None;
                }
                if row.has_focus() {
                    kit::focus_ring(ui, &row, theme::RADIUS_ROW as f32);
                }
            }
        });
}

fn editor(
    ui: &mut Ui,
    info: &MidiInfo<'_>,
    index: usize,
    state: &mut UiState,
    actions: &mut Vec<Action>,
) {
    let view = &info.routes[index];
    let id = view.route.id;
    let mut route = view.route.clone();

    // The route's name, whether it is on, and its menu.
    ui.allocate_ui_with_layout(
        egui::vec2(ui.available_width(), theme::TOUCH),
        Layout::right_to_left(Align::Center),
        |ui| {
            let more = kit::icon_button(ui, Icon::More, "Route actions");
            kit::menu(&more, |ui| {
                if ui.add_enabled(index > 0, Button::new("Move up")).clicked() {
                    actions.push(Action::MoveMidiRoute(id, index - 1));
                    ui.close();
                }
                if ui
                    .add_enabled(index + 1 < info.routes.len(), Button::new("Move down"))
                    .clicked()
                {
                    actions.push(Action::MoveMidiRoute(id, index + 1));
                    ui.close();
                }
                ui.separator();
                if ui.button("Remove route…").clicked() {
                    actions.push(Action::RemoveMidiRoute(id));
                    ui.close();
                }
            });
            kit::check(ui, &mut route.enabled, "On").on_hover_text(
                "Switched off, the route lets nothing through and keeps its settings; \
                 notes it was playing stop",
            );
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                ui.add(Label::new(kit::heading(route_title(&view.from, &view.to))).truncate());
            });
        },
    );
    if let Some(why) = &view.resting {
        kit::notice(ui, Tone::Caution, |ui| {
            kit::text_row(ui, |ui| {
                kit::led(ui, Led::Caution);
                ui.label(kit::strong(why));
            });
            ui.label(
                RichText::new("The route plays again as soon as it can.").color(theme::INK_SOFT),
            );
        });
        ui.add_space(theme::GAP);
    }

    kit::section(ui, "From", |ui| {
        source_picker(ui, &mut route, &view.from, info);
    });
    kit::section(ui, "To", |ui| {
        let label = format!("{} · {}", view.to, view.place);
        let pick = Pill::new(&label).show(ui);
        kit::menu(&pick, |ui| {
            if !info.targets.is_empty() {
                ui.label(kit::caption("Plugins"));
            }
            for target in info.targets {
                let here = route.to.slot() == Some(target.slot);
                if ui
                    .add(Button::selectable(
                        here,
                        format!("{} · {}", target.plugin, target.chain),
                    ))
                    .clicked()
                {
                    route.to = MidiDest::Plugin { slot: target.slot };
                    ui.close();
                }
            }
            // The outputs connected, and this route's if it is not.
            let mut outputs: Vec<String> = info.outputs.to_vec();
            if let Some(name) = route.to.port() {
                if !outputs.iter().any(|o| o == name) {
                    outputs.push(name.to_string());
                }
            }
            if !outputs.is_empty() {
                ui.label(kit::caption("MIDI outputs"));
            }
            for name in outputs {
                let here = route.to.port() == Some(name.as_str());
                let text = if info.outputs.contains(&name) {
                    port_text(info.labels, &name)
                } else {
                    format!("{} · not connected", port_text(info.labels, &name))
                };
                if ui.add(Button::selectable(here, text)).clicked() {
                    route.to = MidiDest::Port { name };
                    ui.close();
                }
            }
        });
    });

    kit::section(ui, "Lets through", |ui| {
        filter_editor(ui, &mut route, state, actions);
    });
    kit::section(ui, "Changes", |ui| {
        transform_editor(ui, &mut route);
    });

    if route != view.route {
        actions.push(Action::UpdateMidiRoute(route));
    }
}

fn source_picker(ui: &mut Ui, route: &mut MidiRoute, label: &str, info: &MidiInfo<'_>) {
    let ports = info.ports;
    let connected = match &route.from {
        MidiSource::Port { name } => ports.contains(name),
        _ => true,
    };
    let mut pick = Pill::new(label);
    if !connected {
        pick = pick.detail("Not connected");
    }
    let pick = pick.show(ui);
    kit::menu(&pick, |ui| {
        let all = route.from == MidiSource::AllInputs;
        if ui.add(Button::selectable(all, "All MIDI inputs")).clicked() {
            route.from = MidiSource::AllInputs;
            ui.close();
        }
        let mut names: Vec<String> = ports.to_vec();
        if let MidiSource::Port { name } = &route.from {
            if !connected {
                names.push(name.clone());
            }
        }
        for name in &names {
            let here = matches!(&route.from, MidiSource::Port { name: n } if n == name);
            let text = if ports.contains(name) {
                port_text(info.labels, name)
            } else {
                format!("{} · not connected", port_text(info.labels, name))
            };
            if ui.add(Button::selectable(here, text)).clicked() {
                route.from = MidiSource::Port { name: name.clone() };
                ui.close();
            }
        }
        if !info.sources.is_empty() {
            ui.label(kit::caption("Plugins that send MIDI"));
        }
        for source in info.sources {
            // Not the plugin the route plays: MIDI never comes back.
            if route.to.slot() == Some(source.slot) {
                continue;
            }
            let here = route.from.slot() == Some(source.slot);
            if ui
                .add(Button::selectable(
                    here,
                    format!("{} · {}", source.plugin, source.chain),
                ))
                .on_hover_text("What it sends arrives one block later")
                .clicked()
            {
                route.from = MidiSource::Plugin { slot: source.slot };
                ui.close();
            }
        }
    });
    if !connected {
        ui.add(
            Label::new(kit::hint(
                "It plays as soon as this input is plugged in again; or choose another.",
            ))
            .wrap(),
        );
    }
}

fn filter_editor(
    ui: &mut Ui,
    route: &mut MidiRoute,
    state: &mut UiState,
    actions: &mut Vec<Action>,
) {
    let id = route.id;
    let filter = &mut route.filter;

    ui.label(kit::caption("Channels"));
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = egui::vec2(0.0, 0.0);
        let all = filter.channels.is_all();
        if kit::toggle_chip(ui, all, "All", "Every channel").clicked() {
            filter.channels = Channels::ALL;
        }
        for channel in 0..16_u8 {
            let on = !all && filter.channels.contains(channel);
            let label = (channel + 1).to_string();
            let spoken = format!("Channel {}", channel + 1);
            if kit::toggle_chip(ui, on, &label, &spoken).clicked() {
                filter.channels = if all {
                    // From every channel, a press picks just that one.
                    Channels::only(channel)
                } else {
                    let mut set = filter.channels;
                    set.set(channel, !on);
                    // None left is every channel again.
                    if set.is_empty() {
                        Channels::ALL
                    } else {
                        set
                    }
                };
            }
        }
    });
    ui.add_space(theme::GAP);

    ui.label(kit::caption("Messages"));
    ui.horizontal_wrapped(|ui| {
        for kind in MessageKind::ALL {
            let mut on = filter.kinds.contains(kind);
            if kit::check(ui, &mut on, kind.label()).changed() {
                filter.kinds.set(kind, on);
            }
        }
    });
    if filter.kinds.iter().next().is_none() {
        kit::notice(ui, Tone::Caution, |ui| {
            kit::text_row(ui, |ui| {
                kit::led(ui, Led::Caution);
                ui.label(kit::strong("This route lets nothing through"));
            });
        });
    }
    ui.add_space(theme::GAP);

    ui.label(kit::caption("Keys"));
    ui.label(kit::hint(
        "A key zone: a range of the keyboard, for a split. Middle C is C3.",
    ));
    for end in [KeyEnd::Lowest, KeyEnd::Highest] {
        ui.horizontal(|ui| {
            field_label(
                ui,
                match end {
                    KeyEnd::Lowest => "Lowest",
                    KeyEnd::Highest => "Highest",
                },
            );
            let (mut low, mut high) = (filter.notes.low as i32, filter.notes.high as i32);
            let value = match end {
                KeyEnd::Lowest => &mut low,
                KeyEnd::Highest => &mut high,
            };
            let spoken = match end {
                KeyEnd::Lowest => "the lowest key",
                KeyEnd::Highest => "the highest key",
            };
            if kit::stepper(
                ui,
                value,
                0..=127,
                spoken,
                |n| note_name(n as u8),
                |typed| parse_note(typed).map(i32::from),
            ) {
                filter.notes = ordered(low, high, end);
            }
            let learning = state.key_learn == Some((id, end));
            let learn = Pill::new(if learning { "Play a key…" } else { "Learn" })
                .kind(if learning { Kind::Caution } else { Kind::Glass })
                .show(ui)
                .on_hover_text("Set it from the next key played on any MIDI input");
            if learn.clicked() {
                actions.push(Action::LearnKey(if learning {
                    None
                } else {
                    Some((id, end))
                }));
            }
        });
    }
    ui.add_space(theme::GAP);

    ui.label(kit::caption("Velocities"));
    ui.label(kit::hint(
        "How hard a key is struck: a range of them makes a layer.",
    ));
    let (low, high) = (filter.velocities.low as i32, filter.velocities.high as i32);
    if let Some(range) = range_editor(ui, low, high, 1..=127, ("Softest", "Hardest")) {
        filter.velocities = range;
    }
    ui.add_space(theme::GAP);

    ui.label(kit::caption("Controllers"));
    let canonical = if filter.controllers.is_all() {
        String::new()
    } else {
        filter.controllers.to_text()
    };
    let mut text = match &state.controllers_draft {
        Some((draft_id, text)) if *draft_id == id => text.clone(),
        _ => canonical.clone(),
    };
    let field =
        ui.add(kit::text_field(&mut text, "Every controller").desired_width(ui.available_width()));
    let problem = if text.trim().is_empty() {
        None
    } else {
        Controllers::parse(&text).err()
    };
    if field.changed() {
        if text.trim().is_empty() {
            filter.controllers = Controllers::ALL;
        } else if let Ok(set) = Controllers::parse(&text) {
            filter.controllers = set;
        }
        state.controllers_draft = Some((id, text));
    } else if !field.has_focus() {
        // What was typed is tidied once the field is left.
        state.controllers_draft = None;
    }
    match problem {
        Some(problem) => {
            kit::text_row(ui, |ui| {
                kit::led(ui, Led::Alert);
                ui.label(problem);
            });
        }
        None => {
            ui.label(kit::hint(
                "Numbers, and ranges such as 64-67. Empty lets every controller through.",
            ));
        }
    }
}

/// Width of the words before a control in the editor, so the controls of
/// a section line up.
const LABEL_WIDTH: f32 = 128.0;

/// The words before a control: left-aligned, as tall as the control.
fn field_label(ui: &mut Ui, text: impl Into<String>) {
    let text = text.into();
    ui.allocate_ui_with_layout(
        egui::vec2(LABEL_WIDTH, theme::TOUCH),
        Layout::left_to_right(Align::Center),
        |ui| {
            ui.set_min_width(LABEL_WIDTH);
            ui.add(Label::new(text).truncate());
        },
    );
}

/// A key zone or a range with `end` just changed: the other end follows,
/// so the lowest is never above the highest.
fn ordered(low: i32, high: i32, end: KeyEnd) -> ValueRange {
    let (low, high) = match end {
        KeyEnd::Lowest => (low, high.max(low)),
        KeyEnd::Highest => (low.min(high), high),
    };
    ValueRange::new(low as u8, high as u8)
}

/// Two steppers for the ends of a range, the lower one never above the
/// higher. Returns the new range when either moved.
fn range_editor(
    ui: &mut Ui,
    low: i32,
    high: i32,
    range: std::ops::RangeInclusive<i32>,
    names: (&str, &str),
) -> Option<ValueRange> {
    let mut changed = None;
    for end in [KeyEnd::Lowest, KeyEnd::Highest] {
        ui.horizontal(|ui| {
            let name = match end {
                KeyEnd::Lowest => names.0,
                KeyEnd::Highest => names.1,
            };
            field_label(ui, name);
            let (mut l, mut h) = (low, high);
            let value = match end {
                KeyEnd::Lowest => &mut l,
                KeyEnd::Highest => &mut h,
            };
            if kit::stepper(
                ui,
                value,
                range.clone(),
                &name.to_lowercase(),
                |n| n.to_string(),
                parse_number,
            ) {
                changed = Some(ordered(l, h, end));
            }
        });
    }
    changed
}

fn transform_editor(ui: &mut Ui, route: &mut MidiRoute) {
    let t = &mut route.transform;

    ui.horizontal(|ui| {
        field_label(ui, "Transpose");
        let mut semitones = t.transpose as i32;
        let max = MAX_TRANSPOSE as i32;
        if kit::stepper(
            ui,
            &mut semitones,
            -max..=max,
            "the transposition",
            transpose_text,
            parse_number,
        ) {
            t.transpose = semitones as i8;
        }
        ui.label(kit::hint("semitones"));
    });
    ui.add_space(theme::GAP);

    ui.label(kit::caption("Velocity"));
    ui.label(kit::hint(
        "Velocities from softest to hardest are spread across this range; the same \
         figure twice plays every note at that velocity.",
    ));
    for (name, value) in [
        ("Softest", &mut t.velocities.low),
        ("Hardest", &mut t.velocities.high),
    ] {
        ui.horizontal(|ui| {
            field_label(ui, format!("{name} becomes"));
            let mut v = *value as i32;
            if kit::stepper(
                ui,
                &mut v,
                1..=127,
                &format!("what the {} velocity becomes", name.to_lowercase()),
                |n| n.to_string(),
                parse_number,
            ) {
                *value = v as u8;
            }
        });
    }
    ui.add_space(theme::GAP);

    ui.label(kit::caption("Controller values"));
    ui.label(kit::hint(
        "Controller values 0 to 127 are spread across this range, and turned upside down \
         if the first is the larger.",
    ));
    for (name, value) in [
        ("0", &mut t.controller_values.low),
        ("127", &mut t.controller_values.high),
    ] {
        ui.horizontal(|ui| {
            field_label(ui, format!("{name} becomes"));
            let mut v = *value as i32;
            if kit::stepper(
                ui,
                &mut v,
                0..=127,
                &format!("what controller value {name} becomes"),
                |n| n.to_string(),
                parse_number,
            ) {
                *value = v as u8;
            }
        });
    }
    if Pill::new("Turn upside down")
        .kind(Kind::Ghost)
        .show(ui)
        .on_hover_text("Swap the two: a pedal pressed down sends what it sent let up")
        .clicked()
    {
        std::mem::swap(&mut t.controller_values.low, &mut t.controller_values.high);
    }
    ui.add_space(theme::GAP);

    ui.horizontal(|ui| {
        let mut renumber = t.controller.is_some();
        if kit::check(ui, &mut renumber, "Send controllers as")
            .on_hover_text("Every controller let through is sent as this one (not 120–127)")
            .changed()
        {
            t.controller = renumber.then_some(1);
        }
        if let Some(controller) = t.controller.as_mut() {
            let mut n = *controller as i32;
            if kit::stepper(
                ui,
                &mut n,
                0..=119,
                "the controller sent",
                |n| n.to_string(),
                parse_number,
            ) {
                *controller = n as u8;
            }
        }
    });
    ui.add_space(theme::GAP);

    ui.horizontal(|ui| {
        field_label(ui, "Channel");
        let label = match t.channel {
            None => "Same as it came in".to_string(),
            Some(channel) => format!("Channel {}", channel + 1),
        };
        let pick = Pill::new(&label).show(ui);
        kit::menu(&pick, |ui| {
            if ui
                .add(Button::selectable(
                    t.channel.is_none(),
                    "Same as it came in",
                ))
                .clicked()
            {
                t.channel = None;
                ui.close();
            }
            for channel in 0..16_u8 {
                if ui
                    .add(Button::selectable(
                        t.channel == Some(channel),
                        format!("Channel {}", channel + 1),
                    ))
                    .clicked()
                {
                    t.channel = Some(channel);
                    ui.close();
                }
            }
        });
    });
}

/// The MIDI devices: the ones connected and the ones routes use, inputs
/// and outputs, each with the name it goes by. A device routes use that is
/// not connected can hand its routes to one that is.
fn devices_view(ui: &mut Ui, info: &MidiInfo<'_>, state: &mut UiState, actions: &mut Vec<Action>) {
    for (title, connected, used) in [
        (
            "Inputs",
            info.ports,
            info.routes
                .iter()
                .filter_map(|r| match &r.route.from {
                    MidiSource::Port { name } => Some(name.clone()),
                    _ => None,
                })
                .collect::<Vec<_>>(),
        ),
        (
            "Outputs",
            info.outputs,
            info.routes
                .iter()
                .filter_map(|r| r.route.to.port().map(str::to_string))
                .collect::<Vec<_>>(),
        ),
    ] {
        let mut devices: Vec<String> = connected.to_vec();
        for name in &used {
            if !devices.contains(name) {
                devices.push(name.clone());
            }
        }
        kit::section(ui, title, |ui| {
            if devices.is_empty() {
                kit::empty_state(
                    ui,
                    match title {
                        "Inputs" => "No MIDI inputs",
                        _ => "No MIDI outputs",
                    },
                    "A device is listed as soon as it is plugged in.",
                );
                return;
            }
            ui.spacing_mut().item_spacing.y = 4.0;
            for name in &devices {
                let is_connected = connected.contains(name);
                let routes = used.iter().filter(|u| *u == name).count();
                device_row(
                    ui,
                    name,
                    is_connected,
                    routes,
                    connected,
                    info,
                    state,
                    actions,
                );
            }
        });
    }
    ui.label(kit::hint(
        "A name of your own makes routes easier to read, and stays with the session. \
         When a device is missing, hand its routes to the one that replaces it.",
    ));
}

#[allow(clippy::too_many_arguments)]
fn device_row(
    ui: &mut Ui,
    name: &str,
    is_connected: bool,
    routes: usize,
    connected: &[String],
    info: &MidiInfo<'_>,
    state: &mut UiState,
    actions: &mut Vec<Action>,
) {
    ui.horizontal(|ui| {
        ui.set_min_height(theme::ROW_HEIGHT);
        kit::led(ui, if is_connected { Led::On } else { Led::Off });
        ui.allocate_ui_with_layout(
            egui::vec2(220.0, theme::TOUCH),
            Layout::top_down(Align::Min),
            |ui| {
                ui.set_min_width(220.0);
                ui.add(Label::new(kit::strong(name)).truncate());
                let word = match (is_connected, routes) {
                    (true, 0) => "Connected".to_string(),
                    (true, 1) => "Connected · 1 route".to_string(),
                    (true, n) => format!("Connected · {n} routes"),
                    (false, 1) => "Not connected · 1 route".to_string(),
                    (false, n) => format!("Not connected · {n} routes"),
                };
                ui.label(kit::hint(word));
            },
        );
        let current = info.labels.get(name).cloned().unwrap_or_default();
        let mut text = match &state.label_draft {
            Some((device, text)) if device == name => text.clone(),
            _ => current,
        };
        let field = ui.add(kit::text_field(&mut text, "Name it").desired_width(180.0));
        if field.changed() {
            actions.push(Action::SetMidiPortLabel(name.to_string(), text.clone()));
            state.label_draft = Some((name.to_string(), text));
        } else if !field.has_focus() && state.label_draft.as_ref().is_some_and(|(d, _)| d == name) {
            state.label_draft = None;
        }
        if !is_connected && routes > 0 {
            let others: Vec<&String> = connected.iter().filter(|c| *c != name).collect();
            let pick = Pill::new("Move its routes to…")
                .enabled(!others.is_empty())
                .show(ui)
                .on_disabled_hover_text("Connect the device that replaces it first");
            kit::menu(&pick, |ui| {
                for other in others {
                    if ui.button(port_text(info.labels, other)).clicked() {
                        actions.push(Action::MoveMidiPort(name.to_string(), other.clone()));
                        ui.close();
                    }
                }
            });
        }
    });
}

/// What a plugin's menu offers for MIDI: the routing window, or a first
/// route to it, and its MIDI mute.
pub fn plugin_midi_menu(ui: &mut Ui, view: &SlotView, actions: &mut Vec<Action>) {
    let (slot, routes) = (view.id, view.midi_routes);
    let label = if routes == 0 {
        "Play from all MIDI inputs"
    } else {
        "MIDI routing…"
    };
    let hint = if routes == 0 {
        "Route every MIDI input to this plugin; change what it lets through in Setup → \
         MIDI routing"
    } else {
        "What MIDI reaches this plugin, and what is changed on the way"
    };
    if ui.button(label).on_hover_text(hint).clicked() {
        actions.push(Action::ShowMidiRouting(Some(slot)));
        ui.close();
    }
    let mut muted = view.midi_mute;
    let chain_muted = view.midi_muted && !view.midi_mute;
    if ui
        .add_enabled_ui(!chain_muted, |ui| kit::check(ui, &mut muted, "MIDI mute"))
        .inner
        .on_hover_text(
            "MIDI routes start no new notes on it; notes already sounding ring on until \
             their keys are let go",
        )
        .on_disabled_hover_text("Its whole chain is MIDI muted")
        .changed()
    {
        actions.push(Action::SetSlotMidiMute(slot, muted));
    }
    if ui.button("MIDI learn: MIDI mute").clicked() {
        actions.push(Action::Learn(ControlTarget::SlotMidiMute { slot }));
        ui.close();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use olh_core::midi_route::MidiFilter;

    fn route() -> MidiRoute {
        MidiRoute::new(
            MidiRouteId(1),
            MidiSource::Port {
                name: "Keys".into(),
            },
            MidiDest::Plugin { slot: SlotId(2) },
        )
    }

    #[test]
    fn routes_are_named_and_summed_up_in_words() {
        let mut r = route();
        assert_eq!(route_title(r.from.label(), "Piano"), "Keys → Piano");
        assert_eq!(route_summary(&r), "Everything, unchanged");
        r.filter = MidiFilter {
            notes: ValueRange::new(0, 59),
            ..MidiFilter::default()
        };
        r.transform.transpose = -12;
        assert_eq!(route_summary(&r), "Keys C-2–B2 · transposed −12");
        r.from = MidiSource::AllInputs;
        assert_eq!(route_title(r.from.label(), "Pad"), "All MIDI inputs → Pad");
    }

    #[test]
    fn transpositions_read_with_their_sign() {
        assert_eq!(transpose_text(0), "0");
        assert_eq!(transpose_text(12), "+12");
        assert_eq!(transpose_text(-7), "−7");
        assert_eq!(parse_number("−7"), Some(-7));
        assert_eq!(parse_number("+12"), Some(12));
        assert_eq!(parse_number("x"), None);
    }

    #[test]
    fn the_ends_of_a_range_never_cross() {
        // Raising the lowest above the highest takes the highest with it.
        assert_eq!(ordered(70, 60, KeyEnd::Lowest), ValueRange::new(70, 70));
        // Lowering the highest below the lowest takes the lowest with it.
        assert_eq!(ordered(70, 60, KeyEnd::Highest), ValueRange::new(60, 60));
        assert_eq!(ordered(10, 20, KeyEnd::Lowest), ValueRange::new(10, 20));
    }
}
