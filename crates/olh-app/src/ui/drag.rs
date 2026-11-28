//! Rearranging chains and plugins by dragging them.
//!
//! A chain is picked up by its name, a plugin by its name (or the picture
//! of its editor). It moves once the pointer has travelled a few pixels
//! with the button held, so a press that wobbles stays a press. While
//! something is carried, a bar shows where it will land; letting go there
//! moves it, letting go anywhere else (or pressing Escape) leaves
//! everything where it was. Every move can also be made from a menu.
//!
//! A plugin carried with Option (Alt) held is copied where it is let go,
//! instead of moved; its menu's *Duplicate* does the same without a key.
//!
//! Where things are on screen is measured as the window is laid out
//! ([`measure`]) and kept in a [`Geometry`]; the screen works out from it,
//! the next time it is drawn, where what is carried would land.

use std::collections::HashMap;

use gpui_kit::{px, Bounds, IntoElement, Pixels, Point, Styled};
use olh_core::{ChainId, SlotId, Widths};

use super::theme;

/// What is being carried.
#[derive(Clone, Debug, PartialEq)]
pub enum Carried {
    Chain {
        id: ChainId,
        name: String,
    },
    Plugin {
        slot: SlotId,
        name: String,
        /// The chain widths it can run at, if known.
        widths: Option<Widths>,
        /// Whether it takes one channel in and gives two out, if known.
        widens: Option<bool>,
    },
}

impl Carried {
    pub fn name(&self) -> &str {
        match self {
            Carried::Chain { name, .. } | Carried::Plugin { name, .. } => name,
        }
    }
}

/// Where something carried would land if it were let go now: in the gap
/// before chain `gap`, or before plugin `gap` of `chain` (the gap after the
/// last is the length of the list).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DropTarget {
    Chain { gap: usize },
    Plugin { chain: ChainId, gap: usize },
}

/// The gap a position falls in among items whose centres are `centres`
/// (in order): before the first item whose centre is past it.
pub fn gap_for(centres: impl IntoIterator<Item = f32>, position: f32) -> usize {
    centres.into_iter().take_while(|c| *c < position).count()
}

/// Where an item at `from` ends up when let go in the gap before item `gap`
/// of the same list, as the index of a move that takes it out first; `None`
/// if it would not move. An item from another list (`from` is `None`) lands
/// in the gap as it is.
pub fn landing(from: Option<usize>, gap: usize) -> Option<usize> {
    match from {
        Some(from) if gap == from || gap == from + 1 => None,
        Some(from) if gap > from => Some(gap - 1),
        _ => Some(gap),
    }
}

/// A stretch along one axis: where an item starts and ends.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Span {
    pub start: f32,
    pub end: f32,
}

impl Span {
    pub fn new(start: f32, end: f32) -> Self {
        Self { start, end }
    }

    pub fn center(self) -> f32 {
        (self.start + self.end) / 2.0
    }

    pub fn contains(self, position: f32) -> bool {
        position >= self.start && position <= self.end
    }

    pub fn horizontal(bounds: Bounds<Pixels>) -> Self {
        Self::new(f32::from(bounds.left()), f32::from(bounds.right()))
    }

    pub fn vertical(bounds: Bounds<Pixels>) -> Self {
        Self::new(f32::from(bounds.top()), f32::from(bounds.bottom()))
    }
}

/// Where the bar stands in the gap before item `gap` of `items` (in
/// order along the axis), `spacing` being the room between two items;
/// `None` when there are no items. It is kept inside `within`, `inset` from
/// either end, so that it is seen at either end of a list.
pub fn bar_position(
    items: &[Span],
    gap: usize,
    spacing: f32,
    within: Span,
    inset: f32,
) -> Option<f32> {
    let at = match (
        gap.checked_sub(1).and_then(|i| items.get(i)),
        items.get(gap),
    ) {
        (Some(before), Some(after)) => (before.end + after.start) / 2.0,
        (Some(before), None) => before.end + spacing / 2.0,
        (None, Some(after)) => after.start - spacing / 2.0,
        (None, None) => return None,
    };
    Some(at.clamp(
        within.start + inset,
        (within.end - inset).max(within.start + inset),
    ))
}

/// How fast to scroll the strips sideways while something is held near the
/// left or right edge of what can be seen of them: towards the start
/// (positive) or the end (negative), or not at all.
pub fn strip_scroll_speed(pointer: f32, visible: Span) -> f32 {
    const EDGE: f32 = 48.0;
    const SPEED: f32 = 12.0;
    if pointer < visible.start + EDGE {
        SPEED
    } else if pointer > visible.end - EDGE {
        -SPEED
    } else {
        0.0
    }
}

/// How fast to scroll a plugin list while something is held near its top
/// or bottom, just inside or just outside it.
pub fn list_scroll_speed(pointer: f32, list: Span) -> f32 {
    const EDGE: f32 = 28.0;
    const SPEED: f32 = 8.0;
    if pointer < list.start + EDGE && pointer > list.start - EDGE {
        SPEED
    } else if pointer > list.end - EDGE && pointer < list.end + EDGE {
        -SPEED
    } else {
        0.0
    }
}

/// Where the parts of the chains were when the window was last laid out,
/// in window coordinates: what a drag is worked out from.
#[derive(Default, Debug)]
pub struct Geometry {
    /// The whole panel, which bars are drawn over.
    pub panel: Option<Bounds<Pixels>>,
    /// What can be seen of the strips.
    pub viewport: Option<Bounds<Pixels>>,
    pub strips: HashMap<ChainId, Bounds<Pixels>>,
    /// What can be seen of each strip's plugin list.
    pub lists: HashMap<ChainId, Bounds<Pixels>>,
    pub rows: HashMap<SlotId, Bounds<Pixels>>,
}

impl Geometry {
    /// Forget what was measured, before the window is laid out again.
    pub fn clear(&mut self) {
        self.panel = None;
        self.viewport = None;
        self.strips.clear();
        self.lists.clear();
        self.rows.clear();
    }
}

/// An empty element that tells `sink` where it is each time the window is
/// laid out. Put it in the item to measure; it covers it.
pub fn measure(sink: impl FnOnce(Bounds<Pixels>) + 'static) -> impl IntoElement {
    gpui_kit::canvas(move |bounds, _, _| sink(bounds), |_, _, _, _| {})
        .absolute()
        .top_0()
        .left_0()
        .size_full()
}

/// What follows the pointer while something is carried: its name (with
/// "Copy" when ⌥ is held), and why it cannot land here when it cannot.
/// The view is shared with the screen, which updates `copying` and
/// `refusal` as the pointer moves.
pub struct Ghost {
    pub name: String,
    pub copying: bool,
    pub refusal: Option<String>,
    /// Where in the item it was taken hold of: the view is drawn where the
    /// item would be, so it moves itself beside the pointer.
    pub grab: Point<Pixels>,
}

impl Ghost {
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            copying: false,
            refusal: None,
            grab: Point::default(),
        }
    }

    /// Taken hold of `grab` from the item's top left corner.
    pub fn grabbed_at(mut self, grab: Point<Pixels>) -> Self {
        self.grab = grab;
        self
    }
}

impl gpui_kit::Render for Ghost {
    fn render(
        &mut self,
        _: &mut gpui_kit::Window,
        _: &mut gpui_kit::Context<Self>,
    ) -> impl gpui_kit::IntoElement {
        use gpui_kit::prelude::FluentBuilder;
        use gpui_kit::ParentElement;
        let name = if self.copying {
            format!("Copy {}", self.name)
        } else {
            self.name.clone()
        };
        super::kit::column()
            .ml(self.grab.x + px(14.0))
            .mt(self.grab.y - px(22.0))
            .gap(px(2.0))
            .px(px(12.0))
            .py(px(8.0))
            .bg(theme::POPOVER)
            .border_1()
            .border_color(theme::RING)
            .rounded(px(theme::RADIUS_ROW))
            .shadow_md()
            .text_size(px(theme::SIZE_BODY))
            .child(gpui_kit::div().text_color(theme::INK).child(name))
            .when_some(self.refusal.clone(), |this, refusal| {
                this.child(
                    super::kit::text_row()
                        .max_w(px(300.0))
                        .child(super::kit::led(super::kit::Led::Alert))
                        .child(gpui_kit::div().text_color(theme::INK_BODY).child(refusal)),
                )
            })
    }
}

/// The bar that says where something will land: white, or red where it
/// cannot. `vertical` for a bar between chains, horizontal between plugins.
pub fn drop_bar(vertical: bool, refused: bool) -> gpui_kit::Div {
    let bar = gpui_kit::div().flex_none().rounded(px(2.0)).bg(if refused {
        theme::ALERT
    } else {
        theme::INK
    });
    if vertical {
        bar.w(px(3.0)).h_full()
    } else {
        bar.h(px(3.0)).w_full()
    }
}

/// What dims something that has been picked up, where it was: lay it over
/// the item (the item must be `relative`).
pub fn lifted_veil(radius: f32) -> gpui_kit::Div {
    gpui_kit::div()
        .absolute()
        .inset_0()
        .rounded(px(radius))
        .bg(theme::with_alpha(theme::GROUND, 0.6))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_position_falls_in_the_gap_before_the_next_centre() {
        let centres = [10.0, 30.0, 50.0];
        assert_eq!(gap_for(centres, 0.0), 0);
        assert_eq!(gap_for(centres, 10.5), 1);
        assert_eq!(gap_for(centres, 29.0), 1);
        assert_eq!(gap_for(centres, 49.0), 2);
        assert_eq!(gap_for(centres, 99.0), 3);
        assert_eq!(gap_for([], 5.0), 0);
    }

    #[test]
    fn landing_accounts_for_taking_the_item_out_first() {
        // Item 1 of four, let go in each gap.
        assert_eq!(landing(Some(1), 0), Some(0));
        assert_eq!(landing(Some(1), 1), None, "just before itself");
        assert_eq!(landing(Some(1), 2), None, "just after itself");
        assert_eq!(landing(Some(1), 3), Some(2));
        assert_eq!(landing(Some(1), 4), Some(3), "at the end");
        // From another list it lands where it is let go.
        assert_eq!(landing(None, 0), Some(0));
        assert_eq!(landing(None, 2), Some(2));
    }

    #[test]
    fn the_bar_stands_in_the_gap_and_stays_in_sight() {
        // Three strips 200 wide, 8 apart, the first at 0.
        let strips = [
            Span::new(0.0, 200.0),
            Span::new(208.0, 408.0),
            Span::new(416.0, 616.0),
        ];
        let seen = Span::new(0.0, 500.0);
        // Between two strips: in the middle of the gap.
        assert_eq!(bar_position(&strips, 1, 8.0, seen, 2.0), Some(204.0));
        // Before the first: half a gap before it, but kept in sight.
        assert_eq!(bar_position(&strips, 0, 8.0, seen, 2.0), Some(2.0));
        // After the last, which is partly out of sight: at the edge.
        assert_eq!(bar_position(&strips, 3, 8.0, seen, 2.0), Some(498.0));
        // Nothing to stand between.
        assert_eq!(bar_position(&[], 0, 8.0, seen, 2.0), None);
    }

    #[test]
    fn holding_something_near_an_edge_scrolls_towards_it() {
        let seen = Span::new(100.0, 900.0);
        assert!(
            strip_scroll_speed(110.0, seen) > 0.0,
            "back towards the start"
        );
        assert!(strip_scroll_speed(890.0, seen) < 0.0, "on towards the end");
        assert_eq!(strip_scroll_speed(500.0, seen), 0.0);

        let list = Span::new(200.0, 600.0);
        assert!(list_scroll_speed(210.0, list) > 0.0);
        assert!(list_scroll_speed(190.0, list) > 0.0, "just above it too");
        assert!(list_scroll_speed(595.0, list) < 0.0);
        assert_eq!(list_scroll_speed(400.0, list), 0.0);
        // Far away from it, the list stays put.
        assert_eq!(list_scroll_speed(100.0, list), 0.0);
        assert_eq!(list_scroll_speed(700.0, list), 0.0);
    }
}
