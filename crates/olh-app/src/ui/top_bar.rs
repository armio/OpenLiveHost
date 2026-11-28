//! The header (session, menus, status lights, tempo), the MIDI-learn notice
//! under it, and the status bar at the bottom of the window.

use olh_audio::{Latency, StreamInfo, NULL_DEVICE_ID};
use olh_core::layout::Shape;
use olh_core::{ControlTarget, EngineStats};

use super::kit::{self, Led, Pill};
use super::{processing, theme, widgets, Action, UiState, MONO_IN_HINT};

use gpui_kit::{AnyElement, IntoElement};

use crate::ui::act::Frame;

pub struct TopBarInfo<'a> {
    pub session_name: &'a str,
    /// File the session was last saved to or opened from.
    pub session_file: Option<String>,
    pub modified: bool,
    pub stream: Option<&'a StreamInfo>,
    pub stats: EngineStats,
    /// Dropouts since the count was last reset.
    pub xruns: u64,
    pub tempo: f64,
    /// Description of the target waiting for a MIDI message, if any.
    pub learning: Option<String>,
    pub midi_ports: usize,
    pub latency_compensation: bool,
    /// The snapshot recalled last, from anywhere.
    pub snapshot: Option<(olh_core::SnapshotId, String)>,
    /// Settings of one kind of plugin may be put on another.
    pub settings_across_kinds: bool,
    /// Agents and scripts may control the show.
    pub agent_control: bool,
    /// Quick Assign is on.
    pub quick_assign: bool,
    pub playing: bool,
    /// Where the transport is: `12.3.1`.
    pub position: String,
    pub time_signature: olh_core::transport::TimeSignature,
    /// Following a MIDI clock: on or off, from which input, whether one
    /// is arriving.
    pub clock: super::transport::ClockInfo<'a>,
}

/// The state of the audio device, as a light and a word.
pub fn audio_light(stream: Option<&StreamInfo>, running: bool) -> (Led, String) {
    match stream {
        Some(stream) if running && stream.device_id == NULL_DEVICE_ID => {
            (Led::Caution, "No device".to_string())
        }
        Some(stream) if running => (Led::On, shorten(&stream.device_name, 22)),
        _ => (Led::Alert, "Stopped".to_string()),
    }
}

/// The state of the processor: calm, busy, or out of time.
pub fn cpu_light(load: f32, peak: f32) -> Led {
    if load >= 0.8 || peak >= 1.0 {
        Led::Alert
    } else if load >= 0.5 || peak >= 0.75 {
        Led::Caution
    } else {
        Led::On
    }
}

/// `text` cut to `max` characters, with an ellipsis if anything was lost.
pub fn shorten(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        text.to_string()
    } else {
        let kept: String = text.chars().take(max.saturating_sub(1)).collect();
        format!("{}…", kept.trim_end())
    }
}

/// `48`, `44.1`: a sample rate in kHz.
fn kilohertz(rate: f64) -> String {
    let text = format!("{:.1}", rate / 1000.0);
    text.strip_suffix(".0").map(str::to_string).unwrap_or(text)
}

/// The header: session, menus, audio, processing and the transport.
pub fn header(info: &TopBarInfo<'_>, state: &mut UiState, f: &mut Frame) -> AnyElement {
    let _ = (info, state, f);
    crate::ui::kit::hint("Header (being ported to GPUI)").into_any_element()
}

/// The notice that MIDI learn is waiting for a control.
pub fn learn_notice(target: &str, f: &mut Frame) -> AnyElement {
    let _ = (target, f);
    crate::ui::kit::hint("MIDI learn (being ported to GPUI)").into_any_element()
}

/// The line along the bottom: the last message and the processing time.
pub fn status_bar(message: &str, is_error: bool, state: &mut UiState, f: &mut Frame) -> AnyElement {
    let _ = (message, is_error, state, f);
    crate::ui::kit::hint("Status bar (being ported to GPUI)").into_any_element()
}

/// What the audio device's latency is made of, each way: a small table of
/// its parts in frames and milliseconds. `id` keeps two tables apart.
pub fn latency_parts_grid(
    id: &str,
    input: Latency,
    output: Latency,
    sample_rate: f64,
) -> AnyElement {
    let _ = (id, input, output, sample_rate);
    crate::ui::kit::hint("Latency parts (being ported to GPUI)").into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stream(id: &str, name: &str) -> StreamInfo {
        StreamInfo {
            device_id: id.to_string(),
            device_name: name.to_string(),
            input_device: None,
            output_device: None,
            sample_rate: 48_000.0,
            buffer_size: 512,
            inputs: 2,
            outputs: 2,
            input_latency: Latency {
                buffer: 512,
                ..Latency::default()
            },
            output_latency: Latency {
                buffer: 512,
                ..Latency::default()
            },
            threads: 4,
        }
    }

    #[test]
    fn the_audio_light_says_what_can_be_heard() {
        let real = stream("AppleUSBAudioEngine:1", "Scarlett 18i20 USB");
        assert_eq!(
            audio_light(Some(&real), true),
            (Led::On, "Scarlett 18i20 USB".to_string())
        );
        // Running without a device is not the same as running.
        let null = stream(NULL_DEVICE_ID, "No audio device");
        assert_eq!(
            audio_light(Some(&null), true),
            (Led::Caution, "No device".to_string())
        );
        assert_eq!(audio_light(Some(&real), false).0, Led::Alert);
        assert_eq!(
            audio_light(None, false),
            (Led::Alert, "Stopped".to_string())
        );
    }

    #[test]
    fn the_cpu_light_warns_before_it_is_too_late() {
        assert_eq!(cpu_light(0.1, 0.2), Led::On);
        assert_eq!(cpu_light(0.55, 0.6), Led::Caution);
        // A calm average with one buffer close to the limit is worth a look.
        assert_eq!(cpu_light(0.1, 0.8), Led::Caution);
        assert_eq!(cpu_light(0.85, 0.9), Led::Alert);
        // A buffer that took longer than it lasts was late.
        assert_eq!(cpu_light(0.1, 1.0), Led::Alert);
    }

    #[test]
    fn long_device_names_are_cut_with_an_ellipsis() {
        assert_eq!(shorten("Built-in Output", 22), "Built-in Output");
        assert_eq!(
            shorten("Universal Audio Thunderbolt Apollo x8p", 22),
            "Universal Audio Thund…"
        );
        assert_eq!(shorten("Señal Móvil Ñandú 24×8", 10), "Señal Móv…");
        assert!(shorten("Universal Audio Thunderbolt", 22).chars().count() <= 22);
    }

    #[test]
    fn sample_rates_read_naturally() {
        assert_eq!(kilohertz(48_000.0), "48");
        assert_eq!(kilohertz(44_100.0), "44.1");
        assert_eq!(kilohertz(96_000.0), "96");
    }
}
