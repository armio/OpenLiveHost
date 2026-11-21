//! The CPU timeline: DSP load over time, with the events that explain it.
//!
//! The engine records load on the audio thread (see `olh_core::load`); this
//! panel draws that recording. Each pixel column shows the average load of
//! its stretch of time as a solid bar and the worst single block as a
//! lighter line above it, so short spikes stay visible however far the view
//! is zoomed out.

use chrono::{Local, TimeZone};
use eframe::egui::{self, Align, Color32, CornerRadius, Layout, Rect, Sense, Stroke, Ui};
use olh_core::load::BUCKET_SECONDS;
use olh_core::{LoadHistory, LoadMarker, LoadPoint, MarkerKind};

use super::kit::{self, Kind, Led, Pill};
use super::{theme, Action};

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
}

impl Default for TimelineState {
    fn default() -> Self {
        Self {
            span: 300.0,
            end: None,
            fit: false,
            all: false,
        }
    }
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
fn clock(time: f64, with_seconds: bool) -> String {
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

/// Colour of a load: plain while there is headroom, so that the stretches
/// worth looking at are the only coloured thing on the graph.
fn level_color(load: f32) -> Color32 {
    if load >= 1.0 {
        theme::ALERT
    } else if load >= 0.75 {
        theme::CAUTION
    } else {
        theme::INK_SOFT
    }
}

fn marker_color(kind: MarkerKind) -> Color32 {
    match kind {
        MarkerKind::Dropout => theme::ALERT,
        MarkerKind::Snapshot | MarkerKind::Cue => theme::INK,
        MarkerKind::AudioStarted => theme::INK_GHOST,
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

pub fn timeline_panel(
    ui: &mut Ui,
    history: &LoadHistory,
    state: &mut TimelineState,
    actions: &mut Vec<Action>,
) {
    let now = history.now();
    if state.all {
        if let Some((first, _)) = history.span() {
            state.span = (now - first).clamp(60.0, MAX_SPAN);
        }
    }
    let end = state.end.unwrap_or(now);
    let start = end - state.span;
    let summary = history.summary(start, end);

    ui.horizontal(|ui| {
        ui.label(kit::caption("CPU timeline"));
        ui.add_space(4.0);
        // The stretch of time on screen. `None` is "all of it".
        let current = if state.all {
            Some(None)
        } else {
            [60.0, 300.0, 1800.0, 7200.0]
                .into_iter()
                .find(|preset| *preset == state.span)
                .map(Some)
        };
        let picked = kit::segmented(
            ui,
            current,
            &[
                (Some(Some(60.0)), "1 m", ""),
                (Some(Some(300.0)), "5 m", ""),
                (Some(Some(1800.0)), "30 m", ""),
                (Some(Some(7200.0)), "2 h", ""),
                (Some(None), "All", "Everything recorded so far"),
            ],
        );
        match picked {
            Some(Some(Some(seconds))) => {
                state.span = seconds;
                state.all = false;
            }
            Some(Some(None)) => {
                state.all = true;
                state.end = None;
            }
            _ => {}
        }

        let live = state.end.is_none();
        ui.add_space(4.0);
        // Lit while the graph follows the present.
        ui.scope(|ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            kit::led(ui, if live { Led::On } else { Led::Off });
            let live_button = Pill::new("Live")
                .kind(Kind::Ghost)
                .show(ui)
                .on_hover_text(if live {
                    "Following the present · drag the graph to look back"
                } else {
                    "Looking back · click to return to the present"
                });
            if live_button.clicked() {
                state.end = None;
            }
        });
        let fit = Pill::new(if state.fit { "Fit: on" } else { "Fit" })
            .kind(Kind::Ghost)
            .show(ui)
            .on_hover_text("Scale the vertical axis to what is on screen instead of 0–100 %");
        if fit.clicked() {
            state.fit = !state.fit;
        }

        ui.add_space(6.0);
        match summary {
            Some(summary) => {
                ui.label(kit::hint(format!("Average {}", percent(summary.average))));
                // The peak is written in ink; a light next to it says when
                // it was too much.
                if summary.peak >= 1.0 {
                    kit::led(ui, Led::Alert);
                } else if summary.peak >= 0.75 {
                    kit::led(ui, Led::Caution);
                }
                ui.label(
                    kit::hint(format!(
                        "Peak {} at {}",
                        percent(summary.peak),
                        clock(summary.peak_time, true)
                    ))
                    .color(theme::INK_SOFT),
                );
                if summary.dropouts > 0 {
                    kit::led(ui, Led::Alert);
                    ui.label(
                        kit::hint(if summary.dropouts == 1 {
                            "1 dropout".to_string()
                        } else {
                            format!("{} dropouts", summary.dropouts)
                        })
                        .color(theme::INK),
                    );
                }
                if let Some(share) = summary.efficiency {
                    ui.label(kit::hint(efficiency_text(share)))
                        .on_hover_text(EFFICIENCY_HELP);
                }
            }
            None => {
                ui.label(kit::hint("Nothing recorded in this stretch"));
            }
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            if Pill::new("Hide")
                .kind(Kind::Ghost)
                .show(ui)
                .on_hover_text("Hide the timeline; recording continues")
                .clicked()
            {
                actions.push(Action::ToggleTimeline);
            }
            if Pill::new("Clear")
                .kind(Kind::Ghost)
                .show(ui)
                .on_hover_text("Forget everything recorded so far")
                .clicked()
            {
                actions.push(Action::ClearLoadHistory);
            }
            if Pill::new("Export…")
                .kind(Kind::Ghost)
                .show(ui)
                .on_hover_text("Save the recording as a CSV file")
                .clicked()
            {
                actions.push(Action::ExportLoadHistory);
            }
        });
    });

    graph(ui, history, state, now);
}

fn graph(ui: &mut Ui, history: &LoadHistory, state: &mut TimelineState, now: f64) {
    let size = egui::vec2(ui.available_width(), ui.available_height().max(48.0));
    let (rect, response) = ui.allocate_exact_size(size, Sense::click_and_drag());
    let plot = Rect::from_min_max(
        egui::pos2(rect.left() + LEFT_MARGIN, rect.top() + 4.0),
        egui::pos2(rect.right() - 4.0, rect.bottom() - BOTTOM_MARGIN),
    );
    if plot.width() < 20.0 || plot.height() < 12.0 {
        return;
    }
    let width = plot.width() as f64;

    // --- navigation: drag to look back, scroll to zoom, double-click for live.
    let mut end = state.end.unwrap_or(now);
    let pointer = response.hover_pos().filter(|pos| plot.contains(*pos));
    if response.double_clicked() {
        state.end = None;
        end = now;
    } else if response.dragged() {
        end -= response.drag_delta().x as f64 / width * state.span;
        state.end = (end < now - 0.5).then_some(end);
        state.all = false;
        end = end.min(now);
    }
    if let Some(pos) = pointer {
        let scroll = ui.input(|i| i.smooth_scroll_delta.y) as f64;
        if scroll != 0.0 {
            // Keep the moment under the pointer where it is.
            let fraction = ((pos.x - plot.left()) as f64 / width).clamp(0.0, 1.0);
            let anchor = end - state.span * (1.0 - fraction);
            let span = (state.span * (-scroll * 0.006).exp()).clamp(MIN_SPAN, MAX_SPAN);
            end = anchor + span * (1.0 - fraction);
            state.span = span;
            state.all = false;
            state.end = (end < now - 0.5).then_some(end);
            end = end.min(now);
        }
    }
    let span = state.span;
    let start = end - span;
    let x_of = |time: f64| plot.left() + ((time - start) / span * width) as f32;

    // --- fold the visible points into one value pair per pixel column.
    // A point describes the bucket that ends at its time; include points
    // whose bucket only begins inside the view.
    let columns = plot.width().ceil() as usize;
    let Columns {
        peaks,
        sums,
        counts,
        efficiency,
        visible_peak,
    } = fold(
        history.range(start, end + BUCKET_SECONDS),
        start,
        span,
        columns,
    );

    let top = if state.fit {
        fitted_axis(visible_peak)
    } else {
        // Always show the full headroom; grow only when overloaded.
        visible_peak.max(1.0)
    };
    let y_of = |load: f32| plot.bottom() - (load / top).clamp(0.0, 1.0) * plot.height();

    let painter = ui.painter_at(rect);
    painter.rect_filled(plot, CornerRadius::same(6), theme::WELL);

    // --- horizontal grid with percent labels.
    for quarter in 1..=4 {
        let level = top * quarter as f32 / 4.0;
        let y = y_of(level);
        painter.line_segment(
            [egui::pos2(plot.left(), y), egui::pos2(plot.right(), y)],
            Stroke::new(1.0, theme::HAIRLINE.gamma_multiply(0.7)),
        );
        painter.text(
            egui::pos2(plot.left() - 6.0, y),
            egui::Align2::RIGHT_CENTER,
            percent(level),
            theme::mono(theme::SIZE_MIN),
            theme::INK_FAINT,
        );
    }
    if top > 1.0 || (top - 1.0).abs() < f32::EPSILON {
        // The line that must not be crossed.
        let y = y_of(1.0);
        painter.line_segment(
            [egui::pos2(plot.left(), y), egui::pos2(plot.right(), y)],
            Stroke::new(1.0, theme::ALERT.gamma_multiply(0.6)),
        );
    }

    // --- clock labels.
    let with_seconds;
    {
        let step = tick_step(span, (width / 90.0).floor());
        with_seconds = step < 60.0;
        let offset = utc_offset(end);
        let mut tick = ((start + offset) / step).ceil() * step - offset;
        while tick <= end {
            let x = x_of(tick);
            painter.line_segment(
                [egui::pos2(x, plot.top()), egui::pos2(x, plot.bottom())],
                Stroke::new(1.0, theme::HAIRLINE.gamma_multiply(0.5)),
            );
            // Centred under its tick, but kept whole at either end of the
            // graph: the newest tick sits at the right edge in the live view.
            let galley = painter.layout_no_wrap(
                clock(tick, with_seconds),
                theme::mono(theme::SIZE_MIN),
                theme::INK_FAINT,
            );
            let left = label_left(x, galley.size().x, plot.left(), rect.right() - 2.0);
            painter.galley(
                egui::pos2(left, plot.bottom() + 3.0),
                galley,
                theme::INK_FAINT,
            );
            tick += step;
        }
    }

    // --- the load itself.
    for column in 0..columns {
        if counts[column] == 0 {
            continue;
        }
        let x = plot.left() + column as f32 + 0.5;
        let average = sums[column] / counts[column] as f32;
        let peak = peaks[column];
        painter.line_segment(
            [egui::pos2(x, y_of(peak)), egui::pos2(x, plot.bottom())],
            Stroke::new(1.0, level_color(peak).gamma_multiply(0.4)),
        );
        painter.line_segment(
            [egui::pos2(x, y_of(average)), egui::pos2(x, plot.bottom())],
            Stroke::new(1.0, level_color(average)),
        );
    }

    // --- stretches with audio on an efficiency core: a mark along the
    // floor, so a peak above one stands out.
    for (column, share) in efficiency.iter().enumerate() {
        if *share > 0.0 {
            let x = plot.left() + column as f32;
            painter.rect_filled(
                Rect::from_min_max(
                    egui::pos2(x, plot.bottom() - 3.0),
                    egui::pos2(x + 1.0, plot.bottom()),
                ),
                0.0,
                theme::CAUTION,
            );
        }
    }

    // --- events.
    let mut hovered_marker: Option<&LoadMarker> = None;
    for marker in history.markers_in(start, end) {
        let x = x_of(marker.time);
        let color = marker_color(marker.kind);
        painter.line_segment(
            [egui::pos2(x, plot.top()), egui::pos2(x, plot.bottom())],
            Stroke::new(1.0, color.gamma_multiply(0.7)),
        );
        painter.add(egui::Shape::convex_polygon(
            vec![
                egui::pos2(x - 4.0, plot.top()),
                egui::pos2(x + 4.0, plot.top()),
                egui::pos2(x, plot.top() + 6.0),
            ],
            color,
            Stroke::NONE,
        ));
        if pointer.is_some_and(|pos| (pos.x - x).abs() <= 5.0) {
            hovered_marker = Some(marker);
        }
    }

    if history.is_empty() {
        painter.text(
            plot.center(),
            egui::Align2::CENTER_CENTER,
            "Recording starts with the audio engine",
            egui::FontId::proportional(theme::SIZE_SMALL),
            theme::INK_FAINT,
        );
    }

    // --- readout under the pointer.
    if let Some(pos) = pointer {
        painter.line_segment(
            [
                egui::pos2(pos.x, plot.top()),
                egui::pos2(pos.x, plot.bottom()),
            ],
            Stroke::new(1.0, theme::INK_GHOST),
        );
        let time = start + (pos.x - plot.left()) as f64 / width * span;
        let column = ((pos.x - plot.left()).floor() as usize).min(columns - 1);
        let mut text = clock(time, true);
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
        if let Some(marker) = hovered_marker {
            text.push_str(&format!("   ·   {}", marker.label));
        }
        let anchor = egui::pos2(plot.left() + 10.0, plot.top() + 7.0);
        let galley = painter.layout_no_wrap(text, theme::mono(theme::SIZE_SMALL), theme::INK);
        let background = Rect::from_min_size(anchor, galley.size()).expand2(egui::vec2(6.0, 3.0));
        painter.rect_filled(background, 6.0, theme::POPOVER);
        painter.galley(anchor, galley, theme::INK);
    }

    if state.end.is_some() {
        painter.text(
            egui::pos2(plot.right() - 6.0, plot.top() + 4.0),
            egui::Align2::RIGHT_TOP,
            "Looking back · double-click for live",
            egui::FontId::proportional(theme::SIZE_MIN),
            theme::INK_SOFT,
        );
    }

    response.on_hover_cursor(egui::CursorIcon::Crosshair);
}

#[cfg(test)]
mod tests {
    use super::*;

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
