//! The parts the screens are built from, made of the tokens in [`theme`].
//! Every screen uses these rather than styling things itself, so the app
//! reads as one. `docs/DESIGN.md` explains the rules.
//!
//! Text helpers return a `Div` holding the text, so they can be styled
//! further and used as children anywhere. Controls carry their handlers;
//! see [`super::act`] for how a handler reaches the app.

use std::cell::Cell;
use std::rc::Rc;

use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::DropdownMenu;
use gpui_kit::component::{Icon, IconName, Selectable};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    div, px, AnyElement, App as Gpui, AppContext, ClickEvent, Context, Div, ElementId, Entity,
    FontWeight, InteractiveElement, Interactivity, IntoElement, ParentElement, Pixels, Point,
    Render, RenderOnce, Rgba, SharedString, Stateful, StatefulInteractiveElement, StyleRefinement,
    Styled, Subscription, Window,
};

use super::act::{Act, Frame};
use super::{theme, Action, UiState};

/// A click handler, as the controls keep them.
pub type OnClick = Rc<dyn Fn(&ClickEvent, &mut Window, &mut Gpui)>;

// --- text ---------------------------------------------------------------------

fn text(content: impl Into<SharedString>, size: f32, weight: FontWeight, color: Rgba) -> Div {
    div()
        .text_size(px(size))
        .font_weight(weight)
        .text_color(color)
        .child(content.into())
}

/// A section label: small capitals, quiet.
pub fn caption(content: impl AsRef<str>) -> Div {
    text(
        content.as_ref().to_uppercase(),
        theme::SIZE_CAPTION,
        theme::SEMIBOLD,
        theme::INK_FAINT,
    )
}

/// The name of the thing a card or dialog is about.
pub fn heading(content: impl Into<SharedString>) -> Div {
    text(content, theme::SIZE_HEADING, theme::SEMIBOLD, theme::INK)
}

/// The one title on screen.
pub fn title(content: impl Into<SharedString>) -> Div {
    text(content, theme::SIZE_TITLE, theme::SEMIBOLD, theme::INK)
}

/// Body text that should stand out a little.
pub fn strong(content: impl Into<SharedString>) -> Div {
    text(content, theme::SIZE_BODY, theme::MEDIUM, theme::INK)
}

/// Body text.
pub fn body(content: impl Into<SharedString>) -> Div {
    text(content, theme::SIZE_BODY, theme::REGULAR, theme::INK_BODY)
}

/// Secondary text.
pub fn soft(content: impl Into<SharedString>) -> Div {
    text(content, theme::SIZE_BODY, theme::REGULAR, theme::INK_SOFT)
}

/// A hint or explanation.
pub fn hint(content: impl Into<SharedString>) -> Div {
    text(content, theme::SIZE_SMALL, theme::REGULAR, theme::INK_FAINT)
}

/// A figure: fixed-width digits.
pub fn figure(content: impl Into<SharedString>) -> Div {
    text(content, theme::SIZE_BODY - 0.5, theme::REGULAR, theme::INK).font_family(theme::MONO)
}

/// A figure that is what a readout is about.
pub fn figure_strong(content: impl Into<SharedString>) -> Div {
    text(content, theme::SIZE_BODY, theme::MEDIUM, theme::INK).font_family(theme::MONO)
}

/// One line of text, cut short with an ellipsis when it does not fit.
pub fn line(content: impl Into<SharedString>) -> Div {
    div()
        .min_w_0()
        .overflow_hidden()
        .whitespace_nowrap()
        .text_ellipsis()
        .child(content.into())
}

// --- layout -------------------------------------------------------------------

/// Children side by side, centred on a line.
pub fn row() -> Div {
    div().flex().flex_row().items_center()
}

/// Children one above another.
pub fn column() -> Div {
    div().flex().flex_col()
}

/// Space that pushes what follows to the far end of a row.
pub fn fill() -> Div {
    div().flex_1()
}

// --- surfaces -----------------------------------------------------------------

/// A card: a panel of glass on the ground, with a hairline edge.
pub fn card() -> Div {
    column()
        .bg(theme::CARD)
        .border_1()
        .border_color(theme::HAIRLINE)
        .rounded(px(theme::RADIUS_CARD))
        .p(px(theme::PAD))
}

/// A titled group inside a dialog.
pub fn section(title: &str, content: impl IntoElement) -> Div {
    column().gap(px(6.0)).child(caption(title)).child(
        column()
            .gap(px(theme::TOUCH_GAP))
            .p(px(10.0))
            .bg(theme::ROW_QUIET)
            .rounded(px(theme::RADIUS_GROUP))
            .child(content),
    )
}

/// How loud a notice is.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Tone {
    /// Worth knowing.
    Neutral,
    /// Worth a look.
    Caution,
    /// Wrong now.
    Alert,
}

impl Tone {
    pub fn color(self) -> Rgba {
        match self {
            Tone::Neutral => theme::RING,
            Tone::Caution => theme::CAUTION,
            Tone::Alert => theme::ALERT,
        }
    }
}

/// A box for news that matters: a full ring where a card has only a
/// hairline.
pub fn notice(tone: Tone, content: impl IntoElement) -> Div {
    column()
        .gap(px(4.0))
        .p(px(10.0))
        .rounded(px(theme::RADIUS_GROUP))
        .border_1()
        .border_color(tone.color())
        .child(content)
}

/// What a list shows when it has nothing in it: what belongs here and how
/// to put it there.
pub fn empty_state(title: &str, body: &str) -> Div {
    column()
        .gap(px(4.0))
        .pt(px(6.0))
        .child(text(
            title.to_string(),
            theme::SIZE_BODY,
            theme::MEDIUM,
            theme::INK_SOFT,
        ))
        .child(hint(body.to_string()))
}

/// A line across a list with a few words in its middle, marking where
/// something changes in it.
pub fn labeled_rule(label: &str) -> Div {
    let rule = || div().flex_1().h(px(1.0)).bg(theme::RING);
    row()
        .gap(px(8.0))
        .py(px(4.0))
        .child(rule())
        .child(caption(label))
        .child(rule())
}

/// A thin bar for how far something that takes a while has got, 0 to 1.
pub fn progress_bar(fraction: f32) -> Div {
    let fraction = if fraction.is_finite() {
        fraction.clamp(0.0, 1.0)
    } else {
        0.0
    };
    div()
        .w_full()
        .h(px(4.0))
        .rounded(px(2.0))
        .bg(theme::WELL)
        .child(
            div()
                .h_full()
                .rounded(px(2.0))
                .bg(theme::SIGNAL)
                .w(gpui_kit::relative(fraction)),
        )
}

/// The frame of a row in a list. Rows rest on their card and lift under
/// the pointer; the selected one stays lifted and gets a ring.
pub fn row_frame(selected: bool, quiet: bool) -> Div {
    row()
        .min_h(px(theme::ROW_HEIGHT))
        .px(px(10.0))
        .gap(px(theme::TOUCH_GAP))
        .rounded(px(theme::RADIUS_ROW))
        .bg(if selected {
            theme::ROW_HOVER
        } else if quiet {
            theme::ROW_QUIET
        } else {
            theme::ROW
        })
        .border_1()
        .border_color(if selected {
            theme::RING_LOUD
        } else {
            theme::with_alpha(theme::RING, 0.0)
        })
        .hover(|s| s.bg(theme::ROW_HOVER))
}

/// A plugin's card on a chain: lighter than the strip, with an edge of its
/// own, quieter when the plugin is out of play.
pub fn tile_frame(quiet: bool) -> Div {
    column()
        .rounded(px(theme::RADIUS_ROW))
        .bg(if quiet {
            theme::TILE_QUIET
        } else {
            theme::TILE
        })
        .border_1()
        .border_color(theme::TILE_EDGE)
        .overflow_hidden()
}

/// A row of words and lights, not of controls: as tall as its text.
pub fn text_row() -> Div {
    row().gap(px(6.0))
}

// --- status lights --------------------------------------------------------------

/// A status light. Its meaning is always written next to it as well.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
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

/// How bright a pending light is now: it breathes once a second.
fn pulse() -> f32 {
    use std::time::{SystemTime, UNIX_EPOCH};
    let t = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f32())
        .unwrap_or_default();
    0.45 + 0.55 * (0.5 + 0.5 * (t * std::f32::consts::TAU).sin())
}

/// A light: a small disc, or a ring when off.
pub fn led(light: Led) -> Div {
    let size = px(9.0);
    let disc = div().size(size).flex_none().rounded_full();
    match light {
        Led::On => disc.bg(theme::SIGNAL),
        Led::Off => disc.border_1().border_color(theme::INK_GHOST),
        Led::Pending => disc.bg(theme::with_alpha(theme::SIGNAL, pulse())),
        Led::Caution => disc.bg(theme::CAUTION),
        Led::Alert => disc.bg(theme::ALERT),
    }
}

/// The word of a status light.
pub fn status_word(word: impl Into<SharedString>) -> Div {
    text(word, theme::SIZE_BODY, theme::MEDIUM, theme::INK_BODY)
}

/// A titled status light: what it is about, the light, and the word for
/// its state. The word carries the meaning; the colour only repeats it.
pub fn status_light(title: &str, light: Led, word: impl Into<SharedString>) -> Div {
    column().gap(px(2.0)).child(caption(title)).child(
        row()
            .gap(px(6.0))
            .child(led(light))
            .child(status_word(word)),
    )
}

/// A titled status readout whose line is built by the caller.
pub fn status_block(title: &str, content: impl IntoElement) -> Div {
    column().gap(px(2.0)).child(caption(title)).child(content)
}

// --- icons ----------------------------------------------------------------------

/// The small symbols.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Glyph {
    /// Three dots: more actions.
    More,
    Plus,
    Minus,
    Search,
    /// A small arrow pointing down: this opens a list.
    Chevron,
    /// The one before, the one after; pointing right, also a closed folder.
    Left,
    Right,
    /// A signal that comes in from the side.
    Sidechain,
    Close,
    Check,
}

impl Glyph {
    fn icon(self) -> IconName {
        match self {
            Glyph::More => IconName::Ellipsis,
            Glyph::Plus => IconName::Plus,
            Glyph::Minus => IconName::Minus,
            Glyph::Search => IconName::Search,
            Glyph::Chevron => IconName::ChevronDown,
            Glyph::Left => IconName::ChevronLeft,
            Glyph::Right => IconName::ChevronRight,
            Glyph::Sidechain => IconName::ArrowRight,
            Glyph::Close => IconName::Close,
            Glyph::Check => IconName::Check,
        }
    }
}

/// A symbol in the given colour, `size` pixels square.
pub fn glyph(symbol: Glyph, color: Rgba, size: f32) -> Icon {
    Icon::new(symbol.icon()).text_color(color).size(px(size))
}

// --- buttons --------------------------------------------------------------------

/// What a button is for decides how it looks.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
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

/// A pill-shaped button. It can carry a menu (see [`DropdownMenu`]).
#[derive(IntoElement)]
pub struct Pill {
    base: Stateful<Div>,
    text: SharedString,
    detail: Option<SharedString>,
    kind: Kind,
    height: f32,
    min_width: f32,
    enabled: bool,
    selected: bool,
    on_click: Option<OnClick>,
    tooltip: Option<SharedString>,
}

impl Pill {
    pub fn new(id: impl Into<ElementId>, text: impl Into<SharedString>) -> Self {
        Self {
            base: div().id(id),
            text: text.into(),
            detail: None,
            kind: Kind::Glass,
            height: theme::CONTROL_HEIGHT,
            min_width: 0.0,
            enabled: true,
            selected: false,
            on_click: None,
            tooltip: None,
        }
    }

    pub fn kind(mut self, kind: Kind) -> Self {
        self.kind = kind;
        self
    }

    /// A quieter second part of the label, after the first.
    pub fn detail(mut self, detail: impl Into<SharedString>) -> Self {
        self.detail = Some(detail.into());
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

    pub fn tooltip(mut self, text: impl Into<SharedString>) -> Self {
        self.tooltip = Some(text.into());
        self
    }

    pub fn on_click(mut self, f: impl Fn(&ClickEvent, &mut Window, &mut Gpui) + 'static) -> Self {
        self.on_click = Some(Rc::new(f));
        self
    }

    fn colors(&self) -> (Rgba, Rgba, Rgba) {
        let lit = self.enabled;
        // (rest, hover, ink)
        match (self.kind, lit) {
            // Not ready is unlit glass, never a dimmed signal.
            (Kind::Signal, false) => (theme::ROW, theme::ROW, theme::INK_FAINT),
            (Kind::Signal, true) => (theme::SIGNAL, theme::SIGNAL, theme::SIGNAL_INK),
            (Kind::Alert, _) => (theme::ALERT, theme::ALERT, theme::SIGNAL_INK),
            (Kind::Caution, _) => (theme::CAUTION, theme::CAUTION, theme::SIGNAL_INK),
            (Kind::Ink, true) => (theme::INK, theme::INK, theme::SIGNAL_INK),
            (Kind::Ink, false) => (theme::ROW, theme::ROW, theme::INK_FAINT),
            (Kind::Glass, true) if self.selected => {
                (theme::ROW_HOVER, theme::ROW_HOVER, theme::INK)
            }
            (Kind::Glass, true) => (theme::ROW, theme::ROW_HOVER, theme::INK_SOFT),
            (Kind::Glass, false) => (theme::ROW_QUIET, theme::ROW_QUIET, theme::INK_FAINT),
            (Kind::Ghost, true) => (
                theme::with_alpha(theme::ROW, 0.0),
                theme::with_alpha(theme::ROW_HOVER, 0.6),
                if self.selected {
                    theme::INK
                } else {
                    theme::INK_QUIET
                },
            ),
            (Kind::Ghost, false) => (
                theme::with_alpha(theme::ROW, 0.0),
                theme::with_alpha(theme::ROW, 0.0),
                theme::INK_GHOST,
            ),
        }
    }
}

impl Styled for Pill {
    fn style(&mut self) -> &mut StyleRefinement {
        self.base.style()
    }
}

impl InteractiveElement for Pill {
    fn interactivity(&mut self) -> &mut Interactivity {
        self.base.interactivity()
    }
}

impl StatefulInteractiveElement for Pill {}

impl Selectable for Pill {
    fn selected(mut self, selected: bool) -> Self {
        self.selected = selected;
        self
    }

    fn is_selected(&self) -> bool {
        self.selected
    }
}

impl DropdownMenu for Pill {}

impl RenderOnce for Pill {
    fn render(self, _window: &mut Window, _cx: &mut Gpui) -> impl IntoElement {
        let (rest, hover, ink) = self.colors();
        let weight = match self.kind {
            Kind::Ghost => theme::REGULAR,
            Kind::Glass => theme::MEDIUM,
            _ => theme::SEMIBOLD,
        };
        let size = if self.kind == Kind::Ghost {
            theme::SIZE_SMALL
        } else {
            theme::SIZE_BODY
        };
        let padding = if self.kind == Kind::Ghost { 6.0 } else { 14.0 };
        let enabled = self.enabled;
        let tooltip = self.tooltip.clone();
        // What a screen reader says: the words on it, and what they are
        // about when the tooltip adds to them.
        let label: SharedString = match &self.detail {
            Some(detail) => format!("{} {detail}", self.text).into(),
            None => self.text.clone(),
        };
        self.base
            .role(gpui_kit::Role::Button)
            .aria_label(label)
            .when_some(tooltip.clone(), |this, text| this.aria_description(text))
            .flex()
            .flex_row()
            .flex_none()
            .items_center()
            .justify_center()
            .gap(px(10.0))
            .h(px(self.height))
            .min_w(px(self.min_width.max(self.height)))
            .px(px(padding))
            .rounded(px(self.height / 2.0))
            .bg(rest)
            .text_color(ink)
            .text_size(px(size))
            .font_weight(weight)
            .whitespace_nowrap()
            .when(enabled, |this| {
                this.cursor_pointer()
                    .hover(move |s| s.bg(hover))
                    .active(|s| s.opacity(0.85))
            })
            .child(self.text)
            .when_some(self.detail, |this, detail| {
                this.child(
                    div()
                        .font_weight(theme::REGULAR)
                        .text_color(if self.kind == Kind::Glass {
                            theme::INK_FAINT
                        } else {
                            ink
                        })
                        .child(detail),
                )
            })
            .when_some(self.on_click.filter(|_| enabled), |this, f| {
                this.on_click(move |e, w, cx| f(e, w, cx))
            })
            .when_some(tooltip, |this, text| this.tooltip(tooltip_text(text)))
    }
}

/// A tooltip builder for `.tooltip(...)` on any element with an id: a few
/// words, wrapped when they run long.
pub fn tooltip_text(
    text: impl Into<SharedString>,
) -> impl Fn(&mut Window, &mut Gpui) -> gpui_kit::AnyView + 'static {
    let text: SharedString = text.into();
    move |window, cx| {
        let text = text.clone();
        gpui_kit::component::tooltip::Tooltip::element(move |_, _| {
            div()
                .max_w(px(TOOLTIP_WIDTH))
                .py(px(2.0))
                .line_height(gpui_kit::relative(1.35))
                .child(text.clone())
        })
        .build(window, cx)
    }
}

/// How wide a tooltip grows before its text wraps.
pub const TOOLTIP_WIDTH: f32 = 340.0;

/// A round button that shows only a symbol. `name` says what it does, in
/// its tooltip. The symbol is small; what is pressed is a fingertip across.
#[derive(IntoElement)]
pub struct IconButton {
    base: Stateful<Div>,
    glyph: Glyph,
    name: SharedString,
    selected: bool,
    enabled: bool,
    size: f32,
    color: Rgba,
    on_click: Option<OnClick>,
}

/// Width of the disc an icon button shows under the pointer.
pub const ICON_DISC: f32 = 30.0;

impl IconButton {
    pub fn new(id: impl Into<ElementId>, glyph: Glyph, name: impl Into<SharedString>) -> Self {
        Self {
            base: div().id(id),
            glyph,
            name: name.into(),
            selected: false,
            enabled: true,
            size: theme::TOUCH,
            color: theme::INK_SOFT,
            on_click: None,
        }
    }

    pub fn enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }

    pub fn on_click(mut self, f: impl Fn(&ClickEvent, &mut Window, &mut Gpui) + 'static) -> Self {
        self.on_click = Some(Rc::new(f));
        self
    }
}

impl Styled for IconButton {
    fn style(&mut self) -> &mut StyleRefinement {
        self.base.style()
    }
}

impl InteractiveElement for IconButton {
    fn interactivity(&mut self) -> &mut Interactivity {
        self.base.interactivity()
    }
}

impl StatefulInteractiveElement for IconButton {}

impl Selectable for IconButton {
    fn selected(mut self, selected: bool) -> Self {
        self.selected = selected;
        self
    }

    fn is_selected(&self) -> bool {
        self.selected
    }
}

impl DropdownMenu for IconButton {}

impl RenderOnce for IconButton {
    fn render(self, _window: &mut Window, _cx: &mut Gpui) -> impl IntoElement {
        let enabled = self.enabled;
        let color = if enabled {
            self.color
        } else {
            theme::INK_GHOST
        };
        let disc = ICON_DISC.min(self.size);
        let selected = self.selected;
        self.base
            .role(gpui_kit::Role::Button)
            .aria_label(self.name.clone())
            .group("icon-button")
            .size(px(self.size))
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .when(enabled, |this| this.cursor_pointer())
            .tooltip(tooltip_text(self.name))
            .child(
                div()
                    .size(px(disc))
                    .rounded_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .when(selected, |d| d.bg(theme::ROW_HOVER))
                    .when(enabled, |d| {
                        d.group_hover("icon-button", |s| s.bg(theme::ROW_HOVER))
                    })
                    .child(glyph(self.glyph, color, 16.0)),
            )
            .when_some(self.on_click.filter(|_| enabled), |this, f| {
                this.on_click(move |e, w, cx| f(e, w, cx))
            })
    }
}

/// A choice between a few options, all visible: the chosen one is raised.
/// `pick` runs with the option pressed.
pub fn segmented<T: Copy + PartialEq + 'static>(
    id: impl Into<SharedString>,
    current: T,
    options: &[(T, &str, &str)],
    act: &Act,
    pick: impl Fn(&mut UiState, &mut Vec<Action>, T) + 'static,
) -> Div {
    let id: SharedString = id.into();
    let pick = Rc::new(pick);
    let mut group = row()
        .flex_none()
        .p(px(3.0))
        .gap(px(2.0))
        .rounded_full()
        .bg(theme::WELL);
    for (index, (value, label, hint)) in options.iter().enumerate() {
        let chosen = *value == current;
        let value = *value;
        let pick = pick.clone();
        let act = act.clone();
        let mut option = div()
            .id((id.clone(), index))
            .h(px(theme::CONTROL_HEIGHT - 6.0))
            .px(px(12.0))
            .flex()
            .items_center()
            .justify_center()
            .rounded_full()
            .text_size(px(theme::SIZE_SMALL))
            .whitespace_nowrap()
            .cursor_pointer()
            .on_click(move |_, _, cx| {
                let pick = pick.clone();
                act.update(cx, move |state, actions| pick(state, actions, value))
            })
            .child(label.to_string());
        option = if chosen {
            option
                .bg(theme::ROW_HOVER)
                .text_color(theme::INK)
                .font_weight(theme::MEDIUM)
        } else {
            option
                .text_color(theme::INK_QUIET)
                .hover(|s| s.text_color(theme::INK))
        };
        if !hint.is_empty() {
            option = option.tooltip(tooltip_text(hint.to_string()));
        }
        group = group.child(option);
    }
    group
}

/// A checkbox: a ringed box that fills, with a tick, when it is on.
/// `toggle` runs with the new value.
pub fn check(
    id: impl Into<ElementId>,
    on: bool,
    label: impl Into<SharedString>,
    act: &Act,
    toggle: impl Fn(&mut UiState, &mut Vec<Action>, bool) + 'static,
) -> Stateful<Div> {
    let act = act.clone();
    let toggle = Rc::new(toggle);
    let box_ = div()
        .size(px(18.0))
        .flex_none()
        .rounded(px(5.0))
        .flex()
        .items_center()
        .justify_center()
        .map(|b| {
            if on {
                b.bg(theme::INK)
                    .child(glyph(Glyph::Check, theme::SIGNAL_INK, 13.0))
            } else {
                b.border_1().border_color(theme::INK_QUIET)
            }
        });
    div()
        .id(id)
        .flex()
        .flex_row()
        .items_center()
        .gap(px(8.0))
        .min_h(px(theme::TOUCH))
        .cursor_pointer()
        .child(box_)
        .child(
            div()
                .text_size(px(theme::SIZE_BODY))
                .text_color(theme::INK_BODY)
                .child(label.into()),
        )
        .on_click(move |_, _, cx| {
            let toggle = toggle.clone();
            act.update(cx, move |state, actions| toggle(state, actions, !on))
        })
}

/// One of a row of small on/off choices (the sixteen MIDI channels): a
/// fingertip square, raised when on, ringed when off.
pub fn toggle_chip(
    id: impl Into<ElementId>,
    on: bool,
    label: impl Into<SharedString>,
) -> Stateful<Div> {
    let chip = div()
        .id(id)
        .size(px(theme::TOUCH))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(theme::RADIUS_ROW))
        .text_size(px(theme::SIZE_SMALL))
        .cursor_pointer()
        .child(label.into());
    if on {
        chip.bg(theme::ROW_HOVER)
            .text_color(theme::INK)
            .font_weight(theme::MEDIUM)
    } else {
        chip.border_1()
            .border_color(theme::HAIRLINE)
            .text_color(theme::INK_QUIET)
            .hover(|s| s.bg(theme::ROW))
    }
}

/// Width of a stepper's figure: room for `C♯-2` or `−48`.
pub const STEPPER_FIGURE: f32 = 52.0;

/// A choice of colour in a menu: a swatch, its name, and a tick when it is
/// the one chosen.
pub fn swatch(color: Option<Rgba>) -> Div {
    let disc = div().size(px(14.0)).rounded_full().flex_none();
    match color {
        Some(color) => disc.bg(color),
        None => disc.border_1().border_color(theme::INK_QUIET),
    }
}

// --- text fields ----------------------------------------------------------------

/// A text field bound to a piece of the interface's state: what is typed is
/// written to it as it is typed, and a change made to it elsewhere shows
/// in the field.
pub struct Field {
    bound: Entity<Bound>,
}

/// What a field does as it is typed in.
type OnText = Rc<dyn Fn(&mut UiState, String)>;
/// What Return does in a field.
type OnEnter = Rc<dyn Fn(&mut UiState, &mut Vec<Action>, String)>;

struct Bound {
    input: Entity<InputState>,
    act: Act,
    on_change: OnText,
    on_enter: Option<OnEnter>,
    _subscription: Subscription,
}

impl Render for Bound {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

/// A single-line text field showing `value`. `on_change` gets each change
/// as it is typed.
pub fn text_field(
    f: &mut Frame,
    id: impl Into<ElementId>,
    value: &str,
    placeholder: &str,
    on_change: impl Fn(&mut UiState, String) + 'static,
) -> Field {
    let act = f.act.clone();
    let placeholder: SharedString = placeholder.to_string().into();
    let initial: SharedString = value.to_string().into();
    let bound = f.window.use_keyed_state(id, f.cx, move |window, cx| {
        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(placeholder)
                .default_value(initial)
        });
        let subscription = cx.subscribe(
            &input,
            |bound: &mut Bound, input, event: &InputEvent, cx| {
                let typed = input.read(cx).value().to_string();
                match event {
                    InputEvent::Change => {
                        let on_change = bound.on_change.clone();
                        bound.act.state(cx, move |state| on_change(state, typed));
                    }
                    InputEvent::PressEnter { .. } => {
                        if let Some(on_enter) = bound.on_enter.clone() {
                            bound
                                .act
                                .update(cx, move |state, actions| on_enter(state, actions, typed));
                        }
                    }
                    _ => {}
                }
            },
        );
        Bound {
            input,
            act,
            on_change: Rc::new(|_, _| {}),
            on_enter: None,
            _subscription: subscription,
        }
    });
    let on_change: OnText = Rc::new(on_change);
    bound.update(f.cx, |b, _| {
        b.on_change = on_change;
        b.on_enter = None;
    });
    let input = bound.read(f.cx).input.clone();
    f.text_field(&input);
    if input.read(f.cx).value().as_ref() != value {
        let value = value.to_string();
        let window = &mut *f.window;
        input.update(f.cx, |i, cx| i.set_value(value, window, cx));
    }
    Field { bound }
}

impl Field {
    /// What Return does in the field, with what is typed.
    pub fn on_enter(
        self,
        f: &mut Frame,
        handler: impl Fn(&mut UiState, &mut Vec<Action>, String) + 'static,
    ) -> Self {
        let handler: OnEnter = Rc::new(handler);
        self.bound.update(f.cx, |b, _| b.on_enter = Some(handler));
        self
    }

    /// Give the field the keyboard.
    pub fn focus(self, f: &mut Frame) -> Self {
        let input = self.bound.read(f.cx).input.clone();
        let window = &mut *f.window;
        input.update(f.cx, |i, cx| i.focus(window, cx));
        self
    }

    /// The field, to put on screen.
    pub fn element(&self, cx: &Gpui) -> Input {
        Input::new(&self.bound.read(cx).input)
    }
}

/// A text field with the search symbol in it.
pub fn search_field(
    f: &mut Frame,
    id: impl Into<ElementId>,
    value: &str,
    placeholder: &str,
    on_change: impl Fn(&mut UiState, String) + 'static,
) -> AnyElement {
    let field = text_field(f, id, value, placeholder, on_change);
    field
        .element(f.cx)
        .prefix(glyph(Glyph::Search, theme::INK_FAINT, 14.0))
        .cleanable(true)
        .into_any_element()
}

// --- floating windows -------------------------------------------------------------

/// Where floating windows are and which is in front.
#[derive(Default)]
pub struct Panels {
    positions: std::collections::HashMap<&'static str, Point<Pixels>>,
    /// Back to front.
    order: Vec<&'static str>,
}

impl Panels {
    fn position(&self, id: &'static str, default: (f32, f32)) -> Point<Pixels> {
        self.positions
            .get(id)
            .copied()
            .unwrap_or_else(|| gpui_kit::point(px(default.0), px(default.1)))
    }

    /// Bring a window to the front.
    pub fn raise(&mut self, id: &'static str) {
        self.order.retain(|other| *other != id);
        self.order.push(id);
    }

    /// Where a window is in front-to-back order: higher is nearer.
    pub fn depth(&self, id: &'static str) -> usize {
        self.order
            .iter()
            .position(|other| *other == id)
            .map_or(0, |i| i + 1)
    }

    pub fn move_to(&mut self, id: &'static str, at: Point<Pixels>) {
        self.positions.insert(id, at);
    }
}

/// A floating window being moved by its title bar, and where in the title
/// bar it was taken hold of.
#[derive(Clone)]
pub struct PanelDrag {
    pub id: &'static str,
    pub grab: Rc<Cell<Point<Pixels>>>,
}

/// What a dragged window shows under the pointer: nothing (the window
/// itself follows).
pub struct NoGhost;

impl Render for NoGhost {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

/// A floating window over the main window: a title bar to move it by and
/// a close button, and its contents scrolling when they do not fit.
/// `close` runs when its close button is pressed.
pub struct Panel {
    pub id: &'static str,
    pub title: SharedString,
    pub width: f32,
    pub default_position: (f32, f32),
    /// Actions its close button asks for, besides closing it.
    pub on_close: Option<OnClose>,
}

/// What else a floating window's close button does.
pub type OnClose = Rc<dyn Fn(&mut UiState, &mut Vec<Action>)>;

impl Panel {
    pub fn new(id: &'static str, title: impl Into<SharedString>) -> Self {
        Self {
            id,
            title: title.into(),
            width: 480.0,
            default_position: (320.0, 120.0),
            on_close: None,
        }
    }

    pub fn width(mut self, width: f32) -> Self {
        self.width = width;
        self
    }

    pub fn at(mut self, x: f32, y: f32) -> Self {
        self.default_position = (x, y);
        self
    }

    /// What else closing it does: the actions it asks for (a learn it
    /// started stops).
    pub fn on_close(mut self, f: impl Fn(&mut UiState, &mut Vec<Action>) + 'static) -> Self {
        self.on_close = Some(Rc::new(f));
        self
    }

    /// The window around `content`, placed where it was left.
    pub fn show(
        self,
        state: &UiState,
        window: &Window,
        act: &Act,
        close: impl Fn(&mut UiState) + 'static,
        content: impl IntoElement,
    ) -> (usize, AnyElement) {
        let id = self.id;
        let at = state.panels.position(id, self.default_position);
        let viewport = window.viewport_size();
        // Never lost off the edge of the window.
        let x =
            at.x.max(px(0.0))
                .min((viewport.width - px(120.0)).max(px(0.0)));
        let y =
            at.y.max(px(0.0))
                .min((viewport.height - px(60.0)).max(px(0.0)));
        let max_height = (viewport.height - y - px(theme::GAP)).max(px(160.0));
        let close_act = act.clone();
        let on_close = self.on_close.clone();
        let raise_act = act.clone();
        let grab = Rc::new(Cell::new(gpui_kit::point(px(0.0), px(0.0))));
        let title_bar = row()
            .id((id, 0usize))
            .h(px(46.0))
            .pl(px(16.0))
            .pr(px(4.0))
            .flex_none()
            .cursor_grab()
            .child(div().flex_1().child(heading(self.title.clone())))
            .child(
                IconButton::new((id, 1usize), Glyph::Close, "Close").on_click(move |_, _, cx| {
                    close_act.update(cx, |state, actions| {
                        close(state);
                        if let Some(also) = &on_close {
                            also(state, actions);
                        }
                    })
                }),
            )
            .on_drag(
                PanelDrag {
                    id,
                    grab: grab.clone(),
                },
                move |drag: &PanelDrag, offset, _window, cx| {
                    drag.grab.set(offset);
                    cx.new(|_| NoGhost)
                },
            );
        let element = column()
            .id(id)
            .absolute()
            .left(x)
            .top(y)
            .w(px(self.width))
            .max_h(max_height)
            .bg(theme::POPOVER)
            .border_1()
            .border_color(theme::RING)
            .rounded(px(theme::RADIUS_CARD))
            .shadow_lg()
            .occlude()
            .on_mouse_down(gpui_kit::MouseButton::Left, move |_, _, cx| {
                raise_act.state(cx, |state| state.panels.raise(id))
            })
            .child(title_bar)
            .child(
                column()
                    .id((id, 2usize))
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .px(px(16.0))
                    .pb(px(16.0))
                    .gap(px(theme::TOUCH_GAP))
                    .child(content),
            )
            .into_any_element();
        (state.panels.depth(id), element)
    }
}

// --- panels that can be made bigger or smaller -------------------------------------

/// A side of the window that can be made bigger or smaller by dragging its
/// edge.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Edge {
    /// The CPU timeline along the bottom: its height.
    Timeline,
    /// The plugin list on the left: its width.
    Browser,
    /// The cues and snapshots on the right: its width.
    Show,
}

impl Edge {
    /// The size it starts at, and goes back to when its edge is pressed
    /// twice.
    pub fn default_size(self) -> f32 {
        match self {
            Edge::Timeline => 150.0,
            Edge::Browser => 246.0,
            Edge::Show => 260.0,
        }
    }

    /// The smallest it can be: room for its toolbar or its controls.
    pub fn min_size(self) -> f32 {
        match self {
            Edge::Timeline => 132.0,
            Edge::Browser => 246.0,
            Edge::Show => 232.0,
        }
    }

    /// Dragging along the pointer's way makes it bigger: up for the
    /// timeline, right for the plugin list, left for the show column.
    fn grows(self, from: Point<Pixels>, to: Point<Pixels>) -> f32 {
        match self {
            Edge::Timeline => f32::from(from.y - to.y),
            Edge::Browser => f32::from(to.x - from.x),
            Edge::Show => f32::from(from.x - to.x),
        }
    }
}

/// How big the sides of the window are.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PanelSizes {
    pub timeline: f32,
    pub browser: f32,
    pub show: f32,
}

impl Default for PanelSizes {
    fn default() -> Self {
        Self {
            timeline: Edge::Timeline.default_size(),
            browser: Edge::Browser.default_size(),
            show: Edge::Show.default_size(),
        }
    }
}

impl PanelSizes {
    pub fn get(&self, edge: Edge) -> f32 {
        match edge {
            Edge::Timeline => self.timeline,
            Edge::Browser => self.browser,
            Edge::Show => self.show,
        }
    }

    /// Set a side's size, in whole pixels and never below its least.
    pub fn set(&mut self, edge: Edge, size: f32) {
        let size = if size.is_finite() {
            size.round().max(edge.min_size())
        } else {
            edge.default_size()
        };
        match edge {
            Edge::Timeline => self.timeline = size,
            Edge::Browser => self.browser = size,
            Edge::Show => self.show = size,
        }
    }

    /// A side's size as it fits in a window `room` big along its way, with
    /// `keep` left for the rest.
    pub fn fitted(&self, edge: Edge, room: f32, keep: f32) -> f32 {
        let most = (room - keep).max(edge.min_size());
        self.get(edge).clamp(edge.min_size(), most)
    }

    /// The sizes as drawn in a window `width` by `height`: the chains keep
    /// room for their cards between the side columns, and the header and
    /// the chains keep theirs above the timeline. `browser` says whether
    /// the plugin list is shown.
    pub fn shown(&self, width: f32, height: f32, browser: bool) -> PanelSizes {
        /// The least the chains between the columns keep.
        const CHAINS: f32 = 420.0;
        /// The least the header, the chains and the status bar keep.
        const ABOVE: f32 = 360.0;
        let browser_width = if browser {
            self.fitted(Edge::Browser, width, Edge::Show.min_size() + CHAINS)
        } else {
            0.0
        };
        PanelSizes {
            timeline: self.fitted(Edge::Timeline, height, ABOVE),
            browser: if browser { browser_width } else { self.browser },
            show: self.fitted(Edge::Show, width, browser_width + CHAINS),
        }
    }
}

/// An edge being dragged: which, and where the pointer and the size were
/// when the drag began (learnt from its first move).
#[derive(Clone)]
pub struct EdgeDrag {
    pub edge: Edge,
    pub start: Rc<Cell<Option<DragStart>>>,
}

/// Where the pointer was and how big the side was when a drag of its edge
/// began.
type DragStart = (Point<Pixels>, f32);

impl EdgeDrag {
    /// The size the side has with the pointer at `at`, given its size `now`
    /// and where the pointer went down on the edge (`pressed`), if known.
    pub fn size_at(&self, pressed: Option<Point<Pixels>>, at: Point<Pixels>, now: f32) -> f32 {
        let (from, size) = match self.start.get() {
            Some(start) => start,
            None => {
                let start = (pressed.unwrap_or(at), now);
                self.start.set(Some(start));
                start
            }
        };
        size + self.edge.grows(from, at)
    }
}

/// The edge of a side of the window, to drag: as wide as the gap between
/// the cards, with a line that shows under the pointer. Pressed twice, it
/// puts the side back to its first size.
pub fn edge_handle(edge: Edge, act: &Act) -> Stateful<Div> {
    let across = edge == Edge::Timeline;
    let reset = act.clone();
    let line = div()
        .rounded_full()
        .bg(theme::with_alpha(theme::RING_LOUD, 0.0));
    let line = if across {
        line.h(px(2.0)).w(px(48.0))
    } else {
        line.w(px(2.0)).h(px(48.0))
    };
    div()
        .id(match edge {
            Edge::Timeline => "edge-timeline",
            Edge::Browser => "edge-browser",
            Edge::Show => "edge-show",
        })
        .group("edge")
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .map(|this| {
            if across {
                this.h(px(theme::GAP)).w_full().cursor_row_resize()
            } else {
                this.w(px(theme::GAP)).h_full().cursor_col_resize()
            }
        })
        .child(line.group_hover("edge", |s| s.bg(theme::RING_LOUD)))
        .tooltip(tooltip_text(match edge {
            Edge::Timeline => "Drag to make the CPU timeline taller or shorter",
            Edge::Browser => "Drag to make the plugin list wider or narrower",
            Edge::Show => "Drag to make the cues and snapshots wider or narrower",
        }))
        .on_mouse_down(gpui_kit::MouseButton::Left, {
            let act = act.clone();
            move |event, _, cx| {
                let at = event.position;
                act.state(cx, |state| state.edge_pressed = Some((edge, at)));
            }
        })
        .on_click(move |event, _, cx| {
            if event.click_count() >= 2 {
                reset.state(cx, |state| state.panel_sizes.set(edge, edge.default_size()));
            }
        })
        .on_drag(
            EdgeDrag {
                edge,
                start: Rc::new(Cell::new(None)),
            },
            |_, _, _, cx| cx.new(|_| NoGhost),
        )
}

// --- the question asked before what cannot be undone ------------------------------

/// A question asked before something that cannot be undone.
#[derive(Clone, Debug, PartialEq)]
pub struct Confirmation {
    /// The action as a question: "Remove Lead Vox?"
    pub title: String,
    /// What is lost.
    pub body: String,
    /// The button that goes ahead, named after the action: "Remove chain".
    pub confirm: String,
    /// A second way on, named after what it does: "Quit without saving".
    pub alternative: Option<String>,
}

/// One of the buttons of a question, in the order they are shown and Tab
/// goes through them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Answer {
    Alternative,
    Cancel,
    Confirm,
}

impl Confirmation {
    /// The buttons, left to right.
    pub fn answers(&self) -> Vec<Answer> {
        let mut answers = Vec::new();
        if self.alternative.is_some() {
            answers.push(Answer::Alternative);
        }
        answers.extend([Answer::Cancel, Answer::Confirm]);
        answers
    }

    /// The button that has the keyboard when the question opens: Cancel,
    /// so that a key pressed by habit changes nothing.
    pub fn first_focus(&self) -> usize {
        self.answers()
            .iter()
            .position(|a| *a == Answer::Cancel)
            .unwrap_or(0)
    }

    /// The button Tab (or Shift-Tab, `back`) moves the keyboard to, round
    /// the question and never out of it.
    pub fn next_focus(&self, at: usize, back: bool) -> usize {
        let n = self.answers().len();
        if back {
            (at + n - 1) % n
        } else {
            (at + 1) % n
        }
    }
}

/// What stops the cues from inside a question.
pub type StopCues = Box<dyn Fn(&mut Window, &mut Gpui)>;

/// The question over a dimmed window, with a way back and a way (or two)
/// on. `focused` is the button the keyboard is on: it is ringed, Return
/// or Space presses it, and a screen reader announces it. `stop_cues`,
/// given while cues run, adds their Stop under the question.
pub fn confirmation(
    question: &Confirmation,
    focused: usize,
    focus: &gpui_kit::FocusHandle,
    answer: impl Fn(Answer, &mut Window, &mut Gpui) + 'static,
    stop_cues: Option<StopCues>,
) -> impl IntoElement {
    let answer = Rc::new(answer);
    let answers = question.answers();
    let buttons = answers.iter().enumerate().map(|(index, which)| {
        let (id, label, kind) = match which {
            Answer::Alternative => (
                "confirm-alternative",
                question.alternative.clone().unwrap_or_default(),
                Kind::Glass,
            ),
            Answer::Cancel => ("confirm-back", "Cancel".to_string(), Kind::Glass),
            Answer::Confirm => ("confirm-go", question.confirm.clone(), Kind::Ink),
        };
        let has_focus = index == focused;
        let answer = answer.clone();
        let which = *which;
        div()
            .id(("confirm-ring", index))
            .p(px(2.0))
            .rounded(px(theme::TOUCH))
            .border_2()
            .border_color(if has_focus {
                theme::RING_LOUD
            } else {
                theme::with_alpha(theme::RING_LOUD, 0.0)
            })
            .child({
                let pill = Pill::new(id, label)
                    .kind(kind)
                    .on_click(move |_, window, cx| answer(which, window, cx));
                // The ringed button is the one a screen reader announces.
                if has_focus {
                    pill.aria_active_descendant()
                } else {
                    pill
                }
            })
    });
    div()
        .id("confirmation")
        .absolute()
        .inset_0()
        .occlude()
        .bg(theme::with_alpha(theme::GROUND, 0.6))
        .flex()
        .items_center()
        .justify_center()
        .child(
            column()
                .id("confirmation-dialog")
                .track_focus(focus)
                .role(gpui_kit::Role::AlertDialog)
                .aria_label(question.title.clone())
                .aria_description(question.body.clone())
                .w(px(if question.alternative.is_some() {
                    480.0
                } else {
                    400.0
                }))
                .gap(px(10.0))
                .p(px(20.0))
                .bg(theme::POPOVER)
                .border_1()
                .border_color(theme::RING)
                .rounded(px(theme::RADIUS_CARD))
                .shadow_lg()
                .child(heading(question.title.clone()))
                .child(body(question.body.clone()))
                .child(
                    row()
                        .pt(px(6.0))
                        .gap(px(theme::TOUCH_GAP - 4.0))
                        .child(fill())
                        .children(buttons),
                )
                .child(hint(
                    "Tab moves between the buttons · Return presses the ringed one · \
                     Escape cancels",
                ))
                // While cues run, stopping them is never held up by a
                // question: it loses nothing.
                .when_some(stop_cues, |this, stop| {
                    this.child(
                        row()
                            .pt(px(4.0))
                            .gap(px(theme::TOUCH_GAP))
                            .border_t_1()
                            .border_color(theme::HAIRLINE)
                            .child(body("Cues are running").flex_1())
                            .child(
                                Pill::new("confirm-stop-cues", "Stop cues")
                                    .kind(Kind::Glass)
                                    .tooltip("Stop every running fade and wait (⌘⎋)")
                                    .on_click(move |_, window, cx| stop(window, cx)),
                            ),
                    )
                }),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sides_are_resized_by_dragging_their_edges() {
        let mut sizes = PanelSizes::default();
        let drag = EdgeDrag {
            edge: Edge::Timeline,
            start: Rc::new(Cell::new(None)),
        };
        let at = |x: f32, y: f32| gpui_kit::point(px(x), px(y));
        // The drag is recognised a few pixels after the press: the size
        // follows the pointer from where it went down.
        assert_eq!(
            drag.size_at(Some(at(10.0, 506.0)), at(10.0, 500.0), sizes.timeline),
            156.0
        );
        // Up is taller; the size it began at counts, not the one since.
        sizes.set(Edge::Timeline, drag.size_at(None, at(10.0, 446.0), 999.0));
        assert_eq!(sizes.timeline, 210.0);
        // Never below the least, and never more than the window leaves.
        sizes.set(Edge::Timeline, drag.size_at(None, at(10.0, 900.0), 0.0));
        assert_eq!(sizes.timeline, Edge::Timeline.min_size());
        sizes.set(Edge::Timeline, 2000.0);
        assert_eq!(sizes.fitted(Edge::Timeline, 900.0, 400.0), 500.0);
        sizes.set(Edge::Timeline, f32::NAN);
        assert_eq!(sizes.timeline, Edge::Timeline.default_size());
        // The side columns leave the chains room, the timeline leaves the
        // chains theirs; a small window gives each side its least.
        sizes.set(Edge::Browser, 900.0);
        sizes.set(Edge::Show, 900.0);
        let shown = sizes.shown(1320.0, 820.0, true);
        assert_eq!(shown.browser, 1320.0 - 232.0 - 420.0);
        assert_eq!(shown.show, Edge::Show.min_size());
        let shown = sizes.shown(1320.0, 820.0, false);
        assert_eq!(shown.show, 900.0);
        let shown = sizes.shown(400.0, 300.0, true);
        assert_eq!(shown.browser, Edge::Browser.min_size());
        assert_eq!(shown.show, Edge::Show.min_size());
        assert_eq!(shown.timeline, Edge::Timeline.min_size());
        // The plugin list grows to the right, the show column to the left.
        let browser = EdgeDrag {
            edge: Edge::Browser,
            start: Rc::new(Cell::new(None)),
        };
        browser.size_at(None, at(250.0, 0.0), 246.0);
        assert_eq!(browser.size_at(None, at(300.0, 0.0), 0.0), 296.0);
        let show = EdgeDrag {
            edge: Edge::Show,
            start: Rc::new(Cell::new(None)),
        };
        show.size_at(None, at(1000.0, 0.0), 260.0);
        assert_eq!(show.size_at(None, at(900.0, 0.0), 0.0), 360.0);
    }

    #[test]
    fn a_question_starts_on_cancel_and_keeps_the_keyboard() {
        let mut question = Confirmation {
            title: "Remove Main?".into(),
            body: "This cannot be undone.".into(),
            confirm: "Remove Main".into(),
            alternative: None,
        };
        assert_eq!(question.answers(), [Answer::Cancel, Answer::Confirm]);
        assert_eq!(question.first_focus(), 0);
        // Tab goes round the two buttons and never leaves the question.
        assert_eq!(question.next_focus(0, false), 1);
        assert_eq!(question.next_focus(1, false), 0);
        assert_eq!(question.next_focus(0, true), 1);

        question.alternative = Some("Quit without saving".into());
        assert_eq!(
            question.answers(),
            [Answer::Alternative, Answer::Cancel, Answer::Confirm]
        );
        assert_eq!(question.answers()[question.first_focus()], Answer::Cancel);
        assert_eq!(question.next_focus(2, false), 0);
        assert_eq!(question.next_focus(0, true), 2);
    }

    #[test]
    fn floating_windows_come_to_the_front() {
        let mut panels = Panels::default();
        assert_eq!(panels.depth("a"), 0);
        panels.raise("a");
        panels.raise("b");
        assert!(panels.depth("b") > panels.depth("a"));
        panels.raise("a");
        assert!(panels.depth("a") > panels.depth("b"));
        let at = panels.position("c", (10.0, 20.0));
        assert_eq!((at.x, at.y), (px(10.0), px(20.0)));
    }
}
