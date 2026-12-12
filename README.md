# Zackig

Voice chat for local networks, built for the lowest possible delay.

## Use

Download the [latest build](https://github.com/bogenpirat/zackig/releases/latest). Every
program is a single file and needs no installation. Windows may warn about an unknown
publisher, because the files are not signed.

| File | Purpose |
|---|---|
| `zackig.exe` | The client |
| `zackig-server.exe` | The server for Windows |
| `zackig-server-linux-x86_64` | The server for any 64-bit Linux, after `chmod +x` |
| `zackig-tools.exe` | Measuring tools for the command line |

1. Start the server on one computer. It needs no configuration;
   `zackig-server.example.toml` shows what can be set.
2. Allow port **47800** for **TCP and UDP** in that computer's firewall.
3. Start `zackig` on the others and enter the server's address. `zackig <address>` connects
   immediately, which is useful for a shortcut.

There is no encryption and no password: anyone on the network can join or listen in. Only
use it in networks you trust.

## Getting the delay down

Nearly all of the delay comes from the audio devices, not from the network.
`zackig-tools probe` shows what yours can do.

| Device buffer | What it takes |
|---|---|
| about 3 ms | Devices whose driver offers small shared buffers, or exclusive access |
| 10 ms | Most USB headsets and manufacturer drivers in shared mode |

- **Microphone:** switch on *Exclusive access*. Other programs then cannot record from it.
- **Headphones:** exclusive access silences games and music on the same device. Use it only
  if those play elsewhere.
- If exclusive access is refused, allow it in Windows: Settings > System > Sound > the
  device > Advanced.
- Onboard sound: Microsoft's own "High Definition Audio Device" driver offers 2.7 ms
  buffers in shared mode, manufacturer drivers often do not.
- *Remove echo from loudspeakers* costs 10 to 20 ms. Leave it off with headphones.
- *Reduce noise: Strong* costs 10 to 20 ms, *Fast* costs nothing.
- Virtual devices (Voicemeeter, NVIDIA Broadcast) add their own delay.

`zackig-tools latency` measures the real delay including all hardware. Hold the headphones
against the microphone while it plays 20 short chirps. It takes the same device options as
the client, for example `--in quadcast --in-exclusive --out realtek`.

## Background noise

Noise reduction is off until you switch it on next to the microphone. It only changes what
others hear from you.

| Setting | Added delay | Effect |
|---|---|---|
| Off | none | |
| Fast | none | Removes steady noise such as fans. Softens keyboards, but each click is heard briefly |
| Strong | 10 to 20 ms | Also removes keyboards and other sudden noises |

Both run DeepFilterNet3 on the processor, which takes roughly a tenth of one core. In
*Strong* you hear its output. In *Fast* your voice only passes through a filter without
delay, and the model keeps adjusting that filter.

## If something goes wrong

After a lost connection, the client reconnects by itself and returns to the same channel.
Lost connections, restarted audio devices and dropouts are written to
`%APPDATA%\Zackig\log.txt`. Please attach that file when you report a problem, best from
both the person who was not heard and the one who did not hear them.

## Build

`cargo build --release` puts the programs into `target/release`. The Linux server can be
built on Windows too:

```
rustup target add x86_64-unknown-linux-musl
cargo build --release -p zackig-server --target x86_64-unknown-linux-musl
```

Every push to `main` builds and tests everything and replaces the files of the latest
release.

## How it works

The client sends each microphone buffer as one UDP packet of uncompressed audio, directly
from the thread that recorded it. The server only passes packets on. Each client mixes the
voices itself, at the last moment before its sound card needs them.

| Crate | Content |
|---|---|
| `proto` | Packet format and control messages |
| `dsp` | Jitter buffer, resampling, concealment of losses, voice gate, echo removal |
| `audio` | Windows audio devices |
| `noise` | Noise reduction, with the DeepFilterNet3 model |
| `net` | Sockets and priorities |
| `server` | The server, for Windows and Linux |
| `client` | Connection, audio processing and reconnecting, without a window |
| `app` | The window |
| `tools` | `probe`, `loopback`, `latency` and `loadgen` |

The core is the jitter buffer in `crates/dsp/src/jitter.rs`. It watches how early packets
arrive and plays minimally faster or slower, so that only as much audio waits as the network
really requires.

The noise model is [DeepFilterNet3](https://github.com/Rikorose/DeepFilterNet) by Hendrik
Schröter, in its low-latency version, licensed under MIT or Apache-2.0. See
`crates/noise/model`.

To support another operating system, the client needs a second implementation of the items
exported by `crates/audio/src/windows/mod.rs`.
