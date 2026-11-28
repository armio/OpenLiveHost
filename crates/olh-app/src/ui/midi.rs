//! The MIDI routing window: which MIDI reaches which plugin, and what is
//! let through and changed on the way.
//!
//! Routes are listed on the left, each with a light that flickers when MIDI
//! gets through; the one chosen is edited on the right. Every change is
//! applied as it is made.

use olh_core::midi_route::{
    note_name, parse_note, Channels, Controllers, MessageKind, MidiDest, MidiRoute, MidiSource,
    ValueRange, MAX_TRANSPOSE,
};
use olh_core::session::MidiRouteId;
use olh_core::{ControlTarget, SlotId};

use super::kit::{self, Glyph, Kind, Led, Pill, Tone};
use super::{theme, windows, Action, SlotView, UiState};

use gpui_kit::{AnyElement, IntoElement};

use crate::ui::act::Frame;

/// What the window needs to know about a route.
pub struct RouteView {
    pub route: MidiRoute,
    /// Where it takes MIDI from: an input, every input, or a plugin's name.
    pub from: String,
    /// Where it sends MIDI: the plugin's name or the output's, and the
    /// plugin's chain or *MIDI output*.
    pub to: String,
    pub place: String,
    /// Why it cannot play now, if it cannot: its plugin is not loaded, or
    /// its output is not connected.
    pub resting: Option<String>,
    /// Its plugin, or that plugin's chain, is MIDI muted.
    pub muted: bool,
    /// MIDI got through a moment ago.
    pub active: bool,
}

/// A plugin a route can play.
pub struct MidiTarget {
    pub slot: SlotId,
    pub plugin: String,
    pub chain: String,
}

/// The end of a key zone being learned from the next key played.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyEnd {
    Lowest,
    Highest,
}

/// Everything the window shows.
pub struct MidiInfo<'a> {
    pub routes: &'a [RouteView],
    pub targets: &'a [MidiTarget],
    /// The MIDI inputs connected now.
    pub ports: &'a [String],
    /// The MIDI outputs connected now.
    pub outputs: &'a [String],
    /// Plugins that send MIDI out, which a route can take MIDI from.
    pub sources: &'a [MidiTarget],
    /// Names given to MIDI devices, by port name.
    pub labels: &'a std::collections::BTreeMap<String, String>,
}

/// A MIDI port as the lists show it: its name, and the port's own when it
/// was given another.
pub fn port_text(labels: &std::collections::BTreeMap<String, String>, port: &str) -> String {
    match labels.get(port) {
        Some(label) => format!("{label} · {port}"),
        None => port.to_string(),
    }
}

/// `Keys → Piano`
pub fn route_title(from: &str, to: &str) -> String {
    format!("{from} → {to}")
}

/// What a route holds back and changes, in a few words.
pub fn route_summary(route: &MidiRoute) -> String {
    let mut words = route.filter.describe();
    words.extend(route.transform.describe());
    if words.is_empty() {
        "Everything, unchanged".to_string()
    } else {
        let mut text = words.join(" · ");
        if let Some(first) = text.get(..1) {
            let upper = first.to_uppercase();
            text.replace_range(..1, &upper);
        }
        text
    }
}

/// `+12`, `−12`, `0`: a transposition in semitones.
pub fn transpose_text(semitones: i32) -> String {
    match semitones {
        0 => "0".to_string(),
        n if n > 0 => format!("+{n}"),
        n => format!("−{}", -n),
    }
}

fn parse_number(text: &str) -> Option<i32> {
    text.replace('−', "-").replace('+', "").trim().parse().ok()
}

const LIST_WIDTH: f32 = 280.0;

/// Width of the words before a control in the editor, so the controls of
/// a section line up.
const LABEL_WIDTH: f32 = 128.0;

/// A key zone or a range with `end` just changed: the other end follows,
/// so the lowest is never above the highest.
fn ordered(low: i32, high: i32, end: KeyEnd) -> ValueRange {
    let (low, high) = match end {
        KeyEnd::Lowest => (low, high.max(low)),
        KeyEnd::Highest => (low.min(high), high),
    };
    ValueRange::new(low as u8, high as u8)
}

/// The MIDI routing window, when open.
pub fn midi_routing_window(
    info: &MidiInfo<'_>,
    state: &mut UiState,
    f: &mut Frame,
) -> Option<(usize, AnyElement)> {
    let _ = (info, state, f);
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use olh_core::midi_route::MidiFilter;

    fn route() -> MidiRoute {
        MidiRoute::new(
            MidiRouteId(1),
            MidiSource::Port {
                name: "Keys".into(),
            },
            MidiDest::Plugin { slot: SlotId(2) },
        )
    }

    #[test]
    fn routes_are_named_and_summed_up_in_words() {
        let mut r = route();
        assert_eq!(route_title(r.from.label(), "Piano"), "Keys → Piano");
        assert_eq!(route_summary(&r), "Everything, unchanged");
        r.filter = MidiFilter {
            notes: ValueRange::new(0, 59),
            ..MidiFilter::default()
        };
        r.transform.transpose = -12;
        assert_eq!(route_summary(&r), "Keys C-2–B2 · transposed −12");
        r.from = MidiSource::AllInputs;
        assert_eq!(route_title(r.from.label(), "Pad"), "All MIDI inputs → Pad");
    }

    #[test]
    fn transpositions_read_with_their_sign() {
        assert_eq!(transpose_text(0), "0");
        assert_eq!(transpose_text(12), "+12");
        assert_eq!(transpose_text(-7), "−7");
        assert_eq!(parse_number("−7"), Some(-7));
        assert_eq!(parse_number("+12"), Some(12));
        assert_eq!(parse_number("x"), None);
    }

    #[test]
    fn the_ends_of_a_range_never_cross() {
        // Raising the lowest above the highest takes the highest with it.
        assert_eq!(ordered(70, 60, KeyEnd::Lowest), ValueRange::new(70, 70));
        // Lowering the highest below the lowest takes the lowest with it.
        assert_eq!(ordered(70, 60, KeyEnd::Highest), ValueRange::new(60, 60));
        assert_eq!(ordered(10, 20, KeyEnd::Lowest), ValueRange::new(10, 20));
    }
}
