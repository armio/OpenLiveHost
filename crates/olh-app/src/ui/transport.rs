//! The Tempo and transport window: the time signature, following a MIDI
//! beat clock, and how tap tempo averages.

use std::collections::BTreeMap;

use olh_core::transport::{MidiClockSettings, TapSettings, TimeSignature};

use super::kit::{self, Led, Pill, Tone};
use super::{theme, Action, UiState};

use gpui_kit::{AnyElement, IntoElement};

use crate::ui::act::Frame;

pub struct TransportInfo<'a> {
    pub clock: &'a MidiClockSettings,
    /// A clock is arriving from the source now.
    pub arriving: bool,
    pub tap: TapSettings,
    pub time_signature: TimeSignature,
    pub playing: bool,
    pub position: String,
    pub tempo: f64,
    /// The MIDI inputs there are.
    pub inputs: &'a [String],
    /// The names of their own MIDI devices have been given.
    pub labels: &'a BTreeMap<String, String>,
}

/// The denominators a time signature may have.
pub const DENOMINATORS: [u16; 6] = [1, 2, 4, 8, 16, 32];

/// Time signatures offered first.
pub const COMMON_SIGNATURES: [(u16, u16); 8] = [
    (4, 4),
    (3, 4),
    (2, 4),
    (6, 8),
    (5, 4),
    (7, 8),
    (12, 8),
    (9, 8),
];

/// Following a MIDI clock, as both the Tempo and transport window and the
/// position in the top bar show it.
pub struct ClockInfo<'a> {
    pub clock: &'a MidiClockSettings,
    /// A clock is arriving from the source now.
    pub arriving: bool,
    pub tempo: f64,
    /// The MIDI inputs there are.
    pub inputs: &'a [String],
    /// The names of their own MIDI devices have been given.
    pub labels: &'a BTreeMap<String, String>,
}

/// The transport window, when open.
pub fn transport_window(
    info: &TransportInfo<'_>,
    state: &mut UiState,
    f: &mut Frame,
) -> Option<(usize, AnyElement)> {
    let _ = (info, state, f);
    None
}
