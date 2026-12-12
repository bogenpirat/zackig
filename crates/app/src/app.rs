use crate::devices::Devices;
use crate::log::LogFile;
use crate::session_view::{self, Action};
use crate::settings::Settings;
use crate::settings_view::SettingsView;
use crate::talk_key::TalkKeyWatcher;
use crate::theme;
use eframe::egui::{self, RichText};
use std::sync::{Arc, mpsc};
use std::thread;
use std::time::Duration;
use zackig_client::{ConnectError, Controls, Session, SessionOptions};

/// Meters and speaking indicators move. While the window has no focus, probably because a
/// game is running, they are redrawn rarely.
const ACTIVE_REDRAW: Duration = Duration::from_millis(50);
const BACKGROUND_REDRAW: Duration = Duration::from_millis(500);

pub struct App {
    settings: Settings,
    saved_settings: Settings,
    settings_view: SettingsView,
    devices: Devices,
    controls: Arc<Controls>,
    talk_key: TalkKeyWatcher,
    log: Arc<LogFile>,
    state: State,
}

enum State {
    Disconnected { problem: Option<String> },
    Connecting(mpsc::Receiver<Result<Session, ConnectError>>),
    Connected(Box<Session>),
}

impl App {
    /// Connects right away if a `server` is given.
    pub fn new(ctx: &egui::Context, server: Option<String>, log: Arc<LogFile>) -> Self {
        theme::apply(ctx);
        let settings = Settings::load();
        let controls = Arc::new(Controls::default());
        let mut app = Self {
            talk_key: TalkKeyWatcher::start(Arc::clone(&controls)),
            saved_settings: settings.clone(),
            settings_view: SettingsView::default(),
            devices: Devices::load(ctx),
            state: State::Disconnected { problem: None },
            settings,
            controls,
            log,
        };
        app.apply_settings();
        if let Some(server) = server {
            app.settings.server = server;
            app.connect(ctx);
        }
        app
    }

    fn apply_settings(&self) {
        self.settings.apply_to(&self.controls);
        self.talk_key.watch(self.settings.talk_key);
        if let State::Connected(session) = &self.state {
            session.configure_audio(self.settings.audio_config());
        }
    }

    fn connect(&mut self, ctx: &egui::Context) {
        let repaint = ctx.clone();
        let log = Arc::clone(&self.log);
        let options = SessionOptions {
            address: self.settings.server.clone(),
            name: self.settings.name.clone(),
            audio: self.settings.audio_config(),
            controls: Arc::clone(&self.controls),
            on_change: Arc::new(move || repaint.request_repaint()),
            log: Arc::new(move |event| log.write(event)),
        };
        let (sender, receiver) = mpsc::channel();
        let repaint = ctx.clone();
        let started = thread::Builder::new()
            .name("connect".into())
            .spawn(move || {
                let _ = sender.send(Session::connect(options));
                repaint.request_repaint();
            });
        self.state = match started {
            Ok(_) => State::Connecting(receiver),
            Err(error) => State::Disconnected {
                problem: Some(error.to_string()),
            },
        };
    }

    /// Reacts to a finished connection attempt or a server that no longer accepts us.
    fn update_state(&mut self) {
        let next = match &self.state {
            State::Connecting(result) => match result.try_recv() {
                Ok(Ok(session)) => State::Connected(Box::new(session)),
                Ok(Err(error)) => State::Disconnected {
                    problem: Some(error.to_string()),
                },
                Err(_) => return,
            },
            State::Connected(session) => match session.refusal() {
                Some(problem) => State::Disconnected {
                    problem: Some(problem),
                },
                None => return,
            },
            State::Disconnected { .. } => return,
        };
        self.state = next;
    }

    fn save_changed_settings(&mut self) {
        if self.settings != self.saved_settings {
            self.settings.save();
            self.apply_settings();
            self.saved_settings = self.settings.clone();
        }
    }

    fn connect_form(&mut self, ui: &mut egui::Ui) {
        let is_connecting = matches!(self.state, State::Connecting(_));
        let mut connect = false;
        theme::card(ui, |ui| {
            ui.add_enabled_ui(!is_connecting, |ui| {
                ui.label("Your name");
                ui.add(text_field(&mut self.settings.name, ""));
                ui.label("Server");
                let server = ui.add(text_field(&mut self.settings.server, "192.168.1.10"));
                let confirmed =
                    server.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
                ui.add_space(4.0);
                let text = if is_connecting {
                    "Connecting…"
                } else {
                    "Connect"
                };
                let size = egui::vec2(ui.available_width(), 34.0);
                let button = egui::Button::new(RichText::new(text).strong());
                connect = ui.add_sized(size, button).clicked() || confirmed;
            });
            if let State::Disconnected {
                problem: Some(problem),
            } = &self.state
            {
                ui.colored_label(theme::DANGER, sentence(problem));
            }
        });
        if connect {
            self.connect(ui.ctx());
        }
    }
}

impl eframe::App for App {
    fn logic(&mut self, _ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.update_state();
        self.devices.update();
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let mut action = None;
        egui::CentralPanel::default_margins().show(ui, |ui| {
            egui::ScrollArea::vertical().show(ui, |ui| {
                ui.heading("Zackig");
                let status = if let State::Connected(session) = &self.state {
                    action = session_view::show(ui, session, &self.controls);
                    session.audio_status()
                } else {
                    self.connect_form(ui);
                    None
                };
                self.settings_view.show(
                    ui,
                    &mut self.settings,
                    &mut self.devices,
                    &self.controls,
                    status.as_ref(),
                );
            });
        });
        if let (Some(action), State::Connected(session)) = (action, &self.state) {
            match action {
                Action::Join(channel) => session.join(channel),
                Action::SetMuted(muted) => session.set_muted(muted),
                Action::SetDeafened(deafened) => session.set_deafened(deafened),
                Action::SetVolume(user, volume) => session.set_volume(user, volume),
                Action::Leave => self.state = State::Disconnected { problem: None },
            }
        }
        // Sliders report every step; writing the file can wait until the mouse is released.
        if !ui.input(|input| input.pointer.any_down()) {
            self.save_changed_settings();
        } else {
            self.settings.apply_to(&self.controls);
        }
        if matches!(self.state, State::Connected(_)) || self.settings_view.is_waiting_for_key() {
            let has_focus = ui.input(|input| input.focused);
            ui.ctx().request_repaint_after(if has_focus {
                ACTIVE_REDRAW
            } else {
                BACKGROUND_REDRAW
            });
        }
    }
}

fn text_field<'a>(text: &'a mut String, hint: &str) -> egui::TextEdit<'a> {
    egui::TextEdit::singleline(text)
        .hint_text(hint.to_owned())
        .margin(egui::vec2(8.0, 7.0))
        .desired_width(f32::INFINITY)
}

/// Error messages are written to fit into other sentences. This makes one of its own.
fn sentence(message: &str) -> String {
    let mut characters = message.chars();
    match characters.next() {
        Some(first) => format!("{}{}.", first.to_uppercase(), characters.as_str()),
        None => String::new(),
    }
}
