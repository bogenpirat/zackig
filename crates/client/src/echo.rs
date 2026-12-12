//! Carries what we play from the playback thread to the capture thread, where the echo of
//! it is removed.

use rtrb::{Consumer, Producer, RingBuffer};
use zackig_dsp::{EchoCanceller, Resampler, SAMPLE_RATE};

/// Half a second, far more than the two threads ever drift apart.
const CAPACITY: usize = SAMPLE_RATE as usize / 2;

/// The playback side.
pub struct EchoReference {
    samples: Producer<f32>,
    resampler: Option<Resampler>,
    step: f64,
}

/// The capture side.
pub struct EchoRemover {
    samples: Consumer<f32>,
    canceller: EchoCanceller,
}

pub fn echo_cancellation() -> (EchoReference, EchoRemover) {
    let (producer, consumer) = RingBuffer::new(CAPACITY);
    let reference = EchoReference {
        samples: producer,
        resampler: None,
        step: 1.0,
    };
    let remover = EchoRemover {
        samples: consumer,
        canceller: EchoCanceller::new(),
    };
    (reference, remover)
}

impl EchoReference {
    pub(crate) fn set_sample_rate(&mut self, rate: u32) {
        self.step = f64::from(rate) / f64::from(SAMPLE_RATE);
        self.resampler = (rate != SAMPLE_RATE).then(|| Resampler::new(self.step));
    }

    pub(crate) fn played(&mut self, block: &[f32]) {
        // A full queue means that nobody is recording, so the reference is not needed.
        let samples = &mut self.samples;
        match &mut self.resampler {
            None => block.iter().for_each(|&sample| _ = samples.push(sample)),
            Some(resampler) => resampler.process(self.step, block, |s| _ = samples.push(s)),
        }
    }
}

impl EchoRemover {
    /// Appends the cleaned signal to `output`, as soon as whole frames are available.
    pub(crate) fn process(&mut self, recorded: &[f32], output: &mut Vec<f32>) {
        while let Ok(sample) = self.samples.pop() {
            self.canceller.push_reference(sample);
        }
        self.canceller.process(recorded, output);
    }

    /// Samples by which the output currently lags behind the recording.
    pub(crate) fn delay(&self) -> usize {
        self.canceller.buffered() + EchoCanceller::FILTER_DELAY
    }
}
