//! A snapshot's recall filter: what a recall puts back and what it leaves
//! alone, part by part, chain by chain and plugin by plugin. The same
//! window sets the filter new snapshots start with.

use olh_core::session::{ChainId, RecallMode, SlotId, Snapshot, SnapshotId};
use olh_core::{SnapshotFilter, SnapshotPart};

use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    div, px, AnyElement, Div, ElementId, InteractiveElement, IntoElement, ParentElement,
    SharedString, Stateful, StatefulInteractiveElement, Styled,
};

use super::act::{Act, Frame};
use super::kit::{self, Pill};
use super::{theme, Action, UiState};

/// How tall the two lists are: room for every part without scrolling.
const COLUMN_HEIGHT: f32 = 10.0 * theme::TOUCH + 24.0;
const PARTS_WIDTH: f32 = 260.0;
const CHAINS_WIDTH: f32 = 340.0;
/// How far a chain's plugins are set in under it.
const PLUGIN_INDENT: f32 = 28.0;

/// Whose filter the window shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FilterTarget {
    Snapshot(SnapshotId),
    /// The filter new snapshots start with.
    Default,
}

/// A chain as the filter lists it.
pub struct FilterChain {
    pub id: ChainId,
    pub name: String,
    /// Snapshot-safe: never recalled, whatever the filter.
    pub safe: bool,
    pub plugins: Vec<FilterPlugin>,
}

pub struct FilterPlugin {
    pub id: SlotId,
    pub name: String,
    pub safe: bool,
}

pub struct FilterInfo<'a> {
    pub snapshots: &'a [Snapshot],
    pub default_filter: &'a SnapshotFilter,
    pub chains: Vec<FilterChain>,
    pub recall_mode: RecallMode,
}

/// The action that gives `target` this filter.
fn set_filter(target: FilterTarget, filter: SnapshotFilter) -> Action {
    match target {
        FilterTarget::Default => Action::SetDefaultSnapshotFilter(filter),
        FilterTarget::Snapshot(id) => Action::SetSnapshotFilter(id, filter),
    }
}

/// What a part's tick explains: what it is, and, for a plugin's full
/// state while snapshots recall parameters, that it changes nothing yet.
pub fn part_explanation(part: SnapshotPart, mode: RecallMode) -> String {
    let explanation = part.explanation();
    if part == SnapshotPart::PluginState && mode != RecallMode::FullState {
        format!(
            "{explanation} Snapshots recall parameters now, so this changes \
             nothing until they recall full state."
        )
    } else {
        explanation.to_string()
    }
}

/// The filter after a chain is ticked or unticked: a chain takes its
/// plugins with it; each can then be changed on its own.
pub fn with_chain(filter: &SnapshotFilter, chain: &FilterChain, on: bool) -> SnapshotFilter {
    let mut next = filter.clone();
    next.set_chain(chain.id, on);
    for plugin in &chain.plugins {
        next.set_plugin(plugin.id, on);
    }
    next
}

/// The recall filter window, when open.
pub fn filter_window(
    info: &FilterInfo<'_>,
    state: &mut UiState,
    f: &mut Frame,
) -> Option<(usize, AnyElement)> {
    let target = state.snapshot_filter?;
    let (title, filter) = match target {
        FilterTarget::Default => ("New snapshots".to_string(), info.default_filter.clone()),
        FilterTarget::Snapshot(id) => match info.snapshots.iter().find(|s| s.id == id) {
            Some(snapshot) => (snapshot.name.clone(), snapshot.filter.clone()),
            None => {
                state.snapshot_filter = None;
                return None;
            }
        },
    };

    let mut buttons = kit::row().gap(px(theme::TOUCH_GAP)).child(
        Pill::new("filter-everything", "Recall everything")
            .enabled(!filter.is_empty())
            .tooltip("Tick everything")
            .on_click(f.click(move || set_filter(target, SnapshotFilter::default()))),
    );
    if let FilterTarget::Snapshot(id) = target {
        let differs = filter != *info.default_filter;
        let default = info.default_filter.clone();
        let own = filter.clone();
        buttons = buttons
            .child(
                Pill::new("filter-use-default", "Use the default")
                    .enabled(differs)
                    .tooltip("Give this snapshot the filter new snapshots start with")
                    .on_click(f.click(move || Action::SetSnapshotFilter(id, default.clone()))),
            )
            .child(
                Pill::new("filter-make-default", "Make it the default")
                    .enabled(differs)
                    .tooltip("New snapshots start with this filter")
                    .on_click(f.click(move || Action::SetDefaultSnapshotFilter(own.clone()))),
            );
    }

    let content = kit::column()
        .gap(px(theme::GAP))
        .child(kit::title(title))
        .child(kit::hint(match target {
            FilterTarget::Default => {
                "What new snapshots put back when they are recalled. A snapshot \
                 stores everything; ticked is put back, unticked is left as it is."
            }
            FilterTarget::Snapshot(_) => {
                "A snapshot stores everything; ticked is put back when it is \
                 recalled, unticked is left as it is."
            }
        }))
        // Ten parts a fingertip high, and the chains beside them.
        .child(
            kit::row()
                .items_start()
                .h(px(COLUMN_HEIGHT))
                .gap(px(12.0))
                .child(parts_column(info, &filter, target, &f.act))
                // A divider only as tall as the lists.
                .child(div().w(px(1.0)).h_full().flex_none().bg(theme::HAIRLINE))
                .child(chains_column(info, &filter, target, &f.act)),
        )
        .child(buttons);

    Some(
        kit::Panel::new("recall-filter", "Recall filter")
            .width(PARTS_WIDTH + CHAINS_WIDTH + 25.0 + 32.0)
            .at(360.0, 100.0)
            .show(
                state,
                f.window,
                &f.act,
                |state| state.snapshot_filter = None,
                content,
            ),
    )
}

fn parts_column(
    info: &FilterInfo<'_>,
    filter: &SnapshotFilter,
    target: FilterTarget,
    act: &Act,
) -> Div {
    let ticks: Vec<AnyElement> = SnapshotPart::ALL
        .iter()
        .enumerate()
        .map(|(index, part)| {
            let part = *part;
            let current = filter.clone();
            kit::check(
                ("filter-part", index),
                filter.recalls(part),
                part.label(),
                act,
                move |_, actions, on| {
                    let mut next = current.clone();
                    next.set_part(part, on);
                    actions.push(set_filter(target, next));
                },
            )
            .tooltip(kit::tooltip_text(part_explanation(part, info.recall_mode)))
            .into_any_element()
        })
        .collect();
    kit::column()
        .w(px(PARTS_WIDTH))
        .flex_none()
        .h_full()
        .child(kit::caption("Parts"))
        .child(
            div()
                .id("filter-parts")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .child(kit::column().children(ticks)),
        )
}

fn chains_column(
    info: &FilterInfo<'_>,
    filter: &SnapshotFilter,
    target: FilterTarget,
    act: &Act,
) -> Div {
    let column = kit::column()
        .w(px(CHAINS_WIDTH))
        .flex_none()
        .h_full()
        .child(kit::caption("Chains and plugins"));
    if info.chains.is_empty() {
        return column.child(kit::hint("No chains yet."));
    }
    let mut rows: Vec<AnyElement> = Vec::new();
    for chain in &info.chains {
        let tick = if chain.safe {
            unavailable_check(("filter-chain", chain.id.0), chain.name.clone())
        } else {
            let next_on = with_chain(filter, chain, true);
            let next_off = with_chain(filter, chain, false);
            kit::check(
                ("filter-chain", chain.id.0),
                filter.recalls_chain(chain.id),
                chain.name.clone(),
                act,
                move |_, actions, on| {
                    let next = if on { &next_on } else { &next_off };
                    actions.push(set_filter(target, next.clone()));
                },
            )
            .tooltip(kit::tooltip_text(
                "Its gains, mutes, bypass, name, MIDI mute, the order of its \
                 plugins and its routing. Ticking or unticking it does the same \
                 to its plugins.",
            ))
        };
        rows.push(
            kit::row()
                .gap(px(theme::TOUCH_GAP))
                .child(tick)
                .when(chain.safe, |row| row.child(safe_note()))
                .into_any_element(),
        );
        for plugin in &chain.plugins {
            let safe = chain.safe || plugin.safe;
            let tick = if safe {
                unavailable_check(("filter-plugin", plugin.id.0), plugin.name.clone())
            } else {
                let current = filter.clone();
                let id = plugin.id;
                kit::check(
                    ("filter-plugin", plugin.id.0),
                    filter.recalls_plugin(plugin.id),
                    plugin.name.clone(),
                    act,
                    move |_, actions, on| {
                        let mut next = current.clone();
                        next.set_plugin(id, on);
                        actions.push(set_filter(target, next));
                    },
                )
                .tooltip(kit::tooltip_text("Its settings, bypass and MIDI mute"))
            };
            rows.push(
                kit::row()
                    .pl(px(PLUGIN_INDENT))
                    .gap(px(theme::TOUCH_GAP))
                    .child(tick)
                    .when(plugin.safe && !chain.safe, |row| row.child(safe_note()))
                    .into_any_element(),
            );
        }
    }
    column.child(
        div()
            .id("filter-chains")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .child(kit::column().children(rows)),
    )
}

/// A tick that cannot be given: what is snapshot-safe is never recalled.
fn unavailable_check(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Stateful<Div> {
    div()
        .id(id)
        .flex()
        .flex_row()
        .items_center()
        .gap(px(8.0))
        .min_h(px(theme::TOUCH))
        .child(
            div()
                .size(px(18.0))
                .flex_none()
                .rounded(px(5.0))
                .border_1()
                .border_color(theme::INK_GHOST),
        )
        .child(
            div()
                .text_size(px(theme::SIZE_BODY))
                .text_color(theme::INK_GHOST)
                .child(label.into()),
        )
}

fn safe_note() -> Div {
    kit::hint("snapshot-safe: never recalled")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_chain_takes_its_plugins_with_it() {
        let chain = FilterChain {
            id: ChainId(1),
            name: "Vox".into(),
            safe: false,
            plugins: vec![
                FilterPlugin {
                    id: SlotId(2),
                    name: "Comp".into(),
                    safe: false,
                },
                FilterPlugin {
                    id: SlotId(3),
                    name: "EQ".into(),
                    safe: false,
                },
            ],
        };
        let off = with_chain(&SnapshotFilter::default(), &chain, false);
        assert!(!off.recalls_chain(ChainId(1)));
        assert!(!off.recalls_plugin(SlotId(2)));
        assert!(!off.recalls_plugin(SlotId(3)));
        let on = with_chain(&off, &chain, true);
        assert!(on.recalls_chain(ChainId(1)));
        assert!(on.recalls_plugin(SlotId(2)));
        assert!(on.recalls_plugin(SlotId(3)));
    }

    #[test]
    fn full_state_says_when_it_changes_nothing() {
        let part = SnapshotPart::PluginState;
        assert!(part_explanation(part, RecallMode::Parameters).contains("changes nothing"));
        assert_eq!(
            part_explanation(part, RecallMode::FullState),
            part.explanation()
        );
        let other = SnapshotPart::ALL
            .into_iter()
            .find(|p| *p != SnapshotPart::PluginState)
            .unwrap();
        assert_eq!(
            part_explanation(other, RecallMode::Parameters),
            other.explanation()
        );
    }
}
