mod latency;
mod loadgen;
mod login;
mod loopback;
mod options;
mod probe;

const USAGE: &str = "\
usage: zackig-tools <command> [options]

  probe       list audio devices and their smallest buffers
  loopback    play the microphone locally at minimum buffer size
      --muted               measure timing without playing anything
      --seconds <n>         duration (default 10)
  latency     measure the real delay from microphone to headphones
      --server <ip:port>    use this server instead of a temporary local one
      --level <0..1>        loudness of the test signal (default 0.3)
  loadgen     simulate many people talking at once
      --server <ip:port>    use this server instead of a temporary local one
      --speakers <n>        default 10
      --seconds <n>         duration (default 10)

loopback and latency also accept:
      --in <name>  --out <name>         devices, by part of their name
      --in-exclusive  --out-exclusive   take the device over for smaller buffers";

fn main() -> options::Result<()> {
    let mut args = std::env::args().skip(1);
    let command = args.next();
    let rest: Vec<String> = args.collect();
    match command.as_deref() {
        Some("probe") => probe::run(),
        Some("loopback") => loopback::run(&rest),
        Some("latency") => latency::run(&rest),
        Some("loadgen") => loadgen::run(&rest),
        _ => {
            eprintln!("{USAGE}");
            std::process::exit(2);
        }
    }
}
