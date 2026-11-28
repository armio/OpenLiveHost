//! Rearranging chains and plugins by dragging them.
//!
//! A chain is picked up by its name, a plugin by its name. With a mouse it
//! moves as soon as it is dragged. With a finger it has to be held still for
//! a moment first, so that a swipe meant to scroll never moves anything.
//! While something is carried, a bar shows where it will land; letting go
//! there moves it, letting go anywhere else (or pressing Escape) leaves
//! everything where it was. Every move can also be made from a menu.
//!
//! A plugin carried with Option (Alt) held is copied where it is let go,
//! instead of moved; its menu's *Duplicate* does the same without a key.

use olh_core::{ChainId, SlotId, Widths};

use super::theme;

/// How long a finger must rest on something before it can be dragged.
pub const HOLD_SECONDS: f64 = 0.3;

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

/// What follows the pointer while something is carried: its name (with
/// "Copy" when ⌥ is held), and why it cannot land here when it cannot.
/// The view is shared with the screen, which updates `copying` and
/// `refusal` as the pointer moves.
pub struct Ghost {
    pub name: String,
    pub copying: bool,
    pub refusal: Option<String>,
}

impl Ghost {
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            copying: false,
            refusal: None,
        }
    }
}

impl gpui_kit::Render for Ghost {
    fn render(
        &mut self,
        _: &mut gpui_kit::Window,
        _: &mut gpui_kit::Context<Self>,
    ) -> impl gpui_kit::IntoElement {
        use gpui_kit::prelude::FluentBuilder;
        use gpui_kit::{px, ParentElement, Styled};
        let name = if self.copying {
            format!("Copy {}", self.name)
        } else {
            self.name.clone()
        };
        super::kit::column()
            .ml(px(14.0))
            .mt(px(-22.0))
            .gap(px(2.0))
            .px(px(12.0))
            .py(px(8.0))
            .bg(theme::POPOVER)
            .border_1()
            .border_color(theme::RING)
            .rounded(px(theme::RADIUS_ROW))
            .shadow_md()
            .child(gpui_kit::div().text_color(theme::INK).child(name))
            .when_some(self.refusal.clone(), |this, refusal| {
                this.child(
                    super::kit::text_row()
                        .child(super::kit::led(super::kit::Led::Alert))
                        .child(gpui_kit::div().text_color(theme::INK_BODY).child(refusal)),
                )
            })
    }
}

/// The bar that says where something will land: white, or red where it
/// cannot. `vertical` for a bar between chains, horizontal between plugins.
pub fn drop_bar(vertical: bool, refused: bool) -> gpui_kit::Div {
    use gpui_kit::{px, Styled};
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
    use gpui_kit::{px, Styled};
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
}
