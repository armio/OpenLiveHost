//! Custom widgets: the channel fader and the level meter.

use eframe::egui::{self, Align2, Color32, FontId, Rect, Sense, Stroke, Ui};
use olh_core::util::{db_to_fader, fader_to_db, gain_to_db, MIN_DB};

use super::theme;

/// Bottom and top of the meter scale in dBFS.
const METER_FLOOR_DB: f32 = -60.0;
const METER_TOP_DB: f32 = 6.0;

/// Format a gain for display.
pub fn db_text(db: f32) -> String {
    if db <= MIN_DB {
        "-inf".to_string()
    } else {
        format!("{db:+.1}")
    }
}

/// A vertical fader with a console-style law. Returns the new gain in dB
/// while it is being moved. Double-click resets to unity; hold Shift for
/// fine adjustment.
pub fn fader(ui: &mut Ui, gain_db: f32, height: f32) -> Option<f32> {
    let width = 44.0;
    let handle_height = 22.0;
    let (rect, response) =
        ui.allocate_exact_size(egui::vec2(width, height), Sense::click_and_drag());
    let travel = (height - handle_height).max(1.0);
    let mut position = db_to_fader(gain_db);
    let mut changed = None;

    if response.double_clicked() {
        changed = Some(0.0);
        position = db_to_fader(0.0);
    } else if response.dragged() {
        let fine = ui.input(|i| i.modifiers.shift);
        let scale = if fine { 0.2 } else { 1.0 };
        position = (position - response.drag_delta().y / travel * scale).clamp(0.0, 1.0);
        changed = Some(fader_to_db(position));
    }

    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        let track_x = rect.left() + 12.0;
        let top = rect.top() + handle_height / 2.0;
        let y_of = |pos: f32| top + (1.0 - pos) * travel;

        // Scale marks.
        for (db, label) in [
            (10.0, "+10"),
            (0.0, "0"),
            (-10.0, "10"),
            (-30.0, "30"),
            (-60.0, "60"),
        ] {
            let y = y_of(db_to_fader(db));
            let color = if db == 0.0 {
                theme::TEXT
            } else {
                theme::TEXT_DIM
            };
            painter.line_segment(
                [egui::pos2(track_x + 6.0, y), egui::pos2(track_x + 11.0, y)],
                Stroke::new(1.0, color),
            );
            painter.text(
                egui::pos2(track_x + 13.0, y),
                Align2::LEFT_CENTER,
                label,
                FontId::proportional(9.5),
                color,
            );
        }

        // Track.
        painter.rect_filled(
            Rect::from_min_max(
                egui::pos2(track_x - 2.0, y_of(1.0)),
                egui::pos2(track_x + 2.0, y_of(0.0)),
            ),
            2.0,
            theme::BACKGROUND,
        );

        // Handle.
        let center_y = y_of(position);
        let handle = Rect::from_center_size(
            egui::pos2(track_x, center_y),
            egui::vec2(20.0, handle_height),
        );
        let fill = if response.dragged() {
            theme::ACCENT
        } else if response.hovered() {
            Color32::from_rgb(200, 205, 215)
        } else {
            Color32::from_rgb(170, 176, 188)
        };
        painter.rect_filled(handle, 3.0, fill);
        painter.line_segment(
            [
                egui::pos2(handle.left() + 3.0, center_y),
                egui::pos2(handle.right() - 3.0, center_y),
            ],
            Stroke::new(1.5, theme::BACKGROUND),
        );
    }

    response.on_hover_text("Drag to set level · Shift for fine · double-click for 0 dB");
    changed
}

fn level_fraction(level: f32) -> f32 {
    let db = gain_to_db(level);
    ((db - METER_FLOOR_DB) / (METER_TOP_DB - METER_FLOOR_DB)).clamp(0.0, 1.0)
}

fn db_fraction(db: f32) -> f32 {
    ((db - METER_FLOOR_DB) / (METER_TOP_DB - METER_FLOOR_DB)).clamp(0.0, 1.0)
}

/// A peak meter with one bar per channel. `levels` and `holds` are linear.
pub fn meter(ui: &mut Ui, levels: &[f32], holds: &[f32], height: f32) {
    let bar = 7.0;
    let gap = 2.0;
    let count = levels.len().max(1);
    let width = count as f32 * bar + (count - 1) as f32 * gap;
    let (rect, _) = ui.allocate_exact_size(egui::vec2(width, height), Sense::hover());
    if !ui.is_rect_visible(rect) {
        return;
    }
    let painter = ui.painter();
    let yellow_from = db_fraction(-12.0);
    let red_from = db_fraction(0.0);
    let y_of = |fraction: f32| rect.bottom() - fraction * rect.height();

    for ch in 0..count {
        let left = rect.left() + ch as f32 * (bar + gap);
        let column = Rect::from_min_max(
            egui::pos2(left, rect.top()),
            egui::pos2(left + bar, rect.bottom()),
        );
        painter.rect_filled(column, 1.5, theme::BACKGROUND);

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
            segment(0.0, yellow_from, theme::GOOD);
            segment(yellow_from, red_from, theme::WARN);
            segment(red_from, 1.0, theme::DANGER);
        }

        let hold = holds.get(ch).copied().unwrap_or(0.0);
        let hold_fraction = level_fraction(hold);
        if hold_fraction > 0.01 {
            let color = if hold_fraction >= red_from {
                theme::DANGER
            } else {
                theme::TEXT
            };
            let y = y_of(hold_fraction);
            painter.line_segment(
                [egui::pos2(left, y), egui::pos2(left + bar, y)],
                Stroke::new(1.5, color),
            );
        }
    }

    // 0 dBFS reference line across all bars.
    let y = y_of(red_from);
    painter.line_segment(
        [egui::pos2(rect.left(), y), egui::pos2(rect.right(), y)],
        Stroke::new(1.0, theme::BORDER),
    );
}

/// A small horizontal load bar (0..1, turns red near overload). Clicking it
/// is how the CPU timeline is shown and hidden.
pub fn load_bar(ui: &mut Ui, load: f32, peak: f32) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(egui::vec2(70.0, 12.0), Sense::click());
    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        painter.rect_filled(rect, 2.0, theme::BACKGROUND);
        let color = if load > 0.8 {
            theme::DANGER
        } else if load > 0.5 {
            theme::WARN
        } else {
            theme::GOOD
        };
        let mut filled = rect;
        filled.set_width(rect.width() * load.clamp(0.0, 1.0));
        painter.rect_filled(filled, 2.0, color);
        let x = rect.left() + rect.width() * peak.clamp(0.0, 1.0);
        painter.line_segment(
            [egui::pos2(x, rect.top()), egui::pos2(x, rect.bottom())],
            Stroke::new(1.0, theme::TEXT),
        );
    }
    response.on_hover_text(format!(
        "DSP load {:.0} % (recent peak {:.0} %) · click for the timeline",
        load * 100.0,
        peak * 100.0
    ))
}

/// A small round indicator light.
pub fn dot(ui: &mut Ui, color: Color32) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(egui::vec2(12.0, 16.0), Sense::hover());
    if ui.is_rect_visible(rect) {
        ui.painter().circle_filled(rect.center(), 4.5, color);
    }
    response
}

/// A round indicator that can be clicked (the plugin power button).
pub fn dot_button(ui: &mut Ui, color: Color32) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(egui::vec2(16.0, 20.0), Sense::click());
    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        painter.circle_filled(rect.center(), 5.0, color);
        if response.hovered() {
            painter.circle_stroke(rect.center(), 7.0, Stroke::new(1.0, theme::TEXT));
        }
    }
    response
}

/// A right-pointing triangle marking the current item in a list.
pub fn play_marker(ui: &mut Ui, color: Option<Color32>) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(12.0, 20.0), Sense::hover());
    if let Some(color) = color {
        if ui.is_rect_visible(rect) {
            let c = rect.center();
            ui.painter().add(egui::Shape::convex_polygon(
                vec![
                    egui::pos2(c.x - 4.0, c.y - 5.0),
                    egui::pos2(c.x + 5.0, c.y),
                    egui::pos2(c.x - 4.0, c.y + 5.0),
                ],
                color,
                Stroke::NONE,
            ));
        }
    }
}
