//! A snapshot's recall filter: what a recall puts back and what it leaves
//! alone, part by part, chain by chain and plugin by plugin. The same
//! window sets the filter new snapshots start with.

use eframe::egui::{self, Align, Label, Layout, RichText, ScrollArea, Ui, Window};
use olh_core::session::{ChainId, RecallMode, SlotId, Snapshot, SnapshotId};
use olh_core::{SnapshotFilter, SnapshotPart};

use super::kit::{self, Pill};
use super::{theme, Action, UiState};

/// How tall the two lists are: room for every part without scrolling.
const COLUMN_HEIGHT: f32 = 10.0 * theme::TOUCH + 24.0;
const CHAINS_WIDTH: f32 = 340.0;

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

pub fn filter_window(
    ctx: &egui::Context,
    info: &FilterInfo<'_>,
    state: &mut UiState,
    actions: &mut Vec<Action>,
) {
    let Some(target) = state.snapshot_filter else {
        return;
    };
    let (title, filter) = match target {
        FilterTarget::Default => ("New snapshots".to_string(), info.default_filter.clone()),
        FilterTarget::Snapshot(id) => match info.snapshots.iter().find(|s| s.id == id) {
            Some(snapshot) => (snapshot.name.clone(), snapshot.filter.clone()),
            None => {
                state.snapshot_filter = None;
                return;
            }
        },
    };
    let set = |filter: SnapshotFilter| match target {
        FilterTarget::Default => Action::SetDefaultSnapshotFilter(filter),
        FilterTarget::Snapshot(id) => Action::SetSnapshotFilter(id, filter),
    };

    let mut open = true;
    Window::new("Recall filter")
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .default_pos([360.0, 100.0])
        .show(ctx, |ui| {
            ui.label(kit::title(&title));
            ui.add(
                Label::new(kit::hint(match target {
                    FilterTarget::Default => {
                        "What new snapshots put back when they are recalled. A snapshot \
                         stores everything; ticked is put back, unticked is left as it is."
                    }
                    FilterTarget::Snapshot(_) => {
                        "A snapshot stores everything; ticked is put back when it is \
                         recalled, unticked is left as it is."
                    }
                }))
                .wrap(),
            );
            ui.add_space(theme::GAP);
            // Ten parts a fingertip high, and the chains beside them.
            let height = COLUMN_HEIGHT;
            ui.horizontal_top(|ui| {
                ui.allocate_ui_with_layout(
                    egui::vec2(260.0, height),
                    Layout::top_down(Align::Min),
                    |ui| parts_column(ui, info, &filter, |f| actions.push(set(f))),
                );
                // A divider only as tall as the lists: a separator would
                // stretch the window to the bottom of the screen.
                ui.add_sized(
                    [12.0, height],
                    egui::Separator::default().vertical().spacing(12.0),
                );
                ui.allocate_ui_with_layout(
                    egui::vec2(CHAINS_WIDTH, height),
                    Layout::top_down(Align::Min),
                    |ui| chains_column(ui, info, &filter, |f| actions.push(set(f))),
                );
            });
            ui.add_space(theme::GAP);
            ui.horizontal(|ui| {
                if Pill::new("Recall everything")
                    .enabled(!filter.is_empty())
                    .show(ui)
                    .on_hover_text("Tick everything")
                    .clicked()
                {
                    actions.push(set(SnapshotFilter::default()));
                }
                if let FilterTarget::Snapshot(id) = target {
                    if Pill::new("Use the default")
                        .enabled(filter != *info.default_filter)
                        .show(ui)
                        .on_hover_text("Give this snapshot the filter new snapshots start with")
                        .clicked()
                    {
                        actions.push(Action::SetSnapshotFilter(id, info.default_filter.clone()));
                    }
                    if Pill::new("Make it the default")
                        .enabled(filter != *info.default_filter)
                        .show(ui)
                        .on_hover_text("New snapshots start with this filter")
                        .clicked()
                    {
                        actions.push(Action::SetDefaultSnapshotFilter(filter.clone()));
                    }
                }
            });
        });
    if !open {
        state.snapshot_filter = None;
    }
}

fn parts_column(
    ui: &mut Ui,
    info: &FilterInfo<'_>,
    filter: &SnapshotFilter,
    mut set: impl FnMut(SnapshotFilter),
) {
    ui.label(kit::caption("Parts"));
    ScrollArea::vertical()
        .id_salt("filter-parts")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            for part in SnapshotPart::ALL {
                let mut on = filter.recalls(part);
                let mut response = kit::check(ui, &mut on, part.label());
                let explanation = part.explanation();
                if part == SnapshotPart::PluginState && info.recall_mode != RecallMode::FullState {
                    response = response.on_hover_text(format!(
                        "{explanation} Snapshots recall parameters now, so this changes \
                         nothing until they recall full state."
                    ));
                } else {
                    response = response.on_hover_text(explanation);
                }
                if response.changed() {
                    let mut next = filter.clone();
                    next.set_part(part, on);
                    set(next);
                }
            }
        });
}

fn chains_column(
    ui: &mut Ui,
    info: &FilterInfo<'_>,
    filter: &SnapshotFilter,
    mut set: impl FnMut(SnapshotFilter),
) {
    ui.label(kit::caption("Chains and plugins"));
    if info.chains.is_empty() {
        ui.label(kit::hint("No chains yet."));
        return;
    }
    ScrollArea::vertical()
        .id_salt("filter-chains")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            for chain in &info.chains {
                ui.horizontal(|ui| {
                    ui.add_enabled_ui(!chain.safe, |ui| {
                        let mut on = !chain.safe && filter.recalls_chain(chain.id);
                        let response = kit::check(ui, &mut on, &chain.name).on_hover_text(
                            "Its gains, mutes, bypass, name, MIDI mute, the order of its \
                             plugins and its routing. Ticking or unticking it does the same \
                             to its plugins.",
                        );
                        if response.changed() {
                            // A chain takes its plugins with it; each can
                            // then be changed on its own.
                            let mut next = filter.clone();
                            next.set_chain(chain.id, on);
                            for plugin in &chain.plugins {
                                next.set_plugin(plugin.id, on);
                            }
                            set(next);
                        }
                    });
                    if chain.safe {
                        ui.label(safe_note());
                    }
                });
                for plugin in &chain.plugins {
                    ui.horizontal(|ui| {
                        ui.add_space(28.0);
                        let safe = chain.safe || plugin.safe;
                        ui.add_enabled_ui(!safe, |ui| {
                            let mut on = !safe && filter.recalls_plugin(plugin.id);
                            let response = kit::check(ui, &mut on, &plugin.name)
                                .on_hover_text("Its settings, bypass and MIDI mute");
                            if response.changed() {
                                let mut next = filter.clone();
                                next.set_plugin(plugin.id, on);
                                set(next);
                            }
                        });
                        if plugin.safe && !chain.safe {
                            ui.label(safe_note());
                        }
                    });
                }
            }
        });
}

fn safe_note() -> RichText {
    kit::hint("snapshot-safe: never recalled")
}
