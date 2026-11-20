//! The top bar (session menu, engine status, tempo) and the status bar.

use eframe::egui::{Align, Button, DragValue, Label, Layout, MenuBar, RichText, Ui};
use olh_audio::StreamInfo;
use olh_core::{ControlTarget, EngineStats};

use super::{processing, theme, widgets, Action, UiState};

pub struct TopBarInfo<'a> {
    pub session_name: &'a str,
    pub modified: bool,
    pub stream: Option<&'a StreamInfo>,
    pub stats: EngineStats,
    pub xruns: u64,
    pub tempo: f64,
    /// Description of the target waiting for a MIDI message, if any.
    pub learning: Option<String>,
    pub midi_ports: usize,
}

pub fn top_bar(ui: &mut Ui, info: &TopBarInfo<'_>, state: &mut UiState, actions: &mut Vec<Action>) {
    MenuBar::new().ui(ui, |ui| {
        ui.menu_button("Session", |ui| {
            if ui.button("New").clicked() {
                actions.push(Action::NewSession);
                ui.close();
            }
            if ui.button("Open…").clicked() {
                actions.push(Action::OpenSession);
                ui.close();
            }
            ui.separator();
            if ui.button("Save").clicked() {
                actions.push(Action::SaveSession);
                ui.close();
            }
            if ui.button("Save as…").clicked() {
                actions.push(Action::SaveSessionAs);
                ui.close();
            }
        });
        ui.menu_button("Chain", |ui| {
            for (label, channels) in [
                ("Add mono chain", 1),
                ("Add stereo chain", 2),
                ("Add 4-channel chain", 4),
                ("Add 6-channel chain", 6),
                ("Add 8-channel chain", 8),
            ] {
                if ui.button(label).clicked() {
                    actions.push(Action::AddChain { channels });
                    ui.close();
                }
            }
        });
        ui.menu_button("Setup", |ui| {
            if ui.button("Audio device…").clicked() {
                state.show_audio_settings = true;
                ui.close();
            }
            if ui.button("Routing matrix…").clicked() {
                state.show_routing = true;
                ui.close();
            }
            if ui.button("MIDI control…").clicked() {
                state.show_mappings = true;
                ui.close();
            }
            ui.separator();
            if ui
                .checkbox(&mut state.show_timeline, "CPU timeline")
                .on_hover_text("A recording of DSP load over time, with dropouts and cues marked")
                .clicked()
            {
                ui.close();
            }
        });

        ui.separator();
        let title = if info.session_name.is_empty() {
            "Untitled"
        } else {
            info.session_name
        };
        ui.label(RichText::new(title).strong());
        if info.modified {
            widgets::dot(ui, theme::WARN).on_hover_text("Unsaved changes");
        }

        ui.separator();
        engine_status(ui, info, state);

        ui.separator();
        ui.label(RichText::new("TEMPO").small().color(theme::TEXT_DIM));
        let mut tempo = info.tempo;
        if ui
            .add(
                DragValue::new(&mut tempo)
                    .range(20.0..=400.0)
                    .speed(0.1)
                    .fixed_decimals(1),
            )
            .changed()
        {
            actions.push(Action::SetTempo(tempo));
        }
        let tap = ui
            .button("TAP")
            .on_hover_text("Tap the tempo · right-click to assign a MIDI control");
        tap.context_menu(|ui| {
            if ui.button("MIDI learn: tap tempo").clicked() {
                actions.push(Action::Learn(ControlTarget::TapTempo));
                ui.close();
            }
        });
        if tap.clicked() {
            actions.push(Action::TapTempo);
        }

        if let Some(target) = &info.learning {
            ui.separator();
            ui.label(
                RichText::new(format!("MIDI learn: move a control for {target}"))
                    .color(theme::WARN)
                    .strong(),
            );
            if ui.button("Cancel").clicked() {
                actions.push(Action::CancelLearn);
            }
        }
    });
}

fn engine_status(ui: &mut Ui, info: &TopBarInfo<'_>, state: &mut UiState) {
    let (dot, summary) = match info.stream {
        Some(stream) if info.stats.running => (
            theme::GOOD,
            format!(
                "{} · {} kHz · {} smp",
                stream.device_name,
                trim_float(stream.sample_rate / 1000.0),
                stream.buffer_size
            ),
        ),
        _ => (theme::DANGER, "audio stopped".to_string()),
    };
    widgets::dot(ui, dot);
    let device = ui.add(Button::new(summary).frame(false)).on_hover_ui(|ui| {
        if let Some(stream) = info.stream {
            ui.label(format!("{} in · {} out", stream.inputs, stream.outputs));
            ui.label(format!(
                "Hardware round trip: {:.1} ms",
                stream.round_trip_ms()
            ));
            ui.label(format!("MIDI inputs connected: {}", info.midi_ports));
        }
        ui.label(
            RichText::new("Click for audio settings")
                .small()
                .color(theme::TEXT_DIM),
        );
    });
    if device.clicked() {
        state.show_audio_settings = true;
    }
    // The peak the engine reports is the worst buffer since the last frame;
    // the readout holds on to it long enough to be seen.
    if widgets::load_bar(ui, info.stats.load, state.processing.peak_load()).clicked() {
        state.show_timeline = !state.show_timeline;
    }
    ui.label(
        RichText::new(format!("{:>3.0}%", info.stats.load * 100.0))
            .monospace()
            .small(),
    );
    let xrun_color = if info.xruns > 0 {
        theme::WARN
    } else {
        theme::TEXT_DIM
    };
    ui.label(
        RichText::new(format!("dropouts {}", info.xruns))
            .small()
            .color(xrun_color),
    )
    .on_hover_text("Times the audio device reported that processing was too slow");
}

fn trim_float(value: f64) -> String {
    let text = format!("{value:.1}");
    text.strip_suffix(".0").map(str::to_string).unwrap_or(text)
}

/// The status bar at the bottom of the window: the last message on the left,
/// the processing time on the right.
pub fn status_bar(ui: &mut Ui, message: &str, is_error: bool, state: &mut UiState) {
    ui.horizontal(|ui| {
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.label(
                RichText::new(concat!("OpenLiveHost ", env!("CARGO_PKG_VERSION")))
                    .small()
                    .color(theme::TEXT_DIM),
            );
            ui.separator();
            if processing::processing_time(ui, &state.processing).clicked() {
                state.show_timeline = !state.show_timeline;
            }
            ui.separator();
            // The message gets what is left, and is cut short rather than
            // pushing the figures out of the window.
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                let color = if is_error {
                    theme::DANGER
                } else {
                    theme::TEXT_DIM
                };
                ui.add(Label::new(RichText::new(message).small().color(color)).truncate())
                    .on_hover_text(message);
            });
        });
    });
}
