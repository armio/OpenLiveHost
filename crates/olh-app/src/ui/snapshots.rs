//! The show column: the cue list with its GO button, and the snapshots the
//! cues recall.

use eframe::egui::{
    self, Align, Button, Label, Layout, Margin, Rect, RichText, ScrollArea, Sense, Stroke, Ui,
};
use olh_core::session::{CueId, RecallMode, Snapshot, SnapshotFolderId, SnapshotId};
use olh_core::{
    ControlTarget, NewPluginFilter, SnapshotFilter, SnapshotFolder, SnapshotItem, SnapshotOptions,
    UnknownPlugins,
};

use super::kit::{self, Icon, Kind, Led, Pill};
use super::snapshot_filter::FilterTarget;
use super::{drag, theme, Action, UiState};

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
    /// The list as it is shown: snapshots, and folders with theirs.
    pub items: &'a [SnapshotItem],
    pub folders: &'a [SnapshotFolder],
    pub options: SnapshotOptions,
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

impl ShowInfo<'_> {
    fn snapshot(&self, id: SnapshotId) -> Option<&Snapshot> {
        self.snapshots.iter().find(|s| s.id == id)
    }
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
        kit::menu(&more, |ui| settings_menu(ui, info, state, actions));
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
        ui.horizontal(|ui| recall_controls(ui, info, state, actions));
        ui.with_layout(Layout::top_down(Align::Min), |ui| {
            ScrollArea::vertical()
                .id_salt("snapshots")
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = ROW_GAP;
                    if snapshots.is_empty() && info.folders.is_empty() {
                        kit::empty_state(
                            ui,
                            "No snapshots yet",
                            "A snapshot stores every plugin's settings with the gains, mutes, \
                             bypasses, routing and tempo. Set things up, name it below and \
                             press Store.",
                        );
                    }
                    snapshot_list(ui, info, state, actions);
                });
        });
    });
}

/// Previous, Recall, Update, Next.
fn recall_controls(ui: &mut Ui, info: &ShowInfo<'_>, state: &UiState, actions: &mut Vec<Action>) {
    let selected = state.selected_snapshot;
    let gap = ui.spacing().item_spacing.x;
    let width = (ui.available_width() - 2.0 * theme::TOUCH - 3.0 * gap) / 2.0;
    let at = info
        .last_recalled
        .and_then(|id| info.snapshots.iter().position(|s| s.id == id));
    let previous = ui.add_enabled_ui(at.is_some_and(|i| i > 0), |ui| {
        kit::icon_button(ui, Icon::Left, "Recall the snapshot before (⌘[)")
    });
    if previous.inner.clicked() {
        actions.push(Action::RecallPreviousSnapshot);
    }
    if Pill::new("Recall")
        .enabled(selected.is_some())
        .min_width(width)
        .show(ui)
        .on_hover_text("Apply the selected snapshot, as its filter says")
        .clicked()
    {
        if let Some(id) = selected {
            actions.push(Action::RecallSnapshot(id));
        }
    }
    // The selected snapshot, or else the one recalled last.
    let to_update = selected.or(info.last_recalled);
    let update_hint = match (selected, info.last_recalled) {
        (Some(_), _) => "Overwrite the selected snapshot with what is set now",
        (None, Some(_)) => "Overwrite the snapshot recalled last with what is set now (⌘U)",
        (None, None) => "Select a snapshot to overwrite it with what is set now",
    };
    if Pill::new("Update")
        .enabled(to_update.is_some())
        .min_width(width)
        .show(ui)
        .on_hover_text(update_hint)
        .clicked()
    {
        if let Some(id) = to_update {
            actions.push(Action::UpdateSnapshot(id));
        }
    }
    let has_next = match at {
        Some(i) => i + 1 < info.snapshots.len(),
        None => !info.snapshots.is_empty(),
    };
    let next = ui.add_enabled_ui(has_next, |ui| {
        kit::icon_button(ui, Icon::Right, "Recall the snapshot after (⌘])")
    });
    if next.inner.clicked() {
        actions.push(Action::RecallNextSnapshot);
    }
}

fn settings_menu(ui: &mut Ui, info: &ShowInfo<'_>, state: &mut UiState, actions: &mut Vec<Action>) {
    ui.set_max_width(320.0);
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
    ui.separator();
    if ui
        .button("Default filter…")
        .on_hover_text("What new snapshots recall, and leave alone")
        .clicked()
    {
        state.snapshot_filter = Some(FilterTarget::Default);
        ui.close();
    }
    ui.menu_button("Plugins added later", |ui| {
        kit::menu_spacing(ui);
        ui.set_max_width(300.0);
        let options = info.options;
        ui.label(kit::caption("Recalling a snapshot taken before them"));
        for (choice, label) in [
            (UnknownPlugins::Leave, "Leaves them as they are"),
            (UnknownPlugins::Bypass, "Bypasses them"),
        ] {
            if ui
                .add(Button::selectable(options.unknown_plugins == choice, label))
                .clicked()
            {
                actions.push(Action::SetSnapshotOptions(SnapshotOptions {
                    unknown_plugins: choice,
                    ..options
                }));
                ui.close();
            }
        }
        ui.add(
            Label::new(kit::hint(
                "Bypassing them gives the signal path the snapshot was taken with.",
            ))
            .wrap(),
        );
        ui.separator();
        ui.label(kit::caption("In the snapshots there are, a new plugin is"));
        for (choice, label) in [
            (NewPluginFilter::Recalled, "Recalled"),
            (NewPluginFilter::Filtered, "Left out"),
            (NewPluginFilter::SameAsChain, "Left out where its chain is"),
        ] {
            if ui
                .add(Button::selectable(options.new_plugins == choice, label))
                .clicked()
            {
                actions.push(Action::SetSnapshotOptions(SnapshotOptions {
                    new_plugins: choice,
                    ..options
                }));
                ui.close();
            }
        }
    });
    if ui.button("New folder").clicked() {
        actions.push(Action::AddSnapshotFolder(None));
        ui.close();
    }
    ui.separator();
    ui.menu_button("MIDI learn", |ui| {
        kit::menu_spacing(ui);
        for (label, target) in [
            ("Next snapshot", ControlTarget::NextSnapshot),
            ("Previous snapshot", ControlTarget::PreviousSnapshot),
            ("Update the last recalled", ControlTarget::UpdateSnapshot),
        ] {
            if ui.button(label).clicked() {
                actions.push(Action::Learn(target));
                ui.close();
            }
        }
    });
}

/// A snapshot being dragged to another place in the list.
#[derive(Clone, Debug, PartialEq)]
pub struct CarriedSnapshot {
    pub id: SnapshotId,
    pub name: String,
}

/// Where a dragged snapshot would land: in the gap before line `gap` of a
/// folder, or of the list itself (the gap after the last is the length).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SnapshotDrop {
    pub folder: Option<SnapshotFolderId>,
    pub gap: usize,
}

/// Where a snapshot is: its folder (or none), its line there and how many
/// lines there are.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Placement {
    pub folder: Option<SnapshotFolderId>,
    pub index: usize,
    pub len: usize,
}

/// A line of the list as drawn, for working out where a drag lands.
enum Line {
    /// A snapshot or a folder at this line of the list.
    Top(usize),
    /// A snapshot at this line of a folder.
    Member(SnapshotFolderId, usize),
    /// A folder's own line, with how many snapshots it has, at this line of
    /// the list: letting go on it puts the snapshot at its end.
    Folder(SnapshotFolderId, usize, usize),
}

fn snapshot_list(ui: &mut Ui, info: &ShowInfo<'_>, state: &mut UiState, actions: &mut Vec<Action>) {
    let carried = egui::DragAndDrop::payload::<CarriedSnapshot>(ui.ctx()).map(|c| (*c).clone());
    if carried.is_none() {
        state.snapshot_drop = None;
    }
    let number = |id: SnapshotId| info.snapshots.iter().position(|s| s.id == id);
    let mut lines: Vec<(Rect, Line)> = Vec::new();
    let top_len = info.items.len();
    for (index, item) in info.items.iter().enumerate() {
        match item {
            SnapshotItem::Snapshot(id) => {
                let (Some(n), Some(snapshot)) = (number(*id), info.snapshot(*id)) else {
                    continue;
                };
                let place = Placement {
                    folder: None,
                    index,
                    len: top_len,
                };
                let rect = snapshot_row(ui, info, n, snapshot, place, state, actions);
                lines.push((rect, Line::Top(index)));
            }
            SnapshotItem::Folder(folder_id, members) => {
                let Some(folder) = info.folders.iter().find(|f| f.id == *folder_id) else {
                    continue;
                };
                let place = Placement {
                    folder: None,
                    index,
                    len: top_len,
                };
                let rect = folder_row(ui, folder, members.len(), place, state, actions);
                lines.push((rect, Line::Folder(folder.id, members.len(), index)));
                if folder.collapsed {
                    continue;
                }
                for (m, id) in members.iter().enumerate() {
                    let (Some(n), Some(snapshot)) = (number(*id), info.snapshot(*id)) else {
                        continue;
                    };
                    let place = Placement {
                        folder: Some(folder.id),
                        index: m,
                        len: members.len(),
                    };
                    let rect = snapshot_row(ui, info, n, snapshot, place, state, actions);
                    lines.push((rect, Line::Member(folder.id, m)));
                }
            }
        }
    }

    let Some(carried) = carried else {
        return;
    };
    if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
        egui::DragAndDrop::clear_payload(ui.ctx());
        state.snapshot_drop = None;
        return;
    }
    // A finger just lifted has no position: the last target stands.
    if let Some(pointer) = ui.ctx().pointer_latest_pos() {
        state.snapshot_drop = drop_at(&lines, top_len, pointer);
        if let Some(target) = state.snapshot_drop {
            paint_drop(ui, &lines, target);
        }
    }
    drag::ghost(ui.ctx(), &carried.name, false, None);
    if ui.input(|i| i.pointer.any_released()) {
        egui::DragAndDrop::clear_payload(ui.ctx());
        if let Some(target) = state.snapshot_drop.take() {
            if let Some(action) = drop_action(info, &carried, target) {
                actions.push(action);
            }
        }
    }
}

/// Where letting go at `pointer` puts a snapshot: on a folder's own line,
/// at its end; elsewhere, in the gap the pointer is in.
fn drop_at(lines: &[(Rect, Line)], top_len: usize, pointer: egui::Pos2) -> Option<SnapshotDrop> {
    let (first, _) = lines.first()?;
    let (last, _) = lines.last()?;
    if pointer.y < first.top() - ROW || pointer.y > last.bottom() + ROW {
        return None;
    }
    let onto = lines.iter().find_map(|(rect, line)| match line {
        Line::Folder(folder, members, _)
            if rect.shrink2(egui::vec2(0.0, 8.0)).contains(pointer) =>
        {
            Some(SnapshotDrop {
                folder: Some(*folder),
                gap: *members,
            })
        }
        _ => None,
    });
    if onto.is_some() {
        return onto;
    }
    let gap = drag::gap_for(lines.iter().map(|(r, _)| r.center().y), pointer.y);
    Some(match lines.get(gap).map(|(_, line)| line) {
        Some(Line::Top(index)) | Some(Line::Folder(_, _, index)) => SnapshotDrop {
            folder: None,
            gap: *index,
        },
        Some(Line::Member(folder, m)) => SnapshotDrop {
            folder: Some(*folder),
            gap: *m,
        },
        None => SnapshotDrop {
            folder: None,
            gap: top_len,
        },
    })
}

/// A bar where the snapshot would land, or a ring round the folder it
/// would go into.
fn paint_drop(ui: &Ui, lines: &[(Rect, Line)], target: SnapshotDrop) {
    let folder_line = lines.iter().find(|(_, line)| {
        matches!(line, Line::Folder(id, members, _)
            if Some(*id) == target.folder && *members == target.gap)
    });
    if let Some((rect, _)) = folder_line {
        ui.painter().rect_stroke(
            *rect,
            theme::RADIUS_ROW,
            Stroke::new(2.0, theme::INK),
            egui::StrokeKind::Inside,
        );
        return;
    }
    let before = lines.iter().find(|(_, line)| match (line, target.folder) {
        (Line::Top(index) | Line::Folder(_, _, index), None) => *index == target.gap,
        (Line::Member(folder, m), Some(f)) => *folder == f && *m == target.gap,
        _ => false,
    });
    let y = match before {
        Some((rect, _)) => rect.top() - ROW_GAP / 2.0,
        None => match lines.last() {
            Some((rect, _)) => rect.bottom() + ROW_GAP / 2.0,
            None => return,
        },
    };
    let x = lines
        .first()
        .map_or(ui.max_rect().x_range(), |(r, _)| r.x_range());
    drag::paint_bar(ui, egui::pos2(x.min, y), egui::pos2(x.max, y), false);
}

/// The move letting go of a snapshot at `target` makes, if it moves.
fn drop_action(
    info: &ShowInfo<'_>,
    carried: &CarriedSnapshot,
    target: SnapshotDrop,
) -> Option<Action> {
    let from = info
        .items
        .iter()
        .enumerate()
        .find_map(|(index, item)| match item {
            SnapshotItem::Snapshot(id) if *id == carried.id => Some((None, index)),
            SnapshotItem::Folder(folder, members) => members
                .iter()
                .position(|id| *id == carried.id)
                .map(|m| (Some(*folder), m)),
            _ => None,
        })?;
    let same = from.0 == target.folder;
    let to = drag::landing(same.then_some(from.1), target.gap)?;
    Some(Action::MoveSnapshot(carried.id, target.folder, to))
}

/// A folder's own line: open or closed, its name and how many snapshots it
/// has, and its menu.
fn folder_row(
    ui: &mut Ui,
    folder: &SnapshotFolder,
    count: usize,
    place: Placement,
    state: &mut UiState,
    actions: &mut Vec<Action>,
) -> Rect {
    let renaming = matches!(&state.renaming_folder, Some((id, _)) if *id == folder.id);
    if renaming {
        let mut finished = false;
        let mut rect = Rect::NOTHING;
        if let Some((_, text)) = state.renaming_folder.as_mut() {
            let edit = ui.add(kit::text_field(text, "Folder name").desired_width(f32::INFINITY));
            if !edit.has_focus() && !edit.lost_focus() {
                edit.request_focus();
            }
            finished = edit.lost_focus();
            rect = edit.rect;
        }
        if finished {
            if let Some((id, text)) = state.renaming_folder.take() {
                let cancelled = ui.input(|i| i.key_pressed(egui::Key::Escape));
                let text = text.trim().to_string();
                if !cancelled && !text.is_empty() {
                    actions.push(Action::RenameSnapshotFolder(id, text));
                }
            }
        }
        return rect;
    }
    let row = ui
        .scope_builder(
            egui::UiBuilder::new()
                .id_salt(("snapshot-folder", folder.id))
                .sense(Sense::click()),
            |ui| {
                let response = ui.response();
                kit::row_frame(false, true).show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.set_height(ROW);
                        ui.spacing_mut().item_spacing.x = 4.0;
                        let (icon, what) = if folder.collapsed {
                            (Icon::Right, "Open the folder")
                        } else {
                            (Icon::Chevron, "Close the folder")
                        };
                        if kit::icon_button(ui, icon, what).clicked() {
                            actions.push(Action::SetSnapshotFolderCollapsed(
                                folder.id,
                                !folder.collapsed,
                            ));
                        }
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            let more = kit::icon_button(ui, Icon::More, "Folder actions");
                            kit::menu(&more, |ui| {
                                folder_menu(ui, folder, count, place, state, actions)
                            });
                            ui.label(kit::hint(match count {
                                0 => "empty".to_string(),
                                1 => "1 snapshot".to_string(),
                                n => format!("{n} snapshots"),
                            }));
                            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                                ui.add(
                                    Label::new(kit::strong(&folder.name))
                                        .truncate()
                                        .selectable(false),
                                );
                            });
                        });
                    });
                });
                response
            },
        )
        .inner;
    row.widget_info(|| {
        egui::WidgetInfo::labeled(
            egui::Role::ListItem,
            true,
            format!(
                "Folder {}, {}",
                folder.name,
                if folder.collapsed { "closed" } else { "open" }
            ),
        )
    });
    if row.clicked() {
        actions.push(Action::SetSnapshotFolderCollapsed(
            folder.id,
            !folder.collapsed,
        ));
    }
    let rect = row.rect;
    row.on_hover_text("Press to open or close · drop a snapshot here to put it in")
        .context_menu(|ui| folder_menu(ui, folder, count, place, state, actions));
    rect
}

fn folder_menu(
    ui: &mut Ui,
    folder: &SnapshotFolder,
    count: usize,
    place: Placement,
    state: &mut UiState,
    actions: &mut Vec<Action>,
) {
    if ui.button("Rename").clicked() {
        state.renaming_folder = Some((folder.id, folder.name.clone()));
        ui.close();
    }
    let open = if folder.collapsed { "Open" } else { "Close" };
    if ui.button(open).clicked() {
        actions.push(Action::SetSnapshotFolderCollapsed(
            folder.id,
            !folder.collapsed,
        ));
        ui.close();
    }
    // An empty folder is shown at the end, whatever its place.
    let movable = count > 0;
    if ui
        .add_enabled(movable && place.index > 0, Button::new("Move up"))
        .clicked()
    {
        actions.push(Action::MoveSnapshotFolder(folder.id, place.index - 1));
        ui.close();
    }
    if ui
        .add_enabled(
            movable && place.index + 1 < place.len,
            Button::new("Move down"),
        )
        .clicked()
    {
        actions.push(Action::MoveSnapshotFolder(folder.id, place.index + 1));
        ui.close();
    }
    ui.separator();
    if ui
        .button("Remove folder")
        .on_hover_text("Its snapshots stay, out of folders")
        .clicked()
    {
        actions.push(Action::RemoveSnapshotFolder(folder.id));
        ui.close();
    }
}

/// A snapshot's line. Returns where it was drawn.
fn snapshot_row(
    ui: &mut Ui,
    info: &ShowInfo<'_>,
    index: usize,
    snapshot: &Snapshot,
    place: Placement,
    state: &mut UiState,
    actions: &mut Vec<Action>,
) -> Rect {
    let indent = if place.folder.is_some() { 20.0 } else { 0.0 };
    let renaming = matches!(&state.renaming_snapshot, Some((id, _)) if *id == snapshot.id);
    if renaming {
        let mut finished = false;
        let mut rect = Rect::NOTHING;
        if let Some((_, text)) = state.renaming_snapshot.as_mut() {
            let edit = ui
                .horizontal(|ui| {
                    ui.add_space(indent);
                    ui.add(kit::text_field(text, "Name").desired_width(f32::INFINITY))
                })
                .inner;
            if !edit.has_focus() && !edit.lost_focus() {
                edit.request_focus();
            }
            finished = edit.lost_focus();
            rect = edit.rect;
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
        return rect;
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
    let filtered = !snapshot.filter.is_empty();
    // The row senses clicks and drags as the background of its own
    // contents, so the menu button on it stays on top and keeps its own.
    let row = ui
        .horizontal(|ui| {
            ui.add_space(indent);
            ui.scope_builder(
                egui::UiBuilder::new()
                    .id_salt(("snapshot", snapshot.id))
                    .sense(Sense::click_and_drag()),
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
                                kit::menu(&more, |ui| {
                                    snapshot_menu(ui, info, snapshot, place, state, actions)
                                });
                                if filtered {
                                    let mark = ui
                                        .add(
                                            Label::new(kit::hint("Filtered"))
                                                .selectable(false)
                                                .sense(Sense::click()),
                                        )
                                        .on_hover_text(filter_summary(&snapshot.filter));
                                    if mark.clicked() {
                                        state.snapshot_filter =
                                            Some(FilterTarget::Snapshot(snapshot.id));
                                    }
                                }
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
            .inner
        })
        .inner;
    row.widget_info(|| {
        egui::WidgetInfo::selected(
            egui::Role::ListItem,
            true,
            selected,
            format!("Snapshot {}", snapshot.name),
        )
    });
    drag::pick_up(
        &row,
        CarriedSnapshot {
            id: snapshot.id,
            name: snapshot.name.clone(),
        },
    );
    if row.dragged() {
        drag::paint_lifted(ui, row.rect, f32::from(theme::RADIUS_ROW));
    }
    if row.clicked() {
        state.selected_snapshot = Some(snapshot.id);
    }
    if row.double_clicked() {
        actions.push(Action::RecallSnapshot(snapshot.id));
    }
    let rect = row.rect;
    row.on_hover_text("Press to select, twice to recall · drag to move")
        .context_menu(|ui| snapshot_menu(ui, info, snapshot, place, state, actions));
    rect
}

/// What a filter leaves alone, in a sentence.
pub fn filter_summary(filter: &SnapshotFilter) -> String {
    let mut parts: Vec<String> = filter
        .skip
        .iter()
        .map(|p| p.label().to_lowercase())
        .collect();
    match filter.skip_chains.len() {
        0 => {}
        1 => parts.push("1 chain".into()),
        n => parts.push(format!("{n} chains")),
    }
    match filter.skip_plugins.len() {
        0 => {}
        1 => parts.push("1 plugin".into()),
        n => parts.push(format!("{n} plugins")),
    }
    if parts.is_empty() {
        "Recalls everything it stores".into()
    } else {
        format!("Leaves alone: {}", parts.join(", "))
    }
}

/// What a recall restores, in the words the heading and its menu use.
pub fn recall_mode_label(mode: RecallMode) -> &'static str {
    match mode {
        RecallMode::Parameters => "Parameters",
        RecallMode::FullState => "Full state",
    }
}

fn snapshot_menu(
    ui: &mut Ui,
    info: &ShowInfo<'_>,
    snapshot: &Snapshot,
    place: Placement,
    state: &mut UiState,
    actions: &mut Vec<Action>,
) {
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
    if ui
        .button("Recall filter…")
        .on_hover_text(filter_summary(&snapshot.filter))
        .clicked()
    {
        state.snapshot_filter = Some(FilterTarget::Snapshot(snapshot.id));
        ui.close();
    }
    ui.separator();
    if ui
        .add_enabled(place.index > 0, Button::new("Move up"))
        .clicked()
    {
        actions.push(Action::MoveSnapshot(
            snapshot.id,
            place.folder,
            place.index - 1,
        ));
        ui.close();
    }
    if ui
        .add_enabled(place.index + 1 < place.len, Button::new("Move down"))
        .clicked()
    {
        actions.push(Action::MoveSnapshot(
            snapshot.id,
            place.folder,
            place.index + 1,
        ));
        ui.close();
    }
    ui.menu_button("Move to folder", |ui| {
        kit::menu_spacing(ui);
        if ui
            .add_enabled(place.folder.is_some(), Button::new("Out of folders"))
            .clicked()
        {
            // Just after the folder it was in.
            let at = info
                .items
                .iter()
                .position(
                    |item| matches!(item, SnapshotItem::Folder(id, _) if Some(*id) == place.folder),
                )
                .map_or(info.items.len(), |i| i + 1);
            actions.push(Action::MoveSnapshot(snapshot.id, None, at));
            ui.close();
        }
        for folder in info.folders {
            if ui
                .add_enabled(place.folder != Some(folder.id), Button::new(&folder.name))
                .clicked()
            {
                actions.push(Action::MoveSnapshot(
                    snapshot.id,
                    Some(folder.id),
                    usize::MAX,
                ));
                ui.close();
            }
        }
        ui.separator();
        if ui.button("New folder").clicked() {
            actions.push(Action::AddSnapshotFolder(Some(snapshot.id)));
            ui.close();
        }
    });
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
    fn a_dropped_snapshot_moves_as_if_it_were_taken_out_first() {
        let snapshot = |id: u64, folder: Option<u64>| Snapshot {
            id: SnapshotId(id),
            name: format!("S{id}"),
            folder: folder.map(SnapshotFolderId),
            ..Default::default()
        };
        let snapshots = vec![snapshot(1, None), snapshot(2, None), snapshot(3, Some(9))];
        let folders = vec![SnapshotFolder {
            id: SnapshotFolderId(9),
            name: "Encore".into(),
            collapsed: false,
        }];
        let items = olh_core::snapshots::snapshot_items(&snapshots, &folders);
        let info = ShowInfo {
            snapshots: &snapshots,
            items: &items,
            folders: &folders,
            options: SnapshotOptions::default(),
            cue_list: None,
            cues: &[],
            next_cue: None,
            last_cue: None,
            last_recalled: None,
            recall_mode: RecallMode::Parameters,
        };
        let carried = |id: u64| CarriedSnapshot {
            id: SnapshotId(id),
            name: String::new(),
        };
        let drop = |folder: Option<u64>, gap| SnapshotDrop {
            folder: folder.map(SnapshotFolderId),
            gap,
        };
        let moved = |action: Option<Action>| match action {
            Some(Action::MoveSnapshot(id, folder, index)) => {
                Some((id.0, folder.map(|f| f.0), index))
            }
            _ => None,
        };
        // Just before or after itself: no move.
        assert_eq!(moved(drop_action(&info, &carried(1), drop(None, 0))), None);
        assert_eq!(moved(drop_action(&info, &carried(1), drop(None, 1))), None);
        // Below the second: second place once it is out.
        assert_eq!(
            moved(drop_action(&info, &carried(1), drop(None, 2))),
            Some((1, None, 1))
        );
        // Onto the folder: at its end.
        assert_eq!(
            moved(drop_action(&info, &carried(1), drop(Some(9), 1))),
            Some((1, Some(9), 1))
        );
        // Out of the folder, to the top.
        assert_eq!(
            moved(drop_action(&info, &carried(3), drop(None, 0))),
            Some((3, None, 0))
        );
        assert_eq!(
            filter_summary(&SnapshotFilter::default()),
            "Recalls everything it stores"
        );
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
