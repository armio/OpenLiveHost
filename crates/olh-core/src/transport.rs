//! Tempo and transport settings: the time signature, following an incoming
//! MIDI beat clock, and how tap tempo averages.

use std::collections::VecDeque;

use serde::{Deserialize, Serialize};

/// The furthest the transport goes, in beats: weeks of music at any tempo.
/// Positions are kept below it so that counting samples from it can never
/// overflow.
pub const MAX_BEATS: f64 = 10_000_000.0;

/// A time signature: `numerator / denominator`.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub struct TimeSignature {
    pub num: u16,
    pub den: u16,
}

impl Default for TimeSignature {
    fn default() -> Self {
        Self { num: 4, den: 4 }
    }
}

impl TimeSignature {
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }

    /// One the transport can use: 1–32 over 1, 2, 4, 8, 16 or 32.
    pub fn sanitized(self) -> Self {
        // Between two, the shorter note (3 becomes 4).
        let den = [32, 16, 8, 4, 2, 1]
            .into_iter()
            .min_by_key(|d| (*d as i32 - self.den as i32).abs())
            .unwrap_or(4);
        Self {
            num: self.num.clamp(1, 32),
            den,
        }
    }

    /// Quarter notes in a bar.
    pub fn bar_length(self) -> f64 {
        crate::plugin::Transport::bar_length(self.num, self.den)
    }

    /// A position in quarter notes as bar, beat and sixteenth, each from 1:
    /// `12.3.1`.
    pub fn position_text(self, beats: f64) -> String {
        let beats = beats.max(0.0);
        let bar = self.bar_length();
        let beat_length = 4.0 / self.den.max(1) as f64;
        let bars = (beats / bar).floor();
        let in_bar = beats - bars * bar;
        let beat = (in_bar / beat_length).floor();
        let sixteenth = ((in_bar - beat * beat_length) / 0.25).floor();
        format!(
            "{}.{}.{}",
            (bars as u64).saturating_add(1),
            (beat as u64).saturating_add(1),
            (sixteenth as u64).saturating_add(1)
        )
    }
}

impl std::fmt::Display for TimeSignature {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}/{}", self.num, self.den)
    }
}

fn twenty_four() -> u32 {
    24
}

/// Following an incoming MIDI beat clock.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct MidiClockSettings {
    /// The MIDI input the clock comes from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    /// Whether the tempo and transport follow it now.
    #[serde(default)]
    pub sync: bool,
    /// How far ahead of the clock plugins are told the transport is, in
    /// milliseconds: makes up for the time the signal takes through the
    /// system. Negative is behind.
    #[serde(default)]
    pub offset_ms: f64,
    /// Clock ticks (24 to a beat) the tempo is averaged over: more is
    /// steadier, fewer follows changes sooner.
    #[serde(default = "twenty_four")]
    pub averaging: u32,
    /// Follow the tempo only; start, stop and song position from the
    /// clock source are ignored.
    #[serde(default)]
    pub ignore_transport: bool,
}

impl Default for MidiClockSettings {
    fn default() -> Self {
        Self {
            source: None,
            sync: false,
            offset_ms: 0.0,
            averaging: 24,
            ignore_transport: false,
        }
    }
}

impl MidiClockSettings {
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

fn four() -> u8 {
    4
}

/// How tap tempo turns taps into a tempo.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub struct TapSettings {
    /// The last so many taps are averaged.
    #[serde(default = "four")]
    pub average: u8,
    /// The tempo changes only once that many taps have come; otherwise from
    /// the second tap on.
    #[serde(default)]
    pub wait: bool,
}

impl Default for TapSettings {
    fn default() -> Self {
        Self {
            average: 4,
            wait: false,
        }
    }
}

impl TapSettings {
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

/// Works out the tempo of a MIDI beat clock from when its ticks arrive.
#[derive(Debug, Default)]
pub struct ClockFollower {
    last: Option<u64>,
    intervals: VecDeque<u64>,
}

/// A tick later than this after the one before means the clock had stopped.
const CLOCK_GAP_US: u64 = 500_000;

impl ClockFollower {
    /// A tick arrived at `stamp_us` (microseconds, from any start). Returns
    /// the tempo, averaged over the last `averaging` ticks, once there are
    /// enough to tell.
    pub fn tick(&mut self, stamp_us: u64, averaging: u32) -> Option<f64> {
        let averaging = averaging.clamp(2, 192) as usize;
        if let Some(last) = self.last {
            let interval = stamp_us.saturating_sub(last);
            if interval == 0 || interval > CLOCK_GAP_US {
                self.intervals.clear();
            } else {
                self.intervals.push_back(interval);
                while self.intervals.len() > averaging {
                    self.intervals.pop_front();
                }
            }
        }
        self.last = Some(stamp_us);
        // A quarter of a beat is enough to start following.
        if self.intervals.len() < 6.min(averaging) {
            return None;
        }
        let mean = self.intervals.iter().sum::<u64>() as f64 / self.intervals.len() as f64;
        let bpm = 60_000_000.0 / (mean * 24.0);
        (20.0..=400.0).contains(&bpm).then_some(bpm)
    }

    pub fn reset(&mut self) {
        self.last = None;
        self.intervals.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn positions_read_as_bars_beats_and_sixteenths() {
        let four = TimeSignature::default();
        assert_eq!(four.position_text(0.0), "1.1.1");
        assert_eq!(four.position_text(5.25), "2.2.2");
        let six_eight = TimeSignature { num: 6, den: 8 };
        assert_eq!(six_eight.bar_length(), 3.0);
        assert_eq!(six_eight.position_text(3.5), "2.2.1");
        assert_eq!(
            TimeSignature { num: 99, den: 5 }.sanitized(),
            TimeSignature { num: 32, den: 4 }
        );
    }

    #[test]
    fn a_clock_gives_its_tempo_averaged() {
        let mut clock = ClockFollower::default();
        // 120 bpm: 24 ticks a beat, a beat every 500 ms.
        let tick = 500_000 / 24;
        let mut tempo = None;
        for n in 0..30u64 {
            tempo = clock.tick(n * tick, 24);
        }
        assert!((tempo.unwrap() - 120.0).abs() < 0.1, "{tempo:?}");
        // A gap means it stopped: following starts afresh.
        assert_eq!(clock.tick(30 * tick + 2_000_000, 24), None);
        // Jitter averages out.
        let mut clock = ClockFollower::default();
        let mut at = 0u64;
        for n in 0..48u64 {
            at += if n % 2 == 0 {
                tick + 2_000
            } else {
                tick - 2_000
            };
            tempo = clock.tick(at, 24);
        }
        assert!((tempo.unwrap() - 120.0).abs() < 0.5, "{tempo:?}");
    }
}
