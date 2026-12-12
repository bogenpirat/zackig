use crate::link::Incoming;
use crate::{Controls, EchoReference, VoiceLink};
use rtrb::Consumer;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use zackig_audio::{RenderBlock, StreamFormat, now_hns};
use zackig_dsp::{JitterBuffer, Limiter, SAMPLE_RATE};
use zackig_proto::UserId;

/// More simultaneous speakers than anyone could follow.
const MAX_SPEAKERS: usize = 16;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SpeakerStatus {
    pub user: UserId,
    pub is_talking: bool,
    /// From the speaker's microphone driver to our playback driver.
    pub delay_ms: f32,
    /// Audio replaced because packets were late or lost, since they first spoke.
    pub lost_ms: f32,
    /// Packets ignored because their audio was already there.
    pub repeats: u64,
}

/// Data exchanged with the window. The playback thread never waits for this lock.
#[derive(Default)]
pub struct PlaybackShared {
    state: Mutex<SharedState>,
}

struct SharedState {
    volumes: HashMap<UserId, f32>,
    speakers: Vec<SpeakerStatus>,
}

impl Default for SharedState {
    fn default() -> Self {
        Self {
            volumes: HashMap::new(),
            speakers: Vec::with_capacity(MAX_SPEAKERS),
        }
    }
}

impl PlaybackShared {
    /// 1.0 is the original volume.
    pub fn set_volume(&self, user: UserId, volume: f32) {
        self.lock().volumes.insert(user, volume);
    }

    pub fn volume(&self, user: UserId) -> f32 {
        self.lock().volumes.get(&user).copied().unwrap_or(1.0)
    }

    pub fn speakers(&self) -> Vec<SpeakerStatus> {
        self.lock().speakers.clone()
    }

    fn lock(&self) -> MutexGuard<'_, SharedState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Mixes all speakers, on the playback thread and at the last possible moment.
pub struct Playback {
    incoming: Consumer<Incoming>,
    link: Arc<VoiceLink>,
    controls: Arc<Controls>,
    shared: Arc<PlaybackShared>,
    slots: Vec<Slot>,
    limiter: Limiter,
    sample_rate: u32,
    echo_reference: Option<EchoReference>,
}

struct Slot {
    user: Option<UserId>,
    buffer: JitterBuffer,
    volume: f32,
    delay_us: f32,
}

impl Playback {
    pub fn new(
        incoming: Consumer<Incoming>,
        link: Arc<VoiceLink>,
        controls: Arc<Controls>,
        shared: Arc<PlaybackShared>,
    ) -> Self {
        Self {
            incoming,
            link,
            controls,
            shared,
            slots: Vec::new(),
            limiter: Limiter::new(),
            sample_rate: SAMPLE_RATE,
            echo_reference: None,
        }
    }

    /// Reports everything played, so that its echo can be removed from the microphone.
    pub fn with_echo_reference(mut self, reference: EchoReference) -> Self {
        self.echo_reference = Some(reference);
        self
    }

    /// Prepares for a device. All memory needed while running is reserved here.
    pub fn set_format(&mut self, format: StreamFormat) {
        self.sample_rate = format.sample_rate;
        if let Some(reference) = &mut self.echo_reference {
            reference.set_sample_rate(format.sample_rate);
        }
        self.slots = (0..MAX_SPEAKERS)
            .map(|_| Slot {
                user: None,
                buffer: JitterBuffer::new(format.sample_rate, format.period_frames as usize),
                volume: 1.0,
                delay_us: 0.0,
            })
            .collect();
    }

    pub fn render(&mut self, block: RenderBlock<'_>) {
        let now = now_hns();
        let queued_us = block.queued_frames as f32 * 1e6 / self.sample_rate as f32;
        while let Ok(packet) = self.incoming.pop() {
            self.accept(&packet, now, queued_us);
        }
        self.exchange_with_window();
        block.samples.fill(0.0);
        for slot in self.slots.iter_mut().filter(|slot| slot.user.is_some()) {
            slot.buffer.mix_into(block.samples, slot.volume);
        }
        self.limiter.process(block.samples);
        if self.controls.is_deafened() {
            block.samples.fill(0.0);
        }
        if self.controls.cancels_echo()
            && let Some(reference) = &mut self.echo_reference
        {
            reference.played(block.samples);
        }
    }

    fn accept(&mut self, packet: &Incoming, now_hns: u64, queued_us: f32) {
        let Some(index) = self.slot_for(packet.speaker) else {
            return;
        };
        let slot = &mut self.slots[index];
        let age_hns = now_hns.saturating_sub(packet.arrived_hns);
        let age = (age_hns * u64::from(SAMPLE_RATE) / 10_000_000) as u32;
        let samples = packet.samples().iter().map(|&s| f32::from(s) / 32_768.0);
        slot.buffer
            .push(packet.timestamp, age, packet.ends, samples);

        let wait_us = slot.buffer.samples_until(packet.timestamp) as f32 * 1e6 / SAMPLE_RATE as f32;
        let delay_us = packet.sender_delay_us as f32
            + self.link.round_trip_us() as f32 / 2.0
            + age_hns as f32 / 10.0
            + wait_us
            + queued_us;
        slot.delay_us += (delay_us - slot.delay_us) * if slot.delay_us == 0.0 { 1.0 } else { 0.02 };
    }

    /// The slot of this speaker, taking over an unused one if they are new.
    fn slot_for(&mut self, user: UserId) -> Option<usize> {
        let find = |matches: &dyn Fn(&Slot) -> bool| self.slots.iter().position(matches);
        if let Some(known) = find(&|slot| slot.user == Some(user)) {
            return Some(known);
        }
        let index =
            find(&|slot| slot.user.is_none()).or_else(|| find(&|slot| slot.buffer.is_silent()))?;
        let slot = &mut self.slots[index];
        slot.user = Some(user);
        slot.volume = 1.0;
        slot.delay_us = 0.0;
        slot.buffer.reset();
        Some(index)
    }

    fn exchange_with_window(&mut self) {
        // If the window is busy with it right now, the next block is early enough.
        let Ok(mut shared) = self.shared.state.try_lock() else {
            return;
        };
        shared.speakers.clear();
        for slot in &mut self.slots {
            let Some(user) = slot.user else { continue };
            slot.volume = shared.volumes.get(&user).copied().unwrap_or(1.0);
            let stats = slot.buffer.stats();
            shared.speakers.push(SpeakerStatus {
                user,
                is_talking: !slot.buffer.is_silent(),
                delay_ms: slot.delay_us / 1e3,
                lost_ms: stats.lost as f32 * 1e3 / SAMPLE_RATE as f32,
                repeats: stats.repeats,
            });
        }
    }
}
