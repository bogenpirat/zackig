//! Uses a synthetic voice, so these tests judge delay and noise level but not how it sounds.

use super::*;
use std::f32::consts::TAU;
use std::time::Instant;

const SECOND: usize = SAMPLE_RATE as usize;

/// Vowel-like syllables with a changing pitch, separated by silence.
fn voice(seconds: usize) -> Vec<f32> {
    let mut phase = 0.0;
    (0..seconds * SECOND)
        .map(|n| {
            let time = n as f32 / SAMPLE_RATE as f32;
            let pitch = 130.0 + 25.0 * (TAU * 0.7 * time).sin();
            phase = (phase + pitch / SAMPLE_RATE as f32) % 1.0;
            let tone: f32 = (1..30)
                .map(|harmonic| {
                    let frequency = pitch * harmonic as f32;
                    let formants = [600.0, 1_200.0, 2_500.0]
                        .map(|center: f32| (-((frequency - center) / 200.0).powi(2)).exp());
                    (TAU * phase * harmonic as f32).sin() * (0.05 + formants.iter().sum::<f32>())
                })
                .sum();
            0.06 * tone * syllable(time)
        })
        .collect()
}

/// Loudness over time: 2.5 syllables per second, each followed by a pause.
fn syllable(time: f32) -> f32 {
    (TAU * 2.5 * time).sin().max(0.0).sqrt()
}

/// Steady noise like that of a fan.
fn fan(len: usize) -> Vec<f32> {
    let mut state = 1_u32;
    let mut smooth = 0.0;
    std::iter::repeat_with(|| {
        state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        let noise = (state >> 16) as f32 / 32_768.0 - 1.0;
        smooth += (noise - smooth) * 0.1;
        smooth * 0.1 + noise * 0.003
    })
    .take(len)
    .collect()
}

fn level_db(samples: &[f32]) -> f32 {
    let energy = samples.iter().map(|s| s * s).sum::<f32>() / samples.len() as f32;
    10.0 * energy.max(1e-12).log10()
}

struct Results {
    denoised: Vec<f32>,
    filtered: Vec<f32>,
}

/// Runs both variants, with the filter adjusted after each frame like in real use.
fn run(noisy: &[f32]) -> Results {
    let mut denoiser = Denoiser::load();
    let mut designer = FilterDesigner::new();
    let mut live = LiveFilter::new();
    let mut filtered = noisy.to_vec();
    let mut denoised = Vec::new();
    let mut times = Vec::new();
    for (frame, live_frame) in noisy
        .as_chunks()
        .0
        .iter()
        .zip(filtered.as_chunks_mut::<FRAME>().0)
    {
        live.process(live_frame);
        let mut clean = [0.0; FRAME];
        let start = Instant::now();
        denoiser.process(frame, &mut clean);
        live.adjust(designer.design(frame, &clean));
        times.push(start.elapsed().as_secs_f32() * 1e3);
        denoised.extend(clean);
    }
    times.sort_by(f32::total_cmp);
    let share = |part: f32| times[(part * (times.len() - 1) as f32) as usize];
    println!(
        "per frame: median {:.2} ms, 99 % {:.2} ms, max {:.2} ms",
        share(0.5),
        share(0.99),
        share(1.0)
    );
    Results { denoised, filtered }
}

/// Samples by which `output` lags behind `input`.
fn delay(input: &[f32], output: &[f32]) -> usize {
    let similarity = |delay: usize| -> f32 {
        let pairs = (2 * SECOND..4 * SECOND).map(|n| input[n] * output[n + delay]);
        pairs.sum()
    };
    let delays = 0..3 * FRAME;
    delays
        .max_by(|&a, &b| similarity(a).total_cmp(&similarity(b)))
        .unwrap()
}

#[test]
fn noise_is_removed_with_the_expected_delay() {
    let voice = voice(6);
    let noise = fan(voice.len());
    let noisy: Vec<f32> = voice.iter().zip(&noise).map(|(v, n)| v + n).collect();
    let results = run(&noisy);

    let denoised_delay = delay(&voice, &results.denoised);
    let filtered_delay = delay(&voice, &results.filtered);
    println!("delay: denoised {denoised_delay}, filtered {filtered_delay} samples");
    assert!(denoised_delay.abs_diff(Denoiser::DELAY) < 10);
    assert!(filtered_delay < 10);

    // The second half of each pause, when both variants had time to react.
    let in_pauses = |samples: &[f32], delay: usize| {
        let quiet = (2 * SECOND..5 * SECOND)
            .filter(|n| (0.3..0.39).contains(&(*n as f32 / SAMPLE_RATE as f32 % 0.4)));
        level_db(&quiet.map(|n| samples[n + delay]).collect::<Vec<_>>())
    };
    let before = in_pauses(&noisy, 0);
    let denoised = before - in_pauses(&results.denoised, Denoiser::DELAY);
    let filtered = before - in_pauses(&results.filtered, 0);
    println!("noise reduced by: denoised {denoised:.0} dB, filtered {filtered:.0} dB");
    assert!(denoised > 20.0, "only {denoised} dB");
    assert!(filtered > 12.0, "only {filtered} dB");
}

#[test]
fn a_clean_voice_stays_as_loud_as_it_is() {
    let voice = voice(6);
    let results = run(&voice);
    let range = 2 * SECOND..5 * SECOND;
    let original = level_db(&voice[range.clone()]);
    for output in [&results.denoised, &results.filtered] {
        let change = level_db(&output[range.clone()]) - original;
        println!("changed by {change:.1} dB");
        assert!(change.abs() < 3.0, "changed by {change} dB");
    }
}

#[test]
fn the_filter_passes_everything_until_adjusted() {
    let voice = voice(1);
    let mut output = voice.clone();
    let mut live = LiveFilter::new();
    live.process(&mut output);
    assert_eq!(output, voice);
}

/// Block sizes come from the microphone and must not change the sound.
#[test]
fn the_filter_does_not_depend_on_block_sizes() {
    let noise = fan(4_800);
    let mut designer = FilterDesigner::new();
    let quarter = std::array::from_fn(|n| noise[n] * 0.25);
    let filter = designer.design(noise[..FRAME].try_into().unwrap(), &quarter);
    let filtered_in = |size: usize| {
        let mut output = noise.clone();
        let mut live = LiveFilter::new();
        live.adjust(filter);
        output
            .chunks_mut(size)
            .for_each(|block| live.process(block));
        output
    };
    assert_eq!(filtered_in(132), filtered_in(480));
}
