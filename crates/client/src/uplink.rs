use crate::noise::NoiseReducer;
use crate::transmitter::{Transmitter, to_hns};
use crate::{Controls, EchoRemover, VoiceLink};
use std::io;
use std::sync::{Arc, Mutex, PoisonError};
use zackig_audio::{CaptureBlock, StreamFormat};
use zackig_dsp::{Resampler, SAMPLE_RATE};
use zackig_proto::MAX_SAMPLES;

/// Turns microphone audio into packets, on the capture thread itself.
pub struct Uplink {
    link: Arc<VoiceLink>,
    controls: Arc<Controls>,
    /// Not needed for devices that already run at the network's sample rate.
    resampler: Option<Resampler>,
    step: f64,
    echo_remover: Option<EchoRemover>,
    noise_reducer: Option<NoiseReducer>,
    /// The latest block at the network's sample rate, before echo removal.
    converted: Vec<f32>,
    /// The latest block after echo removal.
    voice: Vec<f32>,
    /// Shared with the noise reducer's thread. Only one of the two sends at a time, so
    /// nobody has to wait for the lock except while the user changes that setting.
    transmitter: Arc<Mutex<Transmitter>>,
}

impl Uplink {
    pub fn new(link: Arc<VoiceLink>, controls: Arc<Controls>) -> Self {
        Self {
            transmitter: Arc::new(Mutex::new(Transmitter::new(
                Arc::clone(&link),
                Arc::clone(&controls),
            ))),
            link,
            controls,
            resampler: None,
            step: 1.0,
            echo_remover: None,
            noise_reducer: None,
            converted: Vec::new(),
            voice: Vec::new(),
        }
    }

    /// Makes echo cancellation available. It still has to be enabled in [`Controls`].
    pub fn with_echo_remover(mut self, remover: EchoRemover) -> Self {
        self.echo_remover = Some(remover);
        self
    }

    /// Makes noise reduction available. It still has to be enabled in [`Controls`].
    pub fn with_noise_reduction(mut self) -> io::Result<Self> {
        let controls = Arc::clone(&self.controls);
        self.noise_reducer = Some(NoiseReducer::start(
            controls,
            Arc::clone(&self.transmitter),
        )?);
        Ok(self)
    }

    /// Prepares for a device. All memory needed while running is reserved here.
    pub fn set_format(&mut self, format: StreamFormat) {
        self.step = f64::from(format.sample_rate) / f64::from(SAMPLE_RATE);
        self.resampler = (format.sample_rate != SAMPLE_RATE).then(|| Resampler::new(self.step));
        // Rounding needs a little extra room, and echo removal releases whole frames at once.
        let largest_block = (f64::from(format.max_block_frames) / self.step) as usize + 2;
        self.converted.reserve(largest_block);
        self.voice.reserve(largest_block + MAX_SAMPLES);
        self.transmitter
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .reserve(largest_block + MAX_SAMPLES);
    }

    pub fn process(&mut self, block: &CaptureBlock<'_>) {
        if block.discontinuity {
            self.link.problems().discontinuity();
        }
        self.converted.clear();
        match &mut self.resampler {
            None => self.converted.extend_from_slice(block.samples),
            Some(resampler) => {
                let converted = &mut self.converted;
                resampler.process(self.step, block.samples, |sample| converted.push(sample));
            }
        }
        self.voice.clear();
        let mut recorded_at_hns = block.captured_at_hns;
        match &mut self.echo_remover {
            Some(remover) if self.controls.cancels_echo() => {
                recorded_at_hns = recorded_at_hns.saturating_sub(to_hns(remover.delay()));
                remover.process(&self.converted, &mut self.voice);
            }
            _ => self.voice.extend_from_slice(&self.converted),
        }
        if let Some(reducer) = &mut self.noise_reducer
            && reducer.takes_over(&mut self.voice, recorded_at_hns)
        {
            return;
        }
        self.transmitter
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .send(&self.voice, recorded_at_hns);
    }
}
