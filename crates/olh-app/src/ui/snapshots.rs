//! The show column: the cue list with its GO button, and the snapshots the
//! cues recall.

use olh_core::session::{CueId, RecallMode, Snapshot, SnapshotFolderId, SnapshotId};
use olh_core::{
    ControlTarget, NewPluginFilter, SnapshotFilter, SnapshotFolder, SnapshotItem, SnapshotOptions,
    UnknownPlugins,
};

use super::kit::{self, Glyph, Kind, Led, Pill};
use super::snapshot_filter::FilterTarget;
use super::{drag, theme, Action, UiState};

use gpui_kit::{AnyElement, IntoElement};

use crate::ui::act::Frame;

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

/// The show panel: the cue list and the snapshots.
pub fn show_panel(info: &ShowInfo<'_>, state: &mut UiState, f: &mut Frame) -> AnyElement {
    let _ = (info, state, f);
    crate::ui::kit::hint("Show (being ported to GPUI)").into_any_element()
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
