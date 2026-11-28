//! The Cue lists window: lists on the left, the chosen list's cues in the
//! middle (groups and the cues in them), the chosen cue's settings on the
//! right. Every change applies as it is made.

use std::cell::Cell;
use std::collections::HashSet;
use std::ops::RangeInclusive;
use std::rc::Rc;

use gpui_kit::base::input::{InputBaseState, InputModeKind};
use gpui_kit::component::input::{
    Input, InputEvent, InputMode, InputState, Textarea, TextareaMode, TextareaState,
};
use gpui_kit::component::menu::{DropdownMenu, PopupMenuItem};
use gpui_kit::{
    div, px, Anchor, AnyElement, AppContext, Context, CursorStyle, Div, ElementId, Entity,
    InteractiveElement, IntoElement, KeyDownEvent, MouseButton, ParentElement, Pixels,
    SharedString, StatefulInteractiveElement, Styled, Subscription, TextAlign, Window,
};
use olh_core::cues::{self, MuteSwitch, RouteSwitch};
use olh_core::session::{
    ControllerMapId, CueId, CueListId, MidiRouteId, OscDestinationId, PluginSnapshotId, SnapshotId,
};
use olh_core::transport::TimeSignature;
use olh_core::{ChainId, Cue, CueAction, CueList, CueTarget, GroupMode, PatchChange, SlotId};

use super::act::{Act, Frame};
use super::kit::{self, Glyph, IconButton, Kind, Led, Pill, Tone};
use super::{theme, Action, UiState};

/// A kind of cue to add.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NewCue {
    Group,
    Snapshot,
    PluginSnapshot,
    Gain,
    State,
    MidiMute,
    MidiRoutes,
    Tempo,
    AudioRoute,
    ControllerMap,
    SendOsc,
    SendMidi,
    Note,
}

impl NewCue {
    pub const ALL: [NewCue; 13] = [
        NewCue::Group,
        NewCue::Snapshot,
        NewCue::PluginSnapshot,
        NewCue::Gain,
        NewCue::State,
        NewCue::MidiMute,
        NewCue::MidiRoutes,
        NewCue::Tempo,
        NewCue::AudioRoute,
        NewCue::ControllerMap,
        NewCue::SendOsc,
        NewCue::SendMidi,
        NewCue::Note,
    ];

    pub fn label(self) -> &'static str {
        match self {
            NewCue::Group => "Group",
            NewCue::Snapshot => "Snapshot",
            NewCue::PluginSnapshot => "Plugin snapshot",
            NewCue::Gain => "Gain",
            NewCue::State => "Processing state",
            NewCue::MidiMute => "MIDI mute",
            NewCue::MidiRoutes => "MIDI routes",
            NewCue::Tempo => "Tempo",
            NewCue::AudioRoute => "Audio patch",
            NewCue::ControllerMap => "Controller map",
            NewCue::SendOsc => "Send OSC",
            NewCue::SendMidi => "Send MIDI",
            NewCue::Note => "Note",
        }
    }
}

/// What the window needs besides the lists: names to show and pick from.
pub struct CueInfo<'a> {
    pub lists: &'a [CueList],
    pub armed: Option<CueListId>,
    /// For each list: the step GO fires next, and the one fired last.
    pub places: Vec<(CueListId, Option<CueId>, Option<CueId>)>,
    pub running: HashSet<CueId>,
    pub chains: Vec<(ChainId, String)>,
    /// Plugins as `Plugin · Chain`.
    pub plugins: Vec<(SlotId, String)>,
    pub snapshots: Vec<(SnapshotId, String)>,
    /// Each plugin's own snapshots.
    pub plugin_snapshots: Vec<(SlotId, Vec<(PluginSnapshotId, String)>)>,
    /// The parameters of the plugin the chosen cue recalls a snapshot of.
    pub params: &'a [(u32, String)],
    /// MIDI routes as `Keys → Piano`.
    pub routes: Vec<(MidiRouteId, String)>,
    /// Where send-OSC cues can send to.
    pub osc_destinations: Vec<(OscDestinationId, String)>,
    pub controller_maps: Vec<(ControllerMapId, String)>,
    pub outputs: &'a [String],
}

impl CueInfo<'_> {
    fn chain_name(&self, id: ChainId) -> String {
        self.chains
            .iter()
            .find(|(c, _)| *c == id)
            .map_or("a chain that is gone".into(), |(_, n)| n.clone())
    }

    fn target_name(&self, target: CueTarget) -> String {
        match target {
            CueTarget::Chain { chain } => self.chain_name(chain),
            CueTarget::Plugin { slot } => self
                .plugins
                .iter()
                .find(|(s, _)| *s == slot)
                .map_or("a plugin that is gone".into(), |(_, n)| n.clone()),
        }
    }

    fn plugin_snapshot_name(&self, slot: SlotId, id: Option<PluginSnapshotId>) -> String {
        let Some(id) = id else {
            return "None".into();
        };
        self.plugin_snapshots
            .iter()
            .find(|(s, _)| *s == slot)
            .and_then(|(_, list)| list.iter().find(|(p, _)| *p == id))
            .map_or("a snapshot that is gone".into(), |(_, n)| n.clone())
    }

    fn snapshot_name(&self, id: Option<SnapshotId>) -> String {
        match id {
            None => "None".into(),
            Some(id) => self
                .snapshots
                .iter()
                .find(|(s, _)| *s == id)
                .map_or("a snapshot that is gone".into(), |(_, n)| n.clone()),
        }
    }
}

/// What a cue does, in a few words: for the lists and tooltips.
pub fn cue_detail(cue: &Cue, info: &CueInfo<'_>) -> String {
    let what = match &cue.action {
        CueAction::Group { mode, cues } => match (mode, cues.len()) {
            (GroupMode::FireAll, 1) => "Fires 1 cue".to_string(),
            (GroupMode::FireAll, n) => format!("Fires {n} cues"),
            (GroupMode::StepInto, 1) => "1 cue, stepped through".to_string(),
            (GroupMode::StepInto, n) => format!("{n} cues, stepped through"),
        },
        CueAction::Snapshot { snapshot } => format!("Recalls {}", info.snapshot_name(*snapshot)),
        CueAction::PluginSnapshot {
            slot,
            snapshot,
            params,
        } => {
            let which = info.plugin_snapshot_name(*slot, *snapshot);
            let plugin = info.target_name(CueTarget::Plugin { slot: *slot });
            match params {
                Some(params) => format!(
                    "Recalls {which} on {plugin}, {} parameter{}",
                    params.len(),
                    if params.len() == 1 { "" } else { "s" }
                ),
                None => format!("Recalls {which} on {plugin}"),
            }
        }
        CueAction::Gain { chain, .. } => format!("Gain of {}", info.chain_name(*chain)),
        CueAction::State { target, .. } => format!("State of {}", info.target_name(*target)),
        CueAction::MidiMute { targets } => format!("MIDI mute of {}", targets.len()),
        CueAction::MidiRoutes { routes } => match routes.len() {
            1 => "Switches 1 MIDI route".to_string(),
            n => format!("Switches {n} MIDI routes"),
        },
        CueAction::Tempo {
            bpm,
            time_signature,
        } => match time_signature {
            Some(signature) => format!("Tempo {bpm:.1} bpm in {signature}"),
            None => format!("Tempo {bpm:.1} bpm"),
        },
        CueAction::AudioRoute { chain, .. } => format!("Patches {}", info.chain_name(*chain)),
        CueAction::SendMidi { port, .. } => format!("Sends MIDI to {port}"),
        CueAction::ControllerMap { map } => {
            match map.and_then(|id| info.controller_maps.iter().find(|(m, _)| *m == id)) {
                Some((_, name)) => format!("Controls follow {name}"),
                None => "Controls follow no map".to_string(),
            }
        }
        CueAction::SendOsc {
            destination,
            message,
        } => {
            let to = destination
                .and_then(|id| info.osc_destinations.iter().find(|(d, _)| *d == id))
                .map_or("nowhere".to_string(), |(_, name)| name.clone());
            let address = message.split_whitespace().next().unwrap_or("");
            format!("Sends {address} to {to}")
        }
        CueAction::Note => "A note".to_string(),
    };
    let mut times = Vec::new();
    if cue.pre_wait > 0.0 {
        times.push(format!("wait {}", seconds_text(cue.pre_wait)));
    }
    if cue.fade > 0.0 && cue.action.can_fade() {
        times.push(format!("fade {}", seconds_text(cue.fade)));
    }
    if cue.post_wait > 0.0 {
        times.push(format!("then {}", seconds_text(cue.post_wait)));
    }
    if times.is_empty() {
        what
    } else {
        format!("{what} · {}", times.join(" · "))
    }
}

/// `2.5 s`, `0 s`.
pub fn seconds_text(seconds: f64) -> String {
    let tenths = (seconds * 10.0).round() / 10.0;
    if tenths.fract() == 0.0 {
        format!("{tenths:.0} s")
    } else {
        format!("{tenths:.1} s")
    }
}

type Row<'a> = (&'a Cue, usize, Option<CueId>, usize, usize);

fn flatten<'a>(cues: &'a [Cue], depth: usize, parent: Option<CueId>, out: &mut Vec<Row<'a>>) {
    for (index, cue) in cues.iter().enumerate() {
        out.push((cue, depth, parent, index, cues.len()));
        flatten(cue.children(), depth + 1, Some(cue.id), out);
    }
}

struct RowContext {
    is_next: bool,
    is_last: bool,
    is_step: bool,
    running: bool,
}

/// How wide the lists column is, and the column of the chosen list's cues.
const LISTS_WIDTH: f32 = 200.0;
const TREE_WIDTH: f32 = 380.0;
/// How tall the three columns are at least and at most: each scrolls on
/// its own, and they take the height the window has below the panel's top.
const BODY_HEIGHT: (f32, f32) = (420.0, 720.0);
/// How wide the window is, and where it starts from the top of the main
/// window.
const WINDOW_WIDTH: f32 = 1040.0;
const WINDOW_TOP: f32 = 80.0;
/// The labels in front of the cue editor's controls.
const LABEL_WIDTH: f32 = 120.0;
/// Text in fixed-width figures (OSC, MIDI bytes) is set as figures are.
const MONO_SIZE: f32 = theme::SIZE_BODY - 0.5;
/// How far a cue in a group is set in, per level (up to five).
const INDENT: f32 = 14.0;

/// The Cue lists window, when open.
pub fn cue_lists_window(
    info: &CueInfo<'_>,
    state: &mut UiState,
    f: &mut Frame,
) -> Option<(usize, AnyElement)> {
    if !state.show_cue_lists {
        return None;
    }
    // The chosen list: the one the chosen cue is in, else the one picked,
    // else the armed one.
    if let Some(cue) = state.selected_cue {
        match info
            .lists
            .iter()
            .find(|l| cues::find(&l.cues, cue).is_some())
        {
            Some(list) => state.selected_cue_list = Some(list.id),
            None => state.selected_cue = None,
        }
    }
    if state
        .selected_cue_list
        .is_none_or(|id| !info.lists.iter().any(|l| l.id == id))
    {
        state.selected_cue_list = info.armed.or(info.lists.first().map(|l| l.id));
    }

    // The title bar, the padding under the contents and a gap at the bottom
    // of the main window.
    let viewport = f.window.viewport_size();
    let height = f32::from(viewport.height) - WINDOW_TOP - 46.0 - 16.0 - theme::GAP;
    // Where it was, unless that would put its right edge off the window.
    let left = 220.0_f32
        .min(f32::from(viewport.width) - WINDOW_WIDTH - theme::GAP)
        .max(theme::GAP);
    let mut body = kit::row()
        .items_start()
        .h(px(height.clamp(BODY_HEIGHT.0, BODY_HEIGHT.1)))
        .gap(px(10.0))
        .child(lists_column(info, state, f))
        .child(divider());
    let list = state
        .selected_cue_list
        .and_then(|id| info.lists.iter().find(|l| l.id == id));
    match list {
        None => {
            body = body.child(div().flex_1().min_w_0().child(kit::empty_state(
                "No cue lists yet",
                "A cue list is the running order of a show. Add one on the left.",
            )));
        }
        Some(list) => {
            body = body
                .child(list_column(info, list, state, f))
                .child(divider());
            let chosen = state.selected_cue.and_then(|id| cues::find(&list.cues, id));
            body = body.child(match chosen {
                Some(cue) => div()
                    .id("cue-editor")
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .overflow_y_scroll()
                    .child(cue_editor(info, cue, f))
                    .into_any_element(),
                None => div()
                    .flex_1()
                    .min_w_0()
                    .child(kit::empty_state(
                        "Choose a cue",
                        "Choose a cue in the list to change what it does and when.",
                    ))
                    .into_any_element(),
            });
        }
    }
    Some(
        kit::Panel::new("cue-lists", "Cue lists")
            .width(WINDOW_WIDTH)
            .at(left, WINDOW_TOP)
            .show(
                state,
                f.window,
                &f.act,
                |state| state.show_cue_lists = false,
                body,
            ),
    )
}

/// A line between the columns, as tall as they are.
fn divider() -> Div {
    div().w(px(1.0)).h_full().flex_none().bg(theme::HAIRLINE)
}

/// Text cut short with an ellipsis when it does not fit its line.
fn truncate(text: Div) -> Div {
    text.min_w_0()
        .overflow_hidden()
        .whitespace_nowrap()
        .text_ellipsis()
}

fn lists_column(info: &CueInfo<'_>, state: &UiState, f: &mut Frame) -> Div {
    let rows: Vec<AnyElement> = info
        .lists
        .iter()
        .map(|list| {
            let selected = state.selected_cue_list == Some(list.id);
            let armed = info.armed == Some(list.id);
            let word = match (armed, list.cues.len()) {
                (true, 1) => format!("{} · armed · 1 cue", list.number),
                (true, n) => format!("{} · armed · {n} cues", list.number),
                (false, 1) => format!("{} · 1 cue", list.number),
                (false, n) => format!("{} · {n} cues", list.number),
            };
            let id = list.id;
            kit::row_frame(selected, false)
                .id(("cue-list", list.id.0))
                .py(px(4.0))
                .cursor_pointer()
                .child(
                    kit::column()
                        .flex_1()
                        .min_w_0()
                        .child(
                            kit::text_row()
                                .child(kit::led(if armed { Led::On } else { Led::Off }))
                                .child(truncate(kit::strong(list.name.clone()))),
                        )
                        .child(truncate(kit::hint(word))),
                )
                .on_click(f.click_with(move |state, _| {
                    state.selected_cue_list = Some(id);
                    state.selected_cue = None;
                }))
                .into_any_element()
        })
        .collect();
    kit::column()
        .w(px(LISTS_WIDTH))
        .flex_none()
        .h_full()
        .child(kit::caption("Lists"))
        .child(
            kit::row().pt(px(2.0)).pb(px(theme::GAP)).child(
                Pill::new("add-cue-list", "Add list").on_click(f.click(|| Action::AddCueList)),
            ),
        )
        .child(
            div()
                .id("cue-lists")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .child(kit::column().gap(px(4.0)).children(rows)),
        )
}

fn list_column(info: &CueInfo<'_>, list: &CueList, state: &UiState, f: &mut Frame) -> Div {
    let list_id = list.id;
    // The list's own settings.
    let name = line_field(
        f,
        ("cue-list-name", list.id.0),
        &list.name,
        "List name",
        true,
    )
    .on_change(f, move |_, actions, text| {
        actions.push(Action::RenameCueList(list_id, text))
    });
    let name = sized(name.element(f.cx)).w(px(170.0));
    let number = figure_stepper(
        f,
        format!("cue-list-number-{}", list.id.0),
        list.number as i32,
        0..=999,
        "the list number",
        |n| n.to_string(),
        |t| t.parse().ok(),
        move |_, actions, n| actions.push(Action::SetCueListNumber(list_id, n as u32)),
    );
    let armed = info.armed == Some(list.id);
    let arm = kit::check(
        ("cue-list-armed", list.id.0),
        armed,
        "Armed",
        &f.act,
        move |_, actions, on| {
            if on {
                actions.push(Action::ArmCueList(list_id));
            }
        },
    )
    .tooltip(kit::tooltip_text(
        "GO, the keyboard and MIDI controls act on the armed list",
    ));
    let only_armed = kit::check(
        ("cue-list-only-armed", list.id.0),
        list.triggers_when_armed,
        "Triggers only when armed",
        &f.act,
        move |_, actions, on| actions.push(Action::SetTriggersWhenArmed(list_id, on)),
    )
    .tooltip(kit::tooltip_text(
        "Cues fire from their own MIDI and OSC triggers only while this list is \
         armed; off, they fire whenever their trigger comes",
    ));
    let add_act = f.act.clone();
    let add = Pill::new(("add-cue", list.id.0), "Add cue").dropdown_menu(move |mut menu, _, _| {
        for kind in NewCue::ALL {
            menu = menu.item(
                PopupMenuItem::new(kind.label())
                    .on_click(add_act.click(move || Action::NewCue(list_id, kind))),
            );
        }
        menu
    });
    let more_act = f.act.clone();
    let more = IconButton::new(("cue-list-actions", list.id.0), Glyph::More, "List actions")
        .dropdown_menu(move |menu, _, _| {
            menu.item(
                PopupMenuItem::new("Remove list…")
                    .on_click(more_act.click(move || Action::RemoveCueList(list_id))),
            )
        });

    let (_, next, last) = info
        .places
        .iter()
        .find(|(id, _, _)| *id == list.id)
        .copied()
        .unwrap_or((list.id, None, None));
    let steps: HashSet<CueId> = cues::steps(&list.cues).iter().map(|s| s.cue).collect();
    let mut rows = Vec::new();
    flatten(&list.cues, 0, None, &mut rows);
    let mut tree: Vec<AnyElement> = Vec::new();
    if list.cues.is_empty() {
        tree.push(
            kit::empty_state("No cues yet", "Add cues with Add cue above.").into_any_element(),
        );
    }
    for (cue, depth, parent, index, siblings) in rows {
        let ctx = RowContext {
            is_next: next == Some(cue.id),
            is_last: last == Some(cue.id),
            is_step: steps.contains(&cue.id),
            running: info.running.contains(&cue.id),
        };
        tree.push(tree_row(
            info,
            list,
            cue,
            depth,
            (parent, index, siblings),
            ctx,
            state,
            f,
        ));
    }

    kit::column()
        .w(px(TREE_WIDTH))
        .flex_none()
        .h_full()
        .gap(px(4.0))
        .child(
            kit::row()
                .gap(px(theme::TOUCH_GAP))
                .child(name)
                .child(number),
        )
        .child(
            kit::row()
                .gap(px(theme::TOUCH_GAP))
                .child(arm)
                .child(only_armed),
        )
        .child(kit::row().gap(px(theme::TOUCH_GAP)).child(add).child(more))
        .child(kit::hint(
            "A new cue goes into the chosen group, or after the chosen cue; a cue that is \
             not a group goes into a group of its own.",
        ))
        .child(
            div()
                .id(("cue-tree", list.id.0))
                .mt(px(4.0))
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .child(kit::column().gap(px(4.0)).children(tree)),
        )
}

#[allow(clippy::too_many_arguments)]
fn tree_row(
    info: &CueInfo<'_>,
    list: &CueList,
    cue: &Cue,
    depth: usize,
    (parent, index, siblings): (Option<CueId>, usize, usize),
    ctx: RowContext,
    state: &UiState,
    f: &mut Frame,
) -> AnyElement {
    let selected = state.selected_cue == Some(cue.id);
    let light = if ctx.running {
        Some(Led::Pending)
    } else if ctx.is_last {
        Some(Led::On)
    } else if ctx.is_next {
        Some(Led::Off)
    } else {
        None
    };
    let (id, list_id) = (cue.id, list.id);
    let can_be_next = ctx.is_step && !ctx.is_next;
    let menu_act = f.act.clone();
    let more = IconButton::new(("cue-actions", cue.id.0), Glyph::More, "Cue actions")
        .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, _| {
            let act = &menu_act;
            menu.item(PopupMenuItem::new("Fire now").on_click(act.click(move || Action::GoCue(id))))
                .item(
                    PopupMenuItem::new("Set as next")
                        .disabled(!can_be_next)
                        .on_click(act.click(move || Action::SetNextCue(id))),
                )
                .separator()
                .item(PopupMenuItem::new("Move up").disabled(index == 0).on_click(
                    act.click(move || {
                        Action::MoveCue(id, list_id, parent, index.saturating_sub(1))
                    }),
                ))
                .item(
                    PopupMenuItem::new("Move down")
                        .disabled(index + 1 >= siblings)
                        .on_click(
                            act.click(move || Action::MoveCue(id, list_id, parent, index + 1)),
                        ),
                )
                .item(
                    PopupMenuItem::new("Duplicate").on_click(
                        act.click(move || Action::CopyCue(id, list_id, parent, index + 1)),
                    ),
                )
                .separator()
                .item(
                    PopupMenuItem::new("Remove cue…")
                        .on_click(act.click(move || Action::RemoveCue(id))),
                )
        });
    let title = if cue.action.is_group() {
        kit::strong(cue.title())
    } else {
        kit::body(cue.title())
    };
    let act = f.act.clone();
    kit::row_frame(selected, false)
        .id(("cue-row", cue.id.0))
        .pl(px(6.0 + INDENT * depth.min(5) as f32))
        .pr(px(0.0))
        .py(px(1.0))
        .gap(px(4.0))
        .cursor_pointer()
        .child(
            div()
                .w(px(14.0))
                .flex_none()
                .flex()
                .justify_center()
                .children(light.map(kit::led)),
        )
        .child(
            kit::column()
                .flex_1()
                .min_w_0()
                .child(truncate(title))
                .child(truncate(kit::hint(cue_detail(cue, info)))),
        )
        .child(more)
        .on_click(move |event, _, cx| {
            if event.click_count() >= 2 {
                act.send(cx, Action::GoCue(id));
            } else {
                act.state(cx, |state| state.selected_cue = Some(id));
            }
        })
        .into_any_element()
}

// --- the cue editor -------------------------------------------------------------

/// A handler that changes the cue as it was drawn and hands the result to
/// the app, if anything changed.
fn change(
    cue: &Rc<Cue>,
    f: impl Fn(&mut Cue) + 'static,
) -> impl Fn(&mut UiState, &mut Vec<Action>) + 'static {
    let cue = cue.clone();
    move |_, actions| {
        let mut next = (*cue).clone();
        f(&mut next);
        if next != *cue {
            actions.push(Action::UpdateCue(next));
        }
    }
}

/// [`change`], with the value a control was set to.
fn change_to<T: 'static>(
    cue: &Rc<Cue>,
    f: impl Fn(&mut Cue, T) + 'static,
) -> impl Fn(&mut UiState, &mut Vec<Action>, T) + 'static {
    let cue = cue.clone();
    move |_, actions, value| {
        let mut next = (*cue).clone();
        f(&mut next, value);
        if next != *cue {
            actions.push(Action::UpdateCue(next));
        }
    }
}

/// The label in front of a line's controls (see [`labelled`]).
fn label(text: &str) -> Div {
    div()
        .absolute()
        .left_0()
        .top_0()
        .w(px(LABEL_WIDTH))
        .h(px(theme::TOUCH))
        .flex()
        .items_center()
        .child(kit::body(text.to_string()))
}

/// A line of controls, wrapping when they do not fit.
fn line() -> Div {
    kit::row().flex_wrap().gap(px(theme::TOUCH_GAP))
}

/// A line of the editor with a [`label`] in front: its controls wrap
/// under each other, beside the label.
fn labelled() -> Div {
    line().relative().pl(px(LABEL_WIDTH + theme::TOUCH_GAP))
}

/// A choice between a few options; picking the one already chosen does
/// nothing.
fn choice<T: Copy + PartialEq + 'static>(
    id: impl Into<SharedString>,
    current: T,
    options: &[(T, &str, &str)],
    act: &Act,
    pick: impl Fn(&mut UiState, &mut Vec<Action>, T) + 'static,
) -> Div {
    kit::segmented(id, current, options, act, move |state, actions, value| {
        if value != current {
            pick(state, actions, value);
        }
    })
}

/// Leave as it is, or set on or off.
fn tri_state(
    id: impl Into<SharedString>,
    value: Option<bool>,
    on: &str,
    off: &str,
    act: &Act,
    pick: impl Fn(&mut UiState, &mut Vec<Action>, Option<bool>) + 'static,
) -> Div {
    choice(
        id,
        value,
        &[
            (None, "Leave", "Leave it as it is"),
            (Some(true), on, ""),
            (Some(false), off, ""),
        ],
        act,
        pick,
    )
}

/// Seconds to a tenth, stepped and typed as `2.5 s`.
fn tenths_stepper(
    f: &mut Frame,
    id: String,
    value: f64,
    max: f64,
    spoken: &str,
    set: impl Fn(&mut UiState, &mut Vec<Action>, f64) + 'static,
) -> Div {
    figure_stepper(
        f,
        id,
        (value * 10.0).round() as i32,
        0..=(max * 10.0) as i32,
        spoken,
        |t| seconds_text(t as f64 / 10.0),
        parse_seconds,
        move |state, actions, tenths| set(state, actions, tenths as f64 / 10.0),
    )
}

/// `2.5 s`, `2,5` or `3` typed into a stepper of tenths of a second.
fn parse_seconds(text: &str) -> Option<i32> {
    text.trim_end_matches('s')
        .trim()
        .replace(',', ".")
        .parse::<f64>()
        .ok()
        .filter(|s| s.is_finite())
        .map(|s| (s * 10.0).round() as i32)
}

/// Decibels to a tenth, with a minus as wide as a plus: `−6.0`.
fn db_text(tenths: i32) -> String {
    let db = tenths as f32 / 10.0;
    if db < 0.0 {
        format!("−{:.1}", -db)
    } else {
        format!("{db:.1}")
    }
}

/// `−6`, `-6.5 dB` or `3` typed into a stepper of tenths of a decibel.
fn parse_db(text: &str) -> Option<i32> {
    text.replace('−', "-")
        .trim_end_matches("dB")
        .trim()
        .parse::<f32>()
        .ok()
        .filter(|d| d.is_finite())
        .map(|d| (d * 10.0).round() as i32)
}

/// A tempo typed into its stepper, in tenths of a beat per minute.
fn parse_bpm(text: &str) -> Option<i32> {
    text.trim()
        .parse::<f64>()
        .ok()
        .filter(|b| b.is_finite())
        .map(|b| (b * 10.0).round() as i32)
}

fn db_stepper(
    f: &mut Frame,
    id: String,
    value: f32,
    spoken: &str,
    set: impl Fn(&mut UiState, &mut Vec<Action>, f32) + 'static,
) -> Div {
    figure_stepper(
        f,
        id,
        (value * 10.0).round() as i32,
        -1440..=240,
        spoken,
        db_text,
        parse_db,
        move |state, actions, tenths| set(state, actions, tenths as f32 / 10.0),
    )
}

/// One line of a picker's menu.
enum Entry<T> {
    /// A small heading over the choices after it.
    Heading(&'static str),
    /// A word of explanation, not a choice.
    Note(&'static str),
    Choice(T, String),
}

/// A button showing what is chosen, with a menu of what can be: the one
/// chosen is ticked.
fn picker<T: Clone + PartialEq + 'static>(
    id: impl Into<ElementId>,
    shown: impl Into<SharedString>,
    entries: Vec<Entry<T>>,
    current: Option<T>,
    act: &Act,
    pick: impl Fn(&mut UiState, &mut Vec<Action>, T) + 'static,
) -> impl IntoElement {
    let entries = Rc::new(entries);
    let pick = Rc::new(pick);
    let act = act.clone();
    Pill::new(id, shown).dropdown_menu(move |menu, _, _| {
        let mut menu = menu.min_w(px(200.0)).max_h(px(420.0)).scrollable(true);
        for entry in entries.iter() {
            menu = match entry {
                Entry::Heading(text) => menu.label(text.to_uppercase()),
                Entry::Note(text) => menu.label(*text),
                Entry::Choice(value, name) => {
                    let chosen = current.as_ref() == Some(value);
                    let value = value.clone();
                    let pick = pick.clone();
                    menu.item(PopupMenuItem::new(name.clone()).checked(chosen).on_click(
                        act.click_with(move |state, actions| pick(state, actions, value.clone())),
                    ))
                }
            };
        }
        menu
    })
}

fn chain_choices(info: &CueInfo<'_>) -> Vec<Entry<ChainId>> {
    info.chains
        .iter()
        .map(|(id, name)| Entry::Choice(*id, name.clone()))
        .collect()
}

/// The chains, then the plugins, under their headings.
fn target_choices(info: &CueInfo<'_>) -> Vec<Entry<CueTarget>> {
    let mut entries = vec![Entry::Heading("Chains")];
    entries.extend(
        info.chains
            .iter()
            .map(|(id, name)| Entry::Choice(CueTarget::Chain { chain: *id }, name.clone())),
    );
    if !info.plugins.is_empty() {
        entries.push(Entry::Heading("Plugins"));
    }
    entries.extend(
        info.plugins
            .iter()
            .map(|(id, name)| Entry::Choice(CueTarget::Plugin { slot: *id }, name.clone())),
    );
    entries
}

/// Which way a cue changes a chain's input or output patch.
fn patch_kind(patch: PatchChange) -> u8 {
    match patch {
        PatchChange::Unchanged => 0,
        PatchChange::Off => 1,
        PatchChange::Channel(_) => 2,
    }
}

/// The audio-patch cue's input (or output): leave it, patch it to nothing,
/// or from a first channel on.
fn patch_editor(f: &mut Frame, cue: &Rc<Cue>, name: &str, output: bool, patch: PatchChange) -> Div {
    fn side(c: &mut Cue, output: bool) -> Option<&mut PatchChange> {
        match &mut c.action {
            CueAction::AudioRoute {
                input, output: out, ..
            } => Some(if output { out } else { input }),
            _ => None,
        }
    }
    let which = if output { "output" } else { "input" };
    let mut row = labelled().child(label(name)).child(choice(
        format!("cue-patch-{which}-{}", cue.id.0),
        patch_kind(patch),
        &[(0, "Leave", ""), (1, "None", ""), (2, "From channel", "")],
        &f.act,
        change_to(cue, move |c, picked: u8| {
            if let Some(patch) = side(c, output) {
                *patch = match picked {
                    0 => PatchChange::Unchanged,
                    1 => PatchChange::Off,
                    _ => PatchChange::Channel(0),
                };
            }
        }),
    ));
    if let PatchChange::Channel(first) = patch {
        row = row.child(figure_stepper(
            f,
            format!("cue-patch-first-{which}-{}", cue.id.0),
            first as i32 + 1,
            1..=256,
            "the first channel",
            |n| n.to_string(),
            |t| t.parse().ok(),
            change_to(cue, move |c, n: i32| {
                if let Some(patch) = side(c, output) {
                    *patch = PatchChange::Channel((n - 1).max(0) as u32);
                }
            }),
        ));
    }
    row
}

/// A line of explanation under a field, or what is wrong with what is in it.
fn problem_text(problem: impl Into<SharedString>) -> Div {
    div()
        .text_size(px(theme::SIZE_SMALL))
        .text_color(theme::ALERT)
        .child(problem.into())
}

fn cue_editor(info: &CueInfo<'_>, original: &Cue, f: &mut Frame) -> Div {
    let cue = Rc::new(original.clone());
    let id = cue.id.0;

    // Cue: its number and name.
    let number = line_field(f, ("cue-number", id), &cue.number, "None", true)
        .on_change(f, change_to(&cue, |c, text: String| c.number = text));
    let name = line_field(f, ("cue-name", id), &cue.name, "No name", true)
        .on_change(f, change_to(&cue, |c, text: String| c.name = text));
    let cue_section = kit::section(
        "Cue",
        kit::column()
            .gap(px(theme::TOUCH_GAP))
            .child(
                labelled()
                    .child(label("Number"))
                    .child(sized(number.element(f.cx)).w(px(80.0))),
            )
            .child(
                labelled()
                    .child(label("Name"))
                    .child(div().flex_1().min_w_0().child(sized(name.element(f.cx)))),
            ),
    );

    // When: the wait, the fade, the hold.
    let mut when =
        kit::column()
            .gap(px(theme::TOUCH_GAP))
            .child(labelled().child(label("Wait first")).child(tenths_stepper(
                f,
                format!("cue-pre-wait-{id}"),
                cue.pre_wait,
                3600.0,
                "the wait before it fires",
                change_to(&cue, |c, s| c.pre_wait = s),
            )));
    if cue.action.can_fade() {
        when = when.child(labelled().child(label("Fade over")).child(tenths_stepper(
            f,
            format!("cue-fade-{id}"),
            cue.fade,
            3600.0,
            "the fade",
            change_to(&cue, |c, s| c.fade = s),
        )));
    }
    when = when
        .child(
            labelled()
                .child(label("Then hold for"))
                .child(tenths_stepper(
                    f,
                    format!("cue-post-wait-{id}"),
                    cue.post_wait,
                    3600.0,
                    "the wait after it",
                    change_to(&cue, |c, s| c.post_wait = s),
                )),
        )
        .child(kit::hint(
            "Its wait counts from when its group fires. With a hold, the cues after it in \
             its group wait until its wait, fade and hold are over.",
        ));

    let does = does_section(info, &cue, f);

    // Triggers: an OSC address that fires it.
    let trigger = line_field(
        f,
        ("cue-osc-trigger", id),
        cue.osc_trigger.as_deref().unwrap_or(""),
        "None",
        true,
    )
    .on_change(
        f,
        change_to(&cue, |c, address: String| {
            let trimmed = address.trim();
            c.osc_trigger = (!trimmed.is_empty()).then(|| trimmed.to_string());
        }),
    );
    let trigger_hint = match cue.osc_trigger.as_deref() {
        Some(address) if !address.starts_with('/') => problem_text("An OSC address starts with /"),
        _ => kit::hint(
            "A message to this address fires the cue, whatever it carries (with OSC \
             control on, Setup → OSC). Its menu's MIDI learn does the same for MIDI.",
        ),
    };
    let triggers = kit::section(
        "Triggers",
        kit::column()
            .gap(px(theme::TOUCH_GAP))
            .child(
                labelled().child(label("OSC address")).child(
                    div().flex_1().min_w_0().child(
                        sized(trigger.element(f.cx))
                            .font_family(theme::MONO)
                            .text_size(px(MONO_SIZE)),
                    ),
                ),
            )
            .child(trigger_hint),
    );

    kit::column()
        .gap(px(theme::GAP + 4.0))
        .pr(px(4.0))
        .pb(px(theme::GAP))
        .child(
            kit::row()
                .min_h(px(30.0))
                .child(kit::heading(cue.action.kind_label())),
        )
        .child(cue_section)
        .child(kit::section("When", when))
        .child(kit::section("Does", does))
        .child(triggers)
}

/// What the cue does, by its kind.
fn does_section(info: &CueInfo<'_>, cue: &Rc<Cue>, f: &mut Frame) -> Div {
    let id = cue.id.0;
    let act = f.act.clone();
    let mut does = kit::column().gap(px(theme::TOUCH_GAP));
    match &cue.action {
        CueAction::Group { mode, .. } => {
            does = does.child(kit::row().child(choice(
                format!("cue-group-mode-{id}"),
                *mode,
                &[
                    (
                        GroupMode::FireAll,
                        "Fire all",
                        "One step: every cue in it fires",
                    ),
                    (
                        GroupMode::StepInto,
                        "Step into",
                        "Each cue in it is a step of its own",
                    ),
                ],
                &act,
                change_to(cue, |c, picked| {
                    if let CueAction::Group { mode, .. } = &mut c.action {
                        *mode = picked;
                    }
                }),
            )));
        }
        CueAction::Snapshot { snapshot } => {
            let entries = info
                .snapshots
                .iter()
                .map(|(id, name)| Entry::Choice(*id, name.clone()))
                .collect();
            does = does
                .child(labelled().child(label("Recalls")).child(picker(
                    ("cue-snapshot", id),
                    info.snapshot_name(*snapshot),
                    entries,
                    *snapshot,
                    &act,
                    change_to(cue, |c, picked| {
                        if let CueAction::Snapshot { snapshot } = &mut c.action {
                            *snapshot = Some(picked);
                        }
                    }),
                )))
                .child(kit::hint(
                    "With a fade, parameters and gains glide there; bypasses, mutes and MIDI \
                     change at once.",
                ));
        }
        CueAction::Gain {
            chain,
            input_gain_db,
            output_gain_db,
            mute,
        } => {
            does = does.child(labelled().child(label("Chain")).child(picker(
                ("cue-gain-chain", id),
                info.chain_name(*chain),
                chain_choices(info),
                Some(*chain),
                &act,
                change_to(cue, |c, picked| {
                    if let CueAction::Gain { chain, .. } = &mut c.action {
                        *chain = picked;
                    }
                }),
            )));
            fn gain(c: &mut Cue, output: bool) -> Option<&mut Option<f32>> {
                match &mut c.action {
                    CueAction::Gain {
                        input_gain_db,
                        output_gain_db,
                        ..
                    } => Some(if output {
                        output_gain_db
                    } else {
                        input_gain_db
                    }),
                    _ => None,
                }
            }
            for (name, output, value) in [
                ("Input gain", false, *input_gain_db),
                ("Output gain", true, *output_gain_db),
            ] {
                let mut row = line().child(kit::check(
                    (
                        if output {
                            "cue-output-gain"
                        } else {
                            "cue-input-gain"
                        },
                        id,
                    ),
                    value.is_some(),
                    name,
                    &act,
                    change_to(cue, move |c, set: bool| {
                        if let Some(value) = gain(c, output) {
                            *value = set.then_some(0.0);
                        }
                    }),
                ));
                if let Some(db) = value {
                    row = row
                        .child(db_stepper(
                            f,
                            format!("cue-gain-{}-{id}", if output { "out" } else { "in" }),
                            db,
                            &name.to_lowercase(),
                            change_to(cue, move |c, db| {
                                if let Some(value) = gain(c, output) {
                                    *value = Some(db);
                                }
                            }),
                        ))
                        .child(kit::hint("dB"));
                }
                does = does.child(row);
            }
            does = does.child(labelled().child(label("Mute")).child(tri_state(
                format!("cue-gain-mute-{id}"),
                *mute,
                "Mute",
                "Unmute",
                &act,
                change_to(cue, |c, picked| {
                    if let CueAction::Gain { mute, .. } = &mut c.action {
                        *mute = picked;
                    }
                }),
            )));
        }
        CueAction::PluginSnapshot {
            slot,
            snapshot,
            params,
        } => {
            let plugins = info
                .plugins
                .iter()
                .map(|(id, name)| Entry::Choice(*id, name.clone()))
                .collect();
            does = does.child(labelled().child(label("Plugin")).child(picker(
                ("cue-plugin", id),
                info.target_name(CueTarget::Plugin { slot: *slot }),
                plugins,
                Some(*slot),
                &act,
                change_to(cue, |c, picked| {
                    if let CueAction::PluginSnapshot {
                        slot,
                        snapshot,
                        params,
                    } = &mut c.action
                    {
                        if picked != *slot {
                            *slot = picked;
                            *snapshot = None;
                            *params = None;
                        }
                    }
                }),
            )));
            let own: &[(PluginSnapshotId, String)] = info
                .plugin_snapshots
                .iter()
                .find(|(s, _)| *s == *slot)
                .map_or(&[], |(_, list)| list.as_slice());
            let mut entries = Vec::new();
            if own.is_empty() {
                entries.push(Entry::Note(
                    "This plugin has no snapshots: store one from its menu",
                ));
            }
            entries.extend(
                own.iter()
                    .map(|(id, name)| Entry::Choice(*id, name.clone())),
            );
            does = does
                .child(labelled().child(label("Recalls")).child(picker(
                    ("cue-plugin-snapshot", id),
                    info.plugin_snapshot_name(*slot, *snapshot),
                    entries,
                    *snapshot,
                    &act,
                    change_to(cue, |c, picked| {
                        if let CueAction::PluginSnapshot { snapshot, .. } = &mut c.action {
                            *snapshot = Some(picked);
                        }
                    }),
                )))
                .child(labelled().child(label("Parameters")).child(choice(
                    format!("cue-plugin-params-{id}"),
                    params.is_some(),
                    &[
                        (false, "All", "Everything the snapshot holds"),
                        (true, "Some", "Only the parameters ticked below"),
                    ],
                    &act,
                    change_to(cue, |c, some: bool| {
                        if let CueAction::PluginSnapshot { params, .. } = &mut c.action {
                            *params = some.then(Vec::new);
                        }
                    }),
                )));
            if let Some(chosen) = params {
                if info.params.is_empty() {
                    does = does.child(kit::hint("The plugin is missing or has no parameters."));
                }
                let ticks: Vec<AnyElement> = info
                    .params
                    .iter()
                    .map(|(param, name)| {
                        let param = *param;
                        kit::check(
                            ("cue-param", param as u64 + (id << 32)),
                            chosen.contains(&param),
                            name.clone(),
                            &act,
                            change_to(cue, move |c, on: bool| {
                                if let CueAction::PluginSnapshot {
                                    params: Some(chosen),
                                    ..
                                } = &mut c.action
                                {
                                    if on {
                                        if !chosen.contains(&param) {
                                            chosen.push(param);
                                            chosen.sort_unstable();
                                        }
                                    } else {
                                        chosen.retain(|p| *p != param);
                                    }
                                }
                            }),
                        )
                        .into_any_element()
                    })
                    .collect();
                does = does.child(
                    div()
                        .id(("cue-params", id))
                        .max_h(px(220.0))
                        .overflow_y_scroll()
                        .child(kit::column().children(ticks)),
                );
            }
            does = does.child(kit::hint(
                "With a fade, parameters glide there. With only some parameters, the \
                 plugin's full state is never loaded.",
            ));
        }
        CueAction::State {
            target,
            bypass,
            off,
            mute,
            midi_mute,
        } => {
            does = does
                .child(labelled().child(label("Of")).child(picker(
                    ("cue-state-target", id),
                    info.target_name(*target),
                    target_choices(info),
                    Some(*target),
                    &act,
                    change_to(cue, |c, picked| {
                        if let CueAction::State { target, .. } = &mut c.action {
                            *target = picked;
                        }
                    }),
                )))
                .child(labelled().child(label("Bypass")).child(tri_state(
                    format!("cue-state-bypass-{id}"),
                    *bypass,
                    "Bypass",
                    "In",
                    &act,
                    change_to(cue, |c, picked| {
                        if let CueAction::State { bypass, .. } = &mut c.action {
                            *bypass = picked;
                        }
                    }),
                )));
            if matches!(target, CueTarget::Plugin { .. }) {
                does = does.child(labelled().child(label("Processing")).child(tri_state(
                    format!("cue-state-off-{id}"),
                    *off,
                    "Off",
                    "On",
                    &act,
                    change_to(cue, |c, picked| {
                        if let CueAction::State { off, .. } = &mut c.action {
                            *off = picked;
                        }
                    }),
                )));
            }
            does = does
                .child(labelled().child(label("Mute")).child(tri_state(
                    format!("cue-state-mute-{id}"),
                    *mute,
                    "Mute",
                    "Unmute",
                    &act,
                    change_to(cue, |c, picked| {
                        if let CueAction::State { mute, .. } = &mut c.action {
                            *mute = picked;
                        }
                    }),
                )))
                .child(labelled().child(label("MIDI mute")).child(tri_state(
                    format!("cue-state-midi-mute-{id}"),
                    *midi_mute,
                    "Mute",
                    "Unmute",
                    &act,
                    change_to(cue, |c, picked| {
                        if let CueAction::State { midi_mute, .. } = &mut c.action {
                            *midi_mute = picked;
                        }
                    }),
                )));
        }
        CueAction::MidiMute { targets } => {
            does = does.child(kit::hint(
                "Held notes ring on: a keyboard player moves from one sound to another.",
            ));
            for (index, switch) in targets.iter().enumerate() {
                does = does.child(
                    line()
                        .child(picker(
                            ("cue-mute-target", (id << 16) + index as u64),
                            info.target_name(switch.target),
                            target_choices(info),
                            Some(switch.target),
                            &act,
                            change_to(cue, move |c, picked| {
                                if let CueAction::MidiMute { targets } = &mut c.action {
                                    if let Some(switch) = targets.get_mut(index) {
                                        switch.target = picked;
                                    }
                                }
                            }),
                        ))
                        .child(choice(
                            format!("cue-mute-switch-{id}-{index}"),
                            Some(switch.mute),
                            &[(Some(true), "Mute", ""), (Some(false), "Unmute", "")],
                            &act,
                            change_to(cue, move |c, picked: Option<bool>| {
                                if let CueAction::MidiMute { targets } = &mut c.action {
                                    if let Some(switch) = targets.get_mut(index) {
                                        switch.mute = picked.unwrap_or(true);
                                    }
                                }
                            }),
                        ))
                        .child(
                            Pill::new(("cue-mute-remove", (id << 16) + index as u64), "Remove")
                                .kind(Kind::Ghost)
                                .on_click(act.click_with(change(cue, move |c| {
                                    if let CueAction::MidiMute { targets } = &mut c.action {
                                        if index < targets.len() {
                                            targets.remove(index);
                                        }
                                    }
                                }))),
                        ),
                );
            }
            // The chains, then the plugins, each muted to begin with.
            let mut entries: Vec<Entry<CueTarget>> = info
                .chains
                .iter()
                .map(|(id, name)| Entry::Choice(CueTarget::Chain { chain: *id }, name.clone()))
                .collect();
            entries.extend(
                info.plugins
                    .iter()
                    .map(|(id, name)| Entry::Choice(CueTarget::Plugin { slot: *id }, name.clone())),
            );
            does = does.child(kit::row().child(picker(
                ("cue-mute-add", id),
                "Add chain or plugin",
                entries,
                None,
                &act,
                change_to(cue, |c, target| {
                    if let CueAction::MidiMute { targets } = &mut c.action {
                        targets.push(MuteSwitch { target, mute: true });
                    }
                }),
            )));
        }
        CueAction::MidiRoutes { routes } => {
            for (index, switch) in routes.iter().enumerate() {
                let name = info
                    .routes
                    .iter()
                    .find(|(id, _)| *id == switch.route)
                    .map_or("a route that is gone".to_string(), |(_, n)| n.clone());
                does = does.child(
                    line()
                        .child(
                            kit::check(
                                ("cue-route", (id << 16) + index as u64),
                                switch.enabled,
                                name,
                                &act,
                                change_to(cue, move |c, on: bool| {
                                    if let CueAction::MidiRoutes { routes } = &mut c.action {
                                        if let Some(switch) = routes.get_mut(index) {
                                            switch.enabled = on;
                                        }
                                    }
                                }),
                            )
                            .tooltip(kit::tooltip_text(
                                "Ticked: switched on; not ticked: switched off",
                            )),
                        )
                        .child(
                            Pill::new(("cue-route-remove", (id << 16) + index as u64), "Remove")
                                .kind(Kind::Ghost)
                                .on_click(act.click_with(change(cue, move |c| {
                                    if let CueAction::MidiRoutes { routes } = &mut c.action {
                                        if index < routes.len() {
                                            routes.remove(index);
                                        }
                                    }
                                }))),
                        ),
                );
            }
            let add: AnyElement = if info.routes.is_empty() {
                Pill::new(("cue-route-add", id), "Add MIDI route")
                    .enabled(false)
                    .tooltip("There are no MIDI routes yet (Setup → MIDI routing)")
                    .into_any_element()
            } else {
                picker(
                    ("cue-route-add", id),
                    "Add MIDI route",
                    info.routes
                        .iter()
                        .map(|(id, name)| Entry::Choice(*id, name.clone()))
                        .collect(),
                    None,
                    &act,
                    change_to(cue, |c, route| {
                        if let CueAction::MidiRoutes { routes } = &mut c.action {
                            routes.push(RouteSwitch {
                                route,
                                enabled: true,
                            });
                        }
                    }),
                )
                .into_any_element()
            };
            does = does.child(kit::row().child(add));
        }
        CueAction::Tempo {
            bpm,
            time_signature,
        } => {
            does = does
                .child(
                    labelled()
                        .child(label("Tempo"))
                        .child(figure_stepper(
                            f,
                            format!("cue-tempo-{id}"),
                            (*bpm * 10.0).round() as i32,
                            200..=4000,
                            "the tempo",
                            |t| format!("{:.1}", t as f64 / 10.0),
                            parse_bpm,
                            change_to(cue, |c, tenths: i32| {
                                if let CueAction::Tempo { bpm, .. } = &mut c.action {
                                    *bpm = tenths as f64 / 10.0;
                                }
                            }),
                        ))
                        .child(kit::hint("bpm")),
                )
                .child(kit::row().child(kit::check(
                    ("cue-tempo-signature", id),
                    time_signature.is_some(),
                    "Also set the time signature",
                    &act,
                    change_to(cue, |c, sets: bool| {
                        if let CueAction::Tempo { time_signature, .. } = &mut c.action {
                            *time_signature = sets.then(TimeSignature::default);
                        }
                    }),
                )));
            if let Some(signature) = time_signature {
                let mut row = labelled()
                    .child(label("Time signature"))
                    .child(figure_stepper(
                        f,
                        format!("cue-tempo-num-{id}"),
                        signature.num as i32,
                        1..=32,
                        "beats in a bar",
                        |n| n.to_string(),
                        |t| t.parse().ok(),
                        change_to(cue, |c, num: i32| {
                            if let CueAction::Tempo {
                                time_signature: Some(signature),
                                ..
                            } = &mut c.action
                            {
                                signature.num = num as u16;
                            }
                        }),
                    ))
                    .child(kit::body("over"));
                for den in super::transport::DENOMINATORS {
                    let text = den.to_string();
                    row = row.child(
                        kit::toggle_chip(
                            ("cue-tempo-den", (id << 8) + den as u64),
                            den == signature.den,
                            text.clone(),
                        )
                        .tooltip(kit::tooltip_text(format!("{text} to a beat")))
                        .on_click(act.click_with(change(cue, move |c| {
                            if let CueAction::Tempo {
                                time_signature: Some(signature),
                                ..
                            } = &mut c.action
                            {
                                signature.den = den;
                            }
                        }))),
                    );
                }
                does = does.child(row);
            }
        }
        CueAction::AudioRoute {
            chain,
            input,
            output,
        } => {
            does = does
                .child(labelled().child(label("Chain")).child(picker(
                    ("cue-patch-chain", id),
                    info.chain_name(*chain),
                    chain_choices(info),
                    Some(*chain),
                    &act,
                    change_to(cue, |c, picked| {
                        if let CueAction::AudioRoute { chain, .. } = &mut c.action {
                            *chain = picked;
                        }
                    }),
                )))
                .child(patch_editor(f, cue, "Input", false, *input))
                .child(patch_editor(f, cue, "Output", true, *output));
        }
        CueAction::ControllerMap { map } => {
            let current = map
                .and_then(|id| info.controller_maps.iter().find(|(m, _)| *m == id))
                .map_or("No map".to_string(), |(_, n)| n.clone());
            let mut entries = vec![Entry::Choice(None, "No map".to_string())];
            entries.extend(
                info.controller_maps
                    .iter()
                    .map(|(id, name)| Entry::Choice(Some(*id), name.clone())),
            );
            does = does
                .child(labelled().child(label("Controls follow")).child(picker(
                    ("cue-controller-map", id),
                    current,
                    entries,
                    Some(*map),
                    &act,
                    change_to(cue, |c, picked| {
                        if let CueAction::ControllerMap { map } = &mut c.action {
                            *map = picked;
                        }
                    }),
                )))
                .child(kit::hint(
                    "The same hardware drives something else from here on: maps are made in \
                     Setup → Controllers.",
                ));
        }
        CueAction::SendOsc {
            destination,
            message,
        } => {
            let current = destination
                .and_then(|id| info.osc_destinations.iter().find(|(d, _)| *d == id))
                .map_or("Choose a destination".to_string(), |(_, n)| n.clone());
            let mut entries = Vec::new();
            if info.osc_destinations.is_empty() {
                entries.push(Entry::Note("Add destinations in Setup → OSC"));
            }
            entries.extend(
                info.osc_destinations
                    .iter()
                    .map(|(id, name)| Entry::Choice(*id, name.clone())),
            );
            let field = line_field(
                f,
                ("cue-osc-message", id),
                message,
                "/address 1 0.5 \"text\"",
                true,
            )
            .on_change(
                f,
                change_to(cue, |c, text: String| {
                    if let CueAction::SendOsc { message, .. } = &mut c.action {
                        *message = text;
                    }
                }),
            );
            does = does
                .child(labelled().child(label("To")).child(picker(
                    ("cue-osc-destination", id),
                    current,
                    entries,
                    *destination,
                    &act,
                    change_to(cue, |c, picked| {
                        if let CueAction::SendOsc { destination, .. } = &mut c.action {
                            *destination = Some(picked);
                        }
                    }),
                )))
                .child(
                    sized(field.element(f.cx))
                        .font_family(theme::MONO)
                        .text_size(px(MONO_SIZE)),
                )
                .child(match olh_core::osc::parse_message(message) {
                    Ok(parsed) => kit::hint(format!(
                        "Sends {parsed}. 1 is a whole number, 1.0 a decimal, \"text\" text."
                    )),
                    Err(err) => problem_text(err),
                });
        }
        CueAction::SendMidi { port, messages } => {
            let entries = info
                .outputs
                .iter()
                .map(|name| Entry::Choice(name.clone(), name.clone()))
                .collect();
            let field = area_field(f, ("cue-midi-messages", id), messages, "C0 05; B0 07 64", 3)
                .on_change(
                    f,
                    change_to(cue, |c, text: String| {
                        if let CueAction::SendMidi { messages, .. } = &mut c.action {
                            *messages = text;
                        }
                    }),
                );
            does = does
                .child(labelled().child(label("To")).child(picker(
                    ("cue-midi-port", id),
                    if port.is_empty() {
                        "Choose an output".to_string()
                    } else {
                        port.clone()
                    },
                    entries,
                    Some(port.clone()),
                    &act,
                    change_to(cue, |c, picked: String| {
                        if let CueAction::SendMidi { port, .. } = &mut c.action {
                            *port = picked;
                        }
                    }),
                )))
                .child(
                    field
                        .element(f.cx)
                        .font_family(theme::MONO)
                        .text_size(px(MONO_SIZE)),
                )
                .child(match cues::parse_midi_messages(messages) {
                    Ok(parsed) => kit::hint(match parsed.len() {
                        1 => "1 message, in hexadecimal; separate messages with ;".to_string(),
                        n => format!("{n} messages, in hexadecimal; separate messages with ;"),
                    }),
                    Err(problem) => kit::notice(
                        Tone::Caution,
                        kit::text_row()
                            .child(kit::led(Led::Caution))
                            .child(kit::body(problem)),
                    ),
                });
        }
        CueAction::Note => {
            does = does.child(kit::hint(
                "A note does nothing: its name is a reminder for whoever runs the show.",
            ));
        }
    }
    does
}

// --- fields that act as they are typed into -----------------------------------------

/// What a field does with what is typed: the interface's state, the app's
/// actions, and the text.
type TextHandler = Rc<dyn Fn(&mut UiState, &mut Vec<Action>, String)>;

/// A text field that hands what is typed to the app as actions, as it is
/// typed (a kit field changes only the interface's state), and can act on
/// Return and when it is left. The cue editor's fields apply every change
/// as it is made; the plugin windows use it to finish a rename when the
/// field is left.
pub(super) struct LiveField<M: InputModeKind + 'static> {
    bound: Entity<Live<M>>,
    /// Made this frame: it has just appeared.
    pub fresh: bool,
}

struct Live<M: InputModeKind + 'static> {
    input: Entity<InputBaseState<M>>,
    act: Act,
    fresh: bool,
    on_change: Option<TextHandler>,
    on_enter: Option<TextHandler>,
    on_blur: Option<TextHandler>,
    _subscription: Subscription,
}

fn live_field<M: InputModeKind + 'static>(
    f: &mut Frame,
    id: impl Into<ElementId>,
    value: &str,
    sync: bool,
    make: impl FnOnce(&mut Window, &mut Context<InputBaseState<M>>) -> InputBaseState<M>,
) -> LiveField<M> {
    let act = f.act.clone();
    let bound = f.window.use_keyed_state(id, f.cx, move |window, cx| {
        let input = cx.new(|cx| make(window, cx));
        let subscription = cx.subscribe(
            &input,
            |live: &mut Live<M>, input, event: &InputEvent, cx| {
                let handler = match event {
                    InputEvent::Change => live.on_change.clone(),
                    InputEvent::PressEnter { .. } => live.on_enter.clone(),
                    InputEvent::Blur => live.on_blur.clone(),
                    _ => None,
                };
                if let Some(handler) = handler {
                    let typed = input.read(cx).value().to_string();
                    live.act
                        .update(cx, move |state, actions| handler(state, actions, typed));
                }
            },
        );
        Live {
            input,
            act,
            fresh: true,
            on_change: None,
            on_enter: None,
            on_blur: None,
            _subscription: subscription,
        }
    });
    let fresh = bound.update(f.cx, |live, _| {
        live.on_change = None;
        live.on_enter = None;
        live.on_blur = None;
        std::mem::replace(&mut live.fresh, false)
    });
    if sync {
        let input = bound.read(f.cx).input.clone();
        if input.read(f.cx).value().as_ref() != value {
            let value = value.to_string();
            let window = &mut *f.window;
            input.update(f.cx, |i, cx| i.set_value(value, window, cx));
        }
    }
    LiveField { bound, fresh }
}

/// A single-line [`LiveField`] showing `value`; with `sync`, a change made
/// elsewhere shows in it.
pub(super) fn line_field(
    f: &mut Frame,
    id: impl Into<ElementId>,
    value: &str,
    placeholder: &str,
    sync: bool,
) -> LiveField<InputMode> {
    let placeholder: SharedString = placeholder.to_string().into();
    let initial: SharedString = value.to_string().into();
    live_field(f, id, value, sync, move |window, cx| {
        InputState::new(window, cx)
            .placeholder(placeholder)
            .default_value(initial)
    })
}

/// A [`LiveField`] of several lines, `rows` tall.
fn area_field(
    f: &mut Frame,
    id: impl Into<ElementId>,
    value: &str,
    placeholder: &str,
    rows: usize,
) -> LiveField<TextareaMode> {
    let placeholder: SharedString = placeholder.to_string().into();
    let initial: SharedString = value.to_string().into();
    live_field(f, id, value, true, move |window, cx| {
        TextareaState::new(window, cx)
            .rows(rows)
            .placeholder(placeholder)
            .default_value(initial)
    })
}

impl<M: InputModeKind + 'static> LiveField<M> {
    fn handler(
        self,
        f: &mut Frame,
        set: impl FnOnce(&mut Live<M>, TextHandler),
        handler: impl Fn(&mut UiState, &mut Vec<Action>, String) + 'static,
    ) -> Self {
        let handler: TextHandler = Rc::new(handler);
        self.bound.update(f.cx, |live, _| set(live, handler));
        self
    }

    /// What each change does, with all that is typed.
    pub(super) fn on_change(
        self,
        f: &mut Frame,
        handler: impl Fn(&mut UiState, &mut Vec<Action>, String) + 'static,
    ) -> Self {
        self.handler(f, |live, h| live.on_change = Some(h), handler)
    }

    /// What Return does.
    pub(super) fn on_enter(
        self,
        f: &mut Frame,
        handler: impl Fn(&mut UiState, &mut Vec<Action>, String) + 'static,
    ) -> Self {
        self.handler(f, |live, h| live.on_enter = Some(h), handler)
    }

    /// What leaving the field does.
    pub(super) fn on_blur(
        self,
        f: &mut Frame,
        handler: impl Fn(&mut UiState, &mut Vec<Action>, String) + 'static,
    ) -> Self {
        self.handler(f, |live, h| live.on_blur = Some(h), handler)
    }

    /// What the field edits.
    fn input(&self, cx: &gpui_kit::App) -> Entity<InputBaseState<M>> {
        self.bound.read(cx).input.clone()
    }

    /// Set what is typed in the middle of the field.
    fn centered(self, f: &mut Frame) -> Self {
        let input = self.bound.read(f.cx).input.clone();
        input.update(f.cx, |i, cx| i.set_text_align(TextAlign::Center, cx));
        self
    }

    /// Give the field the keyboard, with what is in it selected.
    pub(super) fn focus(self, f: &mut Frame) -> Self {
        let input = self.bound.read(f.cx).input.clone();
        let window = &mut *f.window;
        input.update(f.cx, |i, cx| {
            i.focus(window, cx);
            i.select_all(window, cx);
        });
        self
    }
}

impl LiveField<InputMode> {
    /// The field, to put on screen.
    pub(super) fn element(&self, cx: &gpui_kit::App) -> Input {
        Input::new(&self.bound.read(cx).input)
    }
}

impl LiveField<TextareaMode> {
    /// The field, to put on screen.
    fn element(&self, cx: &gpui_kit::App) -> Textarea {
        Textarea::new(&self.bound.read(cx).input)
    }
}

/// A field a fingertip high.
pub(super) fn sized(input: Input) -> Input {
    Styled::h(input, px(theme::TOUCH)).text_size(px(theme::SIZE_BODY))
}

// --- steppers whose figure is dragged or typed into -----------------------------------

/// What a stepper's figure is dragged with: which stepper, the figure when
/// it was pressed, and where across the window it was pressed.
struct FigureDrag {
    id: SharedString,
    from: i32,
    pressed_at: Rc<Cell<Pixels>>,
}

/// What a stepper does with a new value.
type StepHandler = Rc<dyn Fn(&mut UiState, &mut Vec<Action>, i32)>;

/// How far the pointer moves for one step when a figure is dragged.
const PIXELS_PER_STEP: f32 = 4.0;

/// The value a figure dragged `moved` pixels sideways from `from` reaches.
fn dragged_value(from: i32, moved: f32, range: &RangeInclusive<i32>) -> i32 {
    let steps = (moved / PIXELS_PER_STEP).round() as i32;
    from.saturating_add(steps)
        .clamp(*range.start(), *range.end())
}

/// A whole number stepped with − and +, each a fingertip, the figure
/// between them dragged sideways or clicked and typed into (Return or
/// leaving the field sets it, Escape leaves it as it was). `text` shows a
/// value, `parse` reads one typed; `step` runs with the new value, kept
/// within `range`.
#[allow(clippy::too_many_arguments)]
fn figure_stepper(
    f: &mut Frame,
    id: impl Into<SharedString>,
    value: i32,
    range: RangeInclusive<i32>,
    spoken: &str,
    text: impl Fn(i32) -> String,
    parse: impl Fn(&str) -> Option<i32> + 'static,
    step: impl Fn(&mut UiState, &mut Vec<Action>, i32) + 'static,
) -> Div {
    let id: SharedString = id.into();
    let (low, high) = (*range.start(), *range.end());
    let step: StepHandler = Rc::new(step);
    let editing = f
        .window
        .use_keyed_state(
            ElementId::from(SharedString::from(format!("{id}-editing"))),
            f.cx,
            |_, _| Rc::new(Cell::new(false)),
        )
        .read(f.cx)
        .clone();

    let button = |index: usize, glyph: Glyph, name: String, to: i32| {
        let step = step.clone();
        let act = f.act.clone();
        IconButton::new((id.clone(), index), glyph, name)
            .enabled(to != value && (low..=high).contains(&to))
            .on_click(move |_, _, cx| {
                let step = step.clone();
                act.update(cx, move |state, actions| step(state, actions, to))
            })
    };
    let lower = button(
        0,
        Glyph::Minus,
        format!("Lower {spoken}"),
        value.saturating_sub(1).max(low),
    );
    let raise = button(
        1,
        Glyph::Plus,
        format!("Raise {spoken}"),
        value.saturating_add(1).min(high),
    );

    let figure = if editing.get() {
        let parse = Rc::new(parse);
        let commit: TextHandler = {
            let (editing, step) = (editing.clone(), step.clone());
            Rc::new(move |state, actions, typed| {
                // Once, whether by Return or by leaving the field.
                if !editing.replace(false) {
                    return;
                }
                if let Some(to) = parse(typed.trim()) {
                    let to = to.clamp(low, high);
                    if to != value {
                        step(state, actions, to);
                    }
                }
            })
        };
        let (on_enter, on_blur) = (commit.clone(), commit.clone());
        let field = line_field(f, format!("{id}-field"), &text(value), "", false)
            .on_enter(f, move |state, actions, typed| {
                on_enter(state, actions, typed)
            })
            .on_blur(f, move |state, actions, typed| {
                on_blur(state, actions, typed)
            });
        let field = if field.fresh {
            field.centered(f).focus(f)
        } else {
            field
        };
        let (act, cancel) = (f.act.clone(), editing.clone());
        let (outside_act, input) = (f.act.clone(), field.input(f.cx));
        div()
            .w(px(kit::STEPPER_FIGURE))
            .h(px(theme::TOUCH))
            .flex()
            .items_center()
            // A press anywhere else sets what is typed, as leaving the
            // field does.
            .on_mouse_down_out(move |_, _, cx| {
                let typed = input.read(cx).value().to_string();
                let commit = commit.clone();
                outside_act.update(cx, move |state, actions| commit(state, actions, typed));
            })
            .on_key_down(move |event: &KeyDownEvent, _, cx| {
                if event.keystroke.key == "escape" {
                    cancel.set(false);
                    act.state(cx, |_| {});
                    cx.stop_propagation();
                }
            })
            .child(
                field
                    .element(f.cx)
                    .appearance(false)
                    .font_family(theme::MONO)
                    .text_size(px(MONO_SIZE))
                    .px(px(2.0))
                    .w(px(kit::STEPPER_FIGURE)),
            )
            .into_any_element()
    } else {
        let (act, start) = (f.act.clone(), editing.clone());
        let (drag_act, drag_step, drag_id) = (f.act.clone(), step.clone(), id.clone());
        let range = low..=high;
        let pressed_at = Rc::new(Cell::new(px(0.0)));
        let press = pressed_at.clone();
        div()
            .id(id.clone())
            .w(px(kit::STEPPER_FIGURE))
            .h(px(theme::TOUCH))
            .flex()
            .items_center()
            .justify_center()
            .cursor(CursorStyle::ResizeLeftRight)
            .child(kit::figure(text(value)))
            .tooltip(kit::tooltip_text(format!(
                "{spoken}: drag sideways, or click and type"
            )))
            .on_click(move |_, _, cx| {
                start.set(true);
                act.state(cx, |_| {});
            })
            .on_mouse_down(MouseButton::Left, move |event, _, _| {
                press.set(event.position.x)
            })
            .on_drag(
                FigureDrag {
                    id: id.clone(),
                    from: value,
                    pressed_at,
                },
                |_: &FigureDrag, _, _, cx| cx.new(|_| kit::NoGhost),
            )
            .on_drag_move::<FigureDrag>(move |event, _, cx| {
                let drag = event.drag(cx);
                if drag.id != drag_id {
                    return;
                }
                let moved = (event.event.position.x - drag.pressed_at.get()) / px(1.0);
                let to = dragged_value(drag.from, moved, &range);
                if to != value {
                    let step = drag_step.clone();
                    drag_act.update(cx, move |state, actions| step(state, actions, to));
                }
            })
            .into_any_element()
    };
    kit::row()
        .flex_none()
        .rounded_full()
        .bg(theme::ROW)
        .child(lower)
        .child(figure)
        .child(raise)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seconds_read_simply() {
        assert_eq!(seconds_text(0.0), "0 s");
        assert_eq!(seconds_text(2.5), "2.5 s");
        assert_eq!(seconds_text(3.04), "3 s");
        assert_eq!(seconds_text(12.0), "12 s");
    }

    #[test]
    fn cues_describe_what_they_do_and_when() {
        let info = CueInfo {
            lists: &[],
            armed: None,
            places: Vec::new(),
            running: HashSet::new(),
            chains: vec![(ChainId(1), "Vox".into())],
            plugins: vec![(SlotId(4), "Comp · Vox".into())],
            snapshots: vec![(SnapshotId(2), "Verse".into())],
            plugin_snapshots: vec![(SlotId(4), vec![(PluginSnapshotId(5), "Soft".into())])],
            params: &[],
            routes: Vec::new(),
            osc_destinations: Vec::new(),
            controller_maps: Vec::new(),
            outputs: &[],
        };
        let plugin = Cue::new(
            CueId(6),
            "",
            CueAction::PluginSnapshot {
                slot: SlotId(4),
                snapshot: Some(PluginSnapshotId(5)),
                params: Some(vec![0, 1]),
            },
        );
        assert_eq!(
            cue_detail(&plugin, &info),
            "Recalls Soft on Comp · Vox, 2 parameters"
        );
        let mut cue = Cue::new(
            CueId(3),
            "",
            CueAction::Snapshot {
                snapshot: Some(SnapshotId(2)),
            },
        );
        assert_eq!(cue_detail(&cue, &info), "Recalls Verse");
        cue.pre_wait = 1.0;
        cue.fade = 2.5;
        cue.post_wait = 3.0;
        assert_eq!(
            cue_detail(&cue, &info),
            "Recalls Verse · wait 1 s · fade 2.5 s · then 3 s"
        );
        let gone = Cue::new(
            CueId(4),
            "",
            CueAction::Gain {
                chain: ChainId(9),
                input_gain_db: None,
                output_gain_db: Some(-3.0),
                mute: None,
            },
        );
        assert_eq!(cue_detail(&gone, &info), "Gain of a chain that is gone");
    }

    #[test]
    fn typed_figures_are_read_as_they_are_shown() {
        assert_eq!(parse_seconds("2.5 s"), Some(25));
        assert_eq!(parse_seconds("2,5"), Some(25));
        assert_eq!(parse_seconds(" 3 "), Some(30));
        assert_eq!(parse_seconds("soon"), None);
        assert_eq!(parse_db("−6.0"), Some(-60));
        assert_eq!(parse_db("-3.5 dB"), Some(-35));
        assert_eq!(parse_db("2"), Some(20));
        assert_eq!(parse_db("loud"), None);
        assert_eq!(parse_bpm("120.04"), Some(1200));
        assert_eq!(parse_bpm("inf"), None);
        assert_eq!(db_text(-60), "−6.0");
        assert_eq!(db_text(15), "1.5");
        assert_eq!(db_text(0), "0.0");
    }

    #[test]
    fn a_dragged_figure_moves_a_step_every_few_pixels_and_stays_in_range() {
        assert_eq!(dragged_value(10, 0.0, &(0..=20)), 10);
        assert_eq!(dragged_value(10, 8.0, &(0..=20)), 12);
        assert_eq!(dragged_value(10, -4.0, &(0..=20)), 9);
        assert_eq!(dragged_value(10, 400.0, &(0..=20)), 20);
        assert_eq!(dragged_value(10, -400.0, &(0..=20)), 0);
    }

    #[test]
    fn patch_changes_are_told_apart() {
        assert_eq!(patch_kind(PatchChange::Unchanged), 0);
        assert_eq!(patch_kind(PatchChange::Off), 1);
        assert_eq!(patch_kind(PatchChange::Channel(3)), 2);
    }
}
