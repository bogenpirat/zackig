use std::path::{Path, PathBuf};
use zackig_server::Config;

const DEFAULT_CONFIG: &str = "zackig-server.toml";
const USAGE: &str = "usage: zackig-server [--config <file>]";

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let config = match config_path()? {
        Some(path) => Config::load(&path)?,
        None => Config::default(),
    };
    let address = zackig_server::start(&config)?;
    println!("listening on port {} (TCP and UDP)", address.port());
    loop {
        std::thread::park();
    }
}

/// The file given by the user, or the default one if it exists.
fn config_path() -> Result<Option<PathBuf>, &'static str> {
    let mut args = std::env::args_os().skip(1);
    match args.next() {
        None => {
            let path = Path::new(DEFAULT_CONFIG);
            Ok(path.exists().then(|| path.to_owned()))
        }
        Some(flag) if flag == "--config" => Ok(Some(args.next().ok_or(USAGE)?.into())),
        Some(_) => Err(USAGE),
    }
}
