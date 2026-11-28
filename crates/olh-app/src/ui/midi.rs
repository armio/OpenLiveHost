//! The MIDI routing window: which MIDI reaches which plugin, and what is
//! let through and changed on the way.
//!
//! Routes are listed on the left, each with a light that flickers when MIDI
//! gets through; the one chosen is edited on the right. Every change is
//! applied as it is made.

use std::collections::BTreeMap;
use std::rc::Rc;

use olh_core::midi_route::{
    note_name, parse_note, Channels, Controllers, MessageKind, MidiDest, MidiRoute, MidiSource,
    ValueRange, MAX_TRANSPOSE,
};
use olh_core::session::MidiRouteId;
use olh_core::SlotId;

use super::kit::{self, Glyph, Kind, Led, Pill, Tone};
use super::transport::{live_field, typed_stepper};
use super::{theme, windows, Action, UiState};

use gpui_kit::component::menu::{DropdownMenu, PopupMenu, PopupMenuItem};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    div, px, AnyElement, Div, ElementId, InteractiveElement, IntoElement, ParentElement,
    SharedString, StatefulInteractiveElement, Styled,
};

use crate::ui::act::Frame;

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

const LIST_WIDTH: f32 = 280.0;

/// Width of the words before a control in the editor, so the controls of
/// a section line up.
const LABEL_WIDTH: f32 = 128.0;

/// How tall the routes and the editor beside them are: each scrolls on
/// its own within it.
const BODY_HEIGHT: f32 = 560.0;

/// A key zone or a range with `end` just changed: the other end follows,
/// so the lowest is never above the highest.
fn ordered(low: i32, high: i32, end: KeyEnd) -> ValueRange {
    let (low, high) = match end {
        KeyEnd::Lowest => (low, high.max(low)),
        KeyEnd::Highest => (low.min(high), high),
    };
    ValueRange::new(low as u8, high as u8)
}

/// The channels a route lets through once channel `channel` (0-based) is
/// pressed, `on` before: from every channel a press picks just that one,
/// and none left is every channel again.
fn channels_pressed(channels: Channels, channel: u8, on: bool) -> Channels {
    if channels.is_all() {
        Channels::only(channel)
    } else {
        let mut set = channels;
        set.set(channel, !on);
        if set.is_empty() {
            Channels::ALL
        } else {
            set
        }
    }
}

/// The controllers a route lets through when `text` is typed for them:
/// every one when it is empty, and none changed while it cannot be read.
fn controllers_typed(current: Controllers, text: &str) -> Controllers {
    if text.trim().is_empty() {
        Controllers::ALL
    } else {
        Controllers::parse(text).unwrap_or(current)
    }
}

/// What a route's row says under its title.
fn route_word(view: &RouteView) -> String {
    if let Some(why) = &view.resting {
        why.clone()
    } else if !view.route.enabled {
        "Off".to_string()
    } else if view.muted {
        format!("{} is MIDI muted", view.to)
    } else {
        route_summary(&view.route)
    }
}

/// `Connected · 2 routes`: a device's state in the Devices view.
fn device_word(connected: bool, routes: usize) -> String {
    match (connected, routes) {
        (true, 0) => "Connected".to_string(),
        (true, 1) => "Connected · 1 route".to_string(),
        (true, n) => format!("Connected · {n} routes"),
        (false, 1) => "Not connected · 1 route".to_string(),
        (false, n) => format!("Not connected · {n} routes"),
    }
}

/// A handler that changes the route as `change` says, and applies it if
/// that changed anything.
fn edit(
    route: &MidiRoute,
    change: impl Fn(&mut MidiRoute) + 'static,
) -> impl Fn(&mut UiState, &mut Vec<Action>) + 'static {
    let route = route.clone();
    move |_, actions| {
        let mut changed = route.clone();
        change(&mut changed);
        if changed != route {
            actions.push(Action::UpdateMidiRoute(changed));
        }
    }
}

/// Like [`edit`], for a control that gives a value.
fn edit_with<T: 'static>(
    route: &MidiRoute,
    change: impl Fn(&mut MidiRoute, T) + 'static,
) -> impl Fn(&mut UiState, &mut Vec<Action>, T) + 'static {
    let route = route.clone();
    move |_, actions, value| {
        let mut changed = route.clone();
        change(&mut changed, value);
        if changed != route {
            actions.push(Action::UpdateMidiRoute(changed));
        }
    }
}

/// One line of quiet text, cut short when it does not fit.
fn hint_line(text: impl Into<SharedString>) -> Div {
    kit::hint(text)
        .min_w_0()
        .overflow_hidden()
        .whitespace_nowrap()
        .text_ellipsis()
}

/// The words before a control: left-aligned, the width of every other's.
fn field_label(text: impl Into<SharedString>) -> Div {
    div()
        .w(px(LABEL_WIDTH))
        .flex_none()
        .text_color(theme::INK_BODY)
        .child(kit::line(text))
}

/// The MIDI routing window, when open.
pub fn midi_routing_window(
    info: &MidiInfo<'_>,
    state: &mut UiState,
    f: &mut Frame,
) -> Option<(usize, AnyElement)> {
    if !state.show_midi_routing {
        return None;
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

    let header = kit::row()
        .gap(px(theme::GAP))
        .child(kit::segmented(
            "midi-view",
            state.midi_devices_view,
            &[
                (false, "Routes", "Which MIDI goes where"),
                (
                    true,
                    "Devices",
                    "Name MIDI devices; replace one that is missing",
                ),
            ],
            &f.act,
            |state, _, devices| state.midi_devices_view = devices,
        ))
        // The notice takes what the switch and Stop all notes leave.
        .child(
            div()
                .flex_1()
                .min_w(px(120.0))
                .child(windows::midi_inputs_notice(info.ports)),
        )
        .child(
            Pill::new("midi-stop-all", "Stop all notes")
                .min_width(140.0)
                .tooltip(
                    "Stop every note the routes are playing and lift the sustain pedal on every \
                     plugin they play",
                )
                .on_click(f.click(|| Action::StopAllNotes)),
        );

    let body = if state.midi_devices_view {
        div()
            .id("midi-devices")
            .h(px(BODY_HEIGHT))
            .overflow_y_scroll()
            .child(devices_view(info, state, f))
            .into_any_element()
    } else {
        let chosen = state
            .selected_midi_route
            .and_then(|id| info.routes.iter().position(|r| r.route.id == id));
        let right = match chosen {
            Some(index) => kit::column()
                .id("midi-route-editor")
                .size_full()
                .overflow_y_scroll()
                .child(editor(info, index, state, f))
                .into_any_element(),
            None if info.routes.is_empty() => kit::empty_state(
                "No MIDI routes yet",
                "A route plays an instrument from a keyboard, or sends a controller to a \
                 plugin. Add one on the left.",
            )
            .into_any_element(),
            None => kit::empty_state(
                "Choose a route",
                "Choose a route on the left to change what it lets through.",
            )
            .into_any_element(),
        };
        kit::row()
            .items_start()
            .h(px(BODY_HEIGHT))
            .child(
                div()
                    .w(px(LIST_WIDTH))
                    .flex_none()
                    .h_full()
                    .child(route_list(info, state, f)),
            )
            .child(
                div()
                    .w(px(1.0))
                    .h_full()
                    .mx(px(theme::PAD))
                    .bg(theme::HAIRLINE),
            )
            .child(div().flex_1().min_w_0().h_full().child(right))
            .into_any_element()
    };

    let content = kit::column()
        .w_full()
        .gap(px(theme::GAP))
        .child(header)
        .child(body);
    Some(
        kit::Panel::new("midi-routing", "MIDI routing")
            .width(812.0)
            .at(280.0, 90.0)
            .show(
                state,
                f.window,
                &f.act,
                |state| {
                    state.show_midi_routing = false;
                    state.key_learn = None;
                },
                content,
            ),
    )
}

fn route_list(info: &MidiInfo<'_>, state: &UiState, f: &mut Frame) -> Div {
    let can_add = !info.targets.is_empty() || !info.outputs.is_empty();
    let add = Pill::new("midi-add-route", "Add route").enabled(can_add);
    let add = if can_add {
        let targets: Rc<Vec<(SlotId, String)>> = Rc::new(
            info.targets
                .iter()
                .map(|t| (t.slot, format!("{} · {}", t.plugin, t.chain)))
                .collect(),
        );
        let outputs: Rc<Vec<(String, String)>> = Rc::new(
            info.outputs
                .iter()
                .map(|name| (name.clone(), port_text(info.labels, name)))
                .collect(),
        );
        let act = f.act.clone();
        add.dropdown_menu(move |mut menu, _, _| {
            if !targets.is_empty() {
                menu = menu.label("Play from all MIDI inputs");
            }
            for (slot, text) in targets.iter() {
                let to = MidiDest::Plugin { slot: *slot };
                menu = menu.item(PopupMenuItem::new(text.clone()).on_click(
                    act.click(move || Action::AddMidiRoute(MidiSource::AllInputs, to.clone())),
                ));
            }
            if !outputs.is_empty() {
                menu = menu.label("Send all MIDI inputs to an output");
            }
            for (name, text) in outputs.iter() {
                let to = MidiDest::Port { name: name.clone() };
                menu = menu.item(PopupMenuItem::new(text.clone()).on_click(
                    act.click(move || Action::AddMidiRoute(MidiSource::AllInputs, to.clone())),
                ));
            }
            menu
        })
        .into_any_element()
    } else {
        add.tooltip(
            "Add an instrument, or a plugin that takes MIDI, to a chain first, or connect a \
             MIDI output: a route plays one of those",
        )
        .into_any_element()
    };

    let rows = info.routes.iter().map(|view| {
        let id = view.route.id;
        let selected = state.selected_midi_route == Some(id);
        let quiet = !view.route.enabled || view.resting.is_some();
        let light = if view.active && view.route.enabled && view.resting.is_none() {
            Led::On
        } else {
            Led::Off
        };
        kit::row_frame(selected, quiet)
            .id(("midi-route", id.0))
            .flex_none()
            .flex_col()
            .items_start()
            .justify_center()
            .gap(px(2.0))
            .py(px(6.0))
            .cursor_pointer()
            .child(
                kit::text_row().w_full().child(kit::led(light)).child(
                    kit::line(route_title(&view.from, &view.to))
                        .text_color(if selected {
                            theme::INK
                        } else {
                            theme::INK_BODY
                        })
                        .font_weight(if selected {
                            theme::MEDIUM
                        } else {
                            theme::REGULAR
                        }),
                ),
            )
            .child(hint_line(route_word(view)).w_full())
            .on_click(f.click_with(move |state, _| {
                state.selected_midi_route = Some(id);
                state.controllers_draft = None;
            }))
    });

    kit::column()
        .size_full()
        .gap(px(4.0))
        .child(kit::caption(match info.routes.len() {
            0 => "Routes".to_string(),
            n => format!("Routes · {n}"),
        }))
        .child(kit::row().child(add))
        .child(
            kit::column()
                .id("midi-routes")
                .mt(px(theme::GAP - 4.0))
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .gap(px(4.0))
                .children(rows),
        )
}

fn editor(info: &MidiInfo<'_>, index: usize, state: &UiState, f: &mut Frame) -> Div {
    let view = &info.routes[index];
    let id = view.route.id;
    let route = &view.route;
    let count = info.routes.len();

    // The route's name, whether it is on, and its menu.
    let act = f.act.clone();
    let more =
        kit::IconButton::new("midi-route-more", Glyph::More, "Route actions").dropdown_menu(
            move |menu, _, _| {
                menu.item(PopupMenuItem::new("Move up").disabled(index == 0).on_click(
                    act.click(move || Action::MoveMidiRoute(id, index.saturating_sub(1))),
                ))
                .item(
                    PopupMenuItem::new("Move down")
                        .disabled(index + 1 >= count)
                        .on_click(act.click(move || Action::MoveMidiRoute(id, index + 1))),
                )
                .separator()
                .item(
                    PopupMenuItem::new("Remove route…")
                        .on_click(act.click(move || Action::RemoveMidiRoute(id))),
                )
            },
        );
    let title = kit::row()
        .gap(px(theme::TOUCH_GAP))
        .child(
            kit::heading(route_title(&view.from, &view.to))
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis(),
        )
        .child(
            kit::check(
                ("midi-route-on", id.0),
                route.enabled,
                "On",
                &f.act,
                edit_with(route, |r, on| r.enabled = on),
            )
            .tooltip(kit::tooltip_text(
                "Switched off, the route lets nothing through and keeps its settings; notes it \
                 was playing stop",
            )),
        )
        .child(more);

    let resting = view.resting.as_ref().map(|why| {
        kit::notice(
            Tone::Caution,
            kit::column()
                .gap(px(4.0))
                .child(
                    kit::text_row()
                        .child(kit::led(Led::Caution))
                        .child(kit::strong(why.clone())),
                )
                .child(kit::soft("The route plays again as soon as it can.")),
        )
    });

    kit::column()
        .w_full()
        .gap(px(theme::TOUCH_GAP))
        .pr(px(4.0))
        .child(title)
        .children(resting)
        .child(kit::section(
            "From",
            source_picker(route, &view.from, info, f),
        ))
        .child(kit::section("To", destination_picker(view, info, f)))
        .child(kit::section("Lets through", filter_editor(route, state, f)))
        .child(kit::section("Changes", transform_editor(route, f)))
}

fn source_picker(route: &MidiRoute, label: &str, info: &MidiInfo<'_>, f: &Frame) -> Div {
    let ports = info.ports;
    let connected = match &route.from {
        MidiSource::Port { name } => ports.contains(name),
        _ => true,
    };
    // The inputs connected, and this route's if it is not.
    let mut names: Vec<String> = ports.to_vec();
    if let MidiSource::Port { name } = &route.from {
        if !connected {
            names.push(name.clone());
        }
    }
    let inputs: Rc<Vec<(String, String)>> = Rc::new(
        names
            .iter()
            .map(|name| {
                let text = if ports.contains(name) {
                    port_text(info.labels, name)
                } else {
                    format!("{} · not connected", port_text(info.labels, name))
                };
                (name.clone(), text)
            })
            .collect(),
    );
    // Not the plugin the route plays: MIDI never comes back.
    let sources: Rc<Vec<(SlotId, String)>> = Rc::new(
        info.sources
            .iter()
            .filter(|s| route.to.slot() != Some(s.slot))
            .map(|s| (s.slot, format!("{} · {}", s.plugin, s.chain)))
            .collect(),
    );
    let any_sources = !info.sources.is_empty();
    let act = f.act.clone();
    let menu_route = route.clone();
    let mut pick = Pill::new("midi-route-from", label.to_string());
    if !connected {
        pick = pick.detail("Not connected");
    }
    let pick = pick.dropdown_menu(move |mut menu: PopupMenu, _, _| {
        let route = &menu_route;
        menu = menu.item(
            PopupMenuItem::new("All MIDI inputs")
                .checked(route.from == MidiSource::AllInputs)
                .on_click(act.click_with(edit(route, |r| r.from = MidiSource::AllInputs))),
        );
        for (name, text) in inputs.iter() {
            let here = matches!(&route.from, MidiSource::Port { name: n } if n == name);
            let name = name.clone();
            menu = menu.item(PopupMenuItem::new(text.clone()).checked(here).on_click(
                act.click_with(edit(route, move |r| {
                    r.from = MidiSource::Port { name: name.clone() }
                })),
            ));
        }
        if any_sources {
            menu = menu.label("Plugins that send MIDI");
        }
        for (slot, text) in sources.iter() {
            let slot = *slot;
            menu = menu.item(
                PopupMenuItem::new(text.clone())
                    .checked(route.from.slot() == Some(slot))
                    .on_click(
                        act.click_with(edit(route, move |r| r.from = MidiSource::Plugin { slot })),
                    ),
            );
        }
        if !sources.is_empty() {
            menu = menu.label("What a plugin sends arrives one block later");
        }
        menu
    });
    kit::column()
        .gap(px(4.0))
        .child(kit::row().child(pick))
        .when(!connected, |this| {
            this.child(kit::hint(
                "It plays as soon as this input is plugged in again; or choose another.",
            ))
        })
}

fn destination_picker(view: &RouteView, info: &MidiInfo<'_>, f: &Frame) -> Div {
    let route = view.route.clone();
    let targets: Rc<Vec<(SlotId, String)>> = Rc::new(
        info.targets
            .iter()
            .map(|t| (t.slot, format!("{} · {}", t.plugin, t.chain)))
            .collect(),
    );
    // The outputs connected, and this route's if it is not.
    let mut names: Vec<String> = info.outputs.to_vec();
    if let Some(name) = route.to.port() {
        if !names.iter().any(|o| o == name) {
            names.push(name.to_string());
        }
    }
    let outputs: Rc<Vec<(String, String)>> = Rc::new(
        names
            .iter()
            .map(|name| {
                let text = if info.outputs.contains(name) {
                    port_text(info.labels, name)
                } else {
                    format!("{} · not connected", port_text(info.labels, name))
                };
                (name.clone(), text)
            })
            .collect(),
    );
    let act = f.act.clone();
    let pick = Pill::new("midi-route-to", format!("{} · {}", view.to, view.place)).dropdown_menu(
        move |mut menu: PopupMenu, _, _| {
            if !targets.is_empty() {
                menu = menu.label("Plugins");
            }
            for (slot, text) in targets.iter() {
                let slot = *slot;
                menu = menu.item(
                    PopupMenuItem::new(text.clone())
                        .checked(route.to.slot() == Some(slot))
                        .on_click(
                            act.click_with(edit(&route, move |r| r.to = MidiDest::Plugin { slot })),
                        ),
                );
            }
            if !outputs.is_empty() {
                menu = menu.label("MIDI outputs");
            }
            for (name, text) in outputs.iter() {
                let here = route.to.port() == Some(name.as_str());
                let name = name.clone();
                menu = menu.item(PopupMenuItem::new(text.clone()).checked(here).on_click(
                    act.click_with(edit(&route, move |r| {
                        r.to = MidiDest::Port { name: name.clone() }
                    })),
                ));
            }
            menu
        },
    );
    kit::row().child(pick)
}

fn filter_editor(route: &MidiRoute, state: &UiState, f: &mut Frame) -> Div {
    let id = route.id;
    let filter = route.filter;

    // Channels: every one, or those chosen.
    let all = filter.channels.is_all();
    let mut chips = vec![kit::toggle_chip(("midi-channel-all", id.0), all, "All")
        .tooltip(kit::tooltip_text("Every channel"))
        .on_click(
            f.act
                .click_with(edit(route, |r| r.filter.channels = Channels::ALL)),
        )];
    for channel in 0..16_u8 {
        let on = !all && filter.channels.contains(channel);
        chips.push(
            kit::toggle_chip(
                ElementId::Name(format!("midi-channel-{}-{channel}", id.0).into()),
                on,
                (channel + 1).to_string(),
            )
            .tooltip(kit::tooltip_text(format!("Channel {}", channel + 1)))
            .on_click(f.act.click_with(edit(route, move |r| {
                r.filter.channels = channels_pressed(r.filter.channels, channel, on)
            }))),
        );
    }
    let channels = kit::column()
        .gap(px(4.0))
        .child(kit::caption("Channels"))
        .child(kit::row().flex_wrap().gap(px(4.0)).children(chips));

    // Messages: which kinds get through.
    let kinds = MessageKind::ALL.iter().enumerate().map(|(index, &kind)| {
        kit::check(
            ElementId::Name(format!("midi-kind-{}-{index}", id.0).into()),
            filter.kinds.contains(kind),
            kind.label(),
            &f.act,
            edit_with(route, move |r, on| r.filter.kinds.set(kind, on)),
        )
    });
    let messages = kit::column()
        .gap(px(4.0))
        .child(kit::caption("Messages"))
        .child(
            kit::row()
                .flex_wrap()
                .gap_x(px(theme::GAP * 2.0))
                .children(kinds),
        )
        .when(filter.kinds.iter().next().is_none(), |this| {
            this.child(kit::notice(
                Tone::Caution,
                kit::text_row()
                    .child(kit::led(Led::Caution))
                    .child(kit::strong("This route lets nothing through")),
            ))
        });

    // Keys: a zone of the keyboard, each end stepped or learned.
    let mut keys = kit::column()
        .gap(px(4.0))
        .child(kit::caption("Keys"))
        .child(kit::hint(
            "A key zone: a range of the keyboard, for a split. Middle C is C3.",
        ));
    for end in [KeyEnd::Lowest, KeyEnd::Highest] {
        let (low, high) = (filter.notes.low as i32, filter.notes.high as i32);
        let (name, spoken, value) = match end {
            KeyEnd::Lowest => ("Lowest", "the lowest key", low),
            KeyEnd::Highest => ("Highest", "the highest key", high),
        };
        let learning = state.key_learn == Some((id, end));
        let stepper = typed_stepper(
            f,
            format!("midi-key-{}-{name}", id.0),
            value,
            0..=127,
            spoken,
            |n| note_name(n as u8),
            |typed| parse_note(typed).map(i32::from),
            edit_with(route, move |r, n: i32| {
                let (low, high) = (r.filter.notes.low as i32, r.filter.notes.high as i32);
                r.filter.notes = match end {
                    KeyEnd::Lowest => ordered(n, high, end),
                    KeyEnd::Highest => ordered(low, n, end),
                };
            }),
        );
        keys = keys.child(
            kit::row()
                .gap(px(theme::TOUCH_GAP))
                .child(field_label(name))
                .child(stepper)
                .child(
                    Pill::new(
                        ElementId::Name(format!("midi-key-learn-{}-{name}", id.0).into()),
                        if learning { "Play a key…" } else { "Learn" },
                    )
                    .kind(if learning { Kind::Caution } else { Kind::Glass })
                    .tooltip("Set it from the next key played on any MIDI input")
                    .on_click(f.click(move || {
                        Action::LearnKey(if learning { None } else { Some((id, end)) })
                    })),
                ),
        );
    }

    // Velocities: how hard a key is struck.
    let velocities = kit::column()
        .gap(px(4.0))
        .child(kit::caption("Velocities"))
        .child(kit::hint(
            "How hard a key is struck: a range of them makes a layer.",
        ))
        .children(range_editor(
            f,
            &format!("midi-velocity-{}", id.0),
            route,
            (filter.velocities.low as i32, filter.velocities.high as i32),
            1..=127,
            ("Softest", "Hardest"),
            |r| &mut r.filter.velocities,
        ));

    // Controllers: a list typed as numbers and ranges.
    let canonical = if filter.controllers.is_all() {
        String::new()
    } else {
        filter.controllers.to_text()
    };
    let text = match &state.controllers_draft {
        Some((draft_id, text)) if *draft_id == id => text.clone(),
        _ => canonical,
    };
    let problem = if text.trim().is_empty() {
        None
    } else {
        Controllers::parse(&text).err()
    };
    let field = {
        let route = route.clone();
        live_field(
            f,
            ("midi-controllers", id.0),
            &text,
            "Every controller",
            move |state, actions, typed| {
                let set = controllers_typed(route.filter.controllers, &typed);
                if set != route.filter.controllers {
                    let mut changed = route.clone();
                    changed.filter.controllers = set;
                    actions.push(Action::UpdateMidiRoute(changed));
                }
                state.controllers_draft = Some((id, typed));
            },
        )
        // What was typed is tidied once the field is left.
        .on_blur(f, move |state, _, _| {
            if state
                .controllers_draft
                .as_ref()
                .is_some_and(|(d, _)| *d == id)
            {
                state.controllers_draft = None;
            }
        })
    };
    let controllers = kit::column()
        .gap(px(4.0))
        .child(kit::caption("Controllers"))
        .child(field.element(f.cx).w_full())
        .child(match problem {
            Some(problem) => kit::text_row()
                .child(kit::led(Led::Alert))
                .child(kit::body(problem)),
            None => {
                kit::hint("Numbers, and ranges such as 64-67. Empty lets every controller through.")
            }
        });

    kit::column()
        .gap(px(theme::GAP * 2.0))
        .child(channels)
        .child(messages)
        .child(keys)
        .child(velocities)
        .child(controllers)
}

/// Two steppers for the ends of a range, the lower one never above the
/// higher; `field` picks the range out of the route.
#[allow(clippy::too_many_arguments)]
fn range_editor(
    f: &mut Frame,
    id: &str,
    route: &MidiRoute,
    (low, high): (i32, i32),
    range: std::ops::RangeInclusive<i32>,
    names: (&str, &str),
    field: fn(&mut MidiRoute) -> &mut ValueRange,
) -> Vec<Div> {
    [KeyEnd::Lowest, KeyEnd::Highest]
        .into_iter()
        .map(|end| {
            let (name, value) = match end {
                KeyEnd::Lowest => (names.0, low),
                KeyEnd::Highest => (names.1, high),
            };
            let stepper = typed_stepper(
                f,
                format!("{id}-{name}"),
                value,
                range.clone(),
                &name.to_lowercase(),
                |n| n.to_string(),
                parse_number,
                edit_with(route, move |r, n: i32| {
                    let ends = field(r);
                    let (l, h) = (ends.low as i32, ends.high as i32);
                    *ends = match end {
                        KeyEnd::Lowest => ordered(n, h, end),
                        KeyEnd::Highest => ordered(l, n, end),
                    };
                }),
            );
            kit::row()
                .gap(px(theme::TOUCH_GAP))
                .child(field_label(name.to_string()))
                .child(stepper)
        })
        .collect()
}

fn transform_editor(route: &MidiRoute, f: &mut Frame) -> Div {
    let id = route.id;
    let t = route.transform;
    let max = MAX_TRANSPOSE as i32;

    let transpose = kit::row()
        .gap(px(theme::TOUCH_GAP))
        .child(field_label("Transpose"))
        .child(typed_stepper(
            f,
            format!("midi-transpose-{}", id.0),
            t.transpose as i32,
            -max..=max,
            "the transposition",
            transpose_text,
            parse_number,
            edit_with(route, |r, n: i32| r.transform.transpose = n as i8),
        ))
        .child(kit::hint("semitones"));

    let mut velocity = kit::column()
        .gap(px(4.0))
        .child(kit::caption("Velocity"))
        .child(kit::hint(
            "Velocities from softest to hardest are spread across this range; the same figure \
             twice plays every note at that velocity.",
        ));
    for (name, value, high) in [
        ("Softest", t.velocities.low, false),
        ("Hardest", t.velocities.high, true),
    ] {
        velocity = velocity.child(
            kit::row()
                .gap(px(theme::TOUCH_GAP))
                .child(field_label(format!("{name} becomes")))
                .child(typed_stepper(
                    f,
                    format!("midi-velocity-to-{}-{name}", id.0),
                    value as i32,
                    1..=127,
                    &format!("what the {} velocity becomes", name.to_lowercase()),
                    |n| n.to_string(),
                    parse_number,
                    edit_with(route, move |r, n: i32| {
                        let ends = &mut r.transform.velocities;
                        if high {
                            ends.high = n as u8;
                        } else {
                            ends.low = n as u8;
                        }
                    }),
                )),
        );
    }

    let mut values = kit::column()
        .gap(px(4.0))
        .child(kit::caption("Controller values"))
        .child(kit::hint(
            "Controller values 0 to 127 are spread across this range, and turned upside down if \
             the first is the larger.",
        ));
    for (name, value, high) in [
        ("0", t.controller_values.low, false),
        ("127", t.controller_values.high, true),
    ] {
        values = values.child(
            kit::row()
                .gap(px(theme::TOUCH_GAP))
                .child(field_label(format!("{name} becomes")))
                .child(typed_stepper(
                    f,
                    format!("midi-value-to-{}-{name}", id.0),
                    value as i32,
                    0..=127,
                    &format!("what controller value {name} becomes"),
                    |n| n.to_string(),
                    parse_number,
                    edit_with(route, move |r, n: i32| {
                        let ends = &mut r.transform.controller_values;
                        if high {
                            ends.high = n as u8;
                        } else {
                            ends.low = n as u8;
                        }
                    }),
                )),
        );
    }
    values = values.child(
        kit::row().child(
            Pill::new(("midi-upside-down", id.0), "Turn upside down")
                .kind(Kind::Ghost)
                .tooltip("Swap the two: a pedal pressed down sends what it sent let up")
                .on_click(f.act.click_with(edit(route, |r| {
                    let ends = &mut r.transform.controller_values;
                    std::mem::swap(&mut ends.low, &mut ends.high);
                }))),
        ),
    );

    let renumber = kit::row()
        .gap(px(theme::TOUCH_GAP))
        .child(
            kit::check(
                ("midi-renumber", id.0),
                t.controller.is_some(),
                "Send controllers as",
                &f.act,
                edit_with(route, |r, on: bool| {
                    r.transform.controller = on.then_some(1)
                }),
            )
            .tooltip(kit::tooltip_text(
                "Every controller let through is sent as this one (not 120–127)",
            )),
        )
        .when_some(t.controller, |this, controller| {
            this.child(typed_stepper(
                f,
                format!("midi-controller-sent-{}", id.0),
                controller as i32,
                0..=119,
                "the controller sent",
                |n| n.to_string(),
                parse_number,
                edit_with(route, |r, n: i32| r.transform.controller = Some(n as u8)),
            ))
        });

    let label = match t.channel {
        None => "Same as it came in".to_string(),
        Some(channel) => format!("Channel {}", channel + 1),
    };
    let menu_route = route.clone();
    let act = f.act.clone();
    let channel = kit::row()
        .gap(px(theme::TOUCH_GAP))
        .child(field_label("Channel"))
        .child(
            Pill::new(("midi-channel-to", id.0), label).dropdown_menu(move |menu, _, _| {
                let route = &menu_route;
                let mut menu = menu.item(
                    PopupMenuItem::new("Same as it came in")
                        .checked(route.transform.channel.is_none())
                        .on_click(act.click_with(edit(route, |r| r.transform.channel = None))),
                );
                for channel in 0..16_u8 {
                    menu = menu.item(
                        PopupMenuItem::new(format!("Channel {}", channel + 1))
                            .checked(route.transform.channel == Some(channel))
                            .on_click(act.click_with(edit(route, move |r| {
                                r.transform.channel = Some(channel)
                            }))),
                    );
                }
                menu.max_h(px(420.0)).scrollable(true)
            }),
        );

    kit::column()
        .gap(px(theme::GAP * 2.0))
        .child(transpose)
        .child(velocity)
        .child(values)
        .child(renumber)
        .child(channel)
}

/// The MIDI devices: the ones connected and the ones routes use, inputs
/// and outputs, each with the name it goes by. A device routes use that is
/// not connected can hand its routes to one that is.
fn devices_view(info: &MidiInfo<'_>, state: &UiState, f: &mut Frame) -> Div {
    let mut view = kit::column().gap(px(theme::TOUCH_GAP));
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
        let content = if devices.is_empty() {
            kit::empty_state(
                match title {
                    "Inputs" => "No MIDI inputs",
                    _ => "No MIDI outputs",
                },
                "A device is listed as soon as it is plugged in.",
            )
        } else {
            let mut rows = kit::column().gap(px(4.0));
            for name in &devices {
                let is_connected = connected.contains(name);
                let routes = used.iter().filter(|u| *u == name).count();
                rows = rows.child(device_row(
                    title,
                    name,
                    is_connected,
                    routes,
                    connected,
                    info.labels,
                    state,
                    f,
                ));
            }
            rows
        };
        view = view.child(kit::section(title, content));
    }
    view.child(kit::hint(
        "A name of your own makes routes easier to read, and stays with the session. When a \
         device is missing, hand its routes to the one that replaces it.",
    ))
}

#[allow(clippy::too_many_arguments)]
fn device_row(
    section: &str,
    name: &str,
    is_connected: bool,
    routes: usize,
    connected: &[String],
    labels: &BTreeMap<String, String>,
    state: &UiState,
    f: &mut Frame,
) -> Div {
    let current = labels.get(name).cloned().unwrap_or_default();
    let text = match &state.label_draft {
        Some((device, text)) if device == name => text.clone(),
        _ => current,
    };
    let field = {
        let port = name.to_string();
        let blur_port = name.to_string();
        live_field(
            f,
            ElementId::Name(format!("midi-device-label-{section}-{name}").into()),
            &text,
            "Name it",
            move |state, actions, typed| {
                actions.push(Action::SetMidiPortLabel(port.clone(), typed.clone()));
                state.label_draft = Some((port.clone(), typed));
            },
        )
        .on_blur(f, move |state, _, _| {
            if state
                .label_draft
                .as_ref()
                .is_some_and(|(d, _)| *d == blur_port)
            {
                state.label_draft = None;
            }
        })
    };
    let replace = (!is_connected && routes > 0).then(|| {
        let others: Vec<(String, String)> = connected
            .iter()
            .filter(|c| *c != name)
            .map(|c| (c.clone(), port_text(labels, c)))
            .collect();
        let pick = Pill::new(
            ElementId::Name(format!("midi-device-move-{section}-{name}").into()),
            "Move its routes to…",
        )
        .enabled(!others.is_empty());
        if others.is_empty() {
            pick.tooltip("Connect the device that replaces it first")
                .into_any_element()
        } else {
            let act = f.act.clone();
            let from = name.to_string();
            pick.dropdown_menu(move |mut menu, _, _| {
                for (other, text) in &others {
                    let (from, other) = (from.clone(), other.clone());
                    menu = menu.item(PopupMenuItem::new(text.clone()).on_click(
                        act.click(move || Action::MoveMidiPort(from.clone(), other.clone())),
                    ));
                }
                menu
            })
            .into_any_element()
        }
    });
    kit::row()
        .min_h(px(theme::ROW_HEIGHT))
        .gap(px(theme::TOUCH_GAP))
        .child(kit::led(if is_connected { Led::On } else { Led::Off }))
        .child(
            kit::column()
                .w(px(220.0))
                .flex_none()
                .child(
                    kit::line(name.to_string())
                        .font_weight(theme::MEDIUM)
                        .text_color(theme::INK),
                )
                .child(kit::hint(device_word(is_connected, routes))),
        )
        .child(field.element(f.cx).w(px(180.0)))
        .children(replace)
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

    #[test]
    fn a_channel_pressed_from_every_channel_is_the_only_one() {
        assert_eq!(channels_pressed(Channels::ALL, 3, false), Channels::only(3));
        // Another one pressed joins it.
        let two = channels_pressed(Channels::only(3), 5, false);
        assert!(two.contains(3) && two.contains(5) && !two.contains(0));
        // The last one let go is every channel again.
        assert_eq!(channels_pressed(Channels::only(3), 3, true), Channels::ALL);
    }

    #[test]
    fn controllers_are_typed_as_numbers_and_ranges() {
        let some = Controllers::parse("1, 64-67").unwrap();
        assert_eq!(controllers_typed(some, "  "), Controllers::ALL);
        assert_eq!(controllers_typed(Controllers::ALL, "1, 64-67"), some);
        // What cannot be read changes nothing.
        assert_eq!(controllers_typed(some, "64-"), some);
    }

    #[test]
    fn rows_and_devices_say_what_they_are_doing() {
        let mut view = RouteView {
            route: route(),
            from: "Keys".into(),
            to: "Piano".into(),
            place: "Keys chain".into(),
            resting: None,
            muted: false,
            active: false,
        };
        assert_eq!(route_word(&view), "Everything, unchanged");
        view.muted = true;
        assert_eq!(route_word(&view), "Piano is MIDI muted");
        view.route.enabled = false;
        assert_eq!(route_word(&view), "Off");
        view.resting = Some("Piano is not loaded".into());
        assert_eq!(route_word(&view), "Piano is not loaded");
        assert_eq!(device_word(true, 0), "Connected");
        assert_eq!(device_word(true, 2), "Connected · 2 routes");
        assert_eq!(device_word(false, 1), "Not connected · 1 route");
    }
}
