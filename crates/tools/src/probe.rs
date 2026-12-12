use std::error::Error;
use zackig_audio::{DeviceDirection, DeviceInfo, list_devices};

pub fn run() -> Result<(), Box<dyn Error>> {
    for device in list_devices()? {
        print_device(&device);
    }
    Ok(())
}

fn print_device(device: &DeviceInfo) {
    let kind = match device.direction {
        DeviceDirection::Capture => "IN ",
        DeviceDirection::Render => "OUT",
    };
    let default = if device.is_default { "  [default]" } else { "" };
    println!("{kind} {}{default}", device.name);
    match &device.shared {
        Ok(shared) => {
            let ms = |frames: u32| f64::from(frames) * 1e3 / f64::from(shared.sample_rate);
            println!(
                "    shared:    min {} frames ({:.2} ms), default {} ({:.2} ms), step {}, {} Hz x{}",
                shared.period.min,
                ms(shared.period.min),
                shared.period.default,
                ms(shared.period.default),
                shared.period.step,
                shared.sample_rate,
                shared.channels,
            );
        }
        Err(error) => println!("    shared:    unavailable: {error}"),
    }
    match &device.exclusive {
        Ok(exclusive) => println!(
            "    exclusive: min {:.2} ms, 48 kHz formats: {}",
            exclusive.min_period_ms,
            if exclusive.formats_48k.is_empty() {
                "none".to_owned()
            } else {
                exclusive.formats_48k.join(", ")
            },
        ),
        Err(error) => println!("    exclusive: unavailable: {error}"),
    }
}
