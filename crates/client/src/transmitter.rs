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
    continuity: Continuity,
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
            continuity: Continuity::default(),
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
        // Echo removal only releases whole frames and has nothing to send in between.
        if samples.is_empty() {
            return;
        }
        // Listeners rely on timestamps following real time. This way they hear a short loss
        // instead of waiting for audio that does not exist.
        let missing = self
            .continuity
            .missing_before(recorded_at_hns, samples.len());
        if missing > 0 {
            self.timestamp = self.timestamp.wrapping_add(missing as u32);
            self.link.problems().recording_gap(missing);
        }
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

/// Notices audio that was never recorded or got lost on the way here: because the device
/// hiccuped or was opened again, or because noise reduction could not keep up.
#[derive(Default)]
struct Continuity {
    /// When the next sample should have been recorded.
    expected_hns: Option<u64>,
}

impl Continuity {
    /// More than the recording times reported by drivers fluctuate (20 ms). Listeners cope
    /// with anything shorter on their own.
    const SMALLEST_GAP_HNS: i64 = 200_000;
    /// Share of the deviation adopted per block, to follow the drift of the device's clock.
    const ADOPTED: i64 = 64;

    /// Returns how many samples are missing before a block of `len` samples.
    fn missing_before(&mut self, recorded_at_hns: u64, len: usize) -> usize {
        let expected = self.expected_hns.unwrap_or(recorded_at_hns);
        let late = recorded_at_hns as i64 - expected as i64;
        let (missing, start) = if late >= Self::SMALLEST_GAP_HNS {
            let missing = late as u64 * u64::from(SAMPLE_RATE) / 10_000_000;
            (missing as usize, recorded_at_hns)
        } else {
            // A single absurd time must not pull the expectation far back.
            let adopted = late.max(-Self::SMALLEST_GAP_HNS) / Self::ADOPTED;
            (0, expected.saturating_add_signed(adopted))
        };
        self.expected_hns = Some(start + to_hns(len));
        missing
    }
}

/// Duration of this many samples in units of 100 ns.
pub fn to_hns(samples: usize) -> u64 {
    samples as u64 * 10_000_000 / u64::from(SAMPLE_RATE)
}

#[cfg(test)]
mod tests {
    use super::*;

    const BLOCK: usize = 480;
    const START_HNS: u64 = 50_000_000;

    /// Feeds blocks whose recording times are shifted by `shift_hns(n)`. Returns the sum of
    /// the missing samples.
    fn missing(blocks: i64, shift_hns: impl Fn(i64) -> i64) -> usize {
        let mut continuity = Continuity::default();
        (0..blocks)
            .map(|n| {
                let regular = START_HNS + n as u64 * to_hns(BLOCK);
                continuity.missing_before(regular.saturating_add_signed(shift_hns(n)), BLOCK)
            })
            .sum()
    }

    #[test]
    fn steady_drifting_and_jittery_recordings_have_no_gaps() {
        assert_eq!(missing(100_000, |_| 0), 0);
        // 200 ppm of a 10 ms block are 20 units per block.
        assert_eq!(missing(100_000, |n| n * 20), 0);
        assert_eq!(missing(100_000, |n| n * -20), 0);
        assert_eq!(missing(100_000, |n| if n % 2 == 0 { 80_000 } else { 0 }), 0);
    }

    #[test]
    fn a_gap_is_counted_once_and_in_full() {
        // 100 ms are missing from block 50 on.
        assert_eq!(
            missing(1_000, |n| if n < 50 { 0 } else { 1_000_000 }),
            4_800
        );
        // Too short to be told apart from fluctuation.
        assert_eq!(missing(1_000, |n| if n < 50 { 0 } else { 100_000 }), 0);
    }

    #[test]
    fn one_wrong_recording_time_changes_nothing() {
        let shift = |n| if n == 50 { -(START_HNS as i64) } else { 0 };
        assert_eq!(missing(1_000, shift), 0);
    }
}
