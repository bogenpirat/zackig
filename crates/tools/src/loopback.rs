use crate::options::{for_each_option, parse_device_option};
use std::error::Error;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;
use zackig_audio::{Stream, now_hns, open_capture, open_render};
use zackig_client::AudioConfig;

/// Wake-up timing of one audio thread, written there and read by the main thread.
#[derive(Default)]
struct Timing {
    last_hns: AtomicU64,
    wakes: AtomicU64,
    max_gap_hns: AtomicU64,
    frames: AtomicU64,
    /// Sum over all wakes; capture age or queued playback, depending on the side.
    delay_hns: AtomicU64,
    glitches: AtomicU64,
}

impl Timing {
    fn reset(&self) {
        for counter in [
            &self.last_hns,
            &self.wakes,
            &self.max_gap_hns,
            &self.frames,
            &self.delay_hns,
            &self.glitches,
        ] {
            counter.store(0, Ordering::Relaxed);
        }
    }

    fn record(&self, delay_hns: u64, frames: usize) {
        self.frames.fetch_add(frames as u64, Ordering::Relaxed);
        let now = now_hns();
        let last = self.last_hns.swap(now, Ordering::Relaxed);
        if last != 0 {
            self.max_gap_hns.fetch_max(now - last, Ordering::Relaxed);
        }
        self.wakes.fetch_add(1, Ordering::Relaxed);
        self.delay_hns.fetch_add(delay_hns, Ordering::Relaxed);
    }

    fn report(&self, name: &str, stream: &Stream, delay_label: &str) {
        let wakes = self.wakes.load(Ordering::Relaxed).max(1);
        println!(
            "{name}: {} Hz, buffer {} frames ({:.2} ms); {wakes} wakes, \
             {:.2} s of audio, longest gap {:.2} ms, {delay_label} {:.2} ms, {} glitches",
            stream.format().sample_rate,
            stream.format().period_frames,
            stream.format().period_ms(),
            self.frames.load(Ordering::Relaxed) as f64 / f64::from(stream.format().sample_rate),
            self.max_gap_hns.load(Ordering::Relaxed) as f64 / 1e4,
            self.delay_hns.load(Ordering::Relaxed) as f64 / wakes as f64 / 1e4,
            self.glitches.load(Ordering::Relaxed),
        );
    }
}

pub fn run(args: &[String]) -> Result<(), Box<dyn Error>> {
    let mut devices = AudioConfig::default();
    let mut muted = false;
    let mut seconds = 10;
    for_each_option(args, |option, value| {
        match option {
            "--muted" => muted = true,
            "--seconds" => seconds = value()?.parse()?,
            _ => return parse_device_option(&mut devices, option, value),
        }
        Ok(())
    })?;
    let (mut mic_out, mut mic_in) = rtrb::RingBuffer::<f32>::new(48_000);
    let capture_timing = Arc::new(Timing::default());
    let render_timing = Arc::new(Timing::default());

    let timing = Arc::clone(&render_timing);
    let mut render = open_render(devices.render, move |format| {
        let hns_per_frame = 10_000_000 / u64::from(format.sample_rate);
        move |block| {
            timing.record(
                u64::from(block.queued_frames) * hns_per_frame,
                block.samples.len(),
            );
            // Skip old audio so that the queue cannot grow into extra delay.
            let excess = mic_in.slots().saturating_sub(block.samples.len() * 2);
            if excess > 0
                && let Ok(chunk) = mic_in.read_chunk(excess)
            {
                chunk.commit_all();
            }
            for sample in block.samples {
                let value = mic_in.pop().unwrap_or(0.0);
                *sample = if muted { 0.0 } else { value };
            }
        }
    })?;

    let timing = Arc::clone(&capture_timing);
    let mut capture = open_capture(devices.capture, move |_| {
        move |block| {
            timing.record(
                now_hns().saturating_sub(block.captured_at_hns),
                block.samples.len(),
            );
            if block.discontinuity {
                timing.glitches.fetch_add(1, Ordering::Relaxed);
            }
            for &sample in block.samples {
                let _ = mic_out.push(sample);
            }
        }
    })?;

    if capture.format().sample_rate != render.format().sample_rate {
        println!("note: devices run at different sample rates, so the pitch will be off here");
    }
    // Streams need a moment to settle; only steady operation is interesting.
    std::thread::sleep(Duration::from_secs(1));
    capture_timing.reset();
    render_timing.reset();
    std::thread::sleep(Duration::from_secs(seconds));
    for stream in [&mut capture, &mut render] {
        if let Some(error) = stream.take_failure() {
            return Err(error.into());
        }
    }
    capture_timing.report("capture", &capture, "age of oldest sample at wake");
    render_timing.report("render ", &render, "queued at wake");
    Ok(())
}
