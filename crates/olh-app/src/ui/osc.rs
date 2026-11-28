//! The OSC window: control from a network switched on, its ports, where to
//! send to, the places send-OSC cues send to, and what has arrived.

use std::net::{IpAddr, SocketAddr};

use olh_core::remote::{OscDestination, OscSettings};

use super::kit::{self, Kind, Led, Pill, Tone};
use super::{theme, Action, UiState};

use gpui_kit::{AnyElement, IntoElement};

use crate::ui::act::Frame;

pub struct OscInfo<'a> {
    pub settings: &'a OscSettings,
    /// The port being listened on, or why none is.
    pub status: Result<Option<u16>, String>,
    /// This computer's addresses.
    pub addresses: &'a [IpAddr],
    /// Controllers that have sent something.
    pub clients: Vec<IpAddr>,
    /// The last messages: seconds ago, from where, what.
    pub log: Vec<(f64, SocketAddr, String)>,
}

/// The OSC window, when open.
pub fn osc_window(
    info: &OscInfo<'_>,
    state: &mut UiState,
    f: &mut Frame,
) -> Option<(usize, AnyElement)> {
    let _ = (info, state, f);
    None
}
