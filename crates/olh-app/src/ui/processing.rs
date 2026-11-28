//! The processing-time readout: how long the engine takes over one buffer of
//! audio, next to how long a buffer lasts.
//!
//! The load figures say the same thing as a percentage. Milliseconds are the
//! absolute cost: what a plugin adds to every buffer, and how far the slowest
//! buffer is from the time one buffer lasts.

use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    canvas, div, fill, point, px, quad, size, AnyElement, BorderStyle, Bounds, Div,
    InteractiveElement, IntoElement, ParentElement, Stateful, StatefulInteractiveElement, Styled,
};
use olh_core::EngineStats;

use super::act::Frame;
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
fn typical_color(load: f32) -> gpui_kit::Rgba {
    if load >= 0.8 {
        theme::ALERT
    } else if load >= 0.5 {
        theme::CAUTION
    } else {
        theme::INK_SOFT
    }
}

/// Colour for a single slow buffer: red once it took longer than it lasts.
fn peak_color(load: f32, calm: gpui_kit::Rgba) -> gpui_kit::Rgba {
    if load >= 1.0 {
        theme::ALERT
    } else if load >= 0.75 {
        theme::CAUTION
    } else {
        calm
    }
}

const METER_SIZE: (f32, f32) = (14.0, 13.0);
const GAP: f32 = 6.0;

/// The readout itself: label, a small meter, the typical time, the slowest
/// recent buffer and the buffer's own duration. One element, so that it has
/// one explanation and one click target (the caller says what a click does).
pub fn processing_time(readout: &ProcessingReadout, f: &mut Frame) -> Stateful<Div> {
    let readout = *readout;
    let small_digits = |text: String, color| {
        div()
            .font_family(theme::MONO)
            .text_size(px(theme::SIZE_SMALL))
            .text_color(color)
            .child(text)
    };
    let mut line = kit::text_row()
        .id("processing-time")
        .flex_none()
        .gap(px(GAP))
        .whitespace_nowrap()
        .cursor_pointer()
        .child(kit::caption("Processing time"))
        .child(meter(readout));
    line = if readout.is_running() {
        line.child(
            // Padded so the readout holds still as the digits change. Four
            // characters cover everything below 10 ms, which is where a
            // buffer that is keeping up lives.
            kit::figure_strong(format!("{:>4} ms", millis(readout.time))),
        )
        .child(kit::hint("peak"))
        .child(small_digits(
            format!("{:>4}", millis(readout.peak)),
            peak_color(readout.peak_load(), theme::INK_SOFT),
        ))
        .child(kit::hint("of"))
        .child(small_digits(
            format!("{} ms", millis(readout.buffer)),
            theme::INK_FAINT,
        ))
    } else {
        line.child(kit::hint("stopped"))
    };
    let tooltip = super::top_bar::live_tooltip(f, "tip-processing", readout, explanation);
    line.tooltip(tooltip)
}

/// The box fills from the bottom as the typical buffer takes more of the time
/// there is; the line across it is the slowest recent buffer.
fn meter(readout: ProcessingReadout) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            window.paint_quad(fill(bounds, theme::WELL).corner_radii(px(3.0)));
            if readout.is_running() {
                let inner = Bounds::new(
                    bounds.origin + point(px(1.0), px(1.0)),
                    bounds.size - size(px(2.0), px(2.0)),
                );
                let height = f32::from(inner.size.height);
                let load = readout.load();
                // Never quite empty while audio runs: it shows the engine is
                // alive.
                let filled = (height * load.clamp(0.0, 1.0)).max(1.5);
                window.paint_quad(
                    fill(
                        Bounds::new(
                            point(inner.origin.x, inner.bottom() - px(filled)),
                            size(inner.size.width, px(filled)),
                        ),
                        typical_color(load),
                    )
                    .corner_radii(px(1.0)),
                );
                let peak = readout.peak_load();
                let y = inner.bottom() - px(height * peak.clamp(0.0, 1.0));
                window.paint_quad(fill(
                    Bounds::new(
                        point(inner.origin.x, y - px(0.5)),
                        size(inner.size.width, px(1.0)),
                    ),
                    peak_color(peak, theme::INK),
                ));
            }
            window.paint_quad(quad(
                bounds,
                px(3.0),
                theme::with_alpha(theme::WELL, 0.0),
                px(1.0),
                theme::RING,
                BorderStyle::Solid,
            ));
        },
    )
    .flex_none()
    .w(px(METER_SIZE.0))
    .h(px(METER_SIZE.1))
}

/// What the readout means, with its figures in full.
fn explanation(readout: &ProcessingReadout) -> AnyElement {
    let running = readout.is_running();
    let figures = || {
        let cell = |d: Div| d.h(px(20.0)).flex().items_center().whitespace_nowrap();
        let mono = |text: String| {
            cell(
                div()
                    .font_family(theme::MONO)
                    .text_size(px(theme::SIZE_BODY - 0.5))
                    .text_color(theme::INK)
                    .child(text),
            )
        };
        let dim = |text: String| cell(kit::body(text).text_color(theme::INK_FAINT));
        let label = |text: &'static str| cell(kit::body(text));
        kit::row()
            .items_start()
            .gap(px(12.0))
            .child(
                kit::column()
                    .gap(px(2.0))
                    .child(label("typical"))
                    .child(label("slowest lately"))
                    .child(label("one buffer lasts")),
            )
            .child(
                kit::column()
                    .gap(px(2.0))
                    .child(mono(format!("{:>6} ms", millis(readout.time))))
                    .child(mono(format!("{:>6} ms", millis(readout.peak))))
                    .child(mono(format!("{:>6} ms", millis(readout.buffer)))),
            )
            .child(
                kit::column()
                    .gap(px(2.0))
                    .child(dim(format!(
                        "{:.1} % of the buffer",
                        readout.load() * 100.0
                    )))
                    .child(dim(format!("{:.1} %", readout.peak_load() * 100.0)))
                    .child(dim(format!(
                        "{} samples at {} kHz",
                        readout.frames,
                        readout.sample_rate / 1000.0
                    ))),
            )
    };
    kit::column()
        .gap(px(4.0))
        .child(kit::strong("Processing time"))
        .child(kit::body(
            "How long the engine takes to process one buffer of audio.",
        ))
        .when(running, |this| {
            this.child(div().py(px(4.0)).child(figures()))
                .child(kit::hint(
                    "A buffer that takes longer than it lasts is a dropout.",
                ))
        })
        .when(!running, |this| this.child(kit::hint("Audio is stopped.")))
        .child(kit::hint("Click to show or hide the CPU timeline"))
        .into_any_element()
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
