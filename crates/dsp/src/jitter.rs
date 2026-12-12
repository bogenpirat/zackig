//! Playback buffer for one speaker.

use crate::SAMPLE_RATE;
use crate::conceal::Concealer;
use crate::resample::Resampler;
use std::collections::VecDeque;

const CAPACITY: usize = 1 << 14;
const FAR_OFF: i64 = CAPACITY as i64 / 2;
/// Audio that should be left in the worst case (0.67 ms).
const RESERVE: i64 = 32;
/// After waiting this long for a packet the speaker counts as silent.
const GIVE_UP: i64 = SAMPLE_RATE as i64 * 60 / 1_000;
/// Largest change of playback speed. Nobody hears 0.5 %.
const MAX_SPEED_CHANGE: f64 = 0.005;
/// Error in samples at which the full speed change is used.
const FULL_CORRECTION: f64 = 24.0;
/// Delay beyond this is dropped at once instead of being played faster.
const MAX_EXCESS: i64 = SAMPLE_RATE as i64 / 10;
/// After longer silences the clocks have drifted too far to keep the previous delay.
const TRUSTED_PAUSE: i64 = SAMPLE_RATE as i64 * 10;

/// Reorders, smooths and resamples the audio of one speaker.
///
/// Delay is controlled through a single quantity: the *margin*, which is how long before
/// its turn a packet arrived. The minimum over the last seconds shows how much delay was
/// not needed. Playing slightly faster or slower keeps that minimum at a small reserve,
/// which covers network jitter, differing block sizes and clock drift alike.
pub struct JitterBuffer {
    timeline: Timeline,
    concealer: Concealer,
    resampler: Resampler,
    nominal_step: f64,
    block_len: usize,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct JitterStats {
    /// Samples that had to be invented because theirs arrived too late or never.
    pub lost: u64,
    /// Times playback had to wait for a late packet.
    pub stalls: u64,
    /// Packets ignored because their audio was already there.
    pub repeats: u64,
}

impl JitterBuffer {
    /// For a device that plays `block_len` samples at a time at `output_rate`.
    pub fn new(output_rate: u32, block_len: usize) -> Self {
        let nominal_step = f64::from(SAMPLE_RATE) / f64::from(output_rate);
        let source_block = (block_len as f64 * nominal_step).ceil() as i64;
        Self {
            timeline: Timeline::new(source_block.max(1)),
            concealer: Concealer::new(),
            resampler: Resampler::new(nominal_step),
            nominal_step,
            block_len: block_len.max(1),
        }
    }

    /// Forgets everything, to reuse the buffer for another speaker.
    pub fn reset(&mut self) {
        self.timeline.reset();
        self.concealer = Concealer::new();
    }

    /// Stores a received packet. Call this right before [`Self::mix_into`].
    ///
    /// `age` is the time since the packet arrived, in samples at [`SAMPLE_RATE`].
    /// `ends` marks the last packet before a silence.
    pub fn push(
        &mut self,
        timestamp: u32,
        age: u32,
        ends: bool,
        samples: impl ExactSizeIterator<Item = f32>,
    ) {
        self.timeline.push(timestamp, age, ends, samples);
    }

    /// Adds the next samples to `output`, scaled by `gain`.
    pub fn mix_into(&mut self, output: &mut [f32], gain: f32) {
        for block in output.chunks_mut(self.block_len) {
            let step = self.nominal_step * (1.0 + self.timeline.speed_change());
            for sample in block {
                let voice = self.resampler.next(step, || {
                    let next = self.timeline.next(step / self.nominal_step - 1.0);
                    self.concealer.next(next)
                });
                *sample += voice * gain;
            }
            self.timeline.block_played();
        }
    }

    /// Samples that will be played before the one with this timestamp.
    pub fn samples_until(&self, timestamp: u32) -> i64 {
        self.timeline.unwrap(timestamp) - self.timeline.read
    }

    pub fn is_silent(&self) -> bool {
        self.timeline.silent
    }

    pub fn stats(&self) -> JitterStats {
        self.timeline.stats
    }
}

/// Received samples on an endless time axis, and the position playback has reached.
struct Timeline {
    samples: Box<[Option<f32>]>,
    /// Next sample to play.
    read: i64,
    /// One past the newest sample received.
    end: i64,
    started: bool,
    silent: bool,
    /// The speaker announced a silence at `end`.
    ended: bool,
    /// Samples concealed at `end` while waiting for a late packet.
    stalled: i64,
    block_len: i64,
    margins: MarginHistory,
    stats: JitterStats,
}

impl Timeline {
    fn new(block_len: i64) -> Self {
        Self {
            samples: vec![None; CAPACITY].into(),
            read: 0,
            end: 0,
            started: false,
            silent: true,
            ended: true,
            stalled: 0,
            block_len,
            margins: MarginHistory::new(),
            stats: JitterStats::default(),
        }
    }

    fn reset(&mut self) {
        self.started = false;
        self.silent = true;
        self.ended = true;
        self.stalled = 0;
        self.margins.clear();
        self.stats = JitterStats::default();
    }

    /// Extends a wrapping 32-bit timestamp to the position closest to `end`.
    fn unwrap(&self, timestamp: u32) -> i64 {
        self.end + i64::from(timestamp.wrapping_sub(self.end as u32) as i32)
    }

    fn push(
        &mut self,
        timestamp: u32,
        age: u32,
        ends: bool,
        samples: impl ExactSizeIterator<Item = f32>,
    ) {
        let first = self.unwrap(timestamp);
        let next = first + samples.len() as i64;
        let distance = first - self.read;
        // Slots keep their audio after it was played, so a filled one proves nothing about
        // packets that continue at `end`. Those are new even if playback is already past them.
        let is_repeat =
            first < self.end && distance < 0 && distance > -FAR_OFF && self.slot(first).is_some();
        if self.started && is_repeat {
            self.stats.repeats += 1;
            return;
        }
        if !self.started || self.silent || distance.abs() > FAR_OFF {
            self.begin_speech(first, age);
        } else if first >= self.end {
            self.resolve_stall(first - self.end);
            self.mark_gap(first);
        }
        self.margins.record(self.margin(first, age));
        for (position, sample) in (first..next).zip(samples) {
            if position >= self.read {
                *self.slot(position) = Some(sample);
            }
        }
        if next >= self.end {
            self.end = next;
            self.ended = ends;
        }
    }

    /// How many samples before its turn a packet arrived. Between two blocks, playback is
    /// assumed to advance evenly. The result therefore does not depend on how packets and
    /// blocks happen to be aligned, which changes slowly as the clocks drift apart.
    fn margin(&self, first: i64, age: u32) -> i64 {
        first - self.read - self.block_len + i64::from(age)
    }

    /// Continues after a silence. Nothing is audible, so the delay may change freely.
    fn begin_speech(&mut self, first: i64, age: u32) {
        let pause = first - self.end;
        let usable = 0..MAX_EXCESS;
        if !self.started || pause > TRUSTED_PAUSE || !usable.contains(&self.margin(first, age)) {
            self.read = first - self.block_len - RESERVE + i64::from(age).min(self.block_len);
            self.margins.clear();
        }
        // The lead-in is silence rather than a loss.
        for position in self.read..first {
            *self.slot(position) = Some(0.0);
        }
        self.end = first;
        self.started = true;
        self.silent = false;
        self.ended = false;
        self.stalled = 0;
    }

    /// A packet arrived after playback ran dry. If it was merely late, the wait stays as
    /// additional delay. If packets before it are missing, the wait already covered them.
    fn resolve_stall(&mut self, gap: i64) {
        if self.stalled == 0 {
            return;
        }
        let covered = gap.min(self.stalled);
        self.read += covered;
        self.end += covered;
        let late = self.stalled - covered;
        if late > 0 {
            self.stats.stalls += 1;
            self.margins.delay_changed(late as f64);
        }
        self.stalled = 0;
    }

    fn mark_gap(&mut self, until: i64) {
        // After an announced silence the gap is silence, otherwise packets are missing.
        let content = self.ended.then_some(0.0);
        for position in self.end..until {
            *self.slot(position) = content;
        }
        self.end = until;
    }

    /// The next sample in order, or `None` if it has to be concealed.
    fn next(&mut self, speed_change: f64) -> Option<f32> {
        if !self.silent && self.read == self.end {
            if self.ended {
                self.silent = true;
            } else {
                self.stalled += 1;
                self.stats.lost += 1;
                if self.stalled > GIVE_UP {
                    // Catches up with the time spent waiting, or it would stay as delay.
                    self.read += self.stalled;
                    self.silent = true;
                }
                return None;
            }
        }
        let sample = if self.silent {
            Some(0.0)
        } else {
            self.margins.delay_changed(-speed_change);
            let sample = *self.slot(self.read);
            self.stats.lost += u64::from(sample.is_none());
            sample
        };
        // The axis keeps running during silence, so the delay found earlier is kept.
        self.read += 1;
        sample
    }

    fn block_played(&mut self) {
        if self.silent {
            return;
        }
        self.margins.advance(self.block_len);
        if let Some(excess) = self.margins.lowest().map(|lowest| lowest as i64 - RESERVE)
            && excess > MAX_EXCESS
        {
            self.read += excess;
            self.margins.delay_changed(-excess as f64);
        }
    }

    fn speed_change(&self) -> f64 {
        let Some(lowest) = self.margins.lowest() else {
            return 0.0;
        };
        let error = (lowest - RESERVE as f64) / FULL_CORRECTION;
        error.clamp(-1.0, 1.0) * MAX_SPEED_CHANGE
    }

    fn slot(&mut self, position: i64) -> &mut Option<f32> {
        &mut self.samples[position as usize % CAPACITY]
    }
}

/// The lowest margin of the last seconds, corrected for delay changes made since then.
struct MarginHistory {
    /// Lowest margin per finished bucket, minus the `delay` at that time.
    buckets: VecDeque<f64>,
    current: f64,
    current_len: i64,
    /// Sum of all delay added or removed on purpose.
    delay: f64,
}

impl MarginHistory {
    const BUCKET_LEN: i64 = SAMPLE_RATE as i64 / 2;
    /// Occasional hiccups up to 8 s apart stay covered without a dropout each time.
    const BUCKETS: usize = 16;

    fn new() -> Self {
        Self {
            buckets: VecDeque::with_capacity(Self::BUCKETS + 1),
            current: f64::INFINITY,
            current_len: 0,
            delay: 0.0,
        }
    }

    fn clear(&mut self) {
        self.buckets.clear();
        self.current = f64::INFINITY;
        self.current_len = 0;
    }

    fn record(&mut self, margin: i64) {
        self.current = self.current.min(margin as f64 - self.delay);
    }

    fn delay_changed(&mut self, samples: f64) {
        self.delay += samples;
    }

    fn advance(&mut self, samples: i64) {
        self.current_len += samples;
        if self.current_len >= Self::BUCKET_LEN {
            self.buckets.push_back(self.current);
            if self.buckets.len() > Self::BUCKETS {
                self.buckets.pop_front();
            }
            self.current = f64::INFINITY;
            self.current_len = 0;
        }
    }

    /// `None` until enough was observed to judge.
    fn lowest(&self) -> Option<f64> {
        let finished = self.buckets.iter().copied().reduce(f64::min)?;
        Some(finished.min(self.current) + self.delay)
    }
}

#[cfg(test)]
mod tests;
