//! MIDI routing: which MIDI reaches which plugin, filtered and scaled on
//! the way.
//!
//! A [`MidiRoute`] takes MIDI from one input port, or from all of them, to
//! a plugin that takes MIDI: an instrument, or an effect that is played or
//! controlled with MIDI. Its [`MidiFilter`] lets only part of it through:
//! some channels, some kinds of message, a range of notes (a keyboard
//! split), a range of velocities (a layer), some controllers. Its
//! [`MidiTransform`] changes what passes: notes transposed, velocities and
//! controller values scaled into a range, a controller renumbered, every
//! message moved to one channel. Several routes from the same input make a
//! split or a layer; several into the same plugin are merged.
//!
//! Routes run on the audio thread. MIDI arrives there straight from the
//! threads the MIDI ports call back on, through [`MidiInput`], so playing
//! an instrument never waits for the interface. Each route remembers the
//! notes it started ([`RouteState`]): a note is stopped on the note and
//! channel it was started on even if the route was changed in between,
//! and a route that is removed, switched off or pointed at another plugin
//! stops what it left sounding.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use rtrb::{Consumer, Producer, RingBuffer};
use serde::de::Deserializer;
use serde::ser::{SerializeSeq, Serializer};
use serde::{Deserialize, Serialize};

use crate::session::{MidiRouteId, SlotId};

/// The furthest a route transposes, in semitones either way.
pub const MAX_TRANSPOSE: i8 = 48;

/// Where a route takes its MIDI from.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Hash)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum MidiSource {
    /// Every MIDI input, merged.
    AllInputs,
    /// One input, by the name of its port.
    Port { name: String },
    /// What a plugin sends out (an arpeggiator, a sequencer). It arrives
    /// one block later than it was sent.
    Plugin { slot: SlotId },
}

impl MidiSource {
    /// Its name, where it has one of its own (a plugin's comes from the
    /// session).
    pub fn label(&self) -> &str {
        match self {
            MidiSource::AllInputs => "All MIDI inputs",
            MidiSource::Port { name } => name,
            MidiSource::Plugin { .. } => "A plugin",
        }
    }

    /// The plugin it takes MIDI from, if it takes MIDI from one.
    pub fn slot(&self) -> Option<SlotId> {
        match self {
            MidiSource::Plugin { slot } => Some(*slot),
            _ => None,
        }
    }
}

/// Where a route sends its MIDI.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Hash)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum MidiDest {
    /// A plugin that takes MIDI.
    Plugin { slot: SlotId },
    /// A MIDI output, by the name of its port: MIDI thru, or gear outside
    /// the computer.
    Port { name: String },
}

impl MidiDest {
    /// The plugin it plays, if it plays one.
    pub fn slot(&self) -> Option<SlotId> {
        match self {
            MidiDest::Plugin { slot } => Some(*slot),
            MidiDest::Port { .. } => None,
        }
    }

    /// The MIDI output it sends to, if it sends to one.
    pub fn port(&self) -> Option<&str> {
        match self {
            MidiDest::Plugin { .. } => None,
            MidiDest::Port { name } => Some(name),
        }
    }
}

/// The kinds of channel message a filter tells apart.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum MessageKind {
    /// Note on and note off.
    Notes,
    /// Aftertouch, per note (polyphonic) and per channel.
    Aftertouch,
    /// Control change, the channel mode messages (120–127) included.
    Controllers,
    ProgramChanges,
    PitchBend,
}

impl MessageKind {
    pub const ALL: [MessageKind; 5] = [
        MessageKind::Notes,
        MessageKind::Aftertouch,
        MessageKind::Controllers,
        MessageKind::ProgramChanges,
        MessageKind::PitchBend,
    ];

    fn bit(self) -> u8 {
        1 << self as u8
    }

    pub fn label(self) -> &'static str {
        match self {
            MessageKind::Notes => "Notes",
            MessageKind::Aftertouch => "Aftertouch",
            MessageKind::Controllers => "Controllers",
            MessageKind::ProgramChanges => "Program changes",
            MessageKind::PitchBend => "Pitch bend",
        }
    }

    /// The kind of a channel message, from its status byte.
    pub fn of(status: u8) -> Option<Self> {
        match status & 0xF0 {
            0x80 | 0x90 => Some(MessageKind::Notes),
            0xA0 | 0xD0 => Some(MessageKind::Aftertouch),
            0xB0 => Some(MessageKind::Controllers),
            0xC0 => Some(MessageKind::ProgramChanges),
            0xE0 => Some(MessageKind::PitchBend),
            _ => None,
        }
    }
}

/// A set of MIDI channels, 0-based. Saved as a list of channel numbers;
/// absent means every channel.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Channels(u16);

impl Channels {
    pub const ALL: Self = Self(0xFFFF);
    pub const NONE: Self = Self(0);

    pub fn only(channel: u8) -> Self {
        let mut set = Self::NONE;
        set.set(channel, true);
        set
    }

    pub fn contains(self, channel: u8) -> bool {
        channel < 16 && self.0 & (1 << channel) != 0
    }

    pub fn set(&mut self, channel: u8, on: bool) {
        if channel < 16 {
            if on {
                self.0 |= 1 << channel;
            } else {
                self.0 &= !(1 << channel);
            }
        }
    }

    pub fn is_all(&self) -> bool {
        *self == Self::ALL
    }

    pub fn is_empty(self) -> bool {
        self.0 == 0
    }

    pub fn iter(self) -> impl Iterator<Item = u8> {
        (0..16).filter(move |c| self.contains(*c))
    }

    pub fn len(self) -> usize {
        self.0.count_ones() as usize
    }
}

impl Default for Channels {
    fn default() -> Self {
        Self::ALL
    }
}

impl Serialize for Channels {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut seq = serializer.serialize_seq(Some(self.len()))?;
        for channel in self.iter() {
            seq.serialize_element(&channel)?;
        }
        seq.end()
    }
}

impl<'de> Deserialize<'de> for Channels {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let mut set = Self::NONE;
        for channel in Vec::<u8>::deserialize(deserializer)? {
            set.set(channel, true);
        }
        Ok(set)
    }
}

/// A set of [`MessageKind`]s. Saved as a list; absent means every kind.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Kinds(u8);

impl Kinds {
    pub const ALL: Self = Self(0b1_1111);
    pub const NONE: Self = Self(0);

    pub fn contains(self, kind: MessageKind) -> bool {
        self.0 & kind.bit() != 0
    }

    pub fn set(&mut self, kind: MessageKind, on: bool) {
        if on {
            self.0 |= kind.bit();
        } else {
            self.0 &= !kind.bit();
        }
    }

    pub fn is_all(&self) -> bool {
        *self == Self::ALL
    }

    pub fn iter(self) -> impl Iterator<Item = MessageKind> {
        MessageKind::ALL
            .into_iter()
            .filter(move |k| self.contains(*k))
    }
}

impl Default for Kinds {
    fn default() -> Self {
        Self::ALL
    }
}

impl Serialize for Kinds {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_seq(self.iter())
    }
}

impl<'de> Deserialize<'de> for Kinds {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let mut set = Self::NONE;
        for kind in Vec::<MessageKind>::deserialize(deserializer)? {
            set.set(kind, true);
        }
        Ok(set)
    }
}

/// A set of controller numbers (0–127). Saved as a list; absent means
/// every controller.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Controllers(u128);

impl Controllers {
    pub const ALL: Self = Self(u128::MAX);
    pub const NONE: Self = Self(0);

    pub fn contains(self, controller: u8) -> bool {
        controller < 128 && self.0 & (1 << controller) != 0
    }

    pub fn set(&mut self, controller: u8, on: bool) {
        if controller < 128 {
            if on {
                self.0 |= 1 << controller;
            } else {
                self.0 &= !(1 << controller);
            }
        }
    }

    pub fn is_all(&self) -> bool {
        *self == Self::ALL
    }

    pub fn is_empty(&self) -> bool {
        self.0 == 0
    }

    pub fn iter(self) -> impl Iterator<Item = u8> {
        (0..128).filter(move |c| self.contains(*c))
    }

    /// Written the way it is typed: `1, 7, 64-67`.
    pub fn to_text(self) -> String {
        let mut parts = Vec::new();
        let mut numbers = self.iter().peekable();
        while let Some(start) = numbers.next() {
            let mut end = start;
            while numbers.peek() == Some(&(end + 1)) {
                end = numbers.next().unwrap_or(end);
            }
            parts.push(match end - start {
                0 => format!("{start}"),
                1 => format!("{start}, {end}"),
                _ => format!("{start}-{end}"),
            });
        }
        parts.join(", ")
    }

    /// Read a list typed as `1, 7, 64-67` (spaces, commas, `–` or `-`).
    pub fn parse(text: &str) -> Result<Self, String> {
        let mut set = Self::NONE;
        for part in text
            .split(|c: char| c == ',' || c.is_whitespace())
            .filter(|p| !p.is_empty())
        {
            let number = |s: &str| -> Result<u8, String> {
                match s.trim().parse::<u8>() {
                    Ok(n) if n < 128 => Ok(n),
                    _ => Err(format!("“{}” is not a controller number (0–127)", s.trim())),
                }
            };
            match part.split_once(['-', '–']) {
                Some((a, b)) => {
                    let (a, b) = (number(a)?, number(b)?);
                    for n in a.min(b)..=a.max(b) {
                        set.set(n, true);
                    }
                }
                None => set.set(number(part)?, true),
            }
        }
        Ok(set)
    }
}

impl Default for Controllers {
    fn default() -> Self {
        Self::ALL
    }
}

impl Serialize for Controllers {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_seq(self.iter())
    }
}

impl<'de> Deserialize<'de> for Controllers {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let mut set = Self::NONE;
        for controller in Vec::<u8>::deserialize(deserializer)? {
            set.set(controller, true);
        }
        Ok(set)
    }
}

/// An inclusive range of 7-bit values, saved as `[low, high]`.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[serde(from = "[u8; 2]", into = "[u8; 2]")]
pub struct ValueRange {
    pub low: u8,
    pub high: u8,
}

impl ValueRange {
    pub const NOTES: Self = Self::new(0, 127);
    pub const VELOCITIES: Self = Self::new(1, 127);
    pub const VALUES: Self = Self::new(0, 127);

    pub const fn new(low: u8, high: u8) -> Self {
        Self { low, high }
    }

    /// Whether `value` lies between the two ends, whichever is lower.
    pub fn contains(self, value: u8) -> bool {
        (self.low.min(self.high)..=self.low.max(self.high)).contains(&value)
    }

    /// Scale `value`, which lies in `from`, into this range: end to end,
    /// upside down when `low` is above `high`.
    fn scale(self, value: u8, from: ValueRange) -> u8 {
        let span = (from.high - from.low).max(1) as f32;
        let position = (value.clamp(from.low, from.high) - from.low) as f32 / span;
        let out = self.low as f32 + position * (self.high as f32 - self.low as f32);
        out.round().clamp(0.0, 127.0) as u8
    }
}

impl From<[u8; 2]> for ValueRange {
    fn from([low, high]: [u8; 2]) -> Self {
        Self::new(low.min(127), high.min(127))
    }
}

impl From<ValueRange> for [u8; 2] {
    fn from(range: ValueRange) -> Self {
        [range.low, range.high]
    }
}

/// What part of the MIDI a route lets through. Everything, by default.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[serde(default)]
pub struct MidiFilter {
    #[serde(skip_serializing_if = "Channels::is_all")]
    pub channels: Channels,
    #[serde(skip_serializing_if = "Kinds::is_all")]
    pub kinds: Kinds,
    /// Notes let through (and their aftertouch), before transposition.
    #[serde(skip_serializing_if = "is_all_notes")]
    pub notes: ValueRange,
    /// Velocities of the notes let through.
    #[serde(skip_serializing_if = "is_all_velocities")]
    pub velocities: ValueRange,
    #[serde(skip_serializing_if = "Controllers::is_all")]
    pub controllers: Controllers,
}

fn is_all_notes(range: &ValueRange) -> bool {
    *range == ValueRange::NOTES
}

fn is_all_velocities(range: &ValueRange) -> bool {
    *range == ValueRange::VELOCITIES
}

fn is_all_values(range: &ValueRange) -> bool {
    *range == ValueRange::VALUES
}

impl Default for MidiFilter {
    fn default() -> Self {
        Self {
            channels: Channels::ALL,
            kinds: Kinds::ALL,
            notes: ValueRange::NOTES,
            velocities: ValueRange::VELOCITIES,
            controllers: Controllers::ALL,
        }
    }
}

impl MidiFilter {
    pub fn passes_everything(&self) -> bool {
        *self == Self::default()
    }
}

/// How a route changes what it lets through. Nothing, by default.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[serde(default)]
pub struct MidiTransform {
    /// Semitones notes move by. A note moved off the keyboard (below 0 or
    /// above 127) is dropped.
    #[serde(skip_serializing_if = "is_zero")]
    pub transpose: i8,
    /// Velocities 1–127 scaled into this range: a fixed velocity when both
    /// ends are the same.
    #[serde(skip_serializing_if = "is_all_velocities")]
    pub velocities: ValueRange,
    /// Controller values 0–127 scaled into this range, upside down when
    /// `low` is above `high`. The channel mode messages (120–127) are left
    /// as they are.
    #[serde(skip_serializing_if = "is_all_values")]
    pub controller_values: ValueRange,
    /// Controllers sent as this one instead (not the channel mode
    /// messages).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub controller: Option<u8>,
    /// Every message sent on this channel instead, 0-based.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub channel: Option<u8>,
}

fn is_zero(value: &i8) -> bool {
    *value == 0
}

impl Default for MidiTransform {
    fn default() -> Self {
        Self {
            transpose: 0,
            velocities: ValueRange::VELOCITIES,
            controller_values: ValueRange::VALUES,
            controller: None,
            channel: None,
        }
    }
}

impl MidiTransform {
    pub fn is_identity(&self) -> bool {
        *self == Self::default()
    }

    /// `note` transposed, or `None` if that takes it off the keyboard.
    pub fn transposed(&self, note: u8) -> Option<u8> {
        u8::try_from(note as i16 + self.transpose as i16)
            .ok()
            .filter(|n| *n < 128)
    }

    /// A note's velocity, scaled; never 0, which would stop the note.
    pub fn velocity(&self, velocity: u8) -> u8 {
        self.velocities
            .scale(velocity, ValueRange::VELOCITIES)
            .max(1)
    }

    pub fn controller_value(&self, value: u8) -> u8 {
        self.controller_values.scale(value, ValueRange::VALUES)
    }
}

/// One route of MIDI from an input to a plugin.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct MidiRoute {
    pub id: MidiRouteId,
    pub from: MidiSource,
    pub to: MidiDest,
    /// A route switched off passes nothing, and keeps its settings.
    #[serde(default = "yes", skip_serializing_if = "is_yes")]
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "MidiFilter::passes_everything")]
    pub filter: MidiFilter,
    #[serde(default, skip_serializing_if = "MidiTransform::is_identity")]
    pub transform: MidiTransform,
}

fn yes() -> bool {
    true
}

fn is_yes(value: &bool) -> bool {
    *value
}

impl MidiRoute {
    /// A route that lets everything through unchanged.
    pub fn new(id: MidiRouteId, from: MidiSource, to: MidiDest) -> Self {
        Self {
            id,
            from,
            to,
            enabled: true,
            filter: MidiFilter::default(),
            transform: MidiTransform::default(),
        }
    }

    /// The same route with every value brought within what MIDI allows.
    pub fn normalized(mut self) -> Self {
        let t = &mut self.transform;
        t.transpose = t.transpose.clamp(-MAX_TRANSPOSE, MAX_TRANSPOSE);
        t.velocities.low = t.velocities.low.clamp(1, 127);
        t.velocities.high = t.velocities.high.clamp(1, 127);
        t.controller = t.controller.filter(|c| *c < 120);
        t.channel = t.channel.filter(|c| *c < 16);
        self
    }
}

/// The name of a note the way Logic and Live write it: middle C (60) is C3.
pub fn note_name(note: u8) -> String {
    const NAMES: [&str; 12] = [
        "C", "C♯", "D", "D♯", "E", "F", "F♯", "G", "G♯", "A", "A♯", "B",
    ];
    format!("{}{}", NAMES[note as usize % 12], note as i32 / 12 - 2)
}

/// Read a note typed as a number (`60`) or a name (`C3`, `F#2`, `Bb-1`,
/// with middle C as C3).
pub fn parse_note(text: &str) -> Option<u8> {
    let text = text.trim();
    if let Ok(number) = text.parse::<u8>() {
        return (number < 128).then_some(number);
    }
    let mut chars = text.chars();
    let letter = chars.next()?.to_ascii_uppercase();
    let base: i32 = match letter {
        'C' => 0,
        'D' => 2,
        'E' => 4,
        'F' => 5,
        'G' => 7,
        'A' => 9,
        'B' => 11,
        _ => return None,
    };
    let rest: String = chars.collect();
    let (shift, octave) = match rest.chars().next() {
        Some('#' | '♯') => (1, &rest[rest.chars().next()?.len_utf8()..]),
        Some('b' | '♭') => (-1, &rest[rest.chars().next()?.len_utf8()..]),
        _ => (0, rest.as_str()),
    };
    let octave: i32 = octave.replace('−', "-").parse().ok()?;
    u8::try_from((octave + 2) * 12 + base + shift)
        .ok()
        .filter(|n| *n < 128)
}

/// `1, 3, 5–8`: channel numbers as people count them, from 1.
fn channel_list(channels: Channels) -> String {
    let mut parts = Vec::new();
    let mut numbers = channels.iter().map(|c| c + 1).peekable();
    while let Some(start) = numbers.next() {
        let mut end = start;
        while numbers.peek() == Some(&(end + 1)) {
            end = numbers.next().unwrap_or(end);
        }
        parts.push(match end - start {
            0 => format!("{start}"),
            1 => format!("{start}, {end}"),
            _ => format!("{start}–{end}"),
        });
    }
    parts.join(", ")
}

fn range_words(range: ValueRange, name: impl Fn(u8) -> String) -> String {
    if range.low == range.high {
        name(range.low)
    } else {
        format!("{}–{}", name(range.low), name(range.high))
    }
}

impl MidiFilter {
    /// What it holds back, in a few words each; empty when it lets
    /// everything through.
    pub fn describe(&self) -> Vec<String> {
        let mut words = Vec::new();
        if !self.channels.is_all() {
            words.push(match self.channels.len() {
                0 => "no channel".to_string(),
                1 => format!("channel {}", channel_list(self.channels)),
                _ => format!("channels {}", channel_list(self.channels)),
            });
        }
        if !self.kinds.is_all() {
            let kept: Vec<&str> = self.kinds.iter().map(|k| k.label()).collect();
            let left_out: Vec<String> = MessageKind::ALL
                .into_iter()
                .filter(|k| !self.kinds.contains(*k))
                .map(|k| k.label().to_lowercase())
                .collect();
            words.push(match kept.len() {
                0 => "nothing".to_string(),
                1 | 2 => format!("{} only", kept.join(" and ")),
                _ => format!("no {}", left_out.join(", no ")),
            });
        }
        if self.notes != ValueRange::NOTES {
            words.push(format!("keys {}", range_words(self.notes, note_name)));
        }
        if self.velocities != ValueRange::VELOCITIES {
            words.push(format!(
                "velocities {}",
                range_words(self.velocities, |v| v.to_string())
            ));
        }
        if !self.controllers.is_all() {
            words.push(if self.controllers.is_empty() {
                "no controllers".to_string()
            } else {
                format!("controllers {}", self.controllers.to_text())
            });
        }
        words
    }
}

impl MidiTransform {
    /// What it changes, in a few words each; empty when it changes nothing.
    pub fn describe(&self) -> Vec<String> {
        let mut words = Vec::new();
        if self.transpose != 0 {
            let sign = if self.transpose > 0 { "+" } else { "−" };
            words.push(format!(
                "transposed {sign}{}",
                self.transpose.unsigned_abs()
            ));
        }
        if self.velocities != ValueRange::VELOCITIES {
            words.push(format!(
                "velocity {}",
                range_words(self.velocities, |v| v.to_string())
            ));
        }
        if self.controller_values != ValueRange::VALUES {
            words.push(format!(
                "controller values {}",
                range_words(self.controller_values, |v| v.to_string())
            ));
        }
        if let Some(controller) = self.controller {
            words.push(format!("as controller {controller}"));
        }
        if let Some(channel) = self.channel {
            words.push(format!("on channel {}", u32::from(channel) + 1));
        }
        words
    }
}

/// Pack a channel and a note as the route state keeps them: 0 is "none".
fn pack(channel: u8, note: u8) -> u16 {
    (((channel as u16) << 7) | note as u16) + 1
}

fn unpack(held: u16) -> (u8, u8) {
    let held = held - 1;
    ((held >> 7) as u8, (held & 0x7F) as u8)
}

/// What a route remembers between messages: where each note it started
/// went, so the note is stopped there however the route changed meanwhile,
/// and where it left the sustain pedal down.
#[derive(Clone)]
pub(crate) struct RouteState {
    /// For each input channel and note: the channel and note it was sent
    /// on ([`pack`]ed), or 0 when this route is not sounding it.
    held: [[u16; 128]; 16],
    /// Output channels this route left the sustain pedal down on.
    sustain: u16,
}

impl RouteState {
    pub fn new() -> Self {
        Self {
            held: [[0; 128]; 16],
            sustain: 0,
        }
    }

    /// Whether the route has notes sounding or a pedal down.
    pub fn holding(&self) -> bool {
        self.sustain != 0 || self.held.iter().flatten().any(|h| *h != 0)
    }

    /// Run one channel message through the route; `send` is given what
    /// comes out (none, one or two messages). Two-byte messages have 0 as
    /// their third byte, in and out.
    pub fn process(
        &mut self,
        filter: &MidiFilter,
        transform: &MidiTransform,
        msg: [u8; 3],
        mut send: impl FnMut([u8; 3]),
    ) {
        let [status, d1, d2] = msg;
        if !(0x80..0xF0).contains(&status) || d1 > 0x7F || d2 > 0x7F {
            return;
        }
        let channel = status & 0x0F;
        let kind = status & 0xF0;

        // A note off is not filtered: it stops whatever this route started
        // on that key, where it started it.
        if kind == 0x80 || (kind == 0x90 && d2 == 0) {
            self.note_off(channel, d1, d2, send);
            return;
        }

        let Some(message_kind) = MessageKind::of(status) else {
            return;
        };
        if !filter.channels.contains(channel) || !filter.kinds.contains(message_kind) {
            return;
        }
        let out_channel = transform.channel.unwrap_or(channel) & 0x0F;
        match kind {
            0x90 => {
                if !filter.notes.contains(d1) || !filter.velocities.contains(d2) {
                    return;
                }
                let Some(note) = transform.transposed(d1) else {
                    return;
                };
                let started = pack(out_channel, note);
                let held = &mut self.held[channel as usize][d1 as usize];
                // Struck again before it was let go: if it sounds elsewhere
                // now (the route changed), stop it there first.
                if *held != 0 && *held != started {
                    let (old_channel, old_note) = unpack(*held);
                    send([0x80 | old_channel, old_note, 0]);
                }
                *held = started;
                send([0x90 | out_channel, note, transform.velocity(d2)]);
            }
            0xA0 => {
                if !filter.notes.contains(d1) {
                    return;
                }
                // Aftertouch goes to the note where it sounds.
                let held = self.held[channel as usize][d1 as usize];
                let (to_channel, note) = if held != 0 {
                    unpack(held)
                } else {
                    match transform.transposed(d1) {
                        Some(note) => (out_channel, note),
                        None => return,
                    }
                };
                send([0xA0 | to_channel, note, d2]);
            }
            0xB0 => {
                if !filter.controllers.contains(d1) {
                    return;
                }
                let (controller, value) = if d1 >= 120 {
                    (d1, d2)
                } else {
                    (
                        transform.controller.unwrap_or(d1),
                        transform.controller_value(d2),
                    )
                };
                if controller == 64 {
                    if value >= 64 {
                        self.sustain |= 1 << out_channel;
                    } else {
                        self.sustain &= !(1 << out_channel);
                    }
                }
                send([0xB0 | out_channel, controller, value]);
            }
            0xC0 => send([0xC0 | out_channel, d1, 0]),
            0xD0 => send([0xD0 | out_channel, d1, 0]),
            0xE0 => send([0xE0 | out_channel, d1, d2]),
            _ => {}
        }
    }

    /// Stop the note this route started on a key, where it started it.
    fn note_off(&mut self, channel: u8, key: u8, velocity: u8, mut send: impl FnMut([u8; 3])) {
        let held = std::mem::take(&mut self.held[channel as usize][key as usize]);
        if held != 0 {
            let (out_channel, note) = unpack(held);
            send([0x80 | out_channel, note, velocity]);
        }
    }

    /// Run a message through the route while its plugin is MIDI muted:
    /// nothing new gets through, but the notes it started still stop when
    /// their keys are let go, and a sustain pedal it left down lifts when
    /// the pedal is let up.
    pub fn process_muted(
        &mut self,
        transform: &MidiTransform,
        msg: [u8; 3],
        mut send: impl FnMut([u8; 3]),
    ) {
        let [status, d1, d2] = msg;
        if !(0x80..0xF0).contains(&status) || d1 > 0x7F || d2 > 0x7F {
            return;
        }
        let channel = status & 0x0F;
        match status & 0xF0 {
            0x80 => self.note_off(channel, d1, d2, send),
            0x90 if d2 == 0 => self.note_off(channel, d1, d2, send),
            0xB0 if d1 == 64 && d2 < 64 => {
                let out = transform.channel.unwrap_or(channel) & 0x0F;
                if self.sustain & (1 << out) != 0 {
                    self.sustain &= !(1 << out);
                    send([0xB0 | out, 64, 0]);
                }
            }
            _ => {}
        }
    }

    /// Stop every note the route left sounding and lift every pedal it left
    /// down.
    pub fn release_all(&mut self, mut send: impl FnMut([u8; 3])) {
        for held in self.held.iter_mut().flatten() {
            if *held != 0 {
                let (channel, note) = unpack(std::mem::take(held));
                send([0x80 | channel, note, 0]);
            }
        }
        for channel in 0..16 {
            if self.sustain & (1 << channel) != 0 {
                send([0xB0 | channel, 64, 0]);
            }
        }
        self.sustain = 0;
    }
}

impl Default for RouteState {
    fn default() -> Self {
        Self::new()
    }
}

/// One channel message from an input port, on its way to the audio thread.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct MidiPacket {
    /// The port's number (see [`MidiInput::port`]).
    pub port: u16,
    /// Two-byte messages have 0 as their third byte.
    pub data: [u8; 3],
}

/// How many messages wait for the audio thread at most. Far more than
/// anyone plays between two blocks.
pub(crate) const MIDI_QUEUE_CAPACITY: usize = 4096;

struct Hub {
    /// The sending end of the queue to the audio thread, while audio runs.
    /// Only the threads MIDI arrives on take this lock, never the audio
    /// thread, which reads the other end without waiting.
    tx: Mutex<Option<Producer<MidiPacket>>>,
    /// Port names, by number. A number is never given to another name.
    ports: Mutex<Vec<String>>,
    /// Messages dropped because the audio thread was not taking them.
    dropped: AtomicU64,
}

/// Where MIDI from the input ports enters the engine, for routing to
/// plugins. Cheap to clone and to send to another thread; get it from
/// [`Engine::midi_input`](crate::engine::Engine::midi_input).
#[derive(Clone)]
pub struct MidiInput {
    hub: Arc<Hub>,
}

impl MidiInput {
    pub(crate) fn new() -> Self {
        Self {
            hub: Arc::new(Hub {
                tx: Mutex::new(None),
                ports: Mutex::new(Vec::new()),
                dropped: AtomicU64::new(0),
            }),
        }
    }

    /// The sender for one input port, to call from its callback.
    pub fn port(&self, name: &str) -> MidiPortInput {
        MidiPortInput {
            hub: self.hub.clone(),
            port: self.port_number(name),
        }
    }

    /// The number a port's messages carry; given out the first time a
    /// name is asked for, whether the port is connected yet or not.
    pub(crate) fn port_number(&self, name: &str) -> u16 {
        let mut ports = self.hub.ports.lock().unwrap_or_else(|e| e.into_inner());
        match ports.iter().position(|p| p == name) {
            Some(index) => index as u16,
            None => {
                ports.push(name.to_string());
                (ports.len() - 1).min(u16::MAX as usize) as u16
            }
        }
    }

    /// Start a new queue to the audio thread and return its reading end.
    pub(crate) fn connect(&self) -> Consumer<MidiPacket> {
        let (tx, rx) = RingBuffer::new(MIDI_QUEUE_CAPACITY);
        *self.hub.tx.lock().unwrap_or_else(|e| e.into_inner()) = Some(tx);
        rx
    }

    /// Stop queueing: MIDI that arrives while no audio runs is dropped, so
    /// it does not all play at once when audio starts.
    pub(crate) fn disconnect(&self) {
        *self.hub.tx.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }

    /// Messages dropped because the audio thread was not taking them fast
    /// enough.
    pub fn dropped(&self) -> u64 {
        self.hub.dropped.load(Ordering::Relaxed)
    }
}

struct OutHub {
    /// The reading end of the queue from the audio thread, while audio
    /// runs. Only the thread that sends to the ports takes this lock.
    rx: Mutex<Option<Consumer<MidiPacket>>>,
    ports: Mutex<Vec<String>>,
    /// Messages from the control thread (a cue sending MIDI), SysEx too.
    direct: Mutex<Vec<(String, Vec<u8>)>>,
}

/// Where MIDI routed to the output ports leaves the engine. Cheap to clone
/// and to send to another thread; get it from
/// [`Engine::midi_output`](crate::engine::Engine::midi_output) and call
/// [`drain`](Self::drain) from the thread that sends to the ports.
#[derive(Clone)]
pub struct MidiOutput {
    hub: Arc<OutHub>,
}

impl MidiOutput {
    pub(crate) fn new() -> Self {
        Self {
            hub: Arc::new(OutHub {
                rx: Mutex::new(None),
                ports: Mutex::new(Vec::new()),
                direct: Mutex::new(Vec::new()),
            }),
        }
    }

    /// The number messages for an output port carry.
    pub(crate) fn port_number(&self, name: &str) -> u16 {
        let mut ports = self.hub.ports.lock().unwrap_or_else(|e| e.into_inner());
        match ports.iter().position(|p| p == name) {
            Some(index) => index as u16,
            None => {
                ports.push(name.to_string());
                (ports.len() - 1).min(u16::MAX as usize) as u16
            }
        }
    }

    /// Start a new queue from the audio thread and return its writing end.
    pub(crate) fn connect(&self) -> Producer<MidiPacket> {
        let (tx, rx) = RingBuffer::new(MIDI_QUEUE_CAPACITY);
        *self.hub.rx.lock().unwrap_or_else(|e| e.into_inner()) = Some(rx);
        tx
    }

    pub(crate) fn disconnect(&self) {
        *self.hub.rx.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }

    /// Send a message to an output port from the control thread (a cue
    /// sending MIDI): any message, SysEx too. Sent with what the routes
    /// send next.
    pub(crate) fn send_now(&self, port: &str, message: &[u8]) {
        let mut direct = self.hub.direct.lock().unwrap_or_else(|e| e.into_inner());
        if direct.len() < MIDI_QUEUE_CAPACITY {
            direct.push((port.to_string(), message.to_vec()));
        }
    }

    /// Take what the routes and cues sent to the output ports since the
    /// last call, in order: `f` gets the name of the port and the message.
    pub fn drain(&self, mut f: impl FnMut(&str, &[u8])) {
        let direct =
            std::mem::take(&mut *self.hub.direct.lock().unwrap_or_else(|e| e.into_inner()));
        for (port, message) in &direct {
            f(port, message);
        }
        let mut rx = self.hub.rx.lock().unwrap_or_else(|e| e.into_inner());
        let Some(rx) = rx.as_mut() else {
            return;
        };
        if rx.is_empty() {
            return;
        }
        let ports = self.hub.ports.lock().unwrap_or_else(|e| e.into_inner());
        while let Ok(packet) = rx.pop() {
            if let Some(name) = ports.get(packet.port as usize) {
                let len = crate::midi::message_len(packet.data[0]);
                f(name, &packet.data[..len]);
            }
        }
    }
}

/// Sends the MIDI of one input port into the engine.
pub struct MidiPortInput {
    hub: Arc<Hub>,
    port: u16,
}

impl MidiPortInput {
    /// Pass on one channel message (anything else is ignored). Called from
    /// the port's own thread; it never waits on the audio thread.
    pub fn send(&self, message: &[u8]) {
        let Some(&status) = message.first() else {
            return;
        };
        if !(0x80..0xF0).contains(&status) {
            return;
        }
        let len = crate::midi::message_len(status);
        if message.len() < len {
            return;
        }
        let mut data = [0; 3];
        data[..len].copy_from_slice(&message[..len]);
        let mut tx = self.hub.tx.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(tx) = tx.as_mut() {
            if tx
                .push(MidiPacket {
                    port: self.port,
                    data,
                })
                .is_err()
            {
                self.hub.dropped.fetch_add(1, Ordering::Relaxed);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(filter: MidiFilter, transform: MidiTransform, messages: &[[u8; 3]]) -> Vec<[u8; 3]> {
        let mut state = RouteState::new();
        let mut out = Vec::new();
        for msg in messages {
            state.process(&filter, &transform, *msg, |m| out.push(m));
        }
        out
    }

    #[test]
    fn everything_passes_unchanged_by_default() {
        let messages = [
            [0x90, 60, 100],
            [0xA0, 60, 30],
            [0xB1, 7, 90],
            [0xC2, 5, 0],
            [0xD3, 40, 0],
            [0xE4, 0, 64],
            [0x80, 60, 20],
        ];
        assert_eq!(
            run(MidiFilter::default(), MidiTransform::default(), &messages),
            messages
        );
    }

    #[test]
    fn a_split_lets_through_a_range_of_notes() {
        let filter = MidiFilter {
            notes: ValueRange::new(0, 59),
            ..MidiFilter::default()
        };
        let out = run(
            filter,
            MidiTransform::default(),
            &[[0x90, 48, 90], [0x90, 60, 90], [0x80, 48, 0], [0x80, 60, 0]],
        );
        assert_eq!(out, [[0x90, 48, 90], [0x80, 48, 0]]);
    }

    #[test]
    fn a_layer_lets_through_a_range_of_velocities() {
        let filter = MidiFilter {
            velocities: ValueRange::new(100, 127),
            ..MidiFilter::default()
        };
        let out = run(
            filter,
            MidiTransform::default(),
            &[
                [0x90, 60, 60],
                [0x90, 62, 110],
                [0x80, 60, 0],
                [0x90, 62, 0],
            ],
        );
        // A note on with velocity 0 is a note off.
        assert_eq!(out, [[0x90, 62, 110], [0x80, 62, 0]]);
    }

    #[test]
    fn channels_and_kinds_are_filtered() {
        let mut filter = MidiFilter {
            channels: Channels::only(1),
            ..MidiFilter::default()
        };
        filter.kinds.set(MessageKind::PitchBend, false);
        let out = run(
            filter,
            MidiTransform::default(),
            &[[0x90, 60, 90], [0x91, 60, 90], [0xE1, 0, 64], [0xB1, 1, 3]],
        );
        assert_eq!(out, [[0x91, 60, 90], [0xB1, 1, 3]]);
    }

    #[test]
    fn controllers_are_filtered_renumbered_and_scaled() {
        let filter = MidiFilter {
            controllers: Controllers::parse("11").unwrap(),
            ..MidiFilter::default()
        };
        let transform = MidiTransform {
            controller: Some(1),
            controller_values: ValueRange::new(20, 100),
            ..MidiTransform::default()
        };
        let out = run(
            filter,
            transform,
            &[
                [0xB0, 11, 0],
                [0xB0, 11, 127],
                [0xB0, 11, 64],
                [0xB0, 7, 64],
            ],
        );
        assert_eq!(out, [[0xB0, 1, 20], [0xB0, 1, 100], [0xB0, 1, 60]]);
    }

    #[test]
    fn controller_values_can_be_turned_upside_down() {
        let transform = MidiTransform {
            controller_values: ValueRange::new(127, 0),
            ..MidiTransform::default()
        };
        let out = run(
            MidiFilter::default(),
            transform,
            &[[0xB0, 4, 0], [0xB0, 4, 127]],
        );
        assert_eq!(out, [[0xB0, 4, 127], [0xB0, 4, 0]]);
    }

    #[test]
    fn channel_mode_messages_are_not_scaled_or_renumbered() {
        let transform = MidiTransform {
            controller: Some(1),
            controller_values: ValueRange::new(0, 10),
            channel: Some(3),
            ..MidiTransform::default()
        };
        let out = run(MidiFilter::default(), transform, &[[0xB0, 123, 0]]);
        assert_eq!(out, [[0xB3, 123, 0]]);
    }

    #[test]
    fn velocities_are_scaled_and_never_zero() {
        let transform = MidiTransform {
            velocities: ValueRange::new(40, 80),
            ..MidiTransform::default()
        };
        assert_eq!(transform.velocity(1), 40);
        assert_eq!(transform.velocity(127), 80);
        assert_eq!(transform.velocity(64), 60);
        let fixed = MidiTransform {
            velocities: ValueRange::new(100, 100),
            ..MidiTransform::default()
        };
        assert_eq!(fixed.velocity(3), 100);
        let soft = MidiTransform {
            velocities: ValueRange::new(0, 0),
            ..MidiTransform::default()
        };
        assert_eq!(soft.velocity(90), 1);
    }

    #[test]
    fn notes_are_transposed_and_moved_to_a_channel() {
        let transform = MidiTransform {
            transpose: 12,
            channel: Some(9),
            ..MidiTransform::default()
        };
        let out = run(
            MidiFilter::default(),
            transform,
            &[
                [0x90, 60, 90],
                [0xA0, 60, 10],
                [0x80, 60, 0],
                [0x90, 120, 90],
            ],
        );
        // 120 + 12 is off the keyboard.
        assert_eq!(out, [[0x99, 72, 90], [0xA9, 72, 10], [0x89, 72, 0]]);
    }

    #[test]
    fn a_note_stops_where_it_started_after_the_route_changed() {
        let mut state = RouteState::new();
        let filter = MidiFilter::default();
        let mut out = Vec::new();
        let up = MidiTransform {
            transpose: 12,
            ..MidiTransform::default()
        };
        state.process(&filter, &up, [0x90, 60, 90], |m| out.push(m));
        // The transposition and the split change while the key is down.
        let narrow = MidiFilter {
            notes: ValueRange::new(0, 10),
            ..filter
        };
        state.process(&narrow, &MidiTransform::default(), [0x80, 60, 0], |m| {
            out.push(m)
        });
        assert_eq!(out, [[0x90, 72, 90], [0x80, 72, 0]]);
        // A note off for a note it never started passes nothing.
        out.clear();
        state.process(&filter, &up, [0x80, 61, 0], |m| out.push(m));
        assert!(out.is_empty());
    }

    #[test]
    fn a_note_struck_again_elsewhere_is_stopped_first() {
        let mut state = RouteState::new();
        let filter = MidiFilter::default();
        let mut out = Vec::new();
        state.process(&filter, &MidiTransform::default(), [0x90, 60, 90], |m| {
            out.push(m)
        });
        let up = MidiTransform {
            transpose: 1,
            ..MidiTransform::default()
        };
        state.process(&filter, &up, [0x90, 60, 90], |m| out.push(m));
        assert_eq!(out, [[0x90, 60, 90], [0x80, 60, 0], [0x90, 61, 90]]);
    }

    #[test]
    fn releasing_stops_notes_and_lifts_the_pedal() {
        let mut state = RouteState::new();
        let filter = MidiFilter::default();
        let transform = MidiTransform {
            channel: Some(2),
            ..MidiTransform::default()
        };
        let mut out = Vec::new();
        for msg in [[0x90, 60, 90], [0x90, 64, 90], [0xB0, 64, 127]] {
            state.process(&filter, &transform, msg, |m| out.push(m));
        }
        assert!(state.holding());
        out.clear();
        state.release_all(|m| out.push(m));
        assert_eq!(out, [[0x82, 60, 0], [0x82, 64, 0], [0xB2, 64, 0]]);
        assert!(!state.holding());
        // A pedal lifted by the player is not lifted again.
        state.process(&filter, &transform, [0xB0, 64, 127], |_| {});
        state.process(&filter, &transform, [0xB0, 64, 0], |_| {});
        out.clear();
        state.release_all(|m| out.push(m));
        assert!(out.is_empty());
    }

    #[test]
    fn muted_only_lets_go_of_what_it_started() {
        let mut state = RouteState::new();
        let filter = MidiFilter::default();
        let transform = MidiTransform {
            channel: Some(4),
            ..MidiTransform::default()
        };
        let mut out = Vec::new();
        for msg in [[0x90, 60, 90], [0xB0, 64, 127]] {
            state.process(&filter, &transform, msg, |m| out.push(m));
        }
        out.clear();
        for msg in [
            [0x90, 62, 90],
            [0xB0, 1, 30],
            [0xE0, 0, 70],
            [0x80, 62, 0],
            [0x80, 60, 10],
            [0xB0, 64, 0],
            [0xB0, 64, 0],
        ] {
            state.process_muted(&transform, msg, |m| out.push(m));
        }
        assert_eq!(out, [[0x84, 60, 10], [0xB4, 64, 0]]);
        assert!(!state.holding());
    }

    #[test]
    fn malformed_and_system_messages_pass_nothing() {
        let out = run(
            MidiFilter::default(),
            MidiTransform::default(),
            &[[0xF8, 0, 0], [0x90, 200, 1], [0x40, 1, 2]],
        );
        assert!(out.is_empty());
    }

    #[test]
    fn controller_lists_read_and_write_the_way_they_are_typed() {
        let set = Controllers::parse("1, 7 64-67,  10–9").unwrap();
        assert_eq!(
            set.iter().collect::<Vec<_>>(),
            [1, 7, 9, 10, 64, 65, 66, 67]
        );
        assert_eq!(set.to_text(), "1, 7, 9, 10, 64-67");
        assert!(Controllers::parse("128").is_err());
        assert!(Controllers::parse("x").is_err());
        assert!(Controllers::parse("").unwrap().is_empty());
    }

    #[test]
    fn routes_save_only_what_differs_from_the_defaults() {
        let route = MidiRoute::new(
            MidiRouteId(3),
            MidiSource::AllInputs,
            MidiDest::Plugin { slot: SlotId(7) },
        );
        let json = serde_json::to_string(&route).unwrap();
        assert_eq!(
            json,
            r#"{"id":3,"from":{"type":"all_inputs"},"to":{"type":"plugin","slot":7}}"#
        );
        assert_eq!(serde_json::from_str::<MidiRoute>(&json).unwrap(), route);

        let mut route = route;
        route.enabled = false;
        route.from = MidiSource::Port {
            name: "Keys".into(),
        };
        route.filter.channels = Channels::only(0);
        route.filter.kinds.set(MessageKind::PitchBend, false);
        route.filter.notes = ValueRange::new(0, 59);
        route.filter.controllers = Controllers::parse("1, 64").unwrap();
        route.transform.transpose = -12;
        route.transform.channel = Some(1);
        let json = serde_json::to_value(&route).unwrap();
        assert_eq!(json["enabled"], false);
        assert_eq!(json["filter"]["channels"], serde_json::json!([0]));
        assert_eq!(
            json["filter"]["kinds"],
            serde_json::json!(["notes", "aftertouch", "controllers", "program_changes"])
        );
        assert_eq!(json["filter"]["notes"], serde_json::json!([0, 59]));
        assert_eq!(json["filter"]["controllers"], serde_json::json!([1, 64]));
        assert_eq!(json["transform"]["transpose"], -12);
        assert!(json["filter"].get("velocities").is_none());
        assert_eq!(serde_json::from_value::<MidiRoute>(json).unwrap(), route);
    }

    #[test]
    fn notes_are_read_as_numbers_or_names() {
        assert_eq!(parse_note("60"), Some(60));
        assert_eq!(parse_note("C3"), Some(60));
        assert_eq!(parse_note("c#3"), Some(61));
        assert_eq!(parse_note("C♯3"), Some(61));
        assert_eq!(parse_note("Bb2"), Some(58));
        assert_eq!(parse_note("C-2"), Some(0));
        assert_eq!(parse_note("C−2"), Some(0));
        assert_eq!(parse_note("G8"), Some(127));
        assert_eq!(parse_note("G#8"), None);
        assert_eq!(parse_note("128"), None);
        assert_eq!(parse_note("H2"), None);
        assert_eq!(parse_note(""), None);
        for n in 0..128 {
            assert_eq!(parse_note(&note_name(n)), Some(n));
        }
    }

    #[test]
    fn notes_are_named_with_middle_c_as_c3() {
        assert_eq!(note_name(60), "C3");
        assert_eq!(note_name(0), "C-2");
        assert_eq!(note_name(61), "C♯3");
        assert_eq!(note_name(127), "G8");
    }

    #[test]
    fn filters_and_transforms_describe_themselves() {
        assert!(MidiFilter::default().describe().is_empty());
        assert!(MidiTransform::default().describe().is_empty());
        let mut filter = MidiFilter {
            channels: Channels::NONE,
            notes: ValueRange::new(0, 59),
            velocities: ValueRange::new(100, 127),
            controllers: Controllers::parse("1, 64-66").unwrap(),
            ..MidiFilter::default()
        };
        for channel in [0, 2, 3, 4] {
            filter.channels.set(channel, true);
        }
        filter.kinds.set(MessageKind::PitchBend, false);
        assert_eq!(
            filter.describe(),
            [
                "channels 1, 3–5",
                "no pitch bend",
                "keys C-2–B2",
                "velocities 100–127",
                "controllers 1, 64-66",
            ]
        );
        let mut notes_only = MidiFilter {
            kinds: Kinds::NONE,
            ..MidiFilter::default()
        };
        notes_only.kinds.set(MessageKind::Notes, true);
        assert_eq!(notes_only.describe(), ["Notes only"]);

        let transform = MidiTransform {
            transpose: -12,
            velocities: ValueRange::new(100, 100),
            controller_values: ValueRange::new(127, 0),
            controller: Some(11),
            channel: Some(1),
        };
        assert_eq!(
            transform.describe(),
            [
                "transposed −12",
                "velocity 100",
                "controller values 127–0",
                "as controller 11",
                "on channel 2",
            ]
        );
    }

    #[test]
    fn normalizing_keeps_values_within_midi() {
        let mut route = MidiRoute::new(
            MidiRouteId(1),
            MidiSource::AllInputs,
            MidiDest::Plugin { slot: SlotId(2) },
        );
        route.transform.transpose = 100;
        route.transform.velocities = ValueRange::new(0, 127);
        route.transform.controller = Some(121);
        route.transform.channel = Some(16);
        let route = route.normalized();
        assert_eq!(route.transform.transpose, MAX_TRANSPOSE);
        assert_eq!(route.transform.velocities, ValueRange::new(1, 127));
        assert_eq!(route.transform.controller, None);
        assert_eq!(route.transform.channel, None);
    }

    #[test]
    fn input_queues_carry_each_port_by_number() {
        let input = MidiInput::new();
        let keys = input.port("Keys");
        let pads = input.port("Pads");
        // Nothing is queued while no audio runs.
        keys.send(&[0x90, 60, 100]);
        let mut rx = input.connect();
        assert!(rx.pop().is_err());
        keys.send(&[0x90, 60, 100]);
        pads.send(&[0xC0, 3]);
        pads.send(&[0xF8]);
        pads.send(&[0x90, 60]);
        assert_eq!(
            rx.pop().unwrap(),
            MidiPacket {
                port: 0,
                data: [0x90, 60, 100]
            }
        );
        assert_eq!(
            rx.pop().unwrap(),
            MidiPacket {
                port: 1,
                data: [0xC0, 3, 0]
            }
        );
        assert!(rx.pop().is_err());
        assert_eq!(input.port_number("Pads"), 1);
        assert_eq!(input.port_number("Later"), 2);
        input.disconnect();
        keys.send(&[0x90, 60, 100]);
        assert!(rx.pop().is_err());
    }
}
