//! The CPU timeline: DSP load over time, with the events that explain it.
//!
//! The engine records load on the audio thread (see `olh_core::load`); this
//! panel draws that recording. Each pixel column shows the average load of
//! its stretch of time as a solid bar and the worst single block as a
//! lighter line above it, so short spikes stay visible however far the view
//! is zoomed out.

use std::cell::Cell;
use std::rc::Rc;

use chrono::{Local, TimeZone};
use olh_core::load::BUCKET_SECONDS;
use olh_core::{LoadHistory, LoadMarker, LoadPoint, MarkerKind};

use super::kit::{self, Kind, Led, Pill};
use super::{theme, Action};

use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    canvas, div, point, px, quad, size, transparent_black, AnyElement, App as Gpui, AppContext,
    BorderStyle, Bounds, ContentMask, CursorStyle, Font, FontStyle, FontWeight, HitboxBehavior,
    InteractiveElement, IntoElement, MouseButton, ParentElement, PathBuilder, Pixels, Rgba,
    ShapedLine, SharedString, StatefulInteractiveElement, Styled, TextAlign, TextRun, Window,
};

use crate::ui::act::{Act, Frame};

/// Shortest and longest stretch of time the view can show, in seconds.
const MIN_SPAN: f64 = 10.0;
const MAX_SPAN: f64 = 12.0 * 3600.0;

/// Space reserved for the percent labels and the clock labels.
const LEFT_MARGIN: f32 = 46.0;
const BOTTOM_MARGIN: f32 = 18.0;

/// What part of the recording is on screen.
pub struct TimelineState {
    /// Seconds of history shown.
    pub span: f64,
    /// Right edge of the view in seconds since the UNIX epoch; `None`
    /// follows the present.
    pub end: Option<f64>,
    /// Scale the vertical axis to the visible data instead of 0–100 %.
    pub fit: bool,
    /// Show everything recorded, and keep doing so as the recording grows.
    pub all: bool,
    /// Where the pointer was when the graph was last dragged sideways.
    drag_x: Option<f32>,
    /// Where the plot was drawn last: the graph's handlers read it, and the
    /// next frame folds the recording into as many columns as it is wide.
    plot: Rc<Cell<Option<Bounds<Pixels>>>>,
}

impl Default for TimelineState {
    fn default() -> Self {
        Self {
            span: 300.0,
            end: None,
            fit: false,
            all: false,
            drag_x: None,
            plot: Rc::default(),
        }
    }
}

/// The right edge of the view after the graph was dragged `dx` pixels
/// across a plot `width` wide: `None` once it reaches the present, which is
/// then followed again.
pub fn dragged_end(end: f64, dx: f32, width: f32, span: f64, now: f64) -> Option<f64> {
    if width <= 0.0 {
        return (end < now - 0.5).then_some(end);
    }
    let end = end - f64::from(dx) / f64::from(width) * span;
    (end < now - 0.5).then_some(end)
}

/// The view after scrolling `scroll` pixels with the pointer `fraction` of
/// the way across the plot: `(span, end)`. The moment under the pointer
/// stays where it is; `end` is `None` when the view reaches the present.
pub fn zoomed(end: f64, span: f64, fraction: f64, scroll: f64, now: f64) -> (f64, Option<f64>) {
    let fraction = fraction.clamp(0.0, 1.0);
    let anchor = end - span * (1.0 - fraction);
    let span = (span * (-scroll * 0.006).exp()).clamp(MIN_SPAN, MAX_SPAN);
    let end = anchor + span * (1.0 - fraction);
    (span, (end < now - 0.5).then_some(end))
}

/// `7.5 %` below ten percent, `42 %` above.
pub fn percent(load: f32) -> String {
    let value = load * 100.0;
    if value < 10.0 {
        format!("{value:.1} %")
    } else {
        format!("{value:.0} %")
    }
}

/// Local clock time of a timeline timestamp.
pub fn clock(time: f64, with_seconds: bool) -> String {
    match Local.timestamp_opt(time.floor() as i64, 0).single() {
        Some(local) => local
            .format(if with_seconds { "%H:%M:%S" } else { "%H:%M" })
            .to_string(),
        None => String::new(),
    }
}

/// Seconds the local time zone is ahead of UTC at `time`.
fn utc_offset(time: f64) -> f64 {
    Local
        .timestamp_opt(time.floor() as i64, 0)
        .single()
        .map_or(0.0, |local| local.offset().local_minus_utc() as f64)
}

/// Distance between clock labels for a view of `span` seconds that has room
/// for `max_labels` of them.
pub fn tick_step(span: f64, max_labels: f64) -> f64 {
    const STEPS: [f64; 15] = [
        1.0, 2.0, 5.0, 10.0, 15.0, 30.0, 60.0, 120.0, 300.0, 600.0, 900.0, 1800.0, 3600.0, 7200.0,
        14400.0,
    ];
    let max_labels = max_labels.max(1.0);
    STEPS
        .into_iter()
        .find(|step| span / step <= max_labels)
        .unwrap_or(STEPS[STEPS.len() - 1])
}

/// Left edge of a label `width` wide that wants to be centred on `x` but has
/// to stay between `min` and `max`. Too wide for both: the start stays visible.
pub fn label_left(x: f32, width: f32, min: f32, max: f32) -> f32 {
    (x - width / 2.0).min(max - width).max(min)
}

/// Top of the vertical axis when fitting to data that peaks at `peak`.
pub fn fitted_axis(peak: f32) -> f32 {
    const TOPS: [f32; 11] = [0.01, 0.02, 0.05, 0.1, 0.2, 0.3, 0.5, 0.75, 1.0, 1.5, 2.0];
    let wanted = peak * 1.15;
    TOPS.into_iter()
        .find(|top| *top >= wanted)
        .unwrap_or_else(|| wanted.ceil())
}

/// The visible points folded into pixel columns.
pub struct Columns {
    /// Worst block per column.
    pub peaks: Vec<f32>,
    /// Sum of the averages per column; divide by `counts` for the mean.
    pub sums: Vec<f32>,
    /// Number of points that contributed to each column (0 = no data).
    pub counts: Vec<u32>,
    /// Largest share of audio processed on an efficiency core per column
    /// (0 where none, or where that is not known).
    pub efficiency: Vec<f32>,
    /// Worst block anywhere in view.
    pub visible_peak: f32,
}

/// Fold points into `columns` pixel columns covering `span` seconds from
/// `start`.
///
/// Zoomed out, many points share a column: the peak is their maximum, so a
/// single bad block stays visible at any zoom. Zoomed in, one point covers
/// several columns: it fills all of them, so the graph has no gaps.
pub fn fold<'a>(
    points: impl Iterator<Item = &'a LoadPoint>,
    start: f64,
    span: f64,
    columns: usize,
) -> Columns {
    let mut folded = Columns {
        peaks: vec![0.0; columns],
        sums: vec![0.0; columns],
        counts: vec![0; columns],
        efficiency: vec![0.0; columns],
        visible_peak: 0.0,
    };
    if columns == 0 || span <= 0.0 {
        return folded;
    }
    let scale = columns as f64 / span;
    let column_of =
        |time: f64| (((time - start) * scale).floor() as i64).clamp(0, columns as i64 - 1) as usize;
    for point in points {
        folded.visible_peak = folded.visible_peak.max(point.peak);
        let first = column_of(point.time - BUCKET_SECONDS);
        let last = column_of(point.time);
        for column in first..=last {
            folded.peaks[column] = folded.peaks[column].max(point.peak);
            folded.sums[column] += point.average;
            folded.counts[column] += 1;
            if let Some(share) = point.efficiency {
                folded.efficiency[column] = folded.efficiency[column].max(share);
            }
        }
    }
    folded
}

/// What the efficiency-core figure means.
const EFFICIENCY_HELP: &str = "Audio is processed on performance cores. macOS chooses the \
     core; this is the share of the audio that ran, in part or entirely, on an efficiency \
     core. A peak that lines up with the marks under the graph is worth a look.";

/// How much audio ran on an efficiency core, in words.
pub fn efficiency_text(share: f32) -> String {
    if share <= 0.0 {
        "Performance cores only".to_string()
    } else {
        format!("Efficiency cores {}", percent(share))
    }
}

/// The recording as CSV: one row per measurement, and one per event.
pub fn to_csv<'a>(
    points: impl Iterator<Item = &'a LoadPoint>,
    markers: impl Iterator<Item = &'a LoadMarker>,
) -> String {
    // Tenths of a second are enough for 100 ms buckets, and are written
    // by hand: the formatter only knows 3, 6 or 9 fractional digits.
    let stamp = |time: f64| {
        let seconds = time.floor();
        let tenths = (((time - seconds) * 10.0).floor() as u32).min(9);
        match Local.timestamp_opt(seconds as i64, 0).single() {
            Some(local) => format!("{}.{tenths}", local.format("%Y-%m-%d %H:%M:%S")),
            None => format!("{time:.1}"),
        }
    };
    enum Row<'a> {
        Point(&'a LoadPoint),
        Marker(&'a LoadMarker),
    }
    let mut rows: Vec<(f64, Row<'a>)> = points
        .map(|p| (p.time, Row::Point(p)))
        .chain(markers.map(|m| (m.time, Row::Marker(m))))
        .collect();
    rows.sort_by(|a, b| a.0.total_cmp(&b.0));

    let mut csv =
        String::from("time,average_percent,peak_percent,efficiency_cores_percent,event\n");
    for (time, row) in rows {
        match row {
            Row::Point(point) => csv.push_str(&format!(
                "{},{:.2},{:.2},{},\n",
                stamp(time),
                point.average * 100.0,
                point.peak * 100.0,
                point
                    .efficiency
                    .map_or(String::new(), |e| format!("{:.1}", e * 100.0))
            )),
            Row::Marker(marker) => csv.push_str(&format!(
                "{},,,,\"{}\"\n",
                stamp(time),
                marker.label.replace('"', "\"\"")
            )),
        }
    }
    csv
}

/// Colour of a load: plain while there is headroom, so that the stretches
/// worth looking at are the only coloured thing on the graph.
fn level_color(load: f32) -> Rgba {
    if load >= 1.0 {
        theme::ALERT
    } else if load >= 0.75 {
        theme::CAUTION
    } else {
        theme::INK_SOFT
    }
}

fn marker_color(kind: MarkerKind) -> Rgba {
    match kind {
        MarkerKind::Dropout => theme::ALERT,
        MarkerKind::Snapshot | MarkerKind::Cue => theme::INK,
        MarkerKind::AudioStarted => theme::INK_GHOST,
    }
}

/// The dropout count in the header, and since when it counts.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DropoutCounter {
    pub count: u64,
    /// Seconds since the UNIX epoch.
    pub since: f64,
}

/// Where the view should end to show the latest dropout, a quarter of the
/// way in from the right; `None` (the present) when that is where it is.
pub fn view_end_at(dropout: f64, span: f64, now: f64) -> Option<f64> {
    let end = dropout + span / 4.0;
    (end < now).then_some(end)
}

/// The CPU timeline panel: the stretch of time shown and the figures for
/// it above, the graph below.
pub fn timeline_panel(
    history: &LoadHistory,
    counter: DropoutCounter,
    state: &mut crate::ui::UiState,
    f: &mut Frame,
) -> AnyElement {
    let now = history.now();
    let timeline = &mut state.timeline;
    if timeline.all {
        if let Some((first, _)) = history.span() {
            timeline.span = (now - first).clamp(60.0, MAX_SPAN);
        }
    }
    let end = timeline.end.unwrap_or(now);
    let start = end - timeline.span;
    let summary = history.summary(start, end);

    kit::card()
        .size_full()
        .gap(px(4.0))
        .child(toolbar(timeline, summary, counter, &f.act))
        .child(graph(history, timeline, now, &f.act))
        .into_any_element()
}

/// The stretch of time on screen, Live and Fit, the figures for what is on
/// screen, and Export, Clear and Hide.
fn toolbar(
    timeline: &TimelineState,
    summary: Option<olh_core::LoadSummary>,
    counter: DropoutCounter,
    act: &Act,
) -> gpui_kit::Div {
    // The stretch of time on screen. `None` is "all of it"; a stretch that
    // is none of these (zoomed with the wheel) leaves none chosen.
    let current = if timeline.all {
        Some(None)
    } else {
        [60.0, 300.0, 1800.0, 7200.0]
            .into_iter()
            .find(|preset| *preset == timeline.span)
            .map(Some)
    };
    let range = kit::segmented(
        "timeline-range",
        current,
        &[
            (Some(Some(60.0)), "1 m", ""),
            (Some(Some(300.0)), "5 m", ""),
            (Some(Some(1800.0)), "30 m", ""),
            (Some(Some(7200.0)), "2 h", ""),
            (Some(None), "All", "Everything recorded so far"),
        ],
        act,
        |state, _, picked| match picked {
            Some(Some(seconds)) => {
                state.timeline.span = seconds;
                state.timeline.all = false;
            }
            Some(None) => {
                state.timeline.all = true;
                state.timeline.end = None;
            }
            None => {}
        },
    );

    let live = timeline.end.is_none();
    // Lit while the graph follows the present.
    let live_button = kit::row()
        .flex_none()
        .child(kit::led(if live { Led::On } else { Led::Off }))
        .child(
            Pill::new("timeline-live", "Live")
                .kind(Kind::Ghost)
                .tooltip(if live {
                    "Following the present · drag the graph to look back"
                } else {
                    "Looking back · click to return to the present"
                })
                .on_click(act.click_with(|state, _| state.timeline.end = None)),
        );
    let fit = Pill::new("timeline-fit", if timeline.fit { "Fit: on" } else { "Fit" })
        .kind(Kind::Ghost)
        .tooltip("Scale the vertical axis to what is on screen instead of 0–100 %")
        .on_click(act.click_with(|state, _| state.timeline.fit = !state.timeline.fit));

    let readout = kit::row()
        .flex_1()
        .min_w_0()
        .overflow_hidden()
        .whitespace_nowrap()
        .gap(px(6.0))
        .pl(px(6.0));
    let readout = match summary {
        Some(summary) => readout
            .child(kit::hint(format!("Average {}", percent(summary.average))))
            // The peak is written in ink; a light next to it says when it
            // was too much.
            .when(summary.peak >= 1.0, |this| this.child(kit::led(Led::Alert)))
            .when((0.75..1.0).contains(&summary.peak), |this| {
                this.child(kit::led(Led::Caution))
            })
            .child(
                kit::hint(format!(
                    "Peak {} at {}",
                    percent(summary.peak),
                    clock(summary.peak_time, true)
                ))
                .text_color(theme::INK_SOFT),
            )
            .when(summary.dropouts > 0, |this| {
                this.child(kit::led(Led::Alert)).child(
                    kit::hint(if summary.dropouts == 1 {
                        "1 dropout".to_string()
                    } else {
                        format!("{} dropouts", summary.dropouts)
                    })
                    .text_color(theme::INK),
                )
            })
            .when_some(summary.efficiency, |this, share| {
                this.child(
                    div()
                        .id("timeline-efficiency")
                        .child(kit::hint(efficiency_text(share)))
                        .tooltip(kit::tooltip_text(EFFICIENCY_HELP)),
                )
            }),
        None => readout.child(kit::hint("Nothing recorded in this stretch")),
    };

    kit::row()
        .flex_none()
        .gap(px(4.0))
        .child(kit::caption("CPU timeline").pr(px(4.0)))
        .child(range)
        .child(live_button)
        .child(fit)
        .child(readout)
        .child(
            kit::row()
                .flex_none()
                .gap(px(2.0))
                .child(
                    Pill::new("timeline-export", "Export…")
                        .kind(Kind::Ghost)
                        .tooltip("Save the recording as a CSV file")
                        .on_click(act.click(|| Action::ExportLoadHistory)),
                )
                .child(
                    Pill::new("timeline-reset", "Reset counter")
                        .kind(Kind::Ghost)
                        .enabled(counter.count > 0)
                        .tooltip(format!(
                            "Dropouts in the header: {}, {}. Start again from zero; the graph \
                             keeps its marks.",
                            counter.count,
                            crate::ui::top_bar::dropouts_since(counter.since).to_lowercase()
                        ))
                        .on_click(act.click(|| Action::ResetDropouts)),
                )
                .child(
                    Pill::new("timeline-clear", "Clear history")
                        .kind(Kind::Ghost)
                        .tooltip(
                            "Forget the graph and its marks. The dropout counter in the header \
                             is kept.",
                        )
                        .on_click(act.click(|| Action::ClearLoadHistory)),
                )
                .child(
                    Pill::new("timeline-hide", "Hide")
                        .kind(Kind::Ghost)
                        .tooltip("Hide the timeline; recording continues")
                        .on_click(act.click(|| Action::ToggleTimeline)),
                ),
        )
}

/// What is carried while the graph is dragged sideways to look back.
struct GraphGrab;

/// The graph: drag it to look back, scroll over it to zoom, double-click
/// it to return to the present. A readout follows the pointer.
fn graph(history: &LoadHistory, timeline: &TimelineState, now: f64, act: &Act) -> impl IntoElement {
    let span = timeline.span;
    let end = timeline.end.unwrap_or(now);
    let start = end - span;

    // Fold the visible points into one value pair per pixel column of the
    // plot as it was last drawn. A point describes the bucket that ends at
    // its time; include points whose bucket only begins inside the view.
    let columns = timeline
        .plot
        .get()
        .map_or(0, |plot| plot.size.width.as_f32().ceil().max(0.0) as usize);
    let folded = fold(
        history.range(start, end + BUCKET_SECONDS),
        start,
        span,
        columns,
    );
    let top = if timeline.fit {
        fitted_axis(folded.visible_peak)
    } else {
        // Always show the full headroom; grow only when overloaded.
        folded.visible_peak.max(1.0)
    };
    let picture = Picture {
        start,
        span,
        end,
        top,
        folded,
        markers: history
            .markers_in(start, end)
            .map(|m| (m.time, m.kind, m.label.clone()))
            .collect(),
        empty: history.is_empty(),
        looking_back: timeline.end.is_some(),
    };

    let plot_cell = timeline.plot.clone();
    let drag_plot = timeline.plot.clone();
    let scroll_plot = timeline.plot.clone();
    let press = act.clone();
    let drag = act.clone();
    let scroll = act.clone();
    div()
        .id("timeline-graph")
        .flex_1()
        .min_h(px(48.0))
        .w_full()
        .cursor(CursorStyle::Crosshair)
        .child(
            canvas(
                move |bounds, window, _| {
                    plot_cell.set(plot_rect(bounds));
                    window.insert_hitbox(bounds, HitboxBehavior::Normal)
                },
                move |bounds, hitbox, window, cx| {
                    let hovered = hitbox.is_hovered(window);
                    window.with_content_mask(Some(ContentMask { bounds }), |window| {
                        picture.paint(bounds, hovered, window, cx)
                    });
                },
            )
            .size_full(),
        )
        .on_mouse_down(MouseButton::Left, move |event, _, cx| {
            let x = event.position.x.as_f32();
            let double = event.click_count >= 2;
            press.state(cx, move |state| {
                state.timeline.drag_x = Some(x);
                if double {
                    state.timeline.end = None;
                }
            });
        })
        .on_drag(GraphGrab, |_, _, _, cx| cx.new(|_| kit::NoGhost))
        .on_drag_move::<GraphGrab>(move |event, _, cx| {
            let x = event.event.position.x.as_f32();
            let width = drag_plot.get().map_or(0.0, |plot| plot.size.width.as_f32());
            drag.state(cx, move |state| {
                let timeline = &mut state.timeline;
                let from = timeline.drag_x.replace(x).unwrap_or(x);
                let end = timeline.end.unwrap_or(now);
                timeline.end = dragged_end(end, x - from, width, timeline.span, now);
                timeline.all = false;
            });
        })
        .on_scroll(move |event, window, cx| {
            let Some(plot) = scroll_plot.get() else {
                return;
            };
            if !plot.contains(&event.position) {
                return;
            }
            let delta = f64::from(event.delta.pixel_delta(window.line_height()).y.as_f32());
            if delta == 0.0 {
                return;
            }
            let fraction =
                f64::from((event.position.x - plot.origin.x).as_f32() / plot.size.width.as_f32());
            scroll.state(cx, move |state| {
                let timeline = &mut state.timeline;
                let end = timeline.end.unwrap_or(now);
                let (span, end) = zoomed(end, timeline.span, fraction, delta, now);
                timeline.span = span;
                timeline.end = end;
                timeline.all = false;
            });
        })
}

/// The plot inside the graph's area, leaving room for the percent labels
/// on the left and the clock labels below; `None` when too small to draw.
fn plot_rect(bounds: Bounds<Pixels>) -> Option<Bounds<Pixels>> {
    let top_left = point(bounds.origin.x + px(LEFT_MARGIN), bounds.origin.y + px(4.0));
    let bottom_right = point(
        bounds.right() - px(4.0),
        bounds.bottom() - px(BOTTOM_MARGIN),
    );
    let plot = Bounds::from_corners(top_left, bottom_right);
    (plot.size.width >= px(20.0) && plot.size.height >= px(12.0)).then_some(plot)
}

/// Everything the graph draws, gathered while the window is built.
struct Picture {
    start: f64,
    span: f64,
    end: f64,
    /// The load at the top of the plot.
    top: f32,
    folded: Columns,
    markers: Vec<(f64, MarkerKind, String)>,
    /// Nothing recorded at all.
    empty: bool,
    looking_back: bool,
}

/// Line height of the graph's text, as a share of its size.
const LINE: f32 = 1.3;

/// A line of text shaped to be painted.
fn shaped(
    window: &Window,
    text: String,
    size: f32,
    family: &'static str,
    color: Rgba,
) -> ShapedLine {
    let text = SharedString::from(text);
    let run = TextRun {
        len: text.len(),
        font: Font {
            family: family.into(),
            features: Default::default(),
            weight: FontWeight::NORMAL,
            style: FontStyle::Normal,
            fallbacks: None,
        },
        color: color.into(),
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    window
        .text_system()
        .shape_line(text, px(size), &[run], None)
}

/// Paint a shaped line with its top left corner at `(x, y)`.
fn paint_text(line: &ShapedLine, x: f32, y: f32, size: f32, window: &mut Window, cx: &mut Gpui) {
    let _ = line.paint(
        point(px(x), px(y)),
        px(size * LINE),
        TextAlign::Left,
        None,
        window,
        cx,
    );
}

/// Fill a rectangle.
fn rect(window: &mut Window, x: f32, y: f32, width: f32, height: f32, color: Rgba) {
    window.paint_quad(gpui_kit::fill(
        Bounds::new(point(px(x), px(y)), size(px(width), px(height))),
        color,
    ));
}

impl Picture {
    fn paint(self, bounds: Bounds<Pixels>, hovered: bool, window: &mut Window, cx: &mut Gpui) {
        let Some(plot) = plot_rect(bounds) else {
            return;
        };
        let left = plot.origin.x.as_f32();
        let top_y = plot.origin.y.as_f32();
        let width = plot.size.width.as_f32();
        let height = plot.size.height.as_f32();
        let right = left + width;
        let bottom = top_y + height;
        let (start, span, top) = (self.start, self.span, self.top);
        let x_of = |time: f64| left + ((time - start) / span * f64::from(width)) as f32;
        let y_of = |load: f32| bottom - (load / top).clamp(0.0, 1.0) * height;

        window.paint_quad(quad(
            plot,
            px(6.0),
            theme::WELL,
            px(0.0),
            transparent_black(),
            BorderStyle::Solid,
        ));

        // --- horizontal grid with percent labels.
        for quarter in 1..=4 {
            let level = top * quarter as f32 / 4.0;
            let y = y_of(level);
            let line_color = theme::with_alpha(theme::HAIRLINE, 0.7);
            rect(window, left, y, width, 1.0, line_color);
            let label = shaped(
                window,
                percent(level),
                theme::SIZE_MIN,
                theme::MONO,
                theme::INK_FAINT,
            );
            let label_width = label.width().as_f32();
            paint_text(
                &label,
                left - 6.0 - label_width,
                y - theme::SIZE_MIN * LINE / 2.0,
                theme::SIZE_MIN,
                window,
                cx,
            );
        }
        if top > 1.0 || (top - 1.0).abs() < f32::EPSILON {
            // The line that must not be crossed.
            let red = theme::with_alpha(theme::ALERT, 0.6);
            rect(window, left, y_of(1.0), width, 1.0, red);
        }

        // --- clock labels.
        let step = tick_step(span, (f64::from(width) / 90.0).floor());
        let with_seconds = step < 60.0;
        let offset = utc_offset(self.end);
        let mut tick = ((start + offset) / step).ceil() * step - offset;
        while tick <= self.end {
            let x = x_of(tick);
            let line_color = theme::with_alpha(theme::HAIRLINE, 0.5);
            rect(window, x, top_y, 1.0, height, line_color);
            // Centred under its tick, but kept whole at either end of the
            // graph: the newest tick sits at the right edge in the live view.
            let label = shaped(
                window,
                clock(tick, with_seconds),
                theme::SIZE_MIN,
                theme::MONO,
                theme::INK_FAINT,
            );
            let label_x = label_left(
                x,
                label.width().as_f32(),
                left,
                bounds.right().as_f32() - 2.0,
            );
            paint_text(&label, label_x, bottom + 3.0, theme::SIZE_MIN, window, cx);
            tick += step;
        }

        // --- the load itself.
        let Columns {
            peaks,
            sums,
            counts,
            efficiency,
            ..
        } = &self.folded;
        let columns = counts.len();
        // One column a pixel, unless the plot changed width since the
        // recording was folded: then the columns are stretched to fit.
        let column_width = if columns == 0 {
            1.0
        } else {
            width / columns as f32
        };
        for column in 0..columns {
            if counts[column] == 0 {
                continue;
            }
            let x = left + column as f32 * column_width;
            let w = column_width.max(1.0);
            let average = sums[column] / counts[column] as f32;
            let peak = peaks[column];
            let peak_y = y_of(peak);
            let peak_color = theme::with_alpha(level_color(peak), 0.4);
            rect(window, x, peak_y, w, bottom - peak_y, peak_color);
            let average_y = y_of(average);
            rect(
                window,
                x,
                average_y,
                w,
                bottom - average_y,
                level_color(average),
            );
        }

        // --- stretches with audio on an efficiency core: a mark along the
        // floor, so a peak above one stands out.
        for (column, share) in efficiency.iter().enumerate() {
            if *share > 0.0 {
                let x = left + column as f32 * column_width;
                let w = column_width.max(1.0);
                rect(window, x, bottom - 3.0, w, 3.0, theme::CAUTION);
            }
        }

        // --- events.
        let mouse = window.mouse_position();
        let pointer = (hovered && plot.contains(&mouse)).then(|| mouse.x.as_f32());
        let mut hovered_marker: Option<&str> = None;
        for (time, kind, label) in &self.markers {
            let x = x_of(*time);
            let color = marker_color(*kind);
            rect(window, x, top_y, 1.0, height, theme::with_alpha(color, 0.7));
            let mut triangle = PathBuilder::fill();
            triangle.move_to(point(px(x - 3.5), px(top_y)));
            triangle.line_to(point(px(x + 4.5), px(top_y)));
            triangle.line_to(point(px(x + 0.5), px(top_y + 6.0)));
            triangle.close();
            if let Ok(path) = triangle.build() {
                window.paint_path(path, color);
            }
            if pointer.is_some_and(|p| (p - x).abs() <= 5.0) {
                hovered_marker = Some(label);
            }
        }

        if self.empty {
            let text = shaped(
                window,
                "Recording starts with the audio engine".to_string(),
                theme::SIZE_SMALL,
                theme::SANS,
                theme::INK_FAINT,
            );
            paint_text(
                &text,
                left + (width - text.width().as_f32()) / 2.0,
                top_y + (height - theme::SIZE_SMALL * LINE) / 2.0,
                theme::SIZE_SMALL,
                window,
                cx,
            );
        }

        // --- readout under the pointer.
        if let Some(x) = pointer {
            rect(window, x, top_y, 1.0, height, theme::INK_GHOST);
            let time = start + f64::from((x - left) / width) * span;
            let mut text = clock(time, true);
            if columns > 0 {
                let column = (((x - left) / column_width).floor() as usize).min(columns - 1);
                if counts[column] > 0 {
                    text.push_str(&format!(
                        "   avg {}   peak {}",
                        percent(sums[column] / counts[column] as f32),
                        percent(peaks[column])
                    ));
                    if efficiency[column] > 0.0 {
                        text.push_str(&format!(
                            "   efficiency cores {}",
                            percent(efficiency[column])
                        ));
                    }
                }
            }
            if let Some(marker) = hovered_marker {
                text.push_str(&format!("   ·   {marker}"));
            }
            let line = shaped(window, text, theme::SIZE_SMALL, theme::MONO, theme::INK);
            let (anchor_x, anchor_y) = (left + 10.0, top_y + 7.0);
            let line_height = theme::SIZE_SMALL * LINE;
            window.paint_quad(quad(
                Bounds::new(
                    point(px(anchor_x - 6.0), px(anchor_y - 3.0)),
                    size(px(line.width().as_f32() + 12.0), px(line_height + 6.0)),
                ),
                px(6.0),
                theme::POPOVER,
                px(0.0),
                transparent_black(),
                BorderStyle::Solid,
            ));
            paint_text(&line, anchor_x, anchor_y, theme::SIZE_SMALL, window, cx);
        }

        if self.looking_back {
            let text = shaped(
                window,
                "Looking back · double-click for live".to_string(),
                theme::SIZE_MIN,
                theme::SANS,
                theme::INK_SOFT,
            );
            paint_text(
                &text,
                right - 6.0 - text.width().as_f32(),
                top_y + 4.0,
                theme::SIZE_MIN,
                window,
                cx,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dragging_looks_back_and_reaching_the_present_follows_it() {
        // A plot 600 wide showing a minute: 100 pixels are ten seconds.
        assert_eq!(dragged_end(1000.0, 100.0, 600.0, 60.0, 1000.0), Some(990.0));
        // Dragged the other way past the present: live again.
        assert_eq!(dragged_end(990.0, -200.0, 600.0, 60.0, 1000.0), None);
        // Within half a second of the present is the present.
        assert_eq!(dragged_end(1000.0, 2.0, 600.0, 60.0, 1000.0), None);
        // A plot not drawn yet moves nothing.
        assert_eq!(dragged_end(900.0, 50.0, 0.0, 60.0, 1000.0), Some(900.0));
    }

    #[test]
    fn zooming_keeps_the_moment_under_the_pointer() {
        // The pointer halfway across a hundred seconds ending at 1000: 950.
        let (span, end) = zoomed(1000.0, 100.0, 0.5, 100.0, 2000.0);
        assert!(span < 100.0);
        let end = end.expect("looking back");
        assert!((end - span * 0.5 - 950.0).abs() < 1e-9);
        // Never closer than ten seconds, nor further than twelve hours.
        assert_eq!(zoomed(1000.0, 12.0, 0.5, 10_000.0, 2000.0).0, MIN_SPAN);
        assert_eq!(zoomed(1000.0, 40_000.0, 0.5, -10_000.0, 2000.0).0, MAX_SPAN);
        // At the right edge of the live view it stays live.
        assert_eq!(zoomed(1000.0, 100.0, 1.0, 50.0, 1000.0).1, None);
    }

    #[test]
    fn the_latest_dropout_opens_a_quarter_in_from_the_right() {
        // Long ago: the view looks back to it.
        assert_eq!(view_end_at(1000.0, 300.0, 5000.0), Some(1075.0));
        // A moment ago: the present already shows it.
        assert_eq!(view_end_at(4990.0, 300.0, 5000.0), None);
    }

    #[test]
    fn percentages_read_naturally() {
        assert_eq!(percent(0.0), "0.0 %");
        assert_eq!(percent(0.075), "7.5 %");
        assert_eq!(percent(0.42), "42 %");
        assert_eq!(percent(1.25), "125 %");
    }

    #[test]
    fn clock_labels_never_crowd() {
        // One minute across room for eight labels: every ten seconds.
        assert_eq!(tick_step(60.0, 8.0), 10.0);
        assert_eq!(tick_step(300.0, 8.0), 60.0);
        assert_eq!(tick_step(7200.0, 8.0), 900.0);
        assert_eq!(tick_step(12.0 * 3600.0, 8.0), 7200.0);
        // A very narrow graph still gets a usable step.
        assert_eq!(tick_step(12.0 * 3600.0, 0.0), 14400.0);
        for span in [10.0, 45.0, 600.0, 5000.0, 40000.0] {
            let step = tick_step(span, 6.0);
            assert!(span / step <= 6.0 || step == 14400.0, "{span} -> {step}");
        }
    }

    #[test]
    fn clock_labels_stay_whole_at_the_edges() {
        // In the middle: centred on the tick.
        assert_eq!(label_left(200.0, 40.0, 50.0, 400.0), 180.0);
        // The newest tick, at the right edge: pulled in, not cut off.
        assert_eq!(label_left(398.0, 40.0, 50.0, 400.0), 360.0);
        // The oldest tick, at the left edge.
        assert_eq!(label_left(52.0, 40.0, 50.0, 400.0), 50.0);
        // A graph narrower than the label keeps the hours visible.
        assert_eq!(label_left(60.0, 40.0, 50.0, 70.0), 50.0);
    }

    #[test]
    fn fitted_axis_leaves_headroom() {
        assert_eq!(fitted_axis(0.0), 0.01);
        assert_eq!(fitted_axis(0.004), 0.01);
        assert_eq!(fitted_axis(0.03), 0.05);
        assert_eq!(fitted_axis(0.6), 0.75);
        assert_eq!(fitted_axis(0.9), 1.5);
        assert_eq!(fitted_axis(3.2), 4.0);
        for peak in [0.001_f32, 0.02, 0.33, 0.8, 1.7, 9.0] {
            assert!(fitted_axis(peak) > peak);
        }
    }

    fn steady(from: f64, count: usize, average: f32, peak: f32) -> Vec<LoadPoint> {
        (0..count)
            .map(|i| LoadPoint {
                time: from + (i + 1) as f64 * BUCKET_SECONDS,
                average,
                peak,
                efficiency: None,
            })
            .collect()
    }

    #[test]
    fn a_single_spike_survives_any_zoom_level() {
        // One hour at 10 % with a single 95 % block in the middle.
        let mut points = steady(0.0, 36_000, 0.1, 0.12);
        points[18_000].peak = 0.95;
        for columns in [50, 400, 1200, 3000] {
            let folded = fold(points.iter(), 0.0, 3600.0, columns);
            assert_eq!(folded.visible_peak, 0.95);
            let spikes = folded.peaks.iter().filter(|p| **p > 0.9).count();
            assert_eq!(spikes, 1, "{columns} columns");
            // Everything in view has data and the right average.
            for column in 0..columns {
                assert!(folded.counts[column] > 0, "gap at {column}/{columns}");
                let mean = folded.sums[column] / folded.counts[column] as f32;
                assert!((mean - 0.1).abs() < 1e-4);
            }
        }
    }

    #[test]
    fn zoomed_in_points_fill_their_whole_bucket() {
        // Two seconds of data across 1000 columns: each 100 ms point is 50
        // columns wide, and the graph must not show gaps between them.
        let points = steady(100.0, 20, 0.3, 0.4);
        let folded = fold(points.iter(), 100.0, 2.0, 1000);
        assert!(folded.counts.iter().all(|c| *c > 0));
        assert!(folded.peaks.iter().all(|p| (*p - 0.4).abs() < 1e-6));
    }

    #[test]
    fn stretches_without_audio_stay_empty() {
        // Audio ran for 10 s, stopped for 40 s, ran for 10 s more.
        let mut points = steady(0.0, 100, 0.2, 0.3);
        points.extend(steady(50.0, 100, 0.2, 0.3));
        let folded = fold(points.iter(), 0.0, 60.0, 600);
        assert!(folded.counts[..100].iter().all(|c| *c > 0));
        assert!(folded.counts[101..499].iter().all(|c| *c == 0));
        assert!(folded.counts[501..].iter().all(|c| *c > 0));
        // Degenerate views are harmless.
        assert!(fold(points.iter(), 0.0, 60.0, 0).counts.is_empty());
        assert_eq!(fold(points.iter(), 0.0, 0.0, 10).visible_peak, 0.0);
        assert_eq!(fold([].iter(), 0.0, 60.0, 10).visible_peak, 0.0);
    }

    #[test]
    fn twelve_hours_fold_fast_enough_to_draw_every_frame() {
        let points = steady(0.0, 12 * 3600 * 10, 0.2, 0.3);
        let started = std::time::Instant::now();
        let folded = fold(points.iter(), 0.0, 12.0 * 3600.0, 1200);
        let elapsed = started.elapsed();
        println!("folded {} points in {elapsed:?}", points.len());
        assert!(folded.counts.iter().all(|c| *c > 0));
        // Generous: this must hold in an unoptimised test build too.
        assert!(elapsed.as_millis() < 250, "{elapsed:?}");
    }

    #[test]
    fn efficiency_core_time_reads_naturally_and_folds_to_its_worst() {
        assert_eq!(efficiency_text(0.0), "Performance cores only");
        assert_eq!(efficiency_text(0.25), "Efficiency cores 25 %");
        let points = [
            LoadPoint {
                time: 9.5,
                average: 0.1,
                peak: 0.1,
                efficiency: Some(0.5),
            },
            LoadPoint {
                time: 9.6,
                average: 0.1,
                peak: 0.1,
                efficiency: Some(0.1),
            },
            LoadPoint {
                time: 10.5,
                average: 0.1,
                peak: 0.1,
                efficiency: None,
            },
        ];
        // One column a second: the worst share in each, none where unknown.
        let folded = fold(points.iter(), 9.0, 2.0, 2);
        assert_eq!(folded.efficiency, vec![0.5, 0.0]);
    }

    #[test]
    fn csv_interleaves_measurements_and_events() {
        let points = [
            LoadPoint {
                time: 1_000_000.1,
                average: 0.125,
                peak: 0.5,
                efficiency: None,
            },
            LoadPoint {
                time: 1_000_002.0,
                average: 0.25,
                peak: 1.2,
                efficiency: Some(0.25),
            },
        ];
        let markers = [LoadMarker {
            time: 1_000_001.0,
            kind: MarkerKind::Cue,
            label: "Cue 1: the \"big\" one".into(),
        }];
        let csv = to_csv(points.iter(), markers.iter());
        let lines: Vec<&str> = csv.lines().collect();
        assert_eq!(
            lines[0],
            "time,average_percent,peak_percent,efficiency_cores_percent,event"
        );
        assert_eq!(lines.len(), 4);
        // Not known: left empty.
        assert!(lines[1].ends_with(",12.50,50.00,,"), "{}", lines[1]);
        assert!(
            lines[2].ends_with(",,,,\"Cue 1: the \"\"big\"\" one\""),
            "{}",
            lines[2]
        );
        assert!(lines[3].ends_with(",25.00,120.00,25.0,"), "{}", lines[3]);
        // Every row starts with a full local timestamp.
        for line in &lines[1..] {
            let stamp = line.split(',').next().unwrap();
            assert_eq!(stamp.len(), "2026-01-01 00:00:00.0".len(), "{stamp}");
        }
    }
}
