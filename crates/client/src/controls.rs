use crate::NoiseReduction;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, Ordering::Relaxed};
use zackig_dsp::GateMode;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TalkMode {
    /// Transmit whenever someone speaks.
    #[default]
    VoiceActivation = 0,
    PushToTalk = 1,
    AlwaysOn = 2,
}

/// Switches the user can flip at any time. Audio threads read them without waiting.
pub struct Controls {
    mode: AtomicU8,
    threshold: AtomicU32,
    talk_pressed: AtomicBool,
    muted: AtomicBool,
    deafened: AtomicBool,
    input_level: AtomicU32,
    transmitting: AtomicBool,
    echo_cancellation: AtomicBool,
    noise_reduction: AtomicU8,
}

impl Default for Controls {
    fn default() -> Self {
        Self {
            mode: AtomicU8::new(TalkMode::default() as u8),
            threshold: AtomicU32::new(0.02_f32.to_bits()),
            talk_pressed: AtomicBool::new(false),
            muted: AtomicBool::new(false),
            deafened: AtomicBool::new(false),
            input_level: AtomicU32::new(0),
            transmitting: AtomicBool::new(false),
            echo_cancellation: AtomicBool::new(false),
            noise_reduction: AtomicU8::new(NoiseReduction::default() as u8),
        }
    }
}

impl Controls {
    pub fn talk_mode(&self) -> TalkMode {
        match self.mode.load(Relaxed) {
            1 => TalkMode::PushToTalk,
            2 => TalkMode::AlwaysOn,
            _ => TalkMode::VoiceActivation,
        }
    }

    pub fn set_talk_mode(&self, mode: TalkMode) {
        self.mode.store(mode as u8, Relaxed);
    }

    /// Peak level from 0.0 to 1.0 at which voice activation opens.
    pub fn threshold(&self) -> f32 {
        f32::from_bits(self.threshold.load(Relaxed))
    }

    pub fn set_threshold(&self, threshold: f32) {
        self.threshold.store(threshold.to_bits(), Relaxed);
    }

    pub fn set_talk_pressed(&self, pressed: bool) {
        self.talk_pressed.store(pressed, Relaxed);
    }

    pub fn is_muted(&self) -> bool {
        self.muted.load(Relaxed)
    }

    pub fn set_muted(&self, muted: bool) {
        self.muted.store(muted, Relaxed);
    }

    pub fn is_deafened(&self) -> bool {
        self.deafened.load(Relaxed)
    }

    pub fn set_deafened(&self, deafened: bool) {
        self.deafened.store(deafened, Relaxed);
    }

    /// Whether our own playback is removed from the microphone signal.
    pub fn cancels_echo(&self) -> bool {
        self.echo_cancellation.load(Relaxed)
    }

    pub fn set_cancels_echo(&self, enabled: bool) {
        self.echo_cancellation.store(enabled, Relaxed);
    }

    pub fn noise_reduction(&self) -> NoiseReduction {
        match self.noise_reduction.load(Relaxed) {
            1 => NoiseReduction::Fast,
            2 => NoiseReduction::Strong,
            _ => NoiseReduction::Off,
        }
    }

    pub fn set_noise_reduction(&self, mode: NoiseReduction) {
        self.noise_reduction.store(mode as u8, Relaxed);
    }

    /// Peak of the microphone signal, falling slowly enough to be read off a meter.
    pub fn input_level(&self) -> f32 {
        f32::from_bits(self.input_level.load(Relaxed))
    }

    pub fn is_transmitting(&self) -> bool {
        self.transmitting.load(Relaxed)
    }

    pub(crate) fn gate_mode(&self) -> GateMode {
        if self.is_muted() || self.is_deafened() {
            return GateMode::Closed;
        }
        match self.talk_mode() {
            TalkMode::AlwaysOn => GateMode::Open,
            TalkMode::PushToTalk if self.talk_pressed.load(Relaxed) => GateMode::Open,
            TalkMode::PushToTalk => GateMode::Closed,
            TalkMode::VoiceActivation => GateMode::Voice {
                threshold: self.threshold(),
            },
        }
    }

    pub(crate) fn report_input(&self, level: f32, transmitting: bool) {
        self.input_level.store(level.to_bits(), Relaxed);
        self.transmitting.store(transmitting, Relaxed);
    }
}
