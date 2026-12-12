//! Everything the client does apart from drawing its window.

mod call;
mod connection;
mod controls;
mod diagnostics;
mod echo;
mod link;
mod noise;
mod playback;
mod session;
mod supervisor;
mod transmitter;
mod uplink;

pub use connection::{ConnectError, View};
pub use controls::{Controls, TalkMode};
pub use diagnostics::Log;
pub use echo::{EchoReference, EchoRemover, echo_cancellation};
pub use link::VoiceLink;
pub use noise::NoiseReduction;
pub use playback::{Playback, PlaybackShared, SpeakerStatus};
pub use session::{Session, SessionOptions};
pub use supervisor::{AudioConfig, AudioStatus};
pub use uplink::Uplink;
