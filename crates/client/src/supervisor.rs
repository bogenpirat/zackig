use crate::diagnostics::{Log, Reporter};
use crate::{Playback, Uplink, VoiceLink};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use zackig_audio::{
    CaptureBlock, DeviceDirection, Error, RenderBlock, Stream, StreamConfig, StreamFormat,
    default_device_id, open_capture, open_render,
};

const CHECK_INTERVAL: Duration = Duration::from_millis(250);
const DEFAULT_DEVICE_INTERVAL: Duration = Duration::from_secs(2);
const RETRY_INTERVAL: Duration = Duration::from_secs(1);

#[derive(Debug, Clone, Default)]
pub struct AudioConfig {
    pub capture: StreamConfig,
    pub render: StreamConfig,
}

/// State of both devices: the running format, or why there is no audio.
#[derive(Debug, Clone)]
pub struct AudioStatus {
    pub capture: Result<StreamFormat, String>,
    pub render: Result<StreamFormat, String>,
}

/// Keeps both audio streams running through unplugged devices and changed settings.
pub struct Supervisor {
    configs: Option<mpsc::Sender<AudioConfig>>,
    status: Arc<Mutex<AudioStatus>>,
    thread: Option<JoinHandle<()>>,
}

impl Supervisor {
    pub fn start(
        config: AudioConfig,
        link: Arc<VoiceLink>,
        uplink: Uplink,
        playback: Playback,
        mut reporter: Reporter,
        on_change: Arc<dyn Fn() + Send + Sync>,
    ) -> std::io::Result<Self> {
        let starting = || Err("starting".to_owned());
        let status = Arc::new(Mutex::new(AudioStatus {
            capture: starting(),
            render: starting(),
        }));
        let (configs, new_configs) = mpsc::channel();
        let uplink = Arc::new(Mutex::new(uplink));
        let playback = Arc::new(Mutex::new(playback));
        let log = reporter.log();
        let mut capture = Supervised::new(DeviceDirection::Capture, config.capture, log, {
            move |config| open_capture(config, process_with(Arc::clone(&uplink)))
        });
        let log = reporter.log();
        let mut render = Supervised::new(DeviceDirection::Render, config.render, log, {
            move |config| open_render(config, render_with(Arc::clone(&playback)))
        });
        let thread = thread::Builder::new().name("supervisor".into()).spawn({
            let status = Arc::clone(&status);
            move || {
                loop {
                    let changed = capture.check() | render.check();
                    if changed {
                        *status.lock().unwrap_or_else(PoisonError::into_inner) = AudioStatus {
                            capture: capture.status.clone(),
                            render: render.status.clone(),
                        };
                        on_change();
                    }
                    link.ping();
                    reporter.report_if_due();
                    match new_configs.recv_timeout(CHECK_INTERVAL) {
                        Ok(AudioConfig {
                            capture: new_capture,
                            render: new_render,
                        }) => {
                            capture.reconfigure(new_capture);
                            render.reconfigure(new_render);
                        }
                        Err(RecvTimeoutError::Timeout) => {}
                        Err(RecvTimeoutError::Disconnected) => {
                            reporter.report();
                            return;
                        }
                    }
                }
            }
        })?;
        Ok(Self {
            configs: Some(configs),
            status,
            thread: Some(thread),
        })
    }

    pub fn configure(&self, config: AudioConfig) {
        if let Some(configs) = &self.configs {
            let _ = configs.send(config);
        }
    }

    pub fn status(&self) -> AudioStatus {
        self.status
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

impl Drop for Supervisor {
    fn drop(&mut self) {
        // Closing the channel ends the thread, which stops both streams.
        self.configs = None;
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

// Only one stream per direction runs at a time, so the audio threads below never actually
// wait for these locks. They exist to hand the processing over to a newly opened device.

fn process_with(
    uplink: Arc<Mutex<Uplink>>,
) -> impl FnOnce(StreamFormat) -> Box<dyn FnMut(CaptureBlock<'_>)> + Send {
    move |format| {
        uplink
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .set_format(format);
        Box::new(move |block| {
            uplink
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .process(&block);
        })
    }
}

fn render_with(
    playback: Arc<Mutex<Playback>>,
) -> impl FnOnce(StreamFormat) -> Box<dyn FnMut(RenderBlock<'_>)> + Send {
    move |format| {
        playback
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .set_format(format);
        Box::new(move |block| {
            playback
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .render(block);
        })
    }
}

/// One direction: its settings, the running stream and when to look at it again.
struct Supervised<O> {
    direction: DeviceDirection,
    config: StreamConfig,
    log: Log,
    open: O,
    stream: Option<Stream>,
    /// Default device at the time of opening, if that is what the stream follows.
    default_id: Option<String>,
    retry_at: Instant,
    check_default_at: Instant,
    status: Result<StreamFormat, String>,
}

impl<O: FnMut(StreamConfig) -> Result<Stream, Error>> Supervised<O> {
    fn new(direction: DeviceDirection, config: StreamConfig, log: Log, open: O) -> Self {
        let now = Instant::now();
        Self {
            direction,
            config,
            log,
            open,
            stream: None,
            default_id: None,
            retry_at: now,
            check_default_at: now,
            status: Err(String::new()),
        }
    }

    fn reconfigure(&mut self, config: StreamConfig) {
        if config != self.config {
            self.config = config;
            self.restart();
        }
    }

    fn log(&self, event: &str) {
        let device = match self.direction {
            DeviceDirection::Capture => "microphone",
            DeviceDirection::Render => "headphones",
        };
        (self.log)(&format!("{device}: {event}"));
    }

    fn restart(&mut self) {
        self.stream = None;
        self.retry_at = Instant::now();
    }

    /// Returns whether `status` changed.
    fn check(&mut self) -> bool {
        let now = Instant::now();
        if let Some(stream) = &mut self.stream {
            if let Some(error) = stream.take_failure() {
                self.stream = None;
                self.retry_at = now;
                self.status = Err(error.to_string());
                self.log(&format!("stopped, {error}"));
            } else if self.config.device_id.is_none() && now >= self.check_default_at {
                self.check_default_at = now + DEFAULT_DEVICE_INTERVAL;
                let current = default_device_id(self.direction);
                if current.is_some() && current != self.default_id {
                    self.log("the default device changed");
                    self.restart();
                }
            }
        }
        if self.stream.is_some() || now < self.retry_at {
            return false;
        }
        self.default_id = default_device_id(self.direction);
        let status = match (self.open)(self.config.clone()) {
            Ok(stream) => {
                let format = stream.format();
                self.stream = Some(stream);
                self.log(&format!(
                    "running at {} Hz with buffers of {:.2} ms",
                    format.sample_rate,
                    format.period_ms()
                ));
                Ok(format)
            }
            Err(error) => {
                self.retry_at = now + RETRY_INTERVAL;
                let problem = Err(error.to_string());
                // Retries fail every second in the same way until the user does something.
                if problem != self.status {
                    self.log(&format!("cannot be opened, {error}"));
                }
                problem
            }
        };
        let changed = status != self.status;
        self.status = status;
        changed
    }
}
