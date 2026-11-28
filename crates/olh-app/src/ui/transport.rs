//! The Tempo and transport window: the time signature, following a MIDI
//! beat clock, and how tap tempo averages.
//!
//! Also the controls the setup windows (MIDI routing, Controllers, OSC and
//! this one) share: steppers whose figure can be dragged sideways or typed
//! into, a percentage slider, and a text field whose changes can ask for
//! actions.

use std::cell::Cell;
use std::collections::BTreeMap;
use std::ops::RangeInclusive;
use std::rc::Rc;

use olh_core::transport::{MidiClockSettings, TapSettings, TimeSignature};

use super::kit::{self, Led, Pill, Tone};
use super::{theme, Action, UiState};

use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::Sizable;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    canvas, div, px, AnyElement, AppContext, Bounds, Div, ElementId, Entity, Focusable,
    InteractiveElement, IntoElement, KeyDownEvent, MouseButton, ParentElement, Pixels,
    SharedString, Stateful, StatefulInteractiveElement, Styled, Subscription,
};

use crate::ui::act::{Act, Frame};

pub struct TransportInfo<'a> {
    pub clock: &'a MidiClockSettings,
    /// A clock is arriving from the source now.
    pub arriving: bool,
    pub tap: TapSettings,
    pub time_signature: TimeSignature,
    pub playing: bool,
    pub position: String,
    pub tempo: f64,
    /// The MIDI inputs there are.
    pub inputs: &'a [String],
    /// The names of their own MIDI devices have been given.
    pub labels: &'a BTreeMap<String, String>,
}

/// The denominators a time signature may have.
pub const DENOMINATORS: [u16; 6] = [1, 2, 4, 8, 16, 32];

/// Time signatures offered first.
pub const COMMON_SIGNATURES: [(u16, u16); 8] = [
    (4, 4),
    (3, 4),
    (2, 4),
    (6, 8),
    (5, 4),
    (7, 8),
    (12, 8),
    (9, 8),
];

/// Following a MIDI clock, as both the Tempo and transport window and the
/// position in the top bar show it.
pub struct ClockInfo<'a> {
    pub clock: &'a MidiClockSettings,
    /// A clock is arriving from the source now.
    pub arriving: bool,
    pub tempo: f64,
    /// The MIDI inputs there are.
    pub inputs: &'a [String],
    /// The names of their own MIDI devices have been given.
    pub labels: &'a BTreeMap<String, String>,
}

/// The transport window, when open.
pub fn transport_window(
    info: &TransportInfo<'_>,
    state: &mut UiState,
    f: &mut Frame,
) -> Option<(usize, AnyElement)> {
    if !state.show_transport {
        return None;
    }
    let content = kit::column()
        .w_full()
        .gap(px(theme::TOUCH_GAP))
        .child(kit::hint(
            "Plugins are told the tempo, the time signature, where the transport is and \
             whether it plays: arpeggiators, drum machines and loopers start and stop with \
             it. Space plays and stops it when no field is being typed in.",
        ))
        .child(transport_row(info, f))
        .child(kit::section(
            "Time signature",
            kit::column()
                .gap(px(6.0))
                .child(signature_editor(
                    "transport-signature",
                    info.time_signature,
                    &f.act,
                ))
                .child(kit::hint(
                    "Saved with the session; snapshots with the tempo, and tempo cues, can \
                     change it.",
                )),
        ))
        .child(kit::section("MIDI clock", clock_settings(info, f)))
        .child(kit::section("Tap tempo", tap_settings(info.tap, f)));
    Some(
        kit::Panel::new("transport", "Tempo and transport")
            .width(532.0)
            .at(380.0, 90.0)
            .show(
                state,
                f.window,
                &f.act,
                |state| state.show_transport = false,
                content,
            ),
    )
}

fn transport_row(info: &TransportInfo<'_>, f: &Frame) -> Div {
    let (word, kind) = if info.playing {
        ("Stop", kit::Kind::Signal)
    } else {
        ("Play", kit::Kind::Glass)
    };
    kit::row()
        .gap(px(theme::TOUCH_GAP))
        .child(
            Pill::new("transport-play", word)
                .kind(kind)
                .min_width(84.0)
                .tooltip("Start or stop the transport (Space)")
                .on_click(f.click(|| Action::TogglePlay)),
        )
        .child(
            Pill::new("transport-zero", "To zero")
                .tooltip("Put the transport back at the start")
                .on_click(f.click(|| Action::ReturnToZero)),
        )
        .child(div().w(px(theme::GAP)))
        .child(kit::figure(info.position.clone()))
        .child(kit::hint(format!(
            "{} · {:.1} bpm",
            info.time_signature, info.tempo
        )))
}

fn tap_settings(tap: TapSettings, f: &mut Frame) -> Div {
    kit::column()
        .gap(px(4.0))
        .child(
            kit::row()
                .gap(px(theme::TOUCH_GAP))
                .child(kit::body("Average the last"))
                .child(typed_stepper(
                    f,
                    "tap-average",
                    tap.average as i32,
                    2..=16,
                    "the taps averaged",
                    |n| n.to_string(),
                    |t| t.parse().ok(),
                    move |_, actions, average| {
                        actions.push(Action::SetTapSettings(TapSettings {
                            average: average as u8,
                            ..tap
                        }))
                    },
                ))
                .child(kit::body("taps")),
        )
        .child(
            kit::check(
                "tap-wait",
                tap.wait,
                "Change the tempo only once all have come",
                &f.act,
                move |_, actions, wait| {
                    actions.push(Action::SetTapSettings(TapSettings { wait, ..tap }))
                },
            )
            .tooltip(kit::tooltip_text(
                "Otherwise the tempo follows from the second tap on. Three seconds without a \
                 tap starts afresh.",
            )),
        )
}

/// The time signature: beats in a bar, and the note that is a beat.
/// `id` keeps two editors on screen apart.
///
/// The numerator stepped, the denominator chosen, and the common ones a
/// press away.
pub fn signature_editor(id: &str, signature: TimeSignature, act: &Act) -> AnyElement {
    let numerator = stepper(
        format!("{id}-num"),
        signature.num as i32,
        1..=32,
        "beats in a bar",
        |n| n.to_string(),
        act,
        move |_, actions, num| {
            actions.push(Action::SetTimeSignature(TimeSignature {
                num: num as u16,
                ..signature
            }))
        },
    );
    // Chips, not a list: a fingertip each, and nothing to drop down inside
    // the header's popup.
    let den_id: SharedString = format!("{id}-den").into();
    let denominators = DENOMINATORS.iter().enumerate().map(|(index, &den)| {
        let text = den.to_string();
        kit::toggle_chip((den_id.clone(), index), den == signature.den, text.clone())
            .tooltip(kit::tooltip_text(format!("{text} to a beat")))
            .on_click(
                act.click(move || Action::SetTimeSignature(TimeSignature { den, ..signature })),
            )
    });
    let common_id: SharedString = format!("{id}-common").into();
    let common = COMMON_SIGNATURES
        .iter()
        .enumerate()
        .map(|(index, &(num, den))| {
            let candidate = TimeSignature { num, den };
            let text = candidate.to_string();
            kit::toggle_chip(
                (common_id.clone(), index),
                candidate == signature,
                text.clone(),
            )
            .tooltip(kit::tooltip_text(format!("Time signature {text}")))
            .on_click(act.click(move || Action::SetTimeSignature(candidate)))
        });
    kit::column()
        .gap(px(6.0))
        .child(
            kit::row()
                .flex_wrap()
                .gap(px(4.0))
                .child(numerator)
                .child(kit::body("over").px(px(4.0)))
                .children(denominators),
        )
        .child(kit::row().flex_wrap().gap(px(4.0)).children(common))
        .into_any_element()
}

/// `Keys · USB MIDI`: an input as the clock's list shows it, with the
/// name it was given first.
fn input_text(labels: &BTreeMap<String, String>, port: &str) -> String {
    match labels.get(port).filter(|l| !l.is_empty() && *l != port) {
        Some(label) => format!("{label} · {port}"),
        None => port.to_string(),
    }
}

/// Where the MIDI clock comes from and whether it is followed: the
/// "Follow a MIDI clock" check, the input it comes from, and what arrives.
/// Shown in the transport window and in the header's clock popup.
pub fn clock_source(info: &ClockInfo<'_>, f: &mut Frame) -> AnyElement {
    let clock = info.clock;
    let sync = {
        let clock = clock.clone();
        kit::check(
            "clock-sync",
            clock.sync,
            "Follow a MIDI clock",
            &f.act,
            move |_, actions, sync| {
                actions.push(Action::SetMidiClock(MidiClockSettings {
                    sync,
                    ..clock.clone()
                }))
            },
        )
        .tooltip(kit::tooltip_text(
            "The tempo follows the clock's ticks; its start, stop and song position move the \
             transport. MIDI learn and OSC can switch this too.",
        ))
    };

    // Every input, by the name it was given: the one chosen is the only one
    // the clock is taken from.
    let mut choices: Vec<(bool, String, Option<String>)> =
        vec![(clock.source.is_none(), "Any input".to_string(), None)];
    for port in info.inputs {
        choices.push((
            clock.source.as_deref() == Some(port.as_str()),
            input_text(info.labels, port),
            Some(port.clone()),
        ));
    }
    if let Some(missing) = clock.source.as_ref().filter(|s| !info.inputs.contains(s)) {
        let label = info
            .labels
            .get(missing)
            .map_or(missing.as_str(), String::as_str);
        choices.push((
            true,
            format!("{label} (not connected)"),
            Some(missing.clone()),
        ));
    }
    let rows = choices
        .into_iter()
        .enumerate()
        .map(|(index, (chosen, text, source))| {
            let clock = clock.clone();
            kit::row_frame(chosen, false)
                .id(("clock-source", index))
                .w_full()
                .min_w(px(240.0))
                .child(kit::line(text).text_color(if chosen {
                    theme::INK
                } else {
                    theme::INK_BODY
                }))
                .when(!chosen, |row| {
                    row.cursor_pointer().on_click(f.click(move || {
                        Action::SetMidiClock(MidiClockSettings {
                            source: source.clone(),
                            ..clock.clone()
                        })
                    }))
                })
        });

    let arriving = info.arriving;
    kit::column()
        .w_full()
        .gap(px(4.0))
        .child(sync)
        .child(kit::caption("From").pt(px(4.0)))
        .child(kit::column().gap(px(4.0)).children(rows))
        .when(info.inputs.is_empty(), |this| {
            this.child(kit::hint("No MIDI inputs are connected."))
        })
        .when(clock.sync, |this| {
            this.child(
                kit::notice(
                    if arriving {
                        Tone::Neutral
                    } else {
                        Tone::Caution
                    },
                    kit::text_row()
                        .child(kit::led(if arriving { Led::On } else { Led::Caution }))
                        .child(kit::body(if arriving {
                            format!("A clock is arriving: {:.2} bpm.", info.tempo)
                        } else {
                            "No clock is arriving. The tempo stays as it is until one does."
                                .to_string()
                        })),
                )
                .mt(px(4.0)),
            )
            .when(!clock.ignore_transport, |this| {
                this.child(kit::hint(
                    "MIDI's song position reaches bar 1024 (in 4/4) at most: started further \
                     on, a sequencer's position arrives as bar 1, with the beat and the bar \
                     still in time. Played through bar 1024, the count goes on.",
                ))
            })
        })
        .into_any_element()
}

fn clock_settings(info: &TransportInfo<'_>, f: &mut Frame) -> Div {
    let clock = info.clock;
    let source = clock_source(
        &ClockInfo {
            clock,
            arriving: info.arriving,
            tempo: info.tempo,
            inputs: info.inputs,
            labels: info.labels,
        },
        f,
    );
    let offset = {
        let clock = clock.clone();
        typed_stepper(
            f,
            "clock-offset",
            clock.offset_ms.round() as i32,
            -200..=200,
            "the clock offset",
            |n| format!("{n} ms"),
            |t| t.trim_end_matches("ms").trim().parse().ok(),
            move |_, actions, offset| {
                actions.push(Action::SetMidiClock(MidiClockSettings {
                    offset_ms: offset as f64,
                    ..clock.clone()
                }))
            },
        )
    };
    let averaging = {
        let clock = clock.clone();
        typed_stepper(
            f,
            "clock-averaging",
            clock.averaging as i32,
            6..=96,
            "the ticks averaged",
            |n| n.to_string(),
            |t| t.parse().ok(),
            move |_, actions, averaging| {
                actions.push(Action::SetMidiClock(MidiClockSettings {
                    averaging: averaging as u32,
                    ..clock.clone()
                }))
            },
        )
    };
    let tempo_only = {
        let clock = clock.clone();
        kit::check(
            "clock-tempo-only",
            clock.ignore_transport,
            "Tempo only",
            &f.act,
            move |_, actions, ignore| {
                actions.push(Action::SetMidiClock(MidiClockSettings {
                    ignore_transport: ignore,
                    ..clock.clone()
                }))
            },
        )
        .tooltip(kit::tooltip_text(
            "Ignore the clock's start, stop and song position",
        ))
    };
    kit::column()
        .gap(px(theme::TOUCH_GAP))
        .child(source)
        .child(
            kit::row()
                .gap(px(theme::TOUCH_GAP))
                .child(div().w(px(96.0)).child(kit::body("Offset")))
                .child(offset),
        )
        .child(
            kit::row()
                .gap(px(theme::TOUCH_GAP))
                .child(div().w(px(96.0)).child(kit::body("Average over")))
                .child(averaging)
                .child(kit::body("ticks")),
        )
        .child(kit::hint(
            "The offset tells plugins the transport is that much ahead of the clock (behind \
             if negative), making up for the time it takes to arrive. 24 ticks are a beat: \
             more are steadier, fewer follow a change sooner.",
        ))
        .child(tempo_only)
}

// --- controls the setup windows share -------------------------------------------

/// What a stepper does with the value it is set to.
pub(crate) type StepFn = Rc<dyn Fn(&mut UiState, &mut Vec<Action>, i32)>;

/// How what is typed into a stepper's figure reads as a value.
type ParseFn = Rc<dyn Fn(&str) -> Option<i32>>;

/// Figures per pixel when a stepper's figure is dragged sideways.
const DRAG_SPEED: f32 = 0.25;

/// Width of a stepper's figure: room for `C♯-2`, `−48` or `65535`.
const FIGURE_WIDTH: f32 = 60.0;

/// The value a figure dragged `dx` pixels sideways from `from` comes to.
pub(crate) fn dragged(from: i32, dx: f32, range: &RangeInclusive<i32>) -> i32 {
    let moved = i64::from(from) + (dx * DRAG_SPEED).round() as i64;
    moved.clamp(i64::from(*range.start()), i64::from(*range.end())) as i32
}

/// What was typed into a stepper's figure, as the value it sets: within
/// its range, or nothing when it cannot be read.
pub(crate) fn typed_value(
    typed: &str,
    parse: &dyn Fn(&str) -> Option<i32>,
    range: &RangeInclusive<i32>,
) -> Option<i32> {
    parse(typed.trim()).map(|v| v.clamp(*range.start(), *range.end()))
}

/// `the lowest key` → `The lowest key`.
fn capitalized(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

/// A stepper's figure being dragged sideways.
struct Stepping {
    id: SharedString,
    from: i32,
    /// Where the pointer was when the drag began.
    origin: Rc<Cell<Option<Pixels>>>,
    /// The value asked for last, so the same is not asked twice.
    last: Rc<Cell<i32>>,
}

/// The figure between a stepper's buttons: dragged sideways, it changes
/// the value.
fn drag_figure(
    id: &SharedString,
    value: i32,
    range: &RangeInclusive<i32>,
    shown: String,
    tooltip: String,
    act: &Act,
    step: &StepFn,
) -> Stateful<Div> {
    let drag_id = id.clone();
    let range = range.clone();
    let act = act.clone();
    let step = step.clone();
    div()
        .id(ElementId::Name(format!("{id}-figure").into()))
        .h_full()
        .min_w(px(FIGURE_WIDTH))
        .px(px(4.0))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(theme::RADIUS_ROW))
        .cursor_ew_resize()
        .hover(|s| s.bg(theme::ROW_HOVER))
        .child(kit::figure(shown))
        .tooltip(kit::tooltip_text(tooltip))
        .on_drag(
            Stepping {
                id: id.clone(),
                from: value,
                origin: Rc::new(Cell::new(None)),
                last: Rc::new(Cell::new(value)),
            },
            |drag: &Stepping, _offset, window, cx| {
                drag.origin.set(Some(window.mouse_position().x));
                cx.new(|_| kit::NoGhost)
            },
        )
        .on_drag_move::<Stepping>(move |event, _window, cx| {
            let drag = event.drag(cx);
            if drag.id != drag_id {
                return;
            }
            let Some(origin) = drag.origin.get() else {
                return;
            };
            let to = dragged(
                drag.from,
                f32::from(event.event.position.x - origin),
                &range,
            );
            if to == drag.last.get() {
                return;
            }
            drag.last.set(to);
            let step = step.clone();
            act.update(cx, move |state, actions| step(state, actions, to));
        })
}

/// A stepper's frame: − and + a fingertip each, `figure` between them.
fn stepper_frame(
    id: &SharedString,
    value: i32,
    range: &RangeInclusive<i32>,
    spoken: &str,
    act: &Act,
    step: &StepFn,
    figure: impl IntoElement,
) -> Div {
    let button = |index: usize, glyph: kit::Glyph, name: String, to: i32| {
        let step = step.clone();
        let act = act.clone();
        kit::IconButton::new((id.clone(), index), glyph, name)
            .enabled(to != value && range.contains(&to))
            .on_click(move |_, _, cx| {
                let step = step.clone();
                act.update(cx, move |state, actions| step(state, actions, to))
            })
    };
    kit::row()
        .flex_none()
        .h(px(theme::TOUCH))
        .rounded_full()
        .bg(theme::ROW)
        .child(button(
            0,
            kit::Glyph::Minus,
            format!("Lower {spoken}"),
            value.saturating_sub(1),
        ))
        .child(figure)
        .child(button(
            1,
            kit::Glyph::Plus,
            format!("Raise {spoken}"),
            value.saturating_add(1),
        ))
}

/// A whole number stepped with − and +, each a fingertip, the figure
/// between them; the figure dragged sideways changes it too. `spoken` names
/// it in the tooltips ("the lowest key"); `step` runs with the new value,
/// kept within `range`.
pub(crate) fn stepper(
    id: impl Into<SharedString>,
    value: i32,
    range: RangeInclusive<i32>,
    spoken: &str,
    text: impl Fn(i32) -> String,
    act: &Act,
    step: impl Fn(&mut UiState, &mut Vec<Action>, i32) + 'static,
) -> Div {
    let id: SharedString = id.into();
    let step: StepFn = Rc::new(step);
    let figure = drag_figure(
        &id,
        value,
        &range,
        text(value),
        format!("{}: drag sideways", capitalized(spoken)),
        act,
        &step,
    );
    stepper_frame(&id, value, &range, spoken, act, &step, figure)
}

/// A figure of a stepper being typed into.
struct Typing {
    input: Entity<InputState>,
    /// The field shows instead of the figure.
    editing: bool,
    /// Give the field the keyboard when it is next drawn.
    focus: bool,
    range: RangeInclusive<i32>,
    parse: ParseFn,
    step: StepFn,
    act: Act,
    _subscription: Subscription,
}

impl Typing {
    /// Stop typing; with `commit`, set what was typed if it can be read.
    fn finish(&mut self, commit: bool, cx: &mut gpui_kit::App) {
        if !self.editing {
            return;
        }
        self.editing = false;
        let typed = self.input.read(cx).value().to_string();
        let value = typed_value(&typed, self.parse.as_ref(), &self.range).filter(|_| commit);
        let step = self.step.clone();
        self.act.update(cx, move |state, actions| {
            if let Some(value) = value {
                step(state, actions, value)
            }
        });
    }
}

/// A stepper whose figure can also be typed into: clicked, it becomes a
/// field; Return or leaving it sets what was typed, Escape forgets it.
/// `parse` reads what is typed (trimmed) as a value.
#[allow(clippy::too_many_arguments)]
pub(crate) fn typed_stepper(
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
    let step: StepFn = Rc::new(step);
    let shown = text(value);
    let act = f.act.clone();
    let typing = {
        let act = act.clone();
        let step = step.clone();
        let range = range.clone();
        f.window.use_keyed_state(
            ElementId::Name(format!("{id}-typing").into()),
            f.cx,
            move |window, cx| {
                let input = cx.new(|cx| InputState::new(window, cx));
                let subscription = cx.subscribe_in(
                    &input,
                    window,
                    |typing: &mut Typing, _input, event: &InputEvent, window, cx| match event {
                        InputEvent::PressEnter { .. } => {
                            typing.finish(true, cx);
                            window.blur(cx);
                        }
                        InputEvent::Blur => typing.finish(true, cx),
                        _ => {}
                    },
                );
                Typing {
                    input,
                    editing: false,
                    focus: false,
                    range,
                    parse: Rc::new(|_| None),
                    step,
                    act,
                    _subscription: subscription,
                }
            },
        )
    };
    let parse: ParseFn = Rc::new(parse);
    let (editing, focus) = typing.update(f.cx, |t, _| {
        t.parse = parse;
        t.step = step.clone();
        t.range = range.clone();
        let focus = std::mem::take(&mut t.focus);
        (t.editing, focus)
    });
    let figure = if editing {
        let input = typing.read(f.cx).input.clone();
        f.text_field(&input);
        if focus {
            let window = &mut *f.window;
            input.update(f.cx, |i, cx| {
                i.set_value(shown.clone(), window, cx);
                i.focus(window, cx);
                i.select_all(window, cx);
            });
        }
        let escape_typing = typing.clone();
        let escape_act = act.clone();
        let out_typing = typing.clone();
        div()
            .id(ElementId::Name(format!("{id}-field").into()))
            .w(px(FIGURE_WIDTH))
            .capture_key_down(move |event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" {
                    escape_typing.update(cx, |t, _| t.editing = false);
                    window.blur(cx);
                    escape_act.state(cx, |_| {});
                    cx.stop_propagation();
                }
            })
            // A press anywhere else is done with typing, as leaving the
            // field is.
            .on_mouse_down_out(move |_, window, cx| {
                out_typing.update(cx, |t, cx| t.finish(true, cx));
                window.blur(cx);
            })
            .child(Input::new(&input).small())
            .into_any_element()
    } else {
        let click_typing = typing.clone();
        let click_act = act.clone();
        drag_figure(
            &id,
            value,
            &range,
            shown,
            format!("{}: drag sideways, or click and type", capitalized(spoken)),
            &act,
            &step,
        )
        .on_click(move |_, _, cx| {
            click_typing.update(cx, |t, _| {
                t.editing = true;
                t.focus = true;
            });
            click_act.state(cx, |_| {});
        })
        .into_any_element()
    };
    stepper_frame(&id, value, &range, spoken, &act, &step, figure)
}

/// What a percentage slider does with the value it is set to, 0 to 1.
pub(crate) type SlideFn = Rc<dyn Fn(&mut UiState, &mut Vec<Action>, f32)>;

/// Width of a percentage slider's track.
const SLIDER_WIDTH: f32 = 88.0;

/// Room at each end of a slider's track for half its knob.
const SLIDER_INSET: f32 = 8.0;

/// Where along a track of `width` pixels, `x` pixels from its left edge,
/// is: 0 to 1 in whole percent.
pub(crate) fn slider_fraction(x: f32, width: f32) -> f32 {
    let travel = (width - 2.0 * SLIDER_INSET).max(1.0);
    let fraction = ((x - SLIDER_INSET) / travel).clamp(0.0, 1.0);
    (fraction * 100.0).round() / 100.0
}

/// A percentage slider being dragged.
struct Sliding {
    id: SharedString,
    /// The value asked for last, so the same is not asked twice.
    last: Rc<Cell<f32>>,
}

/// A value from 0 to 1 as a slider along a track, and its figure in
/// percent. Pressed, the knob jumps to the pointer; dragged, it follows.
pub(crate) fn percent_slider(
    id: impl Into<SharedString>,
    value: f32,
    act: &Act,
    set: &SlideFn,
) -> Div {
    let id: SharedString = id.into();
    let fraction = if value.is_finite() {
        value.clamp(0.0, 1.0)
    } else {
        0.0
    };
    let bounds: Rc<Cell<Option<Bounds<Pixels>>>> = Rc::new(Cell::new(None));
    let press = {
        let bounds = bounds.clone();
        let act = act.clone();
        let set = set.clone();
        move |event: &gpui_kit::MouseDownEvent, _: &mut gpui_kit::Window, cx: &mut gpui_kit::App| {
            let Some(b) = bounds.get() else {
                return;
            };
            let to = slider_fraction(
                f32::from(event.position.x - b.origin.x),
                f32::from(b.size.width),
            );
            let set = set.clone();
            act.update(cx, move |state, actions| set(state, actions, to));
        }
    };
    let drag_move = {
        let id = id.clone();
        let act = act.clone();
        let set = set.clone();
        move |event: &gpui_kit::DragMoveEvent<Sliding>,
              _: &mut gpui_kit::Window,
              cx: &mut gpui_kit::App| {
            let drag = event.drag(cx);
            if drag.id != id {
                return;
            }
            let to = slider_fraction(
                f32::from(event.event.position.x - event.bounds.origin.x),
                f32::from(event.bounds.size.width),
            );
            if to == drag.last.get() {
                return;
            }
            drag.last.set(to);
            let set = set.clone();
            act.update(cx, move |state, actions| set(state, actions, to));
        }
    };
    let travel = SLIDER_WIDTH - 2.0 * SLIDER_INSET;
    let track = div()
        .id(id.clone())
        .relative()
        .flex_none()
        .w(px(SLIDER_WIDTH))
        .h(px(theme::TOUCH))
        .cursor_pointer()
        .child(
            canvas(move |b, _, _| bounds.set(Some(b)), |_, _, _, _| {})
                .absolute()
                .size_full(),
        )
        .child(
            div()
                .absolute()
                .left(px(SLIDER_INSET))
                .top(px(theme::TOUCH / 2.0 - 2.0))
                .w(px(travel))
                .h(px(4.0))
                .rounded(px(2.0))
                .bg(theme::WELL)
                .child(
                    div()
                        .h_full()
                        .rounded(px(2.0))
                        .bg(theme::INK_QUIET)
                        .w(px(travel * fraction)),
                ),
        )
        .child(
            div()
                .absolute()
                .left(px(SLIDER_INSET + travel * fraction - 8.0))
                .top(px(theme::TOUCH / 2.0 - 8.0))
                .size(px(16.0))
                .rounded_full()
                .bg(theme::INK),
        )
        .on_mouse_down(MouseButton::Left, press)
        .on_drag(
            Sliding {
                id,
                last: Rc::new(Cell::new(fraction)),
            },
            |_, _, _, cx| cx.new(|_| kit::NoGhost),
        )
        .on_drag_move::<Sliding>(drag_move);
    kit::row()
        .flex_none()
        .gap(px(4.0))
        .child(track)
        .child(div().min_w(px(44.0)).child(kit::figure(format!(
            "{} %",
            (fraction * 100.0).round() as i32
        ))))
}

/// What a field does with what is typed into it.
pub(crate) type TypedFn = Rc<dyn Fn(&mut UiState, &mut Vec<Action>, String)>;

/// A text field bound to a piece of the interface's state, like
/// [`kit::text_field`], whose changes, Return and leaving can also ask for
/// actions.
pub(crate) struct LiveField {
    bound: Entity<LiveBound>,
}

struct LiveBound {
    input: Entity<InputState>,
    act: Act,
    on_change: TypedFn,
    on_enter: Option<TypedFn>,
    on_blur: Option<TypedFn>,
    /// The field was given the keyboard since it was last left.
    focused: bool,
    _subscription: Subscription,
}

/// A single-line text field showing `value`. `on_change` gets each change
/// as it is typed.
pub(crate) fn live_field(
    f: &mut Frame,
    id: impl Into<ElementId>,
    value: &str,
    placeholder: &str,
    on_change: impl Fn(&mut UiState, &mut Vec<Action>, String) + 'static,
) -> LiveField {
    let act = f.act.clone();
    let placeholder: SharedString = placeholder.to_string().into();
    let initial: SharedString = value.to_string().into();
    let bound = f.window.use_keyed_state(id, f.cx, move |window, cx| {
        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(placeholder)
                .default_value(initial)
        });
        let subscription = cx.subscribe_in(
            &input,
            window,
            |bound: &mut LiveBound, input, event: &InputEvent, window, cx| {
                let typed = input.read(cx).value().to_string();
                let handler = match event {
                    InputEvent::Change => Some(bound.on_change.clone()),
                    InputEvent::PressEnter { .. } => bound.on_enter.clone(),
                    InputEvent::Blur => {
                        bound.focused = false;
                        bound.on_blur.clone()
                    }
                    InputEvent::Focus => None,
                };
                if let Some(handler) = handler {
                    bound
                        .act
                        .update(cx, move |state, actions| handler(state, actions, typed));
                }
                // Return is done with a line: the field lets go of the
                // keyboard, as leaving it would.
                if matches!(event, InputEvent::PressEnter { .. }) {
                    window.blur(cx);
                }
            },
        );
        LiveBound {
            input,
            act,
            on_change: Rc::new(|_, _, _| {}),
            on_enter: None,
            on_blur: None,
            focused: false,
            _subscription: subscription,
        }
    });
    let on_change: TypedFn = Rc::new(on_change);
    bound.update(f.cx, |b, _| {
        b.on_change = on_change;
        b.on_enter = None;
        b.on_blur = None;
    });
    let input = bound.read(f.cx).input.clone();
    f.text_field(&input);
    if input.read(f.cx).value().as_ref() != value {
        let value = value.to_string();
        let window = &mut *f.window;
        input.update(f.cx, |i, cx| i.set_value(value, window, cx));
    }
    LiveField { bound }
}

impl LiveField {
    /// What Return does in the field, with what is typed.
    pub(crate) fn on_enter(
        self,
        f: &mut Frame,
        handler: impl Fn(&mut UiState, &mut Vec<Action>, String) + 'static,
    ) -> Self {
        let handler: TypedFn = Rc::new(handler);
        self.bound.update(f.cx, |b, _| b.on_enter = Some(handler));
        self
    }

    /// What leaving the field does, with what is typed.
    pub(crate) fn on_blur(
        self,
        f: &mut Frame,
        handler: impl Fn(&mut UiState, &mut Vec<Action>, String) + 'static,
    ) -> Self {
        let handler: TypedFn = Rc::new(handler);
        self.bound.update(f.cx, |b, _| b.on_blur = Some(handler));
        self
    }

    /// Give the field the keyboard when it first shows, with what it holds
    /// chosen, so typing replaces it.
    pub(crate) fn focus_once(self, f: &mut Frame) -> Self {
        let (input, focused) = {
            let b = self.bound.read(f.cx);
            (b.input.clone(), b.focused)
        };
        if !focused {
            self.bound.update(f.cx, |b, _| b.focused = true);
            let window = &mut *f.window;
            input.update(f.cx, |i, cx| {
                i.focus(window, cx);
                i.select_all(window, cx);
            });
        }
        self
    }

    /// The field, to put on screen: as wide as it is made. A press
    /// anywhere else lets go of the keyboard, as leaving the field does.
    pub(crate) fn element(&self, cx: &gpui_kit::App) -> Div {
        let bound = self.bound.clone();
        div()
            .child(Input::new(&self.bound.read(cx).input).w_full())
            .on_mouse_down_out(move |_, window, cx| {
                let (input, on_blur, act) = {
                    let b = bound.read(cx);
                    (b.input.clone(), b.on_blur.clone(), b.act.clone())
                };
                if !input.read(cx).focus_handle(cx).is_focused(window) {
                    return;
                }
                bound.update(cx, |b, _| b.focused = false);
                if let Some(on_blur) = on_blur {
                    let typed = input.read(cx).value().to_string();
                    act.update(cx, move |state, actions| on_blur(state, actions, typed));
                }
                window.blur(cx);
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_dragged_figure_moves_a_step_every_four_pixels_and_stays_in_range() {
        assert_eq!(dragged(10, 0.0, &(0..=127)), 10);
        assert_eq!(dragged(10, 8.0, &(0..=127)), 12);
        assert_eq!(dragged(10, -8.0, &(0..=127)), 8);
        assert_eq!(dragged(10, 4000.0, &(0..=127)), 127);
        assert_eq!(dragged(10, -4000.0, &(1..=127)), 1);
    }

    #[test]
    fn what_is_typed_into_a_figure_is_read_within_its_range() {
        let parse = |t: &str| t.trim_end_matches("ms").trim().parse::<i32>().ok();
        assert_eq!(typed_value(" 12 ms ", &parse, &(-200..=200)), Some(12));
        assert_eq!(typed_value("900", &parse, &(-200..=200)), Some(200));
        assert_eq!(typed_value("-900", &parse, &(-200..=200)), Some(-200));
        assert_eq!(typed_value("fast", &parse, &(-200..=200)), None);
    }

    #[test]
    fn a_slider_reads_whole_percent_along_its_travel() {
        let width = SLIDER_WIDTH;
        assert_eq!(slider_fraction(0.0, width), 0.0);
        assert_eq!(slider_fraction(SLIDER_INSET, width), 0.0);
        assert_eq!(slider_fraction(width - SLIDER_INSET, width), 1.0);
        assert_eq!(slider_fraction(width, width), 1.0);
        assert_eq!(slider_fraction(width / 2.0, width), 0.5);
    }

    #[test]
    fn inputs_read_with_the_names_they_were_given() {
        let mut labels = BTreeMap::new();
        labels.insert("USB MIDI".to_string(), "Keys".to_string());
        labels.insert("Same".to_string(), "Same".to_string());
        assert_eq!(input_text(&labels, "USB MIDI"), "Keys · USB MIDI");
        assert_eq!(input_text(&labels, "Same"), "Same");
        assert_eq!(input_text(&labels, "Other"), "Other");
        assert_eq!(capitalized("the lowest key"), "The lowest key");
    }
}
