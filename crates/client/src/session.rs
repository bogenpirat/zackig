use crate::call::Call;
use crate::connection::OnChange;
use crate::{AudioConfig, AudioStatus, ConnectError, Controls, Log, SpeakerStatus, View};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::Duration;
use zackig_proto::{ChannelId, UserId};

const CHECK_INTERVAL: Duration = Duration::from_millis(500);
const RETRY_INTERVAL: Duration = Duration::from_secs(2);

pub struct SessionOptions {
    /// Host name or address, optionally with a port.
    pub address: String,
    pub name: String,
    pub audio: AudioConfig,
    pub controls: Arc<Controls>,
    /// Called from other threads whenever there is something new to show.
    pub on_change: OnChange,
    /// Receives what happens to the connection and the audio devices.
    pub log: Log,
}

/// Keeps a call to a server going: whenever it is lost, a new one takes its place. Dropping
/// the session ends it for good.
pub struct Session {
    shared: Arc<Shared>,
}

struct Shared {
    address: String,
    name: String,
    controls: Arc<Controls>,
    on_change: OnChange,
    log: Log,
    state: Mutex<State>,
}

struct State {
    phase: Phase,
    // What the user chose, to be restored in the next call.
    audio: AudioConfig,
    channel: Option<ChannelId>,
    volumes: HashMap<String, f32>,
}

enum Phase {
    /// Before the first call and while trying to replace a lost one.
    Connecting,
    Connected(Call),
    /// The server does not want us, so trying again is pointless.
    Refused(String),
    Closed,
}

impl Session {
    /// Can take several seconds if the server does not answer. Only this first attempt
    /// reports errors; later ones are repeated until they succeed.
    pub fn connect(options: SessionOptions) -> Result<Self, ConnectError> {
        let session = Self {
            shared: Arc::new(Shared {
                address: options.address,
                name: options.name,
                controls: options.controls,
                on_change: options.on_change,
                log: options.log,
                state: Mutex::new(State {
                    phase: Phase::Connecting,
                    audio: options.audio,
                    channel: None,
                    volumes: HashMap::new(),
                }),
            }),
        };
        session.shared.connect()?;
        thread::Builder::new()
            .name("session".into())
            .spawn({
                let shared = Arc::clone(&session.shared);
                move || shared.keep_connected()
            })
            .map_err(ConnectError::Voice)?;
        Ok(session)
    }

    /// `None` while the connection is being restored.
    pub fn view(&self) -> Option<View> {
        self.shared.with_call(Call::view)
    }

    /// Why the session is over, or `None` while it is worth keeping.
    pub fn refusal(&self) -> Option<String> {
        match &self.shared.state().phase {
            Phase::Refused(reason) => Some(reason.clone()),
            _ => None,
        }
    }

    pub fn join(&self, channel: ChannelId) {
        self.shared.state().channel = Some(channel);
        self.shared.with_call(|call| call.join(channel));
    }

    pub fn set_muted(&self, muted: bool) {
        self.shared.controls.set_muted(muted);
        self.shared.with_call(Call::publish_status);
    }

    pub fn set_deafened(&self, deafened: bool) {
        self.shared.controls.set_deafened(deafened);
        self.shared.with_call(Call::publish_status);
    }

    pub fn configure_audio(&self, config: AudioConfig) {
        self.shared.state().audio = config.clone();
        self.shared.with_call(|call| call.configure_audio(config));
    }

    /// `None` while the connection is being restored.
    pub fn audio_status(&self) -> Option<AudioStatus> {
        self.shared.with_call(Call::audio_status)
    }

    pub fn speakers(&self) -> Vec<SpeakerStatus> {
        self.shared.with_call(Call::speakers).unwrap_or_default()
    }

    pub fn set_volume(&self, user: UserId, volume: f32) {
        let mut state = self.shared.state();
        let State { phase, volumes, .. } = &mut *state;
        if let Phase::Connected(call) = phase {
            call.playback().set_volume(user, volume);
            if let Some(user) = call.view().users.into_iter().find(|u| u.id == user) {
                volumes.insert(user.name, volume);
            }
        }
    }

    pub fn volume(&self, user: UserId) -> f32 {
        self.shared
            .with_call(|call| call.playback().volume(user))
            .unwrap_or(1.0)
    }

    pub fn round_trip_us(&self) -> u32 {
        self.shared.with_call(Call::round_trip_us).unwrap_or(0)
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        // The thread may be waiting for an answer from the server. It finds out later.
        let previous = self.shared.enter(Phase::Closed);
        if matches!(previous, Phase::Connected(_)) {
            (self.shared.log)("left the server");
        }
    }
}

impl Shared {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn with_call<T>(&self, action: impl FnOnce(&Call) -> T) -> Option<T> {
        match &self.state().phase {
            Phase::Connected(call) => Some(action(call)),
            _ => None,
        }
    }

    /// Returns the previous phase instead of dropping it, because ending a call takes a
    /// moment and nobody should have to wait for the lock that long.
    fn enter(&self, phase: Phase) -> Phase {
        std::mem::replace(&mut self.state().phase, phase)
    }

    fn connect(&self) -> Result<(), ConnectError> {
        let audio = self.state().audio.clone();
        let call = Call::connect(
            &self.address,
            &self.name,
            audio,
            Arc::clone(&self.controls),
            Arc::clone(&self.on_change),
            Arc::clone(&self.log),
        )?;
        let me = call.view().me;
        let mut state = self.state();
        if matches!(state.phase, Phase::Closed) {
            drop(state);
            return Ok(());
        }
        // The user may have changed any of this while the call was being set up.
        call.configure_audio(state.audio.clone());
        call.publish_status();
        if let Some(channel) = state.channel {
            call.join(channel);
        }
        state.phase = Phase::Connected(call);
        drop(state);
        (self.log)(&format!("connected as user {}", me.0));
        (self.on_change)();
        Ok(())
    }

    fn keep_connected(&self) {
        loop {
            thread::sleep(CHECK_INTERVAL);
            let failure = {
                let mut state = self.state();
                let State { phase, volumes, .. } = &mut *state;
                match phase {
                    Phase::Connected(call) => {
                        call.restore_volumes(volumes);
                        call.failure()
                    }
                    _ => return,
                }
            };
            if let Some(reason) = failure {
                (self.log)(&format!("connection lost, {reason}"));
                self.reconnect();
            }
        }
    }

    /// Returns once there is a new call, or none is wanted any more.
    fn reconnect(&self) {
        {
            let mut state = self.state();
            if matches!(state.phase, Phase::Closed) {
                return;
            }
            let lost = std::mem::replace(&mut state.phase, Phase::Connecting);
            drop(state);
            (self.on_change)();
            // Logs out as well, in case the server still knows us.
            drop(lost);
        }
        let mut last_problem = String::new();
        while matches!(self.state().phase, Phase::Connecting) {
            match self.connect() {
                Ok(()) => return,
                Err(ConnectError::Rejected(reason)) => {
                    let problem = ConnectError::Rejected(reason).to_string();
                    (self.log)(&problem);
                    let mut state = self.state();
                    if matches!(state.phase, Phase::Connecting) {
                        state.phase = Phase::Refused(problem);
                    }
                    drop(state);
                    (self.on_change)();
                }
                Err(error) => {
                    let problem = error.to_string();
                    if problem != last_problem {
                        (self.log)(&format!("reconnecting failed, {problem}"));
                        last_problem = problem;
                    }
                    thread::sleep(RETRY_INTERVAL);
                }
            }
        }
    }
}
