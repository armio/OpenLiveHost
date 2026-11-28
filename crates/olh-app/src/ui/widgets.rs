//! The audio widgets: the gain and meter at each end of a chain, and the
//! small lights and bars that go with them.

use olh_core::util::{
    gain_db_to_position, gain_to_db, position_to_gain_db, GAIN_MAX_DB, GAIN_MIN_DB,
};

use super::kit::{self, Glyph, Pill};
use super::theme;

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

/// One end of a chain: what it is patched to, its gain, and the level there.
pub struct GainModule<'a> {
    /// `IN` or `OUT`.
    pub label: &'a str,
    /// The gain's full name, for the fine-control panel and screen readers:
    /// "Lead Vox input gain".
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

enum FineEdit {
    Set(f32),
    Learn,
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

/// Width of the disc a power button shows.
const POWER_DISC: f32 = 30.0;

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
    use gpui_kit::{canvas, fill, point, px, size, Bounds, Styled};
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
}
