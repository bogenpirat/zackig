use crate::{Controls, VoiceLink};
use std::sync::Arc;
use zackig_audio::now_hns;
use zackig_dsp::{Gate, SAMPLE_RATE, Transmit};
use zackig_proto::{Flags, Kind, MAX_SAMPLES, VoiceHeader};

/// Conversion between sample rates can leave single samples over. Those travel with the
/// next block, because a packet of their own would cost more than it brings.
const SMALLEST_PACKET: usize = 16;
/// Share of the meter's level kept per packet-sized block.
const METER_DECAY_PER_SAMPLE: f32 = 0.9998;

/// Decides what is worth sending and sends it. The last step for microphone audio.
pub struct Transmitter {
    link: Arc<VoiceLink>,
    controls: Arc<Controls>,
    gate: Gate,
    pending: Vec<f32>,
    timestamp: u32,
    meter: f32,
}

impl Transmitter {
    pub fn new(link: Arc<VoiceLink>, controls: Arc<Controls>) -> Self {
        Self {
            link,
            controls,
            gate: Gate::new(),
            pending: Vec::new(),
            timestamp: 0,
            meter: 0.0,
        }
    }

    /// Prepares for blocks of up to this many samples, so that sending never allocates.
    pub fn reserve(&mut self, largest_block: usize) {
        self.pending.clear();
        self.pending.reserve(largest_block + SMALLEST_PACKET);
    }

    /// `recorded_at_hns` is when the first of the samples was recorded.
    pub fn send(&mut self, samples: &[f32], recorded_at_hns: u64) {
        let recorded_at_hns = recorded_at_hns.saturating_sub(to_hns(self.pending.len()));
        self.pending.extend_from_slice(samples);
        let mode = self.controls.gate_mode();
        let mut sent = 0;
        while self.pending.len() - sent >= SMALLEST_PACKET {
            let len = (self.pending.len() - sent).min(MAX_SAMPLES);
            let samples = &mut self.pending[sent..sent + len];
            self.meter *= METER_DECAY_PER_SAMPLE.powi(len as i32);
            self.meter = samples.iter().fold(self.meter, |max, s| max.max(s.abs()));
            let decision = self.gate.process(mode, samples);
            if let Transmit::Block { start, end } = decision {
                let age_us = now_hns().saturating_sub(recorded_at_hns + to_hns(sent)) / 10;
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

/// Duration of this many samples in units of 100 ns.
pub fn to_hns(samples: usize) -> u64 {
    samples as u64 * 10_000_000 / u64::from(SAMPLE_RATE)
}
