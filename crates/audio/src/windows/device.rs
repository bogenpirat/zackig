use super::{Error, Result, init_com};
use wasapi::{Device, DeviceEnumerator, DeviceState, Direction, SampleType, ShareMode, WaveFormat};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeviceDirection {
    Capture,
    Render,
}

impl From<DeviceDirection> for Direction {
    fn from(direction: DeviceDirection) -> Self {
        match direction {
            DeviceDirection::Capture => Direction::Capture,
            DeviceDirection::Render => Direction::Render,
        }
    }
}

#[derive(Debug, Clone)]
pub struct DeviceInfo {
    pub id: String,
    pub name: String,
    pub direction: DeviceDirection,
    pub is_default: bool,
    /// What the Windows mixer offers. The error is kept so a probe can show it.
    pub shared: std::result::Result<SharedSupport, String>,
    pub exclusive: std::result::Result<ExclusiveSupport, String>,
}

/// Buffer sizes the shared-mode engine accepts, in frames.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PeriodFrames {
    pub min: u32,
    pub default: u32,
    pub max: u32,
    pub step: u32,
}

#[derive(Debug, Clone)]
pub struct SharedSupport {
    pub sample_rate: u32,
    pub channels: u16,
    pub period: PeriodFrames,
}

#[derive(Debug, Clone)]
pub struct ExclusiveSupport {
    pub min_period_ms: f64,
    /// Formats accepted at 48 kHz, such as "i16 x2".
    pub formats_48k: Vec<String>,
}

/// All active audio devices in both directions.
pub fn list_devices() -> Result<Vec<DeviceInfo>> {
    init_com()?;
    let enumerator = DeviceEnumerator::new()?;
    let mut devices = Vec::new();
    for direction in [DeviceDirection::Capture, DeviceDirection::Render] {
        // There is no default when no device of this kind is plugged in.
        let default_id = enumerator
            .get_default_device(direction.into())
            .and_then(|device| device.get_id())
            .ok();
        for device in &enumerator.get_device_collection(direction.into())? {
            let device = device?;
            if device.get_state()? == DeviceState::Active {
                devices.push(describe(&device, direction, default_id.as_deref())?);
            }
        }
    }
    Ok(devices)
}

/// The device Windows currently uses for this direction, if there is any.
pub fn default_device_id(direction: DeviceDirection) -> Option<String> {
    init_com().ok()?;
    let enumerator = DeviceEnumerator::new().ok()?;
    let device = enumerator.get_default_device(direction.into()).ok()?;
    device.get_id().ok()
}

fn describe(
    device: &Device,
    direction: DeviceDirection,
    default_id: Option<&str>,
) -> Result<DeviceInfo> {
    let id = device.get_id()?;
    Ok(DeviceInfo {
        is_default: default_id == Some(id.as_str()),
        name: device.get_friendlyname()?,
        direction,
        shared: shared_support(device).map_err(|e| e.to_string()),
        exclusive: exclusive_support(device).map_err(|e| e.to_string()),
        id,
    })
}

fn shared_support(device: &Device) -> Result<SharedSupport> {
    let client = device.get_iaudioclient()?;
    let format = client.get_mixformat()?;
    let period = client.get_shared_mode_engine_period(&format)?;
    Ok(SharedSupport {
        sample_rate: format.get_samplespersec(),
        channels: format.get_nchannels(),
        period: PeriodFrames {
            min: period.min,
            default: period.default,
            max: period.max,
            step: period.fundamental,
        },
    })
}

fn exclusive_support(device: &Device) -> Result<ExclusiveSupport> {
    let client = device.get_iaudioclient()?;
    let (_, min_hns) = client.get_device_period()?;
    // Asked directly because the format search below hides why a format was refused.
    let refusal = client.is_supported(&device.get_device_format()?, ShareMode::Exclusive);
    if let Err(Error::ExclusiveDisabled) = refusal.map_err(Error::from) {
        return Err(Error::ExclusiveDisabled);
    }
    let mut formats_48k = Vec::new();
    for channels in [1, 2] {
        for (name, stored, valid, kind) in [
            ("i16", 16, 16, SampleType::Int),
            ("i24", 24, 24, SampleType::Int),
            ("i24in32", 32, 24, SampleType::Int),
            ("i32", 32, 32, SampleType::Int),
            ("f32", 32, 32, SampleType::Float),
        ] {
            let format = WaveFormat::new(stored, valid, kind, 48_000, channels, None);
            if client.is_supported_exclusive_with_quirks(&format).is_ok() {
                formats_48k.push(format!("{name} x{channels}"));
            }
        }
    }
    Ok(ExclusiveSupport {
        min_period_ms: min_hns as f64 / 1e4,
        formats_48k,
    })
}
