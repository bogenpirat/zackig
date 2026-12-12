//! Runs the noise model on a thread of its own, so that recording never waits for it.

use crate::Controls;
use crate::transmitter::{Transmitter, to_hns};
use rtrb::{Consumer, Producer, RingBuffer};
use std::io;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::{self, Thread};
use zackig_audio::RealtimeGuard;
use zackig_noise::{Denoiser, FRAME, Filter, FilterDesigner, Frame, LiveFilter};

/// 80 ms of audio. If the model falls further behind, newer audio is skipped.
const CAPACITY: usize = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum NoiseReduction {
    #[default]
    Off = 0,
    /// Filters the voice without delaying it. Sudden noises are only softened.
    Fast = 1,
    /// Sends what the model returns. Cleanest, but 10 to 20 ms later.
    Strong = 2,
}

/// The capture thread's side.
pub struct NoiseReducer {
    controls: Arc<Controls>,
    worker: Thread,
    is_ready: Arc<AtomicBool>,
    mode: NoiseReduction,
    recording: Recording,
    recordings: Producer<Recording>,
    filters: Consumer<Filter>,
    filter: LiveFilter,
}

/// A frame of microphone audio on its way to the model.
#[derive(Clone, Copy)]
struct Recording {
    samples: Frame,
    len: usize,
    recorded_at_hns: u64,
    mode: NoiseReduction,
}

impl Recording {
    const EMPTY: Self = Self {
        samples: [0.0; FRAME],
        len: 0,
        recorded_at_hns: 0,
        mode: NoiseReduction::Off,
    };
}

impl NoiseReducer {
    /// The model is only loaded once it is needed. Its thread ends when this is dropped.
    pub fn start(
        controls: Arc<Controls>,
        transmitter: Arc<Mutex<Transmitter>>,
    ) -> io::Result<Self> {
        let (recordings, incoming) = RingBuffer::new(CAPACITY);
        let (outgoing, filters) = RingBuffer::new(CAPACITY);
        let is_ready = Arc::new(AtomicBool::new(false));
        let worker = Worker {
            controls: Arc::clone(&controls),
            is_ready: Arc::clone(&is_ready),
            recordings: incoming,
            filters: outgoing,
            transmitter,
        };
        let thread = thread::Builder::new()
            .name("noise reduction".into())
            .spawn(move || worker.run())?;
        Ok(Self {
            controls,
            worker: thread.thread().clone(),
            is_ready,
            mode: NoiseReduction::Off,
            recording: Recording::EMPTY,
            recordings,
            filters,
            filter: LiveFilter::new(),
        })
    }

    /// Returns `true` if this voice will be sent by the model's thread. Otherwise `voice` is
    /// ready to be sent, filtered if that is enabled. Never allocates or waits.
    pub fn takes_over(&mut self, voice: &mut [f32], recorded_at_hns: u64) -> bool {
        let mode = self.controls.noise_reduction();
        if mode != self.mode {
            self.mode = mode;
            self.recording.len = 0;
            self.filter = LiveFilter::new();
            while self.filters.pop().is_ok() {}
            self.worker.unpark();
        }
        // Until the model is loaded, an unfiltered voice is better than none.
        if mode == NoiseReduction::Off || !self.is_ready.load(Relaxed) {
            return false;
        }
        self.pass_on(voice, recorded_at_hns);
        if mode == NoiseReduction::Strong {
            return true;
        }
        if self.filter.is_settled() {
            let mut newest = None;
            while let Ok(filter) = self.filters.pop() {
                newest = Some(filter);
            }
            if let Some(filter) = newest {
                self.filter.adjust(filter);
            }
        }
        self.filter.process(voice);
        false
    }

    fn pass_on(&mut self, voice: &[f32], recorded_at_hns: u64) {
        let mut taken = 0;
        while taken < voice.len() {
            let recording = &mut self.recording;
            if recording.len == 0 {
                recording.recorded_at_hns = recorded_at_hns + to_hns(taken);
                recording.mode = self.mode;
            }
            let len = (FRAME - recording.len).min(voice.len() - taken);
            recording.samples[recording.len..recording.len + len]
                .copy_from_slice(&voice[taken..taken + len]);
            recording.len += len;
            taken += len;
            if recording.len == FRAME {
                let _ = self.recordings.push(*recording);
                recording.len = 0;
                self.worker.unpark();
            }
        }
    }
}

impl Drop for NoiseReducer {
    fn drop(&mut self) {
        // The thread notices that its queue was abandoned. Waiting for it here could take as
        // long as loading the model, and it uses nothing that has to be gone by then.
        let (unused, _) = RingBuffer::new(1);
        self.recordings = unused;
        self.worker.unpark();
    }
}

/// The model's side.
struct Worker {
    controls: Arc<Controls>,
    is_ready: Arc<AtomicBool>,
    recordings: Consumer<Recording>,
    filters: Producer<Filter>,
    transmitter: Arc<Mutex<Transmitter>>,
}

impl Worker {
    fn run(mut self) {
        while !self.recordings.is_abandoned() {
            if self.is_enabled() {
                self.reduce_noise();
            } else {
                // Spurious wake-ups only repeat the checks.
                thread::park();
            }
        }
    }

    fn is_enabled(&self) -> bool {
        self.controls.noise_reduction() != NoiseReduction::Off
    }

    /// Returns when it is no longer needed, which also releases the model's memory.
    fn reduce_noise(&mut self) {
        let mut denoiser = Denoiser::load();
        let mut designer = FilterDesigner::new();
        // Only now, because loading keeps a processor core busy.
        let _realtime = RealtimeGuard::enter();
        self.is_ready.store(true, Relaxed);
        while self.is_enabled() && !self.recordings.is_abandoned() {
            let Ok(recording) = self.recordings.pop() else {
                thread::park();
                continue;
            };
            let mut clean = [0.0; FRAME];
            denoiser.process(&recording.samples, &mut clean);
            // Keeps the designer's history complete, whatever the mode is right now.
            let filter = designer.design(&recording.samples, &clean);
            match recording.mode {
                NoiseReduction::Strong => {
                    let delay_hns = to_hns(Denoiser::DELAY);
                    self.transmitter
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .send(&clean, recording.recorded_at_hns.saturating_sub(delay_hns));
                }
                // A full queue means that recording has stopped.
                _ => _ = self.filters.push(filter),
            }
        }
        self.is_ready.store(false, Relaxed);
        while self.recordings.pop().is_ok() {}
    }
}
