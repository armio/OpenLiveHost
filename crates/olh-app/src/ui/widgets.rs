//! The audio widgets: the gain and meter at each end of a chain, and the
//! small lights and bars that go with them.

use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui_kit::component::menu::PopupMenu;
use gpui_kit::component::Selectable;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    anchored, canvas, deferred, div, fill, point, px, size, Anchor, AnyElement, AnyView,
    App as Gpui, AppContext, Bounds, ClickEvent, Context, CursorStyle, DismissEvent, Div,
    ElementId, Entity, FocusHandle, Focusable, InteractiveElement, Interactivity, IntoElement,
    KeyDownEvent, MouseButton, ParentElement, PathBuilder, Pixels, RenderImage, RenderOnce, Rgba,
    SharedString, Stateful, StatefulInteractiveElement, StyleRefinement, Styled, Window,
};
use olh_core::util::{
    gain_db_to_position, gain_to_db, position_to_gain_db, GAIN_MAX_DB, GAIN_MIN_DB,
};

use super::act::{Act, Frame};
use super::kit::{self, Glyph, Led, Pill};
use super::{theme, Action};

/// Bottom and top of the meter scale in dBFS.
const METER_FLOOR_DB: f32 = -60.0;
const METER_TOP_DB: f32 = 6.0;

/// Height of the gain module at each end of a chain.
pub const GAIN_MODULE_HEIGHT: f32 = 80.0;
/// How far the pointer travels to take a gain from silence to the top: short
/// enough to cross in one movement of the hand.
const GAIN_TRAVEL: f32 = 320.0;
const _: () = assert!(GAIN_TRAVEL <= 400.0);
/// Holding Shift, or dragging slowly on purpose, is this much finer.
const FINE: f32 = 0.2;
/// Height of the meter inside the gain module.
const METER_HEIGHT: f32 = 10.0;
/// Width of the figure at the top right of a gain module, which opens the
/// fine steps.
const VALUE_WIDTH: f32 = 92.0;
/// A step button of the fine panel.
const STEP_WIDTH: f32 = 52.0;
const STEP_GAP: f32 = 6.0;
/// A popup closed by the press that lands on the button that opened it is
/// not opened again by that press's release.
const REOPEN_GUARD: Duration = Duration::from_millis(300);

/// Format a gain for display: `+3.0`, `0.0`, `−6.0`, and `−∞` for silence.
pub fn db_text(db: f32) -> String {
    if db <= GAIN_MIN_DB {
        "−∞".to_string()
    } else if db.abs() < 0.05 {
        "0.0".to_string()
    } else if db < 0.0 {
        // A real minus sign: as wide as the plus, so figures line up.
        format!("−{:.1}", -db)
    } else {
        format!("+{db:.1}")
    }
}

/// Tidy a gain: tenths of a decibel, within its range, and exactly unity
/// when it is as good as unity.
pub fn snap_db(db: f32) -> f32 {
    if !db.is_finite() || db <= GAIN_MIN_DB {
        return GAIN_MIN_DB;
    }
    let tenths = (db * 10.0).round() / 10.0;
    if tenths.abs() < 0.25 {
        0.0
    } else {
        tenths.min(GAIN_MAX_DB)
    }
}

/// Move a gain by `delta` dB, staying on tenths and within its range.
pub fn nudge_db(gain_db: f32, delta: f32) -> f32 {
    let from = gain_db.max(GAIN_MIN_DB);
    let to = ((from + delta) * 10.0).round() / 10.0;
    to.clamp(GAIN_MIN_DB, GAIN_MAX_DB)
}

/// Where a dragged gain stands on its travel (0 silence, 1 the top) after
/// the pointer moved `dx` pixels from `raw`; `fine` while Shift is held.
/// The position is kept unrounded for as long as the drag lasts, so slow
/// movements add up instead of being rounded away.
pub fn drag_position(raw: f32, dx: f32, fine: bool) -> f32 {
    let scale = if fine { FINE } else { 1.0 };
    (raw + dx / GAIN_TRAVEL * scale).clamp(0.0, 1.0)
}

/// What a key does to a gain while its figure has the keyboard: the arrows
/// step by a decibel (a tenth with Shift), Home returns to unity.
pub fn key_gain(key: &str, shift: bool, gain_db: f32) -> Option<f32> {
    let step = if shift { 0.1 } else { 1.0 };
    match key {
        "home" => Some(0.0),
        "up" | "right" => Some(nudge_db(gain_db, step)),
        "down" | "left" => Some(nudge_db(gain_db, -step)),
        _ => None,
    }
}

/// The steps of the fine panel, each with the gain it sets from `gain_db`.
pub fn fine_steps(gain_db: f32) -> [(&'static str, f32); 5] {
    [
        ("−1", nudge_db(gain_db, -1.0)),
        ("−0.1", nudge_db(gain_db, -0.1)),
        ("0 dB", 0.0),
        ("+0.1", nudge_db(gain_db, 0.1)),
        ("+1", nudge_db(gain_db, 1.0)),
    ]
}

fn level_fraction(level: f32) -> f32 {
    db_fraction(gain_to_db(level))
}

fn db_fraction(db: f32) -> f32 {
    ((db - METER_FLOOR_DB) / (METER_TOP_DB - METER_FLOOR_DB)).clamp(0.0, 1.0)
}

/// Thickness of each bar, and the gap between bars, for a meter with
/// `channels` bars sharing `height`.
pub fn bar_layout(channels: usize, height: f32) -> (f32, f32) {
    let count = channels.max(1) as f32;
    let gap = match channels {
        0..=2 => 2.0,
        3..=4 => 1.0,
        5..=6 => 0.5,
        _ => 0.25,
    };
    // One channel does not get a bar as thick as the whole meter.
    let bar = ((height - (count - 1.0) * gap) / count).clamp(1.0, 4.0);
    (bar, gap)
}

fn rect(x: f32, y: f32, width: f32, height: f32) -> Bounds<Pixels> {
    Bounds::new(point(px(x), px(y)), size(px(width), px(height)))
}

/// Paint a peak meter with one horizontal bar per channel into `bounds`.
/// `levels` and `holds` are linear.
pub fn paint_meter(
    window: &mut Window,
    bounds: Bounds<Pixels>,
    channels: usize,
    levels: &[f32],
    holds: &[f32],
) {
    let count = channels.max(1);
    let left = f32::from(bounds.left());
    let width = f32::from(bounds.size.width);
    let (bar, gap) = bar_layout(count, f32::from(bounds.size.height));
    let used = count as f32 * bar + (count - 1) as f32 * gap;
    let top = f32::from(bounds.center().y) - used / 2.0;
    let caution_from = db_fraction(-12.0);
    let alert_from = db_fraction(0.0);
    let x_of = |fraction: f32| left + fraction * width;

    for ch in 0..count {
        let y = top + ch as f32 * (bar + gap);
        window.paint_quad(fill(rect(left, y, width, bar), theme::WELL).corner_radii(px(bar / 2.0)));

        let fraction = level_fraction(levels.get(ch).copied().unwrap_or(0.0));
        if fraction > 0.0 {
            for (from, to, color) in [
                (0.0, caution_from, theme::SIGNAL),
                (caution_from, alert_from, theme::CAUTION),
                (alert_from, 1.0, theme::ALERT),
            ] {
                if fraction > from {
                    let (x0, x1) = (x_of(from), x_of(fraction.min(to)));
                    window.paint_quad(fill(rect(x0, y, x1 - x0, bar), color));
                }
            }
        }

        let hold = level_fraction(holds.get(ch).copied().unwrap_or(0.0));
        if hold > 0.01 {
            let color = if hold >= alert_from {
                theme::ALERT
            } else {
                theme::INK
            };
            let x = x_of(hold).min(left + width - 1.0);
            window.paint_quad(fill(rect(x - 0.75, y, 1.5, bar), color));
        }
    }

    // Full scale, marked across all bars.
    let x = x_of(alert_from);
    window.paint_quad(fill(rect(x - 0.5, top - 2.0, 1.0, used + 4.0), theme::RING));
}

/// A peak meter with one horizontal bar per channel, filling the space the
/// caller gives it. `levels` and `holds` are linear.
pub fn meter_bars(channels: usize, levels: Vec<f32>, holds: Vec<f32>) -> impl IntoElement + Styled {
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| paint_meter(window, bounds, channels, &levels, &holds),
    )
}

/// One end of a chain: what it is patched to, its gain, and the level there.
pub struct GainModule<'a> {
    /// `IN` or `OUT`.
    pub label: &'a str,
    /// The gain's full name, for the fine-control panel: "Lead Vox input
    /// gain".
    pub name: &'a str,
    pub gain_db: f32,
    /// The hardware it is patched to, in words.
    pub patch: &'a str,
    /// Whether it is patched to anything at all.
    pub patched: bool,
    pub channels: usize,
    /// Linear levels and held peaks after this gain.
    pub levels: &'a [f32],
    pub holds: &'a [f32],
}

/// What fills a menu as it opens.
pub type MenuBuilder = Rc<dyn Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu>;

/// What a [`GainModule`] does when it is used.
pub struct GainControls {
    /// Unique among the gain modules, and the same from frame to frame.
    pub key: ElementId,
    /// The action that sets the gain to a value in dB.
    pub set: Rc<dyn Fn(f32) -> Action>,
    /// The action that learns a MIDI control for the gain.
    pub learn: Rc<dyn Fn() -> Action>,
    /// The list of places to patch to, as a menu.
    pub patch_menu: MenuBuilder,
    /// What the patch is, in the tooltip of the part that shows it.
    pub patch_hint: SharedString,
}

/// What a gain module keeps between frames.
struct GainState {
    /// Where the gain stands on its travel while it is dragged, unrounded.
    raw: f32,
    last_x: Pixels,
    dragging: bool,
    fine_open: bool,
    fine_closed: Option<Instant>,
    menu: Option<Entity<PopupMenu>>,
    menu_closed: Option<Instant>,
    /// The figure, which takes the keyboard when it is pressed.
    focus: FocusHandle,
}

/// What is carried while a gain is dragged: the module's key.
#[derive(Clone)]
struct GainDrag(ElementId);

fn recently(at: Option<Instant>) -> bool {
    at.is_some_and(|at| at.elapsed() < REOPEN_GUARD)
}

/// A press that moved the pointer is the end of a drag, not a press.
fn moved(event: &ClickEvent) -> bool {
    match event {
        ClickEvent::Mouse(click) => (click.up.position - click.down.position).magnitude() > 3.0,
        _ => false,
    }
}

/// The gain module.
///
/// * Drag sideways anywhere on it to change the gain (Shift for fine).
/// * Press the figure for fine steps, unity and MIDI learn.
/// * With the keyboard on the figure (it takes it when pressed), the arrow
///   keys step by one dB (a tenth with Shift) and Home returns to unity.
/// * Press the patch to choose where it is connected.
pub fn gain_module(module: GainModule<'_>, controls: GainControls, f: &mut Frame) -> AnyElement {
    let key = controls.key.clone();
    let state = f
        .window
        .use_keyed_state(key.clone(), f.cx, |_, cx| GainState {
            raw: 0.5,
            last_x: px(0.0),
            dragging: false,
            fine_open: false,
            fine_closed: None,
            menu: None,
            menu_closed: None,
            focus: cx.focus_handle(),
        });
    // A drag let go anywhere is over.
    if !f.cx.has_active_drag() && state.read(f.cx).dragging {
        state.update(f.cx, |s, _| s.dragging = false);
    }
    let (dragging, fine_open, menu, focus) = {
        let s = state.read(f.cx);
        (s.dragging, s.fine_open, s.menu.clone(), s.focus.clone())
    };
    let focused = focus.is_focused(f.window);
    let gain = module.gain_db;
    let set = controls.set.clone();

    // Where the gain stands: a line with unity in the middle, and the level
    // after it.
    let channels = module.channels;
    let (levels, holds) = (module.levels.to_vec(), module.holds.to_vec());
    let track = canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            let left = f32::from(bounds.left()) + 12.0;
            let right = f32::from(bounds.right()) - 12.0;
            let top = f32::from(bounds.top());
            let y = top + 51.0;
            let x_of = |position: f32| left + position * (right - left);
            let (unity, thumb) = (x_of(0.5), x_of(gain_db_to_position(gain)));
            window.paint_quad(fill(rect(left, y - 1.0, right - left, 2.0), theme::RING));
            let (from, to) = (unity.min(thumb), unity.max(thumb));
            window.paint_quad(fill(rect(from, y - 1.0, to - from, 2.0), theme::INK));
            window.paint_quad(fill(
                rect(unity - 0.75, y - 5.0, 1.5, 10.0),
                theme::INK_FAINT,
            ));
            let disc = |window: &mut Window, radius: f32, color: Rgba| {
                window.paint_quad(
                    fill(
                        rect(thumb - radius, y - radius, 2.0 * radius, 2.0 * radius),
                        color,
                    )
                    .corner_radii(px(radius)),
                );
            };
            if dragging {
                disc(window, 10.0, theme::with_alpha(theme::INK, 0.16));
            }
            disc(window, 5.0, theme::INK);
            let bottom = f32::from(bounds.bottom());
            let meter = rect(
                left,
                bottom - 9.0 - METER_HEIGHT,
                right - left,
                METER_HEIGHT,
            );
            paint_meter(window, meter, channels, &levels, &holds);
        },
    )
    .absolute()
    .inset_0();

    // The patch: label, where it goes, and a mark that it opens a list.
    let patch_open = menu.is_some();
    let patch = {
        let state = state.clone();
        let builder = controls.patch_menu.clone();
        div()
            .id((key.clone(), "patch"))
            .relative()
            .flex_1()
            .min_w_0()
            .h_full()
            .p(px(4.0))
            .cursor_pointer()
            .child(
                kit::row()
                    .id((key.clone(), "patch-face"))
                    .size_full()
                    .pl(px(8.0))
                    .pr(px(4.0))
                    .gap(px(8.0))
                    .rounded(px(theme::RADIUS_GROUP - 4.0))
                    .when(patch_open, |this| this.bg(theme::ROW_HOVER))
                    .hover(|this| this.bg(theme::ROW_HOVER))
                    .active(|this| this.bg(theme::RING))
                    .child(kit::caption(module.label).flex_none())
                    .child(
                        kit::line(module.patch.to_string())
                            .text_size(px(theme::SIZE_BODY))
                            .text_color(if module.patched {
                                theme::INK
                            } else {
                                theme::INK_QUIET
                            }),
                    )
                    .child(
                        kit::glyph(Glyph::Chevron, theme::INK_FAINT, 14.0)
                            .flex_none()
                            .ml(px(-5.0)),
                    ),
            )
            .tooltip(kit::tooltip_text(controls.patch_hint.clone()))
            .on_click(move |event, window, cx| {
                if moved(event) {
                    return;
                }
                let (open, closed) = {
                    let s = state.read(cx);
                    (s.menu.is_some(), s.menu_closed)
                };
                if open || recently(closed) {
                    state.update(cx, |s, _| s.menu = None);
                    return;
                }
                let builder = builder.clone();
                let menu = PopupMenu::build(window, cx, move |menu, window, cx| {
                    builder(menu.min_w(px(180.0)), window, cx)
                });
                menu.focus_handle(cx).focus(window, cx);
                let closing = state.clone();
                window
                    .subscribe(&menu, cx, move |_, _: &DismissEvent, window, cx| {
                        closing.update(cx, |s, _| {
                            s.menu = None;
                            s.menu_closed = Some(Instant::now());
                        });
                        window.refresh();
                    })
                    .detach();
                state.update(cx, |s, _| s.menu = Some(menu));
            })
            .when_some(menu, |this, menu| {
                this.child(
                    div().absolute().left(px(4.0)).bottom_0().child(
                        deferred(
                            anchored()
                                .anchor(Anchor::TopLeft)
                                .snap_to_window_with_margin(px(8.0))
                                .child(div().mt(px(2.0)).child(menu)),
                        )
                        .with_priority(1),
                    ),
                )
            })
    };

    // The figure: the gain, which opens the fine steps and takes the
    // keyboard when pressed.
    let value = {
        let state = state.clone();
        let keys = {
            let act = f.act.clone();
            let set = set.clone();
            move |event: &KeyDownEvent, window: &mut Window, cx: &mut Gpui| {
                let stroke = &event.keystroke;
                if stroke.key == "escape" {
                    window.blur(cx);
                    cx.stop_propagation();
                    return;
                }
                let modified =
                    stroke.modifiers.platform || stroke.modifiers.control || stroke.modifiers.alt;
                if modified {
                    return;
                }
                if let Some(db) = key_gain(&stroke.key, stroke.modifiers.shift, gain) {
                    act.send(cx, set(db));
                    cx.stop_propagation();
                }
            }
        };
        div()
            .id((key.clone(), "value"))
            .relative()
            .w(px(VALUE_WIDTH))
            .flex_none()
            .h_full()
            .p(px(4.0))
            .cursor_pointer()
            .track_focus(&focus)
            .on_key_down(keys)
            .child(
                kit::row()
                    .id((key.clone(), "value-face"))
                    .size_full()
                    .justify_end()
                    .px(px(8.0))
                    .rounded(px(theme::RADIUS_GROUP - 4.0))
                    .when(fine_open, |this| this.bg(theme::ROW_HOVER))
                    .when(focused, |this| {
                        this.border(px(1.5)).border_color(theme::SIGNAL)
                    })
                    .hover(|this| this.bg(theme::ROW_HOVER))
                    .active(|this| this.bg(theme::RING))
                    .child(kit::figure_strong(format!("{} dB", db_text(gain))).whitespace_nowrap()),
            )
            .tooltip(kit::tooltip_text(
                "Drag sideways to set the gain · Shift for fine steps\n\
                 Press for fine steps, unity and MIDI learn",
            ))
            .on_click({
                let focus = focus.clone();
                let state = state.clone();
                move |event, window, cx| {
                    if moved(event) {
                        return;
                    }
                    focus.focus(window, cx);
                    let (open, closed) = {
                        let s = state.read(cx);
                        (s.fine_open, s.fine_closed)
                    };
                    let open = !open && !recently(closed);
                    state.update(cx, |s, _| s.fine_open = open);
                    window.refresh();
                }
            })
            .when(fine_open, |this| {
                this.child(
                    div().absolute().right(px(4.0)).bottom_0().child(
                        deferred(
                            anchored()
                                .anchor(Anchor::TopRight)
                                .snap_to_window_with_margin(px(8.0))
                                .child(fine_panel(
                                    &key,
                                    module.name,
                                    gain,
                                    &state,
                                    &controls,
                                    &f.act,
                                )),
                        )
                        .with_priority(1),
                    ),
                )
            })
    };

    let act = f.act.clone();
    let drag_key = key.clone();
    let start = state.clone();
    let moving = state.clone();
    div()
        .id(key.clone())
        .relative()
        .w_full()
        .flex_none()
        .h(px(GAIN_MODULE_HEIGHT))
        .rounded(px(theme::RADIUS_GROUP))
        .bg(theme::ROW)
        .cursor(CursorStyle::ResizeLeftRight)
        .child(track)
        .child(
            kit::row()
                .absolute()
                .top_0()
                .left_0()
                .right_0()
                .h(px(theme::TOUCH))
                .child(patch)
                .child(value),
        )
        .on_mouse_down(MouseButton::Left, move |event, _, cx| {
            let at = event.position.x;
            start.update(cx, |s, _| {
                s.raw = gain_db_to_position(gain);
                s.last_x = at;
            });
        })
        .on_drag(GainDrag(key.clone()), |_, _, _, cx| {
            cx.new(|_| kit::NoGhost)
        })
        .on_drag_move::<GainDrag>(move |event, _, cx| {
            if event.drag(cx).0 != drag_key {
                return;
            }
            let x = event.event.position.x;
            let fine = event.event.modifiers.shift;
            let db = moving.update(cx, |s, _| {
                let dx = f32::from(x - s.last_x);
                s.last_x = x;
                s.raw = drag_position(s.raw, dx, fine);
                s.dragging = true;
                snap_db(position_to_gain_db(s.raw))
            });
            if db != gain {
                act.send(cx, set(db));
            }
        })
        .into_any_element()
}

/// The panel that opens on a gain's figure: steps a finger can hit. A panel
/// of buttons, not a menu: it stays open while its buttons are pressed.
fn fine_panel(
    key: &ElementId,
    name: &str,
    gain_db: f32,
    state: &Entity<GainState>,
    controls: &GainControls,
    act: &Act,
) -> impl IntoElement {
    let width = 5.0 * STEP_WIDTH + 4.0 * STEP_GAP;
    let mut steps = kit::row().gap(px(STEP_GAP));
    for (label, to) in fine_steps(gain_db) {
        let set = controls.set.clone();
        let act = act.clone();
        let step = div()
            .id((key.clone(), label))
            .w(px(STEP_WIDTH))
            .h(px(theme::TOUCH))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(theme::RADIUS_ROW))
            .bg(theme::ROW)
            .hover(|s| s.bg(theme::ROW_HOVER))
            .active(|s| s.bg(theme::RING))
            .cursor_pointer()
            .font_family(theme::MONO)
            .text_size(px(theme::SIZE_BODY))
            .text_color(theme::INK)
            .child(label)
            .on_click(move |_, _, cx| act.send(cx, set(to)))
            .when(label == "0 dB", |this| {
                this.tooltip(kit::tooltip_text("Unity: neither louder nor quieter"))
            });
        steps = steps.child(step);
    }
    let learn = {
        let learn = controls.learn.clone();
        let act = act.clone();
        let state = state.clone();
        Pill::new((key.clone(), "learn"), "MIDI learn")
            .min_width(width)
            .tooltip("Assign a MIDI control to this gain")
            .on_click(move |_, _, cx| {
                state.update(cx, |s, _| s.fine_open = false);
                act.send(cx, learn());
            })
    };
    let closing = state.clone();
    kit::column()
        .id((key.clone(), "fine"))
        .occlude()
        .mt(px(2.0))
        .p(px(12.0))
        .gap(px(6.0))
        .bg(theme::POPOVER)
        .border_1()
        .border_color(theme::RING)
        .rounded(px(theme::RADIUS_GROUP))
        .shadow_lg()
        .cursor(CursorStyle::Arrow)
        .on_mouse_down_out(move |_, window, cx| {
            closing.update(cx, |s, _| {
                if s.fine_open {
                    s.fine_open = false;
                    s.fine_closed = Some(Instant::now());
                }
            });
            window.refresh();
        })
        .child(kit::caption(name))
        .child(
            div()
                .font_family(theme::MONO)
                .font_weight(theme::MEDIUM)
                .text_size(px(theme::SIZE_TITLE))
                .text_color(theme::INK)
                .child(format!("{} dB", db_text(gain_db))),
        )
        .child(steps)
        .child(learn)
}

/// What a plugin's power button shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Power {
    /// In the signal path: the symbol is lit.
    On,
    /// Bypassed: the symbol is unlit.
    Bypassed,
    /// Being restarted: unlit and faint.
    Pending,
    /// Missing or not running: the symbol is red.
    Fault,
}

impl Power {
    /// The colour of the symbol, or a ghost of it when the button cannot be
    /// used.
    pub fn color(self, enabled: bool) -> Rgba {
        match self {
            _ if !enabled => theme::INK_GHOST,
            Power::On => theme::SIGNAL,
            Power::Bypassed => theme::INK_QUIET,
            Power::Pending => theme::INK_FAINT,
            Power::Fault => theme::ALERT,
        }
    }
}

/// Width of the disc a power button shows.
const POWER_DISC: f32 = 30.0;

/// A plugin's power button: the bypass switch. `hint` says what pressing it
/// does. The button is drawn as a recessed disc so it reads as something to
/// press; what is pressed is a fingertip across.
///
/// A button that cannot be used (the whole chain is bypassed) keeps its
/// place and shows its symbol as a ghost.
pub fn power_button(
    id: impl Into<ElementId>,
    power: Power,
    hint: &str,
    enabled: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut Gpui) + 'static,
) -> Stateful<Div> {
    let id: ElementId = id.into();
    let color = power.color(enabled);
    let lit = power == Power::On && enabled;
    let symbol = canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            if lit {
                // Lit, like a light.
                let r = POWER_DISC / 2.0 - 3.0;
                let c = bounds.center();
                let (x, y) = (f32::from(c.x), f32::from(c.y));
                window.paint_quad(
                    fill(
                        rect(x - r, y - r, 2.0 * r, 2.0 * r),
                        theme::with_alpha(theme::SIGNAL, 0.10),
                    )
                    .corner_radii(px(r)),
                );
            }
            paint_power_symbol(window, bounds.center(), 6.0, 2.0, color);
        },
    )
    .absolute()
    .inset_0();
    let group: SharedString = format!("power-{id}").into();
    div()
        .id(id)
        .group(group.clone())
        .size(px(theme::TOUCH))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .tooltip(kit::tooltip_text(hint.to_string()))
        .child(
            div()
                .id("disc")
                .relative()
                .size(px(POWER_DISC))
                .rounded_full()
                .bg(theme::WELL)
                .when(enabled, |disc| {
                    disc.group_hover(group.clone(), |s| s.bg(theme::ROW_HOVER))
                        .group_active(group.clone(), |s| s.bg(theme::RING))
                })
                .child(symbol),
        )
        .when(enabled, |this| this.cursor_pointer().on_click(on_click))
}

/// The power symbol: a ring open at the top, and a stroke through the gap.
pub fn paint_power_symbol(
    window: &mut Window,
    center: gpui_kit::Point<Pixels>,
    radius: f32,
    width: f32,
    color: Rgba,
) {
    let (cx, cy) = (f32::from(center.x), f32::from(center.y));
    let mut ring = PathBuilder::stroke(px(width));
    for i in 0..=24 {
        // From 35 degrees right of the top, round the bottom, to 35 degrees
        // left of it.
        let angle = (35.0 + 290.0 * i as f32 / 24.0_f32).to_radians();
        let p = point(px(cx + angle.sin() * radius), px(cy - angle.cos() * radius));
        if i == 0 {
            ring.move_to(p);
        } else {
            ring.line_to(p);
        }
    }
    if let Ok(path) = ring.build() {
        window.paint_path(path, color);
    }
    let mut stroke = PathBuilder::stroke(px(width));
    stroke.move_to(point(px(cx), px(cy - radius - 1.5)));
    stroke.line_to(point(px(cx), px(cy - radius * 0.25)));
    if let Ok(path) = stroke.build() {
        window.paint_path(path, color);
    }
}

/// The levels a plugin meter draws for a chain this wide: a bar per channel
/// for mono and stereo, the loudest channel for anything wider.
pub fn plugin_meter_levels(levels: &[f32]) -> Vec<f32> {
    if levels.len() <= 2 {
        levels.to_vec()
    } else {
        vec![levels.iter().fold(0.0_f32, |a, b| a.max(*b))]
    }
}

/// A thin bar for a load between 0 and 1, with a mark at the recent peak.
pub fn load_bar(load: f32, peak: f32, color: gpui_kit::Rgba) -> impl gpui_kit::IntoElement {
    let load = if load.is_finite() {
        load.clamp(0.0, 1.0)
    } else {
        0.0
    };
    let peak = if peak.is_finite() {
        peak.clamp(0.0, 1.0)
    } else {
        0.0
    };
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            let bar = Bounds::new(
                point(bounds.origin.x, bounds.center().y - px(2.0)),
                size(bounds.size.width, px(4.0)),
            );
            window.paint_quad(fill(bar, theme::WELL).corner_radii(px(2.0)));
            let filled = Bounds::new(
                bar.origin,
                size((bar.size.width * load).max(px(2.0)), px(4.0)),
            );
            window.paint_quad(fill(filled, color).corner_radii(px(2.0)));
            let x = bar.origin.x + bar.size.width * peak;
            let mark = Bounds::new(point(x, bar.origin.y - px(2.0)), size(px(1.0), px(8.0)));
            window.paint_quad(fill(mark, theme::INK_SOFT));
        },
    )
    .w(px(44.0))
    .h(px(16.0))
}

// --- tooltips with more than a line -------------------------------------------

/// A line of a [`Tip`].
#[derive(Clone)]
enum TipLine {
    Strong(SharedString),
    Text(SharedString),
    Hint(SharedString),
    Light(Led, SharedString, bool),
    Picture(Arc<RenderImage>, f32, f32),
}

/// A tooltip of several lines: a name in bold, sentences, a light with what
/// it means, a picture.
#[derive(Clone, Default)]
pub struct Tip {
    lines: Vec<TipLine>,
}

impl Tip {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn strong(mut self, text: impl Into<SharedString>) -> Self {
        self.lines.push(TipLine::Strong(text.into()));
        self
    }

    pub fn text(mut self, text: impl Into<SharedString>) -> Self {
        self.lines.push(TipLine::Text(text.into()));
        self
    }

    pub fn hint(mut self, text: impl Into<SharedString>) -> Self {
        self.lines.push(TipLine::Hint(text.into()));
        self
    }

    pub fn light(mut self, light: Led, text: impl Into<SharedString>) -> Self {
        self.lines.push(TipLine::Light(light, text.into(), false));
        self
    }

    /// What is wrong, beside a red light.
    pub fn trouble(mut self, text: impl Into<SharedString>) -> Self {
        self.lines
            .push(TipLine::Light(Led::Alert, text.into(), true));
        self
    }

    /// A picture, shown no bigger than `width` × `height`.
    pub fn picture(mut self, image: Arc<RenderImage>, width: f32, height: f32) -> Self {
        self.lines.push(TipLine::Picture(image, width, height));
        self
    }

    /// The text of its lines, for tests.
    #[cfg(test)]
    pub fn texts(&self) -> Vec<String> {
        self.lines
            .iter()
            .filter_map(|line| match line {
                TipLine::Strong(t)
                | TipLine::Text(t)
                | TipLine::Hint(t)
                | TipLine::Light(_, t, _) => Some(t.to_string()),
                TipLine::Picture(..) => None,
            })
            .collect()
    }

    fn element(&self) -> AnyElement {
        let mut column = kit::column().gap(px(4.0)).py(px(4.0)).max_w(px(320.0));
        for line in &self.lines {
            column = column.child(match line.clone() {
                TipLine::Strong(text) => kit::strong(text).into_any_element(),
                TipLine::Text(text) => div().child(text).into_any_element(),
                TipLine::Hint(text) => kit::hint(text).into_any_element(),
                TipLine::Light(light, text, strong) => kit::text_row()
                    .items_start()
                    .child(div().pt(px(4.0)).child(kit::led(light)))
                    .child(if strong {
                        kit::strong(text)
                    } else {
                        div().child(text)
                    })
                    .into_any_element(),
                TipLine::Picture(image, width, height) => gpui_kit::img(image)
                    .w(px(width))
                    .h(px(height))
                    .rounded(px(6.0))
                    .into_any_element(),
            });
        }
        column.into_any_element()
    }

    /// The builder `.tooltip(...)` takes.
    pub fn build(self) -> impl Fn(&mut Window, &mut Gpui) -> AnyView + 'static {
        let tip = Rc::new(self);
        move |window, cx| {
            let tip = tip.clone();
            gpui_kit::component::tooltip::Tooltip::element(move |_, _| tip.element())
                .build(window, cx)
        }
    }
}

// --- something that opens a popup ------------------------------------------------

/// A change to how an element looks.
type Restyle = Rc<dyn Fn(Stateful<Div>) -> Stateful<Div>>;

/// A plain element that opens a popover or a menu: what is drawn is up to
/// the caller; it is marked open while its popup is.
#[derive(IntoElement)]
pub struct Opener {
    base: Stateful<Div>,
    open: bool,
    when_open: Option<Restyle>,
}

impl Opener {
    pub fn new(id: impl Into<ElementId>) -> Self {
        Self {
            base: div().id(id),
            open: false,
            when_open: None,
        }
    }

    /// How it looks while its popup is open.
    pub fn when_open(mut self, f: impl Fn(Stateful<Div>) -> Stateful<Div> + 'static) -> Self {
        self.when_open = Some(Rc::new(f));
        self
    }
}

impl Styled for Opener {
    fn style(&mut self) -> &mut StyleRefinement {
        self.base.style()
    }
}

impl InteractiveElement for Opener {
    fn interactivity(&mut self) -> &mut Interactivity {
        self.base.interactivity()
    }
}

impl StatefulInteractiveElement for Opener {}

impl ParentElement for Opener {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.base.extend(elements)
    }
}

impl Selectable for Opener {
    fn selected(mut self, selected: bool) -> Self {
        self.open = selected;
        self
    }

    fn is_selected(&self) -> bool {
        self.open
    }
}

impl gpui_kit::component::menu::DropdownMenu for Opener {}

impl RenderOnce for Opener {
    fn render(self, _: &mut Window, _: &mut Gpui) -> impl IntoElement {
        match (self.open, self.when_open) {
            (true, Some(f)) => f(self.base),
            _ => self.base,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gains_are_written_with_their_sign() {
        assert_eq!(db_text(0.0), "0.0");
        assert_eq!(db_text(0.04), "0.0");
        assert_eq!(db_text(3.0), "+3.0");
        // A minus sign, not a hyphen.
        assert_eq!(db_text(-6.0), "−6.0");
        assert_eq!(db_text(-12.34), "−12.3");
        assert_eq!(db_text(GAIN_MIN_DB), "−∞");
        assert_eq!(db_text(-200.0), "−∞");
    }

    #[test]
    fn a_dragged_gain_lands_on_tenths_and_catches_on_unity() {
        assert_eq!(snap_db(3.1234), 3.1);
        assert_eq!(snap_db(-17.96), -18.0);
        // As good as unity is unity: it is where a gain is most often left.
        assert_eq!(snap_db(0.2), 0.0);
        assert_eq!(snap_db(-0.2), 0.0);
        assert_eq!(snap_db(0.3), 0.3);
        // Never past either end, and nonsense is silence.
        assert_eq!(snap_db(99.0), GAIN_MAX_DB);
        assert_eq!(snap_db(-99.0), GAIN_MIN_DB);
        assert_eq!(snap_db(f32::NAN), GAIN_MIN_DB);
    }

    #[test]
    fn steps_move_a_gain_by_a_decibel_or_a_tenth() {
        assert_eq!(nudge_db(0.0, 1.0), 1.0);
        assert_eq!(nudge_db(0.0, -1.0), -1.0);
        assert!((nudge_db(-6.0, 0.1) - -5.9).abs() < 1e-5);
        // Steps do not catch on unity the way a drag does.
        assert!((nudge_db(0.0, 0.1) - 0.1).abs() < 1e-5);
        // Never past the top.
        assert_eq!(nudge_db(GAIN_MAX_DB, 1.0), GAIN_MAX_DB);
        // The bottom is silence, and one step up from it is audible again.
        assert_eq!(nudge_db(GAIN_MIN_DB + 0.5, -1.0), GAIN_MIN_DB);
        assert_eq!(nudge_db(-200.0, 1.0), GAIN_MIN_DB + 1.0);
    }

    #[test]
    fn every_chain_width_fits_its_bars_in_the_meter() {
        for channels in [1, 2, 4, 6, 8] {
            let (bar, gap) = bar_layout(channels, METER_HEIGHT);
            let used = channels as f32 * bar + (channels - 1) as f32 * gap;
            assert!(used <= METER_HEIGHT + 1e-3, "{channels} channels: {used}");
            assert!(bar >= 1.0, "{channels} channels: bars of {bar}");
        }
        // Two bars are as thick as the meter allows; one is not a slab.
        assert_eq!(bar_layout(2, METER_HEIGHT), (4.0, 2.0));
        assert_eq!(bar_layout(1, METER_HEIGHT).0, 4.0);
    }

    #[test]
    fn the_meter_scale_runs_from_the_floor_to_above_full_scale() {
        assert_eq!(db_fraction(METER_FLOOR_DB), 0.0);
        assert_eq!(db_fraction(METER_TOP_DB), 1.0);
        assert!(db_fraction(0.0) > db_fraction(-12.0));
        assert_eq!(level_fraction(0.0), 0.0);
    }

    #[test]
    fn the_whole_range_of_a_gain_is_a_comfortable_drag() {
        // Far enough that a decibel is several pixels near unity, short
        // enough to cross in one movement of the hand.
        let per_db_near_unity = GAIN_TRAVEL * (gain_db_to_position(1.0) - 0.5);
        assert!(per_db_near_unity >= 4.0, "{per_db_near_unity} px per dB");
    }

    #[test]
    fn a_drag_adds_up_its_movements_and_shift_makes_it_finer() {
        // The whole travel, from silence to the top, in one sweep.
        assert_eq!(drag_position(0.0, GAIN_TRAVEL, false), 1.0);
        // Never past either end.
        assert_eq!(drag_position(0.9, 500.0, false), 1.0);
        assert_eq!(drag_position(0.1, -500.0, false), 0.0);
        // Many small movements add up to one big one: nothing is rounded
        // away on the way.
        let mut raw = 0.5;
        for _ in 0..32 {
            raw = drag_position(raw, 1.0, false);
        }
        assert!((raw - drag_position(0.5, 32.0, false)).abs() < 1e-5);
        // With Shift, five times finer.
        let coarse = drag_position(0.5, 10.0, false) - 0.5;
        let fine = drag_position(0.5, 10.0, true) - 0.5;
        assert!((fine * 5.0 - coarse).abs() < 1e-5);
    }

    #[test]
    fn the_keyboard_steps_a_gain_while_its_figure_has_it() {
        assert_eq!(key_gain("up", false, 0.0), Some(1.0));
        assert_eq!(key_gain("right", false, 0.0), Some(1.0));
        assert_eq!(key_gain("down", false, 0.0), Some(-1.0));
        assert_eq!(key_gain("left", false, -3.0), Some(-4.0));
        let tenth = key_gain("up", true, -6.0).unwrap();
        assert!((tenth - -5.9).abs() < 1e-5);
        assert_eq!(key_gain("home", false, -12.0), Some(0.0));
        assert_eq!(key_gain("a", false, 0.0), None);
    }

    #[test]
    fn the_fine_panel_steps_both_ways_and_returns_to_unity() {
        let steps = fine_steps(-6.0);
        let labels: Vec<&str> = steps.iter().map(|(l, _)| *l).collect();
        assert_eq!(labels, ["−1", "−0.1", "0 dB", "+0.1", "+1"]);
        assert_eq!(steps[0].1, -7.0);
        assert!((steps[1].1 - -6.1).abs() < 1e-5);
        assert_eq!(steps[2].1, 0.0);
        assert!((steps[3].1 - -5.9).abs() < 1e-5);
        assert_eq!(steps[4].1, -5.0);
    }

    #[test]
    fn a_power_button_says_its_state_in_colour_and_ghosts_when_out_of_reach() {
        assert_eq!(Power::On.color(true), theme::SIGNAL);
        assert_eq!(Power::Fault.color(true), theme::ALERT);
        assert_eq!(Power::Bypassed.color(true), theme::INK_QUIET);
        // The chain's bypass overrides it: a ghost, whatever its own state.
        assert_eq!(Power::On.color(false), theme::INK_GHOST);
    }
}
