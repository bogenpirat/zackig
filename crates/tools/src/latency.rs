use crate::login::{login, server_or_local};
use crate::options::{Result, for_each_option, parse_device_option};
use std::f32::consts::{PI, TAU};
use std::sync::Arc;
use std::sync::mpsc;
use std::time::Duration;
use zackig_audio::{open_capture, open_render};
use zackig_client::{AudioConfig, Controls, Playback, PlaybackShared, TalkMode, Uplink, VoiceLink};
use zackig_proto::{ClientMessage, write_message};

const CHIRPS: usize = 20;
const CHIRP_INTERVAL_S: f32 = 0.5;
const CHIRP_LENGTH_S: f32 = 0.005;
const LONGEST_DELAY_S: f32 = 0.4;
/// Similarity from 0 to 1 a recording needs to count as the returned chirp.
const MIN_SIMILARITY: f32 = 0.5;

/// Measures one full trip from mouth to ear, including all hardware: a chirp leaves the
/// headphones, enters the microphone and returns through the server. Both moments are
/// taken at the same place in the playback stream, so no delay is missed or counted twice.
pub fn run(args: &[String]) -> Result<()> {
    let mut devices = AudioConfig::default();
    let mut server = None;
    let mut level = 0.3;
    for_each_option(args, |option, value| {
        match option {
            "--server" => server = Some(value()?),
            "--level" => level = value()?.parse::<f32>()?.clamp(0.0, 1.0),
            _ => return parse_device_option(&mut devices, option, value),
        }
        Ok(())
    })?;
    let server = server_or_local(server)?;
    let mut control = login(server, "latency test")?;
    let echo = control
        .channels
        .iter()
        .find(|channel| channel.echo)
        .ok_or("the server has no echo channel")?;
    write_message(&mut control.stream, &ClientMessage::Join(echo.id))?;

    let (producer, consumer) = rtrb::RingBuffer::new(1_024);
    let link = Arc::new(VoiceLink::open(server, control.token, producer)?);
    let controls = Arc::new(Controls::default());
    controls.set_talk_mode(TalkMode::AlwaysOn);
    let shared = Arc::new(PlaybackShared::default());
    let mut uplink = Uplink::new(Arc::clone(&link), Arc::clone(&controls));
    let mut playback = Playback::new(consumer, Arc::clone(&link), controls, Arc::clone(&shared));

    println!("Hold the headphones against the microphone. {CHIRPS} short chirps will play.");
    let capture = open_capture(devices.capture, move |format| {
        uplink.set_format(format);
        move |block| uplink.process(&block)
    })?;
    let (finished, recording) = mpsc::sync_channel(1);
    let render = open_render(devices.render, move |format| {
        playback.set_format(format);
        let mut test = ChirpTest::new(format.sample_rate, level);
        move |block| {
            playback.render(zackig_audio::RenderBlock {
                samples: &mut *block.samples,
                queued_frames: block.queued_frames,
            });
            // The returned chirp is only recorded. Playing it would start an endless echo.
            if test.exchange(block.samples) {
                let _ = finished.try_send(std::mem::take(&mut test.recorded));
            }
        }
    })?;
    let rate = render.format().sample_rate;
    let test_length = (CHIRPS + 3) as f32 * CHIRP_INTERVAL_S;
    for _ in 0..test_length as u64 {
        std::thread::sleep(Duration::from_secs(1));
        link.ping();
    }
    let recorded = recording
        .recv_timeout(Duration::from_secs(5))
        .map_err(|_| "the playback device stopped")?;
    let estimate = shared.speakers().first().map(|speaker| speaker.delay_ms);

    println!(
        "microphone buffer {:.2} ms, headphone buffer {:.2} ms",
        capture.format().period_ms(),
        render.format().period_ms()
    );
    if let Some(estimate) = estimate {
        println!("estimate shown in the client (without hardware): {estimate:.1} ms");
    }
    let mut delays = find_delays(&recorded, rate);
    delays.sort_by(f32::total_cmp);
    if delays.len() < CHIRPS / 2 {
        return Err(format!(
            "only {} of {CHIRPS} chirps came back. Hold the headphones closer, raise --level, \
             and switch off noise suppression for the microphone.",
            delays.len()
        )
        .into());
    }
    println!(
        "measured mouth to ear: median {:.1} ms, min {:.1} ms, max {:.1} ms ({} of {CHIRPS} chirps)",
        delays[delays.len() / 2],
        delays[0],
        delays[delays.len() - 1],
        delays.len()
    );
    Ok(())
}

/// Plays chirps at fixed positions and records what returns, on the same time axis.
struct ChirpTest {
    chirp: Vec<f32>,
    interval: usize,
    position: usize,
    recorded: Vec<f32>,
    length: usize,
}

impl ChirpTest {
    fn new(rate: u32, level: f32) -> Self {
        let interval = chirp_interval(rate);
        let length = interval * (CHIRPS + 1);
        Self {
            chirp: chirp(rate).into_iter().map(|s| s * level).collect(),
            interval,
            position: 0,
            recorded: Vec::with_capacity(length),
            length,
        }
    }

    /// Records `block` and replaces it with the test signal. Returns `true` once, when
    /// the recording is complete.
    fn exchange(&mut self, block: &mut [f32]) -> bool {
        let was_complete = self.position >= self.length;
        for sample in block {
            if self.recorded.len() < self.length && !was_complete {
                self.recorded.push(*sample);
            }
            // The first interval stays silent to let the streams settle.
            let in_test = (self.interval..self.length).contains(&self.position);
            let offset = self.position % self.interval;
            *sample = match self.chirp.get(offset) {
                Some(&value) if in_test => value,
                _ => 0.0,
            };
            self.position += 1;
        }
        !was_complete && self.position >= self.length
    }
}

fn chirp_interval(rate: u32) -> usize {
    (rate as f32 * CHIRP_INTERVAL_S) as usize
}

/// A short sweep from 1 to 8 kHz. Unlike a click, it stands out clearly from noise.
fn chirp(rate: u32) -> Vec<f32> {
    let length = (rate as f32 * CHIRP_LENGTH_S) as usize;
    (0..length)
        .map(|n| {
            let time = n as f32 / rate as f32;
            let sweep = 7_000.0 / CHIRP_LENGTH_S;
            let phase = TAU * (1_000.0 * time + 0.5 * sweep * time * time);
            let fade = (PI * n as f32 / length as f32).sin();
            phase.sin() * fade
        })
        .collect()
}

/// The delay of every chirp that can be recognised, in milliseconds.
fn find_delays(recorded: &[f32], rate: u32) -> Vec<f32> {
    let chirp = chirp(rate);
    let interval = chirp_interval(rate);
    let longest_delay = (rate as f32 * LONGEST_DELAY_S) as usize;
    (1..=CHIRPS)
        .filter_map(|n| {
            let start = n * interval;
            let end = (start + longest_delay + chirp.len()).min(recorded.len());
            let (delay, similarity) = recorded
                .get(start..end)?
                .windows(chirp.len())
                .map(|window| similarity(window, &chirp))
                .enumerate()
                .max_by(|a, b| a.1.total_cmp(&b.1))?;
            (similarity >= MIN_SIMILARITY).then(|| delay as f32 * 1e3 / rate as f32)
        })
        .collect()
}

/// 1 for the same shape at any volume, 0 for unrelated signals. Inverted signals count as
/// equal because some headphones and microphones reverse the polarity.
fn similarity(a: &[f32], b: &[f32]) -> f32 {
    let (mut product, mut energy_a, mut energy_b) = (0.0, 1e-9, 1e-9);
    for (x, y) in a.iter().zip(b) {
        product += x * y;
        energy_a += x * x;
        energy_b += y * y;
    }
    product.abs() / (energy_a * energy_b).sqrt()
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: u32 = 48_000;

    /// Runs the test against a connection that only delays, weakens and adds noise.
    fn simulate(delay: usize, gain: f32) -> Vec<f32> {
        let mut test = ChirpTest::new(RATE, 0.3);
        let mut line = std::collections::VecDeque::from(vec![0.0; delay]);
        let mut noise = 1_u32;
        loop {
            // The delay line holds back exactly `delay` samples across block borders.
            let mut block = [0.0; 1];
            block[0] = line.pop_front().unwrap_or(0.0) * gain;
            noise = noise.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            block[0] += (noise >> 16) as f32 / 65_536.0 * 0.01;
            let complete = test.exchange(&mut block);
            line.push_back(block[0]);
            if complete {
                return find_delays(&test.recorded, RATE);
            }
        }
    }

    #[test]
    fn known_delays_are_measured_exactly() {
        for (delay, gain) in [(480, 0.5), (1_234, -0.2)] {
            let delays = simulate(delay, gain);
            assert_eq!(delays.len(), CHIRPS);
            let expected = delay as f32 * 1e3 / RATE as f32;
            assert!(delays.iter().all(|d| (d - expected).abs() < 0.03));
        }
    }

    #[test]
    fn noise_is_not_mistaken_for_chirps() {
        assert!(simulate(480, 0.0).is_empty());
    }
}
