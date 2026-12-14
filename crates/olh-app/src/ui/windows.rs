//! Floating windows: plugin parameters, audio settings, the routing matrix
//! and MIDI control assignments. MIDI routing has its own module, `midi`.

use std::cell::RefCell;
use std::collections::HashMap;
use std::ops::Range;
use std::rc::Rc;

use olh_audio::{DeviceInfo, Latency, StreamInfo, StreamRequest, NULL_DEVICE_ID};
use olh_core::session::{Dest, Source};
use olh_core::{ControlTarget, Engine, MidiMapping, ParamInfo, Route, SlotId, Timing};

use super::act::{Act, Frame};
use super::kit::{self, Glyph, Kind, Led, Pill, Tone};
use super::{latency_text, theme, Action, AudioSettingsDraft, ChainView, HardwareView, UiState};

use gpui_kit::component::menu::{DropdownMenu, PopupMenu, PopupMenuItem};
use gpui_kit::component::Selectable;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    canvas, div, px, svg, AnyElement, App as Gpui, AppContext, Bounds, ClickEvent, Div, ElementId,
    InteractiveElement, Interactivity, IntoElement, MouseButton, ParentElement, Pixels, RenderOnce,
    ScrollHandle, SharedString, Stateful, StatefulInteractiveElement, StyleRefinement, Styled,
    Window,
};

// --- the generic parameter windows ------------------------------------------------

/// Width of a parameter's name, and of its slider, switch or choice.
const PARAM_NAME_WIDTH: f32 = 160.0;
const SLIDER_WIDTH: f32 = 180.0;
/// The slider's round thumb, and the thin rail it runs on.
const THUMB: f32 = 18.0;
const RAIL: f32 = 4.0;
/// One parameter row with the space under it.
const PARAM_STRIDE: f32 = theme::ROW_HEIGHT + 4.0;
/// How tall the list of parameters is at most; it scrolls beyond that.
const PARAM_LIST_HEIGHT: f32 = 372.0;
/// Rows drawn beyond the visible ones, each way, so a scroll never shows a
/// gap for a frame.
const OVERSCAN: usize = 2;
/// A stepped parameter with at most this many states is a choice of them,
/// by name; with more it is a slider that lands on its steps.
const MAX_CHOICE_STATES: u32 = 24;

/// A change to a parameter, asked for by a control in a window and made to
/// the engine when the windows are next drawn (the engine is theirs then).
#[derive(Clone, Copy, Debug, PartialEq)]
struct ParamEdit {
    slot: SlotId,
    param: u32,
    value: f64,
    /// Moved by hand: Touch'n turn and Quick Assign follow it.
    touched: bool,
}

/// The changes waiting for the next frame, shared by the controls that ask
/// for them.
type Edits = Rc<RefCell<Vec<ParamEdit>>>;

/// What a slider does with the value it is moved to.
type SetValue = Rc<dyn Fn(f64, &mut Gpui)>;

/// A parameter's slider being dragged.
#[derive(Clone, Copy)]
struct ParamDrag {
    slot: SlotId,
    param: u32,
}

/// What a parameter is set with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ParamControl {
    /// On or off.
    Switch,
    /// One of a few named states.
    Choice,
    /// Anywhere from 0 to 1, on a step when it has steps.
    Slider,
}

fn param_control(param: &ParamInfo) -> ParamControl {
    match param.steps {
        1 => ParamControl::Switch,
        n if n > 1 && n < MAX_CHOICE_STATES => ParamControl::Choice,
        _ => ParamControl::Slider,
    }
}

/// The parameters a window lists with `filter` typed: hidden ones only
/// when searching for them.
fn filter_params<'a>(params: &'a [ParamInfo], filter: &str) -> Vec<&'a ParamInfo> {
    let needle = filter.trim().to_lowercase();
    params
        .iter()
        .filter(|p| !p.hidden || !needle.is_empty())
        .filter(|p| needle.is_empty() || p.name.to_lowercase().contains(&needle))
        .collect()
}

/// `value` on the nearest of `steps` steps, or as it is when continuous.
fn snap(value: f64, steps: u32) -> f64 {
    let value = value.clamp(0.0, 1.0);
    if steps > 1 {
        (value * f64::from(steps)).round() / f64::from(steps)
    } else {
        value
    }
}

/// The value a press `x` pixels into a slider `width` wide asks for: the
/// thumb's centre lands under the finger.
fn slider_value(x: f32, width: f32, steps: u32) -> f64 {
    let travel = (width - THUMB).max(1.0);
    snap(f64::from((x - THUMB / 2.0) / travel), steps)
}

/// The rows of a list `count` long to draw when it is scrolled `scrolled`
/// pixels down and `height` of it shows, a row every `stride`.
fn visible_rows(scrolled: f32, height: f32, stride: f32, count: usize) -> Range<usize> {
    let first = (scrolled.max(0.0) / stride).floor() as usize;
    let shown = (height / stride).ceil() as usize + 1;
    let start = first.saturating_sub(OVERSCAN).min(count);
    let end = (first + shown + OVERSCAN).min(count);
    start..end
}

/// The id of a slot's parameter window. Floating windows are known by
/// `&'static str`; each slot's is made once.
fn param_panel_id(slot: SlotId) -> &'static str {
    thread_local! {
        static IDS: RefCell<HashMap<u64, &'static str>> = RefCell::new(HashMap::new());
    }
    IDS.with(|ids| {
        *ids.borrow_mut()
            .entry(slot.0)
            .or_insert_with(|| Box::leak(format!("params-{}", slot.0).into_boxed_str()))
    })
}

/// Bring a floating window to the front when it opens, as a window that
/// appears should: the first frame it is drawn after being closed.
fn raise_when_opened(state: &mut UiState, f: &mut Frame, id: &'static str) {
    let shown = f.window.use_keyed_state(
        ElementId::Name(format!("{id}-shown").into()),
        f.cx,
        |_, _| false,
    );
    if !*shown.read(f.cx) {
        shown.update(f.cx, |shown, _| *shown = true);
        state.panels.raise(id);
    }
}

/// A click handler that asks for a parameter change.
fn edit_on_click(
    edits: &Edits,
    act: &Act,
    edit: ParamEdit,
) -> impl Fn(&ClickEvent, &mut Window, &mut Gpui) + 'static {
    let (edits, act) = (edits.clone(), act.clone());
    move |_, _, cx| {
        edits.borrow_mut().push(edit);
        act.state(cx, |_| {});
    }
}

/// Generic parameter editors. These talk to the engine directly: every
/// visible parameter is read, and the changes the controls asked for since
/// the last frame are written.
pub fn param_windows(
    engine: &mut Engine,
    state: &mut UiState,
    f: &mut Frame,
) -> Vec<(usize, AnyElement)> {
    let edits: Edits = f
        .window
        .use_keyed_state("param-edits", f.cx, |_, _| Edits::default())
        .read(f.cx)
        .clone();
    let pending: Vec<ParamEdit> = edits.borrow_mut().drain(..).collect();
    for edit in pending {
        if edit.touched {
            engine.param_touched(edit.slot, edit.param);
        }
        if let Err(err) = engine.set_param(edit.slot, edit.param, edit.value) {
            let name = state
                .param_windows
                .iter()
                .filter(|w| w.slot == edit.slot)
                .flat_map(|w| w.params.iter())
                .find(|p| p.id == edit.param)
                .map_or_else(|| format!("parameter {}", edit.param), |p| p.name.clone());
            log::warn!("could not set {name}: {err}");
        }
    }

    state
        .param_windows
        .retain(|w| w.open && engine.slot(w.slot).is_some());
    let mut panels = Vec::new();
    for index in 0..state.param_windows.len() {
        let slot = state.param_windows[index].slot;
        raise_when_opened(state, f, param_panel_id(slot));
        let window = &state.param_windows[index];
        let scroll = f
            .window
            .use_keyed_state(("param-scroll", slot.0), f.cx, |_, _| ScrollHandle::new())
            .read(f.cx)
            .clone();

        let filter = {
            let scroll = scroll.clone();
            kit::search_field(
                f,
                ("param-filter", slot.0),
                &window.filter,
                "Filter parameters",
                move |state, text| {
                    if let Some(w) = state.param_windows.iter_mut().find(|w| w.slot == slot) {
                        if w.filter != text {
                            // A new search starts at the top of the list.
                            scroll.set_offset(gpui_kit::point(px(0.0), px(0.0)));
                        }
                        w.filter = text;
                    }
                },
            )
        };
        let count = match window.params.len() {
            1 => "1 parameter".to_string(),
            n => format!("{n} parameters"),
        };
        let mut content = kit::column().gap(px(theme::TOUCH_GAP)).child(
            kit::row()
                .gap(px(12.0))
                .child(div().w(px(240.0)).flex_none().child(filter))
                .child(kit::hint(count)),
        );

        let visible = filter_params(&window.params, &window.filter);
        if visible.is_empty() {
            content = content.child(if window.filter.trim().is_empty() {
                kit::empty_state(
                    "No parameters",
                    "This plugin does not publish any parameters to the host.",
                )
            } else {
                kit::empty_state("No parameters match", "Try fewer letters.")
            });
        } else {
            let scrolled = -f32::from(scroll.offset().y);
            let range = visible_rows(scrolled, PARAM_LIST_HEIGHT, PARAM_STRIDE, visible.len());
            let below = visible.len() - range.end;
            let mut list = kit::column()
                .id(("param-list", slot.0))
                .track_scroll(&scroll)
                .overflow_y_scroll()
                .max_h(px(PARAM_LIST_HEIGHT))
                .child(div().flex_none().h(px(range.start as f32 * PARAM_STRIDE)));
            for param in &visible[range] {
                list = list.child(
                    div()
                        .flex_none()
                        .h(px(PARAM_STRIDE))
                        .pb(px(PARAM_STRIDE - theme::ROW_HEIGHT))
                        .child(param_row(engine, slot, param, &edits, &f.act)),
                );
            }
            content =
                content.child(list.child(div().flex_none().h(px(below as f32 * PARAM_STRIDE))));
        }

        // Cascade new windows so they neither stack exactly nor cover the
        // header.
        let offset = (index % 8) as f32 * 26.0;
        panels.push(
            kit::Panel::new(param_panel_id(slot), window.title.clone())
                .width(580.0)
                .at(280.0 + offset, 110.0 + offset)
                .show(
                    state,
                    f.window,
                    &f.act,
                    move |state| {
                        if let Some(w) = state.param_windows.iter_mut().find(|w| w.slot == slot) {
                            w.open = false;
                        }
                    },
                    content,
                ),
        );
    }
    panels
}

/// One parameter: its name, what sets it, its value in words, and its menu.
fn param_row(
    engine: &mut Engine,
    slot: SlotId,
    param: &ParamInfo,
    edits: &Edits,
    act: &Act,
) -> AnyElement {
    let Some(value) = engine.param_value(slot, param.id) else {
        return div().into_any_element();
    };
    let id = param.id;
    let target = ControlTarget::Param { slot, param: id };
    let unit = if param.unit.is_empty() {
        String::new()
    } else {
        format!(" {}", param.unit)
    };
    let text = engine.param_text(slot, id, value);
    let trigger = engine.mapping_for(target).map(|t| t.label());

    let control = param_control(param);
    let setter = match control {
        ParamControl::Switch => {
            let on = value >= 0.5;
            let edits = edits.clone();
            let read_only = param.read_only;
            kit::check(
                ("param-switch", u64::from(id)),
                on,
                "",
                act,
                move |_, _, on| {
                    if !read_only {
                        edits.borrow_mut().push(ParamEdit {
                            slot,
                            param: id,
                            value: if on { 1.0 } else { 0.0 },
                            touched: true,
                        });
                    }
                },
            )
            .min_w(px(theme::TOUCH))
            .when(read_only, |this| this.opacity(0.4))
            .into_any_element()
        }
        ParamControl::Choice => {
            let steps = param.steps;
            let states: Rc<Vec<(f64, String)>> = Rc::new(
                (0..=steps)
                    .map(|k| {
                        let v = f64::from(k) / f64::from(steps);
                        (v, engine.param_text(slot, id, v))
                    })
                    .collect(),
            );
            let current = (snap(value, steps) * f64::from(steps)).round() as usize;
            let choice = Choice::new(("param-choice", u64::from(id)), format!("{text}{unit}"))
                .width(SLIDER_WIDTH);
            if param.read_only {
                choice.enabled(false).into_any_element()
            } else {
                let (edits, act) = (edits.clone(), act.clone());
                choice
                    .dropdown_menu(move |mut menu, _, _| {
                        for (k, (v, label)) in states.iter().enumerate() {
                            let edit = ParamEdit {
                                slot,
                                param: id,
                                value: *v,
                                touched: true,
                            };
                            menu = menu.item(
                                PopupMenuItem::new(label.clone())
                                    .checked(k == current)
                                    .on_click(edit_on_click(&edits, &act, edit)),
                            );
                        }
                        menu.min_w(px(SLIDER_WIDTH))
                            .max_h(px(360.0))
                            .scrollable(true)
                    })
                    .into_any_element()
            }
        }
        ParamControl::Slider => param_slider(slot, param, value, edits, act),
    };

    let menu = {
        let (edits, act) = (edits.clone(), act.clone());
        let default = param.default;
        let trigger = trigger.clone();
        // What a right-click offered, where a finger can reach it.
        kit::IconButton::new(
            ("param-menu", u64::from(id)),
            Glyph::More,
            "Parameter actions",
        )
        .dropdown_menu_with_anchor(gpui_kit::Anchor::TopRight, move |menu, _, _| {
            let reset = ParamEdit {
                slot,
                param: id,
                value: default,
                touched: false,
            };
            let menu = menu
                .item(
                    PopupMenuItem::new("Reset to default")
                        .on_click(edit_on_click(&edits, &act, reset)),
                )
                .item(
                    PopupMenuItem::new("MIDI learn")
                        .on_click(act.click(move || Action::Learn(target))),
                );
            match &trigger {
                Some(label) => menu.item(
                    PopupMenuItem::new(format!("Remove MIDI control ({label})"))
                        .on_click(act.click(move || Action::RemoveMapping(target))),
                ),
                None => menu,
            }
        })
    };

    kit::row()
        .h(px(theme::ROW_HEIGHT))
        .gap(px(theme::TOUCH_GAP))
        .child(
            div()
                .id(("param-name", u64::from(id)))
                .w(px(PARAM_NAME_WIDTH))
                .flex_none()
                .child(
                    kit::line(param.name.clone())
                        .text_size(px(theme::SIZE_BODY))
                        .text_color(theme::INK_BODY),
                )
                .tooltip(kit::tooltip_text(param.name.clone())),
        )
        .child(setter)
        .child(
            // A choice says its value itself.
            div()
                .flex_1()
                .min_w_0()
                .when(control != ParamControl::Choice, |this| {
                    this.child(
                        kit::figure(format!("{text}{unit}"))
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis(),
                    )
                }),
        )
        .when_some(trigger, |this, trigger| {
            this.child(
                kit::caption("MIDI")
                    .text_color(theme::INK_SOFT)
                    .id(("param-midi", u64::from(id)))
                    .tooltip(kit::tooltip_text(format!("Controlled by {trigger}"))),
            )
        })
        .child(menu)
        .into_any_element()
}

/// A parameter's slider: a round, solid thumb a finger can find, on a thin
/// rail, filled up to it. Pressed anywhere, the thumb jumps there and
/// follows the finger; a double press puts the parameter back to its
/// default.
fn param_slider(
    slot: SlotId,
    param: &ParamInfo,
    value: f64,
    edits: &Edits,
    act: &Act,
) -> AnyElement {
    let travel = SLIDER_WIDTH - THUMB;
    let at = value.clamp(0.0, 1.0) as f32 * travel;
    let rail_top = (theme::TOUCH - RAIL) / 2.0;
    let slider = div()
        .id(("param-slider", u64::from(param.id)))
        .group("param-slider")
        .relative()
        .flex_none()
        .w(px(SLIDER_WIDTH))
        .h(px(theme::TOUCH))
        .child(
            div()
                .absolute()
                .left(px(THUMB / 2.0))
                .w(px(travel))
                .top(px(rail_top))
                .h(px(RAIL))
                .rounded(px(RAIL / 2.0))
                .bg(theme::RING),
        )
        .child(
            div()
                .absolute()
                .left(px(THUMB / 2.0))
                .w(px(at))
                .top(px(rail_top))
                .h(px(RAIL))
                .rounded(px(RAIL / 2.0))
                .bg(theme::RING_LOUD),
        )
        .child(
            div()
                .absolute()
                .left(px(at))
                .top(px((theme::TOUCH - THUMB) / 2.0))
                .size(px(THUMB))
                .rounded_full()
                .bg(theme::INK_SOFT)
                .when(!param.read_only, |this| {
                    this.group_hover("param-slider", |s| s.bg(theme::INK))
                }),
        );
    if param.read_only {
        return slider.opacity(0.4).into_any_element();
    }

    let (id, steps, default) = (param.id, param.steps, param.default);
    let set: SetValue = {
        let (edits, act) = (edits.clone(), act.clone());
        Rc::new(move |value, cx| {
            edits.borrow_mut().push(ParamEdit {
                slot,
                param: id,
                value,
                touched: true,
            });
            act.state(cx, |_| {});
        })
    };
    // Where the slider is, for a press: drawn this frame, read when pressed.
    let bounds = Rc::new(std::cell::Cell::new(Bounds::<Pixels>::default()));
    let press = {
        let (set, bounds) = (set.clone(), bounds.clone());
        move |event: &gpui_kit::MouseDownEvent, _: &mut Window, cx: &mut Gpui| {
            let value = if event.click_count >= 2 {
                default
            } else {
                let x = f32::from(event.position.x - bounds.get().origin.x);
                slider_value(x, SLIDER_WIDTH, steps)
            };
            set(value, cx);
        }
    };
    slider
        .cursor_pointer()
        .child(
            canvas(move |b, _, _| bounds.set(b), |_, _, _, _| {})
                .absolute()
                .size_full(),
        )
        .on_mouse_down(MouseButton::Left, press)
        .on_drag(ParamDrag { slot, param: id }, |_, _, _, cx| {
            cx.new(|_| kit::NoGhost)
        })
        .on_drag_move::<ParamDrag>(move |event, _, cx| {
            let drag = *event.drag(cx);
            if drag.slot != slot || drag.param != id {
                return;
            }
            let x = f32::from(event.event.position.x - event.bounds.origin.x);
            set(slider_value(x, SLIDER_WIDTH, steps), cx);
        })
        .into_any_element()
}

// --- a choice from a list -----------------------------------------------------------

/// What is chosen, with a chevron that says a list opens from it: the
/// choices of the audio settings and of a stepped parameter.
#[derive(IntoElement)]
struct Choice {
    base: Stateful<Div>,
    text: SharedString,
    width: f32,
    enabled: bool,
    selected: bool,
}

impl Choice {
    fn new(id: impl Into<ElementId>, text: impl Into<SharedString>) -> Self {
        Self {
            base: div().id(id),
            text: text.into(),
            width: 270.0,
            enabled: true,
            selected: false,
        }
    }

    fn width(mut self, width: f32) -> Self {
        self.width = width;
        self
    }

    fn enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }
}

impl Styled for Choice {
    fn style(&mut self) -> &mut StyleRefinement {
        self.base.style()
    }
}

impl InteractiveElement for Choice {
    fn interactivity(&mut self) -> &mut Interactivity {
        self.base.interactivity()
    }
}

impl StatefulInteractiveElement for Choice {}

impl Selectable for Choice {
    fn selected(mut self, selected: bool) -> Self {
        self.selected = selected;
        self
    }

    fn is_selected(&self) -> bool {
        self.selected
    }
}

impl DropdownMenu for Choice {}

impl RenderOnce for Choice {
    fn render(self, _window: &mut Window, _cx: &mut Gpui) -> impl IntoElement {
        let enabled = self.enabled;
        self.base
            .flex()
            .flex_row()
            .flex_none()
            .items_center()
            .gap(px(8.0))
            .w(px(self.width))
            .h(px(theme::CONTROL_HEIGHT))
            .pl(px(12.0))
            .pr(px(10.0))
            .rounded(px(theme::RADIUS_ROW))
            .bg(if self.selected {
                theme::ROW_HOVER
            } else if enabled {
                theme::ROW
            } else {
                theme::ROW_QUIET
            })
            .when(enabled, |this| {
                this.cursor_pointer()
                    .hover(|s| s.bg(theme::ROW_HOVER))
                    .active(|s| s.opacity(0.85))
            })
            .child(
                kit::line(self.text)
                    .flex_1()
                    .text_size(px(theme::SIZE_BODY))
                    .text_color(if enabled {
                        theme::INK
                    } else {
                        theme::INK_FAINT
                    }),
            )
            .child(kit::glyph(
                Glyph::Chevron,
                if enabled {
                    theme::INK_FAINT
                } else {
                    theme::INK_GHOST
                },
                14.0,
            ))
    }
}

/// A list a choice opens: as wide as the choice, scrolling when long.
fn choice_menu(menu: PopupMenu) -> PopupMenu {
    menu.min_w(px(CHOICE_WIDTH))
        .max_h(px(400.0))
        .scrollable(true)
}

// --- the audio settings -------------------------------------------------------------

/// Width of the audio settings' choices, and of the labels before them.
const CHOICE_WIDTH: f32 = 270.0;
const SETTING_LABEL_WIDTH: f32 = 96.0;

/// `512 samples · 10.7 ms`: a buffer size with the time it lasts.
pub fn buffer_label(size: u32, sample_rate: f64) -> String {
    format!(
        "{size} samples · {:.1} ms",
        f64::from(size) / sample_rate.max(1.0) * 1000.0
    )
}

/// The sample rates every one of `devices` can run at, in order.
pub fn shared_rates(devices: &[&DeviceInfo]) -> Vec<f64> {
    let Some((first, rest)) = devices.split_first() else {
        return Vec::new();
    };
    first
        .sample_rates
        .iter()
        .copied()
        .filter(|rate| {
            rest.iter()
                .all(|d| d.sample_rates.iter().any(|r| (r - rate).abs() < 0.5))
        })
        .collect()
}

/// The buffer sizes every one of `devices` accepts, as a range.
pub fn shared_buffer_range(devices: &[&DeviceInfo]) -> (u32, u32) {
    if devices.is_empty() {
        return (16, 4096);
    }
    let low = devices
        .iter()
        .map(|d| d.buffer_size_range.0)
        .max()
        .unwrap_or(16);
    let high = devices
        .iter()
        .map(|d| d.buffer_size_range.1)
        .min()
        .unwrap_or(4096);
    (low, high.max(low))
}

/// How many cores audio runs on, in words.
pub fn cores_label(threads: usize) -> String {
    match threads {
        1 => "1 core".to_string(),
        n => format!("{n} cores"),
    }
}

/// A choice of cores in the audio settings.
pub fn cores_choice(threads: usize) -> String {
    match threads {
        1 => "1 core · one chain at a time".to_string(),
        n => cores_label(n),
    }
}

/// The automatic choice, saying what it comes to on this machine.
pub fn automatic_label(threads: usize, performance_cores: Option<usize>) -> String {
    match performance_cores {
        Some(p) if p == threads => format!(
            "Automatic · {threads} performance {}",
            if threads == 1 { "core" } else { "cores" }
        ),
        _ => format!("Automatic · {}", cores_label(threads)),
    }
}

/// The real device a draft names, if any (the null device is none).
fn find_device<'a>(devices: &'a [DeviceInfo], id: &Option<String>) -> Option<&'a DeviceInfo> {
    devices
        .iter()
        .find(|d| Some(&d.id) == id.as_ref() && d.id != NULL_DEVICE_ID)
}

/// The draft starts out as what is running: the device each way, or none.
/// It is read once, when the window opens on an empty draft.
fn start_draft(
    draft: &mut AudioSettingsDraft,
    request: &StreamRequest,
    stream: Option<&StreamInfo>,
) {
    if draft.input.is_some() || draft.output.is_some() {
        return;
    }
    let running = |device: Option<&olh_audio::DeviceRef>| {
        Some(device.map_or(NULL_DEVICE_ID.to_string(), |d| d.id.clone()))
    };
    draft.input = request
        .input
        .clone()
        .or_else(|| running(stream.and_then(|s| s.input_device.as_ref())));
    draft.output = request
        .output
        .clone()
        .or_else(|| running(stream.and_then(|s| s.output_device.as_ref())));
    draft.sample_rate = request.sample_rate.or(stream.map(|s| s.sample_rate));
    draft.buffer_size = request.buffer_size.or(stream.map(|s| s.buffer_size));
    draft.threads = request.threads;
}

/// A device as the audio settings name it: its name, *None* for no device,
/// or the system's default.
fn device_label(devices: &[DeviceInfo], id: &Option<String>) -> String {
    match id.as_deref() {
        None => "System default".to_string(),
        Some(NULL_DEVICE_ID) => "None".to_string(),
        Some(id) => devices
            .iter()
            .find(|d| d.id == id)
            .map_or_else(|| format!("{id} (not connected)"), |d| d.name.clone()),
    }
}

/// What restarting audio with the draft would change, one line each:
/// `Output: Built-in → Scarlett`. Empty when it would change nothing.
pub fn audio_changes(
    devices: &[DeviceInfo],
    request: &StreamRequest,
    stream: Option<&StreamInfo>,
    draft: &AudioSettingsDraft,
) -> Vec<String> {
    let mut now = AudioSettingsDraft::default();
    start_draft(&mut now, request, stream);
    let mut changes = Vec::new();
    for (what, before, after) in [
        ("Input", &now.input, &draft.input),
        ("Output", &now.output, &draft.output),
    ] {
        if before != after {
            changes.push(format!(
                "{what}: {} → {}",
                device_label(devices, before),
                device_label(devices, after)
            ));
        }
    }
    if let (Some(before), Some(after)) = (now.sample_rate, draft.sample_rate) {
        if (before - after).abs() >= 0.5 {
            changes.push(format!("Sample rate: {before:.0} → {after:.0} Hz"));
        }
    }
    if let (Some(before), Some(after)) = (now.buffer_size, draft.buffer_size) {
        if before != after {
            changes.push(format!("Buffer size: {before} → {after} samples"));
        }
    }
    if now.threads != draft.threads {
        let cores = |n: Option<usize>| n.map_or("Automatic".to_string(), |n| n.to_string());
        changes.push(format!(
            "Cores: {} → {}",
            cores(now.threads),
            cores(draft.threads)
        ));
    }
    changes
}

/// Choose the device for the inputs (or the outputs). The rate is kept if
/// the devices now chosen can all run at it, else one they can is taken:
/// the clock device's own, or the first they share.
fn pick_device(draft: &mut AudioSettingsDraft, devices: &[DeviceInfo], inputs: bool, id: String) {
    if inputs {
        draft.input = Some(id);
    } else {
        draft.output = Some(id);
    }
    let chosen: Vec<&DeviceInfo> = [
        find_device(devices, &draft.input),
        find_device(devices, &draft.output),
    ]
    .into_iter()
    .flatten()
    .collect();
    let rates = shared_rates(&chosen);
    let shared = |r: f64| rates.iter().any(|s| (s - r).abs() < 0.5);
    if !draft.sample_rate.is_some_and(shared) {
        let clock =
            find_device(devices, &draft.output).or_else(|| find_device(devices, &draft.input));
        draft.sample_rate = clock
            .map(|d| d.sample_rate)
            .filter(|r| shared(*r))
            .or_else(|| rates.first().copied());
    }
}

/// The latency the audio settings show: each way, at a rate, and whether it
/// is what the driver reported for the stream running now.
#[derive(Clone, Copy, Debug, PartialEq)]
struct LatencyFigures {
    input: Latency,
    output: Latency,
    rate: f64,
    running: bool,
}

impl LatencyFigures {
    fn round_trip_ms(&self) -> f64 {
        f64::from(self.input.total() + self.output.total()) / self.rate.max(1.0) * 1000.0
    }
}

/// What is running is what the driver reported when it started; anything
/// else is worked out from what it reports now, with the buffer chosen.
/// Each direction is its own device's. `None` without a device.
fn draft_latency(
    draft: &AudioSettingsDraft,
    input_device: Option<&DeviceInfo>,
    output_device: Option<&DeviceInfo>,
    stream: Option<&StreamInfo>,
) -> Option<LatencyFigures> {
    let clock = output_device.or(input_device)?;
    let rate = draft.sample_rate.unwrap_or(clock.sample_rate);
    let buffer = draft.buffer_size.unwrap_or(clock.buffer_size);
    let id_of =
        |d: Option<&olh_audio::DeviceRef>| d.map_or(NULL_DEVICE_ID.to_string(), |d| d.id.clone());
    let running = stream.filter(|s| {
        Some(id_of(s.input_device.as_ref())) == draft.input
            && Some(id_of(s.output_device.as_ref())) == draft.output
            && s.buffer_size == buffer
            && (s.sample_rate - rate).abs() < 0.5
    });
    let (input, output) = match running {
        Some(s) => (s.input_latency, s.output_latency),
        None => (
            input_device.map_or_else(Default::default, |d| d.input_latency.with_buffer(buffer)),
            output_device.map_or_else(Default::default, |d| d.output_latency.with_buffer(buffer)),
        ),
    };
    Some(LatencyFigures {
        input,
        output,
        rate,
        running: running.is_some(),
    })
}

/// A line of the settings: what it is, then the choice and what explains it.
fn setting_row(label: &str, control: impl IntoElement) -> Div {
    kit::row()
        .items_start()
        .gap(px(16.0))
        .child(
            div()
                .w(px(SETTING_LABEL_WIDTH))
                .flex_none()
                .h(px(theme::CONTROL_HEIGHT))
                .flex()
                .items_center()
                .child(kit::body(label.to_string())),
        )
        .child(kit::column().flex_1().min_w_0().gap(px(4.0)).child(control))
}

/// The list of devices for the inputs (or the outputs), with None first.
fn device_choice(
    inputs: bool,
    devices: &Rc<Vec<DeviceInfo>>,
    current: &Option<String>,
    act: &Act,
) -> impl IntoElement {
    let shown = match find_device(devices, current) {
        Some(device) => device.name.clone(),
        None => "None".to_string(),
    };
    let none =
        current.as_deref() == Some(NULL_DEVICE_ID) || find_device(devices, current).is_none();
    let (devices, current, act) = (devices.clone(), current.clone(), act.clone());
    Choice::new(
        if inputs {
            "audio-input"
        } else {
            "audio-output"
        },
        shown,
    )
    .width(CHOICE_WIDTH)
    .dropdown_menu(move |menu, _, _| {
        let pick = |id: String| {
            let devices = devices.clone();
            act.click_with(move |state, _| {
                pick_device(&mut state.audio_draft, &devices, inputs, id.clone())
            })
        };
        let why = if inputs {
            "No inputs: chains are fed by generators only"
        } else {
            "No outputs: nothing is heard"
        };
        let mut menu = choice_menu(menu).item(
            PopupMenuItem::element(move |_, _| {
                kit::column()
                    .py(px(4.0))
                    .child("None")
                    .child(kit::hint(why))
            })
            .checked(none)
            .on_click(pick(NULL_DEVICE_ID.to_string())),
        );
        for device in devices
            .iter()
            .filter(|d| d.id != NULL_DEVICE_ID && if inputs { d.inputs > 0 } else { d.outputs > 0 })
        {
            let channels = if inputs {
                device.inputs
            } else {
                device.outputs
            };
            let label = format!(
                "{}   ·   {channels} {}",
                device.name,
                if inputs { "in" } else { "out" }
            );
            menu = menu.item(
                PopupMenuItem::new(label)
                    .checked(current.as_ref() == Some(&device.id))
                    .on_click(pick(device.id.clone())),
            );
        }
        menu
    })
}

pub fn audio_settings_window(
    devices: &[DeviceInfo],
    request: &StreamRequest,
    stream: Option<&StreamInfo>,
    // The settings that last started as asked, when what runs now is not
    // them: a way back.
    go_back: Option<&StreamRequest>,
    state: &mut UiState,
    f: &mut Frame,
) -> Option<(usize, AnyElement)> {
    if !state.show_audio_settings {
        return None;
    }
    raise_when_opened(state, f, "audio-settings");
    start_draft(&mut state.audio_draft, request, stream);
    let draft = &state.audio_draft;
    let (input_device, output_device) = (
        find_device(devices, &draft.input),
        find_device(devices, &draft.output),
    );
    let null_device = devices.iter().find(|d| d.id == NULL_DEVICE_ID);
    let chosen: Vec<&DeviceInfo> = match (input_device, output_device) {
        (None, None) => null_device.into_iter().collect(),
        (a, b) => a.into_iter().chain(b).collect(),
    };
    let rates = shared_rates(&chosen);
    let buffer_range = shared_buffer_range(&chosen);
    let act = f.act.clone();

    let status = match stream {
        Some(stream) if stream.device_id == NULL_DEVICE_ID => kit::notice(
            Tone::Caution,
            kit::column()
                .gap(px(4.0))
                .child(
                    kit::text_row()
                        .child(kit::led(Led::Caution))
                        .child(kit::strong("No audio device is open")),
                )
                .child(kit::soft(
                    "No sound is going out: the session runs on the computer's clock. Choose \
                     a device below and press Restart audio.",
                )),
        ),
        Some(stream) => kit::notice(
            Tone::Neutral,
            kit::column()
                .gap(px(4.0))
                .child(
                    kit::text_row()
                        .child(kit::led(Led::On))
                        .child(kit::strong(stream.device_name.clone())),
                )
                .child(kit::soft(format!(
                    "{} Hz · {} · {} in / {} out · round trip {:.1} ms · {}",
                    stream.sample_rate,
                    buffer_label(stream.buffer_size, stream.sample_rate),
                    stream.inputs,
                    stream.outputs,
                    stream.round_trip_ms(),
                    cores_label(stream.threads)
                ))),
        ),
        None => kit::notice(
            Tone::Alert,
            kit::text_row()
                .child(kit::led(Led::Alert))
                .child(kit::strong("Audio is stopped")),
        ),
    };

    let devices_rc = Rc::new(devices.to_vec());
    let sample_rate = {
        let rates = rates.clone();
        let current = draft.sample_rate;
        let act = act.clone();
        Choice::new(
            "audio-rate",
            current.map_or("Choose a rate".to_string(), |r| format!("{r:.0} Hz")),
        )
        .width(CHOICE_WIDTH)
        .dropdown_menu(move |menu, _, _| {
            let mut menu = choice_menu(menu);
            for &rate in &rates {
                menu = menu.item(
                    PopupMenuItem::new(format!("{rate:.0} Hz"))
                        .checked(current.is_some_and(|r| (r - rate).abs() < 0.5))
                        .on_click(act.click_with(move |state, _| {
                            state.audio_draft.sample_rate = Some(rate)
                        })),
                );
            }
            if rates.is_empty() {
                menu = menu.label("These two devices share no sample rate");
            }
            menu
        })
    };
    let buffer_size = {
        let rate = draft.sample_rate.unwrap_or(48_000.0).max(1.0);
        let current = draft.buffer_size;
        let act = act.clone();
        Choice::new(
            "audio-buffer",
            current.map_or("Choose a size".to_string(), |b| buffer_label(b, rate)),
        )
        .width(CHOICE_WIDTH)
        .dropdown_menu(move |menu, _, _| {
            let mut menu = choice_menu(menu);
            for size in [16_u32, 32, 64, 128, 256, 512, 1024, 2048, 4096] {
                if size < buffer_range.0 || size > buffer_range.1 {
                    continue;
                }
                menu = menu.item(
                    PopupMenuItem::new(buffer_label(size, rate))
                        .checked(current == Some(size))
                        .on_click(act.click_with(move |state, _| {
                            state.audio_draft.buffer_size = Some(size)
                        })),
                );
            }
            menu
        })
    };
    let automatic = olh_audio::cores::automatic_threads();
    let performance = olh_audio::cores::performance_cores();
    let cores = {
        let automatic_text = automatic_label(automatic, performance);
        let current = draft.threads;
        let act = act.clone();
        Choice::new(
            "audio-cores",
            match current {
                None => automatic_text.clone(),
                Some(n) => cores_choice(n),
            },
        )
        .width(CHOICE_WIDTH)
        .dropdown_menu(move |menu, _, _| {
            let mut menu = choice_menu(menu).item(
                PopupMenuItem::new(automatic_text.clone())
                    .checked(current.is_none())
                    .on_click(act.click_with(|state, _| state.audio_draft.threads = None)),
            );
            for n in 1..=olh_audio::cores::max_threads() {
                menu = menu.item(
                    PopupMenuItem::new(cores_choice(n))
                        .checked(current == Some(n))
                        .on_click(
                            act.click_with(move |state, _| state.audio_draft.threads = Some(n)),
                        ),
                );
            }
            menu
        })
    };

    let settings = kit::section(
        "Settings",
        kit::column()
            .gap(px(10.0))
            .child(setting_row(
                "Input",
                device_choice(true, &devices_rc, &draft.input, &act),
            ))
            .child(setting_row(
                "Output",
                device_choice(false, &devices_rc, &draft.output, &act),
            ))
            .child(setting_row("Sample rate", sample_rate))
            .child(setting_row(
                "Buffer size",
                kit::column()
                    .gap(px(4.0))
                    .child(buffer_size)
                    .child(kit::hint(
                        "Smaller is less latency and less time to process each buffer.",
                    )),
            ))
            .child(setting_row(
                "Cores",
                kit::column().gap(px(4.0)).child(cores).child(kit::hint(
                    if performance.is_some() {
                        "Chains that do not feed each other are processed at the same time, \
                         each on a core of its own. Automatic uses one per performance core."
                    } else {
                        "Chains that do not feed each other are processed at the same time, \
                         each on a core of its own."
                    },
                )),
            )),
    );

    let latency = draft_latency(draft, input_device, output_device, stream).map(|figures| {
        kit::section(
            "Latency",
            kit::column()
                .gap(px(6.0))
                .child(kit::figure_strong(format!(
                    "Round trip {:.2} ms",
                    figures.round_trip_ms()
                )))
                .child(super::top_bar::latency_parts_grid(
                    "audio-latency",
                    figures.input,
                    figures.output,
                    figures.rate,
                ))
                .child(kit::hint(if figures.running {
                    "As the driver reports it. Plugins add to this; each chain says how much."
                } else {
                    "With the settings above, from what the driver reports now. Plugins add \
                     to this."
                })),
        )
    });

    let two_devices = matches!(
        (input_device, output_device),
        (Some(a), Some(b)) if a.id != b.id
    );
    let changes = audio_changes(devices, request, stream, draft);
    let summary = if changes.is_empty() {
        kit::hint("Nothing has changed: Restart audio starts it again as it is.").into_any_element()
    } else {
        kit::column()
            .gap(px(2.0))
            .child(kit::caption("Restart audio changes"))
            .children(changes.into_iter().map(kit::body))
            .into_any_element()
    };
    let way_back = go_back.map(|previous| {
        let label = device_label(devices, &previous.output);
        let previous = previous.clone();
        kit::notice(
            Tone::Caution,
            kit::column()
                .gap(px(8.0))
                .child(kit::soft(format!(
                    "The device chosen did not start. {label} worked before; its settings \
                     are the ones kept for the next launch."
                )))
                .child(
                    kit::row().child(kit::fill()).child(
                        Pill::new("audio-go-back", format!("Go back to {label}"))
                            .tooltip("Restart audio with the settings that worked last")
                            .on_click(
                                f.click(move || Action::ApplyAudioSettings(previous.clone())),
                            ),
                    ),
                ),
        )
    });
    let buttons = kit::row()
        .pt(px(2.0))
        .gap(px(theme::TOUCH_GAP))
        .child(kit::fill())
        .child(
            Pill::new("audio-refresh", "Refresh devices")
                .tooltip("Look again for devices that were plugged in or removed")
                .on_click(f.click(|| Action::RefreshDevices)),
        )
        .child(
            // Not the signal colour: GO is the one green control.
            Pill::new("audio-apply", "Restart audio")
                .kind(Kind::Ink)
                .min_width(88.0)
                .tooltip(
                    "Stop audio and start it with these settings. Sound stops for a \
                     moment; a device that is not connected changes nothing.",
                )
                .on_click(f.click_with(|state, actions| {
                    let draft = &state.audio_draft;
                    actions.push(Action::ApplyAudioSettings(StreamRequest {
                        input: draft.input.clone(),
                        output: draft.output.clone(),
                        sample_rate: draft.sample_rate,
                        buffer_size: draft.buffer_size,
                        threads: draft.threads,
                    }));
                })),
        );

    let content = kit::column()
        .gap(px(12.0))
        .child(status)
        .children(way_back)
        .child(settings)
        .children(latency)
        .child(kit::hint(if two_devices {
            "Two devices: they run together, clocked by the output, with the input kept in \
             step with it. Keeping in step can add a little latency the figures above do not \
             show; one interface for both is best for a show."
        } else {
            "Input and output can be different devices: they are combined while audio runs, \
             clocked by the output."
        }))
        .child(summary)
        .child(buttons);

    Some(
        kit::Panel::new("audio-settings", "Audio device")
            .width(420.0 + 32.0)
            .at(300.0, 100.0)
            .show(
                state,
                f.window,
                &f.act,
                |state| {
                    state.show_audio_settings = false;
                    state.audio_draft = Default::default();
                },
                content,
            ),
    )
}

// --- the routing matrix -------------------------------------------------------------

/// One row or column of the routing matrix.
struct Port<T> {
    label: String,
    endpoint: T,
}

/// How tall the matrix shows at most; it scrolls both ways beyond that.
const MATRIX_HEIGHT: f32 = 420.0;
/// The size of a column's name, standing on end.
const HEADING_SIZE: f32 = theme::SIZE_SMALL;

pub fn routing_window(
    chains: &[ChainView],
    routes: &[Route],
    timing: &Timing,
    hardware: HardwareView,
    state: &mut UiState,
    f: &mut Frame,
) -> Option<(usize, AnyElement)> {
    if !state.show_routing {
        return None;
    }
    raise_when_opened(state, f, "routing");
    let mut sources: Vec<Port<Source>> = (0..hardware.inputs)
        .map(|ch| Port {
            label: format!("In {}", ch + 1),
            endpoint: Source::Hardware { channel: ch as u32 },
        })
        .collect();
    let mut destinations: Vec<Port<Dest>> = Vec::new();
    for chain in chains {
        for ch in 0..chain.channels {
            let suffix = channel_suffix(ch, chain.channels);
            sources.push(Port {
                label: format!("{}{suffix}", chain.name),
                endpoint: Source::Chain {
                    chain: chain.id,
                    channel: ch as u32,
                },
            });
        }
        // A mono in, stereo out chain takes one channel in.
        for ch in 0..chain.input_channels {
            let suffix = channel_suffix(ch, chain.input_channels);
            destinations.push(Port {
                label: format!("{}{suffix}", chain.name),
                endpoint: Dest::Chain {
                    chain: chain.id,
                    channel: ch as u32,
                },
            });
        }
    }
    // A plugin's sidechain is a destination like any other.
    for chain in chains {
        for slot in &chain.slots {
            for ch in 0..slot.sidechain_inputs {
                let suffix = channel_suffix(ch, slot.sidechain_inputs);
                destinations.push(Port {
                    label: format!("{} key{suffix}", slot.name),
                    endpoint: Dest::Sidechain {
                        slot: slot.id,
                        channel: ch as u32,
                    },
                });
            }
        }
    }
    destinations.extend((0..hardware.outputs).map(|ch| Port {
        label: format!("Out {}", ch + 1),
        endpoint: Dest::Hardware { channel: ch as u32 },
    }));
    // The chain a destination belongs to: a chain cannot feed itself, nor
    // key one of its own plugins.
    let owner = |dest: Dest| match dest {
        Dest::Chain { chain, .. } => Some(chain),
        Dest::Sidechain { slot, .. } => chains
            .iter()
            .find(|c| c.slots.iter().any(|s| s.id == slot))
            .map(|c| c.id),
        Dest::Hardware { .. } => None,
    };

    let mut content = kit::column().gap(px(theme::TOUCH_GAP)).child(kit::hint(
        "Rows are sources, columns are destinations. Several sources into one destination \
         are summed. Chain outputs are taken after the output gain. A key is a plugin's \
         sidechain. A figure under a light is how many milliseconds latency compensation \
         holds that route back.",
    ));
    if sources.is_empty() || destinations.is_empty() {
        content = content.child(kit::empty_state(
            "Nothing to route yet",
            "Add a chain, or open an audio device with inputs and outputs.",
        ));
    } else {
        // The names of the rows make one column, as wide as the longest.
        let measure = |text: &str, size: f32| text_width(f.window, text, size);
        let corner = "From ↓  To →";
        let label_width = sources
            .iter()
            .map(|s| measure(&s.label, theme::SIZE_SMALL))
            .fold(
                measure(&corner.to_uppercase(), theme::SIZE_CAPTION) + 4.0,
                f32::max,
            )
            .clamp(48.0, 200.0);
        // Column names stand on end, so every column is exactly as wide as
        // the cell to press.
        let longest = destinations
            .iter()
            .map(|d| d.label.chars().count())
            .max()
            .unwrap_or(0);
        let height = column_heading_height(longest);
        let mut headings = kit::row().items_end().gap(px(4.0)).child(
            div()
                .w(px(label_width))
                .flex_none()
                .pb(px(4.0))
                .child(kit::caption(corner)),
        );
        for (index, destination) in destinations.iter().enumerate() {
            let shown = truncate_to(&destination.label, height - 6.0, |t| {
                measure(t, HEADING_SIZE)
            });
            headings = headings.child(
                div()
                    .id(("routing-heading", index))
                    .w(px(theme::TOUCH))
                    .h(px(height))
                    .flex_none()
                    .tooltip(kit::tooltip_text(destination.label.clone()))
                    .child(
                        svg()
                            .data(
                                heading_svg(&shown, theme::TOUCH, height, HEADING_SIZE).as_bytes(),
                            )
                            .w(px(theme::TOUCH))
                            .h(px(height))
                            .text_color(theme::INK_SOFT),
                    ),
            );
        }
        let mut matrix = kit::column().flex_none().gap(px(4.0)).child(headings);
        for (row, source) in sources.iter().enumerate() {
            let mut line = kit::row().gap(px(4.0)).child(
                div()
                    .w(px(label_width))
                    .flex_none()
                    .h(px(theme::TOUCH))
                    .flex()
                    .items_center()
                    .child(
                        kit::line(source.label.clone())
                            .text_size(px(theme::SIZE_SMALL))
                            .text_color(theme::INK_SOFT),
                    ),
            );
            for (column, destination) in destinations.iter().enumerate() {
                let (from, to) = (source.endpoint, destination.endpoint);
                let same_chain = matches!(
                    from,
                    Source::Chain { chain, .. } if owner(to) == Some(chain)
                );
                if same_chain {
                    line = line.child(div().size(px(theme::TOUCH)).flex_none());
                    continue;
                }
                let connected = routes.iter().any(|r| r.from == from && r.to == to);
                let delay = if connected {
                    timing.route_delay(from, to)
                } else {
                    0
                };
                let cell = Cell {
                    connected,
                    from: &source.label,
                    to: &destination.label,
                    delay,
                    sample_rate: hardware.sample_rate,
                };
                line = line.child(
                    route_cell(row * destinations.len() + column, cell)
                        .on_click(f.click(move || Action::ToggleRoute(from, to))),
                );
            }
            matrix = matrix.child(line);
        }
        content = content.child(
            div()
                .id("routing-matrix")
                .flex()
                .w_full()
                .max_h(px(MATRIX_HEIGHT))
                .overflow_scroll()
                .child(matrix),
        );
    }

    Some(
        kit::Panel::new("routing", "Routing matrix")
            .width(820.0)
            .at(200.0, 80.0)
            .show(
                state,
                f.window,
                &f.act,
                |state| state.show_routing = false,
                content,
            ),
    )
}

/// How wide `text` is in the app's type at `size`.
fn text_width(window: &Window, text: &str, size: f32) -> f32 {
    if text.is_empty() {
        return 0.0;
    }
    let run = gpui_kit::TextRun {
        len: text.len(),
        font: gpui_kit::font(theme::SANS),
        color: gpui_kit::Hsla::default(),
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let line = window
        .text_system()
        .shape_line(text.to_string().into(), px(size), &[run], None);
    f32::from(line.width)
}

/// `label` cut short with an ellipsis so that it is at most `max` wide, as
/// `measure` measures it.
fn truncate_to(label: &str, max: f32, measure: impl Fn(&str) -> f32) -> String {
    if measure(label) <= max {
        return label.to_string();
    }
    let chars: Vec<char> = label.chars().collect();
    for keep in (0..chars.len()).rev() {
        let kept: String = chars[..keep].iter().collect();
        let candidate = format!("{}…", kept.trim_end());
        if measure(&candidate) <= max {
            return candidate;
        }
    }
    "…".to_string()
}

/// The name of a matrix column as a picture: turned a quarter, it starts at
/// the bottom of the cell and reads up.
fn heading_svg(label: &str, width: f32, height: f32, size: f32) -> String {
    let escaped = label
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;");
    // Standing on end, the letters reach left of their baseline: set it
    // right of the middle by half their height so they are centred.
    let x = width / 2.0 + size * 0.36;
    let y = height - 2.0;
    format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{width}\" height=\"{height}\" \
         viewBox=\"0 0 {width} {height}\"><text transform=\"translate({x} {y}) rotate(-90)\" \
         font-family=\"DM Sans, Inter, Helvetica Neue, Helvetica, Arial, sans-serif\" \
         font-size=\"{size}\" fill=\"#000\">{escaped}</text></svg>"
    )
}

/// How tall the column headings of the matrix are when the longest name has
/// `longest` characters: room for it standing on end, within reason.
fn column_heading_height(longest: usize) -> f32 {
    (longest as f32 * 6.5 + 10.0).clamp(48.0, 124.0)
}

/// One crossing of the routing matrix.
struct Cell<'a> {
    connected: bool,
    from: &'a str,
    to: &'a str,
    /// Samples latency compensation holds the route back by.
    delay: u32,
    sample_rate: f64,
}

/// A compensation delay as a matrix cell writes it: `+0.35`, in
/// milliseconds.
pub fn delay_figure(samples: u32, sample_rate: f64) -> String {
    let text = latency_text(samples, sample_rate);
    format!("+{}", text.strip_suffix(" ms").unwrap_or(&text))
}

/// What a matrix cell says under the pointer.
fn route_tooltip(from: &str, to: &str, connected: bool, delay: u32, sample_rate: f64) -> String {
    match (connected, delay) {
        (true, 0) => format!("{from} → {to} · press to disconnect"),
        (true, _) => format!(
            "{from} → {to}, held back {} to meet the slower signals there · press to \
             disconnect",
            latency_text(delay, sample_rate)
        ),
        (false, _) => format!("Connect {from} → {to}"),
    }
}

/// One crossing in the matrix: lit when the route exists, with the delay
/// latency compensation gives it under the light. Pressing it is the
/// caller's.
fn route_cell(index: usize, cell: Cell<'_>) -> Stateful<Div> {
    let Cell {
        connected,
        from,
        to,
        delay,
        sample_rate,
    } = cell;
    let base = div()
        .id(("route-cell", index))
        .group("route-cell")
        .size(px(theme::TOUCH))
        .flex_none()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(px(3.0))
        .rounded(px(theme::RADIUS_ROW))
        .bg(theme::ROW_QUIET)
        .cursor_pointer()
        .hover(|s| s.bg(theme::ROW_HOVER))
        .active(|s| s.bg(theme::RING))
        .tooltip(kit::tooltip_text(route_tooltip(
            from,
            to,
            connected,
            delay,
            sample_rate,
        )));
    if connected && delay > 0 {
        base.child(kit::led(Led::On)).child(
            div()
                .text_size(px(theme::SIZE_MIN))
                .font_family(theme::MONO)
                .text_color(theme::INK_SOFT)
                .child(delay_figure(delay, sample_rate)),
        )
    } else if connected {
        base.child(kit::led(Led::On))
    } else {
        // A hollow ring under the pointer: this is where it would light.
        base.child(
            div()
                .size(px(7.0))
                .rounded_full()
                .border(px(1.5))
                .border_color(theme::with_alpha(theme::INK_QUIET, 0.0))
                .group_hover("route-cell", |s| s.border_color(theme::INK_QUIET)),
        )
    }
}

fn channel_suffix(channel: usize, channels: usize) -> String {
    match (channels, channel) {
        (1, _) => String::new(),
        (2, 0) => " L".to_string(),
        (2, 1) => " R".to_string(),
        (_, n) => format!(" {}", n + 1),
    }
}

// --- MIDI control -------------------------------------------------------------------

/// Human-readable name of something a MIDI control can drive.
pub fn target_label(target: ControlTarget, engine: &Engine) -> String {
    let chain_name = |id| {
        engine
            .chain(id)
            .map_or("(removed chain)".to_string(), |c| c.name().to_string())
    };
    let slot_name = |id| {
        engine
            .slot(id)
            .map_or("(removed plugin)".to_string(), |s| s.name().to_string())
    };
    match target {
        ControlTarget::ChainInputGain { chain } => format!("{} input gain", chain_name(chain)),
        ControlTarget::ChainOutputGain { chain } => {
            format!("{} output gain", chain_name(chain))
        }
        ControlTarget::ChainMute { chain } => format!("{} mute", chain_name(chain)),
        ControlTarget::ChainBypass { chain } => format!("{} bypass", chain_name(chain)),
        ControlTarget::SlotBypass { slot } => format!("{} bypass", slot_name(slot)),
        ControlTarget::SlotOff { slot } => format!("{} on/off", slot_name(slot)),
        ControlTarget::SlotMute { slot } => format!("{} mute", slot_name(slot)),
        ControlTarget::ChainMidiMute { chain } => format!("{} MIDI mute", chain_name(chain)),
        ControlTarget::SlotMidiMute { slot } => format!("{} MIDI mute", slot_name(slot)),
        ControlTarget::Param { slot, param } => {
            format!("{} parameter {param}", slot_name(slot))
        }
        ControlTarget::RecallSnapshot { snapshot } => {
            let name = engine
                .snapshots()
                .iter()
                .find(|s| s.id == snapshot)
                .map_or("(removed)", |s| s.name.as_str());
            format!("recall “{name}”")
        }
        ControlTarget::GoCue { cue } => {
            let name = engine
                .cue(cue)
                .map_or("(removed)".to_string(), |(_, c)| c.title());
            format!("fire cue “{name}”")
        }
        ControlTarget::NextSnapshot => "next snapshot".to_string(),
        ControlTarget::PreviousSnapshot => "previous snapshot".to_string(),
        ControlTarget::UpdateSnapshot => "update the last snapshot".to_string(),
        ControlTarget::NextCue => "GO".to_string(),
        ControlTarget::PreviousCue => "Back".to_string(),
        ControlTarget::CueStepUp => "cue step up".to_string(),
        ControlTarget::CueStepDown => "cue step down".to_string(),
        ControlTarget::CueGoToTop => "cue list to the top".to_string(),
        ControlTarget::StopAllCues => "stop all cues".to_string(),
        ControlTarget::TapTempo => "tap tempo".to_string(),
        ControlTarget::TransportPlay => "start and stop the transport".to_string(),
        ControlTarget::TransportStop => "stop the transport".to_string(),
        ControlTarget::ReturnToZero => "return to zero".to_string(),
        ControlTarget::ClockSync => "follow the MIDI clock on and off".to_string(),
        ControlTarget::StopAllNotes => "stop all notes".to_string(),
    }
}

/// The targets with no menu of their own to choose MIDI learn from: they
/// are learned from the MIDI control window.
const LEARNABLE_HERE: [(&str, ControlTarget); 7] = [
    ("GO", ControlTarget::NextCue),
    ("Back", ControlTarget::PreviousCue),
    ("Tap tempo", ControlTarget::TapTempo),
    ("Play/stop", ControlTarget::TransportPlay),
    ("Return to zero", ControlTarget::ReturnToZero),
    ("Clock sync", ControlTarget::ClockSync),
    ("Stop all notes", ControlTarget::StopAllNotes),
];

/// The MIDI control window, when open.
pub fn mappings_window(
    mappings: &[(MidiMapping, String)],
    midi_ports: &[String],
    state: &mut UiState,
    f: &mut Frame,
) -> Option<(usize, AnyElement)> {
    if !state.show_mappings {
        return None;
    }
    raise_when_opened(state, f, "mappings");
    let mut learn = kit::row().flex_wrap().gap(px(theme::TOUCH_GAP));
    for (index, (label, target)) in LEARNABLE_HERE.iter().enumerate() {
        let target = *target;
        learn = learn.child(
            Pill::new(("learn", index), *label).on_click(f.click(move || Action::Learn(target))),
        );
    }
    let mut content = kit::column()
        .gap(px(theme::TOUCH_GAP))
        .child(midi_inputs_notice(midi_ports))
        .child(kit::section(
            "Assign a control",
            kit::column()
                .gap(px(theme::TOUCH_GAP))
                .child(kit::body(
                    "Choose MIDI learn in the menu of a chain, gain, plugin, parameter, \
                     snapshot or cue, then move the control. These have no menu of their own:",
                ))
                .child(learn),
        ))
        .child(kit::caption(match mappings.len() {
            0 => "Assigned controls".to_string(),
            n => format!("Assigned controls · {n}"),
        }));
    if mappings.is_empty() {
        content = content.child(kit::empty_state(
            "No controls assigned yet",
            "Assigned controls are saved with the session.",
        ));
    }
    let mut list = kit::column().gap(px(4.0));
    for (index, (mapping, label)) in mappings.iter().enumerate() {
        list = list.child(mapping_row(index, mapping, label, f));
    }

    Some(
        kit::Panel::new("mappings", "MIDI control")
            .width(520.0)
            .at(320.0, 120.0)
            .show(
                state,
                f.window,
                &f.act,
                |state| state.show_mappings = false,
                content.child(list),
            ),
    )
}

/// An assigned control: what moves it, what it drives, a way to remove it,
/// and how its value is changed on the way.
fn mapping_row(index: usize, mapping: &MidiMapping, label: &str, f: &mut Frame) -> Div {
    let target = mapping.target;
    let line = kit::row()
        .h(px(theme::ROW_HEIGHT))
        .gap(px(theme::TOUCH_GAP))
        .child(
            div()
                .w(px(150.0))
                .flex_none()
                .child(kit::figure(mapping.trigger.label())),
        )
        .child(
            div().flex_1().min_w_0().child(
                kit::line(label.to_string())
                    .text_size(px(theme::SIZE_BODY))
                    .text_color(theme::INK_BODY),
            ),
        )
        .child(
            Pill::new(("mapping-remove", index), "Remove")
                .kind(Kind::Ghost)
                .tooltip("Stop this control from driving it")
                .on_click(f.click(move || Action::RemoveMapping(target))),
        );
    // A row of the list, holding its transform under it when that is open.
    let frame = kit::row_frame(false, false)
        .flex_col()
        .items_stretch()
        .gap(px(0.0))
        .child(line);
    // An action such as GO fires when pressed: nothing to change on the way.
    if target.is_one_shot() {
        return frame;
    }
    frame.child(transform_row(index, mapping, f))
}

/// How a learned control's value is changed on the way, in a few words
/// that open into the editor.
fn transform_row(index: usize, mapping: &MidiMapping, f: &mut Frame) -> Div {
    let target = mapping.target;
    let key = format!("mapping-transform-{target:?}");
    let open = f.window.use_keyed_state(
        ElementId::Name(format!("{key}-open").into()),
        f.cx,
        |_, _| false,
    );
    let is_open = *open.read(f.cx);
    let summary =
        super::controllers::mapping_transform_summary(mapping.trigger, &mapping.transform);
    let header = div()
        .id(("mapping-transform", index))
        .group("mapping-transform")
        .min_h(px(theme::TOUCH))
        .flex()
        .flex_row()
        .items_center()
        .gap(px(6.0))
        .cursor_pointer()
        .child(kit::glyph(
            if is_open {
                Glyph::Chevron
            } else {
                Glyph::Right
            },
            theme::INK_FAINT,
            14.0,
        ))
        .child(
            kit::hint(summary).group_hover("mapping-transform", |s| s.text_color(theme::INK_SOFT)),
        )
        .on_click(move |_, _, cx| {
            open.update(cx, |open, cx| {
                *open = !*open;
                cx.notify();
            })
        });
    let editor = is_open
        .then(|| {
            super::controllers::mapping_transform_editor(
                &key,
                mapping.trigger,
                target,
                mapping.transform,
                &f.act,
                move |_, actions, transform| {
                    actions.push(Action::SetMappingTransform(target, transform))
                },
            )
        })
        .flatten();
    kit::column()
        .child(header)
        .when_some(editor, |this, editor| {
            this.child(div().pb(px(10.0)).child(editor))
        })
}

/// Which MIDI inputs the app listens to, or that there are none.
pub fn midi_inputs_notice(ports: &[String]) -> gpui_kit::Div {
    if ports.is_empty() {
        kit::notice(
            Tone::Neutral,
            kit::column()
                .gap(gpui_kit::px(4.0))
                .child(
                    kit::text_row()
                        .child(kit::led(Led::Off))
                        .child(kit::strong("No MIDI inputs are connected")),
                )
                .child(kit::soft(
                    "A controller is picked up as soon as it is plugged in.",
                )),
        )
    } else {
        let heard = match ports.len() {
            1 => "Listening to 1 input".to_string(),
            n => format!("Listening to {n} inputs"),
        };
        kit::notice(
            Tone::Neutral,
            kit::column()
                .gap(gpui_kit::px(4.0))
                .child(
                    kit::text_row()
                        .child(kit::led(Led::On))
                        .child(kit::strong(heard)),
                )
                .child(kit::soft(ports.join(" · "))),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn core_counts_read_naturally() {
        assert_eq!(cores_label(1), "1 core");
        assert_eq!(cores_label(4), "4 cores");
        assert_eq!(cores_choice(1), "1 core · one chain at a time");
        assert_eq!(cores_choice(6), "6 cores");
        assert_eq!(
            automatic_label(4, Some(4)),
            "Automatic · 4 performance cores"
        );
        assert_eq!(
            automatic_label(1, Some(1)),
            "Automatic · 1 performance core"
        );
        // Capped below the performance cores, or no two kinds of core.
        assert_eq!(automatic_label(2, Some(4)), "Automatic · 2 cores");
        assert_eq!(automatic_label(8, None), "Automatic · 8 cores");
    }

    fn device(id: &str, rates: &[f64], buffers: (u32, u32)) -> DeviceInfo {
        DeviceInfo {
            id: id.into(),
            name: id.into(),
            inputs: 2,
            outputs: 2,
            sample_rates: rates.to_vec(),
            buffer_size_range: buffers,
            sample_rate: rates[0],
            buffer_size: buffers.0,
            is_default_input: false,
            is_default_output: false,
            input_latency: Default::default(),
            output_latency: Default::default(),
        }
    }

    #[test]
    fn restarting_audio_lists_only_what_changes() {
        let built_in = device("built-in", &[48_000.0], (16, 512));
        let scarlett = device("scarlett", &[48_000.0, 96_000.0], (16, 512));
        let devices = [built_in, scarlett];
        let request = StreamRequest {
            sample_rate: Some(48_000.0),
            buffer_size: Some(128),
            ..StreamRequest::device("built-in")
        };
        let mut draft = AudioSettingsDraft::default();
        start_draft(&mut draft, &request, None);
        assert!(audio_changes(&devices, &request, None, &draft).is_empty());

        draft.output = Some("scarlett".into());
        draft.buffer_size = Some(64);
        assert_eq!(
            audio_changes(&devices, &request, None, &draft),
            [
                "Output: built-in → scarlett".to_string(),
                "Buffer size: 128 → 64 samples".to_string()
            ]
        );
        // A device chosen and then unplugged says so.
        draft.output = Some("gone".into());
        assert_eq!(
            audio_changes(&devices, &request, None, &draft)[0],
            "Output: built-in → gone (not connected)"
        );
    }

    #[test]
    fn two_devices_are_offered_what_both_can_do() {
        let mic = device("mic", &[44_100.0, 48_000.0], (16, 512));
        let speakers = device("speakers", &[48_000.0, 96_000.0], (64, 4096));
        assert_eq!(shared_rates(&[&mic, &speakers]), [48_000.0]);
        assert_eq!(shared_buffer_range(&[&mic, &speakers]), (64, 512));
        // One device offers all it has.
        assert_eq!(shared_rates(&[&speakers]), [48_000.0, 96_000.0]);
        assert_eq!(shared_buffer_range(&[&mic]), (16, 512));
        // Nothing in common is nothing, not a crash.
        let odd = device("odd", &[22_050.0], (8192, 8192));
        assert!(shared_rates(&[&mic, &odd]).is_empty());
        let (low, high) = shared_buffer_range(&[&mic, &odd]);
        assert!(low <= high);
        assert!(shared_rates(&[]).is_empty());
    }

    #[test]
    fn buffer_sizes_come_with_the_time_they_last() {
        assert_eq!(buffer_label(512, 48_000.0), "512 samples · 10.7 ms");
        assert_eq!(buffer_label(64, 44_100.0), "64 samples · 1.5 ms");
        // A rate of zero must not divide by zero.
        assert!(buffer_label(64, 0.0).starts_with("64 samples"));
    }

    fn stream(input: Option<&str>, output: Option<&str>, rate: f64, buffer: u32) -> StreamInfo {
        let device = |id: Option<&str>| {
            id.map(|id| olh_audio::DeviceRef {
                id: id.into(),
                name: id.into(),
            })
        };
        StreamInfo {
            device_id: output.or(input).unwrap_or(NULL_DEVICE_ID).to_string(),
            device_name: "Interface".to_string(),
            input_device: device(input),
            output_device: device(output),
            sample_rate: rate,
            buffer_size: buffer,
            inputs: 2,
            outputs: 2,
            input_latency: Latency {
                device: 7,
                buffer,
                ..Latency::default()
            },
            output_latency: Latency {
                device: 9,
                buffer,
                ..Latency::default()
            },
            threads: 4,
        }
    }

    #[test]
    fn the_draft_starts_as_what_is_running() {
        let running = stream(Some("mic"), Some("speakers"), 48_000.0, 256);
        let mut draft = AudioSettingsDraft::default();
        start_draft(&mut draft, &StreamRequest::default(), Some(&running));
        assert_eq!(draft.input.as_deref(), Some("mic"));
        assert_eq!(draft.output.as_deref(), Some("speakers"));
        assert_eq!(draft.sample_rate, Some(48_000.0));
        assert_eq!(draft.buffer_size, Some(256));
        assert_eq!(draft.threads, None);

        // What was asked for comes before what runs; a direction without
        // a device is the null device.
        let asked = StreamRequest {
            output: Some("other".into()),
            threads: Some(2),
            ..StreamRequest::default()
        };
        let mut draft = AudioSettingsDraft::default();
        start_draft(
            &mut draft,
            &asked,
            Some(&stream(None, Some("speakers"), 44_100.0, 64)),
        );
        assert_eq!(draft.input.as_deref(), Some(NULL_DEVICE_ID));
        assert_eq!(draft.output.as_deref(), Some("other"));
        assert_eq!(draft.threads, Some(2));

        // Once there is a draft, it is kept.
        start_draft(&mut draft, &StreamRequest::default(), Some(&running));
        assert_eq!(draft.output.as_deref(), Some("other"));
    }

    #[test]
    fn a_new_device_keeps_the_rate_if_it_can() {
        let mic = device("mic", &[44_100.0, 48_000.0], (16, 512));
        let speakers = device("speakers", &[48_000.0, 96_000.0], (64, 4096));
        let devices = vec![mic, speakers];
        let mut draft = AudioSettingsDraft {
            input: Some("mic".into()),
            sample_rate: Some(48_000.0),
            ..Default::default()
        };
        pick_device(&mut draft, &devices, false, "speakers".into());
        assert_eq!(draft.output.as_deref(), Some("speakers"));
        assert_eq!(draft.sample_rate, Some(48_000.0));

        // A rate the devices do not share gives way to one they do.
        draft.sample_rate = Some(96_000.0);
        pick_device(&mut draft, &devices, true, "mic".into());
        assert_eq!(draft.sample_rate, Some(48_000.0));

        // Alone, the output's own rate is taken when the old one is gone.
        let mut draft = AudioSettingsDraft {
            sample_rate: Some(44_100.0),
            ..Default::default()
        };
        pick_device(&mut draft, &devices, false, "speakers".into());
        assert_eq!(draft.sample_rate, Some(48_000.0));

        // None is no device: nothing to choose a rate from.
        let mut draft = AudioSettingsDraft::default();
        pick_device(&mut draft, &devices, true, NULL_DEVICE_ID.into());
        assert_eq!(draft.input.as_deref(), Some(NULL_DEVICE_ID));
        assert_eq!(draft.sample_rate, None);
    }

    #[test]
    fn latency_is_the_drivers_while_it_runs_and_worked_out_otherwise() {
        let mut mic = device("mic", &[48_000.0], (16, 512));
        mic.input_latency = Latency {
            converter: 10,
            ..Latency::default()
        };
        let mut speakers = device("speakers", &[48_000.0], (16, 512));
        speakers.output_latency = Latency {
            converter: 20,
            ..Latency::default()
        };
        let running = stream(Some("mic"), Some("speakers"), 48_000.0, 256);
        let mut draft = AudioSettingsDraft {
            input: Some("mic".into()),
            output: Some("speakers".into()),
            sample_rate: Some(48_000.0),
            buffer_size: Some(256),
            threads: None,
        };
        let figures = draft_latency(&draft, Some(&mic), Some(&speakers), Some(&running)).unwrap();
        assert!(figures.running);
        assert_eq!(figures.input.total(), 7 + 256);
        assert_eq!(figures.output.total(), 9 + 256);

        // Another buffer is not running yet: the devices' figures with it.
        draft.buffer_size = Some(64);
        let figures = draft_latency(&draft, Some(&mic), Some(&speakers), Some(&running)).unwrap();
        assert!(!figures.running);
        assert_eq!(figures.input.total(), 10 + 64);
        assert_eq!(figures.output.total(), 20 + 64);
        assert!((figures.round_trip_ms() - 158.0 / 48.0).abs() < 1e-9);

        // Without a device there is nothing to show.
        assert!(draft_latency(&draft, None, None, Some(&running)).is_none());
    }

    #[test]
    fn matrix_headings_make_room_for_the_longest_name() {
        assert_eq!(column_heading_height(0), 48.0);
        assert!(column_heading_height(12) > column_heading_height(5));
        // A very long name is cut short rather than pushing the grid down.
        assert_eq!(column_heading_height(80), 124.0);
    }

    #[test]
    fn long_column_names_are_cut_with_an_ellipsis() {
        let measure = |t: &str| t.chars().count() as f32 * 6.0;
        assert_eq!(truncate_to("Out 1", 60.0, measure), "Out 1");
        assert_eq!(
            truncate_to("Lead vocal reverb L", 60.0, measure),
            "Lead voca…"
        );
        assert!(measure(&truncate_to("Lead vocal reverb L", 60.0, measure)) <= 60.0);
        assert_eq!(truncate_to("Anything", 1.0, measure), "…");
    }

    #[test]
    fn column_names_are_written_safely_into_their_picture() {
        let svg = heading_svg("Kick & <Snare>", 44.0, 80.0, 12.0);
        assert!(svg.contains("Kick &amp; &lt;Snare&gt;"));
        assert!(svg.contains("rotate(-90)"));
        assert!(svg.contains("width=\"44\" height=\"80\""));
    }

    #[test]
    fn a_compensation_delay_fits_in_a_matrix_cell() {
        assert_eq!(delay_figure(16, 48_000.0), "+0.33");
        assert_eq!(delay_figure(2048, 44_100.0), "+46.4");
        assert_eq!(delay_figure(9600, 48_000.0), "+200");
        assert!(delay_figure(2048, 44_100.0).len() <= 5);
    }

    #[test]
    fn a_matrix_cell_says_what_pressing_it_does() {
        assert_eq!(
            route_tooltip("In 1", "Vox", false, 0, 48_000.0),
            "Connect In 1 → Vox"
        );
        assert_eq!(
            route_tooltip("In 1", "Vox", true, 0, 48_000.0),
            "In 1 → Vox · press to disconnect"
        );
        assert!(route_tooltip("In 1", "Vox", true, 16, 48_000.0).contains("held back 0.33 ms"));
    }

    #[test]
    fn stereo_channels_are_called_left_and_right() {
        assert_eq!(channel_suffix(0, 1), "");
        assert_eq!(channel_suffix(0, 2), " L");
        assert_eq!(channel_suffix(1, 2), " R");
        assert_eq!(channel_suffix(3, 6), " 4");
    }

    fn param(id: u32, name: &str, steps: u32, hidden: bool) -> ParamInfo {
        let mut p = ParamInfo::new(id, name);
        p.steps = steps;
        p.hidden = hidden;
        p
    }

    #[test]
    fn parameters_are_set_with_what_suits_them() {
        assert_eq!(
            param_control(&param(0, "Gain", 0, false)),
            ParamControl::Slider
        );
        assert_eq!(
            param_control(&param(0, "Mute", 1, false)),
            ParamControl::Switch
        );
        assert_eq!(
            param_control(&param(0, "Mode", 3, false)),
            ParamControl::Choice
        );
        // Too many states to list: a slider that lands on them.
        assert_eq!(
            param_control(&param(0, "Note", 127, false)),
            ParamControl::Slider
        );
    }

    #[test]
    fn hidden_parameters_show_only_when_searched_for() {
        let params = [
            param(0, "Gain", 0, false),
            param(1, "Internal", 0, true),
            param(2, "Gate", 0, false),
        ];
        let names = |filter: &str| -> Vec<String> {
            filter_params(&params, filter)
                .iter()
                .map(|p| p.name.clone())
                .collect()
        };
        assert_eq!(names(""), ["Gain", "Gate"]);
        assert_eq!(names("  ga "), ["Gain", "Gate"]);
        assert_eq!(names("INTER"), ["Internal"]);
        assert!(names("zzz").is_empty());
    }

    #[test]
    fn a_slider_lands_under_the_finger_and_on_its_steps() {
        let width = 180.0;
        assert_eq!(slider_value(THUMB / 2.0, width, 0), 0.0);
        assert_eq!(slider_value(width - THUMB / 2.0, width, 0), 1.0);
        // Beyond the ends is the end.
        assert_eq!(slider_value(-50.0, width, 0), 0.0);
        assert_eq!(slider_value(500.0, width, 0), 1.0);
        let middle = slider_value(width / 2.0, width, 0);
        assert!((middle - 0.5).abs() < 1e-6);
        // With four steps, a press near a step lands on it.
        assert_eq!(slider_value(width / 2.0 + 10.0, width, 4), 0.5);
        assert_eq!(snap(0.3, 4), 0.25);
        assert_eq!(snap(0.3, 0), 0.3);
        assert_eq!(snap(1.4, 0), 1.0);
    }

    #[test]
    fn only_the_rows_on_screen_are_drawn() {
        // At the top: what shows, and a little more.
        assert_eq!(visible_rows(0.0, 100.0, 50.0, 1000), 0..5);
        // Scrolled: a couple of rows before what shows too.
        let range = visible_rows(500.0, 100.0, 50.0, 1000);
        assert_eq!(range, 8..15);
        // Never beyond the list, even scrolled past its end.
        assert_eq!(visible_rows(0.0, 100.0, 50.0, 3), 0..3);
        assert_eq!(visible_rows(10_000.0, 100.0, 50.0, 3), 3..3);
        assert_eq!(visible_rows(0.0, 100.0, 50.0, 0), 0..0);
    }

    #[test]
    fn each_parameter_window_has_an_id_of_its_own() {
        let a = param_panel_id(SlotId(7));
        assert_eq!(a, "params-7");
        assert!(std::ptr::eq(a, param_panel_id(SlotId(7))));
        assert_ne!(param_panel_id(SlotId(8)), a);
    }
}
