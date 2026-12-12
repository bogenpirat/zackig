use super::sample::Layout;
use super::{Error, RealtimeGuard, Result, device::DeviceDirection, hresult, init_com, now_hns};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::thread::JoinHandle;
use wasapi::{
    AudioClient, Device, DeviceEnumerator, DeviceState, Handle, SampleType, StreamMode, TimingMode,
    WaveFormat,
};

const AUDCLNT_E_BUFFER_SIZE_NOT_ALIGNED: u32 = 0x8889_0019;
const AUDCLNT_E_ENGINE_PERIODICITY_LOCKED: u32 = 0x8889_0028;
const WAIT_MS: u32 = 200;
const STALLED_AFTER_WAITS: u32 = 10;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AccessMode {
    /// Other programs can use the device too.
    #[default]
    Shared,
    /// Usually allows smaller buffers, but silences every other program on the device.
    Exclusive,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StreamConfig {
    /// `None` follows the Windows default device.
    pub device_id: Option<String>,
    pub access: AccessMode,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StreamFormat {
    pub sample_rate: u32,
    /// Frames the device exchanges per wake-up.
    pub period_frames: u32,
    /// Upper bound for the length of one block passed to the callback.
    pub max_block_frames: u32,
}

impl StreamFormat {
    pub fn period_ms(&self) -> f64 {
        f64::from(self.period_frames) * 1e3 / f64::from(self.sample_rate)
    }
}

pub struct CaptureBlock<'a> {
    pub samples: &'a [f32],
    /// When the first sample was recorded, on the [`super::now_hns`] clock.
    pub captured_at_hns: u64,
    /// Audio was lost between the previous block and this one.
    pub discontinuity: bool,
}

pub struct RenderBlock<'a> {
    /// Must be filled completely.
    pub samples: &'a mut [f32],
    /// Frames that will play before the first sample of this block.
    pub queued_frames: u32,
}

/// A running audio stream. Dropping it stops the device.
pub struct Stream {
    format: StreamFormat,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<Result<()>>>,
}

impl Stream {
    pub fn format(&self) -> StreamFormat {
        self.format
    }

    /// The reason the stream ended by itself, or `None` while it is running.
    pub fn take_failure(&mut self) -> Option<Error> {
        if !self.thread.as_ref()?.is_finished() {
            return None;
        }
        match self.thread.take()?.join() {
            Ok(Ok(())) => None,
            Ok(Err(error)) => Some(error),
            Err(_) => Some(Error::ThreadDied),
        }
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// Starts recording. `make_callback` runs once the device format is known, and the
/// callback it returns runs on a real-time thread: it must not block or allocate.
pub fn open_capture<F, C>(config: StreamConfig, make_callback: F) -> Result<Stream>
where
    F: FnOnce(StreamFormat) -> C + Send + 'static,
    C: FnMut(CaptureBlock<'_>),
{
    spawn(config, DeviceDirection::Capture, |device, stop| {
        let callback = make_callback(device.format);
        run_capture(&device, stop, callback)
    })
}

/// Starts playback. See [`open_capture`] for the rules on callbacks.
pub fn open_render<F, C>(config: StreamConfig, make_callback: F) -> Result<Stream>
where
    F: FnOnce(StreamFormat) -> C + Send + 'static,
    C: FnMut(RenderBlock<'_>),
{
    spawn(config, DeviceDirection::Render, |device, stop| {
        let callback = make_callback(device.format);
        run_render(&device, stop, callback)
    })
}

fn spawn(
    config: StreamConfig,
    direction: DeviceDirection,
    run: impl FnOnce(OpenDevice, &AtomicBool) -> Result<()> + Send + 'static,
) -> Result<Stream> {
    let stop = Arc::new(AtomicBool::new(false));
    let (opened, wait_opened) = mpsc::sync_channel(1);
    let thread = std::thread::Builder::new()
        .name(format!("audio-{direction:?}").to_lowercase())
        .spawn({
            let stop = Arc::clone(&stop);
            move || match OpenDevice::open(&config, direction) {
                Ok(device) => {
                    let _ = opened.send(Ok(device.format));
                    let _priority = RealtimeGuard::enter();
                    run(device, &stop)
                }
                Err(error) => {
                    let _ = opened.send(Err(error));
                    Ok(())
                }
            }
        })
        .map_err(|_| Error::ThreadDied)?;
    let format = wait_opened.recv().map_err(|_| Error::ThreadDied)??;
    Ok(Stream {
        format,
        stop,
        thread: Some(thread),
    })
}

fn run_capture(
    device: &OpenDevice,
    stop: &AtomicBool,
    mut callback: impl FnMut(CaptureBlock<'_>),
) -> Result<()> {
    let capture = device.client.get_audiocaptureclient()?;
    let capacity = device.format.max_block_frames as usize;
    let mut bytes = vec![0; capacity * device.layout.bytes_per_frame()];
    let mut mono = vec![0.0; capacity];
    let mut is_first = true;
    device.client.start_stream()?;
    while device.wait(stop)? {
        // Exclusive streams hand over exactly one buffer per wake-up. Shared streams
        // may have several waiting if this thread was delayed.
        loop {
            let (frames, info) = capture.read_from_device(&mut bytes)?;
            let frames = frames as usize;
            if frames == 0 {
                break;
            }
            device.layout.decode_to_mono(&bytes, &mut mono[..frames]);
            let duration_hns = frames as u64 * 10_000_000 / u64::from(device.format.sample_rate);
            callback(CaptureBlock {
                samples: &mono[..frames],
                captured_at_hns: if info.flags.timestamp_error {
                    now_hns().saturating_sub(duration_hns)
                } else {
                    info.timestamp
                },
                // Windows also marks the very first block, which follows on nothing.
                discontinuity: info.flags.data_discontinuity && !is_first,
            });
            is_first = false;
            if device.access == AccessMode::Exclusive {
                break;
            }
        }
    }
    device.client.stop_stream()?;
    Ok(())
}

fn run_render(
    device: &OpenDevice,
    stop: &AtomicBool,
    mut callback: impl FnMut(RenderBlock<'_>),
) -> Result<()> {
    let render = device.client.get_audiorenderclient()?;
    let period = device.format.period_frames as usize;
    let frame_bytes = device.layout.bytes_per_frame();
    let capacity = device.format.max_block_frames as usize;
    let mut bytes = vec![0; capacity * frame_bytes];
    let mut mono = vec![0.0; capacity];
    let mut depth = QueueDepth::new(&device.format);
    render.write_to_device(&bytes[..period * frame_bytes], None)?;
    device.client.start_stream()?;
    while device.wait(stop)? {
        let (queued, wanted) = match device.access {
            AccessMode::Exclusive => (period, period),
            AccessMode::Shared => {
                let queued = device.client.get_current_padding()? as usize;
                (queued, depth.frames_to_write(now_hns(), queued))
            }
        };
        if wanted == 0 {
            continue;
        }
        callback(RenderBlock {
            samples: &mut mono[..wanted],
            queued_frames: queued as u32,
        });
        let block = &mut bytes[..wanted * frame_bytes];
        device.layout.encode_from_mono(&mono[..wanted], block);
        render.write_to_device(block, None)?;
    }
    device.client.stop_stream()?;
    Ok(())
}

/// Decides how many periods to keep queued on a shared playback device.
///
/// One is enough for well-behaved drivers and everything beyond it is pure delay. Some
/// drivers fetch nothing on one wake-up and two periods on the next, which drops audio
/// whenever only one is queued. That is visible as the device consuming less audio than
/// the time that has passed, and such devices get a deeper queue.
struct QueueDepth {
    periods: usize,
    max_periods: usize,
    period_frames: f64,
    frames_per_hns: f64,
    last_wake_hns: Option<u64>,
    window_hns: f64,
    /// Frames the device should have consumed in this window but did not.
    missing_frames: f64,
    last_queued: usize,
}

impl QueueDepth {
    /// Windows stay short so that ordinary clock deviation never looks like lost audio.
    const WINDOW_HNS: f64 = 10.0 * 1e7;
    /// More than uneven fetching can cause without any loss.
    const TOLERATED_PERIODS: f64 = 2.5;
    const MAX_PERIODS: u32 = 4;

    fn new(format: &StreamFormat) -> Self {
        let device_limit = format.max_block_frames / format.period_frames;
        Self {
            periods: 1,
            max_periods: device_limit.clamp(1, Self::MAX_PERIODS) as usize,
            period_frames: f64::from(format.period_frames),
            frames_per_hns: f64::from(format.sample_rate) / 1e7,
            last_wake_hns: None,
            window_hns: 0.0,
            missing_frames: 0.0,
            last_queued: 0,
        }
    }

    /// Returns how many frames to write, given how many are still queued.
    fn frames_to_write(&mut self, now_hns: u64, queued: usize) -> usize {
        if let Some(last) = self.last_wake_hns.replace(now_hns) {
            let consumed = self.last_queued.saturating_sub(queued);
            self.account((now_hns - last) as f64, consumed as f64);
        }
        let target = self.periods * self.period_frames as usize;
        self.last_queued = queued.max(target);
        target.saturating_sub(queued)
    }

    fn account(&mut self, gap_hns: f64, consumed: f64) {
        // A stall of the whole system counts as one lost period however long it was.
        let longest_gap = (self.periods + 1) as f64 * self.period_frames;
        self.missing_frames += (gap_hns * self.frames_per_hns).min(longest_gap) - consumed;
        self.window_hns += gap_hns;
        if self.missing_frames > Self::TOLERATED_PERIODS * self.period_frames {
            self.periods = (self.periods + 1).min(self.max_periods);
            self.start_window();
        } else if self.window_hns > Self::WINDOW_HNS {
            self.start_window();
        }
    }

    fn start_window(&mut self) {
        self.window_hns = 0.0;
        self.missing_frames = 0.0;
    }
}

/// An initialised but not yet started device.
struct OpenDevice {
    client: AudioClient,
    event: Handle,
    layout: Layout,
    format: StreamFormat,
    access: AccessMode,
}

impl OpenDevice {
    fn open(config: &StreamConfig, direction: DeviceDirection) -> Result<Self> {
        init_com()?;
        let enumerator = DeviceEnumerator::new()?;
        let device = match &config.device_id {
            Some(id) => enumerator.get_device(id),
            None => enumerator.get_default_device(direction.into()),
        }
        .map_err(|_| Error::NotConnected)?;
        // Windows also remembers devices that are unplugged at the moment.
        if device.get_state()? != DeviceState::Active {
            return Err(Error::NotConnected);
        }
        let (client, wave_format, period_frames) = match config.access {
            AccessMode::Shared => init_shared(&device)?,
            AccessMode::Exclusive => init_exclusive(&device)?,
        };
        Ok(Self {
            event: client.set_get_eventhandle()?,
            layout: Layout::of(&wave_format)?,
            format: StreamFormat {
                sample_rate: wave_format.get_samplespersec(),
                period_frames,
                max_block_frames: client.get_buffer_size()?.max(period_frames),
            },
            access: config.access,
            client,
        })
    }

    /// Waits for the device. Returns `false` once the stream should end.
    fn wait(&self, stop: &AtomicBool) -> Result<bool> {
        for _ in 0..STALLED_AFTER_WAITS {
            let signalled = self.event.wait_for_event(WAIT_MS).is_ok();
            if stop.load(Ordering::Relaxed) {
                return Ok(false);
            }
            if signalled {
                return Ok(true);
            }
        }
        Err(Error::Stalled)
    }
}

type Initialised = (AudioClient, WaveFormat, u32);

/// Opens the device through the Windows mixer with the smallest buffer it offers.
fn init_shared(device: &Device) -> Result<Initialised> {
    let mut client = device.get_iaudioclient()?;
    let format = client.get_mixformat()?;
    let period = client.get_shared_mode_engine_period(&format)?.min;
    match client.initialize_shared_audio_stream(&format, TimingMode::Events, period) {
        Ok(()) => Ok((client, format, period)),
        // Another program pinned the mixer to its own buffer size, so join that.
        Err(error) if hresult(&error) == Some(AUDCLNT_E_ENGINE_PERIODICITY_LOCKED) => {
            let mut client = device.get_iaudioclient()?;
            let (format, period) = client.get_current_shared_mode_engine_period()?;
            client.initialize_shared_audio_stream(&format, TimingMode::Events, period)?;
            Ok((client, format, period))
        }
        Err(error) => Err(error.into()),
    }
}

/// Takes the device over with the smallest buffer its driver offers.
fn init_exclusive(device: &Device) -> Result<Initialised> {
    let format = exclusive_format(device)?;
    let mut client = device.get_iaudioclient()?;
    let direction = client.get_direction();
    let (_, min_period) = client.get_device_period()?;
    let mut period_hns = client.calculate_aligned_period_near(min_period, None, &format)?;
    let mode = StreamMode::EventsExclusive { period_hns };
    if let Err(error) = client.initialize_client(&format, direction, mode, None) {
        if hresult(&error) != Some(AUDCLNT_E_BUFFER_SIZE_NOT_ALIGNED) {
            return Err(error.into());
        }
        // The failed client now reports the next size the hardware can do.
        let frames = i64::from(client.get_buffer_size()?);
        let rate = i64::from(format.get_samplespersec());
        period_hns = wasapi::calculate_period_100ns(frames, rate);
        client = device.get_iaudioclient()?;
        let mode = StreamMode::EventsExclusive { period_hns };
        client.initialize_client(&format, direction, mode, None)?;
    }
    let period_frames = client.get_buffer_size()?;
    Ok((client, format, period_frames))
}

/// Prefers the format Windows itself uses, since the hardware certainly handles it.
fn exclusive_format(device: &Device) -> Result<WaveFormat> {
    let client = device.get_iaudioclient()?;
    let native = device.get_device_format()?;
    if Layout::of(&native).is_ok() {
        match client.is_supported(&native, wasapi::ShareMode::Exclusive) {
            Ok(_) => return Ok(native),
            Err(error) => {
                if let Error::ExclusiveDisabled = error.into() {
                    return Err(Error::ExclusiveDisabled);
                }
            }
        }
    }
    for rate in [48_000, 44_100] {
        for channels in [2, 1] {
            for (stored, valid) in [(24, 24), (32, 24), (32, 32), (16, 16)] {
                let format = WaveFormat::new(stored, valid, SampleType::Int, rate, channels, None);
                if let Ok(format) = client.is_supported_exclusive_with_quirks(&format) {
                    return Ok(format);
                }
            }
        }
    }
    Err(Error::UnsupportedFormat)
}

#[cfg(test)]
mod tests {
    use super::*;

    const PERIOD: usize = 480;
    const PERIOD_HNS: u64 = 100_000;

    /// Plays against a simulated driver that fetches `fetches[n % len]` periods before
    /// wake-up `n`. Returns the final queue depth and the periods lost in the second half.
    fn simulate(fetches: &[usize], wakes: usize) -> (usize, usize) {
        let mut depth = QueueDepth::new(&StreamFormat {
            sample_rate: 48_000,
            period_frames: PERIOD as u32,
            max_block_frames: 1056,
        });
        let mut queued = PERIOD;
        let mut lost = 0;
        for wake in 0..wakes {
            for _ in 0..fetches[wake % fetches.len()] {
                if queued >= PERIOD {
                    queued -= PERIOD;
                } else if wake > wakes / 2 {
                    lost += 1;
                }
            }
            queued += depth.frames_to_write(wake as u64 * PERIOD_HNS, queued);
        }
        (depth.periods, lost)
    }

    #[test]
    fn steady_driver_keeps_the_queue_minimal() {
        assert_eq!(simulate(&[1], 5000), (1, 0));
    }

    #[test]
    fn bursty_driver_gets_a_deeper_queue_and_stops_losing_audio() {
        assert_eq!(simulate(&[1, 1, 1, 0, 2], 5000), (2, 0));
    }

    #[test]
    fn one_system_stall_does_not_add_permanent_delay() {
        let mut depth = QueueDepth::new(&StreamFormat {
            sample_rate: 48_000,
            period_frames: PERIOD as u32,
            max_block_frames: 1056,
        });
        for now in [0, 1, 2, 30, 31, 32] {
            depth.frames_to_write(now * PERIOD_HNS, 0);
        }
        assert_eq!(depth.periods, 1);
    }
}
