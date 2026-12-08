//! The visual language: colours, type and spacing. `docs/DESIGN.md`
//! explains the rules; this file is where they live.
//!
//! In short: a neutral dark ground, cards of slightly lighter glass floating
//! on it, text as white at a few fixed strengths, and one colour that means
//! something is live. Amber and red appear only where a show can go wrong.

use gpui_kit::{px, App, FontWeight, Rgba, SharedString};

/// A colour from its 8-bit channels.
pub const fn rgb8(r: u8, g: u8, b: u8) -> Rgba {
    Rgba {
        r: r as f32 / 255.0,
        g: g as f32 / 255.0,
        b: b as f32 / 255.0,
        a: 1.0,
    }
}

/// The same colour, partly see-through.
pub const fn with_alpha(color: Rgba, a: f32) -> Rgba {
    Rgba { a, ..color }
}

// --- surfaces ---------------------------------------------------------------

/// The window behind everything.
pub const GROUND: Rgba = rgb8(25, 25, 25);
/// A card: panels, chain strips, dialogs.
pub const CARD: Rgba = rgb8(36, 36, 36);
/// Menus, tooltips and dialogs, which sit above the cards.
pub const POPOVER: Rgba = rgb8(44, 44, 44);
/// A row or control resting on a card.
pub const ROW: Rgba = rgb8(47, 47, 47);
/// The same under the pointer, or selected.
pub const ROW_HOVER: Rgba = rgb8(60, 60, 60);
/// A row that is present but out of play (a bypassed plugin).
pub const ROW_QUIET: Rgba = rgb8(40, 40, 40);
/// Recessed: meter and graph backgrounds.
pub const WELL: Rgba = rgb8(17, 17, 17);

// --- a plugin on a chain: a card on a card ---------------------------------

/// A plugin on a chain: lighter than the strip it sits on, and edged, so
/// each plugin stands apart from the strip at a glance.
pub const TILE: Rgba = rgb8(58, 58, 58);
/// What is pressed on it, while the finger is down.
pub const TILE_PRESS: Rgba = rgb8(76, 76, 76);
/// A plugin out of play (bypassed, off, missing): quieter, still a card.
pub const TILE_QUIET: Rgba = rgb8(45, 45, 45);
/// The edge of a plugin's card.
pub const TILE_EDGE: Rgba = rgb8(76, 76, 76);

/// The faint edge that keeps a card visible on a cheap display.
pub const HAIRLINE: Rgba = rgb8(52, 52, 52);
/// A ring that says "read this": notices, the selected chain.
pub const RING: Rgba = rgb8(92, 92, 92);
/// The loudest neutral ring: selection.
pub const RING_LOUD: Rgba = rgb8(168, 168, 168);

// --- ink: text is one white at fixed strengths ------------------------------

const fn ink(percent: u32) -> Rgba {
    with_alpha(rgb8(248, 248, 248), percent as f32 / 100.0)
}

/// Titles, values, selected rows.
pub const INK: Rgba = ink(95);
/// Body text and field contents.
pub const INK_BODY: Rgba = ink(85);
/// Secondary text, labels on glass buttons.
pub const INK_SOFT: Rgba = ink(72);
/// Unselected rows and quiet controls. The floor for anything clickable.
pub const INK_QUIET: Rgba = ink(64);
/// Captions and hints. The floor for any text.
pub const INK_FAINT: Rgba = ink(58);
/// Glyphs, rings and disabled states only; never words.
pub const INK_GHOST: Rgba = ink(38);

// --- the signal and the two warnings ----------------------------------------

/// Live, on, go. One lit thing per surface, plus LEDs and meters.
pub const SIGNAL: Rgba = rgb8(31, 244, 49);
/// Text on a lit or ink-filled control.
pub const SIGNAL_INK: Rgba = rgb8(8, 8, 8);
/// Worth a look: a level near the top, a busy processor.
pub const CAUTION: Rgba = rgb8(255, 176, 32);
/// Wrong now: a clip, a dropout, a fault, a mute that is on.
pub const ALERT: Rgba = rgb8(255, 69, 58);

// --- chain colours ------------------------------------------------------------

/// The colour a chain is known by: muted hues, away from the signal green,
/// the caution amber and the alert red, so that a colour is never read as
/// a state. Shown as a band across the top of the strip, never behind
/// words.
pub fn chain_color(color: olh_core::ChainColor) -> Rgba {
    use olh_core::ChainColor as C;
    match color {
        C::Blue => rgb8(78, 143, 234),
        C::Teal => rgb8(47, 179, 166),
        C::Indigo => rgb8(124, 124, 240),
        C::Violet => rgb8(176, 114, 224),
        C::Pink => rgb8(224, 106, 159),
        C::Sand => rgb8(203, 179, 124),
        C::Sage => rgb8(130, 170, 124),
        C::Slate => rgb8(132, 150, 174),
    }
}

/// How tall a chain's colour band is.
pub const CHAIN_BAND: f32 = 6.0;

// --- shape ------------------------------------------------------------------

pub const RADIUS_CARD: f32 = 14.0;
pub const RADIUS_GROUP: f32 = 10.0;
pub const RADIUS_ROW: f32 = 8.0;
/// Space between cards, and between a card and the window edge.
pub const GAP: f32 = 8.0;
/// Space inside a card.
pub const PAD: f32 = 12.0;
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
/// Section and status labels: as small as type goes, told apart from small
/// text by weight and colour, not by capitals.
pub const SIZE_CAPTION: f32 = 12.0;
/// Nothing on screen is set smaller than this (UI8's floor for interface
/// text: below 12 px needs an unusually good reason).
pub const SIZE_MIN: f32 = 12.0;

/// DM Sans, the face of everything but figures.
pub const SANS: &str = "DM Sans";
/// DM Mono: figures. Every digit is as wide as any other, so readouts hold
/// still while they change.
pub const MONO: &str = "DM Mono";

/// Regular weight: body text.
pub const REGULAR: FontWeight = FontWeight::NORMAL;
/// DM Sans Medium: labels that should stand out a little.
pub const MEDIUM: FontWeight = FontWeight::MEDIUM;
/// DM Sans SemiBold: titles, captions, button labels.
pub const SEMIBOLD: FontWeight = FontWeight::SEMIBOLD;

/// The font files, in the app so it looks the same on every machine.
const FONTS: [&[u8]; 5] = [
    include_bytes!("../../assets/fonts/DMSans-Regular.ttf"),
    include_bytes!("../../assets/fonts/DMSans-Medium.ttf"),
    include_bytes!("../../assets/fonts/DMSans-SemiBold.ttf"),
    include_bytes!("../../assets/fonts/DMMono-Regular.ttf"),
    include_bytes!("../../assets/fonts/DMMono-Medium.ttf"),
];

/// Register the fonts and set the components' theme to these tokens.
pub fn apply(cx: &mut App) {
    let fonts = FONTS
        .iter()
        .map(|bytes| std::borrow::Cow::Borrowed(*bytes))
        .collect();
    if let Err(err) = cx.text_system().add_fonts(fonts) {
        log::warn!("The app's fonts could not be loaded: {err}");
    }
    components(cx);
}

/// The family name used by the components' text.
pub fn sans() -> SharedString {
    SharedString::new_static(SANS)
}

/// The components' theme (menus, fields, dialogs, tooltips) set to these
/// tokens, so they read as part of the same app.
fn components(cx: &mut App) {
    use gpui_kit::component::{Theme, ThemeMode};
    use gpui_kit::Hsla;
    let c = |color: Rgba| -> Hsla { color.into() };
    Theme::change(ThemeMode::Dark, None, cx);
    Theme::update(cx, |t| {
        t.font_family = sans();
        t.font_size = px(SIZE_BODY);
        t.mono_font_family = SharedString::new_static(MONO);
        t.radius = px(RADIUS_ROW);
        t.radius_lg = px(RADIUS_GROUP);
        t.background = c(GROUND);
        t.foreground = c(INK_BODY);
        t.border = c(RING);
        t.input = c(HAIRLINE);
        t.ring = c(RING_LOUD);
        t.muted = c(ROW_QUIET);
        t.muted_foreground = c(INK_FAINT);
        t.accent = c(ROW_HOVER);
        t.accent_foreground = c(INK);
        t.popover = c(POPOVER);
        t.popover_foreground = c(INK_BODY);
        t.selection = c(with_alpha(RING_LOUD, 0.35));
        t.caret = c(INK);
        t.list_hover = c(ROW_HOVER);
        t.list_active = c(ROW_HOVER);
        t.button = c(ROW);
        t.button_hover = c(ROW_HOVER);
        t.button_active = c(ROW_HOVER);
        t.button_foreground = c(INK_SOFT);
        t.button_primary = c(INK);
        t.button_primary_hover = c(INK);
        t.button_primary_active = c(INK_BODY);
        t.button_primary_foreground = c(SIGNAL_INK);
        t.primary = c(INK);
        t.primary_foreground = c(SIGNAL_INK);
        t.danger = c(ALERT);
        t.warning = c(CAUTION);
        t.success = c(SIGNAL);
        t.scrollbar = c(with_alpha(GROUND, 0.0));
        t.scrollbar_thumb = c(RING);
        t.scrollbar_thumb_hover = c(RING_LOUD);
        // A list with more in it than shows keeps its scrollbar in view, as
        // it did before: a plugin cut in half at the bottom of a chain then
        // reads as "scroll for more", not as a mistake.
        t.scrollbar_mode = gpui_kit::component::scroll::ScrollbarMode::Always;
        t.overlay = c(with_alpha(GROUND, 0.6));
    });
}

#[cfg(test)]
fn over(fg: Rgba, bg: Rgba) -> [f32; 3] {
    let a = fg.a;
    let mix = |f: f32, b: f32| (f * a + b * (1.0 - a)) * 255.0;
    [mix(fg.r, bg.r), mix(fg.g, bg.g), mix(fg.b, bg.b)]
}

#[cfg(test)]
pub fn contrast(fg: Rgba, bg: Rgba) -> f32 {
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
    const SURFACES: [(&str, Rgba); 6] = [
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
    fn the_fonts_are_font_files() {
        for bytes in FONTS {
            // TrueType files start with version 1.0.
            assert_eq!(&bytes[..4], &[0, 1, 0, 0]);
        }
    }
}
