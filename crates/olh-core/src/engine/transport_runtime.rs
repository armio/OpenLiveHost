//! The engine's side of the transport: play, stop and the position plugins
//! are given, the time signature, following a MIDI beat clock, and tap
//! tempo's settings.

use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use super::Engine;
use crate::transport::{ClockFollower, MidiClockSettings, TapSettings, TimeSignature};

/// What the engine keeps about an incoming clock.
#[derive(Default)]
pub(crate) struct ClockRuntime {
    pub(crate) follower: ClockFollower,
    /// When the last tick from the source arrived.
    pub(crate) last_tick: Option<Instant>,
    /// Where the transport should be at the next tick, once a start or song
    /// position has said: keeps the transport in step with the clock.
    pub(crate) next_tick_beats: Option<f64>,
    /// Where the transport should be by the clock's last tick, checked once
    /// the ticks that arrived together have all been handled.
    pub(crate) check: Option<f64>,
}

/// How far the transport may drift from the clock before it is put back.
const DRIFT_BEATS: f64 = 0.25;

impl Engine {
    pub fn is_playing(&self) -> bool {
        self.shared.playing.load(Ordering::Relaxed)
    }

    /// Start the transport where it is.
    pub fn play(&mut self) {
        self.shared.playing.store(true, Ordering::Relaxed);
    }

    /// Stop the transport where it is.
    pub fn stop_transport(&mut self) {
        self.shared.playing.store(false, Ordering::Relaxed);
    }

    pub fn toggle_transport(&mut self) {
        if self.is_playing() {
            self.stop_transport();
        } else {
            self.play();
        }
    }

    /// Put the transport at a position, in quarter notes from zero (at
    /// most [`MAX_BEATS`](crate::transport::MAX_BEATS)).
    pub fn seek(&mut self, beats: f64) {
        // NaN means "no jump waiting" to the audio thread: never pass one on.
        let beats = if beats.is_nan() {
            0.0
        } else {
            beats.clamp(0.0, crate::transport::MAX_BEATS)
        };
        self.shared.seek.set(beats);
        // Without audio nothing takes it: show it there anyway.
        if self.link.is_none() {
            self.shared.beats.set(beats);
            self.shared.seek.set(f64::NAN);
        }
    }

    /// The transport back to the start.
    pub fn return_to_zero(&mut self) {
        self.seek(0.0);
    }

    /// Where the transport is, in quarter notes from zero.
    pub fn transport_beats(&self) -> f64 {
        let pending = self.shared.seek.get();
        if pending.is_nan() {
            self.shared.beats.get()
        } else {
            pending
        }
    }

    /// Where the transport is, as bar, beat and sixteenth.
    pub fn position_text(&self) -> String {
        self.time_signature.position_text(self.transport_beats())
    }

    pub fn time_signature(&self) -> TimeSignature {
        self.time_signature
    }

    pub fn set_time_signature(&mut self, signature: TimeSignature) {
        let signature = signature.sanitized();
        self.time_signature = signature;
        self.shared.time_sig.store(
            ((signature.num as u32) << 16) | signature.den as u32,
            Ordering::Relaxed,
        );
        self.modified = true;
    }

    pub fn midi_clock(&self) -> &MidiClockSettings {
        &self.midi_clock
    }

    pub fn set_midi_clock(&mut self, settings: MidiClockSettings) {
        if settings.source != self.midi_clock.source || !settings.sync {
            self.clock_state = ClockRuntime::default();
        }
        self.midi_clock = settings;
        self.update_beat_offset();
        self.modified = true;
    }

    /// Follow the clock, or stop following it.
    pub fn toggle_clock_sync(&mut self) {
        let mut settings = self.midi_clock.clone();
        settings.sync = !settings.sync;
        self.set_midi_clock(settings);
    }

    /// Whether a clock is arriving from the source now.
    pub fn clock_arriving(&self) -> bool {
        self.clock_state.last_tick.is_some_and(|at| {
            (self.clock)().saturating_duration_since(at) < Duration::from_millis(500)
        })
    }

    /// How far ahead of the clock plugins are told the transport is.
    pub(super) fn update_beat_offset(&mut self) {
        let offset = if self.midi_clock.sync {
            self.midi_clock.offset_ms / 1000.0 * self.tempo() / 60.0
        } else {
            0.0
        };
        self.shared.beat_offset.set(offset);
    }

    /// A MIDI real-time or song position message from a port, at
    /// `stamp_us` microseconds (from any start, steadily counting): the
    /// clock's ticks, start, continue, stop and song position. Ignored
    /// unless it comes from the clock source and following is on.
    pub fn handle_midi_realtime(&mut self, port: &str, bytes: &[u8], stamp_us: u64) {
        let settings = &self.midi_clock;
        if !settings.sync || settings.source.as_deref().is_some_and(|s| s != port) {
            return;
        }
        let transport = !settings.ignore_transport;
        let averaging = settings.averaging;
        match bytes {
            [0xF8, ..] => {
                self.clock_state.last_tick = Some((self.clock)());
                if let Some(bpm) = self.clock_state.follower.tick(stamp_us, averaging) {
                    // Round off the jitter a clock always has.
                    let bpm = (bpm * 100.0).round() / 100.0;
                    if (bpm - self.tempo()).abs() >= 0.01 {
                        self.set_tempo(bpm);
                    }
                }
                if transport && self.is_playing() {
                    if let Some(expected) = self.clock_state.next_tick_beats {
                        self.clock_state.next_tick_beats = Some(expected + 1.0 / 24.0);
                        self.clock_state.check = Some(expected);
                    }
                }
            }
            [0xFA, ..] if transport => {
                self.seek(0.0);
                self.clock_state.next_tick_beats = Some(0.0);
                self.play();
            }
            [0xFB, ..] if transport => {
                if self.clock_state.next_tick_beats.is_none() {
                    self.clock_state.next_tick_beats = Some(self.transport_beats());
                }
                self.play();
            }
            [0xFC, ..] if transport => self.stop_transport(),
            // Song position: sixteenth notes from the start.
            [0xF2, lsb, msb, ..] if transport => {
                let sixteenths = (*lsb as u32 & 0x7F) | ((*msb as u32 & 0x7F) << 7);
                let beats = sixteenths as f64 / 4.0;
                self.clock_state.next_tick_beats = Some(beats);
                self.seek(beats);
            }
            _ => {}
        }
    }

    /// Put the transport back in step with the clock if it has drifted:
    /// once a batch of ticks has been handled, so that ticks which waited
    /// in the queue are not taken for drift.
    pub(super) fn check_clock_drift(&mut self) {
        let Some(expected) = self.clock_state.check.take() else {
            return;
        };
        if self.is_playing() && (self.transport_beats() - expected).abs() > DRIFT_BEATS {
            self.seek(expected);
        }
    }

    pub fn tap_settings(&self) -> TapSettings {
        self.tap
    }

    pub fn set_tap_settings(&mut self, settings: TapSettings) {
        self.tap = TapSettings {
            average: settings.average.clamp(2, 16),
            ..settings
        };
        self.modified = true;
    }
}
