use crate::{Controls, EchoRemover, VoiceLink};
use std::sync::Arc;
use zackig_audio::{CaptureBlock, StreamFormat, now_hns};
use zackig_dsp::{Gate, Resampler, SAMPLE_RATE, Transmit};
use zackig_proto::{Flags, Kind, MAX_SAMPLES, VoiceHeader};

/// Conversion between sample rates can leave single samples over. Those travel with the
/// next block, because a packet of their own would cost more than it brings.
const SMALLEST_PACKET: usize = 16;
/// Share of the meter's level kept per packet-sized block.
const METER_DECAY_PER_SAMPLE: f32 = 0.9998;

/// Turns microphone audio into packets, on the capture thread itself.
pub struct Uplink {
    link: Arc<VoiceLink>,
    controls: Arc<Controls>,
    gate: Gate,
    /// Not needed for devices that already run at the network's sample rate.
    resampler: Option<Resampler>,
    step: f64,
    echo_remover: Option<EchoRemover>,
    /// The latest block at the network's sample rate, before echo removal.
    converted: Vec<f32>,
    /// Audio ready to be sent.
    pending: Vec<f32>,
    timestamp: u32,
    meter: f32,
}

impl Uplink {
    pub fn new(link: Arc<VoiceLink>, controls: Arc<Controls>) -> Self {
        Self {
            link,
            controls,
            gate: Gate::new(),
            resampler: None,
            step: 1.0,
            echo_remover: None,
            converted: Vec::new(),
            pending: Vec::new(),
            timestamp: 0,
            meter: 0.0,
        }
    }

    /// Makes echo cancellation available. It still has to be enabled in [`Controls`].
    pub fn with_echo_remover(mut self, remover: EchoRemover) -> Self {
        self.echo_remover = Some(remover);
        self
    }

    /// Prepares for a device. All memory needed while running is reserved here.
    pub fn set_format(&mut self, format: StreamFormat) {
        self.step = f64::from(format.sample_rate) / f64::from(SAMPLE_RATE);
        self.resampler = (format.sample_rate != SAMPLE_RATE).then(|| Resampler::new(self.step));
        self.pending.clear();
        // Rounding and samples left over from before need a little extra room, and echo
        // removal releases whole frames at once.
        let largest_block = (f64::from(format.max_block_frames) / self.step) as usize + 2;
        self.converted.reserve(largest_block);
        self.pending
            .reserve(largest_block + SMALLEST_PACKET + MAX_SAMPLES);
    }

    pub fn process(&mut self, block: &CaptureBlock<'_>) {
        self.converted.clear();
        match &mut self.resampler {
            None => self.converted.extend_from_slice(block.samples),
            Some(resampler) => {
                let converted = &mut self.converted;
                resampler.process(self.step, block.samples, |sample| converted.push(sample));
            }
        }
        // How much older than this block the first pending sample is.
        let mut lag = self.pending.len();
        match &mut self.echo_remover {
            Some(remover) if self.controls.cancels_echo() => {
                lag += remover.delay();
                remover.process(&self.converted, &mut self.pending);
            }
            _ => self.pending.extend_from_slice(&self.converted),
        }
        let mode = self.controls.gate_mode();
        let mut sent = 0;
        while self.pending.len() - sent >= SMALLEST_PACKET {
            let len = (self.pending.len() - sent).min(MAX_SAMPLES);
            let samples = &mut self.pending[sent..sent + len];
            self.meter *= METER_DECAY_PER_SAMPLE.powi(len as i32);
            self.meter = samples.iter().fold(self.meter, |max, s| max.max(s.abs()));
            let decision = self.gate.process(mode, samples);
            if let Transmit::Block { start, end } = decision {
                let to_hns = |samples: usize| samples as u64 * 10_000_000 / u64::from(SAMPLE_RATE);
                let recorded_hns =
                    (block.captured_at_hns + to_hns(sent)).saturating_sub(to_hns(lag));
                let age_us = now_hns().saturating_sub(recorded_hns) / 10;
                let header = VoiceHeader {
                    kind: Kind::Voice,
                    flags: Flags { start, end },
                    sender_delay_us: u32::try_from(age_us)
                        .unwrap_or(u32::MAX)
                        .saturating_add(self.link.round_trip_us() / 2),
                    timestamp: self.timestamp,
                    address: 0,
                };
                self.link.send(header, samples);
            }
            self.controls
                .report_input(self.meter, decision != Transmit::Nothing);
            // Time passes during silence too; listeners rely on that to keep their delay.
            self.timestamp = self.timestamp.wrapping_add(len as u32);
            sent += len;
        }
        self.pending.drain(..sent);
    }
}
