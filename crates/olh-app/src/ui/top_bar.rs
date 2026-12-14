//! The header (session, menus, status lights, tempo), the MIDI-learn notice
//! under it, and the status bar at the bottom of the window.

use std::cell::Cell;
use std::collections::BTreeMap;
use std::rc::Rc;

use gpui_kit::component::input::{Escape, Input, InputEvent, InputState};
use gpui_kit::component::menu::{ContextMenuExt, DropdownMenu, PopupMenuItem};
use gpui_kit::component::popover::Popover;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::Selectable;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    div, px, Anchor, AnyElement, AnyView, App as Gpui, AppContext, Context, Div, ElementId, Entity,
    InteractiveElement, Interactivity, IntoElement, ParentElement, Pixels, Point, RenderOnce, Rgba,
    SharedString, Stateful, StatefulInteractiveElement, StyleRefinement, Styled, Subscription,
    Window,
};
use olh_audio::{Latency, StreamInfo, NULL_DEVICE_ID};
use olh_core::layout::Shape;
use olh_core::transport::MidiClockSettings;
use olh_core::{ControlTarget, EngineStats};

use super::act::{Act, Frame};
use super::kit::{self, Led, Pill};
use super::{processing, theme, widgets, Action, UiState, MONO_IN_HINT};

pub struct TopBarInfo<'a> {
    pub session_name: &'a str,
    /// File the session was last saved to or opened from.
    pub session_file: Option<String>,
    pub modified: bool,
    pub stream: Option<&'a StreamInfo>,
    pub stats: EngineStats,
    /// Dropouts since the count was last reset.
    pub xruns: u64,
    /// When the count started, in seconds since the UNIX epoch.
    pub xruns_since: f64,
    pub tempo: f64,
    /// Description of the target waiting for a MIDI message, if any.
    pub learning: Option<String>,
    pub midi_ports: usize,
    pub latency_compensation: bool,
    /// The snapshot recalled last, from anywhere.
    pub snapshot: Option<(olh_core::SnapshotId, String)>,
    /// Settings of one kind of plugin may be put on another.
    pub settings_across_kinds: bool,
    /// Agents and scripts may control the show.
    pub agent_control: bool,
    /// Quick Assign is on.
    pub quick_assign: bool,
    pub playing: bool,
    /// Where the transport is: `12.3.1`.
    pub position: String,
    pub time_signature: olh_core::transport::TimeSignature,
    /// Following a MIDI clock: on or off, from which input, whether one
    /// is arriving.
    pub clock: super::transport::ClockInfo<'a>,
}

/// The state of the audio device, as a light and a word.
pub fn audio_light(stream: Option<&StreamInfo>, running: bool) -> (Led, String) {
    match stream {
        // Says what matters during a show: nothing is heard.
        Some(stream) if running && stream.device_id == NULL_DEVICE_ID => {
            (Led::Caution, "No sound out".to_string())
        }
        Some(stream) if running => (Led::On, shorten(&stream.device_name, 22)),
        _ => (Led::Alert, "Stopped".to_string()),
    }
}

/// The state of the processor: calm, busy, or out of time.
pub fn cpu_light(load: f32, peak: f32) -> Led {
    if load >= 0.8 || peak >= 1.0 {
        Led::Alert
    } else if load >= 0.5 || peak >= 0.75 {
        Led::Caution
    } else {
        Led::On
    }
}

/// `text` cut to `max` characters, with an ellipsis if anything was lost.
pub fn shorten(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        text.to_string()
    } else {
        let kept: String = text.chars().take(max.saturating_sub(1)).collect();
        format!("{}…", kept.trim_end())
    }
}

/// `48`, `44.1`: a sample rate in kHz.
fn kilohertz(rate: f64) -> String {
    let text = format!("{:.1}", rate / 1000.0);
    text.strip_suffix(".0").map(str::to_string).unwrap_or(text)
}

// --- what the header says, in words ---------------------------------------------

/// What the header has room to say.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Room {
    /// Wide enough for the latency, and for wider gaps between the lights.
    pub roomy: bool,
    pub midi: bool,
    pub position: bool,
    /// The dropouts and the snapshot.
    pub showing: bool,
}

/// How much room `width` (the inside of the header) gives. The Quick Assign
/// pill, when it is on, takes the MIDI light's place and, when narrower
/// still, the transport position's.
pub fn room(width: f32, quick_assign: bool) -> Room {
    let roomy = width >= 1120.0;
    let (midi, position) = if quick_assign {
        (width >= 1400.0, width >= 1240.0)
    } else {
        (roomy, roomy)
    };
    Room {
        roomy,
        midi,
        position,
        // Narrow, the latency waits in Setup → Audio device; narrow with
        // Quick Assign on (setting up, not a show), so do the dropouts and
        // the snapshot.
        showing: !(quick_assign && !roomy),
    }
}

/// The session's name, and the line under it: where it is kept and whether
/// it has changed since.
fn session_lines(name: &str, file: Option<&str>, modified: bool) -> (String, String) {
    let name = if name.is_empty() { "Untitled" } else { name };
    let saved = match (file, modified) {
        (Some(file), true) => format!("{file} · unsaved changes"),
        (Some(file), false) => file.to_string(),
        (None, true) => "Not saved yet".to_string(),
        (None, false) => "New session".to_string(),
    };
    (name.to_string(), saved)
}

/// The audio block's caption: the rate and the buffer while audio runs.
fn audio_title(stream: Option<&StreamInfo>, running: bool) -> String {
    match stream {
        Some(stream) if running => format!(
            "Audio · {} kHz · {}",
            kilohertz(stream.sample_rate),
            stream.buffer_size
        ),
        _ => "Audio".to_string(),
    }
}

/// The interface's round trip, or that there is none.
fn latency_word(round_trip_ms: Option<f64>) -> String {
    match round_trip_ms {
        Some(ms) => format!("{ms:.1} ms"),
        None => "None".to_string(),
    }
}

/// How the chains share the processor.
fn cores_text(threads: usize) -> String {
    match threads {
        1 => "Every chain on one core.".to_string(),
        n => format!(
            "Chains that do not feed each other are processed at the same time, on up to {n} \
             cores."
        ),
    }
}

/// Since when the dropouts are counted: "Counted since 17:34".
pub fn dropouts_since(since: f64) -> String {
    format!("Counted since {}", super::timeline::clock(since, false))
}

fn dropouts_light(xruns: u64) -> (Led, String) {
    if xruns == 0 {
        (Led::Off, "None".to_string())
    } else {
        (Led::Alert, xruns.to_string())
    }
}

fn midi_light(learning: bool, ports: usize) -> (Led, String) {
    match (learning, ports) {
        (true, _) => (Led::Pending, "Learning".to_string()),
        (false, 0) => (Led::Off, "None".to_string()),
        (false, 1) => (Led::On, "1 input".to_string()),
        (false, n) => (Led::On, format!("{n} inputs")),
    }
}

fn midi_listening(ports: usize) -> String {
    match ports {
        0 => "No MIDI inputs are connected.".to_string(),
        1 => "Listening to 1 MIDI input.".to_string(),
        n => format!("Listening to {n} MIDI inputs."),
    }
}

fn snapshot_word(snapshot: Option<&str>) -> String {
    snapshot.map_or_else(|| "None".to_string(), |name| shorten(name, 20))
}

fn snapshot_explanation(snapshot: Option<&str>) -> String {
    match snapshot {
        Some(name) => format!(
            "“{name}”, from the list, a cue or a controller. What is heard may have been \
             changed since."
        ),
        None => "No snapshot has been recalled yet.".to_string(),
    }
}

/// What the transport position says when pointed at.
fn clock_hint(following: bool, arriving: bool) -> &'static str {
    match (following, arriving) {
        (true, true) => "Following the MIDI clock · press to choose where it comes from",
        (true, false) => {
            "Following a MIDI clock, but none is arriving · press to choose where it comes from"
        }
        (false, _) => "Where the transport is · press to follow a MIDI clock",
    }
}

/// The tempo's range, in beats per minute.
pub const TEMPO_MIN: f64 = 20.0;
pub const TEMPO_MAX: f64 = 400.0;
/// Beats per minute per pixel the tempo is dragged.
const TEMPO_SPEED: f64 = 0.1;

/// The tempo after dragging it `dx` right and `dy` down from `start`: up
/// for right and up, in tenths, within range. `fine` (Shift) is ten times
/// slower.
fn drag_tempo(start: f64, dx: f32, dy: f32, fine: bool) -> f64 {
    let speed = if fine {
        TEMPO_SPEED / 10.0
    } else {
        TEMPO_SPEED
    };
    let tempo = start + f64::from(dx - dy) * speed;
    ((tempo * 10.0).round() / 10.0).clamp(TEMPO_MIN, TEMPO_MAX)
}

/// A tempo typed in: `128`, `92.5`, `92,5`, `140 bpm`; within range.
fn parse_tempo(text: &str) -> Option<f64> {
    let text = text.trim();
    let text = text
        .strip_suffix("bpm")
        .or_else(|| text.strip_suffix("BPM"))
        .unwrap_or(text)
        .trim()
        .replace(',', ".");
    let tempo: f64 = text.parse().ok()?;
    tempo.is_finite().then(|| tempo.clamp(TEMPO_MIN, TEMPO_MAX))
}

// --- parts the header is made of ------------------------------------------------

/// A tooltip that reads `data` as it is in the frame being drawn, so one
/// left open keeps up with the figures it explains. `id` keeps tooltips
/// apart.
pub(super) fn live_tooltip<T: 'static>(
    f: &mut Frame,
    id: &'static str,
    data: T,
    content: impl Fn(&T) -> AnyElement + 'static,
) -> impl Fn(&mut Window, &mut Gpui) -> AnyView + 'static {
    let slot = f.window.use_keyed_state(id, f.cx, |_, _| None::<T>);
    slot.update(f.cx, |slot, _| *slot = Some(data));
    let content = Rc::new(content);
    move |window, cx| {
        let slot = slot.clone();
        let content = content.clone();
        Tooltip::element(move |_, cx| {
            tip_frame().children(slot.read(cx).as_ref().map(|data| content(data)))
        })
        .build(window, cx)
    }
}

/// A tooltip's contents: a few lines read, never pressed, as close as text.
fn tip_frame() -> Div {
    kit::column()
        .gap(px(4.0))
        .py(px(6.0))
        .max_w(px(340.0))
        .line_height(gpui_kit::relative(1.35))
}

/// A tooltip of a few words, wrapped when it runs long.
fn tip_text(text: impl Into<SharedString>) -> impl Fn(&mut Window, &mut Gpui) -> AnyView + 'static {
    let text: SharedString = text.into();
    move |window, cx| {
        let text = text.clone();
        Tooltip::element(move |_, _| {
            div()
                .max_w(px(340.0))
                .py(px(2.0))
                .line_height(gpui_kit::relative(1.35))
                .child(text.clone())
        })
        .build(window, cx)
    }
}

/// A tooltip line of body text.
fn tip_line(text: impl Into<SharedString>) -> Div {
    kit::body(text)
}

/// Something pressed that opens a menu or a popup and is not a pill: the
/// menus' words, the transport position, the time signature. It is lit
/// while what it opened is open, and its tooltip keeps out of the way then.
#[derive(IntoElement)]
struct Trigger {
    base: Stateful<Div>,
    open: bool,
    tip: Option<&'static str>,
}

impl Trigger {
    fn new(id: impl Into<ElementId>) -> Self {
        Self {
            base: div()
                .id(id)
                .flex()
                .flex_row()
                .flex_none()
                .items_center()
                .h(px(theme::TOUCH))
                .rounded(px(theme::RADIUS_ROW))
                .whitespace_nowrap()
                .cursor_pointer()
                .hover(|s| s.bg(theme::ROW)),
            open: false,
            tip: None,
        }
    }

    fn tip(mut self, tip: &'static str) -> Self {
        self.tip = Some(tip);
        self
    }
}

impl Styled for Trigger {
    fn style(&mut self) -> &mut StyleRefinement {
        self.base.style()
    }
}

impl InteractiveElement for Trigger {
    fn interactivity(&mut self) -> &mut Interactivity {
        self.base.interactivity()
    }
}

impl StatefulInteractiveElement for Trigger {}

impl ParentElement for Trigger {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.base.extend(elements)
    }
}

impl Selectable for Trigger {
    fn selected(mut self, selected: bool) -> Self {
        self.open = selected;
        self
    }

    fn is_selected(&self) -> bool {
        self.open
    }
}

impl DropdownMenu for Trigger {}

impl RenderOnce for Trigger {
    fn render(self, _: &mut Window, _: &mut Gpui) -> impl IntoElement {
        let tip = self.tip.filter(|_| !self.open);
        self.base
            .when(self.open, |this| this.bg(theme::ROW_HOVER))
            .when_some(tip, |this, tip| this.tooltip(tip_text(tip)))
    }
}

/// Whether a right-click menu was opened from under the pointer: its
/// tooltip keeps out of the way until the pointer has left.
fn menu_opened(f: &mut Frame, id: &'static str) -> Entity<bool> {
    f.window.use_keyed_state(id, f.cx, |_, _| false)
}

/// `element`, with a right-click menu that quiets `opened` while it is up.
fn with_quiet_menu(element: Stateful<Div>, opened: &Entity<bool>) -> Stateful<Div> {
    let down = opened.clone();
    let left = opened.clone();
    element
        .on_mouse_down(gpui_kit::MouseButton::Right, move |_, _, cx| {
            down.update(cx, |opened, cx| {
                *opened = true;
                cx.notify();
            })
        })
        .on_hover(move |hovered, _, cx| {
            if !*hovered {
                left.update(cx, |opened, cx| {
                    if *opened {
                        *opened = false;
                        cx.notify();
                    }
                })
            }
        })
}

const STATUS_GROUP: &str = "status-block";

/// A status light or readout that can be pressed: a fingertip high however
/// short its two lines are, with a ring around them under the pointer.
fn status_button(id: &'static str, content: impl IntoElement) -> Stateful<Div> {
    div()
        .id(id)
        .group(STATUS_GROUP)
        .flex_none()
        .h(px(theme::TOUCH))
        .flex()
        .items_center()
        .whitespace_nowrap()
        .cursor_pointer()
        .child(
            // The ring sits around the words, outside the space they take.
            div()
                .mx(px(-6.0))
                .my(px(-3.0))
                .px(px(5.0))
                .py(px(2.0))
                .border_1()
                .rounded(px(theme::RADIUS_ROW))
                .border_color(theme::with_alpha(theme::RING, 0.0))
                .group_hover(STATUS_GROUP, |s| s.border_color(theme::RING))
                .child(content),
        )
}

/// A row of a menu: a fingertip high, with its explanation under the
/// pointer.
fn menu_row(id: &'static str, label: &'static str, tip: Option<&'static str>) -> Stateful<Div> {
    div()
        .id(id)
        .flex_1()
        .min_h(px(theme::TOUCH))
        .flex()
        .items_center()
        .text_size(px(theme::SIZE_BODY))
        .whitespace_nowrap()
        .child(label)
        .when_some(tip, |this, tip| this.tooltip(tip_text(tip)))
}

/// A row of a menu with a box that is ticked when `on`.
fn check_row(id: &'static str, label: &'static str, tip: &'static str, on: bool) -> Stateful<Div> {
    let tick = div()
        .size(px(18.0))
        .flex_none()
        .rounded(px(5.0))
        .flex()
        .items_center()
        .justify_center()
        .map(|b| {
            if on {
                b.bg(theme::INK)
                    .child(kit::glyph(kit::Glyph::Check, theme::SIGNAL_INK, 13.0))
            } else {
                b.border_1().border_color(theme::INK_QUIET)
            }
        });
    div()
        .id(id)
        .flex_1()
        .min_h(px(theme::TOUCH))
        .flex()
        .flex_row()
        .items_center()
        .gap(px(8.0))
        .text_size(px(theme::SIZE_BODY))
        .whitespace_nowrap()
        .child(tick)
        .child(label)
        .tooltip(tip_text(tip))
}

/// A menu item: its row, and what pressing it does. The menu closes after.
fn menu_item(
    id: &'static str,
    label: &'static str,
    tip: Option<&'static str>,
    on_click: impl Fn(&gpui_kit::ClickEvent, &mut Window, &mut Gpui) + 'static,
) -> PopupMenuItem {
    PopupMenuItem::element(move |_, _| menu_row(id, label, tip)).on_click(on_click)
}

/// The header: session, menus, audio, processing and the transport.
pub fn header(info: &TopBarInfo<'_>, state: &mut UiState, f: &mut Frame) -> AnyElement {
    // The inside of the header: the window less its margins, the card's
    // padding and its edge.
    let width = f32::from(f.window.viewport_size().width) - 2.0 * theme::GAP - 2.0 * 14.0 - 2.0;
    let room = room(width, info.quick_assign);

    let mut status = kit::row()
        .flex_none()
        .gap(px(if room.roomy { 22.0 } else { 14.0 }))
        .child(audio_block(info, f));
    if room.roomy {
        status = status.child(latency_block(info, f));
    }
    status = status.child(cpu_light_block(info, state, f));
    if room.showing {
        status = status.child(dropouts_block(info, f));
    }
    if room.midi {
        status = status.child(midi_block(info, f));
    }
    if room.showing {
        status = status.child(snapshot_block(info, f));
    }
    if info.quick_assign {
        // Hard to miss while it is on: every touch maps.
        status = status.child(
            Pill::new("quick-assign", "Quick Assign")
                .kind(kit::Kind::Caution)
                .tooltip("Press to stop linking controls (⌘⇧A)")
                .on_click(f.click(|| Action::SetQuickAssign(false))),
        );
    }
    status = status
        .child(transport_block(info, room.position, f))
        .child(tempo_block(info, f));

    kit::card()
        .px(px(14.0))
        .py(px(8.0))
        .child(
            kit::row()
                .h(px(theme::TOUCH))
                .min_w_0()
                .child(session_title(info, if room.roomy { 240.0 } else { 170.0 }))
                // A hairline between what the session is and what can be done.
                .child(
                    div()
                        .flex_none()
                        .w(px(13.0))
                        .h(px(26.0))
                        .flex()
                        .justify_center()
                        .child(div().w(px(1.0)).h_full().bg(theme::HAIRLINE)),
                )
                .child(menus(info, state, f))
                .child(kit::fill().min_w(px(theme::TOUCH_GAP)))
                .child(status),
        )
        .into_any_element()
}

fn session_title(info: &TopBarInfo<'_>, max_width: f32) -> Div {
    let (name, saved) = session_lines(
        info.session_name,
        info.session_file.as_deref(),
        info.modified,
    );
    let one_line = |d: Div| {
        d.min_w_0()
            .overflow_hidden()
            .whitespace_nowrap()
            .text_ellipsis()
    };
    // The one part of the header that gives way when the row is full: it
    // is cut short, never the lights or the transport.
    kit::column()
        .flex_shrink_1()
        .min_w_0()
        .max_w(px(max_width))
        .h(px(theme::TOUCH))
        .justify_center()
        .child(one_line(kit::title(name).line_height(px(24.0))))
        .child(
            kit::row()
                .min_w_0()
                .gap(px(4.0))
                .when(info.modified, |this| this.child(kit::led(Led::Caution)))
                .child(one_line(kit::hint(saved).line_height(px(16.0)))),
        )
}

/// What the Setup menu ticks, as it is now: read by the open menu, so it
/// shows a change at once.
#[derive(Clone, Copy, Default)]
struct SetupChecks {
    across: bool,
    agents: bool,
    compensate: bool,
    browser: bool,
    timeline: bool,
    thumbnails: bool,
}

const ACROSS_TIP: &str = "Let settings and snapshots of one kind of plugin be put on another, \
     parameter by parameter: between two versions or formats of a plugin, say. A reverb's \
     settings on a distortion mean nothing, so this is off unless you need it. Kept on this \
     computer.";
const AGENTS_TIP: &str = "Let AI agents and scripts on this computer do anything you can do \
     here, through `olh mcp` and `olh do`: build the show, set plugins, recall snapshots, fire \
     cues. Nothing on the network can connect, and what an agent does is shown in the status \
     line. Kept on this computer.";
const COMPENSATION_TIP: &str = "Where chains meet, delay the ones with less plugin latency so \
     they arrive together with the slowest: no comb filtering between parallel chains. The \
     slowest path is never made later. Saved with the session.";
const BROWSER_TIP: &str = "The list of installed plugins beside the chains. Every chain can \
     also add plugins from its own Add plugin row.";
const TIMELINE_TIP: &str = "A recording of the load over time, with dropouts and cues marked";
const THUMBNAILS_TIP: &str = "A picture of each plugin's editor in its row, taken while the \
     editor is open. Kept on this computer for every copy of the plugin.";
const LOG_TIP: &str = "What the app has been doing, and why something failed: plugins that \
     could not be loaded, audio devices that went away. The run before is kept beside it.";

fn menu_word(id: &'static str, label: &'static str) -> Trigger {
    // Words without a frame, but with a fingertip of room around each.
    Trigger::new(id)
        .px(px(12.0))
        .text_size(px(theme::SIZE_BODY))
        .font_weight(theme::MEDIUM)
        .text_color(theme::INK_BODY)
        .child(label)
}

fn menus(info: &TopBarInfo<'_>, state: &UiState, f: &mut Frame) -> Div {
    let act = f.act.clone();
    let session = {
        let act = act.clone();
        menu_word("session-menu", "Session").dropdown_menu(move |menu, _, _| {
            menu.min_w(px(200.0))
                .item(menu_item(
                    "new",
                    "New",
                    None,
                    act.click(|| Action::NewSession),
                ))
                .item(menu_item(
                    "open",
                    "Open…",
                    None,
                    act.click(|| Action::OpenSession),
                ))
                .separator()
                .item(menu_item(
                    "save",
                    "Save",
                    None,
                    act.click(|| Action::SaveSession),
                ))
                .item(menu_item(
                    "save-as",
                    "Save as…",
                    None,
                    act.click(|| Action::SaveSessionAs),
                ))
        })
    };

    let selected = state.selected_chain;
    let chain = {
        let act = act.clone();
        menu_word("chain-menu", "Chain").dropdown_menu(move |menu, _, _| {
            let mut menu = menu.min_w(px(260.0));
            for (id, label, shape) in [
                ("mono", "Add mono chain", Shape::even(1)),
                ("stereo", "Add stereo chain", Shape::even(2)),
                (
                    "mono-in",
                    "Add mono in, stereo out chain",
                    Shape::mono_in(2),
                ),
                ("4ch", "Add 4-channel chain", Shape::even(4)),
                ("6ch", "Add 6-channel chain", Shape::even(6)),
                ("8ch", "Add 8-channel chain", Shape::even(8)),
            ] {
                let tip = shape.widens().then_some(MONO_IN_HINT);
                menu = menu.item(menu_item(
                    id,
                    label,
                    tip,
                    act.click(move || Action::AddChain(shape)),
                ));
            }
            menu.separator().item(
                PopupMenuItem::element(move |_, _| {
                    menu_row(
                        "duplicate",
                        "Duplicate selected chain",
                        Some(if selected.is_some() {
                            "A muted copy, right after it"
                        } else {
                            "Select a chain first"
                        }),
                    )
                })
                .disabled(selected.is_none())
                .on_click(act.click_with(move |_, actions| {
                    if let Some(id) = selected {
                        actions.push(Action::DuplicateChain(id));
                    }
                })),
            )
        })
    };

    let checks = f
        .window
        .use_keyed_state("setup-checks", f.cx, |_, _| SetupChecks::default());
    let now = SetupChecks {
        across: info.settings_across_kinds,
        agents: info.agent_control,
        compensate: info.latency_compensation,
        browser: state.show_browser,
        timeline: state.show_timeline,
        thumbnails: state.show_thumbnails,
    };
    checks.update(f.cx, |checks, _| *checks = now);
    let setup = {
        let act = act.clone();
        menu_word("setup-menu", "Setup").dropdown_menu(move |menu, _, _| {
            let window_item = |id: &'static str,
                               label: &'static str,
                               tip: Option<&'static str>,
                               open: fn(&mut UiState)| {
                menu_item(id, label, tip, act.click_with(move |state, _| open(state)))
            };
            // A tick that stays: the menu stays open, and shows the change.
            let lasting = |id: &'static str,
                           label: &'static str,
                           tip: &'static str,
                           get: fn(&SetupChecks) -> bool,
                           set: fn(bool) -> Action| {
                let checks = checks.clone();
                let act = act.clone();
                PopupMenuItem::element(move |_, cx| {
                    let on = get(checks.read(cx));
                    let act = act.clone();
                    check_row(id, label, tip, on).on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        act.send(cx, set(!on));
                    })
                })
            };
            // A tick that closes the menu.
            let closing =
                |id: &'static str,
                 label: &'static str,
                 tip: &'static str,
                 get: fn(&SetupChecks) -> bool,
                 toggle: fn(&mut UiState, &mut Vec<Action>, bool)| {
                    let shown = checks.clone();
                    let read = checks.clone();
                    let act = act.clone();
                    PopupMenuItem::element(move |_, cx| {
                        check_row(id, label, tip, get(shown.read(cx)))
                    })
                    .on_click(move |_, _, cx| {
                        let on = get(read.read(cx));
                        act.update(cx, |state, actions| toggle(state, actions, !on));
                    })
                };
            let mut menu = menu
                .min_w(px(280.0))
                .item(window_item("audio", "Audio device…", None, |s| {
                    s.show_audio_settings = true
                }))
                .item(window_item("routing", "Routing matrix…", None, |s| {
                    s.show_routing = true
                }))
                .item(window_item("mappings", "MIDI control…", None, |s| {
                    s.show_mappings = true
                }))
                .item(window_item(
                    "midi-routing",
                    "MIDI routing…",
                    Some("Which MIDI plays which plugin, filtered and changed on the way"),
                    |s| s.show_midi_routing = true,
                ))
                .item(window_item(
                    "controllers",
                    "Controllers…",
                    Some("Hardware controllers, and the maps of what their controls drive"),
                    |s| s.show_controllers = true,
                ))
                .item(window_item(
                    "transport",
                    "Tempo and transport…",
                    Some("The time signature, following a MIDI clock, tap tempo"),
                    |s| s.show_transport = true,
                ))
                .item(window_item(
                    "osc",
                    "OSC…",
                    Some("Control from the network: Companion, Stream Deck, QLab, TouchOSC"),
                    |s| s.show_osc = true,
                ))
                .item(menu_item(
                    "stop-notes",
                    "Stop all notes",
                    Some("Stop every note the MIDI routes are playing"),
                    act.click(|| Action::StopAllNotes),
                ))
                .separator()
                .item(lasting(
                    "across",
                    "Settings across plugin kinds",
                    ACROSS_TIP,
                    |c| c.across,
                    Action::SetSettingsAcrossKinds,
                ))
                .item(lasting(
                    "agents",
                    "Agent control",
                    AGENTS_TIP,
                    |c| c.agents,
                    Action::SetAgentControl,
                ))
                .item(closing(
                    "compensation",
                    "Latency compensation",
                    COMPENSATION_TIP,
                    |c| c.compensate,
                    |_, actions, on| actions.push(Action::SetLatencyCompensation(on)),
                ))
                .separator()
                .item(closing(
                    "browser",
                    "Plugin list",
                    BROWSER_TIP,
                    |c| c.browser,
                    |state, _, on| state.show_browser = on,
                ))
                .item(closing(
                    "timeline",
                    "CPU timeline",
                    TIMELINE_TIP,
                    |c| c.timeline,
                    |state, _, on| state.show_timeline = on,
                ));
            if crate::editor_window::EditorWindows::supported() {
                menu = menu.item(closing(
                    "thumbnails",
                    "Plugin thumbnails",
                    THUMBNAILS_TIP,
                    |c| c.thumbnails,
                    |state, _, on| state.show_thumbnails = on,
                ));
            }
            menu.separator().item(menu_item(
                "log",
                "Show log file",
                Some(LOG_TIP),
                act.click(|| Action::ShowLog),
            ))
        })
    };

    kit::row()
        .flex_none()
        .child(session)
        .child(chain)
        .child(setup)
}

/// What the audio block's tooltip says.
struct AudioTip {
    device: Option<(String, f64, u32, usize, usize, f64, bool)>,
}

fn audio_block(info: &TopBarInfo<'_>, f: &mut Frame) -> Stateful<Div> {
    let running = info.stats.running;
    let (light, word) = audio_light(info.stream, running);
    let title = audio_title(info.stream, running);
    let tip = AudioTip {
        device: info.stream.filter(|_| running).map(|stream| {
            (
                stream.device_name.clone(),
                stream.sample_rate,
                stream.buffer_size,
                stream.inputs,
                stream.outputs,
                stream.round_trip_ms(),
                stream.device_id == NULL_DEVICE_ID,
            )
        }),
    };
    let tooltip = live_tooltip(f, "tip-audio", tip, |tip| {
        let lines = match &tip.device {
            Some((name, rate, buffer, inputs, outputs, round_trip, null)) => kit::column()
                .gap(px(4.0))
                .child(kit::strong(name.clone()))
                .child(tip_line(format!("{rate} Hz · {buffer} samples per buffer")))
                .child(tip_line(format!("{inputs} in · {outputs} out")))
                .child(tip_line(format!("Hardware round trip: {round_trip:.1} ms")))
                .when(*null, |this| {
                    this.child(
                        tip_line("Nothing is being heard: no audio device is open.")
                            .text_color(theme::CAUTION),
                    )
                }),
            None => kit::column().child(kit::strong("Audio is stopped")),
        };
        kit::column()
            .gap(px(4.0))
            .child(lines)
            .child(kit::hint("Click to choose a device"))
            .into_any_element()
    });
    status_button("audio-block", kit::status_light(&title, light, word))
        .tooltip(tooltip)
        .on_click(f.click_with(|state, _| state.show_audio_settings = true))
}

/// The audio interface's round trip, as its driver reports it. Plugins add
/// to it; each chain says by how much.
fn latency_block(info: &TopBarInfo<'_>, f: &mut Frame) -> Stateful<Div> {
    let stream = info
        .stream
        .filter(|s| info.stats.running && s.device_id != NULL_DEVICE_ID);
    let word = latency_word(stream.map(StreamInfo::round_trip_ms));
    let tip = stream.map(|stream| {
        (
            stream.round_trip_ms(),
            stream.input_latency,
            stream.output_latency,
            stream.sample_rate,
        )
    });
    let tooltip = live_tooltip(f, "tip-latency", tip, |tip| {
        kit::column()
            .gap(px(4.0))
            .child(kit::strong("Audio interface latency"))
            .map(|this| match *tip {
                Some((round_trip, input, output, rate)) => this
                    .child(tip_line(format!(
                        "Round trip {round_trip:.2} ms: from the input converter to the output \
                         converter, as the driver reports it, before any plugin."
                    )))
                    .child(div().py(px(2.0)).child(latency_parts_grid(
                        "latency-parts",
                        input,
                        output,
                        rate,
                    )))
                    .child(kit::hint(
                        "Plugins add to this: each chain says how much under its plugins.",
                    )),
                None => this.child(tip_line("No audio device is open.")),
            })
            .child(kit::hint("Click for the audio device settings"))
            .into_any_element()
    });
    let figure = kit::figure_strong(word).text_color(if stream.is_some() {
        theme::INK
    } else {
        theme::INK_FAINT
    });
    status_button(
        "latency-block",
        kit::status_block("Latency", kit::text_row().child(figure)),
    )
    .tooltip(tooltip)
    .on_click(f.click_with(|state, _| state.show_audio_settings = true))
}

/// What the audio device's latency is made of, each way: a small table of
/// its parts in frames and milliseconds. `id` keeps two tables apart.
pub fn latency_parts_grid(
    id: &str,
    input: Latency,
    output: Latency,
    sample_rate: f64,
) -> AnyElement {
    let ms = |frames: u32| -> String {
        if sample_rate > 0.0 {
            format!("{:.2}", f64::from(frames) / sample_rate * 1000.0)
        } else {
            format!("{frames} smp")
        }
    };
    // Figures to read, not controls to press: as tall as their text. One
    // column of cells each, so that the figures line up.
    let cell = |d: Div| d.h(px(20.0)).flex().items_center().whitespace_nowrap();
    let mut names = kit::column().gap(px(3.0)).child(cell(kit::caption("ms")));
    let mut ins = kit::column().gap(px(3.0)).child(cell(kit::caption("In")));
    let mut outs = kit::column().gap(px(3.0)).child(cell(kit::caption("Out")));
    for (name, get) in [
        (
            "Converters",
            (|l: &Latency| l.converter) as fn(&Latency) -> u32,
        ),
        ("Device", |l| l.device),
        ("Safety offset", |l| l.safety_offset),
        ("Buffer", |l| l.buffer),
    ] {
        names = names.child(cell(kit::body(name).text_color(theme::INK_SOFT)));
        ins = ins.child(cell(
            kit::figure(ms(get(&input))).text_color(theme::INK_SOFT),
        ));
        outs = outs.child(cell(
            kit::figure(ms(get(&output))).text_color(theme::INK_SOFT),
        ));
    }
    names = names.child(cell(kit::strong("Total")));
    ins = ins.child(cell(kit::figure(ms(input.total()))));
    outs = outs.child(cell(kit::figure(ms(output.total()))));
    kit::row()
        .id(SharedString::from(id.to_string()))
        .items_start()
        .gap(px(18.0))
        .child(names)
        .child(ins)
        .child(outs)
        .into_any_element()
}

fn cpu_light_block(info: &TopBarInfo<'_>, state: &UiState, f: &mut Frame) -> Stateful<Div> {
    let load = info.stats.load;
    // The peak the engine reports is the worst buffer since the last frame;
    // the readout holds on to it long enough to be seen.
    let peak = state.processing.peak_load();
    let light = cpu_light(load, peak);
    let word = format!("{:.0} %", load * 100.0);
    let color = trouble_color(light);
    let tip = (load, peak, info.stats.running, info.stats.threads);
    let tooltip = live_tooltip(f, "tip-cpu", tip, |&(load, peak, running, threads)| {
        kit::column()
            .gap(px(4.0))
            .child(kit::strong("Processor load"))
            .child(tip_line(format!(
                "{:.0} % of each buffer's time is spent processing; the slowest recent buffer \
                 took {:.0} %.",
                load * 100.0,
                peak * 100.0
            )))
            .when(running, |this| this.child(tip_line(cores_text(threads))))
            .child(kit::hint("Click to show or hide the CPU timeline"))
            .into_any_element()
    });
    let line = kit::text_row()
        .gap(px(5.0))
        .child(kit::led(light))
        // Fixed width: the figure changes all the time and must not push
        // its neighbours around.
        .child(
            div()
                .w(px(44.0))
                .flex_none()
                .child(kit::figure_strong(word).text_size(px(theme::SIZE_BODY - 0.5))),
        )
        .child(widgets::load_bar(load, peak, color));
    status_button("cpu-block", kit::status_block("CPU", line))
        .tooltip(tooltip)
        .on_click(f.click_with(|state, _| state.show_timeline = !state.show_timeline))
}

fn dropouts_block(info: &TopBarInfo<'_>, f: &mut Frame) -> Stateful<Div> {
    let (light, word) = dropouts_light(info.xruns);
    let xruns = info.xruns;
    let since = dropouts_since(info.xruns_since);
    let tooltip = live_tooltip(
        f,
        "tip-dropouts",
        (xruns, since.clone()),
        |(xruns, since)| {
            kit::column()
            .gap(px(4.0))
            .child(kit::strong("Dropouts"))
            .child(tip_line(
                "Times the audio device reported that processing was too slow and a buffer was \
                 late.",
            ))
            .child(tip_line(since.clone()))
            .child(kit::hint(if *xruns > 0 {
                "Click to see the latest on the CPU timeline"
            } else {
                "Click to see the CPU timeline"
            }))
            .into_any_element()
        },
    );
    status_button("dropouts-block", kit::status_light("Dropouts", light, word))
        .aria_label(format!("Dropouts: {xruns}. {since}"))
        .tooltip(tooltip)
        .on_click(f.click(|| Action::ShowLastDropout))
}

fn midi_block(info: &TopBarInfo<'_>, f: &mut Frame) -> Stateful<Div> {
    let (light, word) = midi_light(info.learning.is_some(), info.midi_ports);
    let tooltip = live_tooltip(f, "tip-midi", info.midi_ports, |&ports| {
        kit::column()
            .gap(px(4.0))
            .child(kit::strong("MIDI control"))
            .child(tip_line(midi_listening(ports)))
            .child(kit::hint("Click to see what each control is assigned to"))
            .into_any_element()
    });
    status_button("midi-block", kit::status_light("MIDI", light, word))
        .tooltip(tooltip)
        .on_click(f.click_with(|state, _| state.show_mappings = true))
}

/// The snapshot recalled last: what the show is on.
fn snapshot_block(info: &TopBarInfo<'_>, f: &mut Frame) -> Stateful<Div> {
    let name = info.snapshot.as_ref().map(|(_, name)| name.clone());
    let word = snapshot_word(name.as_deref());
    let tooltip = live_tooltip(f, "tip-snapshot", name, |name| {
        kit::column()
            .gap(px(4.0))
            .child(kit::strong("Snapshot recalled last"))
            .child(tip_line(snapshot_explanation(name.as_deref())))
            .child(kit::hint(
                "Click to select it in the list · ⌘[ and ⌘] recall the one before and after",
            ))
            .into_any_element()
    });
    let id = info.snapshot.as_ref().map(|(id, _)| *id);
    status_button(
        "snapshot-block",
        kit::status_block("Snapshot", kit::status_word(word)),
    )
    .tooltip(tooltip)
    .on_click(f.click_with(move |state, _| {
        if let Some(id) = id {
            state.selected_snapshot = Some(id);
        }
    }))
}

/// Following a MIDI clock, owned, for the clock popup to show while open.
struct ClockOwned {
    clock: MidiClockSettings,
    arriving: bool,
    tempo: f64,
    inputs: Vec<String>,
    labels: BTreeMap<String, String>,
}

/// "Tempo and transport…" at the foot of a popup: opens the window, closes
/// the popup.
fn transport_window_button(
    id: &'static str,
    popover: Entity<gpui_kit::component::popover::PopoverState>,
    act: Act,
) -> Pill {
    Pill::new(id, "Tempo and transport…").on_click(move |_, window, cx| {
        popover.update(cx, |popover, cx| popover.dismiss(window, cx));
        act.state(cx, |state| state.show_transport = true);
    })
}

/// Play and stop, where the transport is, and whether a clock leads it.
fn transport_block(info: &TopBarInfo<'_>, show_position: bool, f: &mut Frame) -> Div {
    let (word, kind) = if info.playing {
        ("Stop", kit::Kind::Signal)
    } else {
        ("Play", kit::Kind::Glass)
    };
    let tooltip = live_tooltip(
        f,
        "tip-play",
        (info.playing, info.position.clone()),
        |(playing, position)| {
            kit::column()
                .gap(px(4.0))
                .child(kit::strong(if *playing {
                    "The transport plays"
                } else {
                    "The transport is stopped"
                }))
                .child(tip_line(format!("At {position} · Space plays and stops")))
                .child(kit::hint("Right-click to go back to zero or MIDI learn"))
                .into_any_element()
        },
    );
    let act = f.act.clone();
    let opened = menu_opened(f, "play-menu-opened");
    let mut pill = Pill::new("play", word)
        .kind(kind)
        .on_click(f.click(|| Action::TogglePlay));
    if !*opened.read(f.cx) {
        pill = StatefulInteractiveElement::tooltip(pill, tooltip);
    }
    let play = with_quiet_menu(div().id("play-menu").flex_none().child(pill), &opened)
        .context_menu(move |menu, _, _| {
            menu.min_w(px(240.0))
                .item(menu_item(
                    "zero",
                    "Return to zero",
                    None,
                    act.click(|| Action::ReturnToZero),
                ))
                .item(menu_item(
                    "learn-play",
                    "MIDI learn: start and stop",
                    None,
                    act.click(|| Action::Learn(ControlTarget::TransportPlay)),
                ))
                .item(menu_item(
                    "learn-zero",
                    "MIDI learn: return to zero",
                    None,
                    act.click(|| Action::Learn(ControlTarget::ReturnToZero)),
                ))
        });

    // Where the transport is, with the clock's light when one leads it:
    // pressed, what it follows.
    let following = info.clock.clock.sync;
    let arriving = info.clock.arriving;
    // Its light under the pointer reaches into the gaps beside it, so it
    // takes no more room than what it shows.
    let mut trigger = Trigger::new("clock")
        .mx(px(-6.0))
        .px(px(6.0))
        .gap(px(6.0))
        .tip(clock_hint(following, arriving));
    if show_position {
        // Wide enough for `999.16.4` without the row shifting.
        trigger = trigger.child(
            div().w(px(64.0)).flex_none().child(
                div()
                    .font_family(theme::MONO)
                    .text_size(px(theme::SIZE_BODY))
                    .text_color(theme::INK)
                    .child(info.position.clone()),
            ),
        );
    }
    if following {
        trigger = trigger.child(kit::led(if arriving { Led::On } else { Led::Caution }));
    }
    let clock = Rc::new(ClockOwned {
        clock: info.clock.clock.clone(),
        arriving,
        tempo: info.clock.tempo,
        inputs: info.clock.inputs.to_vec(),
        labels: info.clock.labels.clone(),
    });
    let act = f.act.clone();
    let popup = Popover::new("clock-popup")
        .anchor(Anchor::TopRight)
        .trigger(trigger)
        .content(move |_, window, cx| {
            let popover = cx.entity();
            let info = super::transport::ClockInfo {
                clock: &clock.clock,
                arriving: clock.arriving,
                tempo: clock.tempo,
                inputs: &clock.inputs,
                labels: &clock.labels,
            };
            let mut frame = Frame::new(window, cx, act.clone());
            let source = super::transport::clock_source(&info, &mut frame);
            kit::column()
                .w(px(320.0))
                .gap(px(theme::TOUCH_GAP))
                .child(kit::strong("MIDI clock"))
                .child(source)
                .child(kit::row().child(transport_window_button(
                    "clock-transport",
                    popover,
                    act.clone(),
                )))
        });

    kit::row()
        .flex_none()
        .gap(px(theme::TOUCH_GAP))
        .whitespace_nowrap()
        .child(play)
        .child(popup)
}

/// The tempo being dragged, from what.
#[derive(Clone)]
struct TempoDrag {
    start: f64,
    /// The tempo asked for last, so a move that changes nothing asks
    /// for nothing.
    last: Rc<Cell<f64>>,
}

/// The tempo being typed (the field, and whether it is shown), and where
/// the figure was pressed last, for a drag to be measured from.
struct TempoEdit {
    editing: bool,
    input: Entity<InputState>,
    press: Option<Point<Pixels>>,
    act: Act,
    _subscription: Subscription,
}

impl TempoEdit {
    fn new(window: &mut Window, cx: &mut Context<Self>, act: Act) -> Self {
        let input = cx.new(|cx| InputState::new(window, cx));
        let subscription = cx.subscribe_in(
            &input,
            window,
            |edit: &mut TempoEdit, input, event: &InputEvent, window, cx| match event {
                // Return, or a press elsewhere, puts the tempo typed.
                InputEvent::PressEnter { .. } | InputEvent::Blur if edit.editing => {
                    edit.editing = false;
                    let typed = input.read(cx).value().to_string();
                    if let Some(tempo) = parse_tempo(&typed) {
                        edit.act.send(cx, Action::SetTempo(tempo));
                    }
                    window.blur(cx);
                    cx.notify();
                }
                _ => {}
            },
        );
        Self {
            editing: false,
            input,
            press: None,
            act,
            _subscription: subscription,
        }
    }

    /// Show the field with `tempo` in it, chosen, to be typed over.
    fn begin(&mut self, tempo: f64, window: &mut Window, cx: &mut Context<Self>) {
        self.editing = true;
        self.input.update(cx, |input, cx| {
            input.set_value(format!("{tempo:.1}"), window, cx);
            input.focus(window, cx);
            input.select_all(window, cx);
        });
        cx.notify();
    }

    /// Put the field away without changing the tempo.
    fn cancel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.editing = false;
        window.blur(cx);
        cx.notify();
    }
}

/// The tempo, dragged or typed; the time signature; tap tempo.
fn tempo_block(info: &TopBarInfo<'_>, f: &mut Frame) -> Div {
    // No caption: the unit says what the figure is, and both parts are a
    // fingertip high.
    let act = f.act.clone();
    let edit = f
        .window
        .use_keyed_state("tempo-edit", f.cx, move |window, cx| {
            TempoEdit::new(window, cx, act)
        });
    let tempo = info.tempo;
    let figure: AnyElement = if edit.read(f.cx).editing {
        let input = edit.read(f.cx).input.clone();
        f.text_field(&input);
        let cancel = edit.clone();
        div()
            .flex_none()
            .on_action(move |_: &Escape, window, cx| {
                cancel.update(cx, |edit, cx| edit.cancel(window, cx))
            })
            .child(
                Input::new(&input)
                    .w(px(96.0))
                    .h(px(theme::TOUCH))
                    .suffix(kit::hint("bpm")),
            )
            .into_any_element()
    } else {
        let act = f.act.clone();
        let begin = edit.clone();
        div()
            .id("tempo")
            .flex_none()
            .h(px(theme::TOUCH))
            .px(px(10.0))
            .flex()
            .items_center()
            .rounded(px(theme::RADIUS_GROUP))
            .bg(theme::ROW)
            .hover(|s| s.bg(theme::ROW_HOVER))
            .cursor_ew_resize()
            .whitespace_nowrap()
            .text_size(px(theme::SIZE_BODY))
            .text_color(theme::INK_BODY)
            .child(format!("{tempo:.1} bpm"))
            .tooltip(tip_text("Tempo · drag to change · press twice to type"))
            .on_mouse_down(gpui_kit::MouseButton::Left, {
                let edit = edit.clone();
                move |event, _, cx| edit.update(cx, |edit, _| edit.press = Some(event.position))
            })
            .on_click(move |event, window, cx| {
                if event.click_count() >= 2 {
                    begin.update(cx, |edit, cx| edit.begin(tempo, window, cx));
                }
            })
            .on_drag(
                TempoDrag {
                    start: tempo,
                    last: Rc::new(Cell::new(tempo)),
                },
                |_, _, _, cx| cx.new(|_| kit::NoGhost),
            )
            .on_drag_move::<TempoDrag>(move |event, _, cx| {
                let drag = event.drag(cx).clone();
                let at = event.event.position;
                // From where it was pressed: the few pixels a drag takes
                // to begin count too.
                let origin = edit.read(cx).press.unwrap_or(at);
                let to = drag_tempo(
                    drag.start,
                    f32::from(at.x - origin.x),
                    f32::from(at.y - origin.y),
                    event.event.modifiers.shift,
                );
                if to != drag.last.get() {
                    drag.last.set(to);
                    act.send(cx, Action::SetTempo(to));
                }
            })
            .into_any_element()
    };

    let signature = info.time_signature;
    let act = f.act.clone();
    let sig = Popover::new("signature-popup")
        .anchor(Anchor::TopRight)
        .trigger(
            Trigger::new("signature")
                .mx(px(-4.0))
                .px(px(8.0))
                .tip("Time signature · click to change")
                .child(kit::figure(signature.to_string())),
        )
        // Stays open while it is used: the steps are small.
        .content(move |_, _, cx| {
            let popover = cx.entity();
            kit::column()
                .gap(px(theme::TOUCH_GAP))
                .child(super::transport::signature_editor(
                    "header-signature",
                    signature,
                    &act,
                ))
                .child(kit::row().child(transport_window_button(
                    "signature-transport",
                    popover,
                    act.clone(),
                )))
        });

    let act = f.act.clone();
    let opened = menu_opened(f, "tap-menu-opened");
    let mut pill = Pill::new("tap", "Tap").on_click(f.click(|| Action::TapTempo));
    if !*opened.read(f.cx) {
        pill = pill.tooltip("Tap the tempo · MIDI learn for it is in Setup → MIDI control");
    }
    let tap = with_quiet_menu(div().id("tap-menu").flex_none().child(pill), &opened).context_menu(
        move |menu, _, _| {
            menu.min_w(px(220.0)).item(menu_item(
                "learn-tap",
                "MIDI learn: tap tempo",
                None,
                act.click(|| Action::Learn(ControlTarget::TapTempo)),
            ))
        },
    );

    kit::row()
        .flex_none()
        .gap(px(theme::TOUCH_GAP))
        .whitespace_nowrap()
        .child(figure)
        .child(sig)
        .child(tap)
}

/// The notice that MIDI learn is waiting for a control.
pub fn learn_notice(target: &str, f: &mut Frame) -> AnyElement {
    kit::notice(
        kit::Tone::Neutral,
        kit::row()
            .gap(px(6.0))
            .child(kit::led(Led::Pending))
            .child(kit::strong(format!(
                "Move a MIDI control to assign it to {target}"
            )))
            .child(kit::fill())
            .child(Pill::new("cancel-learn", "Cancel").on_click(f.click(|| Action::CancelLearn))),
    )
    .bg(theme::ROW_QUIET)
    .px(px(12.0))
    .py(px(8.0))
    .into_any_element()
}

/// The line along the bottom: the last message and the processing time.
pub fn status_bar(
    message: &str,
    is_error: bool,
    issues: usize,
    state: &mut UiState,
    f: &mut Frame,
) -> AnyElement {
    // How many problems are open, ahead of the last message: the message
    // changes, the count stays until they are fixed.
    let issues_button = (issues > 0).then(|| {
        let label = super::issues::count_label(issues);
        kit::row()
            .id("status-issues")
            .flex_none()
            .role(gpui_kit::Role::Button)
            .aria_label(format!("{label}: show them"))
            .aria_keyshortcuts(if cfg!(target_os = "macos") {
                "Meta+Shift+I"
            } else {
                "Control+Shift+I"
            })
            .gap(px(6.0))
            .px(px(8.0))
            .h(px(24.0))
            .rounded(px(theme::RADIUS_ROW))
            .border_1()
            .border_color(theme::ALERT)
            .cursor_pointer()
            .hover(|s| s.bg(theme::ROW_HOVER))
            .child(kit::led(Led::Alert))
            .child(
                div()
                    .text_size(px(theme::SIZE_SMALL))
                    .text_color(theme::INK)
                    .child(label),
            )
            .tooltip(tip_text(
                "What is wrong now, each with what it does and how to fix it (⌘⇧I)".to_string(),
            ))
            .on_click(f.click(|| Action::ShowIssues))
    });
    let text = if is_error {
        div()
            .text_size(px(theme::SIZE_SMALL))
            .text_color(theme::INK)
            .child(message.to_string())
    } else {
        kit::hint(message.to_string())
    };
    // The message gets what is left, and is cut short rather than pushing
    // the figures out of the window.
    let message_line = kit::text_row()
        .id("status-message")
        .flex_1()
        .min_w_0()
        .when(is_error, |this| this.child(kit::led(Led::Alert)))
        .child(
            text.min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis(),
        )
        .when(!message.is_empty(), |this| {
            this.tooltip(tip_text(message.to_string()))
        });
    kit::text_row()
        .pl(px(14.0))
        .pr(px(14.0))
        .pt(px(5.0))
        .pb(px(6.0))
        .gap(px(8.0))
        .children(issues_button)
        .child(message_line)
        .child(
            processing::processing_time(&state.processing, f)
                .on_click(f.click_with(|state, _| state.show_timeline = !state.show_timeline)),
        )
        .child(kit::hint(concat!(
            "OpenLiveHost ",
            env!("CARGO_PKG_VERSION")
        )))
        .into_any_element()
}

/// The colour of a figure that tells of trouble.
pub(super) fn trouble_color(light: Led) -> Rgba {
    match light {
        Led::Alert => theme::ALERT,
        Led::Caution => theme::CAUTION,
        _ => theme::INK_SOFT,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stream(id: &str, name: &str) -> StreamInfo {
        StreamInfo {
            device_id: id.to_string(),
            device_name: name.to_string(),
            input_device: None,
            output_device: None,
            sample_rate: 48_000.0,
            buffer_size: 512,
            inputs: 2,
            outputs: 2,
            input_latency: Latency {
                buffer: 512,
                ..Latency::default()
            },
            output_latency: Latency {
                buffer: 512,
                ..Latency::default()
            },
            threads: 4,
        }
    }

    #[test]
    fn the_audio_light_says_what_can_be_heard() {
        let real = stream("AppleUSBAudioEngine:1", "Scarlett 18i20 USB");
        assert_eq!(
            audio_light(Some(&real), true),
            (Led::On, "Scarlett 18i20 USB".to_string())
        );
        // Running without a device is not the same as running.
        let null = stream(NULL_DEVICE_ID, "No audio device");
        assert_eq!(
            audio_light(Some(&null), true),
            (Led::Caution, "No sound out".to_string())
        );
        assert_eq!(audio_light(Some(&real), false).0, Led::Alert);
        assert_eq!(
            audio_light(None, false),
            (Led::Alert, "Stopped".to_string())
        );
    }

    #[test]
    fn the_cpu_light_warns_before_it_is_too_late() {
        assert_eq!(cpu_light(0.1, 0.2), Led::On);
        assert_eq!(cpu_light(0.55, 0.6), Led::Caution);
        // A calm average with one buffer close to the limit is worth a look.
        assert_eq!(cpu_light(0.1, 0.8), Led::Caution);
        assert_eq!(cpu_light(0.85, 0.9), Led::Alert);
        // A buffer that took longer than it lasts was late.
        assert_eq!(cpu_light(0.1, 1.0), Led::Alert);
        // Colour only for trouble.
        assert_eq!(trouble_color(Led::On), theme::INK_SOFT);
        assert_eq!(trouble_color(Led::Caution), theme::CAUTION);
        assert_eq!(trouble_color(Led::Alert), theme::ALERT);
    }

    #[test]
    fn long_device_names_are_cut_with_an_ellipsis() {
        assert_eq!(shorten("Built-in Output", 22), "Built-in Output");
        assert_eq!(
            shorten("Universal Audio Thunderbolt Apollo x8p", 22),
            "Universal Audio Thund…"
        );
        assert_eq!(shorten("Señal Móvil Ñandú 24×8", 10), "Señal Móv…");
        assert!(shorten("Universal Audio Thunderbolt", 22).chars().count() <= 22);
    }

    #[test]
    fn sample_rates_read_naturally() {
        assert_eq!(kilohertz(48_000.0), "48");
        assert_eq!(kilohertz(44_100.0), "44.1");
        assert_eq!(kilohertz(96_000.0), "96");
    }

    #[test]
    fn the_header_says_less_when_it_is_narrow() {
        let wide = room(1300.0, false);
        assert!(wide.roomy && wide.midi && wide.position && wide.showing);
        let narrow = room(1000.0, false);
        assert!(!narrow.roomy && !narrow.midi && !narrow.position);
        // Without Quick Assign the dropouts and the snapshot always show.
        assert!(narrow.showing);
        // Quick Assign's pill takes the MIDI light's place first…
        let qa = room(1300.0, true);
        assert!(qa.roomy && !qa.midi && qa.position && qa.showing);
        // …then the position's…
        let qa = room(1200.0, true);
        assert!(qa.roomy && !qa.midi && !qa.position && qa.showing);
        // …and narrow, while setting up, the dropouts' and the snapshot's.
        assert!(!room(1000.0, true).showing);
        assert!(room(1500.0, true).midi);
    }

    #[test]
    fn the_session_says_where_it_is_kept() {
        assert_eq!(
            session_lines("", None, false),
            ("Untitled".to_string(), "New session".to_string())
        );
        assert_eq!(session_lines("Demo", None, true).1, "Not saved yet");
        assert_eq!(session_lines("Tour", Some("tour.olh"), false).1, "tour.olh");
        assert_eq!(
            session_lines("Tour", Some("tour.olh"), true).1,
            "tour.olh · unsaved changes"
        );
    }

    #[test]
    fn the_status_lights_say_their_state_in_words() {
        let real = stream("AppleUSBAudioEngine:1", "Scarlett");
        assert_eq!(audio_title(Some(&real), true), "Audio · 48 kHz · 512");
        assert_eq!(audio_title(Some(&real), false), "Audio");
        assert_eq!(latency_word(Some(21.333)), "21.3 ms");
        assert_eq!(latency_word(None), "None");
        assert_eq!(dropouts_light(0), (Led::Off, "None".to_string()));
        assert_eq!(dropouts_light(3), (Led::Alert, "3".to_string()));
        assert_eq!(midi_light(true, 2).0, Led::Pending);
        assert_eq!(midi_light(false, 0), (Led::Off, "None".to_string()));
        assert_eq!(midi_light(false, 1), (Led::On, "1 input".to_string()));
        assert_eq!(midi_light(false, 3), (Led::On, "3 inputs".to_string()));
        assert_eq!(midi_listening(0), "No MIDI inputs are connected.");
        assert_eq!(midi_listening(1), "Listening to 1 MIDI input.");
        assert_eq!(midi_listening(4), "Listening to 4 MIDI inputs.");
        assert_eq!(snapshot_word(None), "None");
        assert_eq!(
            snapshot_word(Some("A snapshot with a very long name")),
            "A snapshot with a v…"
        );
        assert!(snapshot_explanation(Some("Verse")).starts_with("“Verse”"));
        assert_eq!(cores_text(1), "Every chain on one core.");
        assert!(cores_text(8).contains("up to 8 cores"));
        assert!(clock_hint(true, false).contains("none is arriving"));
        assert!(clock_hint(false, false).starts_with("Where the transport is"));
    }

    #[test]
    fn the_tempo_drags_in_tenths_within_its_range() {
        assert_eq!(drag_tempo(120.0, 0.0, 0.0, false), 120.0);
        // Ten pixels right is one beat per minute; up counts as right.
        assert_eq!(drag_tempo(120.0, 10.0, 0.0, false), 121.0);
        assert_eq!(drag_tempo(120.0, 0.0, -10.0, false), 121.0);
        assert_eq!(drag_tempo(120.0, -25.0, 0.0, false), 117.5);
        // Shift is finer.
        assert_eq!(drag_tempo(120.0, 10.0, 0.0, true), 120.1);
        assert_eq!(drag_tempo(120.0, -1e6, 0.0, false), TEMPO_MIN);
        assert_eq!(drag_tempo(120.0, 1e6, 0.0, false), TEMPO_MAX);
    }

    #[test]
    fn a_typed_tempo_is_read_as_people_write_it() {
        assert_eq!(parse_tempo("128"), Some(128.0));
        assert_eq!(parse_tempo(" 92.5 "), Some(92.5));
        assert_eq!(parse_tempo("92,5"), Some(92.5));
        assert_eq!(parse_tempo("140 bpm"), Some(140.0));
        assert_eq!(parse_tempo("5"), Some(TEMPO_MIN));
        assert_eq!(parse_tempo("1000"), Some(TEMPO_MAX));
        assert_eq!(parse_tempo("fast"), None);
        assert_eq!(parse_tempo(""), None);
        assert_eq!(parse_tempo("NaN"), None);
    }
}
