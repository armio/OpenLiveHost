//! Floating windows: plugin parameters, audio settings, the routing matrix
//! and MIDI control assignments. MIDI routing has its own module, `midi`.

use olh_audio::{DeviceInfo, StreamInfo, StreamRequest, NULL_DEVICE_ID};
use olh_core::session::{Dest, Source};
use olh_core::{ControlTarget, Engine, MidiMapping, Route, SlotId, Timing};

use super::kit::{self, Kind, Led, Pill, Tone};
use super::{latency_text, theme, Action, ChainView, HardwareView, UiState};

use gpui_kit::{AnyElement, IntoElement};

use crate::ui::act::Frame;

/// `512 samples · 10.7 ms`: a buffer size with the time it lasts.
pub fn buffer_label(size: u32, sample_rate: f64) -> String {
    format!(
        "{size} samples · {:.1} ms",
        f64::from(size) / sample_rate.max(1.0) * 1000.0
    )
}

/// The sample rates every one of `devices` can run at, in order.
pub fn shared_rates(devices: &[&DeviceInfo]) -> Vec<f64> {
    let Some((first, rest)) = devices.split_first() else {
        return Vec::new();
    };
    first
        .sample_rates
        .iter()
        .copied()
        .filter(|rate| {
            rest.iter()
                .all(|d| d.sample_rates.iter().any(|r| (r - rate).abs() < 0.5))
        })
        .collect()
}

/// The buffer sizes every one of `devices` accepts, as a range.
pub fn shared_buffer_range(devices: &[&DeviceInfo]) -> (u32, u32) {
    if devices.is_empty() {
        return (16, 4096);
    }
    let low = devices
        .iter()
        .map(|d| d.buffer_size_range.0)
        .max()
        .unwrap_or(16);
    let high = devices
        .iter()
        .map(|d| d.buffer_size_range.1)
        .min()
        .unwrap_or(4096);
    (low, high.max(low))
}

/// How many cores audio runs on, in words.
pub fn cores_label(threads: usize) -> String {
    match threads {
        1 => "1 core".to_string(),
        n => format!("{n} cores"),
    }
}

/// A choice of cores in the audio settings.
pub fn cores_choice(threads: usize) -> String {
    match threads {
        1 => "1 core · one chain at a time".to_string(),
        n => cores_label(n),
    }
}

/// The automatic choice, saying what it comes to on this machine.
pub fn automatic_label(threads: usize, performance_cores: Option<usize>) -> String {
    match performance_cores {
        Some(p) if p == threads => format!(
            "Automatic · {threads} performance {}",
            if threads == 1 { "core" } else { "cores" }
        ),
        _ => format!("Automatic · {}", cores_label(threads)),
    }
}

/// One row or column of the routing matrix.
struct Port<T> {
    label: String,
    endpoint: T,
}

/// How tall the column headings of the matrix are when the longest name has
/// `longest` characters: room for it standing on end, within reason.
fn column_heading_height(longest: usize) -> f32 {
    (longest as f32 * 6.5 + 10.0).clamp(48.0, 124.0)
}

/// One crossing of the routing matrix.
struct Cell<'a> {
    connected: bool,
    from: &'a str,
    to: &'a str,
    /// Samples latency compensation holds the route back by.
    delay: u32,
    sample_rate: f64,
}

/// A compensation delay as a matrix cell writes it: `+0.35`, in
/// milliseconds.
pub fn delay_figure(samples: u32, sample_rate: f64) -> String {
    let text = latency_text(samples, sample_rate);
    format!("+{}", text.strip_suffix(" ms").unwrap_or(&text))
}

fn channel_suffix(channel: usize, channels: usize) -> String {
    match (channels, channel) {
        (1, _) => String::new(),
        (2, 0) => " L".to_string(),
        (2, 1) => " R".to_string(),
        (_, n) => format!(" {}", n + 1),
    }
}

/// Human-readable name of something a MIDI control can drive.
pub fn target_label(target: ControlTarget, engine: &Engine) -> String {
    let chain_name = |id| {
        engine
            .chain(id)
            .map_or("(removed chain)".to_string(), |c| c.name().to_string())
    };
    let slot_name = |id| {
        engine
            .slot(id)
            .map_or("(removed plugin)".to_string(), |s| s.name().to_string())
    };
    match target {
        ControlTarget::ChainInputGain { chain } => format!("{} input gain", chain_name(chain)),
        ControlTarget::ChainOutputGain { chain } => {
            format!("{} output gain", chain_name(chain))
        }
        ControlTarget::ChainMute { chain } => format!("{} mute", chain_name(chain)),
        ControlTarget::ChainBypass { chain } => format!("{} bypass", chain_name(chain)),
        ControlTarget::SlotBypass { slot } => format!("{} bypass", slot_name(slot)),
        ControlTarget::SlotOff { slot } => format!("{} on/off", slot_name(slot)),
        ControlTarget::SlotMute { slot } => format!("{} mute", slot_name(slot)),
        ControlTarget::ChainMidiMute { chain } => format!("{} MIDI mute", chain_name(chain)),
        ControlTarget::SlotMidiMute { slot } => format!("{} MIDI mute", slot_name(slot)),
        ControlTarget::Param { slot, param } => {
            format!("{} parameter {param}", slot_name(slot))
        }
        ControlTarget::RecallSnapshot { snapshot } => {
            let name = engine
                .snapshots()
                .iter()
                .find(|s| s.id == snapshot)
                .map_or("(removed)", |s| s.name.as_str());
            format!("recall “{name}”")
        }
        ControlTarget::GoCue { cue } => {
            let name = engine
                .cue(cue)
                .map_or("(removed)".to_string(), |(_, c)| c.title());
            format!("fire cue “{name}”")
        }
        ControlTarget::NextSnapshot => "next snapshot".to_string(),
        ControlTarget::PreviousSnapshot => "previous snapshot".to_string(),
        ControlTarget::UpdateSnapshot => "update the last snapshot".to_string(),
        ControlTarget::NextCue => "GO".to_string(),
        ControlTarget::PreviousCue => "Back".to_string(),
        ControlTarget::CueStepUp => "cue step up".to_string(),
        ControlTarget::CueStepDown => "cue step down".to_string(),
        ControlTarget::CueGoToTop => "cue list to the top".to_string(),
        ControlTarget::StopAllCues => "stop all cues".to_string(),
        ControlTarget::TapTempo => "tap tempo".to_string(),
        ControlTarget::TransportPlay => "start and stop the transport".to_string(),
        ControlTarget::TransportStop => "stop the transport".to_string(),
        ControlTarget::ReturnToZero => "return to zero".to_string(),
        ControlTarget::ClockSync => "follow the MIDI clock on and off".to_string(),
        ControlTarget::StopAllNotes => "stop all notes".to_string(),
    }
}

/// The generic parameter windows that are open.
pub fn param_windows(
    engine: &mut Engine,
    state: &mut UiState,
    f: &mut Frame,
) -> Vec<(usize, AnyElement)> {
    let _ = (engine, state, f);
    Vec::new()
}

/// The audio settings window, when open.
pub fn audio_settings_window(
    devices: &[DeviceInfo],
    request: &StreamRequest,
    stream: Option<&StreamInfo>,
    state: &mut UiState,
    f: &mut Frame,
) -> Option<(usize, AnyElement)> {
    let _ = (devices, request, stream, state, f);
    None
}

/// The routing matrix, when open.
pub fn routing_window(
    chains: &[ChainView],
    routes: &[Route],
    timing: &Timing,
    hardware: HardwareView,
    state: &mut UiState,
    f: &mut Frame,
) -> Option<(usize, AnyElement)> {
    let _ = (chains, routes, timing, hardware, state, f);
    None
}

/// The MIDI control window, when open.
pub fn mappings_window(
    mappings: &[(MidiMapping, String)],
    midi_ports: &[String],
    state: &mut UiState,
    f: &mut Frame,
) -> Option<(usize, AnyElement)> {
    let _ = (mappings, midi_ports, state, f);
    None
}

/// Which MIDI inputs the app listens to, or that there are none.
pub fn midi_inputs_notice(ports: &[String]) -> gpui_kit::Div {
    use gpui_kit::{ParentElement, Styled};
    use kit::{Led, Tone};
    if ports.is_empty() {
        kit::notice(
            Tone::Neutral,
            kit::column()
                .gap(gpui_kit::px(4.0))
                .child(
                    kit::text_row()
                        .child(kit::led(Led::Off))
                        .child(kit::strong("No MIDI inputs are connected")),
                )
                .child(kit::soft(
                    "A controller is picked up as soon as it is plugged in.",
                )),
        )
    } else {
        let heard = match ports.len() {
            1 => "Listening to 1 input".to_string(),
            n => format!("Listening to {n} inputs"),
        };
        kit::notice(
            Tone::Neutral,
            kit::column()
                .gap(gpui_kit::px(4.0))
                .child(
                    kit::text_row()
                        .child(kit::led(Led::On))
                        .child(kit::strong(heard)),
                )
                .child(kit::soft(ports.join(" · "))),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn core_counts_read_naturally() {
        assert_eq!(cores_label(1), "1 core");
        assert_eq!(cores_label(4), "4 cores");
        assert_eq!(cores_choice(1), "1 core · one chain at a time");
        assert_eq!(cores_choice(6), "6 cores");
        assert_eq!(
            automatic_label(4, Some(4)),
            "Automatic · 4 performance cores"
        );
        assert_eq!(
            automatic_label(1, Some(1)),
            "Automatic · 1 performance core"
        );
        // Capped below the performance cores, or no two kinds of core.
        assert_eq!(automatic_label(2, Some(4)), "Automatic · 2 cores");
        assert_eq!(automatic_label(8, None), "Automatic · 8 cores");
    }

    fn device(id: &str, rates: &[f64], buffers: (u32, u32)) -> DeviceInfo {
        DeviceInfo {
            id: id.into(),
            name: id.into(),
            inputs: 2,
            outputs: 2,
            sample_rates: rates.to_vec(),
            buffer_size_range: buffers,
            sample_rate: rates[0],
            buffer_size: buffers.0,
            is_default_input: false,
            is_default_output: false,
            input_latency: Default::default(),
            output_latency: Default::default(),
        }
    }

    #[test]
    fn two_devices_are_offered_what_both_can_do() {
        let mic = device("mic", &[44_100.0, 48_000.0], (16, 512));
        let speakers = device("speakers", &[48_000.0, 96_000.0], (64, 4096));
        assert_eq!(shared_rates(&[&mic, &speakers]), [48_000.0]);
        assert_eq!(shared_buffer_range(&[&mic, &speakers]), (64, 512));
        // One device offers all it has.
        assert_eq!(shared_rates(&[&speakers]), [48_000.0, 96_000.0]);
        assert_eq!(shared_buffer_range(&[&mic]), (16, 512));
        // Nothing in common is nothing, not a crash.
        let odd = device("odd", &[22_050.0], (8192, 8192));
        assert!(shared_rates(&[&mic, &odd]).is_empty());
        let (low, high) = shared_buffer_range(&[&mic, &odd]);
        assert!(low <= high);
        assert!(shared_rates(&[]).is_empty());
    }

    #[test]
    fn buffer_sizes_come_with_the_time_they_last() {
        assert_eq!(buffer_label(512, 48_000.0), "512 samples · 10.7 ms");
        assert_eq!(buffer_label(64, 44_100.0), "64 samples · 1.5 ms");
        // A rate of zero must not divide by zero.
        assert!(buffer_label(64, 0.0).starts_with("64 samples"));
    }

    #[test]
    fn matrix_headings_make_room_for_the_longest_name() {
        assert_eq!(column_heading_height(0), 48.0);
        assert!(column_heading_height(12) > column_heading_height(5));
        // A very long name is cut short rather than pushing the grid down.
        assert_eq!(column_heading_height(80), 124.0);
    }

    #[test]
    fn a_compensation_delay_fits_in_a_matrix_cell() {
        assert_eq!(delay_figure(16, 48_000.0), "+0.33");
        assert_eq!(delay_figure(2048, 44_100.0), "+46.4");
        assert_eq!(delay_figure(9600, 48_000.0), "+200");
        assert!(delay_figure(2048, 44_100.0).len() <= 5);
    }

    #[test]
    fn stereo_channels_are_called_left_and_right() {
        assert_eq!(channel_suffix(0, 1), "");
        assert_eq!(channel_suffix(0, 2), " L");
        assert_eq!(channel_suffix(1, 2), " R");
        assert_eq!(channel_suffix(3, 6), " 4");
    }
}
