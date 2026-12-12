mod clock;
mod device;
mod sample;
mod stream;
mod thread_priority;

pub use clock::now_hns;
pub use device::{
    DeviceDirection, DeviceInfo, ExclusiveSupport, PeriodFrames, SharedSupport, default_device_id,
    list_devices,
};
pub use stream::{
    AccessMode, CaptureBlock, RenderBlock, Stream, StreamConfig, StreamFormat, open_capture,
    open_render,
};
pub use thread_priority::RealtimeGuard;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error(
        "exclusive mode is switched off for this device \
         (Windows sound settings > device > Advanced > allow applications to take exclusive control)"
    )]
    ExclusiveDisabled,
    #[error("the selected device is not connected")]
    NotConnected,
    #[error("another application is using this device exclusively")]
    DeviceInUse,
    #[error("the device was unplugged or its settings changed")]
    DeviceLost,
    #[error("the device supports none of the sample formats this program can use")]
    UnsupportedFormat,
    #[error("the device stopped delivering audio")]
    Stalled,
    #[error("audio thread ended unexpectedly")]
    ThreadDied,
    #[error("Windows audio error: {0}")]
    Wasapi(wasapi::WasapiError),
}

pub type Result<T> = std::result::Result<T, Error>;

const AUDCLNT_E_DEVICE_INVALIDATED: u32 = 0x8889_0004;
const AUDCLNT_E_DEVICE_IN_USE: u32 = 0x8889_000A;
const AUDCLNT_E_EXCLUSIVE_MODE_NOT_ALLOWED: u32 = 0x8889_000E;
const AUDCLNT_E_RESOURCES_INVALIDATED: u32 = 0x8889_0026;

impl From<wasapi::WasapiError> for Error {
    fn from(error: wasapi::WasapiError) -> Self {
        match (hresult(&error), &error) {
            (Some(AUDCLNT_E_EXCLUSIVE_MODE_NOT_ALLOWED), _) => Self::ExclusiveDisabled,
            (Some(AUDCLNT_E_DEVICE_IN_USE), _) => Self::DeviceInUse,
            (Some(AUDCLNT_E_DEVICE_INVALIDATED | AUDCLNT_E_RESOURCES_INVALIDATED), _) => {
                Self::DeviceLost
            }
            (_, wasapi::WasapiError::UnsupportedFormat) => Self::UnsupportedFormat,
            (_, wasapi::WasapiError::EventTimeout) => Self::Stalled,
            _ => Self::Wasapi(error),
        }
    }
}

/// The Windows error code behind a `wasapi` error, if there is one.
fn hresult(error: &wasapi::WasapiError) -> Option<u32> {
    match error {
        wasapi::WasapiError::Windows(inner) => Some(inner.code().0 as u32),
        _ => None,
    }
}

/// Makes COM usable on the calling thread. Harmless when it already is.
fn init_com() -> Result<()> {
    wasapi::initialize_mta()
        .ok()
        .map_err(|error| Error::Wasapi(error.into()))
}
