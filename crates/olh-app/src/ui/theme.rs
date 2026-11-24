//! The visual language: colours, type, spacing and the egui style built from
//! them. `docs/DESIGN.md` explains the rules; this file is where they live.
//!
//! In short: a neutral dark ground, cards of slightly lighter glass floating
//! on it, text as white at a few fixed strengths, and one colour that means
//! something is live. Amber and red appear only where a show can go wrong.

use std::sync::Arc;

use eframe::egui::{
    self, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Margin, Shadow,
    Stroke, TextStyle,
};

// --- surfaces ---------------------------------------------------------------

/// The window behind everything.
pub const GROUND: Color32 = Color32::from_rgb(25, 25, 25);
/// A card: panels, chain strips, dialogs.
pub const CARD: Color32 = Color32::from_rgb(36, 36, 36);
/// Menus, tooltips and dialogs, which sit above the cards.
pub const POPOVER: Color32 = Color32::from_rgb(44, 44, 44);
/// A row or control resting on a card.
pub const ROW: Color32 = Color32::from_rgb(47, 47, 47);
/// The same under the pointer, or selected.
pub const ROW_HOVER: Color32 = Color32::from_rgb(60, 60, 60);
/// A row that is present but out of play (a bypassed plugin).
pub const ROW_QUIET: Color32 = Color32::from_rgb(40, 40, 40);
/// Recessed: meter and graph backgrounds.
pub const WELL: Color32 = Color32::from_rgb(17, 17, 17);

// --- a plugin on a chain: a card on a card ---------------------------------

/// A plugin on a chain: lighter than the strip it sits on, and edged, so
/// each plugin stands apart from the strip at a glance.
pub const TILE: Color32 = Color32::from_rgb(58, 58, 58);
/// What is pressed on it, while the finger is down.
pub const TILE_PRESS: Color32 = Color32::from_rgb(76, 76, 76);
/// A plugin out of play (bypassed, off, missing): quieter, still a card.
pub const TILE_QUIET: Color32 = Color32::from_rgb(45, 45, 45);
/// The edge of a plugin's card.
pub const TILE_EDGE: Color32 = Color32::from_rgb(76, 76, 76);

/// The faint edge that keeps a card visible on a cheap display.
pub const HAIRLINE: Color32 = Color32::from_rgb(52, 52, 52);
/// A ring that says "read this": notices, the selected chain.
pub const RING: Color32 = Color32::from_rgb(92, 92, 92);
/// The loudest neutral ring: selection.
pub const RING_LOUD: Color32 = Color32::from_rgb(168, 168, 168);

// --- ink: text is one white at fixed strengths ------------------------------

const fn ink(percent: u32) -> Color32 {
    let alpha = (percent * 255 + 50) / 100;
    let value = (248 * alpha + 127) / 255;
    Color32::from_rgba_premultiplied(value as u8, value as u8, value as u8, alpha as u8)
}

/// Titles, values, selected rows.
pub const INK: Color32 = ink(95);
/// Body text and field contents.
pub const INK_BODY: Color32 = ink(85);
/// Secondary text, labels on glass buttons.
pub const INK_SOFT: Color32 = ink(72);
/// Unselected rows and quiet controls. The floor for anything clickable.
pub const INK_QUIET: Color32 = ink(64);
/// Captions and hints. The floor for any text.
pub const INK_FAINT: Color32 = ink(58);
/// Glyphs, rings and disabled states only; never words.
pub const INK_GHOST: Color32 = ink(38);

// --- the signal and the two warnings ----------------------------------------

/// Live, on, go. One lit thing per surface, plus LEDs and meters.
pub const SIGNAL: Color32 = Color32::from_rgb(31, 244, 49);
/// Text on a lit or ink-filled control.
pub const SIGNAL_INK: Color32 = Color32::from_rgb(8, 8, 8);
/// Worth a look: a level near the top, a busy processor.
pub const CAUTION: Color32 = Color32::from_rgb(255, 176, 32);
/// Wrong now: a clip, a dropout, a fault, a mute that is on.
pub const ALERT: Color32 = Color32::from_rgb(255, 69, 58);

// --- chain colours ------------------------------------------------------------

/// The colour a chain is known by: muted hues, away from the signal green,
/// the caution amber and the alert red, so that a colour is never read as
/// a state. Shown as a band across the top of the strip, never behind
/// words.
pub fn chain_color(color: olh_core::ChainColor) -> Color32 {
    use olh_core::ChainColor as C;
    match color {
        C::Blue => Color32::from_rgb(78, 143, 234),
        C::Teal => Color32::from_rgb(47, 179, 166),
        C::Indigo => Color32::from_rgb(124, 124, 240),
        C::Violet => Color32::from_rgb(176, 114, 224),
        C::Pink => Color32::from_rgb(224, 106, 159),
        C::Sand => Color32::from_rgb(203, 179, 124),
        C::Sage => Color32::from_rgb(130, 170, 124),
        C::Slate => Color32::from_rgb(132, 150, 174),
    }
}

/// How tall a chain's colour band is.
pub const CHAIN_BAND: f32 = 6.0;

// --- shape ------------------------------------------------------------------

pub const RADIUS_CARD: u8 = 14;
pub const RADIUS_GROUP: u8 = 10;
pub const RADIUS_ROW: u8 = 8;
/// Space between cards, and between a card and the window edge.
pub const GAP: f32 = 8.0;
/// Space inside a card.
pub const PAD: i8 = 12;
/// The least anything that is pressed measures, each way: a fingertip.
pub const TOUCH: f32 = 44.0;
/// The least room between two things that are pressed.
pub const TOUCH_GAP: f32 = 8.0;
// The sizes platform guidelines ask for; a change below them does not build.
const _: () = assert!(TOUCH >= 44.0 && TOUCH_GAP >= 8.0);
/// Height of a row that can be pressed.
pub const ROW_HEIGHT: f32 = TOUCH;
/// Height of an ordinary button or field.
pub const CONTROL_HEIGHT: f32 = TOUCH;

// --- type -------------------------------------------------------------------

pub const SIZE_TITLE: f32 = 20.0;
pub const SIZE_HEADING: f32 = 16.0;
pub const SIZE_BODY: f32 = 14.0;
pub const SIZE_SMALL: f32 = 12.0;
pub const SIZE_CAPTION: f32 = 11.0;
/// Nothing on screen is set smaller than this.
pub const SIZE_MIN: f32 = 11.0;

const FAMILY_MEDIUM: &str = "medium";
const FAMILY_SEMIBOLD: &str = "semibold";
const FAMILY_MONO_MEDIUM: &str = "mono-medium";

/// DM Sans Medium: labels that should stand out a little.
pub fn medium(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(FAMILY_MEDIUM.into()))
}

/// DM Sans SemiBold: titles, captions, button labels.
pub fn semibold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(FAMILY_SEMIBOLD.into()))
}

/// DM Mono: figures. Every digit is as wide as any other, so readouts hold
/// still while they change.
pub fn mono(size: f32) -> FontId {
    FontId::monospace(size)
}

/// DM Mono Medium: the figure a readout is about.
pub fn mono_medium(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(FAMILY_MONO_MEDIUM.into()))
}

fn fonts() -> FontDefinitions {
    let mut fonts = FontDefinitions::default();
    let files: [(&str, &'static [u8]); 5] = [
        (
            "dm-sans",
            include_bytes!("../../assets/fonts/DMSans-Regular.ttf"),
        ),
        (
            "dm-sans-medium",
            include_bytes!("../../assets/fonts/DMSans-Medium.ttf"),
        ),
        (
            "dm-sans-semibold",
            include_bytes!("../../assets/fonts/DMSans-SemiBold.ttf"),
        ),
        (
            "dm-mono",
            include_bytes!("../../assets/fonts/DMMono-Regular.ttf"),
        ),
        (
            "dm-mono-medium",
            include_bytes!("../../assets/fonts/DMMono-Medium.ttf"),
        ),
    ];
    for (name, bytes) in files {
        fonts
            .font_data
            .insert(name.to_owned(), Arc::new(FontData::from_static(bytes)));
    }
    // The fonts egui ships stay behind ours, for the symbols ours lack.
    let fallback = |fonts: &FontDefinitions, family: FontFamily| {
        fonts.families.get(&family).cloned().unwrap_or_default()
    };
    let proportional = fallback(&fonts, FontFamily::Proportional);
    let monospace = fallback(&fonts, FontFamily::Monospace);
    let with = |first: &str, rest: &[String]| {
        let mut list = vec![first.to_owned()];
        list.extend(rest.iter().cloned());
        list
    };
    fonts
        .families
        .insert(FontFamily::Proportional, with("dm-sans", &proportional));
    fonts
        .families
        .insert(FontFamily::Monospace, with("dm-mono", &monospace));
    fonts.families.insert(
        FontFamily::Name(FAMILY_MEDIUM.into()),
        with("dm-sans-medium", &proportional),
    );
    fonts.families.insert(
        FontFamily::Name(FAMILY_SEMIBOLD.into()),
        with("dm-sans-semibold", &proportional),
    );
    fonts.families.insert(
        FontFamily::Name(FAMILY_MONO_MEDIUM.into()),
        with("dm-mono-medium", &monospace),
    );
    fonts
}

pub fn apply(ctx: &egui::Context) {
    ctx.set_fonts(fonts());
    ctx.set_theme(egui::ThemePreference::Dark);

    let mut visuals = egui::Visuals::dark();
    visuals.panel_fill = GROUND;
    visuals.window_fill = POPOVER;
    visuals.window_stroke = Stroke::new(1.0, RING);
    visuals.window_corner_radius = CornerRadius::same(RADIUS_CARD);
    visuals.menu_corner_radius = CornerRadius::same(RADIUS_GROUP);
    visuals.window_shadow = Shadow {
        offset: [0, 18],
        blur: 32,
        spread: 0,
        color: Color32::from_black_alpha(110),
    };
    visuals.popup_shadow = Shadow {
        offset: [0, 10],
        blur: 22,
        spread: 0,
        color: Color32::from_black_alpha(110),
    };
    visuals.extreme_bg_color = WELL;
    visuals.text_edit_bg_color = Some(ROW);
    visuals.faint_bg_color = ROW_QUIET;
    visuals.code_bg_color = ROW;
    visuals.override_text_color = Some(INK_BODY);
    visuals.weak_text_color = Some(INK_FAINT);
    visuals.hyperlink_color = INK;
    visuals.warn_fg_color = CAUTION;
    visuals.error_fg_color = ALERT;
    visuals.selection.bg_fill = ROW_HOVER;
    visuals.selection.stroke = Stroke::new(1.0, INK);
    visuals.striped = false;
    visuals.slider_trailing_fill = true;
    visuals.indent_has_left_vline = false;
    visuals.collapsing_header_frame = false;

    let radius = CornerRadius::same(RADIUS_ROW);
    let widgets = &mut visuals.widgets;
    // Separators and frames around groups.
    widgets.noninteractive.bg_fill = CARD;
    widgets.noninteractive.weak_bg_fill = CARD;
    widgets.noninteractive.bg_stroke = Stroke::new(1.0, HAIRLINE);
    widgets.noninteractive.fg_stroke = Stroke::new(1.0, INK_BODY);
    widgets.noninteractive.corner_radius = radius;
    // A control at rest: glass, soft label.
    widgets.inactive.bg_fill = ROW;
    widgets.inactive.weak_bg_fill = ROW;
    widgets.inactive.bg_stroke = Stroke::NONE;
    widgets.inactive.fg_stroke = Stroke::new(1.0, INK_SOFT);
    widgets.inactive.corner_radius = radius;
    widgets.inactive.expansion = 0.0;
    // Under the pointer: lighter glass, full label.
    widgets.hovered.bg_fill = ROW_HOVER;
    widgets.hovered.weak_bg_fill = ROW_HOVER;
    widgets.hovered.bg_stroke = Stroke::NONE;
    widgets.hovered.fg_stroke = Stroke::new(1.0, INK);
    widgets.hovered.corner_radius = radius;
    widgets.hovered.expansion = 0.0;
    // Pressed, or holding keyboard focus: the signal ring.
    widgets.active.bg_fill = ROW_HOVER;
    widgets.active.weak_bg_fill = ROW_HOVER;
    widgets.active.bg_stroke = Stroke::new(1.5, SIGNAL);
    widgets.active.fg_stroke = Stroke::new(1.0, INK);
    widgets.active.corner_radius = radius;
    widgets.active.expansion = 0.0;
    // An open menu or combo box.
    widgets.open.bg_fill = ROW_HOVER;
    widgets.open.weak_bg_fill = ROW_HOVER;
    widgets.open.bg_stroke = Stroke::new(1.0, RING);
    widgets.open.fg_stroke = Stroke::new(1.0, INK);
    widgets.open.corner_radius = radius;
    ctx.set_visuals(visuals);

    ctx.all_styles_mut(|style| {
        // Everything that is pressed is a fingertip high, with room between
        // it and the next thing: menus, lists and fields included.
        style.spacing.item_spacing = egui::vec2(TOUCH_GAP, TOUCH_GAP);
        style.spacing.button_padding = egui::vec2(14.0, 8.0);
        style.spacing.interact_size = egui::vec2(TOUCH, TOUCH);
        style.spacing.menu_margin = Margin::same(8);
        style.spacing.window_margin = Margin::same(16);
        style.spacing.icon_width = 18.0;
        style.spacing.icon_spacing = 8.0;
        style.spacing.combo_height = 420.0;
        style.spacing.scroll = egui::style::ScrollStyle::thin();
        // The edge of a panel can be taken hold of with a finger.
        style.interaction.resize_grab_radius_side = 10.0;
        style.interaction.resize_grab_radius_corner = 16.0;
        style.spacing.tooltip_width = 340.0;
        style.text_styles = [
            (TextStyle::Heading, semibold(SIZE_HEADING)),
            (TextStyle::Body, FontId::proportional(SIZE_BODY)),
            (TextStyle::Button, FontId::proportional(SIZE_BODY)),
            (TextStyle::Small, FontId::proportional(SIZE_SMALL)),
            (TextStyle::Monospace, FontId::monospace(SIZE_BODY - 0.5)),
        ]
        .into();
    });
}

/// `fg` as it appears when drawn over `bg` (ink is translucent).
#[cfg(test)]
fn over(fg: Color32, bg: Color32) -> [f32; 3] {
    let alpha = f32::from(fg.a()) / 255.0;
    let channel = |fg: u8, bg: u8| f32::from(fg) + f32::from(bg) * (1.0 - alpha);
    [
        channel(fg.r(), bg.r()),
        channel(fg.g(), bg.g()),
        channel(fg.b(), bg.b()),
    ]
}

/// WCAG 2 contrast ratio of `fg` drawn over `bg`.
#[cfg(test)]
pub fn contrast(fg: Color32, bg: Color32) -> f32 {
    let luminance = |rgb: [f32; 3]| {
        let linear = |value: f32| {
            let v = value / 255.0;
            if v <= 0.040_45 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * linear(rgb[0]) + 0.7152 * linear(rgb[1]) + 0.0722 * linear(rgb[2])
    };
    let a = luminance(over(fg, bg));
    let b = luminance(over(bg, bg));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every surface text is drawn on.
    const SURFACES: [(&str, Color32); 6] = [
        ("ground", GROUND),
        ("card", CARD),
        ("popover", POPOVER),
        ("row", ROW),
        ("row hover", ROW_HOVER),
        ("quiet row", ROW_QUIET),
    ];

    #[test]
    fn every_strength_of_text_passes_aa_on_every_surface() {
        for (name, ink) in [
            ("ink", INK),
            ("body", INK_BODY),
            ("soft", INK_SOFT),
            ("quiet", INK_QUIET),
            ("faint", INK_FAINT),
        ] {
            for (surface_name, surface) in SURFACES {
                let ratio = contrast(ink, surface);
                assert!(
                    ratio >= 4.5,
                    "{name} on {surface_name} is {ratio:.2}:1, below 4.5:1"
                );
            }
        }
    }

    #[test]
    fn the_ghost_strength_is_only_good_for_shapes() {
        // It passes the 3:1 that glyphs and rings need on a card, and fails
        // the 4.5:1 that words need. Keep it away from text.
        let ratio = contrast(INK_GHOST, CARD);
        assert!((3.0..4.5).contains(&ratio), "{ratio:.2}:1");
    }

    #[test]
    fn signals_stand_out_and_carry_their_own_text() {
        for (name, color) in [("signal", SIGNAL), ("caution", CAUTION), ("alert", ALERT)] {
            for (surface_name, surface) in SURFACES {
                let ratio = contrast(color, surface);
                assert!(
                    ratio >= 3.0,
                    "{name} on {surface_name} is {ratio:.2}:1, below 3:1"
                );
            }
            // A lit fill is labelled in near-black.
            let label = contrast(SIGNAL_INK, color);
            assert!(label >= 4.5, "label on {name} is {label:.2}:1");
        }
    }

    #[test]
    fn red_is_a_light_and_a_fill_but_not_a_colour_for_words() {
        // It clears the 3:1 a light needs everywhere, and misses the 4.5:1
        // words need on the lighter surfaces. Errors are written in ink next
        // to a red light instead.
        assert!(contrast(ALERT, POPOVER) < 4.5);
        assert!(contrast(ALERT, ROW_HOVER) < 4.5);
        assert!(contrast(INK, POPOVER) > 10.0);
    }

    #[test]
    fn cards_and_rings_can_be_told_from_what_is_behind_them() {
        // The selection ring is a control boundary: 3:1 against the card.
        assert!(contrast(RING_LOUD, CARD) >= 3.0);
        // Rows are told from their card by lightness, the well by darkness.
        assert!(contrast(ROW_HOVER, CARD) > contrast(ROW, CARD));
        assert!(contrast(ROW, CARD) > 1.1);
        assert!(contrast(WELL, CARD) > 1.1);
    }

    #[test]
    fn nothing_is_set_smaller_than_the_minimum() {
        for size in [
            SIZE_TITLE,
            SIZE_HEADING,
            SIZE_BODY,
            SIZE_SMALL,
            SIZE_CAPTION,
        ] {
            assert!(size >= SIZE_MIN);
        }
    }

    #[test]
    fn the_fonts_load() {
        let fonts = fonts();
        for family in [
            FontFamily::Proportional,
            FontFamily::Monospace,
            FontFamily::Name(FAMILY_MEDIUM.into()),
            FontFamily::Name(FAMILY_SEMIBOLD.into()),
            FontFamily::Name(FAMILY_MONO_MEDIUM.into()),
        ] {
            let list = &fonts.families[&family];
            assert!(list.len() > 1, "{family:?} keeps its fallbacks");
            assert!(list[0].starts_with("dm-"), "{family:?} leads with ours");
            assert!(fonts.font_data.contains_key(&list[0]));
        }
    }
}
