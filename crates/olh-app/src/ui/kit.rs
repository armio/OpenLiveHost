//! The parts every screen is built from: cards, captions, lights, buttons.
//!
//! Screens should not paint their own versions of these. If a screen needs
//! something this file lacks, it belongs here first.

use eframe::egui::{
    self, Align, Color32, CornerRadius, DragValue, FontId, Frame, Layout, Margin, Rect, Response,
    RichText, Role, Sense, Stroke, StrokeKind, TextEdit, Ui, Vec2, WidgetInfo,
};

use super::theme;

// --- text -------------------------------------------------------------------

/// A section label: small capitals, spaced, quiet.
pub fn caption(text: impl AsRef<str>) -> RichText {
    RichText::new(text.as_ref().to_uppercase())
        .font(theme::semibold(theme::SIZE_CAPTION))
        .extra_letter_spacing(0.6)
        .color(theme::INK_FAINT)
}

/// The name of the thing a card or dialog is about.
pub fn heading(text: impl Into<String>) -> RichText {
    RichText::new(text)
        .font(theme::semibold(theme::SIZE_HEADING))
        .color(theme::INK)
}

/// The one title on screen.
pub fn title(text: impl Into<String>) -> RichText {
    RichText::new(text)
        .font(theme::semibold(theme::SIZE_TITLE))
        .color(theme::INK)
}

/// Body text that should stand out a little.
pub fn strong(text: impl Into<String>) -> RichText {
    RichText::new(text)
        .font(theme::medium(theme::SIZE_BODY))
        .color(theme::INK)
}

/// A hint or explanation.
pub fn hint(text: impl Into<String>) -> RichText {
    RichText::new(text)
        .size(theme::SIZE_SMALL)
        .color(theme::INK_FAINT)
}

/// A figure: fixed-width digits.
pub fn figure(text: impl Into<String>) -> RichText {
    RichText::new(text)
        .font(theme::mono(theme::SIZE_BODY - 0.5))
        .color(theme::INK)
}

// --- surfaces ---------------------------------------------------------------

/// The frame of a card.
pub fn card_frame() -> Frame {
    Frame::new()
        .fill(theme::CARD)
        .stroke(Stroke::new(1.0, theme::HAIRLINE))
        .corner_radius(CornerRadius::same(theme::RADIUS_CARD))
        .inner_margin(Margin::same(theme::PAD))
}

/// A panel that is nothing but a place to put cards.
pub fn ground_frame(margin: Margin) -> Frame {
    Frame::new().fill(theme::GROUND).inner_margin(margin)
}

/// A card that fills the space it is given.
pub fn card<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> R {
    card_frame()
        .show(ui, |ui| {
            ui.set_min_size(ui.available_size());
            add(ui)
        })
        .inner
}

/// A titled group inside a dialog.
pub fn section(ui: &mut Ui, title: &str, add: impl FnOnce(&mut Ui)) {
    ui.label(caption(title));
    ui.add_space(2.0);
    Frame::new()
        .fill(theme::ROW_QUIET)
        .corner_radius(CornerRadius::same(theme::RADIUS_GROUP))
        .inner_margin(Margin::same(12))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add(ui);
        });
    ui.add_space(8.0);
}

/// How loud a notice is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tone {
    /// Worth knowing.
    Neutral,
    /// Worth a look.
    Caution,
    /// Wrong now.
    Alert,
}

impl Tone {
    pub fn color(self) -> Color32 {
        match self {
            Tone::Neutral => theme::RING_LOUD,
            Tone::Caution => theme::CAUTION,
            Tone::Alert => theme::ALERT,
        }
    }
}

/// A box for news that matters: a full ring where a card has only a hairline.
pub fn notice(ui: &mut Ui, tone: Tone, add: impl FnOnce(&mut Ui)) {
    let color = tone.color();
    let (fill, stroke) = match tone {
        Tone::Neutral => (theme::ROW_QUIET, theme::RING),
        _ => (color.gamma_multiply(0.12), color.gamma_multiply(0.7)),
    };
    Frame::new()
        .fill(fill)
        .stroke(Stroke::new(1.0, stroke))
        .corner_radius(CornerRadius::same(theme::RADIUS_GROUP))
        .inner_margin(Margin::symmetric(12, 8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add(ui);
        });
}

/// What a list shows when it has nothing in it: what belongs here and how to
/// put it there.
/// A line across a list with a few words in its middle, marking where
/// something changes in it.
pub fn labeled_rule(ui: &mut Ui, text: &str) -> Response {
    let (rect, response) =
        ui.allocate_exact_size(Vec2::new(ui.available_width(), 14.0), Sense::hover());
    let painter = ui.painter();
    let galley = painter.layout_no_wrap(
        text.to_uppercase(),
        theme::semibold(theme::SIZE_CAPTION),
        theme::INK_SOFT,
    );
    let size = galley.size();
    let left = rect.center().x - size.x / 2.0;
    let y = rect.center().y;
    let gap = 6.0;
    let stroke = Stroke::new(1.0, theme::RING);
    painter.hline(rect.left()..=left - gap, y, stroke);
    painter.hline(left + size.x + gap..=rect.right(), y, stroke);
    painter.galley(egui::pos2(left, y - size.y / 2.0), galley, theme::INK_SOFT);
    response.widget_info(|| WidgetInfo::labeled(Role::Label, true, text));
    response
}

/// A thin bar for how far something that takes a while has got, from 0 to
/// 1. `spoken` says the same in words.
pub fn progress_bar(ui: &mut Ui, fraction: f32, spoken: &str) -> Response {
    let (rect, response) =
        ui.allocate_exact_size(Vec2::new(ui.available_width(), 4.0), Sense::hover());
    let painter = ui.painter();
    painter.rect_filled(rect, CornerRadius::same(2), theme::WELL);
    let mut done = rect;
    done.set_width(rect.width() * fraction.clamp(0.0, 1.0));
    painter.rect_filled(done, CornerRadius::same(2), theme::INK_SOFT);
    response.widget_info(|| WidgetInfo::labeled(Role::ProgressIndicator, true, spoken));
    response
}

pub fn empty_state(ui: &mut Ui, title: &str, body: &str) {
    ui.add_space(6.0);
    ui.label(
        RichText::new(title)
            .font(theme::medium(theme::SIZE_BODY))
            .color(theme::INK_SOFT),
    );
    ui.add(egui::Label::new(hint(body)).wrap());
}

/// Lay `add` out left to right, flush with the right edge of what is left
/// of the row.
///
/// The width it needs is only known once it has been laid out, so each frame
/// uses the width measured in the one before. The first frame only measures.
pub fn right_aligned(ui: &mut Ui, id_salt: &str, add: impl FnOnce(&mut Ui)) {
    let id = ui.scope_id().with(id_salt);
    let measured: Option<f32> = ui.data(|data| data.get_temp(id));
    let available = ui.available_rect_before_wrap();
    let width = measured.unwrap_or(available.width()).min(available.width());
    let rect = Rect::from_min_max(
        egui::pos2(available.right() - width, available.top()),
        available.max,
    );
    let mut builder = egui::UiBuilder::new()
        .max_rect(rect)
        .layout(Layout::left_to_right(Align::Center));
    if measured.is_none() {
        builder = builder.invisible();
    }
    let mut child = ui.new_child(builder);
    add(&mut child);
    let used = child.min_rect().width();
    ui.data_mut(|data| data.insert_temp(id, used));
    if measured.is_none_or(|width| (width - used).abs() > 0.5) {
        ui.ctx().request_repaint();
    }
    ui.allocate_rect(rect, Sense::hover());
}

// --- lights -----------------------------------------------------------------

/// A status light. Its meaning is always written next to it as well.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Led {
    /// Live, connected, in the signal path.
    On,
    /// Present but not in play: a hollow ring.
    Off,
    /// Working on it: pulses.
    Pending,
    /// Worth a look.
    Caution,
    /// Wrong now.
    Alert,
}

/// Paint a light centred on `center`.
pub fn paint_led(ui: &Ui, center: egui::Pos2, led: Led) {
    let painter = ui.painter();
    let lit = |color: Color32| {
        painter.circle_filled(center, 6.5, color.gamma_multiply(0.16));
        painter.circle_filled(center, 4.0, color);
    };
    match led {
        Led::On => lit(theme::SIGNAL),
        Led::Caution => lit(theme::CAUTION),
        Led::Alert => lit(theme::ALERT),
        Led::Off => {
            painter.circle_stroke(center, 3.5, Stroke::new(1.5, theme::INK_QUIET));
        }
        Led::Pending => {
            // Brightens and dims, never blinks off: 0.55 to 1 over 1.6 s.
            let phase = (ui.input(|i| i.time) / 1.6 * std::f64::consts::TAU).sin() as f32;
            let strength = 0.775 + 0.225 * phase;
            painter.circle_filled(center, 4.0, theme::INK.gamma_multiply(strength));
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_millis(50));
        }
    }
}

/// A light on its own line of text.
pub fn led(ui: &mut Ui, led: Led) -> Response {
    let (rect, response) = ui.allocate_exact_size(egui::vec2(14.0, 16.0), Sense::hover());
    if ui.is_rect_visible(rect) {
        paint_led(ui, rect.center(), led);
    }
    response
}

/// A titled status light: what it is about, the light, and the word for its
/// state. The word carries the meaning; the colour only repeats it.
pub fn status_light(ui: &mut Ui, title: &str, light: Led, word: &str) -> Response {
    status_block(ui, title, &format!("{title}: {word}"), |ui| {
        led(ui, light);
        ui.label(status_word(word));
    })
}

/// The word of a status light.
pub fn status_word(word: &str) -> RichText {
    RichText::new(word)
        .font(theme::medium(theme::SIZE_BODY))
        .color(theme::INK)
}

/// A titled status readout whose line is built by the caller. `spoken` is
/// the whole of it in words, for screen readers.
pub fn status_block(
    ui: &mut Ui,
    title: &str,
    spoken: &str,
    add_line: impl FnOnce(&mut Ui),
) -> Response {
    let inner = ui.vertical(|ui| {
        ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
        ui.spacing_mut().item_spacing.y = 2.0;
        ui.label(caption(title));
        text_row(ui, |ui| {
            ui.spacing_mut().item_spacing.x = 5.0;
            add_line(ui);
        });
    });
    // One widget to hover and to press, whatever it is made of, and a
    // fingertip high however short its two lines are.
    let drawn = inner.response.rect;
    let pressed = Rect::from_center_size(
        drawn.center(),
        egui::vec2(drawn.width(), drawn.height().max(theme::TOUCH)),
    );
    let response = ui.interact(
        pressed,
        ui.scope_id().with(("status-light", title)),
        Sense::click(),
    );
    response.widget_info(|| WidgetInfo::labeled(Role::Button, true, spoken));
    if response.hovered() || response.has_focus() {
        let rect = drawn.expand2(egui::vec2(6.0, 3.0));
        ui.painter().rect_stroke(
            rect,
            theme::RADIUS_ROW,
            Stroke::new(
                1.0,
                if response.has_focus() {
                    theme::SIGNAL
                } else {
                    theme::RING
                },
            ),
            StrokeKind::Inside,
        );
    }
    response
}

// --- buttons ----------------------------------------------------------------

/// What a button is for decides how it looks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// The one lit action on a surface. Unlit until it can be used.
    Signal,
    /// An ordinary action: glass.
    Glass,
    /// The commit of something that cannot be undone: solid ink.
    Ink,
    /// A minor action: words only.
    Ghost,
    /// A state that is on and should not be missed (an engaged mute).
    Alert,
    /// A state that is on and worth a look (a bypassed chain).
    Caution,
}

/// A pill-shaped button.
pub struct Pill<'a> {
    text: &'a str,
    detail: Option<&'a str>,
    kind: Kind,
    height: f32,
    min_width: f32,
    enabled: bool,
    font: Option<FontId>,
}

impl<'a> Pill<'a> {
    pub fn new(text: &'a str) -> Self {
        Self {
            text,
            detail: None,
            kind: Kind::Glass,
            height: theme::CONTROL_HEIGHT,
            min_width: 0.0,
            enabled: true,
            font: None,
        }
    }

    pub fn kind(mut self, kind: Kind) -> Self {
        self.kind = kind;
        self
    }

    /// A second, quieter piece of text after the label.
    pub fn detail(mut self, detail: &'a str) -> Self {
        self.detail = Some(detail);
        self
    }

    pub fn height(mut self, height: f32) -> Self {
        self.height = height;
        self
    }

    pub fn min_width(mut self, width: f32) -> Self {
        self.min_width = width;
        self
    }

    pub fn enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }

    pub fn font(mut self, font: FontId) -> Self {
        self.font = Some(font);
        self
    }

    pub fn show(self, ui: &mut Ui) -> Response {
        let font = self.font.clone().unwrap_or_else(|| match self.kind {
            Kind::Ghost => FontId::proportional(theme::SIZE_SMALL),
            Kind::Signal | Kind::Ink | Kind::Alert | Kind::Caution => {
                theme::semibold(theme::SIZE_BODY)
            }
            Kind::Glass => theme::medium(theme::SIZE_BODY),
        });
        let padding = if self.kind == Kind::Ghost { 6.0 } else { 14.0 };
        let label = ui
            .painter()
            .layout_no_wrap(self.text.to_owned(), font, Color32::PLACEHOLDER);
        let detail_font = FontId::proportional(theme::SIZE_BODY);
        let detail_width = self.detail.map_or(0.0, |detail| {
            ui.painter()
                .layout_no_wrap(detail.to_owned(), detail_font.clone(), Color32::PLACEHOLDER)
                .size()
                .x
                + 10.0
        });
        let natural = label.size().x + detail_width + 2.0 * padding;
        let width = natural.max(self.min_width);
        let sense = if self.enabled {
            Sense::click()
        } else {
            Sense::hover()
        };
        let (rect, response) = ui.allocate_exact_size(egui::vec2(width, self.height), sense);
        let text = self.text;
        let enabled = self.enabled;
        response.widget_info(|| WidgetInfo::labeled(Role::Button, enabled, text));

        if ui.is_rect_visible(rect) {
            let hovered = response.hovered() && self.enabled;
            let pressed = response.is_pointer_button_down_on() && self.enabled;
            let (fill, ink) = match (self.kind, self.enabled) {
                // Not ready is unlit glass, never a dimmed signal.
                (Kind::Signal, false) => (theme::ROW, theme::INK_FAINT),
                (Kind::Signal, true) => (theme::SIGNAL, theme::SIGNAL_INK),
                (Kind::Alert, _) => (theme::ALERT, theme::SIGNAL_INK),
                (Kind::Caution, _) => (theme::CAUTION, theme::SIGNAL_INK),
                (Kind::Ink, true) => (theme::INK, theme::SIGNAL_INK),
                (Kind::Ink, false) => (theme::ROW, theme::INK_FAINT),
                (Kind::Glass, true) if hovered => (theme::ROW_HOVER, theme::INK),
                (Kind::Glass, true) => (theme::ROW, theme::INK_SOFT),
                (Kind::Glass, false) => (theme::ROW_QUIET, theme::INK_FAINT),
                (Kind::Ghost, true) if hovered => (Color32::TRANSPARENT, theme::INK),
                (Kind::Ghost, true) => (Color32::TRANSPARENT, theme::INK_QUIET),
                (Kind::Ghost, false) => (Color32::TRANSPARENT, theme::INK_GHOST),
            };
            let fill = if pressed {
                fill.gamma_multiply(0.85)
            } else {
                fill
            };
            let radius = self.height / 2.0;
            let painter = ui.painter();
            if self.kind == Kind::Signal && self.enabled && hovered {
                // The lit button blooms a little under the pointer.
                painter.rect_filled(
                    rect.expand(3.0),
                    radius + 3.0,
                    theme::SIGNAL.gamma_multiply(0.14),
                );
            }
            painter.rect_filled(rect, radius, fill);
            if response.has_focus() {
                // An ink ring on a lit fill, the signal everywhere else.
                let color = match self.kind {
                    Kind::Signal | Kind::Alert | Kind::Caution | Kind::Ink => theme::INK,
                    _ => theme::SIGNAL,
                };
                painter.rect_stroke(
                    rect.expand(2.5),
                    radius + 2.5,
                    Stroke::new(1.5, color),
                    StrokeKind::Inside,
                );
            }
            let content = label.size().x + detail_width;
            let mut x = rect.center().x - content / 2.0;
            let label_size = label.size();
            painter.galley_with_override_text_color(
                egui::pos2(x, rect.center().y - label_size.y / 2.0),
                label,
                ink,
            );
            x += label_size.x + 10.0;
            if let Some(detail) = self.detail {
                let clip = Rect::from_min_max(
                    egui::pos2(x, rect.top()),
                    egui::pos2(rect.right() - padding, rect.bottom()),
                );
                let galley = painter.layout_no_wrap(detail.to_owned(), detail_font, ink);
                painter.with_clip_rect(clip).galley(
                    egui::pos2(x, rect.center().y - galley.size().y / 2.0),
                    galley,
                    ink,
                );
            }
        }
        if self.enabled {
            response.on_hover_cursor(egui::CursorIcon::PointingHand)
        } else {
            response
        }
    }
}

/// The small drawn symbols. Drawn, not typed, so they look the same on every
/// machine whatever fonts it has.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Icon {
    /// Three dots: more actions.
    More,
    Plus,
    Minus,
    Search,
    /// A small arrow pointing down: this opens a list.
    Chevron,
    /// Small arrows pointing left and right: the one before, the one after;
    /// pointing right, also a folder that is closed.
    Left,
    Right,
    /// An arrow bending into a line: a signal that comes in from the side.
    Sidechain,
}

pub fn paint_icon(painter: &egui::Painter, center: egui::Pos2, icon: Icon, color: Color32) {
    let stroke = Stroke::new(1.5, color);
    match icon {
        Icon::More => {
            for dx in [-5.0, 0.0, 5.0] {
                painter.circle_filled(center + egui::vec2(dx, 0.0), 1.5, color);
            }
        }
        Icon::Plus => {
            painter.line_segment(
                [center - egui::vec2(5.0, 0.0), center + egui::vec2(5.0, 0.0)],
                stroke,
            );
            painter.line_segment(
                [center - egui::vec2(0.0, 5.0), center + egui::vec2(0.0, 5.0)],
                stroke,
            );
        }
        Icon::Minus => {
            painter.line_segment(
                [center - egui::vec2(5.0, 0.0), center + egui::vec2(5.0, 0.0)],
                stroke,
            );
        }
        Icon::Chevron => {
            let tip = center + egui::vec2(0.0, 2.0);
            painter.line_segment([tip - egui::vec2(4.0, 4.0), tip], stroke);
            painter.line_segment([tip + egui::vec2(4.0, -4.0), tip], stroke);
        }
        Icon::Left | Icon::Right => {
            let dx = if icon == Icon::Left { -2.0 } else { 2.0 };
            let tip = center + egui::vec2(dx, 0.0);
            let back = egui::vec2(-dx * 2.0, 4.0);
            painter.line_segment([tip + back, tip], stroke);
            painter.line_segment([tip + egui::vec2(back.x, -back.y), tip], stroke);
        }
        Icon::Sidechain => {
            // Down, then across into the plugin.
            let corner = center + egui::vec2(-4.0, 2.0);
            let tip = center + egui::vec2(5.0, 2.0);
            painter.line_segment([center + egui::vec2(-4.0, -4.0), corner], stroke);
            painter.line_segment([corner, tip], stroke);
            painter.line_segment([tip, tip + egui::vec2(-3.0, -3.0)], stroke);
            painter.line_segment([tip, tip + egui::vec2(-3.0, 3.0)], stroke);
        }
        Icon::Search => {
            let lens = center - egui::vec2(1.5, 1.5);
            painter.circle_stroke(lens, 4.0, stroke);
            painter.line_segment(
                [lens + egui::vec2(3.0, 3.0), lens + egui::vec2(6.5, 6.5)],
                stroke,
            );
        }
    }
}

/// A round button that shows only a symbol. `name` is what it does, for the
/// tooltip and for screen readers.
///
/// The symbol is small; what is pressed is a fingertip across.
pub fn icon_button(ui: &mut Ui, icon: Icon, name: &str) -> Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(theme::TOUCH), Sense::click());
    response.widget_info(|| WidgetInfo::labeled(Role::Button, true, name));
    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        let hovered = response.hovered();
        let pressed = response.is_pointer_button_down_on();
        let disc = ICON_DISC / 2.0;
        if pressed {
            painter.circle_filled(rect.center(), disc, theme::RING);
        } else if hovered {
            painter.circle_filled(rect.center(), disc, theme::ROW_HOVER);
        }
        if response.has_focus() {
            painter.circle_stroke(rect.center(), disc, Stroke::new(1.5, theme::SIGNAL));
        }
        let color = if !ui.is_enabled() {
            theme::INK_GHOST
        } else if hovered || pressed {
            theme::INK
        } else {
            theme::INK_QUIET
        };
        paint_icon(painter, rect.center(), icon, color);
    }
    response
        .on_hover_text(name)
        .on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// Width of the disc an icon button shows under the pointer.
pub const ICON_DISC: f32 = 34.0;

/// A whole number stepped with − and +, each a fingertip; the figure
/// between them can also be dragged sideways, or clicked and typed into
/// (`parse` reads what is typed, `text` writes the figure). Returns whether
/// the value changed.
pub fn stepper(
    ui: &mut Ui,
    value: &mut i32,
    range: std::ops::RangeInclusive<i32>,
    spoken: &str,
    text: impl Fn(i32) -> String,
    parse: impl Fn(&str) -> Option<i32>,
) -> bool {
    let before = *value;
    let (low, high) = (*range.start(), *range.end());
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        let lower = ui
            .add_enabled_ui(*value > low, |ui| {
                icon_button(ui, Icon::Minus, &format!("Lower {spoken}"))
            })
            .inner;
        if lower.clicked() {
            *value = (*value - 1).max(low);
        }
        let figure = DragValue::new(value)
            .range(range.clone())
            .speed(0.25)
            .custom_formatter(|v, _| text(v.round() as i32))
            .custom_parser(|typed| parse(typed.trim()).map(f64::from));
        ui.add_sized([STEPPER_FIGURE, theme::TOUCH], figure)
            .on_hover_text(format!("{spoken}: drag sideways, or click and type"));
        let raise = ui
            .add_enabled_ui(*value < high, |ui| {
                icon_button(ui, Icon::Plus, &format!("Raise {spoken}"))
            })
            .inner;
        if raise.clicked() {
            *value = (*value + 1).min(high);
        }
    });
    *value != before
}

/// Width of a stepper's figure: room for `C♯-2` or `−48`.
pub const STEPPER_FIGURE: f32 = 64.0;

/// One of a row of small on/off choices (the sixteen MIDI channels): a
/// fingertip square, raised and set in medium when on, ringed when off. The
/// caller flips the value when it is clicked.
pub fn toggle_chip(ui: &mut Ui, on: bool, label: &str, spoken: &str) -> Response {
    let font = if on {
        theme::medium(theme::SIZE_BODY)
    } else {
        FontId::proportional(theme::SIZE_BODY)
    };
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_owned(), font, Color32::PLACEHOLDER);
    let width = (galley.size().x + 16.0).max(theme::TOUCH);
    let (hit, response) = ui.allocate_exact_size(Vec2::new(width, theme::TOUCH), Sense::click());
    response.widget_info(|| WidgetInfo::selected(Role::CheckBox, true, on, spoken));
    if ui.is_rect_visible(hit) {
        let rect = hit.shrink(4.0);
        let painter = ui.painter();
        let radius = theme::RADIUS_ROW as f32;
        let pressed = response.is_pointer_button_down_on();
        if on || pressed {
            painter.rect_filled(rect, radius, theme::ROW_HOVER);
        } else if response.hovered() {
            painter.rect_filled(rect, radius, theme::ROW);
        }
        if !on {
            painter.rect_stroke(
                rect,
                radius,
                Stroke::new(1.0, theme::RING),
                StrokeKind::Inside,
            );
        }
        if response.has_focus() {
            painter.rect_stroke(
                rect.expand(2.0),
                radius + 2.0,
                Stroke::new(1.5, theme::SIGNAL),
                StrokeKind::Inside,
            );
        }
        let color = if on { theme::INK } else { theme::INK_QUIET };
        let size = galley.size();
        painter.galley_with_override_text_color(rect.center() - size / 2.0, galley, color);
    }
    response
        .on_hover_text(spoken)
        .on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// A choice between a few options, all visible: the chosen one is raised.
/// Returns the option that was picked, if one was.
pub fn segmented<T: Copy + PartialEq>(
    ui: &mut Ui,
    current: T,
    options: &[(T, &str, &str)],
) -> Option<T> {
    let mut picked = None;
    // The well is a fingertip high and each chip is pressed over that whole
    // height; the raised chip drawn inside it is a little smaller.
    const INSET: f32 = 4.0;
    let radius = theme::TOUCH / 2.0;
    Frame::new()
        .fill(theme::WELL)
        .corner_radius(CornerRadius::same(radius as u8))
        .inner_margin(Margin::symmetric(INSET as i8, 0))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 0.0;
                for (value, label, explanation) in options {
                    let selected = *value == current;
                    let font = if selected {
                        theme::medium(theme::SIZE_BODY)
                    } else {
                        FontId::proportional(theme::SIZE_BODY)
                    };
                    let galley = ui.painter().layout_no_wrap(
                        (*label).to_owned(),
                        font,
                        Color32::PLACEHOLDER,
                    );
                    let width = (galley.size().x + 20.0).max(theme::TOUCH);
                    let (hit, response) =
                        ui.allocate_exact_size(egui::vec2(width, theme::TOUCH), Sense::click());
                    let rect = hit.shrink2(egui::vec2(0.0, INSET));
                    let chip = radius - INSET;
                    response.widget_info(|| {
                        WidgetInfo::selected(Role::RadioButton, true, selected, *label)
                    });
                    if ui.is_rect_visible(rect) {
                        let painter = ui.painter();
                        if selected || response.is_pointer_button_down_on() {
                            painter.rect_filled(rect, chip, theme::ROW_HOVER);
                        } else if response.hovered() {
                            painter.rect_filled(rect, chip, theme::ROW);
                        }
                        if response.has_focus() {
                            painter.rect_stroke(
                                rect,
                                chip,
                                Stroke::new(1.5, theme::SIGNAL),
                                StrokeKind::Inside,
                            );
                        }
                        let color = if selected {
                            theme::INK
                        } else if response.hovered() {
                            theme::INK_SOFT
                        } else {
                            theme::INK_QUIET
                        };
                        let size = galley.size();
                        painter.galley_with_override_text_color(
                            rect.center() - size / 2.0,
                            galley,
                            color,
                        );
                    }
                    let response = if explanation.is_empty() {
                        response
                    } else {
                        response.on_hover_text(*explanation)
                    };
                    if response.clicked() && !selected {
                        picked = Some(*value);
                    }
                }
            });
        });
    picked
}

/// A checkbox: a ringed box that fills, with a tick, when it is on.
pub fn check(ui: &mut Ui, on: &mut bool, label: &str) -> Response {
    let galley = ui.painter().layout_no_wrap(
        label.to_owned(),
        FontId::proportional(theme::SIZE_BODY),
        Color32::PLACEHOLDER,
    );
    let side = 20.0;
    let text_width = if label.is_empty() {
        0.0
    } else {
        10.0 + galley.size().x
    };
    let width = if label.is_empty() {
        theme::TOUCH
    } else {
        4.0 + side + text_width + 8.0
    };
    let (rect, mut response) =
        ui.allocate_exact_size(egui::vec2(width, theme::TOUCH), Sense::click());
    if response.clicked() {
        *on = !*on;
        response.mark_changed();
    }
    let checked = *on;
    response.widget_info(|| WidgetInfo::selected(Role::CheckBox, true, checked, label));
    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        let left = if label.is_empty() {
            rect.center().x - side / 2.0
        } else {
            rect.left() + 4.0
        };
        let mark = Rect::from_min_size(
            egui::pos2(left, rect.center().y - side / 2.0),
            Vec2::splat(side),
        );
        if checked {
            painter.rect_filled(mark, 5.0, theme::INK);
            let tick = [
                mark.min + egui::vec2(4.5, 10.5),
                mark.min + egui::vec2(8.5, 14.2),
                mark.min + egui::vec2(15.5, 6.0),
            ];
            painter.line_segment([tick[0], tick[1]], Stroke::new(2.0, theme::SIGNAL_INK));
            painter.line_segment([tick[1], tick[2]], Stroke::new(2.0, theme::SIGNAL_INK));
        } else {
            if response.hovered() {
                painter.rect_filled(mark, 5.0, theme::ROW_HOVER);
            }
            painter.rect_stroke(
                mark,
                5.0,
                Stroke::new(1.5, theme::RING_LOUD),
                StrokeKind::Inside,
            );
        }
        if response.has_focus() {
            painter.rect_stroke(
                mark.expand(3.0),
                7.0,
                Stroke::new(1.5, theme::SIGNAL),
                StrokeKind::Inside,
            );
        }
        let color = if response.hovered() {
            theme::INK
        } else {
            theme::INK_BODY
        };
        let size = galley.size();
        painter.galley_with_override_text_color(
            egui::pos2(mark.right() + 10.0, rect.center().y - size.y / 2.0),
            galley,
            color,
        );
    }
    response
}

/// A text field with the search symbol in it.
pub fn search_field(ui: &mut Ui, text: &mut String, hint_text: &str) -> Response {
    Frame::new()
        .fill(theme::ROW)
        .corner_radius(CornerRadius::same((theme::CONTROL_HEIGHT / 2.0) as u8))
        .inner_margin(Margin {
            left: 12,
            right: 14,
            top: 0,
            bottom: 0,
        })
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                let (rect, _) =
                    ui.allocate_exact_size(egui::vec2(18.0, theme::CONTROL_HEIGHT), Sense::hover());
                paint_icon(ui.painter(), rect.center(), Icon::Search, theme::INK_FAINT);
                ui.add(
                    TextEdit::singleline(text)
                        .hint_text(RichText::new(hint_text).color(theme::INK_FAINT))
                        .frame(Frame::NONE)
                        .margin(Margin::ZERO)
                        .min_size(egui::vec2(0.0, theme::CONTROL_HEIGHT))
                        .align(egui::Align2::LEFT_CENTER)
                        .desired_width(f32::INFINITY),
                )
            })
            .inner
        })
        .inner
}

/// An ordinary single-line text field.
pub fn text_field<'a>(text: &'a mut String, hint_text: &str) -> TextEdit<'a> {
    TextEdit::singleline(text)
        .hint_text(RichText::new(hint_text).color(theme::INK_FAINT))
        .margin(Margin::symmetric(12, 0))
        .min_size(egui::vec2(0.0, theme::CONTROL_HEIGHT))
        .align(egui::Align2::LEFT_CENTER)
}

/// The frame of a row in a list. Rows rest on their card and lift under the
/// pointer; the selected one stays lifted and gets a ring.
pub fn row_frame(selected: bool, quiet: bool) -> Frame {
    let fill = if selected {
        theme::ROW_HOVER
    } else if quiet {
        theme::ROW_QUIET
    } else {
        theme::ROW
    };
    Frame::new()
        .fill(fill)
        .corner_radius(CornerRadius::same(theme::RADIUS_ROW))
        .inner_margin(Margin::symmetric(6, 1))
}

/// A plugin's card on a chain: lighter than the strip, with an edge of its
/// own, quieter when the plugin is out of play.
pub fn tile_frame(quiet: bool) -> Frame {
    Frame::new()
        .fill(if quiet {
            theme::TILE_QUIET
        } else {
            theme::TILE
        })
        .stroke(Stroke::new(1.0, theme::TILE_EDGE))
        .corner_radius(CornerRadius::same(theme::RADIUS_ROW))
        .inner_margin(Margin::symmetric(6, 1))
}

/// A choice of colour in a menu: a swatch, its name, and a tick when it is
/// the one chosen. The name says what the swatch shows.
pub fn swatch_choice(ui: &mut Ui, chosen: bool, color: Option<Color32>, label: &str) -> Response {
    let response = ui.add(egui::Button::selectable(chosen, format!("        {label}")));
    let center = egui::pos2(response.rect.left() + 18.0, response.rect.center().y);
    let painter = ui.painter();
    match color {
        Some(color) => {
            painter.circle_filled(center, 7.0, color);
        }
        None => {
            painter.circle_stroke(center, 6.5, Stroke::new(1.0, theme::INK_GHOST));
        }
    }
    response
}

/// Rows of a menu sit closer together than separate controls: each is
/// already a fingertip high. Call this first in a menu's contents.
pub fn menu_spacing(ui: &mut Ui) {
    ui.spacing_mut().item_spacing.y = 2.0;
}

/// A tooltip is read, never pressed: its lines sit as close as text does.
/// Call this first in a tooltip's contents.
pub fn tooltip_spacing(ui: &mut Ui) {
    ui.spacing_mut().interact_size.y = 0.0;
    ui.spacing_mut().item_spacing.y = 4.0;
}

/// Hang a menu on the button `response`: it opens when that is pressed.
pub fn menu(response: &Response, add_contents: impl FnOnce(&mut Ui)) {
    egui::Popup::menu(response).show(|ui| {
        menu_spacing(ui);
        add_contents(ui);
    });
}

/// The heading of a card: its name, a quiet note beside it, and — if the
/// card has a menu — the button that opens it, which is returned.
pub fn card_heading(
    ui: &mut Ui,
    name: &str,
    note: Option<&str>,
    menu: Option<&str>,
) -> Option<Response> {
    ui.allocate_ui_with_layout(
        egui::vec2(ui.available_width(), theme::TOUCH),
        Layout::right_to_left(Align::Center),
        |ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            let more = menu.map(|menu| icon_button(ui, Icon::More, menu));
            if let Some(note) = note {
                ui.label(hint(note));
            }
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                ui.label(caption(name));
            });
            more
        },
    )
    .inner
}

/// A row of words and lights, not of controls: as tall as its text rather
/// than as tall as something to press.
pub fn text_row<R>(ui: &mut Ui, add_contents: impl FnOnce(&mut Ui) -> R) -> R {
    ui.scope(|ui| {
        ui.spacing_mut().interact_size.y = 0.0;
        ui.horizontal(add_contents).inner
    })
    .inner
}

/// Lay out one line of text, cut short with an ellipsis if it is wider than
/// `width`.
pub fn truncated(
    painter: &egui::Painter,
    text: &str,
    font: FontId,
    color: Color32,
    width: f32,
) -> std::sync::Arc<egui::Galley> {
    let mut job = egui::text::LayoutJob::simple_singleline(text.to_owned(), font, color);
    job.wrap = egui::text::TextWrapping::truncate_at_width(width.max(0.0));
    painter.layout_job(job)
}

/// Draw the keyboard-focus ring around a custom widget.
pub fn focus_ring(ui: &Ui, response: &Response, radius: f32) {
    focus_ring_on(ui, response, response.rect, radius);
}

/// Draw the keyboard-focus ring around `rect` while `response` has the
/// keyboard: for a widget that is drawn smaller than what is pressed.
pub fn focus_ring_on(ui: &Ui, response: &Response, rect: Rect, radius: f32) {
    if response.has_focus() {
        ui.painter().rect_stroke(
            rect.expand(2.0),
            radius + 2.0,
            Stroke::new(1.5, theme::SIGNAL),
            StrokeKind::Inside,
        );
    }
}

// --- confirmation -----------------------------------------------------------

/// A question asked before something that cannot be undone.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Confirmation {
    /// The action as a question: "Remove Lead Vox?"
    pub title: String,
    /// What is lost.
    pub body: String,
    /// The button that goes ahead, named after the action: "Remove chain".
    pub confirm: String,
}

/// Show the question. `Some(true)` goes ahead, `Some(false)` backs out,
/// `None` means it is still open.
pub fn confirm(ctx: &egui::Context, question: &Confirmation) -> Option<bool> {
    let mut answer = None;
    let modal = egui::Modal::new(egui::Id::unique("confirm"))
        .backdrop_color(Color32::from_black_alpha(140))
        .frame(
            Frame::new()
                .fill(theme::POPOVER)
                .stroke(Stroke::new(1.0, theme::RING))
                .corner_radius(CornerRadius::same(theme::RADIUS_CARD))
                .inner_margin(Margin::same(20))
                .shadow(egui::Shadow {
                    offset: [0, 18],
                    blur: 32,
                    spread: 0,
                    color: Color32::from_black_alpha(110),
                }),
        )
        .show(ctx, |ui| {
            ui.set_width(360.0);
            ui.label(heading(&question.title));
            ui.add_space(4.0);
            ui.add(egui::Label::new(RichText::new(&question.body).color(theme::INK_SOFT)).wrap());
            ui.add_space(14.0);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if Pill::new(&question.confirm)
                    .kind(Kind::Ink)
                    .show(ui)
                    .clicked()
                {
                    answer = Some(true);
                }
                let keep = Pill::new("Cancel").show(ui);
                // Backing out is the safe default: it holds the focus.
                if !ui.memory(|m| m.focused().is_some()) {
                    keep.request_focus();
                }
                if keep.clicked() {
                    answer = Some(false);
                }
            });
        });
    if answer.is_none() && modal.should_close() {
        answer = Some(false);
    }
    answer
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn captions_are_capitals() {
        assert_eq!(caption("Processing time").text(), "PROCESSING TIME");
    }

    #[test]
    fn notices_are_coloured_by_how_much_they_matter() {
        assert_eq!(Tone::Alert.color(), theme::ALERT);
        assert_eq!(Tone::Caution.color(), theme::CAUTION);
        assert_ne!(Tone::Neutral.color(), theme::ALERT);
    }
}
