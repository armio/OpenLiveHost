//! Snapshots and the cue list.

use eframe::egui::{self, Align, Button, Label, Layout, RichText, ScrollArea, Sense, TextEdit, Ui};
use olh_core::session::{Cue, RecallMode, Snapshot};
use olh_core::ControlTarget;

use super::{theme, widgets, Action, UiState};

#[allow(clippy::too_many_arguments)]
pub fn snapshots_panel(
    ui: &mut Ui,
    snapshots: &[Snapshot],
    cues: &[Cue],
    current_cue: Option<usize>,
    recall_mode: RecallMode,
    state: &mut UiState,
    actions: &mut Vec<Action>,
) {
    ui.add_space(4.0);
    ui.heading("Snapshots");

    if state
        .selected_snapshot
        .is_some_and(|id| !snapshots.iter().any(|s| s.id == id))
    {
        state.selected_snapshot = None;
    }

    let half = (ui.available_height() * 0.5 - 110.0).max(80.0);
    ScrollArea::vertical()
        .id_salt("snapshots")
        .auto_shrink([false, false])
        .max_height(half)
        .show(ui, |ui| {
            if snapshots.is_empty() {
                ui.label(
                    RichText::new(
                        "Store the current state of all plugins and faders as a snapshot.",
                    )
                    .color(theme::TEXT_DIM)
                    .small(),
                );
            }
            for (index, snapshot) in snapshots.iter().enumerate() {
                let renaming =
                    matches!(&state.renaming_snapshot, Some((id, _)) if *id == snapshot.id);
                if renaming {
                    let mut finished = false;
                    if let Some((_, text)) = state.renaming_snapshot.as_mut() {
                        let edit = ui.add(TextEdit::singleline(text).desired_width(f32::INFINITY));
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
                    continue;
                }
                let selected = state.selected_snapshot == Some(snapshot.id);
                let row = ui
                    .with_layout(Layout::top_down_justified(Align::LEFT), |ui| {
                        ui.add(
                            Button::selectable(
                                selected,
                                format!("{}   {}", index + 1, snapshot.name),
                            )
                            .min_size(egui::vec2(0.0, 24.0)),
                        )
                    })
                    .inner;
                if row.clicked() {
                    state.selected_snapshot = Some(snapshot.id);
                }
                if row.double_clicked() {
                    actions.push(Action::RecallSnapshot(snapshot.id));
                }
                row.on_hover_text("Click to select · double-click to recall")
                    .context_menu(|ui| {
                        if ui.button("Recall").clicked() {
                            actions.push(Action::RecallSnapshot(snapshot.id));
                            ui.close();
                        }
                        if ui.button("Update with current state").clicked() {
                            actions.push(Action::UpdateSnapshot(snapshot.id));
                            ui.close();
                        }
                        if ui.button("Rename").clicked() {
                            state.renaming_snapshot = Some((snapshot.id, snapshot.name.clone()));
                            ui.close();
                        }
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
                        if ui
                            .button(RichText::new("Delete").color(theme::DANGER))
                            .clicked()
                        {
                            actions.push(Action::DeleteSnapshot(snapshot.id));
                            ui.close();
                        }
                    });
            }
        });

    ui.horizontal(|ui| {
        let selected = state.selected_snapshot;
        if ui
            .add_enabled(selected.is_some(), Button::new("Recall"))
            .clicked()
        {
            if let Some(id) = selected {
                actions.push(Action::RecallSnapshot(id));
            }
        }
        if ui
            .add_enabled(selected.is_some(), Button::new("Update"))
            .on_hover_text("Overwrite the selected snapshot with the current state")
            .clicked()
        {
            if let Some(id) = selected {
                actions.push(Action::UpdateSnapshot(id));
            }
        }
    });
    ui.horizontal(|ui| {
        let store = ui.button("Store new");
        let edit = ui.add(
            TextEdit::singleline(&mut state.new_snapshot_name)
                .hint_text("name")
                .desired_width(f32::INFINITY),
        );
        let entered = edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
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
        ui.label(RichText::new("Recall").small().color(theme::TEXT_DIM));
        for (mode, label, hint) in [
            (
                RecallMode::Parameters,
                "parameters",
                "Set parameter values: fast and glitch-free. Use this during a show.",
            ),
            (
                RecallMode::FullState,
                "full state",
                "Restore each plugin's complete saved state. Covers more, but a plugin may \
                 interrupt audio while it reloads.",
            ),
        ] {
            if ui
                .selectable_label(recall_mode == mode, RichText::new(label).small())
                .on_hover_text(hint)
                .clicked()
            {
                actions.push(Action::SetRecallMode(mode));
            }
        }
    });

    ui.separator();
    ui.heading("Cues");

    ui.horizontal(|ui| {
        let go = ui
            .add(
                Button::new(RichText::new("GO").strong().size(16.0))
                    .fill(theme::GOOD.gamma_multiply(0.45))
                    .min_size(egui::vec2(96.0, 34.0)),
            )
            .on_hover_text("Fire the next cue · right-click to assign a MIDI control");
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
        if ui
            .add(Button::new("Back").min_size(egui::vec2(0.0, 34.0)))
            .on_hover_text("Fire the previous cue")
            .clicked()
        {
            actions.push(Action::PreviousCue);
        }
    });

    ScrollArea::vertical()
        .id_salt("cues")
        .auto_shrink([false, false])
        .max_height((ui.available_height() - 40.0).max(60.0))
        .show(ui, |ui| {
            if cues.is_empty() {
                ui.label(
                    RichText::new(
                        "Right-click a snapshot and choose “Add to cue list” to build the running order.",
                    )
                    .color(theme::TEXT_DIM)
                    .small(),
                );
            }
            for (index, cue) in cues.iter().enumerate() {
                let is_current = current_cue == Some(index);
                let is_next = current_cue.map_or(index == 0, |c| index == c + 1);
                ui.horizontal(|ui| {
                    widgets::play_marker(
                        ui,
                        if is_current {
                            Some(theme::GOOD)
                        } else if is_next {
                            Some(theme::BORDER)
                        } else {
                            None
                        },
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.menu_button("…", |ui| {
                            if ui.button("Fire now").clicked() {
                                actions.push(Action::GoCue(index));
                                ui.close();
                            }
                            if ui
                                .add_enabled(index > 0, Button::new("Move up"))
                                .clicked()
                            {
                                actions.push(Action::MoveCue(cue.id, index - 1));
                                ui.close();
                            }
                            if ui
                                .add_enabled(index + 1 < cues.len(), Button::new("Move down"))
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
                            if ui
                                .button(RichText::new("Remove").color(theme::DANGER))
                                .clicked()
                            {
                                actions.push(Action::RemoveCue(cue.id));
                                ui.close();
                            }
                        });
                        ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                            let snapshot_name = cue
                                .snapshot
                                .and_then(|id| snapshots.iter().find(|s| s.id == id))
                                .map(|s| s.name.as_str());
                            let mut text = RichText::new(format!("{}  {}", index + 1, cue.name));
                            if is_current {
                                text = text.strong();
                            }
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
                                Some(name) => {
                                    format!("Recalls “{name}” · double-click to fire now")
                                }
                                None => "No snapshot attached".to_string(),
                            });
                        });
                    });
                });
            }
        });
}
