//! The audio widgets: the gain and meter at each end of a chain, and the
//! small lights and bars that go with them.

use eframe::egui::{
    self, Align2, Button, Color32, FontId, Key, Painter, Rect, Response, RichText, Role, Sense,
    Stroke, Ui, WidgetInfo,
};
use olh_core::util::{
    gain_db_to_position, gain_to_db, position_to_gain_db, GAIN_MAX_DB, GAIN_MIN_DB,
};

use super::kit::{self, Icon, Pill};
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

/// A peak meter with one horizontal bar per channel, drawn into `rect`.
/// `levels` and `holds` are linear.
pub fn meter_bars(painter: &Painter, rect: Rect, channels: usize, levels: &[f32], holds: &[f32]) {
    let count = channels.max(1);
    let (bar, gap) = bar_layout(count, rect.height());
    let used = count as f32 * bar + (count - 1) as f32 * gap;
    let top = rect.center().y - used / 2.0;
    let caution_from = db_fraction(-12.0);
    let alert_from = db_fraction(0.0);
    let x_of = |fraction: f32| rect.left() + fraction * rect.width();

    for ch in 0..count {
        let y = top + ch as f32 * (bar + gap);
        let row = Rect::from_min_max(
            egui::pos2(rect.left(), y),
            egui::pos2(rect.right(), y + bar),
        );
        painter.rect_filled(row, bar / 2.0, theme::WELL);

        let fraction = level_fraction(levels.get(ch).copied().unwrap_or(0.0));
        if fraction > 0.0 {
            let segment = |from: f32, to: f32, color: Color32| {
                if fraction > from {
                    painter.rect_filled(
                        Rect::from_min_max(
                            egui::pos2(x_of(from), y),
                            egui::pos2(x_of(fraction.min(to)), y + bar),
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

        let hold = level_fraction(holds.get(ch).copied().unwrap_or(0.0));
        if hold > 0.01 {
            let color = if hold >= alert_from {
                theme::ALERT
            } else {
                theme::INK
            };
            let x = x_of(hold).min(rect.right() - 1.0);
            painter.line_segment(
                [egui::pos2(x, y), egui::pos2(x, y + bar)],
                Stroke::new(1.5, color),
            );
        }
    }

    // Full scale, marked across all bars.
    let x = x_of(alert_from);
    painter.line_segment(
        [egui::pos2(x, top - 2.0), egui::pos2(x, top + used + 2.0)],
        Stroke::new(1.0, theme::RING),
    );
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

/// What the user did to a [`GainModule`].
pub struct GainResponse {
    /// The new gain in dB, if it was changed.
    pub gain: Option<f32>,
    /// MIDI learn was asked for.
    pub learn: bool,
    /// The part that shows the patch. It is a button: hang the list of
    /// places to patch to on it.
    pub patch: Response,
}

/// The gain module. Call it inside `ui.push_id`, one per chain end.
///
/// * Drag sideways anywhere on it to change the gain (Shift for fine).
/// * Press the figure for fine steps, unity and MIDI learn.
/// * With the keyboard on the figure, the arrow keys step by one dB (a tenth
///   with Shift) and Home returns to unity.
/// * Press the patch to choose where it is connected.
pub fn gain_module(ui: &mut Ui, module: GainModule<'_>) -> GainResponse {
    let width = ui.available_width();
    let (rect, body) = ui.allocate_exact_size(egui::vec2(width, GAIN_MODULE_HEIGHT), Sense::DRAG);
    let id = ui.scope_id();
    let mut gain = None;
    let mut learn = false;

    // The two buttons along the top.
    let value_width = 92.0_f32.min(width / 2.0);
    let top = Rect::from_min_size(rect.min, egui::vec2(width, theme::TOUCH));
    let (patch_rect, value_rect) = top.split_left_right_at_x(top.right() - value_width);
    let patch = ui.interact(patch_rect, id.with("patch"), Sense::click());
    let value = ui.interact(value_rect, id.with("value"), Sense::click());
    let (label, patch_text) = (module.label, module.patch);
    patch.widget_info(|| WidgetInfo::labeled(Role::Button, true, format!("{label}: {patch_text}")));

    // Dragging: the position is kept unrounded for as long as the drag
    // lasts, so slow movements add up instead of being rounded away.
    let raw_id = id.with("raw");
    if body.drag_started() {
        let start = gain_db_to_position(module.gain_db);
        ui.data_mut(|d| d.insert_temp(raw_id, start));
    }
    if body.dragged() {
        let scale = if ui.input(|i| i.modifiers.shift) {
            FINE
        } else {
            1.0
        };
        let start = gain_db_to_position(module.gain_db);
        let raw: f32 = ui.data(|d| d.get_temp(raw_id)).unwrap_or(start);
        let raw = (raw + body.drag_delta().x / GAIN_TRAVEL * scale).clamp(0.0, 1.0);
        ui.data_mut(|d| d.insert_temp(raw_id, raw));
        let db = snap_db(position_to_gain_db(raw));
        if db != module.gain_db {
            gain = Some(db);
        }
    }

    // The keyboard, while the figure has it: pressing the figure gives it
    // the keyboard, and so does Tab. The arrow keys belong to the gain then,
    // not to moving the focus on to the next control.
    if value.clicked() {
        value.request_focus();
    }
    if value.has_focus() {
        ui.memory_mut(|memory| {
            memory.set_focus_lock_filter(
                value.id,
                egui::EventFilter {
                    horizontal_arrows: true,
                    vertical_arrows: true,
                    ..Default::default()
                },
            );
        });
        let (up, down, home, fine) = ui.input(|i| {
            (
                i.key_pressed(Key::ArrowUp) || i.key_pressed(Key::ArrowRight),
                i.key_pressed(Key::ArrowDown) || i.key_pressed(Key::ArrowLeft),
                i.key_pressed(Key::Home),
                i.modifiers.shift,
            )
        });
        let step = if fine { 0.1 } else { 1.0 };
        if home {
            gain = Some(0.0);
        } else if up {
            gain = Some(nudge_db(module.gain_db, step));
        } else if down {
            gain = Some(nudge_db(module.gain_db, -step));
        }
    }

    // Fine control, on the figure.
    // A panel of buttons, not a menu: it keeps the app's own button style
    // and stays open while its buttons are pressed.
    egui::Popup::from_toggle_button_response(&value)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .show(|ui| {
            let shown = gain.unwrap_or(module.gain_db);
            if let Some(edit) = fine_panel(ui, module.name, shown) {
                match edit {
                    FineEdit::Set(db) => gain = Some(db),
                    FineEdit::Learn => {
                        learn = true;
                        ui.close();
                    }
                }
            }
        });

    let shown = gain.unwrap_or(module.gain_db);
    let name = module.name;
    value.widget_info(|| WidgetInfo::slider(true, f64::from(shown), format!("{name}, dB")));

    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        let radius = f32::from(theme::RADIUS_GROUP);
        let active = body.dragged();
        painter.rect_filled(rect, radius, theme::ROW);

        // Each button lifts on its own under the pointer.
        for (zone, response) in [(patch_rect, &patch), (value_rect, &value)] {
            let fill = if response.is_pointer_button_down_on() {
                Some(theme::RING)
            } else if response.hovered() || egui::Popup::is_id_open(ui.ctx(), popup_id(response)) {
                Some(theme::ROW_HOVER)
            } else {
                None
            };
            if let Some(fill) = fill {
                painter.rect_filled(zone.shrink(4.0), radius - 4.0, fill);
            }
        }

        // The patch: label, where it goes, and a mark that it opens a list.
        let middle = top.center().y;
        let left = rect.left() + 12.0;
        let caption = painter.text(
            egui::pos2(left, middle),
            Align2::LEFT_CENTER,
            module.label,
            theme::semibold(theme::SIZE_CAPTION),
            theme::INK_FAINT,
        );
        let chevron_room = 16.0;
        let text_left = caption.right() + 8.0;
        let text_color = if module.patched {
            theme::INK
        } else {
            theme::INK_QUIET
        };
        let clip = Rect::from_min_max(
            egui::pos2(text_left, top.top()),
            egui::pos2(patch_rect.right() - chevron_room - 4.0, top.bottom()),
        );
        let text = painter.with_clip_rect(clip).text(
            egui::pos2(text_left, middle),
            Align2::LEFT_CENTER,
            module.patch,
            FontId::proportional(theme::SIZE_BODY),
            text_color,
        );
        kit::paint_icon(
            painter,
            egui::pos2(text.right().min(clip.right()) + 10.0, middle),
            Icon::Chevron,
            theme::INK_FAINT,
        );

        // The figure.
        painter.text(
            egui::pos2(rect.right() - 12.0, middle),
            Align2::RIGHT_CENTER,
            format!("{} dB", db_text(shown)),
            theme::mono_medium(theme::SIZE_BODY),
            theme::INK,
        );

        // Where the gain stands: a line with unity in the middle.
        let track = egui::Rangef::new(rect.left() + 12.0, rect.right() - 12.0);
        let y = rect.top() + 51.0;
        let x_of = |position: f32| track.min + position * track.span();
        let (unity, thumb) = (x_of(0.5), x_of(gain_db_to_position(shown)));
        painter.line_segment(
            [egui::pos2(track.min, y), egui::pos2(track.max, y)],
            Stroke::new(2.0, theme::RING),
        );
        painter.line_segment(
            [egui::pos2(unity, y), egui::pos2(thumb, y)],
            Stroke::new(2.0, theme::INK),
        );
        painter.line_segment(
            [egui::pos2(unity, y - 5.0), egui::pos2(unity, y + 5.0)],
            Stroke::new(1.5, theme::INK_FAINT),
        );
        if active {
            painter.circle_filled(egui::pos2(thumb, y), 10.0, theme::INK.gamma_multiply(0.16));
        }
        painter.circle_filled(egui::pos2(thumb, y), 5.0, theme::INK);

        // The level after this gain.
        let meter = Rect::from_min_max(
            egui::pos2(track.min, rect.bottom() - 9.0 - METER_HEIGHT),
            egui::pos2(track.max, rect.bottom() - 9.0),
        );
        meter_bars(painter, meter, module.channels, module.levels, module.holds);
    }
    kit::focus_ring_on(ui, &value, value_rect.shrink(4.0), 6.0);
    kit::focus_ring_on(ui, &patch, patch_rect.shrink(4.0), 6.0);

    body.on_hover_cursor(egui::CursorIcon::ResizeHorizontal);
    value
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text(
            "Drag sideways to set the gain · Shift for fine steps\n\
             Press for fine steps, unity and MIDI learn",
        );
    GainResponse {
        gain,
        learn,
        patch: patch.on_hover_cursor(egui::CursorIcon::PointingHand),
    }
}

/// The id of the popup hung on a response.
fn popup_id(response: &Response) -> egui::Id {
    egui::Popup::default_response_id(response)
}

enum FineEdit {
    Set(f32),
    Learn,
}

/// The panel that opens on a gain's figure: steps a finger can hit.
fn fine_panel(ui: &mut Ui, name: &str, gain_db: f32) -> Option<FineEdit> {
    let mut edit = None;
    ui.set_width(5.0 * 52.0 + 4.0 * 6.0);
    ui.spacing_mut().item_spacing.y = 6.0;
    ui.label(kit::caption(name));
    ui.label(
        RichText::new(format!("{} dB", db_text(gain_db)))
            .font(theme::mono_medium(theme::SIZE_TITLE))
            .color(theme::INK),
    );
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        for (label, delta) in [("−1", -1.0), ("−0.1", -0.1)] {
            if step(ui, label).clicked() {
                edit = Some(FineEdit::Set(nudge_db(gain_db, delta)));
            }
        }
        if step(ui, "0 dB")
            .on_hover_text("Unity: neither louder nor quieter")
            .clicked()
        {
            edit = Some(FineEdit::Set(0.0));
        }
        for (label, delta) in [("+0.1", 0.1), ("+1", 1.0)] {
            if step(ui, label).clicked() {
                edit = Some(FineEdit::Set(nudge_db(gain_db, delta)));
            }
        }
    });
    if Pill::new("MIDI learn")
        .min_width(ui.available_width())
        .show(ui)
        .on_hover_text("Assign a MIDI control to this gain")
        .clicked()
    {
        edit = Some(FineEdit::Learn);
    }
    edit
}

fn step(ui: &mut Ui, label: &str) -> Response {
    ui.add(
        Button::new(RichText::new(label).font(theme::mono(theme::SIZE_BODY)))
            .min_size(egui::vec2(52.0, theme::TOUCH)),
    )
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

/// A plugin's power button: the bypass switch. `name` says what pressing it
/// does. The button is drawn as a recessed disc so it reads as something to
/// press; what is pressed is a fingertip across.
///
/// A button that cannot be used (the whole chain is bypassed) keeps its
/// place and shows its symbol as a ghost.
pub fn power_button(ui: &mut Ui, power: Power, name: &str, enabled: bool) -> Response {
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, response) = ui.allocate_exact_size(egui::vec2(theme::TOUCH, theme::TOUCH), sense);
    let on = power == Power::On;
    response.widget_info(|| WidgetInfo::selected(Role::Switch, enabled, on, name));
    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        let center = rect.center();
        let disc = POWER_DISC / 2.0;
        let fill = if !enabled {
            theme::WELL
        } else if response.is_pointer_button_down_on() {
            theme::RING
        } else if response.hovered() {
            theme::ROW_HOVER
        } else {
            theme::WELL
        };
        painter.circle_filled(center, disc, fill);
        let color = match power {
            _ if !enabled => theme::INK_GHOST,
            Power::On => theme::SIGNAL,
            Power::Bypassed => theme::INK_QUIET,
            Power::Pending => theme::INK_FAINT,
            Power::Fault => theme::ALERT,
        };
        if on {
            // Lit, like a light.
            painter.circle_filled(center, disc - 3.0, theme::SIGNAL.gamma_multiply(0.10));
        }
        paint_power_symbol(painter, center, 6.0, Stroke::new(2.0, color));
        if response.has_focus() {
            painter.circle_stroke(center, disc + 2.5, Stroke::new(1.5, theme::SIGNAL));
        }
    }
    let response = response.on_hover_text(name);
    if enabled {
        response.on_hover_cursor(egui::CursorIcon::PointingHand)
    } else {
        response
    }
}

/// Width of the disc a power button shows.
const POWER_DISC: f32 = 30.0;

/// The power symbol: a ring open at the top, and a stroke through the gap.
pub fn paint_power_symbol(painter: &Painter, center: egui::Pos2, radius: f32, stroke: Stroke) {
    let points: Vec<egui::Pos2> = (0..=24)
        .map(|i| {
            // From 35 degrees right of the top, round the bottom, to 35
            // degrees left of it.
            let degrees = 35.0 + 290.0 * i as f32 / 24.0;
            let angle = degrees.to_radians();
            center + egui::vec2(angle.sin(), -angle.cos()) * radius
        })
        .collect();
    painter.add(egui::Shape::line(points, stroke));
    painter.line_segment(
        [
            center - egui::vec2(0.0, radius + 1.5),
            center - egui::vec2(0.0, radius * 0.25),
        ],
        stroke,
    );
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
