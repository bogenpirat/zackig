use super::*;
use std::f64::consts::TAU;

/// A sender and a receiver with independent clocks and a network between them.
struct Simulation {
    packet_len: usize,
    block_len: usize,
    output_rate: u32,
    sender_drift_ppm: f64,
    seconds: f64,
    /// Network delay in ms for a packet number, or `None` to lose the packet.
    network: fn(u64) -> Option<f64>,
    /// Whether packets can overtake each other. Otherwise one late packet holds up
    /// everything behind it, as a busy switch or a paused thread does.
    reorders: bool,
}

impl Default for Simulation {
    fn default() -> Self {
        Self {
            packet_len: 128,
            block_len: 128,
            output_rate: SAMPLE_RATE,
            sender_drift_ppm: 0.0,
            seconds: 30.0,
            network: |_| Some(0.2),
            reorders: false,
        }
    }
}

struct Outcome {
    /// Time between sending a sample and playing it, in ms, for every block of the last
    /// third of the run.
    delays_ms: Vec<f64>,
    /// Losses and stalls during that last third.
    late: JitterStats,
    output: Vec<f32>,
}

impl Outcome {
    fn max_delay(&self) -> f64 {
        self.delays_ms.iter().copied().fold(0.0, f64::max)
    }

    /// Largest jump between neighbouring samples, ignoring the start-up phase.
    fn steepest_step(&self) -> f32 {
        self.output[SAMPLE_RATE as usize..]
            .windows(2)
            .map(|pair| (pair[1] - pair[0]).abs())
            .fold(0.0, f32::max)
    }
}

/// A 300 Hz tone with amplitude 0.5. Its steepest step is 0.02 per sample at 48 kHz.
fn tone(position: u64) -> f32 {
    (0.5 * (TAU * 300.0 * position as f64 / f64::from(SAMPLE_RATE)).sin()) as f32
}

impl Simulation {
    fn run(&self) -> Outcome {
        let sender_rate = f64::from(SAMPLE_RATE) * (1.0 + self.sender_drift_ppm / 1e6);
        let packet_time = self.packet_len as f64 / sender_rate;
        let block_time = self.block_len as f64 / f64::from(self.output_rate);
        // A packet can only leave once its last sample was recorded.
        let mut arrivals: Vec<(f64, u64)> = (0..(self.seconds / packet_time) as u64)
            .filter_map(|n| {
                let delay_ms = (self.network)(n)?;
                Some(((n + 1) as f64 * packet_time + delay_ms / 1e3, n))
            })
            .collect();
        if self.reorders {
            arrivals.sort_by(|a, b| a.0.total_cmp(&b.0));
        } else {
            let mut latest = 0.0;
            for (arrival, _) in &mut arrivals {
                latest = f64::max(latest, *arrival);
                *arrival = latest;
            }
        }
        let mut arrivals = arrivals.into_iter().peekable();

        let mut buffer = JitterBuffer::new(self.output_rate, self.block_len);
        let mut outcome = Outcome {
            delays_ms: Vec::new(),
            late: JitterStats::default(),
            output: Vec::new(),
        };
        let blocks = (self.seconds / block_time) as usize - 10;
        let mut before = JitterStats::default();
        for block in 0..blocks {
            let now = block as f64 * block_time + 0.000_37;
            while let Some((arrival, n)) = arrivals.next_if(|(arrival, _)| *arrival <= now) {
                let age = ((now - arrival) * f64::from(SAMPLE_RATE)) as u32;
                let first = n * self.packet_len as u64;
                let samples = (first..).take(self.packet_len).map(tone);
                let samples: Vec<f32> = samples.collect();
                buffer.push(first as u32, age, false, samples.into_iter());
            }
            let settled = block >= blocks * 2 / 3;
            if settled {
                let playing = buffer.timeline.read as f64 / sender_rate;
                outcome.delays_ms.push((now - playing) * 1e3);
            } else {
                before = buffer.stats();
            }
            let mut samples = vec![0.0; self.block_len];
            buffer.mix_into(&mut samples, 1.0);
            outcome.output.extend(samples);
        }
        outcome.late = JitterStats {
            lost: buffer.stats().lost - before.lost,
            stalls: buffer.stats().stalls - before.stalls,
            repeats: buffer.stats().repeats - before.repeats,
        };
        outcome
    }
}

const CLEAN: JitterStats = JitterStats {
    lost: 0,
    stalls: 0,
    repeats: 0,
};

#[test]
fn perfect_network_settles_at_minimal_delay() {
    let outcome = Simulation::default().run();
    assert_eq!(outcome.late, CLEAN);
    // 2.67 ms each for packet and block, 0.67 ms of reserve, 0.2 ms of network.
    assert!(outcome.max_delay() < 6.4, "{} ms", outcome.max_delay());
    assert!(outcome.steepest_step() < 0.03);
}

#[test]
fn any_mix_of_block_sizes_and_rates_plays_cleanly() {
    for packet_len in [96, 128, 144, 480] {
        for (block_len, output_rate) in [(96, 48_000), (128, 48_000), (441, 44_100), (480, 48_000)]
        {
            let outcome = Simulation {
                packet_len,
                block_len,
                output_rate,
                ..Simulation::default()
            }
            .run();
            let label = format!("{packet_len} -> {block_len}@{output_rate}");
            assert_eq!(outcome.late, CLEAN, "{label}");
            assert!(outcome.steepest_step() < 0.03, "{label}");
            let block_ms = block_len as f64 * 1e3 / f64::from(output_rate);
            let limit = packet_len as f64 / 48.0 + block_ms + 1.5;
            let delay = outcome.max_delay();
            assert!(delay < limit, "{label}: {delay} ms, limit {limit} ms");
        }
    }
}

#[test]
fn clock_drift_neither_builds_up_delay_nor_interrupts_audio() {
    for sender_drift_ppm in [-200.0, 200.0] {
        let outcome = Simulation {
            sender_drift_ppm,
            seconds: 300.0,
            ..Simulation::default()
        }
        .run();
        // Uncorrected, 200 ppm would shift the delay by 60 ms over this run.
        assert_eq!(outcome.late, CLEAN, "{sender_drift_ppm} ppm");
        let delay = outcome.max_delay();
        // While delay is falling, the lowest margin of the last 8 s lags 1.6 ms behind.
        assert!(delay < 8.2, "{sender_drift_ppm} ppm: {delay} ms");
    }
}

#[test]
fn recurring_jitter_is_absorbed_after_a_short_while() {
    let outcome = Simulation {
        // Every 400th packet (about once per second) is 6 ms late.
        network: |n| Some(if n % 400 == 399 { 6.2 } else { 0.2 }),
        ..Simulation::default()
    }
    .run();
    assert_eq!(outcome.late, CLEAN);
    assert!(outcome.max_delay() < 13.0, "{} ms", outcome.max_delay());
}

#[test]
fn delay_shrinks_again_once_the_network_is_calm() {
    let outcome = Simulation {
        seconds: 60.0,
        // Rough first 10 seconds, perfect afterwards.
        network: |n| Some(if n < 3_750 && n % 40 == 39 { 15.0 } else { 0.2 }),
        ..Simulation::default()
    }
    .run();
    assert_eq!(outcome.late, CLEAN);
    assert!(outcome.max_delay() < 6.4, "{} ms", outcome.max_delay());
}

#[test]
fn lost_packets_are_hidden_and_add_no_delay() {
    let outcome = Simulation {
        network: |n| (n % 50 != 49).then_some(0.2),
        ..Simulation::default()
    }
    .run();
    assert!(outcome.late.lost > 0);
    assert!(outcome.max_delay() < 6.5, "{} ms", outcome.max_delay());
    assert!(
        outcome.steepest_step() < 0.06,
        "audible click: {}",
        outcome.steepest_step()
    );
}

#[test]
fn reordered_packets_are_put_back_in_order() {
    let outcome = Simulation {
        network: |n| Some(if n % 10 == 0 { 3.1 } else { 0.2 }),
        reorders: true,
        ..Simulation::default()
    }
    .run();
    assert_eq!(outcome.late, CLEAN);
    assert!(outcome.steepest_step() < 0.03);
}

fn speak(buffer: &mut JitterBuffer, first: u32, packets: u32) -> Vec<f32> {
    let mut output = Vec::new();
    for n in 0..packets {
        let ends = n == packets - 1;
        buffer.push(first.wrapping_add(n * 128), 0, ends, [0.5; 128].into_iter());
        let mut block = [0.0; 128];
        buffer.mix_into(&mut block, 1.0);
        output.extend(block);
    }
    output
}

#[test]
fn announced_silence_is_not_concealed() {
    let mut buffer = JitterBuffer::new(SAMPLE_RATE, 128);
    speak(&mut buffer, 0, 20);
    let mut rest = [0.0; 1_024];
    buffer.mix_into(&mut rest, 1.0);
    assert!(buffer.is_silent());
    assert_eq!(rest[512..], [0.0; 512]);
    assert_eq!(buffer.stats(), CLEAN);
}

#[test]
fn speech_resumes_in_full_after_any_silence() {
    for pause in [64, 5_000, 48_000 * 12] {
        let mut buffer = JitterBuffer::new(SAMPLE_RATE, 128);
        speak(&mut buffer, 0, 20);
        for _ in 0..pause / 128 {
            buffer.mix_into(&mut [0.0; 128], 1.0);
        }
        let mut output = speak(&mut buffer, 20 * 128 + pause, 20);
        let mut tail = [0.0; 1_024];
        buffer.mix_into(&mut tail, 1.0);
        output.extend(tail);
        let heard = output.iter().filter(|s| **s > 0.4).count();
        assert!(heard >= 20 * 128 - 16, "pause {pause}: {heard} samples");
        assert_eq!(buffer.stats(), CLEAN);
    }
}

#[test]
fn timestamps_may_wrap_around_or_jump() {
    let mut buffer = JitterBuffer::new(SAMPLE_RATE, 128);
    let output = speak(&mut buffer, u32::MAX - 1_000, 20);
    assert!(output[1_000..].iter().all(|s| *s > 0.4));
    // A sender that restarted counts from somewhere else entirely.
    let output = speak(&mut buffer, 123_456_789, 20);
    assert!(output[1_000..].iter().all(|s| *s > 0.4));
}

#[test]
fn speaker_who_vanishes_fades_out() {
    let mut buffer = JitterBuffer::new(SAMPLE_RATE, 128);
    for n in 0..20 {
        buffer.push(n * 128, 0, false, [0.5; 128].into_iter());
        buffer.mix_into(&mut [0.0; 128], 1.0);
    }
    let mut rest = [0.0; 4_800];
    buffer.mix_into(&mut rest, 1.0);
    assert!(buffer.is_silent());
    assert_eq!(rest[4_000..], [0.0; 800]);
}

/// Speaks without interruption from `timestamp` on. Returns the share that was audible.
fn share_heard(buffer: &mut JitterBuffer, timestamp: u32, seconds: u32, len: usize) -> f64 {
    let blocks = (SAMPLE_RATE * seconds) as usize / len;
    let mut heard = 0;
    for n in 0..blocks {
        let first = timestamp.wrapping_add((n * len) as u32);
        buffer.push(first, 0, false, vec![0.5; len].into_iter());
        let mut block = vec![0.0; len];
        buffer.mix_into(&mut block, 1.0);
        heard += block.iter().filter(|s| **s > 0.4).count();
    }
    heard as f64 / (blocks * len) as f64
}

#[test]
fn speaker_is_heard_again_after_their_recording_paused() {
    for len in [128, 480] {
        for pause_ms in (10..400).step_by(10) {
            let mut buffer = JitterBuffer::new(SAMPLE_RATE, len);
            share_heard(&mut buffer, 0, 2, len);
            buffer.mix_into(&mut vec![0.0; pause_ms * 48], 1.0);
            // Timestamps count recorded samples, so they continue without a gap.
            let share = share_heard(&mut buffer, SAMPLE_RATE * 2, 2, len);
            assert!(share > 0.95, "{pause_ms} ms, blocks of {len}: {share}");
        }
    }
}

#[test]
fn speaker_is_heard_again_if_their_clock_fell_behind_during_a_silence() {
    for len in [128, 480] {
        for behind_ms in (0..400).step_by(5) {
            let mut buffer = JitterBuffer::new(SAMPLE_RATE, len);
            share_heard(&mut buffer, 0, 2, len);
            let end = SAMPLE_RATE * 2;
            buffer.push(end, 0, true, vec![0.5; len].into_iter());
            buffer.mix_into(&mut vec![0.0; SAMPLE_RATE as usize], 1.0);
            let resumed = end + SAMPLE_RATE - behind_ms * 48;
            let share = share_heard(&mut buffer, resumed, 2, len);
            assert!(share > 0.95, "{behind_ms} ms, blocks of {len}: {share}");
        }
    }
}

#[test]
fn repeated_packets_do_not_interrupt_a_silence() {
    let mut buffer = JitterBuffer::new(SAMPLE_RATE, 128);
    speak(&mut buffer, 0, 20);
    buffer.mix_into(&mut [0.0; 1_024], 1.0);
    buffer.push(19 * 128, 0, true, [0.5; 128].into_iter());
    let mut block = [0.0; 128];
    buffer.mix_into(&mut block, 1.0);
    assert_eq!(block, [0.0; 128]);
    assert!(buffer.is_silent());
    assert_eq!(buffer.stats().repeats, 1);
}

#[test]
fn long_losses_add_no_delay() {
    for len in [128_u32, 480] {
        for lost_blocks in [1, 5, 10, 20, 40] {
            let mut buffer = JitterBuffer::new(SAMPLE_RATE, len as usize);
            share_heard(&mut buffer, 0, 2, len as usize);
            let next = SAMPLE_RATE * 2 / len * len;
            let before = buffer.samples_until(next);
            let lost = lost_blocks * len;
            buffer.mix_into(&mut vec![0.0; lost as usize], 1.0);
            buffer.push(next + lost, 0, false, vec![0.5; len as usize].into_iter());
            let added = buffer.samples_until(next + lost) - before;
            assert!(added.abs() <= 16, "{lost} lost, blocks of {len}: {added}");
        }
    }
}
