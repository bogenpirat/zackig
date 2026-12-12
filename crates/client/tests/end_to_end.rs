//! Sends a tone from one client to another through a real server. Only the sound cards
//! are simulated. Also proves that the audio threads never allocate memory.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::net::{SocketAddr, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::thread;
use std::time::{Duration, Instant};
use zackig_audio::{CaptureBlock, RenderBlock, StreamFormat, now_hns};
use zackig_client::{
    Controls, Playback, PlaybackShared, TalkMode, Uplink, VoiceLink, echo_cancellation,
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
                .with_echo_remover(remover),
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

#[test]
fn a_tone_arrives_quickly_and_intact() {
    // 2.7 ms each for recording and playing plus the reserve. The rest is tolerance for
    // the ordinary threads that stand in for sound cards here.
    send_a_tone(false, 15.0);
    // Echo cancellation collects 10 ms frames and delays them by another 9 ms.
    send_a_tone(true, 35.0);
    assert_eq!(
        FORBIDDEN_ALLOCATIONS.load(Relaxed),
        0,
        "audio threads must not allocate"
    );
}

fn send_a_tone(cancel_echo: bool, max_delay_ms: f32) {
    let port = zackig_server::start(&Config::on_free_port())
        .unwrap()
        .port();
    let server = SocketAddr::from(([127, 0, 0, 1], port));
    let mut alice = Client::connect(server, "Alice");
    let mut bob = Client::connect(server, "Bob");
    alice.controls.set_talk_mode(TalkMode::AlwaysOn);
    alice.controls.set_cancels_echo(cancel_echo);

    // Different rates and block sizes on purpose: a USB microphone and a fast headphone.
    let microphone = format(44_100, 132);
    let speaker = thread::spawn(move || {
        alice.uplink.set_format(microphone);
        run_device(microphone, 4.0, |n| {
            let first = n * u64::from(microphone.period_frames);
            let samples: [f32; 132] = std::array::from_fn(|i| {
                let time = (first + i as u64) as f32 / microphone.sample_rate as f32;
                0.5 * (std::f32::consts::TAU * 441.0 * time).sin()
            });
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
    let mut heard = Vec::new();
    bob.playback.set_format(headphones);
    run_device(headphones, 3.5, |_| {
        let mut samples = [0.0; 128];
        realtime(|| {
            bob.playback.render(RenderBlock {
                samples: &mut samples,
                queued_frames: 0,
            });
        });
        heard.extend(samples);
    });
    let status = bob.shared.speakers();
    speaker.join().unwrap();

    assert_eq!(status.len(), 1);
    let status = status[0];
    println!(
        "delay {:.2} ms, lost {:.2} ms",
        status.delay_ms, status.lost_ms
    );
    assert!(status.is_talking);
    assert!(
        status.delay_ms < max_delay_ms,
        "delay {} ms",
        status.delay_ms
    );

    let settled = &heard[heard.len() / 2..];
    let peak = settled.iter().fold(0.0_f32, |max, s| max.max(s.abs()));
    assert!((0.45..0.55).contains(&peak), "peak {peak}");
    let rising = settled.windows(2).filter(|w| w[0] < 0.0 && w[1] >= 0.0);
    let frequency = rising.count() as f32 * 48_000.0 / settled.len() as f32;
    assert!((frequency - 441.0).abs() < 4.0, "heard {frequency} Hz");
}
