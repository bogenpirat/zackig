use std::error::Error;
use zackig_audio::{AccessMode, DeviceDirection, list_devices};
use zackig_client::AudioConfig;

pub type Result<T> = std::result::Result<T, Box<dyn Error>>;

/// Calls `handle` for every option on the command line.
pub fn for_each_option<'a>(
    args: &'a [String],
    mut handle: impl FnMut(&'a str, &mut dyn FnMut() -> Result<&'a str>) -> Result<()>,
) -> Result<()> {
    let mut args = args.iter().map(String::as_str);
    while let Some(option) = args.next() {
        let mut value = || {
            args.next()
                .ok_or_else(|| format!("{option} needs a value").into())
        };
        handle(option, &mut value)?;
    }
    Ok(())
}

/// Handles the options that select devices, which several commands share.
pub fn parse_device_option<'a>(
    config: &mut AudioConfig,
    option: &str,
    value: &mut dyn FnMut() -> Result<&'a str>,
) -> Result<()> {
    match option {
        "--in" => config.capture.device_id = Some(find(value()?, DeviceDirection::Capture)?),
        "--out" => config.render.device_id = Some(find(value()?, DeviceDirection::Render)?),
        "--in-exclusive" => config.capture.access = AccessMode::Exclusive,
        "--out-exclusive" => config.render.access = AccessMode::Exclusive,
        _ => return Err(format!("unknown option {option}").into()),
    }
    Ok(())
}

/// The id of the first device whose name contains `name`, ignoring case.
fn find(name: &str, direction: DeviceDirection) -> Result<String> {
    let wanted = name.to_lowercase();
    list_devices()?
        .into_iter()
        .find(|d| d.direction == direction && d.name.to_lowercase().contains(&wanted))
        .map(|d| d.id)
        .ok_or_else(|| format!("no active device matches \"{name}\"").into())
}
