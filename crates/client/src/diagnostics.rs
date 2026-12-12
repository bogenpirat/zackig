//! Records problems, so that a dropout can still be explained afterwards.

use crate::{PlaybackShared, SpeakerStatus, VoiceLink};
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::time::{Duration, Instant};
use zackig_dsp::SAMPLE_RATE;
use zackig_proto::UserId;

/// Receives one line of text per event. Never called from audio threads.
pub type Log = Arc<dyn Fn(&str) + Send + Sync>;

/// Often enough to tell when something happened, rare enough to keep the log readable.
const REPORT_INTERVAL: Duration = Duration::from_secs(10);

/// Problems since the last report. Audio threads only ever add to these.
#[derive(Default)]
pub struct Problems {
    recording_gaps: AtomicU64,
    unrecorded_samples: AtomicU64,
    discontinuities: AtomicU64,
    refused_packets: AtomicU64,
}

impl Problems {
    /// Audio is missing between two blocks that were about to be sent.
    pub fn recording_gap(&self, samples: usize) {
        self.recording_gaps.fetch_add(1, Relaxed);
        self.unrecorded_samples.fetch_add(samples as u64, Relaxed);
    }

    /// Windows announced that it lost recorded audio.
    pub fn discontinuity(&self) {
        self.discontinuities.fetch_add(1, Relaxed);
    }

    /// A received packet found no room because playback does not fetch any.
    pub fn refused_packet(&self) {
        self.refused_packets.fetch_add(1, Relaxed);
    }

    /// Describes everything that happened since the last call.
    fn take(&self) -> Vec<String> {
        let mut found = Vec::new();
        let gaps = self.recording_gaps.swap(0, Relaxed);
        let unrecorded = self.unrecorded_samples.swap(0, Relaxed);
        if gaps > 0 {
            let ms = unrecorded * 1_000 / u64::from(SAMPLE_RATE);
            found.push(format!("recording gaps: {gaps} ({ms} ms)"));
        }
        let discontinuities = self.discontinuities.swap(0, Relaxed);
        if discontinuities > 0 {
            found.push(format!(
                "recording losses reported by Windows: {discontinuities}"
            ));
        }
        let refused = self.refused_packets.swap(0, Relaxed);
        if refused > 0 {
            found.push(format!(
                "packets refused because nothing is played: {refused}"
            ));
        }
        found
    }
}

/// Regularly writes new problems to the log.
pub struct Reporter {
    log: Log,
    link: Arc<VoiceLink>,
    playback: Arc<PlaybackShared>,
    reported: HashMap<UserId, SpeakerStatus>,
    next_at: Instant,
}

impl Reporter {
    pub fn new(log: Log, link: Arc<VoiceLink>, playback: Arc<PlaybackShared>) -> Self {
        Self {
            log,
            link,
            playback,
            reported: HashMap::new(),
            next_at: Instant::now() + REPORT_INTERVAL,
        }
    }

    pub fn log(&self) -> Log {
        Arc::clone(&self.log)
    }

    pub fn report_if_due(&mut self) {
        if Instant::now() >= self.next_at {
            self.report();
        }
    }

    pub fn report(&mut self) {
        self.next_at = Instant::now() + REPORT_INTERVAL;
        let mut found = self.link.problems().take();
        for speaker in self.playback.speakers() {
            let before = self.reported.insert(speaker.user, speaker);
            found.extend(describe_speaker(&speaker, before.as_ref()));
        }
        if !found.is_empty() {
            (self.log)(&format!("problems: {}", found.join(", ")));
        }
    }
}

fn describe_speaker(now: &SpeakerStatus, before: Option<&SpeakerStatus>) -> Option<String> {
    // Counting starts over when the playback device is opened again.
    let before = before.filter(|b| b.lost_ms <= now.lost_ms && b.repeats <= now.repeats);
    let lost_ms = now.lost_ms - before.map_or(0.0, |b| b.lost_ms);
    let repeats = now.repeats - before.map_or(0, |b| b.repeats);
    (lost_ms >= 1.0 || repeats > 0).then(|| {
        format!(
            "user {}: {lost_ms:.0} ms replaced and {repeats} packets ignored as repeats",
            now.user.0
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn status(lost_ms: f32, repeats: u64) -> SpeakerStatus {
        SpeakerStatus {
            user: UserId(3),
            is_talking: true,
            delay_ms: 10.0,
            lost_ms,
            repeats,
        }
    }

    #[test]
    fn problems_are_reported_once() {
        let problems = Problems::default();
        problems.recording_gap(4_800);
        problems.recording_gap(2_400);
        assert_eq!(problems.take(), ["recording gaps: 2 (150 ms)"]);
        assert!(problems.take().is_empty());
    }

    #[test]
    fn speakers_are_described_by_what_changed() {
        let before = status(100.0, 5);
        assert_eq!(describe_speaker(&before, Some(&before)), None);
        let text = describe_speaker(&status(140.0, 5), Some(&before)).unwrap();
        assert!(text.contains("user 3: 40 ms"), "{text}");
        // Smaller than before: the device was reopened and counting started over.
        let text = describe_speaker(&status(7.0, 0), Some(&before)).unwrap();
        assert!(text.contains(" 7 ms"), "{text}");
    }
}
