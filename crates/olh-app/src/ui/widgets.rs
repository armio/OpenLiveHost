//! The audio widgets: the channel fader, the level meter and the small
//! lights and bars that go with them.

use eframe::egui::{
    self, Align2, Color32, Key, Rect, Response, Role, Sense, Stroke, StrokeKind, Ui, WidgetInfo,
};
use olh_core::util::{
    gain_db_to_position as db_to_fader, gain_to_db, position_to_gain_db as fader_to_db,
    GAIN_MAX_DB as MAX_FADER_DB, MIN_DB,
};

use super::kit::{self, Led};
use super::theme;

/// Bottom and top of the meter scale in dBFS.
const METER_FLOOR_DB: f32 = -60.0;
const METER_TOP_DB: f32 = 6.0;

/// Width the fader takes, scale included.
pub const FADER_WIDTH: f32 = 58.0;

/// Format a gain for display.
pub fn db_text(db: f32) -> String {
    if db <= MIN_DB {
        "-inf".to_string()
    } else {
        format!("{db:+.1}")
    }
}

/// What an arrow key does to a fader: one dB, or a tenth with Shift.
pub fn nudge_db(gain_db: f32, up: bool, fine: bool) -> f32 {
    let step = if fine { 0.1 } else { 1.0 };
    // From silence the first step up lands on the bottom of the scale.
    let from = gain_db.max(METER_FLOOR_DB - step);
    let to = if up { from + step } else { from - step };
    if to < METER_FLOOR_DB {
        MIN_DB
    } else {
        to.min(MAX_FADER_DB)
    }
}

/// A vertical fader with a console-style law. Returns the new gain in dB
/// while it is being changed.
///
/// Drag to set the level, hold Shift for fine adjustment, double-click for
/// unity. With keyboard focus the arrow keys move it by one dB (a tenth with
/// Shift) and Home returns it to unity.
pub fn fader(ui: &mut Ui, gain_db: f32, height: f32, name: &str) -> Option<f32> {
    let handle_height = 26.0;
    let (rect, response) =
        ui.allocate_exact_size(egui::vec2(FADER_WIDTH, height), Sense::click_and_drag());
    let travel = (height - handle_height).max(1.0);
    let mut position = db_to_fader(gain_db);
    let mut changed = None;

    if response.double_clicked() {
        changed = Some(0.0);
    } else if response.dragged() {
        let fine = ui.input(|i| i.modifiers.shift);
        let scale = if fine { 0.2 } else { 1.0 };
        position = (position - response.drag_delta().y / travel * scale).clamp(0.0, 1.0);
        changed = Some(fader_to_db(position));
    } else if response.has_focus() {
        let (up, down, home, fine) = ui.input(|i| {
            (
                i.key_pressed(Key::ArrowUp),
                i.key_pressed(Key::ArrowDown),
                i.key_pressed(Key::Home),
                i.modifiers.shift,
            )
        });
        if home {
            changed = Some(0.0);
        } else if up || down {
            changed = Some(nudge_db(gain_db, up, fine));
        }
    }
    if response.clicked() {
        response.request_focus();
    }
    if let Some(db) = changed {
        position = db_to_fader(db);
    }
    let shown = changed.unwrap_or(gain_db);
    response
        .widget_info(|| WidgetInfo::slider(true, f64::from(shown), format!("{name} level, dB")));

    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        let track_x = rect.left() + 14.0;
        let top = rect.top() + handle_height / 2.0;
        let y_of = |pos: f32| top + (1.0 - pos) * travel;

        // The track.
        painter.rect_filled(
            Rect::from_min_max(
                egui::pos2(track_x - 2.5, y_of(1.0) - 2.0),
                egui::pos2(track_x + 2.5, y_of(0.0) + 2.0),
            ),
            2.5,
            theme::WELL,
        );

        // Scale marks, with unity brighter than the rest.
        let marks: &[(f32, &str)] = if height >= 150.0 {
            &[
                (10.0, "+10"),
                (0.0, "0"),
                (-10.0, "10"),
                (-20.0, "20"),
                (-40.0, "40"),
                (-60.0, "60"),
            ]
        } else {
            &[(10.0, "+10"), (0.0, "0"), (-20.0, "20"), (-60.0, "60")]
        };
        for (db, label) in marks {
            let y = y_of(db_to_fader(*db));
            let color = if *db == 0.0 {
                theme::INK
            } else {
                theme::INK_FAINT
            };
            painter.line_segment(
                [egui::pos2(track_x + 15.0, y), egui::pos2(track_x + 20.0, y)],
                Stroke::new(1.0, color),
            );
            painter.text(
                egui::pos2(track_x + 24.0, y),
                Align2::LEFT_CENTER,
                label,
                theme::mono(theme::SIZE_MIN),
                color,
            );
        }

        // The handle: the brightest neutral on the strip.
        let center_y = y_of(position);
        let handle = Rect::from_center_size(
            egui::pos2(track_x, center_y),
            egui::vec2(24.0, handle_height),
        );
        let fill = if response.dragged() || response.hovered() {
            Color32::from_rgb(248, 248, 248)
        } else {
            Color32::from_rgb(214, 214, 214)
        };
        painter.rect_filled(
            handle.translate(egui::vec2(0.0, 1.5)),
            5.0,
            Color32::from_black_alpha(90),
        );
        painter.rect_filled(handle, 5.0, fill);
        let line = if response.dragged() {
            theme::SIGNAL
        } else {
            theme::SIGNAL_INK
        };
        painter.line_segment(
            [
                egui::pos2(handle.left() + 4.0, center_y),
                egui::pos2(handle.right() - 4.0, center_y),
            ],
            Stroke::new(2.0, line),
        );
        if response.has_focus() {
            painter.rect_stroke(
                handle.expand(3.0),
                7.0,
                Stroke::new(1.5, theme::SIGNAL),
                StrokeKind::Inside,
            );
        }
    }

    response.on_hover_text(
        "Drag to set the level\n\
         Shift for fine steps · double-click for 0 dB\n\
         Click it, then use the arrow keys",
    );
    changed
}

fn level_fraction(level: f32) -> f32 {
    db_fraction(gain_to_db(level))
}

fn db_fraction(db: f32) -> f32 {
    ((db - METER_FLOOR_DB) / (METER_TOP_DB - METER_FLOOR_DB)).clamp(0.0, 1.0)
}

/// Width of a meter with `channels` bars.
pub fn meter_width(channels: usize) -> f32 {
    let count = channels.max(1) as f32;
    // Many channels share the room two would take.
    let bar = if channels > 4 { 4.0 } else { 8.0 };
    count * bar + (count - 1.0) * 2.0
}

/// A peak meter with one bar per channel. `levels` and `holds` are linear.
pub fn meter(ui: &mut Ui, levels: &[f32], holds: &[f32], height: f32) {
    let count = levels.len().max(1);
    let bar = if count > 4 { 4.0 } else { 8.0 };
    let gap = 2.0;
    let (rect, _) = ui.allocate_exact_size(egui::vec2(meter_width(count), height), Sense::hover());
    if !ui.is_rect_visible(rect) {
        return;
    }
    let painter = ui.painter();
    let caution_from = db_fraction(-12.0);
    let alert_from = db_fraction(0.0);
    let y_of = |fraction: f32| rect.bottom() - fraction * rect.height();

    for ch in 0..count {
        let left = rect.left() + ch as f32 * (bar + gap);
        let column = Rect::from_min_max(
            egui::pos2(left, rect.top()),
            egui::pos2(left + bar, rect.bottom()),
        );
        painter.rect_filled(column, 2.0, theme::WELL);

        let level = levels.get(ch).copied().unwrap_or(0.0);
        let fraction = level_fraction(level);
        if fraction > 0.0 {
            let segment = |from: f32, to: f32, color: Color32| {
                if fraction > from {
                    painter.rect_filled(
                        Rect::from_min_max(
                            egui::pos2(left, y_of(fraction.min(to))),
                            egui::pos2(left + bar, y_of(from)),
                        ),
                        0.0,
                        color,
                    );
                }
            };
            segment(0.0, caution_from, theme::SIGNAL);
            segment(caution_from, alert_from, theme::CAUTION);
            segment(alert_from, 1.0, theme::ALERT);
        }

        let hold = holds.get(ch).copied().unwrap_or(0.0);
        let hold_fraction = level_fraction(hold);
        if hold_fraction > 0.01 {
            let color = if hold_fraction >= alert_from {
                theme::ALERT
            } else {
                theme::INK
            };
            let y = y_of(hold_fraction);
            painter.line_segment(
                [egui::pos2(left, y), egui::pos2(left + bar, y)],
                Stroke::new(1.5, color),
            );
        }
    }

    // Full scale, marked across all bars.
    let y = y_of(alert_from);
    painter.line_segment(
        [
            egui::pos2(rect.left() - 2.0, y),
            egui::pos2(rect.right() + 2.0, y),
        ],
        Stroke::new(1.0, theme::RING),
    );
}

/// A light that is also a switch: the plugin's power button. `name` says
/// what pressing it does.
pub fn light_button(ui: &mut Ui, light: Led, name: &str) -> Response {
    let (rect, response) = ui.allocate_exact_size(egui::vec2(26.0, 26.0), Sense::click());
    response.widget_info(|| WidgetInfo::labeled(Role::Button, true, name));
    if ui.is_rect_visible(rect) {
        if response.hovered() {
            ui.painter()
                .circle_filled(rect.center(), 12.0, theme::ROW_HOVER);
        }
        if response.has_focus() {
            ui.painter()
                .circle_stroke(rect.center(), 12.0, Stroke::new(1.5, theme::SIGNAL));
        }
        kit::paint_led(ui, rect.center(), light);
    }
    response
        .on_hover_text(name)
        .on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// A thin bar for a load between 0 and 1, with a mark at the recent peak.
pub fn load_bar(ui: &mut Ui, load: f32, peak: f32, color: Color32) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(44.0, 16.0), Sense::hover());
    if !ui.is_rect_visible(rect) {
        return;
    }
    let painter = ui.painter();
    let bar = Rect::from_center_size(rect.center(), egui::vec2(rect.width(), 4.0));
    painter.rect_filled(bar, 2.0, theme::WELL);
    let mut filled = bar;
    filled.set_width((bar.width() * load.clamp(0.0, 1.0)).max(2.0));
    painter.rect_filled(filled, 2.0, color);
    let x = bar.left() + bar.width() * peak.clamp(0.0, 1.0);
    painter.line_segment(
        [
            egui::pos2(x, bar.top() - 2.0),
            egui::pos2(x, bar.bottom() + 2.0),
        ],
        Stroke::new(1.0, theme::INK_SOFT),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn levels_are_written_the_way_a_console_writes_them() {
        assert_eq!(db_text(0.0), "+0.0");
        assert_eq!(db_text(-6.0), "-6.0");
        assert_eq!(db_text(MIN_DB), "-inf");
    }

    #[test]
    fn arrow_keys_move_a_fader_by_a_decibel() {
        assert_eq!(nudge_db(0.0, true, false), 1.0);
        assert_eq!(nudge_db(0.0, false, false), -1.0);
        assert!((nudge_db(-6.0, true, true) - -5.9).abs() < 1e-5);
        // Never past the top of the fader.
        assert_eq!(nudge_db(MAX_FADER_DB, true, false), MAX_FADER_DB);
        // Below the scale is silence, and one step up brings it back.
        assert_eq!(nudge_db(METER_FLOOR_DB, false, false), MIN_DB);
        assert_eq!(nudge_db(MIN_DB, true, false), METER_FLOOR_DB);
    }

    #[test]
    fn wide_chains_get_narrower_bars() {
        assert_eq!(meter_width(1), 8.0);
        assert_eq!(meter_width(2), 18.0);
        assert_eq!(meter_width(8), 46.0);
        assert!(meter_width(8) < 8.0 * 8.0);
    }

    #[test]
    fn the_meter_scale_runs_from_the_floor_to_above_full_scale() {
        assert_eq!(db_fraction(METER_FLOOR_DB), 0.0);
        assert_eq!(db_fraction(METER_TOP_DB), 1.0);
        assert!(db_fraction(0.0) > db_fraction(-12.0));
        assert_eq!(level_fraction(0.0), 0.0);
    }
}
