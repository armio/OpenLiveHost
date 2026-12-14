//! The show column: the cue list with its GO button, and the snapshots the
//! cues recall.

use std::cell::Cell;
use std::rc::Rc;

use olh_core::session::{CueId, RecallMode, Snapshot, SnapshotFolderId, SnapshotId};
use olh_core::{
    ControlTarget, NewPluginFilter, SnapshotFilter, SnapshotFolder, SnapshotItem, SnapshotOptions,
    UnknownPlugins,
};

use super::kit::{self, Glyph, Led, Pill};
use super::snapshot_filter::FilterTarget;
use super::{drag, theme, Action, UiState};

use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::{DropdownMenu, PopupMenu, PopupMenuItem};
use gpui_kit::component::scroll::ScrollableElement;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    canvas, div, px, Anchor, AnyElement, App as Gpui, AppContext, Bounds, Context, Div, ElementId,
    Entity, FocusHandle, InteractiveElement, IntoElement, KeyDownEvent, MouseButton, ParentElement,
    Pixels, SharedString, StatefulInteractiveElement, Styled, Subscription, Window,
};

use crate::ui::act::{Act, Frame};

/// A step of the armed cue list, as the show column lists it.
pub struct ShowCue {
    pub id: CueId,
    pub title: String,
    /// Its number, shown in a column of its own; may be empty.
    pub number: String,
    /// Its name (or what it does, with neither a name nor a number).
    pub name: String,
    /// How deep inside groups stepped into it is.
    pub depth: usize,
    /// What it does, in a few words.
    pub detail: String,
    /// Still waiting to finish something, or fading.
    pub running: bool,
}

pub struct ShowInfo<'a> {
    pub snapshots: &'a [Snapshot],
    /// The list as it is shown: snapshots, and folders with theirs.
    pub items: &'a [SnapshotItem],
    pub folders: &'a [SnapshotFolder],
    pub options: SnapshotOptions,
    /// The armed cue list: its name and steps, the one GO fires next and
    /// the one fired last.
    pub cue_list: Option<&'a str>,
    pub cues: &'a [ShowCue],
    pub next_cue: Option<CueId>,
    pub last_cue: Option<CueId>,
    /// Some cue is still waiting or fading: Stop cues has something to stop.
    pub cues_running: bool,
    /// The snapshot recalled last, from the list, a cue or a MIDI control.
    pub last_recalled: Option<SnapshotId>,
    pub recall_mode: RecallMode,
}

impl ShowInfo<'_> {
    fn snapshot(&self, id: SnapshotId) -> Option<&Snapshot> {
        self.snapshots.iter().find(|s| s.id == id)
    }
}

/// Height of a card's heading: its name, and the button for its menu.
const HEADING: f32 = theme::TOUCH;
/// GO is the largest thing on screen that is pressed.
const GO_HEIGHT: f32 = 52.0;
/// A cue's name, and the destinations buttons name: larger than body text,
/// so a cue is read at a glance.
const CUE_NAME_SIZE: f32 = 15.0;
/// The column cue numbers stand in.
const CUE_NUMBER: f32 = 28.0;
/// A cue or snapshot row, and the gap to the next one.
const ROW: f32 = theme::ROW_HEIGHT;
const ROW_GAP: f32 = 4.0;
/// A card's own padding, top and bottom together.
const CARD_PAD: f32 = 2.0 * theme::PAD;
/// The least the snapshots card needs: its heading, a row, the line that
/// says what was recalled last and what is selected, and its two rows of
/// controls. (A second row would no longer fit a 1280 by 800 window; the
/// list scrolls.)
const SNAPSHOTS_MIN: f32 = CARD_PAD
    + HEADING
    + theme::TOUCH_GAP
    + ROW
    + theme::TOUCH_GAP
    + (2.0 * theme::TOUCH + theme::TOUCH_GAP)
    + RECALL_STATUS;
/// The line over the recall buttons that says what was recalled last and
/// what is selected, with the gap under it.
const RECALL_STATUS: f32 = 20.0 + 6.0;
/// What the cue card holds besides its rows: its heading and GO.
const CUES_FIXED: f32 = CARD_PAD + HEADING + theme::TOUCH_GAP + GO_HEIGHT + theme::TOUCH_GAP;
/// The least the cue card needs: one row under GO.
const CUES_MIN: f32 = CUES_FIXED + ROW;

// Checked when the app is built: rows are a fingertip high and GO is larger
// still, and both cards fit the column of a 1280 by 800 window (about 470
// high) without scrolling.
const _: () = {
    assert!(ROW >= theme::TOUCH && GO_HEIGHT > theme::TOUCH);
    assert!(CUES_MIN + theme::GAP + SNAPSHOTS_MIN <= 470.0);
};

/// How the column's height is shared: `(cues, snapshots)`.
///
/// The cue list takes what it needs up to half the column, never so much
/// that the snapshots lose their controls. A column too short for both keeps
/// both at their least, and scrolls.
pub fn share_height(total: f32, cues: usize, gap: f32) -> (f32, f32) {
    let wanted = if cues == 0 {
        CUES_MIN
    } else {
        CUES_FIXED + cues as f32 * (ROW + ROW_GAP) - ROW_GAP
    };
    let cues_height = wanted
        .min(total * 0.5)
        .min(total - gap - SNAPSHOTS_MIN)
        .max(CUES_MIN);
    (cues_height, (total - gap - cues_height).max(SNAPSHOTS_MIN))
}

/// The snapshots card's height once the cue card has taken `cues_used`:
/// the rest of the column, or its least if that is less (the column then
/// scrolls).
pub fn snapshots_share(total: f32, cues_used: f32, gap: f32) -> f32 {
    (total - gap - cues_used).max(SNAPSHOTS_MIN)
}

/// A snapshot being dragged to another place in the list.
#[derive(Clone, Debug, PartialEq)]
pub struct CarriedSnapshot {
    pub id: SnapshotId,
    pub name: String,
}

/// Where a dragged snapshot would land: in the gap before line `gap` of a
/// folder, or of the list itself (the gap after the last is the length).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SnapshotDrop {
    pub folder: Option<SnapshotFolderId>,
    pub gap: usize,
}

/// Where a snapshot is: its folder (or none), its line there and how many
/// lines there are.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Placement {
    pub folder: Option<SnapshotFolderId>,
    pub index: usize,
    pub len: usize,
}

/// A line of the list as drawn, for working out where a drag lands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Line {
    /// A snapshot or a folder at this line of the list.
    Top(usize),
    /// A snapshot at this line of a folder.
    Member(SnapshotFolderId, usize),
    /// A folder's own line, with how many snapshots it has, at this line of
    /// the list: letting go on it puts the snapshot at its end.
    Folder(SnapshotFolderId, usize, usize),
}

impl Line {
    /// Letting go in the gap just above this line.
    fn gap_above(self) -> SnapshotDrop {
        match self {
            Line::Top(index) | Line::Folder(_, _, index) => SnapshotDrop {
                folder: None,
                gap: index,
            },
            Line::Member(folder, m) => SnapshotDrop {
                folder: Some(folder),
                gap: m,
            },
        }
    }

    /// Letting go on the line itself, for a folder: at its end.
    fn onto(self) -> Option<SnapshotDrop> {
        match self {
            Line::Folder(folder, members, _) => Some(SnapshotDrop {
                folder: Some(folder),
                gap: members,
            }),
            _ => None,
        }
    }
}

/// Where letting go over line `index` of `lines` puts a snapshot: in the
/// gap above it when the pointer is in its upper half, else in the gap
/// below it (above the next line, or at the end of the list).
fn drop_beside(lines: &[Line], top_len: usize, index: usize, lower_half: bool) -> SnapshotDrop {
    let line = if lower_half { index + 1 } else { index };
    lines.get(line).map_or(
        SnapshotDrop {
            folder: None,
            gap: top_len,
        },
        |line| line.gap_above(),
    )
}

/// The line a drop target puts a bar above (`Some(index)`), or `None` for
/// the bar after the last line. A target onto a folder rings it instead.
fn bar_above(lines: &[Line], target: SnapshotDrop) -> Option<usize> {
    lines.iter().position(|line| line.gap_above() == target)
}

/// The move letting go of a snapshot at `target` makes, if it moves.
fn drop_action(
    items: &[SnapshotItem],
    carried: &CarriedSnapshot,
    target: SnapshotDrop,
) -> Option<Action> {
    let from = items
        .iter()
        .enumerate()
        .find_map(|(index, item)| match item {
            SnapshotItem::Snapshot(id) if *id == carried.id => Some((None, index)),
            SnapshotItem::Folder(folder, members) => members
                .iter()
                .position(|id| *id == carried.id)
                .map(|m| (Some(*folder), m)),
            _ => None,
        })?;
    let same = from.0 == target.folder;
    let to = drag::landing(same.then_some(from.1), target.gap)?;
    Some(Action::MoveSnapshot(carried.id, target.folder, to))
}

/// What a filter leaves alone, in a sentence.
pub fn filter_summary(filter: &SnapshotFilter) -> String {
    let mut parts: Vec<String> = filter
        .skip
        .iter()
        .map(|p| p.label().to_lowercase())
        .collect();
    match filter.skip_chains.len() {
        0 => {}
        1 => parts.push("1 chain".into()),
        n => parts.push(format!("{n} chains")),
    }
    match filter.skip_plugins.len() {
        0 => {}
        1 => parts.push("1 plugin".into()),
        n => parts.push(format!("{n} plugins")),
    }
    if parts.is_empty() {
        "Recalls everything it stores".into()
    } else {
        format!("Leaves alone: {}", parts.join(", "))
    }
}

/// What a recall restores, in the words the heading and its menu use.
pub fn recall_mode_label(mode: RecallMode) -> &'static str {
    match mode {
        RecallMode::Parameters => "Parameters",
        RecallMode::FullState => "Full state",
    }
}

/// The name Store gives a new snapshot: what was typed, or else the next
/// number.
pub fn new_snapshot_name(typed: &str, count: usize) -> String {
    let name = typed.trim();
    if name.is_empty() {
        format!("Snapshot {}", count + 1)
    } else {
        name.to_string()
    }
}

/// Where the cue card is in the armed list: its name, and which step fired
/// last of how many.
pub fn cue_place(list: Option<&str>, last: Option<usize>, count: usize) -> Option<String> {
    match (list, last) {
        (Some(list), Some(index)) => Some(format!("{list} · {} of {count}", index + 1)),
        (Some(list), None) => Some(list.to_string()),
        (None, _) => None,
    }
}

// --- pieces the plugin list shares --------------------------------------------

/// The heading of a card: its name, a quiet note at the right, and the
/// button of its menu.
pub(crate) fn card_heading(name: &str, note: Option<String>, menu: impl IntoElement) -> Div {
    kit::row()
        .flex_none()
        .h(px(HEADING))
        .gap(px(6.0))
        .child(kit::caption(name).flex_none())
        .child(kit::fill())
        .when_some(note, |this, note| {
            this.child(one_line(kit::hint(note)).flex_shrink(1.0))
        })
        .child(menu)
}

/// A text field as the design draws one: a pill of glass, a fingertip
/// high, ringed while it has the keyboard.
pub(crate) fn pill_input(input: Input) -> Input {
    // `Input::h` sizes a field of several lines; a one-line field is held
    // to its height from below.
    input
        .min_h(px(theme::CONTROL_HEIGHT))
        .px(px(14.0))
        .rounded_full()
        .bg(theme::ROW)
        .border_color(theme::with_alpha(theme::RING, 0.0))
}

/// A piece of text kept to one line, cut short with an ellipsis.
pub(crate) fn one_line(text: Div) -> Div {
    text.min_w_0()
        .overflow_hidden()
        .whitespace_nowrap()
        .text_ellipsis()
}

/// A menu item that says more about itself under the pointer, or why it
/// cannot be chosen.
pub(crate) fn hinted_item(
    label: impl Into<SharedString>,
    hint: impl Into<SharedString>,
) -> PopupMenuItem {
    let label: SharedString = label.into();
    let hint: SharedString = hint.into();
    PopupMenuItem::element(move |_, _| {
        div()
            .id(ElementId::Name(label.clone()))
            .flex_1()
            .child(label.clone())
            .tooltip(kit::tooltip_text(hint.clone()))
    })
}

/// A few quiet words in a menu, explaining what is around them.
pub(crate) fn menu_note(text: impl Into<SharedString>) -> PopupMenuItem {
    let text: SharedString = text.into();
    PopupMenuItem::element(move |_, _| {
        div()
            .w(px(MENU_NOTE_WIDTH))
            .pb(px(4.0))
            .text_size(px(theme::SIZE_SMALL))
            .text_color(theme::INK_FAINT)
            .child(text.clone())
    })
    .disabled(true)
}

/// What a group of choices in a menu is about, in small capitals.
fn menu_caption(text: &'static str) -> PopupMenuItem {
    PopupMenuItem::element(move |_, _| kit::caption(text).pt(px(4.0))).disabled(true)
}

/// How wide the explanations in a menu are, which makes the menu as wide.
const MENU_NOTE_WIDTH: f32 = 280.0;

/// A control inside a row that keeps its presses to itself: the row under
/// it neither selects nor starts a drag.
fn own_presses(control: impl IntoElement) -> Div {
    div()
        .flex_none()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(control)
}

/// The MIDI learn items of a menu.
fn learn_items(
    mut menu: PopupMenu,
    act: &Act,
    targets: &[(&'static str, ControlTarget)],
) -> PopupMenu {
    for (label, target) in targets {
        let target = *target;
        menu = menu
            .item(PopupMenuItem::new(*label).on_click(act.click(move || Action::Learn(target))));
    }
    menu
}

// --- the column -----------------------------------------------------------------

/// Heights measured while the column was last drawn: the column's, and
/// what the cue card really took.
#[derive(Clone, Default)]
struct Measured {
    column: Rc<Cell<f32>>,
    cues: Rc<Cell<f32>>,
}

/// An invisible layer over its parent (which must be `relative`) that
/// notes the parent's height each time it is drawn.
fn measure(height: Rc<Cell<f32>>) -> impl IntoElement {
    canvas(
        move |bounds, _, _| height.set(bounds.size.height.as_f32()),
        |_, _, _, _| {},
    )
    .absolute()
    .inset_0()
}

/// The show panel: the cue list and the snapshots.
pub fn show_panel(info: &ShowInfo<'_>, state: &mut UiState, f: &mut Frame) -> AnyElement {
    let measured = f
        .window
        .use_keyed_state("show-column-heights", f.cx, |_, _| Measured::default())
        .read(f.cx)
        .clone();
    let total = measured.column.get();
    let (cues_height, _) = share_height(total, info.cues.len(), theme::GAP);
    // The cue card can come out taller than planned (its empty state is a
    // few lines of text): the snapshots get what it actually leaves, so
    // their controls stay in view.
    let snapshots_height = snapshots_share(total, measured.cues.get(), theme::GAP);

    let cues = cues_card(info, f).flex_none().map(|card| {
        if info.cues.is_empty() {
            card.min_h(px(CUES_MIN))
        } else {
            card.h(px(cues_height))
        }
    });
    let snapshots = snapshots_card(info, state, f)
        .flex_none()
        .h(px(snapshots_height));

    let cues_used = measured.cues.clone();
    div()
        .relative()
        .size_full()
        .child(measure(measured.column.clone()))
        .child(
            kit::column()
                .on_children_prepainted(move |children, _, _| {
                    if let Some(card) = children.first() {
                        cues_used.set(card.size.height.as_f32());
                    }
                })
                .id("show-column")
                .size_full()
                .overflow_y_scrollbar()
                .gap(px(theme::GAP))
                .child(cues)
                .child(snapshots),
        )
        .into_any_element()
}

/// What the cue card says when the armed list has no cues.
const NO_CUES: &str = "Add a snapshot to the cue list from its menu, or build cues in Cue \
                       lists (the menu above).";

/// What the snapshot list says when there are none.
const NO_SNAPSHOTS: &str = "A snapshot stores every plugin's settings with the gains, mutes, \
                            bypasses, routing and tempo. Set things up, name it below and \
                            press Store.";

// --- cues -----------------------------------------------------------------------

fn cues_card(info: &ShowInfo<'_>, f: &mut Frame) -> Div {
    let index_of = |id: Option<CueId>| id.and_then(|id| info.cues.iter().position(|c| c.id == id));
    let next = index_of(info.next_cue);
    let last = index_of(info.last_cue);
    let place = cue_place(info.cue_list, last, info.cues.len());

    let act = f.act.clone();
    let has_cues = !info.cues.is_empty();
    let menu = kit::IconButton::new("cue-list-menu", Glyph::More, "Cue list actions")
        .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, window, cx| {
            let learn = act.clone();
            menu.item(
                PopupMenuItem::new("Cue lists…").on_click(act.click(|| Action::ShowCueLists(None))),
            )
            .item(
                PopupMenuItem::new("Go to top")
                    .disabled(!has_cues)
                    .on_click(act.click(|| Action::GoToTop)),
            )
            .item(
                hinted_item(
                    "Stop all cues",
                    "Stop every wait and fade the cues have going, where it is",
                )
                .on_click(act.click(|| Action::StopAllCues)),
            )
            .separator()
            .submenu("MIDI learn", window, cx, move |menu, _, _| {
                learn_items(
                    menu,
                    &learn,
                    &[
                        ("GO", ControlTarget::NextCue),
                        ("Back", ControlTarget::PreviousCue),
                        ("Step up", ControlTarget::CueStepUp),
                        ("Step down", ControlTarget::CueStepDown),
                        ("Go to top", ControlTarget::CueGoToTop),
                        ("Stop all cues", ControlTarget::StopAllCues),
                    ],
                )
            })
        });

    // The one lit control on screen. It says what it is about to do.
    let go = go_button(
        next.map(|index| &info.cues[index]),
        match (next, info.cues.is_empty()) {
            (Some(_), _) => "Fire the next cue (⌥↩)",
            (None, true) => "There are no cues to fire yet",
            (None, false) => "The last cue has fired",
        },
        &f.act,
    );
    // Not "Back": it fires a cue, and says which.
    let previous = last
        .filter(|index| *index > 0)
        .map(|index| &info.cues[index - 1]);
    let back = side_button(
        "cue-back",
        "Fire previous",
        previous.map(cue_label),
        match previous {
            Some(cue) => format!("Fire {}, the cue before the one fired last (⌥←)", cue.title),
            None => "No cue before the one fired last".to_string(),
        },
        previous.is_some(),
        || Action::PreviousCue,
        &f.act,
    );
    // Always in its place, so GO never moves: it lights up while there is
    // something to stop, and stops it without firing anything.
    let stop = side_button(
        "cue-stop",
        "Stop cues",
        None,
        if info.cues_running {
            "Stop every wait and fade the cues have going, where it is (⌘⎋)".to_string()
        } else {
            "Nothing is waiting or fading".to_string()
        },
        info.cues_running,
        || Action::StopAllCues,
        &f.act,
    );

    let rows =
        kit::column()
            .id("cues")
            .flex_1()
            .min_h_0()
            .overflow_y_scrollbar()
            .gap(px(ROW_GAP))
            .when(info.cues.is_empty(), |this| {
                this.child(kit::empty_state("No cues yet", NO_CUES))
            })
            .children(info.cues.iter().enumerate().map(|(index, cue)| {
                cue_row(cue, last == Some(index), next == Some(index), &f.act)
            }));

    kit::card()
        .gap(px(theme::TOUCH_GAP))
        .child(card_heading("Cues", place, menu))
        .child(
            kit::row()
                .flex_none()
                .gap(px(theme::TOUCH_GAP))
                .child(go)
                .child(back)
                .child(stop),
        )
        .child(rows)
}

/// A cue as a button names it: number and name, `02 Song 1`.
fn cue_label(cue: &ShowCue) -> String {
    if cue.number.is_empty() {
        cue.name.clone()
    } else {
        format!("{} {}", cue.number, cue.name)
    }
}

/// A name that may run long, on two lines at most and cut in the middle
/// beyond that, so names that begin alike still differ where they end.
fn two_lines(text: impl Into<SharedString>, size: f32) -> Div {
    div()
        .min_w_0()
        .text_size(px(size))
        .line_height(gpui_kit::relative(1.2))
        .line_clamp(2)
        .text_ellipsis_middle()
        .child(text.into())
}

/// GO: the largest thing on screen that is pressed, lit green while there
/// is a cue for it to fire, and saying which.
fn go_button(next: Option<&ShowCue>, hint: &'static str, act: &Act) -> impl IntoElement {
    let enabled = next.is_some();
    let (fill, ink) = if enabled {
        (theme::SIGNAL, theme::SIGNAL_INK)
    } else {
        (theme::ROW, theme::INK_FAINT)
    };
    let act = act.clone();
    let label = match next {
        Some(cue) => format!("GO, fires {}", cue.title),
        None => format!("GO, {}", hint.to_lowercase()),
    };
    kit::row()
        .id("cue-go")
        .role(gpui_kit::Role::Button)
        .aria_label(label)
        .aria_keyshortcuts("Alt+Enter")
        .flex_1()
        .min_w_0()
        .h(px(GO_HEIGHT))
        .px(px(16.0))
        .gap(px(10.0))
        .justify_center()
        .rounded(px(GO_HEIGHT / 2.0))
        .bg(fill)
        .text_color(ink)
        .child(
            div()
                .flex_none()
                .text_size(px(18.0))
                .font_weight(theme::SEMIBOLD)
                .child("GO"),
        )
        .when_some(next, |this, cue| {
            this.child(
                kit::row()
                    .min_w_0()
                    .gap(px(6.0))
                    .when(!cue.number.is_empty(), |this| {
                        this.child(
                            div()
                                .flex_none()
                                .font_family(theme::MONO)
                                .text_size(px(theme::SIZE_BODY))
                                .child(cue.number.clone()),
                        )
                    })
                    .child(two_lines(cue.name.clone(), theme::SIZE_BODY)),
            )
        })
        .tooltip(kit::tooltip_text(hint))
        .when(enabled, |this| {
            this.cursor_pointer()
                .active(|s| s.opacity(0.85))
                .on_click(move |_, _, cx| act.send(cx, Action::NextCue))
        })
}

/// A glass button beside GO, as tall as it: a verb, and under it what it
/// acts on.
fn side_button(
    id: &'static str,
    verb: &'static str,
    target: Option<String>,
    hint: String,
    enabled: bool,
    action: impl Fn() -> Action + 'static,
    act: &Act,
) -> impl IntoElement {
    let act = act.clone();
    let label = match &target {
        Some(target) => format!("{verb}: {target}"),
        None => verb.to_string(),
    };
    kit::column()
        .id(id)
        .role(gpui_kit::Role::Button)
        .aria_label(label)
        .aria_description(hint.clone())
        .flex_none()
        .w(px(if target.is_some() || id == "cue-back" {
            112.0
        } else {
            84.0
        }))
        .h(px(GO_HEIGHT))
        .px(px(12.0))
        .justify_center()
        .rounded(px(GO_HEIGHT / 2.0))
        .bg(if enabled {
            theme::ROW
        } else {
            theme::ROW_QUIET
        })
        .text_color(if enabled {
            theme::INK_SOFT
        } else {
            theme::INK_FAINT
        })
        .child(
            div()
                .text_size(px(theme::SIZE_SMALL))
                .font_weight(theme::MEDIUM)
                .whitespace_nowrap()
                .child(verb),
        )
        .when_some(target, |this, target| {
            this.child(one_line(
                div()
                    .text_size(px(theme::SIZE_CAPTION))
                    .text_color(theme::INK_FAINT)
                    .text_ellipsis_middle()
                    .child(target),
            ))
        })
        .tooltip(kit::tooltip_text(hint))
        .when(enabled, |this| {
            this.cursor_pointer()
                .hover(|s| s.bg(theme::ROW_HOVER))
                .active(|s| s.opacity(0.85))
                .on_click(move |_, _, cx| act.send(cx, action()))
        })
}

fn cue_row(cue: &ShowCue, is_last: bool, is_next: bool, act: &Act) -> impl IntoElement {
    let id = cue.id;
    // Lit: fired last. A ring: GO fires it next. Pulsing: running.
    let light = if cue.running {
        Some(Led::Pending)
    } else if is_last {
        Some(Led::On)
    } else if is_next {
        Some(Led::Off)
    } else {
        None
    };
    let light = match light {
        Some(light) => div()
            .id(("cue-light", id.0))
            .w(px(14.0))
            .flex_none()
            .flex()
            .justify_center()
            .child(kit::led(light))
            .tooltip(kit::tooltip_text(match light {
                Led::Pending => "Running: waiting or fading",
                Led::On => "The cue fired last",
                _ => "GO fires this cue next",
            }))
            .into_any_element(),
        None => div().w(px(14.0)).flex_none().into_any_element(),
    };

    let menu_act = act.clone();
    let menu = kit::IconButton::new(("cue-menu", id.0), Glyph::More, "Cue actions")
        .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, _| {
            let act = &menu_act;
            menu.item(PopupMenuItem::new("Fire now").on_click(act.click(move || Action::GoCue(id))))
                .item(
                    PopupMenuItem::new("Set as next")
                        .disabled(is_next)
                        .on_click(act.click(move || Action::SetNextCue(id))),
                )
                .item(
                    PopupMenuItem::new("Edit…")
                        .on_click(act.click(move || Action::ShowCueLists(Some(id)))),
                )
                .item(
                    PopupMenuItem::new("MIDI learn: fire").on_click(
                        act.click(move || Action::Learn(ControlTarget::GoCue { cue: id })),
                    ),
                )
        });

    let fire = act.clone();
    // The number in a column of its own, so it never moves; the name at
    // the size of a destination, on a second line when it is long.
    let title = div()
        .id(("cue-title", id.0))
        .flex_1()
        .min_w_0()
        .py(px(4.0))
        .flex()
        .items_center()
        .gap(px(8.0))
        .text_color(if is_last { theme::INK } else { theme::INK_SOFT })
        .when(is_last, |this| this.font_weight(theme::MEDIUM))
        .child(
            div()
                .flex_none()
                .min_w(px(CUE_NUMBER))
                .font_family(theme::MONO)
                .text_size(px(theme::SIZE_SMALL))
                .text_color(theme::INK_FAINT)
                .child(cue.number.clone()),
        )
        .child(two_lines(cue.name.clone(), CUE_NAME_SIZE).flex_1())
        .when(is_last, |this| {
            this.child(kit::caption("Last").flex_none().pr(px(4.0)))
        })
        .role(gpui_kit::Role::ListItem)
        .aria_label(format!(
            "{}{}{}",
            cue.title,
            if is_last { ", fired last" } else { "" },
            if is_next {
                ", GO fires it next"
            } else if cue.running {
                ", running"
            } else {
                ""
            }
        ))
        .tooltip(kit::tooltip_text(format!(
            "{} · Fire now is in the menu",
            cue.detail
        )))
        .on_click(move |event, _, cx| {
            if event.click_count() >= 2 {
                fire.send(cx, Action::GoCue(id));
            }
        });

    kit::row_frame(is_last, !is_last)
        .flex_none()
        .min_h(px(ROW))
        .gap(px(4.0))
        .pl(px(8.0 + 12.0 * cue.depth.min(4) as f32))
        .pr(px(0.0))
        // The cue fired last is lifted, not ringed: the ring is for what
        // is selected.
        .border_color(theme::with_alpha(theme::RING, 0.0))
        .child(light)
        .child(title)
        .child(own_presses(menu))
}

// --- snapshots ------------------------------------------------------------------

fn snapshots_card(info: &ShowInfo<'_>, state: &mut UiState, f: &mut Frame) -> Div {
    let snapshots = info.snapshots;
    if state
        .selected_snapshot
        .is_some_and(|id| !snapshots.iter().any(|s| s.id == id))
    {
        state.selected_snapshot = None;
    }

    // How a recall is done is set once and then left alone: it is said in
    // the heading and changed from its menu.
    let settings = Settings {
        mode: info.recall_mode,
        options: info.options,
        act: f.act.clone(),
    };
    let menu = kit::IconButton::new("snapshot-settings", Glyph::More, "Snapshot settings")
        .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, window, cx| {
            settings.menu(menu, window, cx)
        });

    let list = snapshot_list(info, state, f);
    let recall = recall_controls(info, state, f);

    let count = snapshots.len();
    let name = kit::text_field(
        f,
        "new-snapshot-name",
        &state.new_snapshot_name,
        "Name for a new snapshot",
        |state, text| state.new_snapshot_name = text,
    )
    .on_enter(f, move |state, actions, _| store(state, actions, count));
    let store_row = kit::row()
        .flex_none()
        .h(px(theme::TOUCH))
        .gap(px(theme::TOUCH_GAP))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .child(pill_input(name.element(f.cx))),
        )
        .child(
            Pill::new("snapshot-store", "Store")
                .min_width(76.0)
                .tooltip("Store what is set now as a new snapshot")
                .on_click(f.click_with(move |state, actions| store(state, actions, count))),
        );

    kit::card()
        .gap(px(theme::TOUCH_GAP))
        .child(card_heading(
            "Snapshots",
            Some(recall_mode_label(info.recall_mode).to_string()),
            menu,
        ))
        .child(list)
        .child(recall)
        .child(store_row)
}

/// Store what is set now as a new snapshot, under the name typed.
fn store(state: &mut UiState, actions: &mut Vec<Action>, count: usize) {
    actions.push(Action::CaptureSnapshot(new_snapshot_name(
        &state.new_snapshot_name,
        count,
    )));
    state.new_snapshot_name.clear();
}

/// The snapshot Update writes to, and ⌘U with it: the one selected, or
/// else the one recalled last. One that is gone is neither.
pub fn update_target(
    selected: Option<SnapshotId>,
    last_recalled: Option<SnapshotId>,
    snapshots: &[Snapshot],
) -> Option<SnapshotId> {
    let exists = |id: &SnapshotId| snapshots.iter().any(|s| s.id == *id);
    selected.filter(exists).or(last_recalled.filter(exists))
}

/// A snapshot as the show column names it outside its row: its number in
/// the list and its name, `02 Song 1`.
pub fn numbered(snapshots: &[Snapshot], id: SnapshotId) -> Option<String> {
    let index = snapshots.iter().position(|s| s.id == id)?;
    Some(format!("{:02} {}", index + 1, snapshots[index].name))
}

/// Cut a name to `max` characters, with an ellipsis where it was cut.
fn shorten(name: &str, max: usize) -> String {
    if name.chars().count() <= max {
        name.to_string()
    } else {
        let kept: String = name.chars().take(max.saturating_sub(1)).collect();
        format!("{}…", kept.trim_end())
    }
}

/// Where the show is with its snapshots, above the buttons that act on
/// them: the last recall with a light, as its row has, and the selection
/// in an outline, as its row has, when it is another snapshot.
fn recall_status(info: &ShowInfo<'_>, selected: Option<SnapshotId>) -> Div {
    let last = info
        .last_recalled
        .and_then(|id| numbered(info.snapshots, id));
    let chosen = selected
        .filter(|id| Some(*id) != info.last_recalled)
        .and_then(|id| numbered(info.snapshots, id));
    let part = |label: &'static str, name: Option<String>| {
        kit::row()
            .min_w_0()
            .gap(px(6.0))
            .child(kit::caption(label).flex_none())
            .child(one_line(
                div()
                    .text_size(px(theme::SIZE_SMALL))
                    .text_color(if name.is_some() {
                        theme::INK_BODY
                    } else {
                        theme::INK_FAINT
                    })
                    .child(name.unwrap_or_else(|| "None yet".to_string())),
            ))
    };
    kit::row()
        .flex_none()
        .h(px(RECALL_STATUS - 6.0))
        .gap(px(12.0))
        .child(
            kit::row()
                .id("snapshot-last-recall")
                .flex_1()
                .min_w_0()
                .gap(px(6.0))
                .child(kit::led(if last.is_some() { Led::On } else { Led::Off }))
                .child(part("Last recall", last.clone()))
                .role(gpui_kit::Role::Status)
                .aria_label(format!(
                    "Last recall: {}",
                    last.as_deref().unwrap_or("none yet")
                )),
        )
        .when_some(chosen, |this, chosen| {
            this.child(
                kit::row()
                    .id("snapshot-selection")
                    .flex_1()
                    .min_w_0()
                    .gap(px(6.0))
                    .child(
                        div()
                            .size(px(10.0))
                            .flex_none()
                            .rounded_full()
                            .border_1()
                            .border_color(theme::RING_LOUD),
                    )
                    .child(part("Selected", Some(chosen.clone())))
                    .role(gpui_kit::Role::Status)
                    .aria_label(format!("Selected: {chosen}")),
            )
        })
}

/// Previous, Recall, Update, Next.
fn recall_controls(info: &ShowInfo<'_>, state: &UiState, f: &Frame) -> Div {
    let selected = state.selected_snapshot;
    let at = info
        .last_recalled
        .and_then(|id| info.snapshots.iter().position(|s| s.id == id));
    // The selected snapshot, or else the one recalled last: the button
    // names it, and ⌘U writes to the same one.
    let to_update = update_target(selected, info.last_recalled, info.snapshots);
    let update_name = to_update
        .and_then(|id| info.snapshot(id))
        .map(|s| s.name.clone());
    let update_hint = match (to_update, update_name.as_deref()) {
        (Some(id), Some(name)) if Some(id) == selected && Some(id) != info.last_recalled => {
            format!("Overwrite {name}, the selected snapshot, with what is set now (⌘U)")
        }
        (Some(_), Some(name)) => {
            format!("Overwrite {name}, the last recall, with what is set now (⌘U)")
        }
        _ => "Select a snapshot to overwrite it with what is set now".to_string(),
    };
    let has_next = match at {
        Some(i) => i + 1 < info.snapshots.len(),
        None => !info.snapshots.is_empty(),
    };
    let wide = |pill: Pill| {
        div()
            .flex_1()
            .min_w_0()
            .overflow_hidden()
            .child(pill.w_full())
    };
    let buttons = kit::row()
        .flex_none()
        .h(px(theme::TOUCH))
        .gap(px(theme::TOUCH_GAP))
        .child(
            kit::IconButton::new(
                "snapshot-previous",
                Glyph::Left,
                "Recall the snapshot before (⌘[)",
            )
            .enabled(at.is_some_and(|i| i > 0))
            .on_click(f.click(|| Action::RecallPreviousSnapshot)),
        )
        .child(wide(
            Pill::new("snapshot-recall", "Recall")
                .enabled(selected.is_some())
                .tooltip("Apply the selected snapshot, as its filter says")
                .when_some(selected, |pill, id| {
                    pill.on_click(f.click(move || Action::RecallSnapshot(id)))
                }),
        ))
        .child(wide(
            // A verb and where it writes: "Update Verse".
            Pill::new(
                "snapshot-update",
                match &update_name {
                    Some(name) => format!("Update {}", shorten(name, 16)),
                    None => "Update".to_string(),
                },
            )
            .enabled(to_update.is_some())
            .tooltip(update_hint)
            .when_some(to_update, |pill, id| {
                pill.on_click(f.click(move || Action::UpdateSnapshot(id)))
            }),
        ))
        .child(
            kit::IconButton::new(
                "snapshot-next",
                Glyph::Right,
                "Recall the snapshot after (⌘])",
            )
            .enabled(has_next)
            .on_click(f.click(|| Action::RecallNextSnapshot)),
        );
    kit::column()
        .flex_none()
        .gap(px(6.0))
        .child(recall_status(info, selected))
        .child(buttons)
}

/// What the settings menu needs, kept for when it opens.
struct Settings {
    mode: RecallMode,
    options: SnapshotOptions,
    act: Act,
}

impl Settings {
    fn menu(&self, menu: PopupMenu, window: &mut Window, cx: &mut Context<PopupMenu>) -> PopupMenu {
        let act = &self.act;
        let mut menu = menu
            .max_w(px(MENU_NOTE_WIDTH + 40.0))
            .item(menu_caption("A recall restores"));
        for (mode, explanation) in [
            (
                RecallMode::Parameters,
                "Fast and glitch-free. Use this during a show.",
            ),
            (
                RecallMode::FullState,
                "Covers more, but a plugin may interrupt audio while it reloads.",
            ),
        ] {
            menu = menu
                .item(
                    hinted_item(recall_mode_label(mode), explanation)
                        .checked(self.mode == mode)
                        .on_click(act.click(move || Action::SetRecallMode(mode))),
                )
                .item(menu_note(explanation));
        }
        let options = self.options;
        let later = act.clone();
        let learn = act.clone();
        menu.separator()
            .item(
                hinted_item(
                    "Default filter…",
                    "What new snapshots recall, and leave alone",
                )
                .on_click(
                    act.click_with(|state, _| state.snapshot_filter = Some(FilterTarget::Default)),
                ),
            )
            .submenu("Plugins added later", window, cx, move |menu, _, _| {
                plugins_added_later(menu, options, &later)
            })
            .item(
                PopupMenuItem::new("New folder")
                    .on_click(act.click(|| Action::AddSnapshotFolder(None))),
            )
            .separator()
            .submenu("MIDI learn", window, cx, move |menu, _, _| {
                learn_items(
                    menu,
                    &learn,
                    &[
                        ("Next snapshot", ControlTarget::NextSnapshot),
                        ("Previous snapshot", ControlTarget::PreviousSnapshot),
                        ("Update last recall", ControlTarget::UpdateSnapshot),
                    ],
                )
            })
    }
}

/// What snapshots do with plugins added after they were taken.
fn plugins_added_later(menu: PopupMenu, options: SnapshotOptions, act: &Act) -> PopupMenu {
    let mut menu = menu
        .max_w(px(MENU_NOTE_WIDTH + 40.0))
        .item(menu_caption("Recalling a snapshot taken before them"));
    for (choice, label) in [
        (UnknownPlugins::Leave, "Leaves them as they are"),
        (UnknownPlugins::Bypass, "Bypasses them"),
    ] {
        menu = menu.item(
            PopupMenuItem::new(label)
                .checked(options.unknown_plugins == choice)
                .on_click(act.click(move || {
                    Action::SetSnapshotOptions(SnapshotOptions {
                        unknown_plugins: choice,
                        ..options
                    })
                })),
        );
    }
    menu = menu
        .item(menu_note(
            "Bypassing them gives the signal path the snapshot was taken with.",
        ))
        .separator()
        .item(menu_caption("In the snapshots there are, a new plugin is"));
    for (choice, label) in [
        (NewPluginFilter::Recalled, "Recalled"),
        (NewPluginFilter::Filtered, "Left out"),
        (NewPluginFilter::SameAsChain, "Left out where its chain is"),
    ] {
        menu = menu.item(
            PopupMenuItem::new(label)
                .checked(options.new_plugins == choice)
                .on_click(act.click(move || {
                    Action::SetSnapshotOptions(SnapshotOptions {
                        new_plugins: choice,
                        ..options
                    })
                })),
        );
    }
    menu
}

// --- the snapshot list ----------------------------------------------------------

/// What the list keeps between frames while a snapshot is carried: which
/// one, and the focus that lets Escape put it back.
struct Carrying {
    snapshot: Option<SnapshotId>,
    focus: FocusHandle,
}

/// What every line of the list shares while it is built.
struct ListCtx {
    act: Act,
    lines: Rc<Vec<Line>>,
    top_len: usize,
    /// Where the list shows its lines, set as a drag moves; a line hidden
    /// by scrolling is not a place to drop.
    viewport: Rc<Cell<Option<Bounds<Pixels>>>>,
    carrying: Entity<Carrying>,
    carried: Option<SnapshotId>,
    drop: Option<SnapshotDrop>,
}

impl ListCtx {
    /// Where letting go over line `index` puts the snapshot carried, given
    /// the line's bounds and the pointer.
    fn listen_for_drops<E: InteractiveElement>(&self, element: E, index: usize) -> E {
        let lines = self.lines.clone();
        let top_len = self.top_len;
        let viewport = self.viewport.clone();
        let act = self.act.clone();
        element.on_drag_move::<CarriedSnapshot>(move |event, _, cx| {
            let pointer = event.event.position;
            let bounds = event.bounds;
            if !viewport.get().is_some_and(|view| view.contains(&pointer)) {
                return;
            }
            // Each line takes the half of the gaps next to it; the last
            // also a row's height below it, which is the end of the list.
            let half_gap = px(ROW_GAP / 2.0);
            let below = if index + 1 == lines.len() {
                px(ROW)
            } else {
                half_gap
            };
            if pointer.y < bounds.top() - half_gap || pointer.y >= bounds.bottom() + below {
                return;
            }
            let line = lines[index];
            let inner = pointer.y > bounds.top() + px(8.0) && pointer.y < bounds.bottom() - px(8.0);
            let target = match line.onto() {
                Some(onto) if inner => onto,
                _ => drop_beside(&lines, top_len, index, pointer.y >= bounds.center().y),
            };
            act.state(cx, move |state| state.snapshot_drop = Some(target));
        })
    }

    /// The bar on line `index` that shows where the snapshot would land:
    /// above it, or below it if it is the last line and the snapshot would
    /// go at the end.
    fn bar(&self, index: usize) -> Option<Div> {
        let target = self.drop?;
        if self.lines.iter().any(|line| line.onto() == Some(target)) {
            return None;
        }
        let offset = px(-(ROW_GAP / 2.0) - 1.5);
        let bar = || {
            div()
                .absolute()
                .left_0()
                .right_0()
                .child(drag::drop_bar(false, false))
        };
        match bar_above(&self.lines, target) {
            Some(above) if above == index => Some(bar().top(offset)),
            None if index + 1 == self.lines.len() => Some(bar().bottom(offset)),
            _ => None,
        }
    }
}

fn snapshot_list(info: &ShowInfo<'_>, state: &mut UiState, f: &mut Frame) -> impl IntoElement {
    let carrying = f
        .window
        .use_keyed_state("snapshot-carrying", f.cx, |_, cx| Carrying {
            snapshot: None,
            focus: cx.focus_handle(),
        });
    let dragging = f.cx.has_active_drag();
    let focus = carrying.read(f.cx).focus.clone();
    if !dragging {
        state.snapshot_drop = None;
        if carrying.read(f.cx).snapshot.is_some() {
            carrying.update(f.cx, |carrying, _| carrying.snapshot = None);
        }
    }

    // The lines as drawn, for working out where a drag lands.
    let number = |id: SnapshotId| info.snapshots.iter().position(|s| s.id == id);
    let mut entries: Vec<(Line, Entry<'_>)> = Vec::new();
    let top_len = info.items.len();
    for (index, item) in info.items.iter().enumerate() {
        match item {
            SnapshotItem::Snapshot(id) => {
                let (Some(n), Some(snapshot)) = (number(*id), info.snapshot(*id)) else {
                    continue;
                };
                let place = Placement {
                    folder: None,
                    index,
                    len: top_len,
                };
                entries.push((Line::Top(index), Entry::Snapshot(n, snapshot, place)));
            }
            SnapshotItem::Folder(folder_id, members) => {
                let Some(folder) = info.folders.iter().find(|f| f.id == *folder_id) else {
                    continue;
                };
                let place = Placement {
                    folder: None,
                    index,
                    len: top_len,
                };
                entries.push((
                    Line::Folder(folder.id, members.len(), index),
                    Entry::Folder(folder, members.len(), place),
                ));
                if folder.collapsed {
                    continue;
                }
                for (m, id) in members.iter().enumerate() {
                    let (Some(n), Some(snapshot)) = (number(*id), info.snapshot(*id)) else {
                        continue;
                    };
                    let place = Placement {
                        folder: Some(folder.id),
                        index: m,
                        len: members.len(),
                    };
                    entries.push((
                        Line::Member(folder.id, m),
                        Entry::Snapshot(n, snapshot, place),
                    ));
                }
            }
        }
    }

    let ctx = ListCtx {
        act: f.act.clone(),
        lines: Rc::new(entries.iter().map(|(line, _)| *line).collect()),
        top_len,
        viewport: Rc::default(),
        carrying: carrying.clone(),
        carried: carrying.read(f.cx).snapshot.filter(|_| dragging),
        drop: state.snapshot_drop.filter(|_| dragging),
    };
    let rows: Vec<AnyElement> = entries
        .into_iter()
        .enumerate()
        .map(|(index, (_, entry))| match entry {
            Entry::Snapshot(n, snapshot, place) => {
                snapshot_row(info, index, n, snapshot, place, state, f, &ctx)
            }
            Entry::Folder(folder, count, place) => {
                folder_row(index, folder, count, place, state, f, &ctx)
            }
        })
        .collect();

    let viewport = ctx.viewport.clone();
    let outside = f.act.clone();
    let dropped = f.act.clone();
    let escape = f.act.clone();
    let items: Rc<Vec<SnapshotItem>> = Rc::new(info.items.to_vec());
    // While a snapshot is carried the keyboard goes to this, so that Escape
    // can put it back. It has no size, so a press on the list never gives
    // it the keyboard (Space would then no longer play).
    let blur_on_drop = carrying.clone();
    let keyboard = div()
        .absolute()
        .size_0()
        .track_focus(&focus)
        .on_key_down(move |event: &KeyDownEvent, window, cx| {
            if event.keystroke.key == "escape" && cx.has_active_drag() {
                cx.stop_active_drag(window);
                escape.state(cx, |state| state.snapshot_drop = None);
                window.blur(cx);
                cx.stop_propagation();
            }
        })
        .on_mouse_up_out(MouseButton::Left, move |_, window, cx| {
            if focus_is(&carrying, window, cx) {
                window.blur(cx);
            }
        });
    kit::column()
        .id("snapshots")
        .relative()
        .flex_1()
        .min_h_0()
        .overflow_y_scrollbar()
        .gap(px(ROW_GAP))
        // Room for the bar above the first line and below the last.
        .py(px(ROW_GAP))
        .child(keyboard)
        .when(
            info.snapshots.is_empty() && info.folders.is_empty(),
            |this| this.child(kit::empty_state("No snapshots yet", NO_SNAPSHOTS)),
        )
        .children(rows)
        // Away from the lines, letting go puts it nowhere: the lines under
        // the pointer say otherwise as the drag moves.
        .on_drag_move::<CarriedSnapshot>(move |event, _, cx| {
            viewport.set(Some(event.bounds));
            outside.state(cx, |state| state.snapshot_drop = None);
        })
        .on_drop(move |carried: &CarriedSnapshot, window, cx| {
            let carried = carried.clone();
            let items = items.clone();
            dropped.update(cx, move |state, actions| {
                if let Some(target) = state.snapshot_drop.take() {
                    actions.extend(drop_action(&items, &carried, target));
                }
            });
            if focus_is(&blur_on_drop, window, cx) {
                window.blur(cx);
            }
        })
}

/// Whether the list holds the keyboard (it does while a snapshot is
/// carried, for Escape).
fn focus_is(carrying: &Entity<Carrying>, window: &Window, cx: &Gpui) -> bool {
    carrying.read(cx).focus.is_focused(window)
}

/// A line of the list, before it is drawn.
enum Entry<'a> {
    Snapshot(usize, &'a Snapshot, Placement),
    Folder(&'a SnapshotFolder, usize, Placement),
}

/// What a rename in place commits to.
#[derive(Clone, Copy)]
enum Renaming {
    Snapshot,
    Folder,
}

impl Renaming {
    fn set_text(self, state: &mut UiState, typed: String) {
        match self {
            Renaming::Snapshot => {
                if let Some((_, text)) = state.renaming_snapshot.as_mut() {
                    *text = typed;
                }
            }
            Renaming::Folder => {
                if let Some((_, text)) = state.renaming_folder.as_mut() {
                    *text = typed;
                }
            }
        }
    }

    /// Finish: the new name, unless nothing is typed.
    fn commit(self, state: &mut UiState, actions: &mut Vec<Action>) {
        match self {
            Renaming::Snapshot => {
                if let Some((id, text)) = state.renaming_snapshot.take() {
                    let text = text.trim().to_string();
                    if !text.is_empty() {
                        actions.push(Action::RenameSnapshot(id, text));
                    }
                }
            }
            Renaming::Folder => {
                if let Some((id, text)) = state.renaming_folder.take() {
                    let text = text.trim().to_string();
                    if !text.is_empty() {
                        actions.push(Action::RenameSnapshotFolder(id, text));
                    }
                }
            }
        }
    }

    /// Stop without renaming.
    fn cancel(self, state: &mut UiState) {
        match self {
            Renaming::Snapshot => state.renaming_snapshot = None,
            Renaming::Folder => state.renaming_folder = None,
        }
    }
}

/// A field for renaming in place: it takes the keyboard when it appears;
/// Return or clicking elsewhere renames, Escape leaves the name as it was.
struct RenameField {
    input: Entity<InputState>,
    focused: bool,
    _subscription: Subscription,
}

fn rename_field(
    f: &mut Frame,
    id: impl Into<ElementId>,
    text: &str,
    placeholder: &'static str,
    renaming: Renaming,
) -> AnyElement {
    let act = f.act.clone();
    let initial: SharedString = text.to_string().into();
    let field = f.window.use_keyed_state(id, f.cx, move |window, cx| {
        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(placeholder)
                .default_value(initial)
        });
        let subscription = cx.subscribe(
            &input,
            move |_: &mut RenameField, input, event: &InputEvent, cx| {
                let typed = input.read(cx).value().to_string();
                match event {
                    InputEvent::Change => {
                        act.state(cx, move |state| renaming.set_text(state, typed))
                    }
                    InputEvent::PressEnter { .. } | InputEvent::Blur => {
                        act.update(cx, move |state, actions| {
                            renaming.set_text(state, typed);
                            renaming.commit(state, actions);
                        })
                    }
                    InputEvent::Focus => {}
                }
            },
        );
        RenameField {
            input,
            focused: false,
            _subscription: subscription,
        }
    });
    let input = field.read(f.cx).input.clone();
    // A press anywhere else takes the keyboard from it.
    f.text_field(&input);
    if !field.read(f.cx).focused {
        let window = &mut *f.window;
        input.update(f.cx, |input, cx| input.focus(window, cx));
        field.update(f.cx, |field, _| field.focused = true);
    }
    let cancel = f.act.clone();
    let commit = f.act.clone();
    div()
        .flex_1()
        .min_w_0()
        .on_key_down(move |event: &KeyDownEvent, _, cx| {
            if event.keystroke.key == "escape" {
                cancel.state(cx, move |state| renaming.cancel(state));
                cx.stop_propagation();
            }
        })
        // A press anywhere else renames, as leaving the field does.
        .on_mouse_down_out(move |_, _, cx| {
            commit.update(cx, move |state, actions| renaming.commit(state, actions));
        })
        .child(pill_input(Input::new(&input)))
        .into_any_element()
}

/// A folder's own line: open or closed, its name and how many snapshots it
/// has, and its menu.
fn folder_row(
    index: usize,
    folder: &SnapshotFolder,
    count: usize,
    place: Placement,
    state: &UiState,
    f: &mut Frame,
    ctx: &ListCtx,
) -> AnyElement {
    let fid = folder.id;
    if let Some((_, text)) = state.renaming_folder.as_ref().filter(|(id, _)| *id == fid) {
        let text = text.clone();
        let field = rename_field(
            f,
            ("rename-folder", fid.0),
            &text,
            "Folder name",
            Renaming::Folder,
        );
        return ctx
            .listen_for_drops(
                div()
                    .id(("snapshot-folder-line", fid.0))
                    .relative()
                    .flex_none(),
                index,
            )
            .child(field)
            .into_any_element();
    }

    let collapsed = folder.collapsed;
    let (glyph, what) = if collapsed {
        (Glyph::Right, "Open the folder")
    } else {
        (Glyph::Chevron, "Close the folder")
    };
    let toggle = kit::IconButton::new(("snapshot-folder-toggle", fid.0), glyph, what).on_click(
        ctx.act
            .click(move || Action::SetSnapshotFolderCollapsed(fid, !collapsed)),
    );

    let menu_act = ctx.act.clone();
    let name = folder.name.clone();
    let menu = kit::IconButton::new(
        ("snapshot-folder-menu", fid.0),
        Glyph::More,
        "Folder actions",
    )
    .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, _| {
        folder_menu(menu, fid, &name, collapsed, count, place, &menu_act)
    });

    let ringed = ctx
        .drop
        .is_some_and(|target| ctx.lines[index].onto() == Some(target));
    let row = kit::row_frame(false, true)
        .id(("snapshot-folder", fid.0))
        .relative()
        .flex_none()
        .h(px(ROW))
        .gap(px(4.0))
        .pl(px(0.0))
        .pr(px(0.0))
        .cursor_pointer()
        .when(ringed, |this| this.border_2().border_color(theme::INK))
        .child(own_presses(toggle))
        .child(one_line(kit::strong(folder.name.clone())).flex_1())
        .child(
            kit::hint(match count {
                0 => "empty".to_string(),
                1 => "1 snapshot".to_string(),
                n => format!("{n} snapshots"),
            })
            .flex_none(),
        )
        .child(own_presses(menu))
        .children(ctx.bar(index))
        .tooltip(kit::tooltip_text(
            "Press to open or close · drop a snapshot here to put it in",
        ))
        .on_click(
            ctx.act
                .click(move || Action::SetSnapshotFolderCollapsed(fid, !collapsed)),
        );
    ctx.listen_for_drops(row, index).into_any_element()
}

fn folder_menu(
    menu: PopupMenu,
    folder: SnapshotFolderId,
    name: &str,
    collapsed: bool,
    count: usize,
    place: Placement,
    act: &Act,
) -> PopupMenu {
    let name = name.to_string();
    // An empty folder is shown at the end, whatever its place.
    let movable = count > 0;
    menu.item(PopupMenuItem::new("Rename").on_click(
        act.click_with(move |state, _| state.renaming_folder = Some((folder, name.clone()))),
    ))
    .item(
        PopupMenuItem::new(if collapsed { "Open" } else { "Close" })
            .on_click(act.click(move || Action::SetSnapshotFolderCollapsed(folder, !collapsed))),
    )
    .item(
        PopupMenuItem::new("Move up")
            .disabled(!(movable && place.index > 0))
            .on_click(
                act.click(move || {
                    Action::MoveSnapshotFolder(folder, place.index.saturating_sub(1))
                }),
            ),
    )
    .item(
        PopupMenuItem::new("Move down")
            .disabled(!(movable && place.index + 1 < place.len))
            .on_click(act.click(move || Action::MoveSnapshotFolder(folder, place.index + 1))),
    )
    .separator()
    .item(
        hinted_item("Remove folder", "Its snapshots stay, out of folders")
            .on_click(act.click(move || Action::RemoveSnapshotFolder(folder))),
    )
}

/// A snapshot's line: press to select it, twice to recall it, drag it to
/// move it.
#[allow(clippy::too_many_arguments)]
fn snapshot_row(
    info: &ShowInfo<'_>,
    index: usize,
    number: usize,
    snapshot: &Snapshot,
    place: Placement,
    state: &UiState,
    f: &mut Frame,
    ctx: &ListCtx,
) -> AnyElement {
    let id = snapshot.id;
    let indent = if place.folder.is_some() { 20.0 } else { 0.0 };
    let line = div()
        .id(("snapshot-line", id.0))
        .relative()
        .flex_none()
        .pl(px(indent))
        .children(ctx.bar(index));
    if let Some((_, text)) = state.renaming_snapshot.as_ref().filter(|(s, _)| *s == id) {
        let text = text.clone();
        let field = rename_field(
            f,
            ("rename-snapshot", id.0),
            &text,
            "Name",
            Renaming::Snapshot,
        );
        return ctx
            .listen_for_drops(line, index)
            .child(field)
            .into_any_element();
    }

    let selected = state.selected_snapshot == Some(id);
    let recalled = info.last_recalled == Some(id);
    let filtered = !snapshot.filter.is_empty();

    let menu_act = ctx.act.clone();
    let menu_data = SnapshotMenu {
        id,
        name: snapshot.name.clone(),
        summary: filter_summary(&snapshot.filter),
        place,
        items: info.items.to_vec(),
        folders: info
            .folders
            .iter()
            .map(|folder| (folder.id, folder.name.clone()))
            .collect(),
    };
    let menu = kit::IconButton::new(("snapshot-menu", id.0), Glyph::More, "Snapshot actions")
        .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, window, cx| {
            menu_data.menu(menu, window, cx, &menu_act)
        });

    let light = if recalled {
        div()
            .id(("snapshot-recalled", id.0))
            .w(px(14.0))
            .flex_none()
            .flex()
            .justify_center()
            .child(kit::led(Led::On))
            .tooltip(kit::tooltip_text("Last recall"))
            .into_any_element()
    } else {
        div().w(px(14.0)).flex_none().into_any_element()
    };

    let filter_mark = filtered.then(|| {
        own_presses(
            div()
                .id(("snapshot-filtered", id.0))
                .px(px(4.0))
                .cursor_pointer()
                .child(kit::hint("Filtered"))
                .tooltip(kit::tooltip_text(filter_summary(&snapshot.filter)))
                .on_click(ctx.act.click_with(move |state, _| {
                    state.snapshot_filter = Some(FilterTarget::Snapshot(id))
                })),
        )
    });

    let name = snapshot.name.clone();
    let carrying = ctx.carrying.clone();
    let focus = carrying.read(f.cx).focus.clone();
    let choose = ctx.act.clone();
    let row = kit::row_frame(selected, false)
        .id(("snapshot", id.0))
        .relative()
        .h(px(ROW))
        .gap(px(4.0))
        .pl(px(8.0))
        .pr(px(0.0))
        .border_color(if selected {
            theme::RING
        } else {
            theme::with_alpha(theme::RING, 0.0)
        })
        .cursor_pointer()
        .child(light)
        .child(
            div()
                .w(px(18.0))
                .flex_none()
                .flex()
                .justify_center()
                .font_family(theme::MONO)
                .text_size(px(theme::SIZE_SMALL))
                .text_color(theme::INK_FAINT)
                .child(format!("{}", number + 1)),
        )
        .child(
            one_line(div().child(snapshot.name.clone()))
                .flex_1()
                .map(|this| {
                    if selected || recalled {
                        this.text_color(theme::INK).font_weight(theme::MEDIUM)
                    } else {
                        this.text_color(theme::INK_BODY)
                    }
                }),
        )
        .children(filter_mark)
        .child(own_presses(menu))
        .when(ctx.carried == Some(id), |this| {
            this.child(drag::lifted_veil(theme::RADIUS_ROW))
        })
        .tooltip(kit::tooltip_text(
            "Press to select, twice to recall · drag to move",
        ))
        .on_click(move |event, _, cx| {
            let twice = event.click_count() >= 2;
            choose.update(cx, move |state, actions| {
                state.selected_snapshot = Some(id);
                if twice {
                    actions.push(Action::RecallSnapshot(id));
                }
            });
        })
        .on_drag(
            CarriedSnapshot { id, name },
            move |carried: &CarriedSnapshot, grab, window, cx| {
                carrying.update(cx, |carrying, _| carrying.snapshot = Some(carried.id));
                // The list takes the keyboard while it is carried, so that
                // Escape can put it back.
                window.focus(&focus, cx);
                cx.new(|_| drag::Ghost::new(carried.name.clone()).grabbed_at(grab))
            },
        );
    ctx.listen_for_drops(line, index)
        .child(row)
        .into_any_element()
}

/// What a snapshot's menu needs, kept for when it opens.
struct SnapshotMenu {
    id: SnapshotId,
    name: String,
    summary: String,
    place: Placement,
    items: Vec<SnapshotItem>,
    folders: Vec<(SnapshotFolderId, String)>,
}

impl SnapshotMenu {
    fn menu(
        &self,
        menu: PopupMenu,
        window: &mut Window,
        cx: &mut Context<PopupMenu>,
        act: &Act,
    ) -> PopupMenu {
        let (id, place) = (self.id, self.place);
        let name = self.name.clone();
        let cue_name = self.name.clone();
        let folders_act = act.clone();
        let items = self.items.clone();
        let folders = self.folders.clone();
        menu.item(
            PopupMenuItem::new("Recall").on_click(act.click(move || Action::RecallSnapshot(id))),
        )
        .item(
            PopupMenuItem::new("Update with what is set now")
                .on_click(act.click(move || Action::UpdateSnapshot(id))),
        )
        .item(PopupMenuItem::new("Rename").on_click(
            act.click_with(move |state, _| state.renaming_snapshot = Some((id, name.clone()))),
        ))
        .item(
            hinted_item("Recall filter…", self.summary.clone()).on_click(act.click_with(
                move |state, _| state.snapshot_filter = Some(FilterTarget::Snapshot(id)),
            )),
        )
        .separator()
        .item(
            PopupMenuItem::new("Move up")
                .disabled(place.index == 0)
                .on_click(act.click(move || {
                    Action::MoveSnapshot(id, place.folder, place.index.saturating_sub(1))
                })),
        )
        .item(
            PopupMenuItem::new("Move down")
                .disabled(place.index + 1 >= place.len)
                .on_click(
                    act.click(move || Action::MoveSnapshot(id, place.folder, place.index + 1)),
                ),
        )
        .submenu("Move to folder", window, cx, move |menu, _, _| {
            move_to_folder(menu, id, place, &items, &folders, &folders_act)
        })
        .separator()
        .item(
            PopupMenuItem::new("Add to cue list")
                .on_click(act.click(move || Action::AddCue(cue_name.clone(), Some(id)))),
        )
        .item(PopupMenuItem::new("MIDI learn: recall").on_click(
            act.click(move || Action::Learn(ControlTarget::RecallSnapshot { snapshot: id })),
        ))
        .separator()
        .item(PopupMenuItem::new("Delete…").on_click(act.click(move || Action::DeleteSnapshot(id))))
    }
}

/// Out of folders, into one of them, or into a new one.
fn move_to_folder(
    mut menu: PopupMenu,
    id: SnapshotId,
    place: Placement,
    items: &[SnapshotItem],
    folders: &[(SnapshotFolderId, String)],
    act: &Act,
) -> PopupMenu {
    // Just after the folder it was in.
    let at = items
        .iter()
        .position(|item| matches!(item, SnapshotItem::Folder(f, _) if Some(*f) == place.folder))
        .map_or(items.len(), |i| i + 1);
    menu = menu.item(
        PopupMenuItem::new("Out of folders")
            .disabled(place.folder.is_none())
            .on_click(act.click(move || Action::MoveSnapshot(id, None, at))),
    );
    for (folder, name) in folders {
        let folder = *folder;
        menu = menu.item(
            PopupMenuItem::new(name.clone())
                .disabled(place.folder == Some(folder))
                .on_click(act.click(move || Action::MoveSnapshot(id, Some(folder), usize::MAX))),
        );
    }
    menu.separator().item(
        PopupMenuItem::new("New folder")
            .on_click(act.click(move || Action::AddSnapshotFolder(Some(id)))),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_column_is_shared_without_losing_the_snapshot_controls() {
        let gap = 8.0;
        // Plenty of room: the cue list takes what it needs, no more.
        let (cues, snapshots) = share_height(900.0, 3, gap);
        assert_eq!(cues, CUES_FIXED + 3.0 * ROW + 2.0 * ROW_GAP);
        assert_eq!(cues + gap + snapshots, 900.0);
        // A long cue list stops at half the column.
        let (cues, snapshots) = share_height(900.0, 40, gap);
        assert_eq!(cues, 450.0);
        assert_eq!(cues + gap + snapshots, 900.0);
        // A short column: the snapshots keep their controls.
        let (cues, snapshots) = share_height(520.0, 40, gap);
        assert!(snapshots >= SNAPSHOTS_MIN);
        assert_eq!(cues + gap + snapshots, 520.0);
        // Too short for both: each keeps its least, and the column scrolls.
        let (cues, snapshots) = share_height(300.0, 5, gap);
        assert_eq!((cues, snapshots), (CUES_MIN, SNAPSHOTS_MIN));
        // No cues: only room to say how to add them.
        assert_eq!(share_height(900.0, 0, gap).0, CUES_MIN);
    }

    /// Recall A, select B: Update and ⌘U both write to B, and say so; with
    /// nothing selected they write to A.
    #[test]
    fn update_and_its_shortcut_write_to_the_snapshot_named() {
        let snapshot = |id: u64, name: &str| Snapshot {
            id: SnapshotId(id),
            name: name.into(),
            ..Default::default()
        };
        let snapshots = vec![
            snapshot(1, "Intro"),
            snapshot(2, "Song 1"),
            snapshot(3, "Verse"),
        ];
        let (a, b) = (SnapshotId(2), SnapshotId(3));
        assert_eq!(update_target(Some(b), Some(a), &snapshots), Some(b));
        assert_eq!(update_target(None, Some(a), &snapshots), Some(a));
        assert_eq!(update_target(None, None, &snapshots), None);
        // A selection that was deleted falls back to the last recall.
        assert_eq!(
            update_target(Some(SnapshotId(9)), Some(a), &snapshots),
            Some(a)
        );
        assert_eq!(numbered(&snapshots, a).as_deref(), Some("02 Song 1"));
        assert_eq!(shorten("Verse", 16), "Verse");
        assert_eq!(shorten("Song 1 · second chorus", 10), "Song 1 ·…");
    }

    #[test]
    fn a_dropped_snapshot_moves_as_if_it_were_taken_out_first() {
        let snapshot = |id: u64, folder: Option<u64>| Snapshot {
            id: SnapshotId(id),
            name: format!("S{id}"),
            folder: folder.map(SnapshotFolderId),
            ..Default::default()
        };
        let snapshots = vec![snapshot(1, None), snapshot(2, None), snapshot(3, Some(9))];
        let folders = vec![SnapshotFolder {
            id: SnapshotFolderId(9),
            name: "Encore".into(),
            collapsed: false,
        }];
        let items = olh_core::snapshots::snapshot_items(&snapshots, &folders);
        let info = ShowInfo {
            snapshots: &snapshots,
            items: &items,
            folders: &folders,
            options: SnapshotOptions::default(),
            cue_list: None,
            cues: &[],
            next_cue: None,
            last_cue: None,
            cues_running: false,
            last_recalled: None,
            recall_mode: RecallMode::Parameters,
        };
        let carried = |id: u64| CarriedSnapshot {
            id: SnapshotId(id),
            name: String::new(),
        };
        let drop = |folder: Option<u64>, gap| SnapshotDrop {
            folder: folder.map(SnapshotFolderId),
            gap,
        };
        let moved = |action: Option<Action>| match action {
            Some(Action::MoveSnapshot(id, folder, index)) => {
                Some((id.0, folder.map(|f| f.0), index))
            }
            _ => None,
        };
        // Just before or after itself: no move.
        assert_eq!(
            moved(drop_action(info.items, &carried(1), drop(None, 0))),
            None
        );
        assert_eq!(
            moved(drop_action(info.items, &carried(1), drop(None, 1))),
            None
        );
        // Below the second: second place once it is out.
        assert_eq!(
            moved(drop_action(info.items, &carried(1), drop(None, 2))),
            Some((1, None, 1))
        );
        // Onto the folder: at its end.
        assert_eq!(
            moved(drop_action(info.items, &carried(1), drop(Some(9), 1))),
            Some((1, Some(9), 1))
        );
        // Out of the folder, to the top.
        assert_eq!(
            moved(drop_action(info.items, &carried(3), drop(None, 0))),
            Some((3, None, 0))
        );
        assert_eq!(
            filter_summary(&SnapshotFilter::default()),
            "Recalls everything it stores"
        );
    }

    #[test]
    fn a_drag_lands_in_the_gap_nearest_the_pointer() {
        let folder = SnapshotFolderId(9);
        let drop = |folder: Option<SnapshotFolderId>, gap| SnapshotDrop { folder, gap };
        // A snapshot, an open folder with two, and another snapshot.
        let lines = [
            Line::Top(0),
            Line::Folder(folder, 2, 1),
            Line::Member(folder, 0),
            Line::Member(folder, 1),
            Line::Top(2),
        ];
        // The upper half of the first line: before it.
        assert_eq!(drop_beside(&lines, 3, 0, false), drop(None, 0));
        // The lower half of the folder's line: before its first snapshot.
        assert_eq!(drop_beside(&lines, 3, 1, true), drop(Some(folder), 0));
        // The lower half of the folder's last snapshot: after the folder.
        assert_eq!(drop_beside(&lines, 3, 3, true), drop(None, 2));
        // The lower half of the last line: at the end of the list.
        assert_eq!(drop_beside(&lines, 3, 4, true), drop(None, 3));
        // Onto the folder's own line: at its end.
        assert_eq!(lines[1].onto(), Some(drop(Some(folder), 2)));
        assert_eq!(lines[0].onto(), None);
        // The bar is above the line the snapshot would go before, or after
        // the last line.
        assert_eq!(bar_above(&lines, drop(Some(folder), 1)), Some(3));
        assert_eq!(bar_above(&lines, drop(None, 2)), Some(4));
        assert_eq!(bar_above(&lines, drop(None, 3)), None);
    }

    #[test]
    fn new_names_and_the_place_in_the_cue_list_read_naturally() {
        assert_eq!(new_snapshot_name("  Verse ", 3), "Verse");
        assert_eq!(new_snapshot_name("   ", 3), "Snapshot 4");
        assert_eq!(
            cue_place(Some("Show"), Some(1), 3).as_deref(),
            Some("Show · 2 of 3")
        );
        assert_eq!(cue_place(Some("Show"), None, 3).as_deref(), Some("Show"));
        assert_eq!(cue_place(None, Some(1), 3), None);
        assert_eq!(recall_mode_label(RecallMode::FullState), "Full state");
    }

    #[test]
    fn the_snapshots_get_what_the_cue_card_really_leaves() {
        let gap = 8.0;
        // The empty cue list's few lines of text make its card taller than
        // planned: the snapshots shrink by as much, so the column still
        // adds up and nothing is pushed below its bottom.
        let (planned, _) = share_height(700.0, 0, gap);
        let used = planned + 26.0;
        let snapshots = snapshots_share(700.0, used, gap);
        assert_eq!(used + gap + snapshots, 700.0);
        // Never below their least: then the column scrolls instead.
        assert_eq!(snapshots_share(300.0, 200.0, gap), SNAPSHOTS_MIN);
    }
}
