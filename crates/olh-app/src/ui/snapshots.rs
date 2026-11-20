//! The show column: the cue list with its GO button, and the snapshots the
//! cues recall.

use eframe::egui::{
    self, Align, Button, Label, Layout, Margin, RichText, ScrollArea, Sense, Stroke, Ui,
};
use olh_core::session::{Cue, RecallMode, Snapshot, SnapshotId};
use olh_core::ControlTarget;

use super::kit::{self, Icon, Kind, Led, Pill};
use super::{theme, Action, UiState};

pub struct ShowInfo<'a> {
    pub snapshots: &'a [Snapshot],
    pub cues: &'a [Cue],
    /// The cue that fired last.
    pub current_cue: Option<usize>,
    /// The snapshot recalled last, from the list, a cue or a MIDI control.
    pub last_recalled: Option<SnapshotId>,
    pub recall_mode: RecallMode,
}

/// The cue GO fires next: the one after the current cue, the first if none
/// has fired, and nothing at the end of the list.
pub fn next_cue(current: Option<usize>, count: usize) -> Option<usize> {
    let next = current.map_or(0, |index| index + 1);
    (next < count).then_some(next)
}

/// The least the snapshots card needs: its heading, two rows and its
/// controls.
const SNAPSHOTS_MIN: f32 = 228.0;
/// The least the cue card needs: its heading, GO and a row or two.
const CUES_MIN: f32 = 150.0;

/// How the column's height is shared: `(cues, snapshots)`.
///
/// The cue list takes what it needs up to half the column, never so much
/// that the snapshots lose their controls. A column too short for both keeps
/// both at their least, and scrolls.
pub fn share_height(total: f32, cues: usize, gap: f32) -> (f32, f32) {
    let wanted = if cues == 0 {
        CUES_MIN
    } else {
        128.0 + cues as f32 * 31.0
    };
    let cues_height = wanted
        .min(total * 0.5)
        .min(total - gap - SNAPSHOTS_MIN)
        .max(CUES_MIN);
    (cues_height, (total - gap - cues_height).max(SNAPSHOTS_MIN))
}

pub fn show_panel(
    ui: &mut Ui,
    info: &ShowInfo<'_>,
    state: &mut UiState,
    actions: &mut Vec<Action>,
) {
    let (cues_height, snapshots_height) =
        share_height(ui.available_height(), info.cues.len(), theme::GAP);
    ScrollArea::vertical()
        .id_salt("show-column")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = theme::GAP;
            let width = ui.available_width();
            ui.allocate_ui(egui::vec2(width, cues_height), |ui| {
                kit::card(ui, |ui| cues_card(ui, info, actions));
            });
            ui.allocate_ui(egui::vec2(width, snapshots_height), |ui| {
                kit::card(ui, |ui| snapshots_card(ui, info, state, actions));
            });
        });
}

fn cues_card(ui: &mut Ui, info: &ShowInfo<'_>, actions: &mut Vec<Action>) {
    let next = next_cue(info.current_cue, info.cues.len());
    ui.horizontal(|ui| {
        ui.label(kit::caption("Cues"));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if let Some(current) = info.current_cue {
                ui.label(kit::hint(format!("{} of {}", current + 1, info.cues.len())));
            }
        });
    });
    ui.add_space(2.0);

    ui.horizontal(|ui| {
        let back_width = 64.0;
        let go_width = ui.available_width() - back_width - ui.spacing().item_spacing.x;
        // The one lit control on screen. It says what it is about to do.
        let detail = next.map(|index| format!("{} · {}", index + 1, info.cues[index].name));
        let mut go = Pill::new("GO")
            .kind(Kind::Signal)
            .height(44.0)
            .min_width(go_width)
            .font(theme::semibold(17.0))
            .enabled(next.is_some());
        if let Some(detail) = &detail {
            go = go.detail(detail);
        }
        let go = go
            .show(ui)
            .on_hover_text(match (next, info.cues.is_empty()) {
                (Some(_), _) => "Fire the next cue · right-click to assign a MIDI control",
                (None, true) => "There are no cues to fire yet",
                (None, false) => "The last cue has fired",
            });
        go.context_menu(|ui| {
            if ui.button("MIDI learn: next cue").clicked() {
                actions.push(Action::Learn(ControlTarget::NextCue));
                ui.close();
            }
            if ui.button("MIDI learn: previous cue").clicked() {
                actions.push(Action::Learn(ControlTarget::PreviousCue));
                ui.close();
            }
        });
        if go.clicked() {
            actions.push(Action::NextCue);
        }
        if Pill::new("Back")
            .height(44.0)
            .min_width(back_width)
            .enabled(info.current_cue.is_some_and(|index| index > 0))
            .show(ui)
            .on_hover_text("Fire the previous cue")
            .clicked()
        {
            actions.push(Action::PreviousCue);
        }
    });
    ui.add_space(4.0);

    ScrollArea::vertical()
        .id_salt("cues")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 3.0;
            if info.cues.is_empty() {
                kit::empty_state(
                    ui,
                    "No cues yet",
                    "Add a snapshot to the cue list from its menu to build the \
                     running order.",
                );
            }
            for (index, cue) in info.cues.iter().enumerate() {
                cue_row(ui, info, index, cue, next == Some(index), actions);
            }
        });
}

fn cue_row(
    ui: &mut Ui,
    info: &ShowInfo<'_>,
    index: usize,
    cue: &Cue,
    is_next: bool,
    actions: &mut Vec<Action>,
) {
    let is_current = info.current_cue == Some(index);
    let snapshot_name = cue
        .snapshot
        .and_then(|id| info.snapshots.iter().find(|s| s.id == id))
        .map(|s| s.name.as_str());
    let frame = kit::row_frame(is_current, !is_current).inner_margin(Margin::symmetric(4, 1));
    frame.show(ui, |ui| {
        ui.horizontal(|ui| {
            ui.set_height(theme::ROW_HEIGHT - 2.0);
            ui.spacing_mut().item_spacing.x = 4.0;
            // Lit: this cue is on. A ring: GO fires this one next.
            let light = if is_current {
                Some(Led::On)
            } else if is_next {
                Some(Led::Off)
            } else {
                None
            };
            match light {
                Some(light) => {
                    kit::led(ui, light).on_hover_text(if is_current {
                        "The cue that fired last"
                    } else {
                        "GO fires this cue next"
                    });
                }
                None => {
                    ui.add_space(14.0);
                }
            }
            ui.add_sized(
                [18.0, 18.0],
                Label::new(
                    RichText::new(format!("{}", index + 1))
                        .font(theme::mono(theme::SIZE_SMALL))
                        .color(theme::INK_FAINT),
                ),
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let more = kit::icon_button(ui, Icon::More, "Cue actions");
                egui::Popup::menu(&more).show(|ui| {
                    if ui.button("Fire now").clicked() {
                        actions.push(Action::GoCue(index));
                        ui.close();
                    }
                    if ui.add_enabled(index > 0, Button::new("Move up")).clicked() {
                        actions.push(Action::MoveCue(cue.id, index - 1));
                        ui.close();
                    }
                    if ui
                        .add_enabled(index + 1 < info.cues.len(), Button::new("Move down"))
                        .clicked()
                    {
                        actions.push(Action::MoveCue(cue.id, index + 1));
                        ui.close();
                    }
                    if ui.button("MIDI learn: fire").clicked() {
                        actions.push(Action::Learn(ControlTarget::GoCue { cue: cue.id }));
                        ui.close();
                    }
                    ui.separator();
                    if ui.button("Remove from cue list").clicked() {
                        actions.push(Action::RemoveCue(cue.id));
                        ui.close();
                    }
                });
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                    let text = if is_current {
                        kit::strong(&cue.name)
                    } else {
                        RichText::new(&cue.name).color(theme::INK_SOFT)
                    };
                    let row = ui.add(
                        Label::new(text)
                            .truncate()
                            .selectable(false)
                            .sense(Sense::click()),
                    );
                    if row.double_clicked() {
                        actions.push(Action::GoCue(index));
                    }
                    row.on_hover_text(match snapshot_name {
                        Some(name) => format!("Recalls {name} · double-click to fire now"),
                        None => "Recalls nothing: its snapshot was deleted".to_string(),
                    });
                });
            });
        });
    });
}

fn snapshots_card(
    ui: &mut Ui,
    info: &ShowInfo<'_>,
    state: &mut UiState,
    actions: &mut Vec<Action>,
) {
    let snapshots = info.snapshots;
    if state
        .selected_snapshot
        .is_some_and(|id| !snapshots.iter().any(|s| s.id == id))
    {
        state.selected_snapshot = None;
    }

    ui.horizontal(|ui| {
        ui.label(kit::caption("Snapshots"));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if !snapshots.is_empty() {
                ui.label(kit::hint(snapshots.len().to_string()));
            }
        });
    });
    ui.add_space(2.0);

    // The controls are laid out from the bottom up, so they always fit; the
    // list gets what is left above them.
    ui.with_layout(Layout::bottom_up(Align::Min), |ui| {
        ui.horizontal(|ui| {
            ui.label(kit::caption("Recall"));
            if let Some(mode) = kit::segmented(
                ui,
                info.recall_mode,
                &[
                    (
                        RecallMode::Parameters,
                        "Parameters",
                        "Set parameter values: fast and glitch-free. Use this during a show.",
                    ),
                    (
                        RecallMode::FullState,
                        "Full state",
                        "Restore each plugin's complete saved state. Covers more, but a \
                         plugin may interrupt audio while it reloads.",
                    ),
                ],
            ) {
                actions.push(Action::SetRecallMode(mode));
            }
        });
        ui.horizontal(|ui| {
            let store_width = 64.0;
            let edit = ui.add(
                kit::text_field(&mut state.new_snapshot_name, "Name for a new snapshot")
                    .desired_width(
                        ui.available_width() - store_width - ui.spacing().item_spacing.x,
                    ),
            );
            let entered = edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            let store = Pill::new("Store")
                .min_width(store_width)
                .show(ui)
                .on_hover_text("Store what is set now as a new snapshot");
            if store.clicked() || entered {
                let name = state.new_snapshot_name.trim().to_string();
                let name = if name.is_empty() {
                    format!("Snapshot {}", snapshots.len() + 1)
                } else {
                    name
                };
                actions.push(Action::CaptureSnapshot(name));
                state.new_snapshot_name.clear();
            }
        });
        ui.horizontal(|ui| {
            let selected = state.selected_snapshot;
            if Pill::new("Recall")
                .enabled(selected.is_some())
                .show(ui)
                .on_hover_text("Apply the selected snapshot · double-clicking it does the same")
                .clicked()
            {
                if let Some(id) = selected {
                    actions.push(Action::RecallSnapshot(id));
                }
            }
            if Pill::new("Update")
                .enabled(selected.is_some())
                .show(ui)
                .on_hover_text("Overwrite the selected snapshot with what is set now")
                .clicked()
            {
                if let Some(id) = selected {
                    actions.push(Action::UpdateSnapshot(id));
                }
            }
        });
        ui.add_space(2.0);
        ui.with_layout(Layout::top_down(Align::Min), |ui| {
            ScrollArea::vertical()
                .id_salt("snapshots")
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 3.0;
                    if snapshots.is_empty() {
                        kit::empty_state(
                            ui,
                            "No snapshots yet",
                            "A snapshot stores every plugin's settings with the faders, mutes \
                             and bypasses. Set things up, name it below and press Store.",
                        );
                    }
                    for (index, snapshot) in snapshots.iter().enumerate() {
                        snapshot_row(ui, info, index, snapshot, state, actions);
                    }
                });
        });
    });
}

fn snapshot_row(
    ui: &mut Ui,
    info: &ShowInfo<'_>,
    index: usize,
    snapshot: &Snapshot,
    state: &mut UiState,
    actions: &mut Vec<Action>,
) {
    let renaming = matches!(&state.renaming_snapshot, Some((id, _)) if *id == snapshot.id);
    if renaming {
        let mut finished = false;
        if let Some((_, text)) = state.renaming_snapshot.as_mut() {
            let edit = ui.add(kit::text_field(text, "Name").desired_width(f32::INFINITY));
            if !edit.has_focus() && !edit.lost_focus() {
                edit.request_focus();
            }
            finished = edit.lost_focus();
        }
        if finished {
            if let Some((id, text)) = state.renaming_snapshot.take() {
                let cancelled = ui.input(|i| i.key_pressed(egui::Key::Escape));
                let text = text.trim().to_string();
                if !cancelled && !text.is_empty() {
                    actions.push(Action::RenameSnapshot(id, text));
                }
            }
        }
        return;
    }

    let selected = state.selected_snapshot == Some(snapshot.id);
    let recalled = info.last_recalled == Some(snapshot.id);
    let mut frame = kit::row_frame(selected, false).inner_margin(Margin::symmetric(4, 1));
    if selected {
        frame = frame.stroke(Stroke::new(1.0, theme::RING));
    }
    // The row senses clicks as the background of its own contents, so the
    // menu button on it stays on top and keeps its own.
    let row = ui
        .scope_builder(
            egui::UiBuilder::new()
                .id_salt(("snapshot", snapshot.id))
                .sense(Sense::click()),
            |ui| {
                let response = ui.response();
                frame.show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.set_height(theme::ROW_HEIGHT - 2.0);
                        ui.spacing_mut().item_spacing.x = 4.0;
                        if recalled {
                            kit::led(ui, Led::On).on_hover_text("Recalled last");
                        } else {
                            ui.add_space(14.0);
                        }
                        ui.add_sized(
                            [18.0, 18.0],
                            Label::new(
                                RichText::new(format!("{}", index + 1))
                                    .font(theme::mono(theme::SIZE_SMALL))
                                    .color(theme::INK_FAINT),
                            ),
                        );
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            let more = kit::icon_button(ui, Icon::More, "Snapshot actions");
                            egui::Popup::menu(&more)
                                .show(|ui| snapshot_menu(ui, snapshot, state, actions));
                            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                                let text = if selected || recalled {
                                    kit::strong(&snapshot.name)
                                } else {
                                    RichText::new(&snapshot.name).color(theme::INK_BODY)
                                };
                                ui.add(Label::new(text).truncate().selectable(false));
                            });
                        });
                    });
                });
                response
            },
        )
        .inner;
    row.widget_info(|| {
        egui::WidgetInfo::selected(
            egui::Role::ListItem,
            true,
            selected,
            format!("Snapshot {}", snapshot.name),
        )
    });
    if row.clicked() {
        state.selected_snapshot = Some(snapshot.id);
    }
    if row.double_clicked() {
        actions.push(Action::RecallSnapshot(snapshot.id));
    }
    row.on_hover_text("Click to select · double-click to recall")
        .context_menu(|ui| snapshot_menu(ui, snapshot, state, actions));
}

fn snapshot_menu(ui: &mut Ui, snapshot: &Snapshot, state: &mut UiState, actions: &mut Vec<Action>) {
    if ui.button("Recall").clicked() {
        actions.push(Action::RecallSnapshot(snapshot.id));
        ui.close();
    }
    if ui.button("Update with what is set now").clicked() {
        actions.push(Action::UpdateSnapshot(snapshot.id));
        ui.close();
    }
    if ui.button("Rename").clicked() {
        state.renaming_snapshot = Some((snapshot.id, snapshot.name.clone()));
        ui.close();
    }
    ui.separator();
    if ui.button("Add to cue list").clicked() {
        actions.push(Action::AddCue(snapshot.name.clone(), Some(snapshot.id)));
        ui.close();
    }
    if ui.button("MIDI learn: recall").clicked() {
        actions.push(Action::Learn(ControlTarget::RecallSnapshot {
            snapshot: snapshot.id,
        }));
        ui.close();
    }
    ui.separator();
    if ui.button("Delete…").clicked() {
        actions.push(Action::DeleteSnapshot(snapshot.id));
        ui.close();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_column_is_shared_without_losing_the_snapshot_controls() {
        let gap = 8.0;
        // Plenty of room: the cue list takes what it needs, no more.
        let (cues, snapshots) = share_height(700.0, 3, gap);
        assert_eq!(cues, 128.0 + 3.0 * 31.0);
        assert_eq!(cues + gap + snapshots, 700.0);
        // A long cue list stops at half the column.
        let (cues, snapshots) = share_height(700.0, 40, gap);
        assert_eq!(cues, 350.0);
        assert_eq!(cues + gap + snapshots, 700.0);
        // A short column: the snapshots keep their controls.
        let (cues, snapshots) = share_height(420.0, 40, gap);
        assert!(snapshots >= SNAPSHOTS_MIN);
        assert_eq!(cues + gap + snapshots, 420.0);
        // Too short for both: each keeps its least, and the column scrolls.
        let (cues, snapshots) = share_height(300.0, 5, gap);
        assert_eq!((cues, snapshots), (CUES_MIN, SNAPSHOTS_MIN));
        // No cues: only room to say how to add them.
        assert_eq!(share_height(700.0, 0, gap).0, CUES_MIN);
    }

    #[test]
    fn go_fires_the_cue_after_the_current_one() {
        // Nothing fired yet: the first cue.
        assert_eq!(next_cue(None, 3), Some(0));
        assert_eq!(next_cue(Some(0), 3), Some(1));
        assert_eq!(next_cue(Some(1), 3), Some(2));
        // At the end of the list there is nothing left to fire.
        assert_eq!(next_cue(Some(2), 3), None);
        // And an empty list has nothing at all.
        assert_eq!(next_cue(None, 0), None);
    }
}
