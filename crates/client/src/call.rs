use crate::connection::{Connection, OnChange};
use crate::diagnostics::{Log, Reporter};
use crate::supervisor::Supervisor;
use crate::{
    AudioConfig, AudioStatus, ConnectError, Controls, Playback, PlaybackShared, SpeakerStatus,
    Uplink, View, VoiceLink, echo_cancellation,
};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use zackig_proto::{ChannelId, ClientMessage, UserId};

/// About 300 ms of ten people talking in 2.7 ms packets.
const INCOMING_CAPACITY: usize = 1_024;

/// One login to the server with running audio. Once the connection is lost, only a new call
/// helps. Dropping it logs out and stops the audio.
pub struct Call {
    // Fields drop in this order: first the audio threads, then what they use.
    supervisor: Supervisor,
    link: Arc<VoiceLink>,
    connection: Connection,
    controls: Arc<Controls>,
    playback: Arc<PlaybackShared>,
    /// Users whose remembered volume was already applied.
    known_users: HashSet<UserId>,
}

impl Call {
    /// Can take several seconds if the server does not answer.
    pub fn connect(
        address: &str,
        name: &str,
        audio: AudioConfig,
        controls: Arc<Controls>,
        on_change: OnChange,
        log: Log,
    ) -> Result<Self, ConnectError> {
        let login = Connection::login(address, name, Arc::clone(&on_change))?;
        let (producer, consumer) = rtrb::RingBuffer::new(INCOMING_CAPACITY);
        let link = VoiceLink::open(login.server, login.token, producer)
            .map(Arc::new)
            .map_err(ConnectError::Voice)?;
        let playback = Arc::new(PlaybackShared::default());
        let (echo_reference, echo_remover) = echo_cancellation();
        let uplink = Uplink::new(Arc::clone(&link), Arc::clone(&controls))
            .with_echo_remover(echo_remover)
            .with_noise_reduction()
            .map_err(ConnectError::Voice)?;
        let supervisor = Supervisor::start(
            audio,
            Arc::clone(&link),
            uplink,
            Playback::new(
                consumer,
                Arc::clone(&link),
                Arc::clone(&controls),
                Arc::clone(&playback),
            )
            .with_echo_reference(echo_reference),
            Reporter::new(log, Arc::clone(&link), Arc::clone(&playback)),
            on_change,
        )
        .map_err(ConnectError::Voice)?;
        Ok(Self {
            supervisor,
            link,
            connection: login.connection,
            controls,
            playback,
            known_users: HashSet::new(),
        })
    }

    /// Why this call is over, or `None` while it works.
    pub fn failure(&self) -> Option<&'static str> {
        if self.connection.view().disconnected {
            Some("the server closed the connection")
        } else if self.link.is_dead() {
            // A server that lost sight of us for a while has logged us out, and we may never
            // be told. Apart from this, everything would look normal.
            Some("the server stopped answering")
        } else {
            None
        }
    }

    pub fn view(&self) -> View {
        self.connection.view()
    }

    pub fn join(&self, channel: ChannelId) {
        self.connection.send(&ClientMessage::Join(channel));
    }

    pub fn publish_status(&self) {
        self.connection.send(&ClientMessage::SetStatus {
            muted: self.controls.is_muted(),
            deafened: self.controls.is_deafened(),
        });
    }

    pub fn configure_audio(&self, config: AudioConfig) {
        self.supervisor.configure(config);
    }

    pub fn audio_status(&self) -> AudioStatus {
        self.supervisor.status()
    }

    pub fn playback(&self) -> &PlaybackShared {
        &self.playback
    }

    pub fn speakers(&self) -> Vec<SpeakerStatus> {
        self.playback.speakers()
    }

    pub fn round_trip_us(&self) -> u32 {
        self.link.round_trip_us()
    }

    /// Gives users who just appeared the volume they had before. Everyone gets a new id
    /// whenever they connect, so only their name tells who they are.
    pub fn restore_volumes(&mut self, volumes: &HashMap<String, f32>) {
        for user in self.connection.view().users {
            if self.known_users.insert(user.id)
                && let Some(&volume) = volumes.get(&user.name)
            {
                self.playback.set_volume(user.id, volume);
            }
        }
    }
}
