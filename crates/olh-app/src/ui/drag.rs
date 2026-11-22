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

use eframe::egui::{self, Color32, Context, DragAndDrop, Response};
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

/// Pick `carried` up if `response` started being dragged, unless a finger
/// swiped across it without resting on it first. What is carried can be a
/// [`Carried`] or anything else a list of its own drags.
pub fn pick_up<T: Send + Sync + 'static>(response: &Response, carried: T) {
    if !response.drag_started() {
        return;
    }
    let held = response.ctx.input(|i| {
        let held_for = i
            .pointer
            .press_start_time()
            .map_or(0.0, |start| i.time - start);
        !i.any_touches() || held_for >= HOLD_SECONDS
    });
    if held {
        DragAndDrop::set_payload(&response.ctx, carried);
    }
}

/// What is being carried, if anything.
pub fn carried(ctx: &Context) -> Option<Carried> {
    DragAndDrop::payload::<Carried>(ctx).map(|c| (*c).clone())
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

/// The name of what is carried, beside the finger or the pointer, saying
/// *Copy* when letting go copies it, and under it why it cannot be let go
/// there, if it cannot.
pub fn ghost(ctx: &Context, name: &str, copying: bool, refusal: Option<&str>) {
    let Some(pointer) = ctx.pointer_latest_pos() else {
        return;
    };
    egui::Area::new(egui::Id::unique("olh-carried"))
        .order(egui::Order::Tooltip)
        .fixed_pos(pointer + egui::vec2(14.0, -22.0))
        .interactable(false)
        .show(ctx, |ui| {
            egui::Frame::new()
                .fill(theme::POPOVER)
                .stroke(egui::Stroke::new(1.0, theme::RING))
                .corner_radius(theme::RADIUS_ROW)
                .inner_margin(egui::Margin::symmetric(12, 8))
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 2.0;
                    let name = if copying {
                        format!("Copy {name}")
                    } else {
                        name.to_string()
                    };
                    ui.label(egui::RichText::new(name).color(theme::INK));
                    if let Some(refusal) = refusal {
                        ui.horizontal(|ui| {
                            super::kit::led(ui, super::kit::Led::Alert);
                            ui.label(egui::RichText::new(refusal).color(theme::INK_BODY));
                        });
                    }
                });
        });
}

/// The bar that says where something will land: white, or red where it
/// cannot.
pub fn paint_bar(ui: &egui::Ui, from: egui::Pos2, to: egui::Pos2, refused: bool) {
    let rect = egui::Rect::from_two_pos(from, to).expand(1.5);
    let color: Color32 = if refused { theme::ALERT } else { theme::INK };
    ui.painter()
        .with_clip_rect(ui.clip_rect())
        .rect_filled(rect, 2.0, color);
}

/// Dim what has been picked up, where it was.
pub fn paint_lifted(ui: &egui::Ui, rect: egui::Rect, radius: f32) {
    ui.painter()
        .rect_filled(rect, radius, theme::GROUND.gamma_multiply(0.6));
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
