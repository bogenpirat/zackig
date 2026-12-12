use crate::theme;
use eframe::egui::{self, RichText};
use zackig_client::{Controls, Session, SpeakerStatus, View};
use zackig_proto::{ChannelId, ChannelInfo, UserId, UserInfo};

/// Something the user asked for.
pub enum Action {
    Join(ChannelId),
    SetMuted(bool),
    SetDeafened(bool),
    SetVolume(UserId, f32),
    Leave,
}

pub fn show(ui: &mut egui::Ui, session: &Session, controls: &Controls) -> Option<Action> {
    let mut action = None;
    show_own_controls(ui, session, controls, &mut action);
    let Some(view) = session.view() else {
        theme::card(ui, |ui| {
            let text = "Connection lost. Reconnecting…";
            ui.label(RichText::new(text).color(theme::WARNING));
        });
        return action;
    };
    let speakers = session.speakers();
    for channel in &view.channels {
        theme::card(ui, |ui| {
            show_channel(
                ui,
                session,
                controls,
                &view,
                channel,
                &speakers,
                &mut action,
            );
        });
    }
    action
}

fn show_own_controls(
    ui: &mut egui::Ui,
    session: &Session,
    controls: &Controls,
    action: &mut Option<Action>,
) {
    ui.horizontal(|ui| {
        let (muted, deafened) = (controls.is_muted(), controls.is_deafened());
        if toggle(ui, muted, "Mute", "Muted").clicked() {
            *action = Some(Action::SetMuted(!muted));
        }
        if toggle(ui, deafened, "Deafen", "Deafened").clicked() {
            *action = Some(Action::SetDeafened(!deafened));
        }
        if ui.button("Leave").clicked() {
            *action = Some(Action::Leave);
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let round_trip_ms = session.round_trip_us() as f32 / 1e3;
            ui.label(faint(format!("network {round_trip_ms:.1} ms")))
                .on_hover_text("Time for a packet to the server and back");
        });
    });
}

fn toggle(ui: &mut egui::Ui, is_on: bool, off_text: &str, on_text: &str) -> egui::Response {
    let button = if is_on {
        egui::Button::new(RichText::new(on_text).strong().color(egui::Color32::WHITE))
            .fill(theme::DANGER.gamma_multiply(0.6))
    } else {
        egui::Button::new(off_text)
    };
    // Equal widths keep the neighbouring buttons from moving.
    ui.add(button.min_size(egui::vec2(88.0, 0.0)))
}

fn show_channel(
    ui: &mut egui::Ui,
    session: &Session,
    controls: &Controls,
    view: &View,
    channel: &ChannelInfo,
    speakers: &[SpeakerStatus],
    action: &mut Option<Action>,
) {
    let members = || view.users.iter().filter(|user| user.channel == channel.id);
    let is_here = members().any(|user| user.id == view.me);
    ui.horizontal(|ui| {
        ui.label(RichText::new(&channel.name).strong());
        if channel.echo {
            ui.label(faint("you hear yourself"));
        }
        if !is_here {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.button("Join").clicked() {
                    *action = Some(Action::Join(channel.id));
                }
            });
        }
    });
    for user in members() {
        let is_me = user.id == view.me;
        // In the echo channel we also receive ourselves, with all the delay that involves.
        let received = speakers.iter().find(|speaker| speaker.user == user.id);
        let is_talking = if is_me {
            controls.is_transmitting()
        } else {
            is_here && received.is_some_and(|speaker| speaker.is_talking)
        };
        ui.horizontal(|ui| {
            show_user(ui, user, is_me, is_talking);
            if is_here && (!is_me || channel.echo) {
                show_reception(ui, session, user.id, received, action);
            }
        });
    }
}

fn show_user(ui: &mut egui::Ui, user: &UserInfo, is_me: bool, is_talking: bool) {
    let (area, _) = ui.allocate_exact_size(egui::vec2(12.0, 12.0), egui::Sense::hover());
    if is_talking {
        ui.painter()
            .circle_filled(area.center(), 5.0, theme::ACCENT);
    } else {
        let outline = egui::Stroke::new(1.5, theme::FAINT);
        ui.painter().circle_stroke(area.center(), 4.0, outline);
    }
    let name = if is_me {
        format!("{} (you)", user.name)
    } else {
        user.name.clone()
    };
    ui.label(name);
    if user.deafened {
        ui.label(RichText::new("deafened").small().color(theme::DANGER));
    } else if user.muted {
        ui.label(RichText::new("muted").small().color(theme::DANGER));
    }
}

fn show_reception(
    ui: &mut egui::Ui,
    session: &Session,
    user: UserId,
    received: Option<&SpeakerStatus>,
    action: &mut Option<Action>,
) {
    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
        let mut percent = session.volume(user) * 100.0;
        ui.spacing_mut().slider_width = 70.0;
        let slider = egui::Slider::new(&mut percent, 0.0..=200.0)
            .show_value(false)
            .step_by(5.0);
        let response = ui
            .add(slider)
            .on_hover_text(format!("Volume {percent:.0} %"));
        if response.changed() {
            *action = Some(Action::SetVolume(user, percent / 100.0));
        }
        if let Some(speaker) = received {
            ui.label(faint(format!("{:.1} ms", speaker.delay_ms)))
                .on_hover_text(format!(
                    "Delay from their microphone driver to your headphone driver. \
                     The hardware itself adds a little more.\n\
                     Repaired dropouts: {:.0} ms in total",
                    speaker.lost_ms
                ));
        }
    });
}

fn faint(text: impl Into<String>) -> RichText {
    RichText::new(text).small().color(theme::FAINT)
}
