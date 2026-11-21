//! How wide the signal is at each plugin of a chain.
//!
//! Most chains are one width from end to end, and each plugin runs at it.
//! A *mono in, stereo out* chain (its input one channel, its output wider)
//! changes width once, at its **stereo point**: a plugin of the chain, or
//! its output.
//!
//! * Plugins before the stereo point run mono.
//! * The plugin at the stereo point is given the mono signal. If it can take
//!   mono in and give stereo out (a mono-to-stereo reverb, an amp
//!   simulator) it widens the signal itself; otherwise the host copies the
//!   mono signal to every side and the plugin runs at the output width.
//! * Plugins after it run at the output width.
//! * With the stereo point at the output, every plugin runs mono and the
//!   host copies the signal to every side after the last one.
//!
//! A plugin runs at the width of its position or not at all (see
//! [`Widths`](crate::plugin::Widths)). [`plan`] works out each plugin's
//! width and says, for each, why it cannot run there if it cannot. The
//! engine refuses an edit that would leave a plugin unable to run, and the
//! interface asks the same question before offering one.

use std::collections::HashSet;

use crate::plugin::{chain_width_words, Widths};
use crate::session::SlotId;

/// What a plan needs to know about a plugin.
#[derive(Clone, Debug, PartialEq)]
pub struct SlotCaps {
    pub id: SlotId,
    pub name: String,
    /// The widths it runs at with as many channels in as out; `None` if it
    /// did not say.
    pub widths: Option<Widths>,
    /// Whether it can take one channel in and give two out; `None` if it
    /// did not say.
    pub widens: Option<bool>,
}

impl SlotCaps {
    fn runs_at(&self, channels: usize) -> bool {
        self.widths.is_none_or(|w| w.contains(channels))
    }

    fn runs_mono(&self) -> bool {
        self.runs_at(1)
    }
}

/// A chain's shape: as wide in as out, or one channel in and wider out.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Shape {
    pub input: usize,
    pub output: usize,
}

impl Shape {
    pub fn even(channels: usize) -> Self {
        Self {
            input: channels,
            output: channels,
        }
    }

    pub fn mono_in(output: usize) -> Self {
        Self { input: 1, output }
    }

    /// One channel in and more out.
    pub fn widens(self) -> bool {
        self.input < self.output
    }
}

/// How a plugin runs at its position: channels in, channels out.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Place {
    pub input: usize,
    pub output: usize,
}

impl Place {
    fn even(channels: usize) -> Self {
        Self {
            input: channels,
            output: channels,
        }
    }
}

/// Where each plugin of a chain runs, in order: its place, or why it
/// cannot run there, as the rest of a sentence about it (*is stereo only,
/// and the chain is mono*). `stereo_from` is the stereo point of a mono-in
/// chain (`None`: its output); it is ignored for a chain as wide in as out.
pub fn plan(
    slots: &[SlotCaps],
    shape: Shape,
    stereo_from: Option<SlotId>,
) -> Vec<Result<Place, String>> {
    let point = point_index(slots, shape, stereo_from);
    slots
        .iter()
        .enumerate()
        .map(|(index, slot)| {
            let (place, fits) = if !shape.widens() || index < point {
                let place = Place::even(shape.input);
                (place, slot.runs_at(shape.input))
            } else if index == point {
                // Mono in, and either it widens or the host does.
                if slot.widens == Some(true) {
                    (
                        Place {
                            input: 1,
                            output: shape.output,
                        },
                        true,
                    )
                } else {
                    (Place::even(shape.output), slot.runs_at(shape.output))
                }
            } else {
                (Place::even(shape.output), slot.runs_at(shape.output))
            };
            if fits {
                Ok(place)
            } else {
                Err(problem(slot, shape, place.output, index, point))
            }
        })
        .collect()
}

/// The index of the stereo point: the marked plugin, or past the last one.
fn point_index(slots: &[SlotCaps], shape: Shape, stereo_from: Option<SlotId>) -> usize {
    if !shape.widens() {
        return slots.len();
    }
    stereo_from
        .and_then(|id| slots.iter().position(|s| s.id == id))
        .unwrap_or(slots.len())
}

fn problem(slot: &SlotCaps, shape: Shape, channels: usize, index: usize, point: usize) -> String {
    let widths = slot.widths.unwrap_or(Widths::NONE).sentence();
    if shape.widens() && index < point {
        format!("{widths}, and here, before the stereo point, the chain is mono")
    } else if shape.widens() {
        format!(
            "{widths}, and from the stereo point on the chain {}",
            chain_width_words(channels)
        )
    } else {
        format!("{widths}, and the chain {}", chain_width_words(channels))
    }
}

/// The first plugin that cannot run, and why, in a sentence: *Saturn is
/// stereo only, and the chain is mono*.
pub fn first_problem(slots: &[SlotCaps], plan: &[Result<Place, String>]) -> Option<String> {
    slots
        .iter()
        .zip(plan)
        .find_map(|(slot, place)| place.as_ref().err().map(|p| format!("{} {p}", slot.name)))
}

/// Where the stereo point of a mono-in chain goes when `added` is put at
/// `index` (counted in `slots`, which do not hold it yet):
///
/// * a plugin that cannot run mono where the chain is still mono becomes
///   the stereo point, wherever it is put;
/// * one put at the end of a chain that is mono all the way, that can take
///   mono in and give stereo out, becomes the stereo point;
/// * otherwise the stereo point stays where it is.
pub fn point_after_insert(
    slots: &[SlotCaps],
    shape: Shape,
    stereo_from: Option<SlotId>,
    added: &SlotCaps,
    index: usize,
) -> Option<SlotId> {
    if !shape.widens() {
        return stereo_from;
    }
    let point = point_index(slots, shape, stereo_from);
    let in_mono_part = index <= point;
    if in_mono_part && !added.runs_mono() {
        return Some(added.id);
    }
    if stereo_from.is_none() && index >= slots.len() && added.widens == Some(true) {
        return Some(added.id);
    }
    stereo_from
}

/// A plugin that could not run where it would be, and why: the rest of a
/// sentence about it (*is stereo only, and the chain is mono*).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Misfit {
    pub id: SlotId,
    pub name: String,
    pub problem: String,
}

/// Whether `added` can go at `index` of a chain whose plugins are `slots`.
///
/// `slots` are the chain's plugins as they are now, `added` among them if it
/// is being moved within the chain (`index` is then counted once it has been
/// taken out; a plugin that is the stereo point stays it). Returns where the
/// stereo point is afterwards, or the first plugin that could not run then:
/// `added`, or one whose width it would change. Plugins that cannot run now
/// are not held against it.
pub fn check_insert(
    slots: &[SlotCaps],
    shape: Shape,
    stereo_from: Option<SlotId>,
    added: &SlotCaps,
    index: usize,
) -> Result<Option<SlotId>, Misfit> {
    let failing_before: HashSet<SlotId> = slots
        .iter()
        .zip(plan(slots, shape, stereo_from))
        .filter(|(_, place)| place.is_err())
        .map(|(slot, _)| slot.id)
        .collect();
    let moving = slots.iter().any(|s| s.id == added.id);
    let mut after: Vec<SlotCaps> = slots.iter().filter(|s| s.id != added.id).cloned().collect();
    let index = index.min(after.len());
    let point = if !shape.widens() {
        None
    } else if moving && stereo_from == Some(added.id) {
        Some(added.id)
    } else {
        point_after_insert(&after, shape, stereo_from, added, index)
    };
    after.insert(index, added.clone());
    for (slot, place) in after.iter().zip(plan(&after, shape, point)) {
        let Err(problem) = place else {
            continue;
        };
        if slot.id != added.id && failing_before.contains(&slot.id) {
            continue;
        }
        return Err(Misfit {
            id: slot.id,
            name: slot.name.clone(),
            problem,
        });
    }
    Ok(point)
}

/// Where the stereo point goes when the plugin `removed` leaves the chain:
/// to the plugin after it if it was the point, or nowhere (the output) if
/// it was the last.
pub fn point_after_remove(
    slots: &[SlotCaps],
    stereo_from: Option<SlotId>,
    removed: SlotId,
) -> Option<SlotId> {
    if stereo_from != Some(removed) {
        return stereo_from;
    }
    let index = slots.iter().position(|s| s.id == removed)?;
    slots.get(index + 1).map(|s| s.id)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn caps(id: u64, widths: Option<&[usize]>, widens: Option<bool>) -> SlotCaps {
        SlotCaps {
            id: SlotId(id),
            name: format!("P{id}"),
            widths: widths.map(|w| Widths::of(w.iter().copied())),
            widens,
        }
    }

    fn places(plan: &[Result<Place, String>]) -> Vec<(usize, usize)> {
        plan.iter()
            .map(|p| p.as_ref().map(|p| (p.input, p.output)).unwrap_or((0, 0)))
            .collect()
    }

    #[test]
    fn an_even_chain_runs_every_plugin_at_its_width() {
        let slots = [caps(1, Some(&[1, 2]), None), caps(2, None, None)];
        let plan = plan(&slots, Shape::even(2), None);
        assert_eq!(places(&plan), vec![(2, 2), (2, 2)]);
        // A stereo-only plugin on a mono chain cannot run.
        let plan = super::plan(&[caps(3, Some(&[2]), None)], Shape::even(1), None);
        assert_eq!(
            plan[0].as_ref().unwrap_err(),
            "is stereo only, and the chain is mono"
        );
        assert_eq!(
            first_problem(&[caps(3, Some(&[2]), None)], &plan).unwrap(),
            "P3 is stereo only, and the chain is mono"
        );
    }

    #[test]
    fn a_mono_in_chain_is_mono_up_to_its_stereo_point() {
        let slots = [
            caps(1, Some(&[1, 2]), None),
            caps(2, Some(&[1, 2]), None),
            caps(3, Some(&[2]), Some(true)),
            caps(4, Some(&[1, 2]), None),
        ];
        let shape = Shape::mono_in(2);
        // The point on the third: it widens itself, the fourth is stereo.
        let plan = plan(&slots, shape, Some(SlotId(3)));
        assert_eq!(places(&plan), vec![(1, 1), (1, 1), (1, 2), (2, 2)]);
        // A point on a plugin that cannot widen: the host widens, it runs
        // stereo.
        let plan = super::plan(&slots, shape, Some(SlotId(2)));
        assert_eq!(places(&plan), vec![(1, 1), (2, 2), (2, 2), (2, 2)]);
        // The point at the output: every plugin mono, so the stereo-only
        // third cannot run.
        let plan = super::plan(&slots, shape, None);
        assert_eq!(
            plan[2].as_ref().unwrap_err(),
            "is stereo only, and here, before the stereo point, the chain is mono"
        );
        // A mono-only plugin after the point cannot run.
        let slots = [caps(1, Some(&[2]), None), caps(2, Some(&[1]), None)];
        let plan = super::plan(&slots, shape, Some(SlotId(1)));
        assert!(plan[1]
            .as_ref()
            .unwrap_err()
            .contains("from the stereo point on the chain is stereo"));
    }

    #[test]
    fn plugins_that_need_stereo_set_the_stereo_point() {
        let shape = Shape::mono_in(2);
        let mono = [caps(1, Some(&[1, 2]), None), caps(2, Some(&[1, 2]), None)];
        // A stereo-only plugin put in the mono part becomes the point.
        let stereo = caps(9, Some(&[2]), None);
        assert_eq!(
            point_after_insert(&mono, shape, None, &stereo, 1),
            Some(SlotId(9))
        );
        assert_eq!(
            point_after_insert(&mono, shape, None, &stereo, 2),
            Some(SlotId(9))
        );
        // One that runs mono stays mono, unless it widens and goes at the
        // end of a chain that is mono all the way.
        let either = caps(9, Some(&[1, 2]), None);
        assert_eq!(point_after_insert(&mono, shape, None, &either, 2), None);
        let widener = caps(9, Some(&[1, 2]), Some(true));
        assert_eq!(
            point_after_insert(&mono, shape, None, &widener, 2),
            Some(SlotId(9))
        );
        assert_eq!(point_after_insert(&mono, shape, None, &widener, 1), None);
        // After the point, a plugin goes stereo and the point stays.
        let marked = Some(SlotId(1));
        assert_eq!(point_after_insert(&mono, shape, marked, &stereo, 2), marked);
        // Before an existing point, a stereo-only one moves the point up.
        assert_eq!(
            point_after_insert(&mono, shape, Some(SlotId(2)), &stereo, 1),
            Some(SlotId(9))
        );
        // An even chain has no point.
        assert_eq!(
            point_after_insert(&mono, Shape::even(2), None, &stereo, 0),
            None
        );
    }

    #[test]
    fn an_insert_is_checked_against_every_plugin_it_moves() {
        let shape = Shape::mono_in(2);
        let slots = [caps(1, Some(&[1, 2]), None), caps(2, Some(&[2]), None)];
        // P2 is the stereo point; a mono-only plugin can go before it...
        let mono = caps(9, Some(&[1]), None);
        assert_eq!(
            check_insert(&slots, shape, Some(SlotId(2)), &mono, 0),
            Ok(Some(SlotId(2)))
        );
        // ...but not after it, where the chain is stereo.
        let misfit = check_insert(&slots, shape, Some(SlotId(2)), &mono, 2).unwrap_err();
        assert_eq!(misfit.id, SlotId(9));
        assert!(misfit.problem.contains("from the stereo point on"));
        // A stereo-only plugin put first becomes the point, which makes P1
        // stereo: fine, it runs either way.
        let stereo = caps(8, Some(&[2]), None);
        assert_eq!(
            check_insert(&slots, shape, Some(SlotId(2)), &stereo, 0),
            Ok(Some(SlotId(8)))
        );
        // A mono-only plugin first, then a stereo-only one put before it
        // would push it past the point: refused, naming it.
        let slots = [caps(1, Some(&[1]), None), caps(2, Some(&[2]), None)];
        let misfit = check_insert(&slots, shape, Some(SlotId(2)), &stereo, 0).unwrap_err();
        assert_eq!(misfit.id, SlotId(1));
        // Moving the point within its chain keeps it the point.
        let point = slots[1].clone();
        assert_eq!(
            check_insert(&slots, shape, Some(SlotId(2)), &point, 1),
            Ok(Some(SlotId(2)))
        );
        // What could not run before is not held against an insert.
        let even = [caps(1, Some(&[2]), None)];
        let any = caps(9, None, None);
        assert_eq!(check_insert(&even, Shape::even(1), None, &any, 1), Ok(None));
    }

    #[test]
    fn removing_the_stereo_point_passes_it_on() {
        let slots = [
            caps(1, None, None),
            caps(2, None, None),
            caps(3, None, None),
        ];
        assert_eq!(
            point_after_remove(&slots, Some(SlotId(2)), SlotId(2)),
            Some(SlotId(3))
        );
        assert_eq!(point_after_remove(&slots, Some(SlotId(3)), SlotId(3)), None);
        assert_eq!(
            point_after_remove(&slots, Some(SlotId(3)), SlotId(1)),
            Some(SlotId(3))
        );
    }
}
