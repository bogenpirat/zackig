//! Sends a tone from one client to another through a real server. Only the sound cards
//! are simulated. Also proves that the audio threads never allocate memory.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::net::{SocketAddr, TcpStream};
use std::ops::Range;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::thread;
use std::time::{Duration, Instant};
use zackig_audio::{CaptureBlock, RenderBlock, StreamFormat, now_hns};
use zackig_client::{
    Controls, NoiseReduction, Playback, PlaybackShared, SpeakerStatus, TalkMode, Uplink, VoiceLink,
    echo_cancellation,
};
use zackig_proto::{ClientMessage, PROTOCOL_VERSION, ServerMessage, read_message, write_message};
use zackig_server::Config;

struct CountingAllocator;

static FORBIDDEN_ALLOCATIONS: AtomicU64 = AtomicU64::new(0);

thread_local! {
    static IS_REALTIME: Cell<bool> = const { Cell::new(false) };
}

fn count() {
    if IS_REALTIME.try_with(Cell::get).unwrap_or(false) {
        FORBIDDEN_ALLOCATIONS.fetch_add(1, Relaxed);
    }
}

// SAFETY: every call is passed on to the system allocator unchanged.
unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        count();
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        count();
        unsafe { System.dealloc(pointer, layout) }
    }
}

#[global_allocator]
static ALLOCATOR: CountingAllocator = CountingAllocator;

fn realtime(work: impl FnOnce()) {
    IS_REALTIME.set(true);
    work();
    IS_REALTIME.set(false);
}

struct Client {
    _control: TcpStream,
    controls: Arc<Controls>,
    shared: Arc<PlaybackShared>,
    uplink: Uplink,
    playback: Playback,
}

impl Client {
    fn connect(server: SocketAddr, name: &str) -> Self {
        let mut control = TcpStream::connect(server).unwrap();
        let hello = ClientMessage::Hello {
            version: PROTOCOL_VERSION,
            name: name.into(),
        };
        write_message(&mut control, &hello).unwrap();
        let ServerMessage::Welcome { token, .. } = read_message(&mut control).unwrap() else {
            panic!("not welcomed");
        };
        let (producer, consumer) = rtrb::RingBuffer::new(1_024);
        let link = Arc::new(VoiceLink::open(server, token, producer).unwrap());
        let controls = Arc::new(Controls::default());
        let shared = Arc::new(PlaybackShared::default());
        let (reference, remover) = echo_cancellation();
        Self {
            _control: control,
            uplink: Uplink::new(Arc::clone(&link), Arc::clone(&controls))
                .with_echo_remover(remover)
                .with_noise_reduction()
                .unwrap(),
            playback: Playback::new(consumer, link, Arc::clone(&controls), Arc::clone(&shared))
                .with_echo_reference(reference),
            controls,
            shared,
        }
    }
}

fn format(sample_rate: u32, period_frames: u32) -> StreamFormat {
    StreamFormat {
        sample_rate,
        period_frames,
        max_block_frames: period_frames * 2,
    }
}

/// Calls `tick` once per device period, like a sound card would.
fn run_device(format: StreamFormat, seconds: f64, mut tick: impl FnMut(u64)) {
    let period = f64::from(format.period_frames) / f64::from(format.sample_rate);
    let start = Instant::now();
    for n in 0..(seconds / period) as u64 {
        thread::sleep(
            Duration::from_secs_f64((n + 1) as f64 * period).saturating_sub(start.elapsed()),
        );
        tick(n);
    }
}

const TONE_HZ: f32 = 441.0;

/// What Bob received from Alice.
struct Heard {
    /// The second half of the call, when everything has settled.
    samples: Vec<f32>,
    status: SpeakerStatus,
    /// Audio that was missing during that half.
    lost_ms: f32,
}

impl Heard {
    fn peak(&self) -> f32 {
        self.samples.iter().fold(0.0, |max, s| s.abs().max(max))
    }

    fn assert_is_tone(&self) {
        let peak = self.peak();
        assert!((0.45..0.55).contains(&peak), "peak {peak}");
        let rising = self
            .samples
            .windows(2)
            .filter(|w| w[0] < 0.0 && w[1] >= 0.0);
        let frequency = rising.count() as f32 * 48_000.0 / self.samples.len() as f32;
        assert!((frequency - TONE_HZ).abs() < 4.0, "heard {frequency} Hz");
    }

    fn assert_delay_below(&self, max_ms: f32) {
        let delay = self.status.delay_ms;
        assert!(delay < max_ms, "delay {delay} ms");
    }
}

fn tone(sample: u64) -> f32 {
    0.5 * (std::f32::consts::TAU * TONE_HZ * sample as f32 / 44_100.0).sin()
}

fn hiss(sample: u64) -> f32 {
    let mixed = (sample + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    let mixed = (mixed ^ (mixed >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    0.1 * ((mixed >> 40) as f32 / 8_388_608.0 - 1.0)
}

/// One test for everything, because parallel ones would disturb each other's timing.
#[test]
fn a_voice_arrives_quickly_and_intact() {
    // 2.7 ms each for recording and playing plus the reserve. The rest is tolerance for
    // the ordinary threads that stand in for sound cards here.
    let heard = send(tone, 3.5, NO_PAUSE, |_| {});
    heard.assert_is_tone();
    heard.assert_delay_below(15.0);

    // The microphone delivers nothing for 100 ms. Bob must not lose her for longer.
    let heard = send(tone, 3.5, 300..333, |_| {});
    heard.assert_is_tone();
    heard.assert_delay_below(15.0);
    assert!(heard.lost_ms < 5.0, "lost {} ms", heard.lost_ms);

    // Echo cancellation collects 10 ms frames and delays them by another 9 ms.
    let heard = send(tone, 3.5, NO_PAUSE, |controls| {
        controls.set_cancels_echo(true)
    });
    heard.assert_is_tone();
    heard.assert_delay_below(35.0);

    // Longer calls, because the noise model is only loaded when they start.
    let unfiltered = send(hiss, 3.5, NO_PAUSE, |_| {}).peak();
    let heard = send(hiss, 8.0, NO_PAUSE, |controls| {
        controls.set_noise_reduction(NoiseReduction::Fast);
    });
    assert!(heard.peak() < unfiltered / 4.0, "peak {}", heard.peak());
    heard.assert_delay_below(15.0);

    let heard = send(hiss, 8.0, NO_PAUSE, |controls| {
        controls.set_noise_reduction(NoiseReduction::Strong);
    });
    assert!(heard.peak() < unfiltered / 10.0, "peak {}", heard.peak());
    heard.assert_delay_below(35.0);
    // Switching over costs a moment of audio once, but it must not go on.
    assert!(heard.lost_ms < 5.0, "lost {} ms", heard.lost_ms);

    assert_eq!(
        FORBIDDEN_ALLOCATIONS.load(Relaxed),
        0,
        "audio threads must not allocate"
    );
}

const NO_PAUSE: Range<u64> = 0..0;

/// Lets Alice send `signal` to Bob. Her microphone skips the blocks in `pause`.
fn send(
    signal: fn(u64) -> f32,
    seconds: f64,
    pause: Range<u64>,
    configure: impl FnOnce(&Controls),
) -> Heard {
    let port = zackig_server::start(&Config::on_free_port())
        .unwrap()
        .port();
    let server = SocketAddr::from(([127, 0, 0, 1], port));
    let mut alice = Client::connect(server, "Alice");
    let mut bob = Client::connect(server, "Bob");
    alice.controls.set_talk_mode(TalkMode::AlwaysOn);
    configure(&alice.controls);

    // Different rates and block sizes on purpose: a USB microphone and a fast headphone.
    let microphone = format(44_100, 132);
    let speaker = thread::spawn(move || {
        alice.uplink.set_format(microphone);
        run_device(microphone, seconds + 0.5, |n| {
            if pause.contains(&n) {
                return;
            }
            let first = n * u64::from(microphone.period_frames);
            let samples: [f32; 132] = std::array::from_fn(|i| signal(first + i as u64));
            let period_hns = 10_000_000 * u64::from(microphone.period_frames)
                / u64::from(microphone.sample_rate);
            realtime(|| {
                alice.uplink.process(&CaptureBlock {
                    samples: &samples,
                    captured_at_hns: now_hns() - period_hns,
                    discontinuity: false,
                });
            });
        });
    });

    let headphones = format(48_000, 128);
    let mut samples = Vec::new();
    bob.playback.set_format(headphones);
    let blocks = (seconds * 48_000.0 / 128.0) as u64;
    let mut lost_before = 0.0;
    run_device(headphones, seconds, |n| {
        if n == blocks / 2 {
            lost_before = bob.shared.speakers()[0].lost_ms;
        }
        let mut block = [0.0; 128];
        realtime(|| {
            bob.playback.render(RenderBlock {
                samples: &mut block,
                queued_frames: 0,
            });
        });
        samples.extend(block);
    });
    let status = bob.shared.speakers();
    speaker.join().unwrap();

    assert_eq!(status.len(), 1);
    let status = status[0];
    samples.drain(..samples.len() / 2);
    let lost_ms = status.lost_ms - lost_before;
    let heard = Heard {
        samples,
        status,
        lost_ms,
    };
    println!(
        "delay {:.2} ms, lost {:.2} ms at first and {lost_ms:.2} ms later, peak {:.4}",
        status.delay_ms,
        lost_before,
        heard.peak()
    );
    assert!(status.is_talking);
    heard
}
