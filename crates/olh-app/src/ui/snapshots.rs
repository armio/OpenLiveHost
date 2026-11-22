//! The show column: the cue list with its GO button, and the snapshots the
//! cues recall.

use eframe::egui::{
    self, Align, Button, Label, Layout, Margin, RichText, ScrollArea, Sense, Stroke, Ui,
};
use olh_core::session::{CueId, RecallMode, Snapshot, SnapshotId};
use olh_core::ControlTarget;

use super::kit::{self, Icon, Kind, Led, Pill};
use super::{theme, Action, UiState};

/// A step of the armed cue list, as the show column lists it.
pub struct ShowCue {
    pub id: CueId,
    pub title: String,
    /// How deep inside groups stepped into it is.
    pub depth: usize,
    /// What it does, in a few words.
    pub detail: String,
    /// Still waiting to finish something, or fading.
    pub running: bool,
}

pub struct ShowInfo<'a> {
    pub snapshots: &'a [Snapshot],
    /// The armed cue list: its name and steps, the one GO fires next and
    /// the one fired last.
    pub cue_list: Option<&'a str>,
    pub cues: &'a [ShowCue],
    pub next_cue: Option<CueId>,
    pub last_cue: Option<CueId>,
    /// The snapshot recalled last, from the list, a cue or a MIDI control.
    pub last_recalled: Option<SnapshotId>,
    pub recall_mode: RecallMode,
}

/// Height of a card's heading: its name, and the button for its menu.
const HEADING: f32 = theme::TOUCH;
/// GO is the largest thing on screen that is pressed.
const GO_HEIGHT: f32 = 52.0;
/// A cue or snapshot row, and the gap to the next one.
const ROW: f32 = theme::ROW_HEIGHT;
const ROW_GAP: f32 = 4.0;
/// A card's own padding, top and bottom together.
const CARD_PAD: f32 = 2.0 * theme::PAD as f32;
/// The least the snapshots card needs: its heading, two rows, and its two
/// rows of controls.
const SNAPSHOTS_MIN: f32 = CARD_PAD
    + HEADING
    + theme::TOUCH_GAP
    + (2.0 * ROW + ROW_GAP)
    + theme::TOUCH_GAP
    + (2.0 * theme::TOUCH + theme::TOUCH_GAP);
/// What the cue card holds besides its rows: its heading and GO.
const CUES_FIXED: f32 = CARD_PAD + HEADING + theme::TOUCH_GAP + GO_HEIGHT + theme::TOUCH_GAP;
/// The least the cue card needs: one row under GO.
const CUES_MIN: f32 = CUES_FIXED + ROW;

// Checked when the app is built: rows are a fingertip high and GO is larger
// still, and both cards fit the column of a 1280 by 800 window (about 470
// high) without scrolling.
const _: () = {
    assert!(ROW >= theme::TOUCH && GO_HEIGHT > theme::TOUCH);
    assert!(CUES_MIN + theme::GAP + SNAPSHOTS_MIN <= 470.0);
};

/// How the column's height is shared: `(cues, snapshots)`.
///
/// The cue list takes what it needs up to half the column, never so much
/// that the snapshots lose their controls. A column too short for both keeps
/// both at their least, and scrolls.
pub fn share_height(total: f32, cues: usize, gap: f32) -> (f32, f32) {
    let wanted = if cues == 0 {
        CUES_MIN
    } else {
        CUES_FIXED + cues as f32 * (ROW + ROW_GAP) - ROW_GAP
    };
    let cues_height = wanted
        .min(total * 0.5)
        .min(total - gap - SNAPSHOTS_MIN)
        .max(CUES_MIN);
    (cues_height, (total - gap - cues_height).max(SNAPSHOTS_MIN))
}

/// The snapshots card's height once the cue card has taken `cues_used`:
/// the rest of the column, or its least if that is less (the column then
/// scrolls).
pub fn snapshots_share(total: f32, cues_used: f32, gap: f32) -> f32 {
    (total - gap - cues_used).max(SNAPSHOTS_MIN)
}

pub fn show_panel(
    ui: &mut Ui,
    info: &ShowInfo<'_>,
    state: &mut UiState,
    actions: &mut Vec<Action>,
) {
    let total = ui.available_height();
    let (cues_height, _) = share_height(total, info.cues.len(), theme::GAP);
    ScrollArea::vertical()
        .id_salt("show-column")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = theme::GAP;
            let width = ui.available_width();
            // The cue card can come out taller than planned (its empty
            // state is a few lines of text): the snapshots get what it
            // actually leaves, so their controls stay in view.
            let cues_used = ui
                .allocate_ui(egui::vec2(width, cues_height), |ui| {
                    kit::card(ui, |ui| cues_card(ui, info, actions));
                })
                .response
                .rect
                .height();
            let snapshots_height = snapshots_share(total, cues_used, theme::GAP);
            ui.allocate_ui(egui::vec2(width, snapshots_height), |ui| {
                kit::card(ui, |ui| snapshots_card(ui, info, state, actions));
            });
        });
}

fn cues_card(ui: &mut Ui, info: &ShowInfo<'_>, actions: &mut Vec<Action>) {
    let index_of = |id: Option<CueId>| id.and_then(|id| info.cues.iter().position(|c| c.id == id));
    let next = index_of(info.next_cue);
    let last = index_of(info.last_cue);
    let place = match (info.cue_list, last) {
        (Some(list), Some(index)) => Some(format!("{list} · {} of {}", index + 1, info.cues.len())),
        (Some(list), None) => Some(list.to_string()),
        (None, _) => None,
    };
    let more = kit::card_heading(ui, "Cues", place.as_deref(), Some("Cue list actions"));
    if let Some(more) = more {
        kit::menu(&more, |ui| {
            if ui.button("Cue lists…").clicked() {
                actions.push(Action::ShowCueLists(None));
                ui.close();
            }
            if ui
                .add_enabled(!info.cues.is_empty(), Button::new("Go to top"))
                .clicked()
            {
                actions.push(Action::GoToTop);
                ui.close();
            }
            if ui
                .button("Stop all cues")
                .on_hover_text("Stop every wait and fade the cues have going, where it is")
                .clicked()
            {
                actions.push(Action::StopAllCues);
                ui.close();
            }
            ui.separator();
            ui.menu_button("MIDI learn", |ui| {
                kit::menu_spacing(ui);
                for (label, target) in [
                    ("GO", ControlTarget::NextCue),
                    ("Back", ControlTarget::PreviousCue),
                    ("Step up", ControlTarget::CueStepUp),
                    ("Step down", ControlTarget::CueStepDown),
                    ("Go to top", ControlTarget::CueGoToTop),
                    ("Stop all cues", ControlTarget::StopAllCues),
                ] {
                    if ui.button(label).clicked() {
                        actions.push(Action::Learn(target));
                        ui.close();
                    }
                }
            });
        });
    }

    ui.horizontal(|ui| {
        let back_width = 76.0;
        let go_width = ui.available_width() - back_width - ui.spacing().item_spacing.x;
        // The one lit control on screen. It says what it is about to do.
        let detail = next.map(|index| info.cues[index].title.clone());
        let mut go = Pill::new("GO")
            .kind(Kind::Signal)
            .height(GO_HEIGHT)
            .min_width(go_width)
            .font(theme::semibold(18.0))
            .enabled(next.is_some());
        if let Some(detail) = &detail {
            go = go.detail(detail);
        }
        let go = go
            .show(ui)
            .on_hover_text(match (next, info.cues.is_empty()) {
                (Some(_), _) => "Fire the next cue (⌥↩)",
                (None, true) => "There are no cues to fire yet",
                (None, false) => "The last cue has fired",
            });
        if go.clicked() {
            actions.push(Action::NextCue);
        }
        if Pill::new("Back")
            .height(GO_HEIGHT)
            .min_width(back_width)
            .enabled(last.is_some_and(|index| index > 0))
            .show(ui)
            .on_hover_text("Fire the cue before the one fired last (⌥←)")
            .clicked()
        {
            actions.push(Action::PreviousCue);
        }
    });

    ScrollArea::vertical()
        .id_salt("cues")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = ROW_GAP;
            if info.cues.is_empty() {
                kit::empty_state(
                    ui,
                    "No cues yet",
                    "Add a snapshot to the cue list from its menu, or build cues in \
                     Cue lists (the menu above).",
                );
            }
            for (index, cue) in info.cues.iter().enumerate() {
                cue_row(ui, cue, last == Some(index), next == Some(index), actions);
            }
        });
}

fn cue_row(ui: &mut Ui, cue: &ShowCue, is_last: bool, is_next: bool, actions: &mut Vec<Action>) {
    let frame = kit::row_frame(is_last, !is_last).inner_margin(Margin {
        left: 8 + 12 * cue.depth.min(4) as i8,
        ..Margin::ZERO
    });
    frame.show(ui, |ui| {
        ui.horizontal(|ui| {
            ui.set_height(ROW);
            ui.spacing_mut().item_spacing.x = 4.0;
            // Lit: fired last. A ring: GO fires it next. Pulsing: running.
            let light = if cue.running {
                Some(Led::Pending)
            } else if is_last {
                Some(Led::On)
            } else if is_next {
                Some(Led::Off)
            } else {
                None
            };
            match light {
                Some(light) => {
                    kit::led(ui, light).on_hover_text(match light {
                        Led::Pending => "Running: waiting or fading",
                        Led::On => "The cue fired last",
                        _ => "GO fires this cue next",
                    });
                }
                None => {
                    ui.add_space(14.0);
                }
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let more = kit::icon_button(ui, Icon::More, "Cue actions");
                kit::menu(&more, |ui| {
                    if ui.button("Fire now").clicked() {
                        actions.push(Action::GoCue(cue.id));
                        ui.close();
                    }
                    if ui
                        .add_enabled(!is_next, Button::new("Set as next"))
                        .clicked()
                    {
                        actions.push(Action::SetNextCue(cue.id));
                        ui.close();
                    }
                    if ui.button("Edit…").clicked() {
                        actions.push(Action::ShowCueLists(Some(cue.id)));
                        ui.close();
                    }
                    if ui.button("MIDI learn: fire").clicked() {
                        actions.push(Action::Learn(ControlTarget::GoCue { cue: cue.id }));
                        ui.close();
                    }
                });
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                    let text = if is_last {
                        kit::strong(&cue.title)
                    } else {
                        RichText::new(&cue.title).color(theme::INK_SOFT)
                    };
                    let row = ui.add(
                        Label::new(text)
                            .truncate()
                            .selectable(false)
                            .sense(Sense::click()),
                    );
                    if row.double_clicked() {
                        actions.push(Action::GoCue(cue.id));
                    }
                    row.on_hover_text(format!("{} · Fire now is in the menu", cue.detail));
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

    // How a recall is done is set once and then left alone: it is said in
    // the heading and changed from its menu.
    let more = kit::card_heading(
        ui,
        "Snapshots",
        Some(recall_mode_label(info.recall_mode)),
        Some("Snapshot settings"),
    );
    if let Some(more) = more {
        kit::menu(&more, |ui| {
            ui.set_max_width(300.0);
            ui.label(kit::caption("A recall restores"));
            for (mode, explanation) in [
                (
                    RecallMode::Parameters,
                    "Fast and glitch-free. Use this during a show.",
                ),
                (
                    RecallMode::FullState,
                    "Covers more, but a plugin may interrupt audio while it reloads.",
                ),
            ] {
                let chosen = info.recall_mode == mode;
                if ui
                    .add(Button::selectable(chosen, recall_mode_label(mode)))
                    .on_hover_text(explanation)
                    .clicked()
                {
                    actions.push(Action::SetRecallMode(mode));
                    ui.close();
                }
                ui.add(Label::new(kit::hint(explanation)).wrap());
            }
        });
    }

    // The controls are laid out from the bottom up, so they always fit; the
    // list gets what is left above them.
    ui.with_layout(Layout::bottom_up(Align::Min), |ui| {
        ui.horizontal(|ui| {
            let store_width = 76.0;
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
            let width = (ui.available_width() - ui.spacing().item_spacing.x) / 2.0;
            if Pill::new("Recall")
                .enabled(selected.is_some())
                .min_width(width)
                .show(ui)
                .on_hover_text("Apply the selected snapshot")
                .clicked()
            {
                if let Some(id) = selected {
                    actions.push(Action::RecallSnapshot(id));
                }
            }
            if Pill::new("Update")
                .enabled(selected.is_some())
                .min_width(width)
                .show(ui)
                .on_hover_text("Overwrite the selected snapshot with what is set now")
                .clicked()
            {
                if let Some(id) = selected {
                    actions.push(Action::UpdateSnapshot(id));
                }
            }
        });
        ui.with_layout(Layout::top_down(Align::Min), |ui| {
            ScrollArea::vertical()
                .id_salt("snapshots")
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = ROW_GAP;
                    if snapshots.is_empty() {
                        kit::empty_state(
                            ui,
                            "No snapshots yet",
                            "A snapshot stores every plugin's settings with the gains, mutes \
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
    let mut frame = kit::row_frame(selected, false).inner_margin(Margin {
        left: 8,
        ..Margin::ZERO
    });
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
                        ui.set_height(ROW);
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
                            kit::menu(&more, |ui| snapshot_menu(ui, snapshot, state, actions));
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
    row.on_hover_text("Press to select, then Recall or Update")
        .context_menu(|ui| snapshot_menu(ui, snapshot, state, actions));
}

/// What a recall restores, in the words the heading and its menu use.
pub fn recall_mode_label(mode: RecallMode) -> &'static str {
    match mode {
        RecallMode::Parameters => "Parameters",
        RecallMode::FullState => "Full state",
    }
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
        let (cues, snapshots) = share_height(900.0, 3, gap);
        assert_eq!(cues, CUES_FIXED + 3.0 * ROW + 2.0 * ROW_GAP);
        assert_eq!(cues + gap + snapshots, 900.0);
        // A long cue list stops at half the column.
        let (cues, snapshots) = share_height(900.0, 40, gap);
        assert_eq!(cues, 450.0);
        assert_eq!(cues + gap + snapshots, 900.0);
        // A short column: the snapshots keep their controls.
        let (cues, snapshots) = share_height(520.0, 40, gap);
        assert!(snapshots >= SNAPSHOTS_MIN);
        assert_eq!(cues + gap + snapshots, 520.0);
        // Too short for both: each keeps its least, and the column scrolls.
        let (cues, snapshots) = share_height(300.0, 5, gap);
        assert_eq!((cues, snapshots), (CUES_MIN, SNAPSHOTS_MIN));
        // No cues: only room to say how to add them.
        assert_eq!(share_height(900.0, 0, gap).0, CUES_MIN);
    }

    #[test]
    fn the_snapshots_get_what_the_cue_card_really_leaves() {
        let gap = 8.0;
        // The empty cue list's few lines of text make its card taller than
        // planned: the snapshots shrink by as much, so the column still
        // adds up and nothing is pushed below its bottom.
        let (planned, _) = share_height(700.0, 0, gap);
        let used = planned + 26.0;
        let snapshots = snapshots_share(700.0, used, gap);
        assert_eq!(used + gap + snapshots, 700.0);
        // Never below their least: then the column scrolls instead.
        assert_eq!(snapshots_share(300.0, 200.0, gap), SNAPSHOTS_MIN);
    }
}
