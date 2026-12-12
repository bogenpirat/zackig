use eframe::egui;
use std::sync::mpsc;
use std::thread;
use zackig_audio::{DeviceDirection, DeviceInfo, list_devices};

/// The list of audio devices, read in the background because drivers can be slow.
pub struct Devices {
    found: Vec<DeviceInfo>,
    pending: Option<mpsc::Receiver<Vec<DeviceInfo>>>,
}

impl Devices {
    pub fn load(ctx: &egui::Context) -> Self {
        let mut devices = Self {
            found: Vec::new(),
            pending: None,
        };
        devices.refresh(ctx);
        devices
    }

    pub fn refresh(&mut self, ctx: &egui::Context) {
        let (sender, receiver) = mpsc::channel();
        let ctx = ctx.clone();
        let started = thread::Builder::new()
            .name("devices".into())
            .spawn(move || {
                let _ = sender.send(list_devices().unwrap_or_default());
                ctx.request_repaint();
            });
        self.pending = started.is_ok().then_some(receiver);
    }

    /// Takes over a finished list. Call this once per frame.
    pub fn update(&mut self) {
        if let Some(Ok(found)) = self.pending.as_ref().map(mpsc::Receiver::try_recv) {
            self.found = found;
            self.pending = None;
        }
    }

    pub fn of(&self, direction: DeviceDirection) -> impl Iterator<Item = &DeviceInfo> {
        self.found.iter().filter(move |d| d.direction == direction)
    }

    /// The chosen device, or the default one if there is no choice.
    pub fn selected(&self, direction: DeviceDirection, id: Option<&str>) -> Option<&DeviceInfo> {
        self.of(direction).find(|device| match id {
            Some(id) => device.id == id,
            None => device.is_default,
        })
    }
}
