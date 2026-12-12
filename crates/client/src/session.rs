use crate::connection::{Connection, OnChange};
use crate::supervisor::Supervisor;
use crate::{
    AudioConfig, AudioStatus, ConnectError, Controls, Playback, PlaybackShared, SpeakerStatus,
    Uplink, View, VoiceLink, echo_cancellation,
};
use std::sync::Arc;
use zackig_proto::{ChannelId, ClientMessage, UserId};

/// About 300 ms of ten people talking in 2.7 ms packets.
const INCOMING_CAPACITY: usize = 1_024;

pub struct SessionOptions {
    /// Host name or address, optionally with a port.
    pub address: String,
    pub name: String,
    pub audio: AudioConfig,
    pub controls: Arc<Controls>,
    /// Called from other threads whenever there is something new to show.
    pub on_change: OnChange,
}

/// A connection to a server with running audio. Dropping it ends both.
pub struct Session {
    // Fields drop in this order: first the audio threads, then what they use.
    supervisor: Supervisor,
    link: Arc<VoiceLink>,
    connection: Connection,
    controls: Arc<Controls>,
    playback: Arc<PlaybackShared>,
}

impl Session {
    /// Can take several seconds if the server does not answer.
    pub fn connect(options: SessionOptions) -> Result<Self, ConnectError> {
        let login = Connection::login(
            &options.address,
            &options.name,
            Arc::clone(&options.on_change),
        )?;
        let (producer, consumer) = rtrb::RingBuffer::new(INCOMING_CAPACITY);
        let link = VoiceLink::open(login.server, login.token, producer)
            .map(Arc::new)
            .map_err(ConnectError::Voice)?;
        let controls = options.controls;
        let playback = Arc::new(PlaybackShared::default());
        let (echo_reference, echo_remover) = echo_cancellation();
        let uplink = Uplink::new(Arc::clone(&link), Arc::clone(&controls))
            .with_echo_remover(echo_remover)
            .with_noise_reduction()
            .map_err(ConnectError::Voice)?;
        let supervisor = Supervisor::start(
            options.audio,
            Arc::clone(&link),
            uplink,
            Playback::new(
                consumer,
                Arc::clone(&link),
                Arc::clone(&controls),
                Arc::clone(&playback),
            )
            .with_echo_reference(echo_reference),
            options.on_change,
        )
        .map_err(ConnectError::Voice)?;
        let session = Self {
            supervisor,
            link,
            connection: login.connection,
            controls,
            playback,
        };
        session.publish_status();
        Ok(session)
    }

    pub fn view(&self) -> View {
        self.connection.view()
    }

    pub fn join(&self, channel: ChannelId) {
        self.connection.send(&ClientMessage::Join(channel));
    }

    pub fn set_muted(&self, muted: bool) {
        self.controls.set_muted(muted);
        self.publish_status();
    }

    pub fn set_deafened(&self, deafened: bool) {
        self.controls.set_deafened(deafened);
        self.publish_status();
    }

    pub fn configure_audio(&self, config: AudioConfig) {
        self.supervisor.configure(config);
    }

    pub fn audio_status(&self) -> AudioStatus {
        self.supervisor.status()
    }

    pub fn speakers(&self) -> Vec<SpeakerStatus> {
        self.playback.speakers()
    }

    pub fn set_volume(&self, user: UserId, volume: f32) {
        self.playback.set_volume(user, volume);
    }

    pub fn volume(&self, user: UserId) -> f32 {
        self.playback.volume(user)
    }

    pub fn round_trip_us(&self) -> u32 {
        self.link.round_trip_us()
    }

    fn publish_status(&self) {
        self.connection.send(&ClientMessage::SetStatus {
            muted: self.controls.is_muted(),
            deafened: self.controls.is_deafened(),
        });
    }
}
