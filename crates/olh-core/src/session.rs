//! The serializable session ("show file") model.
//!
//! Sessions are stored as pretty-printed JSON so they can be diffed, kept in
//! version control and repaired by hand at 2 a.m. before doors. Opaque plugin
//! state is embedded as base64.

use std::fmt;
use std::path::Path;

use base64::Engine as _;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::cues::CueList;
use crate::midi::MidiMapping;
use crate::midi_route::MidiRoute;
use crate::plugin::PluginDescriptor;
use crate::snapshots::{SnapshotFilter, SnapshotFolder, SnapshotOptions};

/// Current session file format version. 3: cue lists.
pub const SESSION_VERSION: u32 = 3;
/// File extension of session files (without the dot).
pub const SESSION_EXTENSION: &str = "olh";

macro_rules! id_type {
    ($(#[$meta:meta])* $name:ident) => {
        $(#[$meta])*
        #[derive(
            Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug,
            Default,
        )]
        #[serde(transparent)]
        pub struct $name(pub u64);

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, "{}", self.0)
            }
        }
    };
}

id_type!(
    /// Identifies a chain within a session.
    ChainId
);
id_type!(
    /// Identifies a plugin slot within a session.
    SlotId
);
id_type!(
    /// Identifies a snapshot within a session.
    SnapshotId
);
id_type!(
    /// Identifies a cue within a session.
    CueId
);
id_type!(
    /// Identifies a MIDI route within a session.
    MidiRouteId
);
id_type!(
    /// Identifies a cue list within a session.
    CueListId
);
id_type!(
    /// Identifies a folder of snapshots within a session.
    SnapshotFolderId
);
id_type!(
    /// Identifies one of a plugin's own snapshots within a session.
    PluginSnapshotId
);
id_type!(
    /// Identifies a place OSC is sent to, within a session.
    OscDestinationId
);
id_type!(
    /// Identifies a hardware controller within a session.
    ControllerId
);
id_type!(
    /// Identifies a knob, fader or button of a controller.
    ControlId
);
id_type!(
    /// Identifies a controller map within a session.
    ControllerMapId
);

/// Opaque binary data, serialized as base64.
#[derive(Clone, PartialEq, Eq, Default)]
pub struct Blob(pub Vec<u8>);

impl fmt::Debug for Blob {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Blob({} bytes)", self.0.len())
    }
}

impl Serialize for Blob {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&base64::engine::general_purpose::STANDARD.encode(&self.0))
    }
}

impl<'de> Deserialize<'de> for Blob {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        base64::engine::general_purpose::STANDARD
            .decode(text.as_bytes())
            .map(Blob)
            .map_err(serde::de::Error::custom)
    }
}

/// Where a route takes its signal from.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Source {
    /// A hardware input channel (0-based).
    Hardware { channel: u32 },
    /// An output channel of a chain, after its output gain and mute.
    Chain { chain: ChainId, channel: u32 },
}

/// Where a route delivers its signal to.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Dest {
    /// A hardware output channel (0-based).
    Hardware { channel: u32 },
    /// An input channel of a chain.
    Chain { chain: ChainId, channel: u32 },
    /// A channel of a plugin's sidechain (key) input.
    Sidechain { slot: SlotId, channel: u32 },
}

/// One connection in the patch matrix. Multiple routes into the same
/// destination are summed.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
pub struct Route {
    pub from: Source,
    pub to: Dest,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub gain_db: f32,
}

fn is_zero(v: &f32) -> bool {
    *v == 0.0
}

impl Route {
    pub fn new(from: Source, to: Dest) -> Self {
        Self {
            from,
            to,
            gain_db: 0.0,
        }
    }
}

/// A normalized parameter value, serialized as `[id, value]`.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
pub struct ParamValue(pub u32, pub f64);

/// A snapshot of one plugin: its settings, under a name, to recall on that
/// plugin (or one of the same kind) and from cues.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct PluginSnapshot {
    pub id: PluginSnapshotId,
    pub name: String,
    #[serde(default)]
    pub params: Vec<ParamValue>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<Blob>,
}

/// File extension of a plugin's settings saved on their own (without the
/// dot).
pub const PLUGIN_SETTINGS_EXTENSION: &str = "olhplugin";

/// A plugin's settings in a file of their own: to keep, to share, and to
/// load onto a plugin of the same kind, in this session or another.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct PluginSettings {
    /// The plugin they are the settings of.
    pub plugin: PluginDescriptor,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub params: Vec<ParamValue>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<Blob>,
}

impl PluginSettings {
    pub fn to_json(&self) -> Result<String, SessionError> {
        Ok(serde_json::to_string_pretty(self)?)
    }

    pub fn from_json(json: &str) -> Result<Self, SessionError> {
        let mut value: serde_json::Value = serde_json::from_str(json)?;
        keep_numbers_finite(&mut value);
        Ok(serde_json::from_value(value)?)
    }

    pub fn load(path: &Path) -> Result<Self, SessionError> {
        Self::from_json(&std::fs::read_to_string(path)?)
    }

    pub fn save(&self, path: &Path) -> Result<(), SessionError> {
        std::fs::write(path, self.to_json()?)?;
        Ok(())
    }
}

/// A plugin in a chain.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct SlotState {
    pub id: SlotId,
    pub plugin: PluginDescriptor,
    /// A name of its own, shown instead of the plugin's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub bypass: bool,
    /// Processing switched off: taken out of the signal path and stopped,
    /// which saves what it would use; the signal passes on unchanged.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub off: bool,
    /// Its output silenced; it keeps running.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub mute: bool,
    /// Excluded from snapshot recall.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub snapshot_safe: bool,
    /// MIDI routes start no new notes on it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub midi_mute: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<Blob>,
    /// Its own snapshots, in order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub snapshots: Vec<PluginSnapshot>,
    /// The one of them recalled or stored last.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_snapshot: Option<PluginSnapshotId>,
}

/// The colour a chain is known by on screen: one of a few muted hues, kept
/// away from the green that means live and the amber and red that mean
/// trouble, so a colour is never read as a state.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum ChainColor {
    Blue,
    Teal,
    Indigo,
    Violet,
    Pink,
    Sand,
    Sage,
    Slate,
}

impl ChainColor {
    pub const ALL: [ChainColor; 8] = [
        ChainColor::Blue,
        ChainColor::Teal,
        ChainColor::Indigo,
        ChainColor::Violet,
        ChainColor::Pink,
        ChainColor::Sand,
        ChainColor::Sage,
        ChainColor::Slate,
    ];

    /// Its name, as a person reads it.
    pub fn label(self) -> &'static str {
        match self {
            ChainColor::Blue => "Blue",
            ChainColor::Teal => "Teal",
            ChainColor::Indigo => "Indigo",
            ChainColor::Violet => "Violet",
            ChainColor::Pink => "Pink",
            ChainColor::Sand => "Sand",
            ChainColor::Sage => "Sage",
            ChainColor::Slate => "Slate",
        }
    }

    /// Its name as files and commands write it: `blue`.
    pub fn name(self) -> &'static str {
        match self {
            ChainColor::Blue => "blue",
            ChainColor::Teal => "teal",
            ChainColor::Indigo => "indigo",
            ChainColor::Violet => "violet",
            ChainColor::Pink => "pink",
            ChainColor::Sand => "sand",
            ChainColor::Sage => "sage",
            ChainColor::Slate => "slate",
        }
    }

    /// The colour of this name, in any case.
    pub fn from_name(name: &str) -> Option<ChainColor> {
        let name = name.trim();
        ChainColor::ALL
            .into_iter()
            .find(|c| c.name().eq_ignore_ascii_case(name))
    }
}

/// A serial chain of plugins with a gain before them and a gain after.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct ChainState {
    pub id: ChainId,
    pub name: String,
    /// The colour it is known by on screen; none, the neutral strip.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<ChainColor>,
    pub channels: u32,
    /// Channels of its input when fewer than `channels`: 1 for a mono in,
    /// stereo out chain. Absent: as wide in as out.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_channels: Option<u32>,
    /// Where a mono-in chain becomes as wide as its output: this plugin, or
    /// its output if absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stereo_from: Option<SlotId>,
    /// Gain applied before the first plugin.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub input_gain_db: f32,
    /// Gain applied after the last plugin. Sessions from before chains had
    /// two gains call this `gain_db`.
    #[serde(default, alias = "gain_db")]
    pub output_gain_db: f32,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub mute: bool,
    /// Every plugin of the chain bypassed, whatever its own setting.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub bypass: bool,
    /// Excluded from snapshot recall.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub snapshot_safe: bool,
    /// MIDI routes start no new notes on any of its plugins.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub midi_mute: bool,
    #[serde(default)]
    pub slots: Vec<SlotState>,
}

/// What one plugin looked like when a snapshot was taken.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct SlotSnapshot {
    pub slot: SlotId,
    /// The kind of plugin it was (its descriptor's id): settings are only
    /// put back on the same kind. Absent in older snapshots.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plugin: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub bypass: bool,
    /// Absent in snapshots taken before plugins could be switched off or
    /// muted; recalling one of those leaves them alone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub off: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mute: Option<bool>,
    /// Absent in snapshots taken before MIDI mute; recalling one of those
    /// leaves it alone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub midi_mute: Option<bool>,
    #[serde(default)]
    pub params: Vec<ParamValue>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<Blob>,
}

/// What one chain looked like when a snapshot was taken.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct ChainSnapshot {
    pub chain: ChainId,
    /// Absent in snapshots taken before they stored chain names.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Absent in snapshots taken before chains had an input gain; recalling
    /// one of those leaves the input gain alone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_gain_db: Option<f32>,
    #[serde(alias = "gain_db")]
    pub output_gain_db: f32,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub mute: bool,
    /// Absent in snapshots taken before chains could be bypassed; recalling
    /// one of those leaves the chain bypass alone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bypass: Option<bool>,
    /// Absent in snapshots taken before MIDI mute.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub midi_mute: Option<bool>,
    /// Its plugins, in their order.
    #[serde(default)]
    pub slots: Vec<SlotSnapshot>,
}

/// A global snapshot: the recallable state of every chain and plugin, the
/// routing and the tempo. What it stores and what a recall puts back are
/// two things: its filter says what is left alone.
///
/// Parts absent in a snapshot were not stored when it was taken (older
/// versions stored less), and a recall leaves them alone.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct Snapshot {
    pub id: SnapshotId,
    pub name: String,
    /// The folder it is in, in the snapshot list.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder: Option<SnapshotFolderId>,
    /// What a recall leaves alone.
    #[serde(default, skip_serializing_if = "SnapshotFilter::is_empty")]
    pub filter: SnapshotFilter,
    #[serde(default)]
    pub chains: Vec<ChainSnapshot>,
    /// The order of the chains.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chain_order: Option<Vec<ChainId>>,
    /// The audio patch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub routes: Option<Vec<Route>>,
    /// The MIDI routes as they were.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub midi_routes: Option<Vec<MidiRoute>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tempo_bpm: Option<f64>,
    /// The controller map in use, when one was.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub controller_map: Option<ControllerMapId>,
    /// The time signature, recalled with the tempo.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub time_signature: Option<crate::transport::TimeSignature>,
}

/// An entry in the single cue list of sessions from before cue lists
/// (format 2). Read, and turned into a cue list, never written.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct LegacyCue {
    pub id: CueId,
    pub name: String,
    /// Snapshot recalled when the cue fires.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snapshot: Option<SnapshotId>,
}

/// How snapshots are applied to plugins.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum RecallMode {
    /// Set parameter values. Fast and glitch-free; the right choice for
    /// recalling during a show.
    #[default]
    Parameters,
    /// Restore the plugin's complete saved state. Covers things parameters
    /// cannot (loaded impulse responses, internal presets) but may interrupt
    /// audio while the plugin reloads.
    FullState,
}

fn default_tempo() -> f64 {
    120.0
}

fn on() -> bool {
    true
}

/// A complete session.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Session {
    pub version: u32,
    #[serde(default)]
    pub name: String,
    #[serde(default = "default_tempo")]
    pub tempo_bpm: f64,
    #[serde(
        default,
        skip_serializing_if = "crate::transport::TimeSignature::is_default"
    )]
    pub time_signature: crate::transport::TimeSignature,
    /// Following an incoming MIDI beat clock.
    #[serde(
        default,
        skip_serializing_if = "crate::transport::MidiClockSettings::is_default"
    )]
    pub midi_clock: crate::transport::MidiClockSettings,
    /// How tap tempo averages.
    #[serde(
        default,
        skip_serializing_if = "crate::transport::TapSettings::is_default"
    )]
    pub tap: crate::transport::TapSettings,
    #[serde(default)]
    pub recall_mode: RecallMode,
    /// Line up signals that meet after passing through different amounts of
    /// plugin latency. Sessions from before it existed open with it on.
    #[serde(default = "on")]
    pub latency_compensation: bool,
    #[serde(default)]
    pub chains: Vec<ChainState>,
    #[serde(default)]
    pub routes: Vec<Route>,
    /// Global snapshots, in the order of the list; a folder's snapshots are
    /// next to each other.
    #[serde(default)]
    pub snapshots: Vec<Snapshot>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub snapshot_folders: Vec<SnapshotFolder>,
    /// The filter new snapshots start with.
    #[serde(default, skip_serializing_if = "SnapshotFilter::is_empty")]
    pub default_snapshot_filter: SnapshotFilter,
    /// What snapshots do with plugins added after they were taken.
    #[serde(default, skip_serializing_if = "SnapshotOptions::is_default")]
    pub snapshot_options: SnapshotOptions,
    /// The one cue list of format 2 sessions; see [`LegacyCue`].
    #[serde(default, skip_serializing)]
    pub cues: Vec<LegacyCue>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cue_lists: Vec<CueList>,
    /// The list GO, the keyboard and MIDI controls act on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub armed_cue_list: Option<CueListId>,
    #[serde(default)]
    pub midi_mappings: Vec<MidiMapping>,
    /// Which MIDI reaches which plugin, filtered and scaled on the way.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub midi_routes: Vec<MidiRoute>,
    /// Hardware controllers and their controls.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub controllers: Vec<crate::controllers::Controller>,
    /// What the controls drive, map by map, and the map in use.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub controller_maps: Vec<crate::controllers::ControllerMap>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_controller_map: Option<ControllerMapId>,
    /// The control that follows the parameter clicked last.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub touch_and_turn: Option<ControlId>,
    /// The chain kept in view beside the others however far they are
    /// scrolled: the main output, usually.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pinned_chain: Option<ChainId>,
    /// OSC control: on or off, its ports, and where send-OSC cues send to.
    #[serde(
        default,
        skip_serializing_if = "crate::remote::OscSettings::is_default"
    )]
    pub osc: crate::remote::OscSettings,
    /// Names given to MIDI devices, by the name of their port: *Keys* for a
    /// keyboard whose port is called something long.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub midi_port_labels: std::collections::BTreeMap<String, String>,
    /// Next unused id; ids are never reused within a session.
    #[serde(default)]
    pub next_id: u64,
}

impl Default for Session {
    fn default() -> Self {
        Self {
            version: SESSION_VERSION,
            name: String::new(),
            tempo_bpm: default_tempo(),
            time_signature: Default::default(),
            midi_clock: Default::default(),
            tap: Default::default(),
            recall_mode: RecallMode::default(),
            latency_compensation: true,
            chains: Vec::new(),
            routes: Vec::new(),
            snapshots: Vec::new(),
            snapshot_folders: Vec::new(),
            default_snapshot_filter: SnapshotFilter::default(),
            snapshot_options: SnapshotOptions::default(),
            cues: Vec::new(),
            cue_lists: Vec::new(),
            armed_cue_list: None,
            midi_mappings: Vec::new(),
            midi_routes: Vec::new(),
            midi_port_labels: Default::default(),
            osc: Default::default(),
            controllers: Vec::new(),
            controller_maps: Vec::new(),
            active_controller_map: None,
            touch_and_turn: None,
            pinned_chain: None,
            next_id: 1,
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum SessionError {
    #[error("could not read or write the session file: {0}")]
    Io(#[from] std::io::Error),
    #[error("the session file is not valid: {0}")]
    Format(#[from] serde_json::Error),
    #[error("the session was saved by a newer version of OpenLiveHost (format {0})")]
    TooNew(u32),
}

/// Clamp every number in a JSON value to the range of an `f32`, the
/// narrowest field a session has numbers in. No real value comes near it;
/// ids and counts are whole numbers, which this leaves alone.
pub(crate) fn keep_numbers_finite(value: &mut serde_json::Value) {
    match value {
        serde_json::Value::Number(n) if n.is_f64() => {
            if let Some(x) = n.as_f64() {
                let max = f32::MAX as f64;
                if x.abs() > max {
                    *value = serde_json::json!(x.clamp(-max, max));
                }
            }
        }
        serde_json::Value::Array(items) => items.iter_mut().for_each(keep_numbers_finite),
        serde_json::Value::Object(map) => map.values_mut().for_each(keep_numbers_finite),
        _ => {}
    }
}

impl Session {
    pub fn from_json(json: &str) -> Result<Self, SessionError> {
        // Numbers too big for any field (a damaged file): kept finite. One
        // that overflowed an `f32` became infinity, which is saved as
        // `null`, and then the saved show would not open again.
        let mut value: serde_json::Value = serde_json::from_str(json)?;
        keep_numbers_finite(&mut value);
        let session: Session = serde_json::from_value(value)?;
        if session.version > SESSION_VERSION {
            return Err(SessionError::TooNew(session.version));
        }
        Ok(session)
    }

    pub fn to_json(&self) -> Result<String, SessionError> {
        Ok(serde_json::to_string_pretty(self)?)
    }

    pub fn load(path: &Path) -> Result<Self, SessionError> {
        Self::from_json(&std::fs::read_to_string(path)?)
    }

    /// Write the session atomically: a crash or power cut mid-save must
    /// never leave a truncated show file behind.
    pub fn save(&self, path: &Path) -> Result<(), SessionError> {
        let json = self.to_json()?;
        // Never write a show that would not open again: better that the
        // save fails, saying why, with the last good file still there.
        Self::from_json(&json)?;
        let mut tmp = path.as_os_str().to_owned();
        tmp.push(".tmp");
        let tmp = std::path::PathBuf::from(tmp);
        {
            use std::io::Write;
            let mut file = std::fs::File::create(&tmp)?;
            file.write_all(json.as_bytes())?;
            file.sync_all()?;
        }
        std::fs::rename(&tmp, path)?;
        Ok(())
    }

    /// Largest id used anywhere in the session.
    pub fn max_id(&self) -> u64 {
        let mut max = 0;
        for chain in &self.chains {
            max = max.max(chain.id.0);
            for slot in &chain.slots {
                max = max.max(slot.id.0);
                for snapshot in &slot.snapshots {
                    max = max.max(snapshot.id.0);
                }
            }
        }
        for snapshot in &self.snapshots {
            max = max.max(snapshot.id.0);
        }
        for folder in &self.snapshot_folders {
            max = max.max(folder.id.0);
        }
        for cue in &self.cues {
            max = max.max(cue.id.0);
        }
        for list in &self.cue_lists {
            max = max.max(list.id.0);
            for cue in &list.cues {
                cue.walk(&mut |c| max = max.max(c.id.0));
            }
        }
        for route in &self.midi_routes {
            max = max.max(route.id.0);
        }
        for destination in &self.osc.destinations {
            max = max.max(destination.id.0);
        }
        for controller in &self.controllers {
            max = max.max(controller.id.0);
            for control in &controller.controls {
                max = max.max(control.id.0);
            }
        }
        for map in &self.controller_maps {
            max = max.max(map.id.0);
        }
        max
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugin::PluginFormat;

    #[test]
    fn the_single_cue_list_of_older_sessions_is_read_not_written() {
        let json = r#"{"version": 2, "cues": [{"id": 4, "name": "Song 1", "snapshot": 3}]}"#;
        let session = Session::from_json(json).unwrap();
        assert_eq!(session.cues.len(), 1);
        assert_eq!(session.cues[0].snapshot, Some(SnapshotId(3)));
        assert_eq!(session.max_id(), 4);
        assert!(!session.to_json().unwrap().contains("\"cues\""));
    }

    #[test]
    fn blob_round_trips_as_base64() {
        let blob = Blob(vec![0, 1, 2, 250, 255]);
        let json = serde_json::to_string(&blob).unwrap();
        assert_eq!(json, "\"AAEC+v8=\"");
        assert_eq!(serde_json::from_str::<Blob>(&json).unwrap(), blob);
    }

    #[test]
    fn session_round_trips_through_json() {
        let session = Session {
            name: "Friday".into(),
            chains: vec![ChainState {
                id: ChainId(1),
                name: "Lead Vox".into(),
                color: None,
                channels: 1,
                input_channels: None,
                stereo_from: None,
                input_gain_db: 6.0,
                output_gain_db: -3.0,
                mute: false,
                bypass: false,
                snapshot_safe: false,
                midi_mute: false,
                slots: vec![SlotState {
                    id: SlotId(2),
                    plugin: PluginDescriptor {
                        format: PluginFormat::AudioUnit,
                        id: "aufx:dely:appl".into(),
                        name: "AUDelay".into(),
                        vendor: "Apple".into(),
                        version: String::new(),
                        category: String::new(),
                        path: Default::default(),
                        is_instrument: false,
                        widths: None,
                        widens: None,
                    },
                    label: Some("Slap".into()),
                    bypass: true,
                    off: true,
                    mute: true,
                    snapshot_safe: false,
                    midi_mute: false,
                    state: Some(Blob(vec![1, 2, 3])),
                    snapshots: vec![PluginSnapshot {
                        id: PluginSnapshotId(9),
                        name: "Short".into(),
                        params: vec![ParamValue(0, 0.25)],
                        state: None,
                    }],
                    active_snapshot: Some(PluginSnapshotId(9)),
                }],
            }],
            routes: vec![
                Route::new(
                    Source::Hardware { channel: 0 },
                    Dest::Chain {
                        chain: ChainId(1),
                        channel: 0,
                    },
                ),
                Route {
                    from: Source::Chain {
                        chain: ChainId(1),
                        channel: 0,
                    },
                    to: Dest::Hardware { channel: 1 },
                    gain_db: -6.0,
                },
                Route::new(
                    Source::Hardware { channel: 1 },
                    Dest::Sidechain {
                        slot: SlotId(2),
                        channel: 0,
                    },
                ),
            ],
            snapshots: vec![Snapshot {
                id: SnapshotId(3),
                name: "Verse".into(),
                folder: Some(SnapshotFolderId(8)),
                filter: SnapshotFilter {
                    skip: vec![crate::snapshots::SnapshotPart::Tempo],
                    skip_chains: vec![],
                    skip_plugins: vec![SlotId(2)],
                },
                chain_order: Some(vec![ChainId(1)]),
                routes: Some(vec![]),
                tempo_bpm: Some(96.0),
                controller_map: None,
                time_signature: Some(crate::transport::TimeSignature { num: 6, den: 8 }),
                midi_routes: None,
                chains: vec![ChainSnapshot {
                    chain: ChainId(1),
                    name: Some("Vox".into()),
                    input_gain_db: Some(6.0),
                    output_gain_db: -3.0,
                    mute: false,
                    bypass: None,
                    midi_mute: None,
                    slots: vec![SlotSnapshot {
                        slot: SlotId(2),
                        plugin: Some("aufx:dely:appl".into()),
                        bypass: false,
                        off: Some(false),
                        mute: None,
                        midi_mute: None,
                        params: vec![ParamValue(0, 0.5)],
                        state: None,
                    }],
                }],
            }],
            cue_lists: vec![CueList {
                id: CueListId(5),
                name: "Show".into(),
                number: 1,
                triggers_when_armed: false,
                cues: vec![crate::cues::Cue::new(
                    CueId(4),
                    "Song 1",
                    crate::cues::CueAction::Group {
                        mode: Default::default(),
                        cues: vec![crate::cues::Cue::new(
                            CueId(6),
                            "",
                            crate::cues::CueAction::Snapshot {
                                snapshot: Some(SnapshotId(3)),
                            },
                        )],
                    },
                )],
            }],
            armed_cue_list: Some(CueListId(5)),
            snapshot_folders: vec![SnapshotFolder {
                id: SnapshotFolderId(8),
                name: "Act 1".into(),
                collapsed: true,
            }],
            default_snapshot_filter: SnapshotFilter {
                skip: vec![crate::snapshots::SnapshotPart::Gains],
                ..Default::default()
            },
            snapshot_options: SnapshotOptions {
                unknown_plugins: crate::snapshots::UnknownPlugins::Bypass,
                new_plugins: crate::snapshots::NewPluginFilter::SameAsChain,
            },
            next_id: 10,
            ..Session::default()
        };
        let json = session.to_json().unwrap();
        assert!(json.contains("\"au\""), "{json}");
        assert!(json.contains("\"sidechain\""), "{json}");
        let back = Session::from_json(&json).unwrap();
        assert_eq!(back, session);
        // The plugin's snapshot (9).
        assert_eq!(back.max_id(), 9);
    }

    #[test]
    fn sessions_from_before_the_two_gains_still_open() {
        // Version 1 had one gain per chain, a fader after the plugins.
        let old = r#"{
            "version": 1,
            "chains": [{"id": 1, "name": "Vox", "channels": 2, "gain_db": -4.5}],
            "snapshots": [{"id": 2, "name": "Verse",
                           "chains": [{"chain": 1, "gain_db": -9.0}]}]
        }"#;
        let session = Session::from_json(old).unwrap();
        // It becomes the output gain; the input gain starts at unity.
        assert_eq!(session.chains[0].output_gain_db, -4.5);
        assert_eq!(session.chains[0].input_gain_db, 0.0);
        // Its snapshots never stored an input gain, and say so.
        let snapshot = &session.snapshots[0].chains[0];
        assert_eq!(snapshot.output_gain_db, -9.0);
        assert_eq!(snapshot.input_gain_db, None);
        // Saved again, it uses the new names.
        let json = session.to_json().unwrap();
        assert!(json.contains("output_gain_db"), "{json}");
        assert!(!json.contains("\"gain_db\""), "{json}");
    }

    #[test]
    fn minimal_and_future_files() {
        let s = Session::from_json(r#"{"version":1}"#).unwrap();
        assert_eq!(s.tempo_bpm, 120.0);
        assert!(s.chains.is_empty());
        assert!(matches!(
            Session::from_json(r#"{"version":999}"#),
            Err(SessionError::TooNew(999))
        ));
        assert!(Session::from_json("not json").is_err());
    }

    #[test]
    fn save_is_atomic_and_loadable() {
        let dir = std::env::temp_dir().join(format!("olh-session-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("show.olh");
        let session = Session {
            name: "Saved".into(),
            ..Session::default()
        };
        session.save(&path).unwrap();
        assert!(!dir.join("show.olh.tmp").exists());
        assert_eq!(Session::load(&path).unwrap(), session);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
