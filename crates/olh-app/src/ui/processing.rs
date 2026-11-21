//! The processing-time readout: how long the engine takes over one buffer of
//! audio, next to how long a buffer lasts.
//!
//! The load figures say the same thing as a percentage. Milliseconds are the
//! absolute cost: what a plugin adds to every buffer, and how far the slowest
//! buffer is from the time one buffer lasts.

use eframe::egui::{
    self, text::LayoutJob, Color32, FontId, Rect, RichText, Role, Sense, Stroke, TextFormat, Ui,
    WidgetInfo,
};
use olh_core::EngineStats;

use super::{kit, theme};

/// The engine's figures, steadied so that they can be read.
///
/// The engine measures every buffer. Shown raw, the digits would flicker and
/// a single slow buffer would be gone before anyone saw it.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ProcessingReadout {
    /// Typical time to process one buffer, in seconds.
    pub time: f32,
    /// Slowest buffer of the last few seconds, in seconds.
    pub peak: f32,
    /// How long one buffer lasts, in seconds. Zero while audio is stopped.
    pub buffer: f32,
    /// Samples in one buffer.
    pub frames: u32,
    pub sample_rate: f64,
    since_refresh: f32,
    /// Slowest buffer of the current hold period and of the one before.
    held: [f32; 2],
    hold_age: f32,
}

impl ProcessingReadout {
    /// How often the typical figure changes on screen.
    pub const REFRESH_SECONDS: f32 = 0.25;
    /// A slow buffer stays on screen for at least this long, and for at most
    /// twice as long.
    pub const HOLD_SECONDS: f32 = 2.0;

    /// Take in the engine's figures for a frame that lasted `dt` seconds.
    pub fn update(&mut self, stats: &EngineStats, dt: f32) {
        let config = match stats.config {
            Some(config) if stats.running && stats.buffer_time > 0.0 => config,
            _ => {
                *self = Self::default();
                return;
            }
        };
        self.buffer = stats.buffer_time;
        self.sample_rate = config.sample_rate;
        self.frames = (f64::from(stats.buffer_time) * config.sample_rate).round() as u32;

        self.held[0] = self.held[0].max(stats.processing_peak);
        self.hold_age += dt;
        if self.hold_age >= Self::HOLD_SECONDS {
            self.hold_age = 0.0;
            self.held = [0.0, self.held[0]];
        }

        self.since_refresh += dt;
        if self.time == 0.0 || self.since_refresh >= Self::REFRESH_SECONDS {
            self.since_refresh = 0.0;
            self.time = stats.processing_time;
        }
        self.peak = self.held[0].max(self.held[1]).max(self.time);
    }

    /// False while audio is stopped: there is nothing to show.
    pub fn is_running(&self) -> bool {
        self.buffer > 0.0
    }

    /// The typical buffer as a fraction of the time there is for it.
    pub fn load(&self) -> f32 {
        if self.buffer > 0.0 {
            self.time / self.buffer
        } else {
            0.0
        }
    }

    /// The slowest recent buffer as a fraction of the time there is for it.
    /// 1.0 or more means that buffer was late.
    pub fn peak_load(&self) -> f32 {
        if self.buffer > 0.0 {
            self.peak / self.buffer
        } else {
            0.0
        }
    }
}

/// A duration in milliseconds, with the digits worth reading: `0.18`,
/// `10.67`, `123.4`.
pub fn millis(seconds: f32) -> String {
    let ms = seconds * 1000.0;
    if ms < 99.995 {
        format!("{ms:.2}")
    } else if ms < 999.95 {
        format!("{ms:.1}")
    } else {
        format!("{ms:.0}")
    }
}

/// Colour for a typical load: plain until half the buffer is used.
fn typical_color(load: f32) -> Color32 {
    if load >= 0.8 {
        theme::ALERT
    } else if load >= 0.5 {
        theme::CAUTION
    } else {
        theme::INK_SOFT
    }
}

/// Colour for a single slow buffer: red once it took longer than it lasts.
fn peak_color(load: f32, calm: Color32) -> Color32 {
    if load >= 1.0 {
        theme::ALERT
    } else if load >= 0.75 {
        theme::CAUTION
    } else {
        calm
    }
}

const METER_SIZE: egui::Vec2 = egui::vec2(14.0, 13.0);
const GAP: f32 = 6.0;

/// The readout itself: label, a small meter, the typical time, the slowest
/// recent buffer and the buffer's own duration. One widget, so that it has
/// one explanation and one click target.
pub fn processing_time(ui: &mut Ui, readout: &ProcessingReadout) -> egui::Response {
    let words = FontId::proportional(theme::SIZE_SMALL);
    let digits = theme::mono_medium(theme::SIZE_BODY);
    let small_digits = theme::mono(theme::SIZE_SMALL);

    // What to write, left to right. `None` is where the meter goes.
    let run = |text: String, font: FontId, color: Color32, spacing: f32| {
        Some(LayoutJob::single_section(
            text,
            TextFormat {
                font_id: font,
                color,
                extra_letter_spacing: spacing,
                ..Default::default()
            },
        ))
    };
    let mut runs = vec![
        run(
            "PROCESSING TIME".to_string(),
            theme::semibold(theme::SIZE_CAPTION),
            theme::INK_FAINT,
            0.6,
        ),
        None,
    ];
    if readout.is_running() {
        runs.push(run(
            // Padded so the readout holds still as the digits change. Four
            // characters cover everything below 10 ms, which is where a
            // buffer that is keeping up lives.
            format!("{:>4} ms", millis(readout.time)),
            digits,
            theme::INK,
            0.0,
        ));
        runs.push(run(
            "peak".to_string(),
            words.clone(),
            theme::INK_FAINT,
            0.0,
        ));
        runs.push(run(
            format!("{:>4}", millis(readout.peak)),
            small_digits.clone(),
            peak_color(readout.peak_load(), theme::INK_SOFT),
            0.0,
        ));
        runs.push(run("of".to_string(), words, theme::INK_FAINT, 0.0));
        runs.push(run(
            format!("{} ms", millis(readout.buffer)),
            small_digits,
            theme::INK_FAINT,
            0.0,
        ));
    } else {
        runs.push(run("stopped".to_string(), words, theme::INK_FAINT, 0.0));
    }

    let painter = ui.painter().clone();
    let pieces: Vec<_> = runs
        .into_iter()
        .map(|run| run.map(|job| painter.layout_job(job)))
        .collect();
    let width: f32 = pieces
        .iter()
        .map(|piece| {
            piece
                .as_ref()
                .map_or(METER_SIZE.x, |galley| galley.size().x)
        })
        .sum::<f32>()
        + GAP * (pieces.len() - 1) as f32;
    let height = pieces
        .iter()
        .flatten()
        .map(|galley| galley.size().y)
        .fold(METER_SIZE.y, f32::max);

    let (rect, response) = ui.allocate_exact_size(egui::vec2(width, height), Sense::click());
    let spoken = if readout.is_running() {
        format!(
            "Processing time {} milliseconds, slowest lately {}, of {} available",
            millis(readout.time),
            millis(readout.peak),
            millis(readout.buffer)
        )
    } else {
        "Processing time: audio is stopped".to_string()
    };
    response.widget_info(|| WidgetInfo::labeled(Role::Button, true, &spoken));
    if ui.is_rect_visible(rect) {
        kit::focus_ring(ui, &response, 4.0);
        let mut x = rect.left();
        for piece in pieces {
            match piece {
                Some(galley) => {
                    let size = galley.size();
                    let y = rect.center().y - size.y / 2.0;
                    painter.galley(egui::pos2(x, y), galley, theme::INK);
                    x += size.x + GAP;
                }
                None => {
                    let meter = Rect::from_min_size(
                        egui::pos2(x, rect.center().y - METER_SIZE.y / 2.0),
                        METER_SIZE,
                    );
                    paint_meter(&painter, meter, readout);
                    x += METER_SIZE.x + GAP;
                }
            }
        }
    }

    response.on_hover_ui(|ui| explanation(ui, readout))
}

/// The box fills from the bottom as the typical buffer takes more of the time
/// there is; the line across it is the slowest recent buffer.
fn paint_meter(painter: &egui::Painter, rect: Rect, readout: &ProcessingReadout) {
    painter.rect_filled(rect, 3.0, theme::WELL);
    if readout.is_running() {
        let inner = rect.shrink(1.0);
        let load = readout.load();
        // Never quite empty while audio runs: it shows the engine is alive.
        let filled = (inner.height() * load.clamp(0.0, 1.0)).max(1.5);
        painter.rect_filled(
            Rect::from_min_max(egui::pos2(inner.left(), inner.bottom() - filled), inner.max),
            1.0,
            typical_color(load),
        );
        let peak = readout.peak_load();
        let y = inner.bottom() - inner.height() * peak.clamp(0.0, 1.0);
        painter.line_segment(
            [egui::pos2(inner.left(), y), egui::pos2(inner.right(), y)],
            Stroke::new(1.0, peak_color(peak, theme::INK)),
        );
    }
    painter.rect_stroke(
        rect,
        3.0,
        Stroke::new(1.0, theme::RING),
        egui::StrokeKind::Inside,
    );
}

fn explanation(ui: &mut Ui, readout: &ProcessingReadout) {
    kit::tooltip_spacing(ui);
    ui.label(kit::strong("Processing time"));
    ui.label("How long the engine takes to process one buffer of audio.");
    if readout.is_running() {
        ui.add_space(4.0);
        egui::Grid::new("processing-time-figures")
            .num_columns(3)
            .spacing([12.0, 2.0])
            .show(ui, |ui| {
                let dim = |text: String| RichText::new(text).color(theme::INK_FAINT);
                ui.label("typical");
                ui.monospace(format!("{:>6} ms", millis(readout.time)));
                ui.label(dim(format!(
                    "{:.1} % of the buffer",
                    readout.load() * 100.0
                )));
                ui.end_row();

                ui.label("slowest lately");
                ui.monospace(format!("{:>6} ms", millis(readout.peak)));
                ui.label(dim(format!("{:.1} %", readout.peak_load() * 100.0)));
                ui.end_row();

                ui.label("one buffer lasts");
                ui.monospace(format!("{:>6} ms", millis(readout.buffer)));
                ui.label(dim(format!(
                    "{} samples at {} kHz",
                    readout.frames,
                    readout.sample_rate / 1000.0
                )));
                ui.end_row();
            });
        ui.add_space(4.0);
        ui.label(kit::hint(
            "A buffer that takes longer than it lasts is a dropout.",
        ));
    } else {
        ui.label(kit::hint("Audio is stopped."));
    }
    ui.label(kit::hint("Click to show or hide the CPU timeline"));
}

#[cfg(test)]
mod tests {
    use super::*;
    use olh_core::AudioConfig;

    fn stats(time_ms: f32, peak_ms: f32) -> EngineStats {
        let buffer = 512.0 / 48_000.0;
        EngineStats {
            running: true,
            config: Some(AudioConfig {
                sample_rate: 48_000.0,
                max_block: 512,
                inputs: 2,
                outputs: 2,
            }),
            load: time_ms / 1000.0 / buffer,
            load_peak: peak_ms / 1000.0 / buffer,
            processing_time: time_ms / 1000.0,
            processing_peak: peak_ms / 1000.0,
            buffer_time: buffer,
            threads: 1,
            frames_processed: 0,
        }
    }

    #[test]
    fn milliseconds_keep_the_digits_worth_reading() {
        assert_eq!(millis(0.000_18), "0.18");
        assert_eq!(millis(0.0), "0.00");
        assert_eq!(millis(512.0 / 48_000.0), "10.67");
        assert_eq!(millis(0.099_99), "99.99");
        assert_eq!(millis(0.123_44), "123.4");
        assert_eq!(millis(2.5), "2500");
        // Never wider than five characters until a buffer takes a second.
        for seconds in [0.000_01, 0.004, 0.05, 0.099_996, 0.3, 0.999_9] {
            assert!(millis(seconds).len() <= 5, "{}", millis(seconds));
        }
    }

    #[test]
    fn the_buffer_is_described_from_what_the_engine_measured() {
        let mut readout = ProcessingReadout::default();
        assert!(!readout.is_running());
        readout.update(&stats(0.18, 0.2), 0.016);
        assert!(readout.is_running());
        assert_eq!(readout.frames, 512);
        assert_eq!(readout.sample_rate, 48_000.0);
        assert_eq!(millis(readout.buffer), "10.67");
        assert_eq!(millis(readout.time), "0.18");
        assert!((readout.load() - 0.016_875).abs() < 1e-5);
    }

    #[test]
    fn the_typical_figure_changes_a_few_times_a_second_not_every_frame() {
        let mut readout = ProcessingReadout::default();
        readout.update(&stats(0.18, 0.18), 0.016);
        // The engine's figure wanders; the display holds still…
        for wander in [0.21, 0.16, 0.19, 0.22] {
            readout.update(&stats(wander, wander), 0.016);
            assert_eq!(millis(readout.time), "0.18");
        }
        // …until a quarter of a second has passed.
        for _ in 0..12 {
            readout.update(&stats(0.25, 0.25), 0.016);
        }
        assert_eq!(millis(readout.time), "0.25");
    }

    #[test]
    fn a_slow_buffer_stays_on_screen_long_enough_to_be_seen() {
        let mut readout = ProcessingReadout::default();
        readout.update(&stats(0.18, 0.2), 0.016);
        // One slow buffer, reported in a single frame.
        readout.update(&stats(0.18, 9.5), 0.016);
        assert_eq!(millis(readout.peak), "9.50");
        assert!((readout.peak_load() - 0.890_6).abs() < 1e-3);

        let mut shown = 0.0;
        while millis(readout.peak) == "9.50" {
            readout.update(&stats(0.18, 0.2), 0.016);
            shown += 0.016;
            assert!(shown < 10.0, "the peak must be released eventually");
        }
        assert!(
            (ProcessingReadout::HOLD_SECONDS..=2.0 * ProcessingReadout::HOLD_SECONDS + 0.1)
                .contains(&shown),
            "held for {shown} s"
        );
        assert_eq!(millis(readout.peak), "0.20");
    }

    #[test]
    fn the_peak_is_never_below_the_typical_figure() {
        let mut readout = ProcessingReadout::default();
        // A frame in which the engine reported no new buffer at all.
        readout.update(&stats(0.4, 0.0), 0.016);
        assert!(readout.peak >= readout.time);
    }

    #[test]
    fn stopping_audio_clears_the_readout() {
        let mut readout = ProcessingReadout::default();
        readout.update(&stats(0.18, 3.0), 0.016);
        let mut stopped = stats(0.0, 0.0);
        stopped.running = false;
        stopped.buffer_time = 0.0;
        readout.update(&stopped, 0.016);
        assert_eq!(readout, ProcessingReadout::default());
        assert_eq!(readout.load(), 0.0);
        assert_eq!(readout.peak_load(), 0.0);
    }

    #[test]
    fn colours_warn_before_it_is_too_late() {
        // Plain while there is headroom: colour is kept for trouble.
        assert_eq!(typical_color(0.02), theme::INK_SOFT);
        assert_eq!(typical_color(0.6), theme::CAUTION);
        assert_eq!(typical_color(0.9), theme::ALERT);
        assert_eq!(peak_color(0.3, theme::INK), theme::INK);
        assert_eq!(peak_color(0.8, theme::INK), theme::CAUTION);
        // A buffer that took longer than it lasts was late.
        assert_eq!(peak_color(1.0, theme::INK), theme::ALERT);
    }
}
