//! Floating windows: plugin parameters, audio settings, the routing matrix
//! and MIDI control assignments. MIDI routing has its own module, `midi`.

use eframe::egui::{
    self, Align, ComboBox, Grid, Id, Label, Layout, RichText, Role, ScrollArea, Sense, Slider,
    Stroke, StrokeKind, Ui, WidgetInfo, Window,
};
use olh_audio::{DeviceInfo, StreamInfo, StreamRequest, NULL_DEVICE_ID};
use olh_core::session::{Dest, Source};
use olh_core::{ControlTarget, Engine, MidiMapping, Route, SlotId, Timing};

use super::kit::{self, Kind, Led, Pill, Tone};
use super::{latency_text, theme, Action, ChainView, HardwareView, UiState};

/// Generic parameter editors. These talk to the engine directly: every
/// visible parameter is read, and written when its control moves.
pub fn param_windows(
    ctx: &egui::Context,
    engine: &mut Engine,
    state: &mut UiState,
    actions: &mut Vec<Action>,
) {
    state
        .param_windows
        .retain(|w| w.open && engine.slot(w.slot).is_some());
    for (index, window) in state.param_windows.iter_mut().enumerate() {
        let slot = window.slot;
        // Cascade new windows so they neither stack exactly nor cover the
        // header.
        let offset = (index % 8) as f32 * 26.0;
        Window::new(&window.title)
            .id(Id::unique(("params", slot)))
            .open(&mut window.open)
            .collapsible(false)
            .default_pos([280.0 + offset, 110.0 + offset])
            .default_size([580.0, 480.0])
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.allocate_ui(egui::vec2(240.0, theme::CONTROL_HEIGHT), |ui| {
                        kit::search_field(ui, &mut window.filter, "Filter parameters");
                    });
                    ui.label(kit::hint(match window.params.len() {
                        1 => "1 parameter".to_string(),
                        n => format!("{n} parameters"),
                    }));
                });
                let needle = window.filter.trim().to_lowercase();
                let visible: Vec<_> = window
                    .params
                    .iter()
                    .filter(|p| !p.hidden || !needle.is_empty())
                    .filter(|p| needle.is_empty() || p.name.to_lowercase().contains(&needle))
                    .collect();
                if visible.is_empty() {
                    if needle.is_empty() {
                        kit::empty_state(
                            ui,
                            "No parameters",
                            "This plugin does not publish any parameters to the host.",
                        );
                    } else {
                        kit::empty_state(ui, "No parameters match", "Try fewer letters.");
                    }
                }
                let row_height = theme::ROW_HEIGHT;
                ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show_rows(ui, row_height, visible.len(), |ui, range| {
                        for param in &visible[range] {
                            param_row(ui, engine, slot, param, actions);
                        }
                    });
            });
    }
}

fn param_row(
    ui: &mut Ui,
    engine: &mut Engine,
    slot: SlotId,
    param: &olh_core::ParamInfo,
    actions: &mut Vec<Action>,
) {
    let Some(mut value) = engine.param_value(slot, param.id) else {
        return;
    };
    let target = ControlTarget::Param {
        slot,
        param: param.id,
    };
    ui.horizontal(|ui| {
        let name = ui
            .allocate_ui_with_layout(
                egui::vec2(160.0, theme::ROW_HEIGHT),
                Layout::left_to_right(Align::Center),
                |ui| {
                    ui.set_min_width(160.0);
                    ui.add(Label::new(&param.name).truncate().selectable(false))
                },
            )
            .inner
            .on_hover_text(&param.name);
        name.context_menu(|ui| param_menu(ui, engine, slot, param, target, actions));

        let mut changed = false;
        ui.add_enabled_ui(!param.read_only, |ui| {
            if param.steps == 1 {
                let mut on = value >= 0.5;
                if kit::check(ui, &mut on, "").changed() {
                    value = if on { 1.0 } else { 0.0 };
                    changed = true;
                }
            } else {
                let mut slider = Slider::new(&mut value, 0.0..=1.0).show_value(false);
                if param.steps > 1 {
                    slider = slider.step_by(1.0 / param.steps as f64);
                }
                ui.spacing_mut().slider_width = 180.0;
                // A round, solid thumb a finger can find, on a thin rail.
                ui.spacing_mut().interact_size.y = 34.0;
                let visuals = ui.visuals_mut();
                visuals.handle_shape = egui::style::HandleShape::Circle;
                visuals.widgets.inactive.bg_fill = theme::INK_SOFT;
                visuals.widgets.hovered.bg_fill = theme::INK;
                visuals.widgets.active.bg_fill = theme::INK;
                visuals.widgets.inactive.fg_stroke = Stroke::NONE;
                visuals.widgets.hovered.fg_stroke = Stroke::NONE;
                visuals.widgets.active.fg_stroke = Stroke::NONE;
                visuals.selection.bg_fill = theme::RING_LOUD;
                let response = ui.add(slider);
                changed = response.changed();
                if response.double_clicked() {
                    value = param.default;
                    changed = true;
                }
                response.context_menu(|ui| param_menu(ui, engine, slot, param, target, actions));
            }
        });
        if changed {
            // Touched by hand: Touch'n turn and Quick Assign follow it.
            engine.param_touched(slot, param.id);
            if let Err(err) = engine.set_param(slot, param.id, value) {
                log::warn!("could not set {}: {err}", param.name);
            }
        }
        let text = engine.param_text(slot, param.id, value);
        let unit = if param.unit.is_empty() {
            String::new()
        } else {
            format!(" {}", param.unit)
        };
        ui.label(kit::figure(format!("{text}{unit}")));
        if let Some(trigger) = engine.mapping_for(target) {
            ui.label(kit::caption("MIDI").color(theme::INK_SOFT))
                .on_hover_text(format!("Controlled by {}", trigger.label()));
        }
        // What a right-click offers, where a finger can reach it.
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let more = kit::icon_button(ui, kit::Icon::More, "Parameter actions");
            kit::menu(&more, |ui| {
                param_menu(ui, engine, slot, param, target, actions)
            });
        });
    });
}

fn param_menu(
    ui: &mut Ui,
    engine: &mut Engine,
    slot: SlotId,
    param: &olh_core::ParamInfo,
    target: ControlTarget,
    actions: &mut Vec<Action>,
) {
    if ui.button("Reset to default").clicked() {
        let _ = engine.set_param(slot, param.id, param.default);
        ui.close();
    }
    if ui.button("MIDI learn").clicked() {
        actions.push(Action::Learn(target));
        ui.close();
    }
    if let Some(trigger) = engine.mapping_for(target) {
        if ui
            .button(format!("Remove MIDI control ({})", trigger.label()))
            .clicked()
        {
            actions.push(Action::RemoveMapping(target));
            ui.close();
        }
    }
}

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

pub fn audio_settings_window(
    ctx: &egui::Context,
    devices: &[DeviceInfo],
    request: &StreamRequest,
    stream: Option<&StreamInfo>,
    state: &mut UiState,
    actions: &mut Vec<Action>,
) {
    if !state.show_audio_settings {
        return;
    }
    let mut open = true;
    Window::new("Audio device")
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .default_pos([300.0, 100.0])
        .default_width(420.0)
        .show(ctx, |ui| {
            ui.set_width(420.0);
            let draft = &mut state.audio_draft;
            // The draft starts out as what is running: the device each way,
            // or none.
            if draft.input.is_none() && draft.output.is_none() {
                let running = |device: Option<&olh_audio::DeviceRef>| {
                    Some(device.map_or(NULL_DEVICE_ID.to_string(), |d| d.id.clone()))
                };
                draft.input = request
                    .input
                    .clone()
                    .or_else(|| running(stream.and_then(|s| s.input_device.as_ref())));
                draft.output = request
                    .output
                    .clone()
                    .or_else(|| running(stream.and_then(|s| s.output_device.as_ref())));
                draft.sample_rate = request.sample_rate.or(stream.map(|s| s.sample_rate));
                draft.buffer_size = request.buffer_size.or(stream.map(|s| s.buffer_size));
                draft.threads = request.threads;
            }
            let find = |id: &Option<String>| {
                devices
                    .iter()
                    .find(|d| Some(&d.id) == id.as_ref() && d.id != NULL_DEVICE_ID)
            };
            let (input_device, output_device) = (find(&draft.input), find(&draft.output));
            let null_device = devices.iter().find(|d| d.id == NULL_DEVICE_ID);
            let chosen: Vec<&DeviceInfo> = match (input_device, output_device) {
                (None, None) => null_device.into_iter().collect(),
                (a, b) => a.into_iter().chain(b).collect(),
            };
            let rates = shared_rates(&chosen);
            let buffer_range = shared_buffer_range(&chosen);

            match stream {
                Some(stream) if stream.device_id == NULL_DEVICE_ID => {
                    kit::notice(ui, Tone::Caution, |ui| {
                        kit::text_row(ui, |ui| {
                            kit::led(ui, Led::Caution);
                            ui.label(kit::strong("No audio device is open"));
                        });
                        ui.label(
                            RichText::new(
                                "The session runs, but nothing is heard. Choose a device \
                                 below and press Apply.",
                            )
                            .color(theme::INK_SOFT),
                        );
                    });
                }
                Some(stream) => {
                    kit::notice(ui, Tone::Neutral, |ui| {
                        kit::text_row(ui, |ui| {
                            kit::led(ui, Led::On);
                            ui.label(kit::strong(&stream.device_name));
                        });
                        ui.label(
                            RichText::new(format!(
                                "{} Hz · {} · {} in / {} out · round trip {:.1} ms · {}",
                                stream.sample_rate,
                                buffer_label(stream.buffer_size, stream.sample_rate),
                                stream.inputs,
                                stream.outputs,
                                stream.round_trip_ms(),
                                cores_label(stream.threads)
                            ))
                            .color(theme::INK_SOFT),
                        );
                    });
                }
                None => {
                    kit::notice(ui, Tone::Alert, |ui| {
                        kit::text_row(ui, |ui| {
                            kit::led(ui, Led::Alert);
                            ui.label(kit::strong("Audio is stopped"));
                        });
                    });
                }
            }
            ui.add_space(8.0);

            kit::section(ui, "Settings", |ui| {
                Grid::new("audio-settings")
                    .num_columns(2)
                    .spacing([16.0, 10.0])
                    .show(ui, |ui| {
                        for (label, salt, inputs) in
                            [("Input", "input", true), ("Output", "output", false)]
                        {
                            ui.label(label);
                            let current = if inputs { &draft.input } else { &draft.output };
                            let shown = match find(current) {
                                Some(device) => device.name.clone(),
                                None => "None".to_string(),
                            };
                            let mut picked: Option<String> = None;
                            ComboBox::from_id_salt(salt)
                                .width(270.0)
                                .selected_text(shown)
                                .show_ui(ui, |ui| {
                                    let none = current.as_deref() == Some(NULL_DEVICE_ID)
                                        || find(current).is_none();
                                    if ui
                                        .selectable_label(none, "None")
                                        .on_hover_text(if inputs {
                                            "No inputs: chains are fed by generators only"
                                        } else {
                                            "No outputs: nothing is heard"
                                        })
                                        .clicked()
                                    {
                                        picked = Some(NULL_DEVICE_ID.to_string());
                                    }
                                    for device in devices.iter().filter(|d| {
                                        d.id != NULL_DEVICE_ID
                                            && if inputs { d.inputs > 0 } else { d.outputs > 0 }
                                    }) {
                                        let channels = if inputs {
                                            device.inputs
                                        } else {
                                            device.outputs
                                        };
                                        let label = format!(
                                            "{}   ·   {channels} {}",
                                            device.name,
                                            if inputs { "in" } else { "out" }
                                        );
                                        if ui
                                            .selectable_label(
                                                current.as_ref() == Some(&device.id),
                                                label,
                                            )
                                            .clicked()
                                        {
                                            picked = Some(device.id.clone());
                                        }
                                    }
                                });
                            if let Some(id) = picked {
                                if inputs {
                                    draft.input = Some(id);
                                } else {
                                    draft.output = Some(id);
                                }
                                // Keep the rate if the devices now chosen can
                                // all run at it, else take one they can.
                                let chosen: Vec<&DeviceInfo> =
                                    [find(&draft.input), find(&draft.output)]
                                        .into_iter()
                                        .flatten()
                                        .collect();
                                let rates = shared_rates(&chosen);
                                if !draft
                                    .sample_rate
                                    .is_some_and(|r| rates.iter().any(|s| (s - r).abs() < 0.5))
                                {
                                    let clock = find(&draft.output).or(find(&draft.input));
                                    draft.sample_rate = clock
                                        .map(|d| d.sample_rate)
                                        .filter(|r| rates.iter().any(|s| (s - r).abs() < 0.5))
                                        .or_else(|| rates.first().copied());
                                }
                            }
                            ui.end_row();
                        }

                        ui.label("Sample rate");
                        ComboBox::from_id_salt("sample-rate")
                            .width(270.0)
                            .selected_text(
                                draft
                                    .sample_rate
                                    .map_or("Choose a rate".to_string(), |r| format!("{r:.0} Hz")),
                            )
                            .show_ui(ui, |ui| {
                                for rate in &rates {
                                    if ui
                                        .selectable_label(
                                            draft
                                                .sample_rate
                                                .is_some_and(|r| (r - rate).abs() < 0.5),
                                            format!("{rate:.0} Hz"),
                                        )
                                        .clicked()
                                    {
                                        draft.sample_rate = Some(*rate);
                                    }
                                }
                                if rates.is_empty() {
                                    ui.label(kit::hint("These two devices share no sample rate"));
                                }
                            });
                        ui.end_row();

                        ui.label("Buffer size");
                        ui.vertical(|ui| {
                            let range = buffer_range;
                            let rate = draft.sample_rate.unwrap_or(48_000.0).max(1.0);
                            ComboBox::from_id_salt("buffer-size")
                                .width(270.0)
                                .selected_text(
                                    draft.buffer_size.map_or("Choose a size".to_string(), |b| {
                                        buffer_label(b, rate)
                                    }),
                                )
                                .show_ui(ui, |ui| {
                                    for size in [16_u32, 32, 64, 128, 256, 512, 1024, 2048, 4096] {
                                        if size < range.0 || size > range.1 {
                                            continue;
                                        }
                                        if ui
                                            .selectable_label(
                                                draft.buffer_size == Some(size),
                                                buffer_label(size, rate),
                                            )
                                            .clicked()
                                        {
                                            draft.buffer_size = Some(size);
                                        }
                                    }
                                });
                            ui.label(kit::hint(
                                "Smaller is less latency and less time to process each buffer.",
                            ));
                        });
                        ui.end_row();

                        ui.label("Cores");
                        ui.vertical(|ui| {
                            let automatic = olh_audio::cores::automatic_threads();
                            let performance = olh_audio::cores::performance_cores();
                            let automatic_text = automatic_label(automatic, performance);
                            ComboBox::from_id_salt("cores")
                                .width(270.0)
                                .selected_text(match draft.threads {
                                    None => automatic_text.clone(),
                                    Some(n) => cores_choice(n),
                                })
                                .show_ui(ui, |ui| {
                                    if ui
                                        .selectable_label(draft.threads.is_none(), automatic_text)
                                        .clicked()
                                    {
                                        draft.threads = None;
                                    }
                                    for n in 1..=olh_audio::cores::max_threads() {
                                        if ui
                                            .selectable_label(
                                                draft.threads == Some(n),
                                                cores_choice(n),
                                            )
                                            .clicked()
                                        {
                                            draft.threads = Some(n);
                                        }
                                    }
                                });
                            ui.add(
                                Label::new(kit::hint(if performance.is_some() {
                                    "Chains that do not feed each other are processed at \
                                     the same time, each on a core of its own. Automatic \
                                     uses one per performance core."
                                } else {
                                    "Chains that do not feed each other are processed at \
                                     the same time, each on a core of its own."
                                }))
                                .wrap(),
                            );
                        });
                        ui.end_row();
                    });
            });

            if input_device.is_some() || output_device.is_some() {
                let rate = draft
                    .sample_rate
                    .or(output_device.or(input_device).map(|d| d.sample_rate))
                    .unwrap_or(48_000.0);
                let buffer = draft
                    .buffer_size
                    .or(output_device.or(input_device).map(|d| d.buffer_size))
                    .unwrap_or(512);
                // What is running is what the driver reported when it
                // started; anything else is worked out from what it reports
                // now, with the buffer chosen above. Each direction is its
                // own device's.
                let id_of = |d: Option<&olh_audio::DeviceRef>| {
                    d.map_or(NULL_DEVICE_ID.to_string(), |d| d.id.clone())
                };
                let running = stream.filter(|s| {
                    Some(id_of(s.input_device.as_ref())) == draft.input
                        && Some(id_of(s.output_device.as_ref())) == draft.output
                        && s.buffer_size == buffer
                        && (s.sample_rate - rate).abs() < 0.5
                });
                let (input, output) = match running {
                    Some(s) => (s.input_latency, s.output_latency),
                    None => (
                        input_device
                            .map_or_else(Default::default, |d| d.input_latency.with_buffer(buffer)),
                        output_device.map_or_else(Default::default, |d| {
                            d.output_latency.with_buffer(buffer)
                        }),
                    ),
                };
                let round_trip = f64::from(input.total() + output.total()) / rate.max(1.0) * 1000.0;
                kit::section(ui, "Latency", |ui| {
                    ui.label(
                        RichText::new(format!("Round trip {round_trip:.2} ms"))
                            .font(theme::mono_medium(theme::SIZE_BODY))
                            .color(theme::INK),
                    );
                    ui.scope(|ui| {
                        super::top_bar::latency_parts_grid(
                            ui,
                            "audio-latency",
                            input,
                            output,
                            rate,
                        );
                    });
                    ui.add(
                        Label::new(kit::hint(if running.is_some() {
                            "As the driver reports it. Plugins add to this; each chain says \
                             how much."
                        } else {
                            "With the settings above, from what the driver reports now. \
                             Plugins add to this."
                        }))
                        .wrap(),
                    );
                });
            }

            let two_devices = matches!(
                (input_device, output_device),
                (Some(a), Some(b)) if a.id != b.id
            );
            ui.add(
                Label::new(kit::hint(if two_devices {
                    "Two devices: they run together, clocked by the output, with the input \
                     kept in step with it. Keeping in step can add a little latency the \
                     figures above do not show; one interface for both is best for a show."
                } else {
                    "Input and output can be different devices: they are combined while \
                     audio runs, clocked by the output."
                }))
                .wrap(),
            );
            ui.add_space(10.0);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if Pill::new("Apply")
                    .kind(Kind::Signal)
                    .min_width(88.0)
                    .show(ui)
                    .on_hover_text("Restart audio with these settings. Sound stops for a moment.")
                    .clicked()
                {
                    actions.push(Action::ApplyAudioSettings(StreamRequest {
                        input: draft.input.clone(),
                        output: draft.output.clone(),
                        sample_rate: draft.sample_rate,
                        buffer_size: draft.buffer_size,
                        threads: draft.threads,
                    }));
                }
                if Pill::new("Refresh devices")
                    .show(ui)
                    .on_hover_text("Look again for devices that were plugged in or removed")
                    .clicked()
                {
                    actions.push(Action::RefreshDevices);
                }
            });
        });
    if !open {
        state.show_audio_settings = false;
        state.audio_draft = Default::default();
    }
}

/// One row or column of the routing matrix.
struct Port<T> {
    label: String,
    endpoint: T,
}

pub fn routing_window(
    ctx: &egui::Context,
    chains: &[ChainView],
    routes: &[Route],
    timing: &Timing,
    hardware: HardwareView,
    state: &mut UiState,
    actions: &mut Vec<Action>,
) {
    if !state.show_routing {
        return;
    }
    let mut sources: Vec<Port<Source>> = (0..hardware.inputs)
        .map(|ch| Port {
            label: format!("In {}", ch + 1),
            endpoint: Source::Hardware { channel: ch as u32 },
        })
        .collect();
    let mut destinations: Vec<Port<Dest>> = Vec::new();
    for chain in chains {
        for ch in 0..chain.channels {
            let suffix = channel_suffix(ch, chain.channels);
            sources.push(Port {
                label: format!("{}{suffix}", chain.name),
                endpoint: Source::Chain {
                    chain: chain.id,
                    channel: ch as u32,
                },
            });
        }
        // A mono in, stereo out chain takes one channel in.
        for ch in 0..chain.input_channels {
            let suffix = channel_suffix(ch, chain.input_channels);
            destinations.push(Port {
                label: format!("{}{suffix}", chain.name),
                endpoint: Dest::Chain {
                    chain: chain.id,
                    channel: ch as u32,
                },
            });
        }
    }
    // A plugin's sidechain is a destination like any other.
    for chain in chains {
        for slot in &chain.slots {
            for ch in 0..slot.sidechain_inputs {
                let suffix = channel_suffix(ch, slot.sidechain_inputs);
                destinations.push(Port {
                    label: format!("{} key{suffix}", slot.name),
                    endpoint: Dest::Sidechain {
                        slot: slot.id,
                        channel: ch as u32,
                    },
                });
            }
        }
    }
    destinations.extend((0..hardware.outputs).map(|ch| Port {
        label: format!("Out {}", ch + 1),
        endpoint: Dest::Hardware { channel: ch as u32 },
    }));
    // The chain a destination belongs to: a chain cannot feed itself, nor
    // key one of its own plugins.
    let owner = |dest: Dest| match dest {
        Dest::Chain { chain, .. } => Some(chain),
        Dest::Sidechain { slot, .. } => chains
            .iter()
            .find(|c| c.slots.iter().any(|s| s.id == slot))
            .map(|c| c.id),
        Dest::Hardware { .. } => None,
    };

    let mut open = state.show_routing;
    Window::new("Routing matrix")
        .open(&mut open)
        .collapsible(false)
        .default_pos([200.0, 80.0])
        .default_size([820.0, 520.0])
        .show(ctx, |ui| {
            ui.add(
                Label::new(kit::hint(
                    "Rows are sources, columns are destinations. Several sources into one \
                     destination are summed. Chain outputs are taken after the output \
                     gain. A key is a plugin's sidechain. A figure under a light is how \
                     many milliseconds latency compensation holds that route back.",
                ))
                .wrap(),
            );
            if sources.is_empty() || destinations.is_empty() {
                kit::empty_state(
                    ui,
                    "Nothing to route yet",
                    "Add a chain, or open an audio device with inputs and outputs.",
                );
                return;
            }
            ScrollArea::both()
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    Grid::new("routing-matrix")
                        .spacing([4.0, 4.0])
                        .show(ui, |ui| {
                            ui.label(kit::caption("From ↓  To →"));
                            // Column names stand on end, so every column
                            // is exactly as wide as the cell to press.
                            let longest = destinations
                                .iter()
                                .map(|d| d.label.chars().count())
                                .max()
                                .unwrap_or(0);
                            let height = column_heading_height(longest);
                            for destination in &destinations {
                                column_heading(ui, &destination.label, height);
                            }
                            ui.end_row();
                            for source in &sources {
                                ui.label(
                                    RichText::new(&source.label)
                                        .size(theme::SIZE_SMALL)
                                        .color(theme::INK_SOFT),
                                );
                                for destination in &destinations {
                                    let (from, to) = (source.endpoint, destination.endpoint);
                                    let same_chain = matches!(
                                        from,
                                        Source::Chain { chain, .. } if owner(to) == Some(chain)
                                    );
                                    if same_chain {
                                        ui.allocate_exact_size(
                                            egui::Vec2::splat(theme::TOUCH),
                                            Sense::hover(),
                                        );
                                        continue;
                                    }
                                    let connected =
                                        routes.iter().any(|r| r.from == from && r.to == to);
                                    let delay = if connected {
                                        timing.route_delay(from, to)
                                    } else {
                                        0
                                    };
                                    let cell = Cell {
                                        connected,
                                        from: &source.label,
                                        to: &destination.label,
                                        delay,
                                        sample_rate: hardware.sample_rate,
                                    };
                                    if route_cell(ui, cell) {
                                        actions.push(Action::ToggleRoute(from, to));
                                    }
                                }
                                ui.end_row();
                            }
                        });
                });
        });
    state.show_routing = open;
}

/// How tall the column headings of the matrix are when the longest name has
/// `longest` characters: room for it standing on end, within reason.
fn column_heading_height(longest: usize) -> f32 {
    (longest as f32 * 6.5 + 10.0).clamp(48.0, 124.0)
}

/// The name of a matrix column, written upwards over its cells.
fn column_heading(ui: &mut Ui, label: &str, height: f32) {
    let (rect, response) = ui.allocate_exact_size(egui::vec2(theme::TOUCH, height), Sense::hover());
    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        let galley = kit::truncated(
            painter,
            label,
            egui::FontId::proportional(theme::SIZE_SMALL),
            theme::INK_SOFT,
            height - 6.0,
        );
        // Turned a quarter: it starts at the bottom of the cell and reads up.
        let start = egui::pos2(rect.center().x - galley.size().y / 2.0, rect.bottom() - 2.0);
        painter.add(
            egui::epaint::TextShape::new(start, galley, theme::INK_SOFT)
                .with_angle(-std::f32::consts::FRAC_PI_2),
        );
    }
    response.on_hover_text(label);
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

/// One crossing in the matrix: lit when the route exists, with the delay
/// latency compensation gives it under the light. Returns true when it was
/// pressed.
fn route_cell(ui: &mut Ui, cell: Cell<'_>) -> bool {
    let Cell {
        connected,
        from,
        to,
        delay,
        sample_rate,
    } = cell;
    let (rect, response) = ui.allocate_exact_size(egui::Vec2::splat(theme::TOUCH), Sense::click());
    let name = format!("{from} to {to}");
    response.widget_info(|| WidgetInfo::selected(Role::CheckBox, true, connected, &name));
    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        let cell = rect;
        let hovered = response.hovered();
        painter.rect_filled(
            cell,
            8.0,
            if response.is_pointer_button_down_on() {
                theme::RING
            } else if hovered {
                theme::ROW_HOVER
            } else {
                theme::ROW_QUIET
            },
        );
        if response.has_focus() {
            painter.rect_stroke(
                cell,
                8.0,
                Stroke::new(1.5, theme::SIGNAL),
                StrokeKind::Inside,
            );
        }
        if connected && delay > 0 {
            kit::paint_led(ui, rect.center() - egui::vec2(0.0, 7.0), Led::On);
            ui.painter().text(
                rect.center() + egui::vec2(0.0, 9.0),
                egui::Align2::CENTER_CENTER,
                delay_figure(delay, sample_rate),
                theme::mono(theme::SIZE_MIN),
                theme::INK_SOFT,
            );
        } else if connected {
            kit::paint_led(ui, rect.center(), Led::On);
        } else if hovered {
            ui.painter()
                .circle_stroke(rect.center(), 3.5, Stroke::new(1.5, theme::INK_QUIET));
        }
    }
    response
        .on_hover_text(match (connected, delay) {
            (true, 0) => format!("{from} → {to} · press to disconnect"),
            (true, _) => format!(
                "{from} → {to}, held back {} to meet the slower signals there · press to \
                 disconnect",
                latency_text(delay, sample_rate)
            ),
            (false, _) => format!("Connect {from} → {to}"),
        })
        .clicked()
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

/// Which MIDI inputs are connected: a light and their names.
pub fn midi_inputs_notice(ui: &mut Ui, ports: &[String]) {
    if ports.is_empty() {
        kit::notice(ui, Tone::Neutral, |ui| {
            kit::text_row(ui, |ui| {
                kit::led(ui, Led::Off);
                ui.label(kit::strong("No MIDI inputs are connected"));
            });
            ui.label(
                RichText::new("A controller is picked up as soon as it is plugged in.")
                    .color(theme::INK_SOFT),
            );
        });
    } else {
        kit::notice(ui, Tone::Neutral, |ui| {
            kit::text_row(ui, |ui| {
                kit::led(ui, Led::On);
                ui.label(kit::strong(match ports.len() {
                    1 => "Listening to 1 input".to_string(),
                    n => format!("Listening to {n} inputs"),
                }));
            });
            ui.add(Label::new(RichText::new(ports.join(" · ")).color(theme::INK_SOFT)).wrap());
        });
    }
}

pub fn mappings_window(
    ctx: &egui::Context,
    mappings: &[(MidiMapping, String)],
    midi_ports: &[String],
    state: &mut UiState,
    actions: &mut Vec<Action>,
) {
    if !state.show_mappings {
        return;
    }
    let mut open = state.show_mappings;
    Window::new("MIDI control")
        .open(&mut open)
        .collapsible(false)
        .default_pos([320.0, 120.0])
        .default_size([520.0, 560.0])
        .show(ctx, |ui| {
            // One scroll for it all, so the list of controls, whose
            // transforms open in place, can use the whole window.
            ScrollArea::vertical()
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    mappings_contents(ui, mappings, midi_ports, actions)
                });
        });
    state.show_mappings = open;
}

fn mappings_contents(
    ui: &mut Ui,
    mappings: &[(MidiMapping, String)],
    midi_ports: &[String],
    actions: &mut Vec<Action>,
) {
    midi_inputs_notice(ui, midi_ports);
    ui.add_space(8.0);

    kit::section(ui, "Assign a control", |ui| {
        ui.add(
            Label::new(RichText::new(
                "Choose MIDI learn in the menu of a chain, gain, plugin, parameter, \
                         snapshot or cue, then move the control. These have no menu of \
                         their own:",
            ))
            .wrap(),
        );
        ui.horizontal_wrapped(|ui| {
            for (label, target) in [
                ("GO", ControlTarget::NextCue),
                ("Back", ControlTarget::PreviousCue),
                ("Tap tempo", ControlTarget::TapTempo),
                ("Play/stop", ControlTarget::TransportPlay),
                ("Return to zero", ControlTarget::ReturnToZero),
                ("Clock sync", ControlTarget::ClockSync),
                ("Stop all notes", ControlTarget::StopAllNotes),
            ] {
                if Pill::new(label).show(ui).clicked() {
                    actions.push(Action::Learn(target));
                }
            }
        });
    });

    ui.label(kit::caption(match mappings.len() {
        0 => "Assigned controls".to_string(),
        n => format!("Assigned controls · {n}"),
    }));
    ui.add_space(2.0);
    if mappings.is_empty() {
        kit::empty_state(
            ui,
            "No controls assigned yet",
            "Assigned controls are saved with the session.",
        );
    }
    ui.spacing_mut().item_spacing.y = 4.0;
    for (mapping, label) in mappings {
        kit::row_frame(false, false).show(ui, |ui| {
            ui.push_id(mapping.target, |ui| {
                ui.horizontal(|ui| {
                    ui.set_height(theme::ROW_HEIGHT);
                    ui.allocate_ui_with_layout(
                        egui::vec2(150.0, 18.0),
                        Layout::left_to_right(Align::Center),
                        |ui| {
                            ui.set_min_width(150.0);
                            ui.label(kit::figure(mapping.trigger.label()))
                        },
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if Pill::new("Remove")
                            .kind(Kind::Ghost)
                            .show(ui)
                            .on_hover_text("Stop this control from driving it")
                            .clicked()
                        {
                            actions.push(Action::RemoveMapping(mapping.target));
                        }
                        ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                            ui.add(Label::new(label).truncate());
                        });
                    });
                });
                // An action such as GO fires when pressed:
                // nothing to change on the way.
                if !mapping.target.is_one_shot() {
                    transform_row(ui, mapping, actions);
                }
            });
        });
    }
}

/// How a learned control's value is changed on the way, in a few words
/// that open into the editor.
fn transform_row(ui: &mut Ui, mapping: &MidiMapping, actions: &mut Vec<Action>) {
    let summary =
        super::controllers::mapping_transform_summary(mapping.trigger, &mapping.transform);
    egui::CollapsingHeader::new(kit::hint(summary))
        .id_salt("transform")
        .show(ui, |ui| {
            let mut transform = mapping.transform;
            if super::controllers::mapping_transform_editor(
                ui,
                mapping.trigger,
                mapping.target,
                &mut transform,
            ) {
                actions.push(Action::SetMappingTransform(mapping.target, transform));
            }
        });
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
