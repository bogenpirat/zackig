use crate::devices::Devices;
use crate::settings::{DeviceChoice, SavedNoiseReduction, SavedTalkMode, Settings};
use crate::talk_key::TalkKey;
use crate::theme;
use eframe::egui::{self, RichText};
use zackig_audio::{DeviceDirection, StreamFormat};
use zackig_client::{AudioStatus, Controls};

/// Buffers from this length on are worth a hint about exclusive mode.
const LONG_BUFFER_MS: f64 = 5.0;
const METER_RANGE_DB: std::ops::RangeInclusive<f32> = -60.0..=0.0;

#[derive(Default)]
pub struct SettingsView {
    is_waiting_for_key: bool,
}

impl SettingsView {
    pub fn is_waiting_for_key(&self) -> bool {
        self.is_waiting_for_key
    }

    /// `status` is only available while connected.
    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        settings: &mut Settings,
        devices: &mut Devices,
        controls: &Controls,
        status: Option<&AudioStatus>,
    ) {
        theme::card(ui, |ui| {
            self.show_talk_mode(ui, settings, controls, status.is_some());
        });
        theme::card(ui, |ui| {
            let choice = &mut settings.microphone;
            let running = status.map(|status| &status.capture);
            show_device(
                ui,
                "Microphone",
                DeviceDirection::Capture,
                choice,
                devices,
                running,
            );
            show_noise_reduction(ui, &mut settings.noise_reduction);
            ui.checkbox(&mut settings.cancel_echo, "Remove echo from loudspeakers");
            if settings.cancel_echo {
                let cost = "Adds 10 to 20 ms to your voice. Not needed with headphones.";
                ui.label(RichText::new(cost).small().color(theme::WARNING));
            }
        });
        theme::card(ui, |ui| {
            let choice = &mut settings.headphones;
            let running = status.map(|status| &status.render);
            show_device(
                ui,
                "Headphones",
                DeviceDirection::Render,
                choice,
                devices,
                running,
            );
        });
        if ui.button("Refresh devices").clicked() {
            devices.refresh(ui.ctx());
        }
    }

    fn show_talk_mode(
        &mut self,
        ui: &mut egui::Ui,
        settings: &mut Settings,
        controls: &Controls,
        is_connected: bool,
    ) {
        ui.label(RichText::new("Transmit").strong());
        ui.horizontal(|ui| {
            for (mode, text) in [
                (SavedTalkMode::VoiceActivation, "When I speak"),
                (SavedTalkMode::PushToTalk, "Push to talk"),
                (SavedTalkMode::AlwaysOn, "Always"),
            ] {
                ui.selectable_value(&mut settings.talk_mode, mode, text);
            }
        });
        match settings.talk_mode {
            SavedTalkMode::VoiceActivation => {
                // Leaves room for the number next to it.
                ui.spacing_mut().slider_width = ui.available_width() - 90.0;
                ui.add(egui::Slider::new(&mut settings.threshold_db, METER_RANGE_DB).suffix(" dB"))
                    .on_hover_text("Everything louder than this is transmitted");
            }
            SavedTalkMode::PushToTalk => self.show_talk_key(ui, &mut settings.talk_key),
            SavedTalkMode::AlwaysOn => {}
        }
        if is_connected {
            let threshold = (settings.talk_mode == SavedTalkMode::VoiceActivation)
                .then_some(settings.threshold_db);
            show_meter(ui, controls, threshold);
        }
    }

    fn show_talk_key(&mut self, ui: &mut egui::Ui, talk_key: &mut Option<TalkKey>) {
        if self.is_waiting_for_key {
            if let Some(key) = TalkKey::currently_pressed() {
                *talk_key = Some(key);
                self.is_waiting_for_key = false;
            } else if ui.input(|input| input.key_pressed(egui::Key::Escape)) {
                self.is_waiting_for_key = false;
            }
        }
        ui.horizontal(|ui| {
            let text = match talk_key {
                _ if self.is_waiting_for_key => "Press a key or mouse button…".to_owned(),
                Some(key) => key.name(),
                None => "Choose a key".to_owned(),
            };
            if ui.button(text).clicked() {
                self.is_waiting_for_key = !self.is_waiting_for_key;
            }
            ui.label(
                RichText::new("also works inside games")
                    .small()
                    .color(theme::FAINT),
            );
        });
    }
}

fn show_device(
    ui: &mut egui::Ui,
    title: &str,
    direction: DeviceDirection,
    choice: &mut DeviceChoice,
    devices: &Devices,
    running: Option<&Result<StreamFormat, String>>,
) {
    ui.label(RichText::new(title).strong());
    let selected = devices.selected(direction, choice.id.as_deref());
    let selected_name = match (&choice.id, selected) {
        (None, Some(device)) => format!("Windows default: {}", device.name),
        (None, None) => "Windows default".to_owned(),
        (Some(_), Some(device)) => device.name.clone(),
        (Some(_), None) => "Not connected".to_owned(),
    };
    egui::ComboBox::from_id_salt(title)
        .width(ui.available_width())
        .truncate()
        .selected_text(selected_name)
        .show_ui(ui, |ui| {
            ui.selectable_value(&mut choice.id, None, "Windows default");
            for device in devices.of(direction) {
                ui.selectable_value(&mut choice.id, Some(device.id.clone()), &device.name);
            }
        });
    ui.checkbox(&mut choice.exclusive, "Exclusive access");
    if choice.exclusive {
        let consequence = match direction {
            DeviceDirection::Capture => "Other programs cannot use this microphone meanwhile.",
            DeviceDirection::Render => {
                "Games, music and all other programs are silent on this device."
            }
        };
        ui.label(RichText::new(consequence).small().color(theme::WARNING));
    }
    match running {
        Some(Err(problem)) => {
            ui.colored_label(theme::DANGER, format!("No audio: {problem}"));
        }
        Some(Ok(format)) => {
            let buffer = format!("{:.1} ms buffer", format.period_ms());
            ui.label(RichText::new(buffer).small().color(theme::FAINT));
            if format.period_ms() >= LONG_BUFFER_MS && !choice.exclusive {
                let hint = match selected.map(|device| &device.exclusive) {
                    Some(Ok(support)) => format!(
                        "This device is slow when shared. Exclusive access allows {:.1} ms.",
                        support.min_period_ms
                    ),
                    _ => "This device is slow when shared, and exclusive access is switched \
                          off for it in the Windows sound settings."
                        .to_owned(),
                };
                ui.label(RichText::new(hint).small().color(theme::WARNING));
            }
        }
        None => {}
    }
}

fn show_noise_reduction(ui: &mut egui::Ui, mode: &mut SavedNoiseReduction) {
    ui.horizontal(|ui| {
        ui.label("Reduce noise");
        for (value, text) in [
            (SavedNoiseReduction::Off, "Off"),
            (SavedNoiseReduction::Fast, "Fast"),
            (SavedNoiseReduction::Strong, "Strong"),
        ] {
            ui.selectable_value(mode, value, text);
        }
    });
    let (effect, color) = match mode {
        SavedNoiseReduction::Off => return,
        SavedNoiseReduction::Fast => (
            "Adds no delay. Good against fans and hum, only softens keyboards.",
            theme::FAINT,
        ),
        SavedNoiseReduction::Strong => (
            "Also removes keyboards, but adds 10 to 20 ms to your voice.",
            theme::WARNING,
        ),
    };
    ui.label(RichText::new(effect).small().color(color));
}

fn show_meter(ui: &mut egui::Ui, controls: &Controls, threshold_db: Option<f32>) {
    let size = egui::vec2(ui.available_width(), 10.0);
    let (area, _) = ui.allocate_exact_size(size, egui::Sense::hover());
    let position = |db: f32| {
        let (low, high) = (*METER_RANGE_DB.start(), *METER_RANGE_DB.end());
        area.left() + area.width() * ((db - low) / (high - low)).clamp(0.0, 1.0)
    };
    let painter = ui.painter();
    painter.rect_filled(area, 4, egui::Color32::from_gray(50));
    let level_db = 20.0 * controls.input_level().max(1e-6).log10();
    let mut filled = area;
    filled.set_right(position(level_db));
    let color = if controls.is_transmitting() {
        theme::ACCENT
    } else {
        theme::FAINT
    };
    painter.rect_filled(filled, 4, color);
    if let Some(threshold_db) = threshold_db {
        let line = egui::Stroke::new(2.0, egui::Color32::WHITE);
        painter.vline(position(threshold_db), area.y_range(), line);
    }
}
