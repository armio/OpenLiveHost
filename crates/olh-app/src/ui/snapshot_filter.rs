//! A snapshot's recall filter: what a recall puts back and what it leaves
//! alone, part by part, chain by chain and plugin by plugin. The same
//! window sets the filter new snapshots start with.

use olh_core::session::{ChainId, RecallMode, SlotId, Snapshot, SnapshotId};
use olh_core::{SnapshotFilter, SnapshotPart};

use super::kit::{self, Pill};
use super::{theme, Action, UiState};

use gpui_kit::{AnyElement, IntoElement};

use crate::ui::act::Frame;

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

/// The recall filter window, when open.
pub fn filter_window(
    info: &FilterInfo<'_>,
    state: &mut UiState,
    f: &mut Frame,
) -> Option<(usize, AnyElement)> {
    let _ = (info, state, f);
    None
}
