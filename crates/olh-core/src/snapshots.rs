//! What a global snapshot recalls, and how snapshots are kept in order.
//!
//! A snapshot stores everything it can; its [`SnapshotFilter`] says what of
//! that a recall puts back. Snapshots form one list, which folders divide
//! into groups: a folder's snapshots always sit together in the list, so
//! recalling the next snapshot walks the list as it is shown.

use serde::{Deserialize, Serialize};

use crate::session::{ChainId, SlotId, Snapshot, SnapshotFolderId, SnapshotId};

/// A part of the show a snapshot puts back when it is recalled, unless its
/// filter leaves it out.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum SnapshotPart {
    /// Bypass of chains and plugins, and chain mutes.
    Processing,
    /// The settings of plugins.
    PluginSettings,
    /// A plugin's complete state, when snapshots recall full state. Left
    /// out, plugins get their parameters only, which never interrupts audio
    /// and can fade.
    PluginState,
    /// Input and output gains of chains.
    Gains,
    /// The audio patch: inputs, outputs, chains feeding chains, sidechains.
    AudioRouting,
    /// MIDI routes, with their filters and modifiers, on or off.
    MidiRouting,
    /// MIDI mute of chains and plugins.
    MidiMute,
    /// The names of chains.
    ChainNames,
    /// The order of chains, and of the plugins in each.
    Order,
    /// The tempo.
    Tempo,
    /// Which controller map the controls follow.
    ControllerMap,
}

impl SnapshotPart {
    pub const ALL: [SnapshotPart; 11] = [
        SnapshotPart::Processing,
        SnapshotPart::PluginSettings,
        SnapshotPart::PluginState,
        SnapshotPart::Gains,
        SnapshotPart::AudioRouting,
        SnapshotPart::MidiRouting,
        SnapshotPart::MidiMute,
        SnapshotPart::ChainNames,
        SnapshotPart::Order,
        SnapshotPart::Tempo,
        SnapshotPart::ControllerMap,
    ];

    /// Its name, as the filter lists it.
    pub fn label(self) -> &'static str {
        match self {
            SnapshotPart::Processing => "Bypass and mute",
            SnapshotPart::PluginSettings => "Plugin settings",
            SnapshotPart::PluginState => "Plugin full state",
            SnapshotPart::Gains => "Gains",
            SnapshotPart::AudioRouting => "Audio routing",
            SnapshotPart::MidiRouting => "MIDI routes",
            SnapshotPart::MidiMute => "MIDI mute",
            SnapshotPart::ChainNames => "Chain names",
            SnapshotPart::Order => "Order of chains and plugins",
            SnapshotPart::Tempo => "Tempo",
            SnapshotPart::ControllerMap => "Controller map",
        }
    }

    /// What it covers, in a sentence.
    pub fn explanation(self) -> &'static str {
        match self {
            SnapshotPart::Processing => "Bypass of chains and plugins, and chain mutes.",
            SnapshotPart::PluginSettings => "Every plugin's settings.",
            SnapshotPart::PluginState => {
                "When snapshots recall full state: a plugin's complete state (samples, \
                 impulse responses, presets). Leave it out to set parameters only, which \
                 never interrupts audio and can fade."
            }
            SnapshotPart::Gains => "Input and output gain of every chain.",
            SnapshotPart::AudioRouting => "Inputs, outputs, chains feeding chains, and sidechains.",
            SnapshotPart::MidiRouting => {
                "MIDI routes on or off, with their filters, zones and modifiers."
            }
            SnapshotPart::MidiMute => "MIDI mute of chains and plugins.",
            SnapshotPart::ChainNames => "What each chain is called.",
            SnapshotPart::Order => "Where each chain is in the list, and each plugin in its chain.",
            SnapshotPart::Tempo => "The tempo plugins are given.",
            SnapshotPart::ControllerMap => "Which controller map the hardware controls follow.",
        }
    }
}

/// What a snapshot leaves alone when it is recalled. Empty: it recalls
/// everything it stores.
///
/// Leaving a chain out keeps its own settings (gains, mutes, bypass, name,
/// MIDI mute, the order of its plugins and the routing into and out of it);
/// its plugins are left out one by one.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Default)]
pub struct SnapshotFilter {
    /// Parts of the show not recalled.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skip: Vec<SnapshotPart>,
    /// Chains whose settings are not recalled.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skip_chains: Vec<ChainId>,
    /// Plugins not recalled.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skip_plugins: Vec<SlotId>,
}

impl SnapshotFilter {
    pub fn is_empty(&self) -> bool {
        self.skip.is_empty() && self.skip_chains.is_empty() && self.skip_plugins.is_empty()
    }

    /// Does a recall put this part back?
    pub fn recalls(&self, part: SnapshotPart) -> bool {
        !self.skip.contains(&part)
    }

    pub fn recalls_chain(&self, chain: ChainId) -> bool {
        !self.skip_chains.contains(&chain)
    }

    pub fn recalls_plugin(&self, slot: SlotId) -> bool {
        !self.skip_plugins.contains(&slot)
    }

    pub fn set_part(&mut self, part: SnapshotPart, recalled: bool) {
        set(&mut self.skip, part, !recalled);
    }

    pub fn set_chain(&mut self, chain: ChainId, recalled: bool) {
        set(&mut self.skip_chains, chain, !recalled);
    }

    pub fn set_plugin(&mut self, slot: SlotId, recalled: bool) {
        set(&mut self.skip_plugins, slot, !recalled);
    }

    /// Forget chains and plugins that no longer exist.
    pub fn retain(&mut self, chain: impl Fn(ChainId) -> bool, slot: impl Fn(SlotId) -> bool) {
        self.skip_chains.retain(|&c| chain(c));
        self.skip_plugins.retain(|&s| slot(s));
    }
}

/// Add or remove `item`, keeping the list sorted and without repeats.
fn set<T: Ord + Copy>(list: &mut Vec<T>, item: T, present: bool) {
    match (list.binary_search(&item), present) {
        (Err(at), true) => list.insert(at, item),
        (Ok(at), false) => {
            list.remove(at);
        }
        _ => {}
    }
}

/// A folder of snapshots in the list.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct SnapshotFolder {
    pub id: SnapshotFolderId,
    pub name: String,
    /// Shown closed in the list.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub collapsed: bool,
}

/// What a recall does to plugins the snapshot does not know, because they
/// were added after it was taken.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum UnknownPlugins {
    /// Leave them as they are.
    #[default]
    Leave,
    /// Bypass them, so the signal goes the way it did when the snapshot was
    /// taken.
    Bypass,
}

/// How a plugin added to the show is filtered in the snapshots there are
/// already.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum NewPluginFilter {
    /// Recalled by every snapshot.
    #[default]
    Recalled,
    /// Left out of every snapshot.
    Filtered,
    /// Left out of the snapshots that leave its chain out.
    SameAsChain,
}

/// How snapshots treat plugins added after they were taken.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct SnapshotOptions {
    #[serde(default)]
    pub unknown_plugins: UnknownPlugins,
    #[serde(default)]
    pub new_plugins: NewPluginFilter,
}

impl SnapshotOptions {
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

/// A line of the snapshot list: a snapshot outside folders, or a folder
/// with its snapshots.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SnapshotItem {
    Snapshot(SnapshotId),
    Folder(SnapshotFolderId, Vec<SnapshotId>),
}

/// The list as it is shown: snapshots in their order, each folder where its
/// first snapshot is, and empty folders at the end.
pub fn snapshot_items(snapshots: &[Snapshot], folders: &[SnapshotFolder]) -> Vec<SnapshotItem> {
    let mut items: Vec<SnapshotItem> = Vec::new();
    for snapshot in snapshots {
        match snapshot
            .folder
            .filter(|f| folders.iter().any(|x| x.id == *f))
        {
            None => items.push(SnapshotItem::Snapshot(snapshot.id)),
            Some(folder) => {
                let existing = items.iter_mut().find_map(|item| match item {
                    SnapshotItem::Folder(id, members) if *id == folder => Some(members),
                    _ => None,
                });
                match existing {
                    Some(members) => members.push(snapshot.id),
                    None => items.push(SnapshotItem::Folder(folder, vec![snapshot.id])),
                }
            }
        }
    }
    for folder in folders {
        if !items
            .iter()
            .any(|item| matches!(item, SnapshotItem::Folder(id, _) if *id == folder.id))
        {
            items.push(SnapshotItem::Folder(folder.id, Vec::new()));
        }
    }
    items
}

/// Put every folder's snapshots together, where its first one is, keeping
/// their order; a snapshot in a folder that does not exist leaves it.
pub fn group_snapshots(snapshots: &mut [Snapshot], folders: &[SnapshotFolder]) {
    for snapshot in snapshots.iter_mut() {
        if snapshot
            .folder
            .is_some_and(|f| !folders.iter().any(|x| x.id == f))
        {
            snapshot.folder = None;
        }
    }
    let order: Vec<SnapshotId> = snapshot_items(snapshots, folders)
        .into_iter()
        .flat_map(|item| match item {
            SnapshotItem::Snapshot(id) => vec![id],
            SnapshotItem::Folder(_, members) => members,
        })
        .collect();
    snapshots.sort_by_key(|s| order.iter().position(|id| *id == s.id));
}

/// Where in the list a snapshot (or a folder's run of snapshots) goes when
/// it is put at `index` among the lines of `folder`, or of the list itself
/// when `folder` is `None`: the position in `snapshots` to insert at.
///
/// `snapshots` is the list without what is being moved.
pub fn insertion_index(
    snapshots: &[Snapshot],
    folders: &[SnapshotFolder],
    folder: Option<SnapshotFolderId>,
    index: usize,
) -> usize {
    let position = |id: SnapshotId| snapshots.iter().position(|s| s.id == id);
    let end = snapshots.len();
    let items = snapshot_items(snapshots, folders);
    match folder {
        Some(folder) => {
            let members = items
                .iter()
                .find_map(|item| match item {
                    SnapshotItem::Folder(id, members) if *id == folder => Some(members.clone()),
                    _ => None,
                })
                .unwrap_or_default();
            match members.get(index) {
                Some(&before) => position(before).unwrap_or(end),
                // After its last snapshot, or at the end of the list for an
                // empty folder (which is shown there).
                None => members
                    .last()
                    .and_then(|&last| position(last))
                    .map_or(end, |at| at + 1),
            }
        }
        None => {
            let first = items.get(index).and_then(|item| match item {
                SnapshotItem::Snapshot(id) => Some(*id),
                SnapshotItem::Folder(_, members) => members.first().copied(),
            });
            first.and_then(position).unwrap_or(end)
        }
    }
}

/// Keep the items whose ids are in `known` at the positions they are not
/// taking, in the order of `stored`; everything else stays where it is.
///
/// Used to put chains and plugins back in a snapshot's order: those the
/// snapshot does not know, or is told to leave alone, keep their places.
///
/// Whatever the lists hold (an item twice in either, from a damaged file),
/// every item of `current` is in the result as often as it was: nothing is
/// lost or doubled, so a chain never disappears from the show.
pub fn restore_order<T: Copy + PartialEq>(
    current: &[T],
    stored: &[T],
    movable: impl Fn(T) -> bool,
) -> Vec<T> {
    // The items that move, each once, in the stored order.
    let mut moving: Vec<T> = Vec::new();
    for &item in stored {
        if current.contains(&item) && movable(item) && !moving.contains(&item) {
            moving.push(item);
        }
    }
    // They take the places where they first are now; a repeat of an item
    // keeps its place.
    let mut placed: Vec<T> = Vec::new();
    let mut next = moving.iter();
    current
        .iter()
        .map(|&item| {
            if moving.contains(&item) && !placed.contains(&item) {
                placed.push(item);
                // As many first places as items moving: one each.
                next.next().copied().unwrap_or(item)
            } else {
                item
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn order_is_restored_whatever_the_lists_hold() {
        let all = |_: u32| true;
        assert_eq!(restore_order(&[1, 2, 3], &[3, 1, 2], all), [3, 1, 2]);
        // A stored item twice: still each once.
        assert_eq!(restore_order(&[1, 2], &[2, 2, 1], all), [2, 1]);
        // A current item twice (a damaged file): no panic, nothing lost.
        let mut got = restore_order(&[1, 1, 2], &[2, 1], all);
        assert_eq!(got.len(), 3);
        got.sort();
        assert_eq!(got, [1, 1, 2]);
        // Items kept out stay where they are.
        assert_eq!(restore_order(&[1, 2, 3], &[3, 2, 1], |i| i != 2), [3, 2, 1]);
        assert_eq!(restore_order(&[1, 2, 3], &[2, 1], |i| i != 3), [2, 1, 3]);
    }

    fn snapshot(id: u64, folder: Option<u64>) -> Snapshot {
        Snapshot {
            id: SnapshotId(id),
            name: format!("S{id}"),
            folder: folder.map(SnapshotFolderId),
            ..Default::default()
        }
    }

    fn folder(id: u64) -> SnapshotFolder {
        SnapshotFolder {
            id: SnapshotFolderId(id),
            name: format!("F{id}"),
            collapsed: false,
        }
    }

    fn ids(snapshots: &[Snapshot]) -> Vec<u64> {
        snapshots.iter().map(|s| s.id.0).collect()
    }

    #[test]
    fn a_filter_is_a_sorted_set_of_what_is_left_out() {
        let mut filter = SnapshotFilter::default();
        assert!(filter.is_empty() && filter.recalls(SnapshotPart::Tempo));
        filter.set_part(SnapshotPart::Tempo, false);
        filter.set_part(SnapshotPart::Gains, false);
        filter.set_part(SnapshotPart::Tempo, false);
        assert_eq!(filter.skip, vec![SnapshotPart::Gains, SnapshotPart::Tempo]);
        assert!(!filter.recalls(SnapshotPart::Tempo));
        filter.set_part(SnapshotPart::Tempo, true);
        assert_eq!(filter.skip, vec![SnapshotPart::Gains]);
        filter.set_plugin(SlotId(9), false);
        filter.set_plugin(SlotId(3), false);
        assert_eq!(filter.skip_plugins, vec![SlotId(3), SlotId(9)]);
        filter.retain(|_| true, |s| s != SlotId(9));
        assert_eq!(filter.skip_plugins, vec![SlotId(3)]);
        // Stored as what is left out, in words.
        let json = serde_json::to_string(&filter).unwrap();
        assert_eq!(json, r#"{"skip":["gains"],"skip_plugins":[3]}"#);
    }

    #[test]
    fn folders_show_where_their_first_snapshot_is() {
        let snapshots = vec![
            snapshot(1, None),
            snapshot(2, Some(10)),
            snapshot(3, Some(10)),
            snapshot(4, None),
        ];
        let folders = vec![folder(10), folder(11)];
        assert_eq!(
            snapshot_items(&snapshots, &folders),
            vec![
                SnapshotItem::Snapshot(SnapshotId(1)),
                SnapshotItem::Folder(SnapshotFolderId(10), vec![SnapshotId(2), SnapshotId(3)]),
                SnapshotItem::Snapshot(SnapshotId(4)),
                SnapshotItem::Folder(SnapshotFolderId(11), vec![]),
            ]
        );
    }

    #[test]
    fn a_folders_snapshots_are_kept_together() {
        let mut snapshots = vec![
            snapshot(1, Some(10)),
            snapshot(2, None),
            snapshot(3, Some(10)),
            snapshot(4, Some(99)),
        ];
        group_snapshots(&mut snapshots, &[folder(10)]);
        assert_eq!(ids(&snapshots), vec![1, 3, 2, 4]);
        // A folder that does not exist is left.
        assert_eq!(snapshots[3].folder, None);
    }

    #[test]
    fn where_a_moved_snapshot_goes() {
        let snapshots = vec![
            snapshot(1, None),
            snapshot(2, Some(10)),
            snapshot(3, Some(10)),
            snapshot(4, None),
        ];
        let folders = vec![folder(10), folder(11)];
        // Among the lines of the list: before the folder is before its
        // first snapshot.
        assert_eq!(insertion_index(&snapshots, &folders, None, 0), 0);
        assert_eq!(insertion_index(&snapshots, &folders, None, 1), 1);
        assert_eq!(insertion_index(&snapshots, &folders, None, 2), 3);
        assert_eq!(insertion_index(&snapshots, &folders, None, 9), 4);
        // Inside a folder.
        assert_eq!(
            insertion_index(&snapshots, &folders, Some(SnapshotFolderId(10)), 1),
            2
        );
        assert_eq!(
            insertion_index(&snapshots, &folders, Some(SnapshotFolderId(10)), 5),
            3
        );
        // An empty folder is at the end.
        assert_eq!(
            insertion_index(&snapshots, &folders, Some(SnapshotFolderId(11)), 0),
            4
        );
    }

    #[test]
    fn an_order_comes_back_around_what_it_does_not_know() {
        // 9 is new, 2 is kept out: both stay where they are.
        let current = [3, 9, 2, 1];
        let stored = [1, 2, 3];
        assert_eq!(
            restore_order(&current, &stored, |x| x != 2),
            vec![1, 9, 2, 3]
        );
        assert_eq!(restore_order(&current, &stored, |_| true), vec![1, 9, 2, 3]);
        assert_eq!(restore_order(&[1, 2], &[2, 1], |_| true), vec![2, 1]);
        // Gone from the show: nothing to put back.
        assert_eq!(restore_order(&[5, 1], &[1, 7, 5], |_| true), vec![1, 5]);
    }
}
