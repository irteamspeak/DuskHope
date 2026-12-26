# DuskHope

[![Release](https://img.shields.io/github/v/release/irteamspeak/DuskHope?include_prereleases)](https://github.com/irteamspeak/DuskHope/releases)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)

Voice chat written in Rust. It has its own server with accounts, roles and private channels, and a desktop and
Android client with chat, file sharing, screen sharing and a soundboard. The client also joins
[TeamSpeak 3 servers](docs/client.md#teamspeak-servers), where you can redeem an admin (privilege) key.

Made by [VoiceTeam](https://voiceteam.ir), TeamSpeak server hosting in Iran.
[About DuskHope in Persian](https://voiceteam.ir/blog/duskhope-teamspeak-client).

## Download

From the [Releases page](https://github.com/irteamspeak/DuskHope/releases):

| System | File | Then |
|---|---|---|
| Windows x64 | `DuskHope-windows-x64.exe` | run it; the build is unsigned, so SmartScreen asks first |
| Linux x64 (Ubuntu 22.04 or newer) | `DuskHope-linux-x64.tar.gz` | `tar -xzf DuskHope-linux-x64.tar.gz && ./duskhope-client-app` |
| macOS 12.3 or newer, Apple Silicon | `DuskHope-macos-arm64.tar.gz` | unpack, move DuskHope to Applications and open it; unsigned, so allow it under Privacy & Security |
| Android arm64 | `DuskHope-android-arm64.apk` | sideload |

To try it on one machine: start a server, connect to `localhost:7878`, then open a second client
(with `DUSKHOPE_CONFIG_DIR=/tmp/second`, or it shows the first one) under another name. Use headphones. More in [docs/client.md](docs/client.md).

## Run a server

Linux with Docker:

```bash
git clone https://github.com/irteamspeak/DuskHope && cd DuskHope
./server.sh install gaming      # or community, team, minimal; asks for a password
./server.sh update              # newest release (main until there is one), then restart
./server.sh rollback            # back to the version before the last update
./server.sh status              # version running and users connected
./server.sh auto on             # install new releases by itself while nobody is connected
```

Open TCP and UDP 7878 in the firewall. Settings, password, TLS and file limits:
[docs/server.md](docs/server.md).

## Build

With [Rust](https://rustup.rs):

```bash
cargo run --release -p duskhope-client-app     # the client
cargo run --release -p duskhope-server         # the server, Linux
```

On Linux the client needs ALSA, cmake, xkbcommon, Wayland and GTK3 development packages
(Debian/Ubuntu: `libasound2-dev cmake libxkbcommon-dev libwayland-dev libgtk-3-dev`). Everywhere it needs a
C++ compiler, and on x86 also `nasm`: without it, encoding a shared screen takes three times the CPU. Layout, tests and
releasing: [docs/development.md](docs/development.md).

## Compared with TeamSpeak 3

Server only, measured on 2026-12-23: DuskHope at 6f4031a against TeamSpeak 3.13.9 without a license, one
at a time on one machine (i7-11700K, 16 threads, Docker). Headless clients sit in one channel; each
speaker sends an 80 byte voice packet every 20 ms. Median of 30 second runs, lowest and highest in
brackets. Memory is the server process's resident set.

![Bar charts of server memory, upload and CPU for DuskHope and TeamSpeak 3; the figures are in the table below](docs/benchmark.svg)

| Clients | Server | Runs | CPU, % of one core | Memory, MiB | Server sends, kB/s |
|---|---|---|---|---|---|
| none | DuskHope | 3 | 0.00 (0.00-0.00) | 4.9 (4.8-5.1) | 0 |
| none | TeamSpeak 3 | 3 | 0.27 (0.25-0.38) | 27.1 (27.0-27.2) | 0 |
| 30, silent | DuskHope | 3 | 0.27 (0.13-0.35) | 6.0 (5.8-6.0) | 2.1 |
| 30, silent | TeamSpeak 3 | 3 | 0.66 (0.29-0.69) | 27.4 (27.3-27.6) | 2.9 |
| 10, 1 speaking | DuskHope | 3 | 0.86 (0.56-1.21) | 5.4 (5.3-5.6) | 71.8 |
| 10, 1 speaking | TeamSpeak 3 | 2 | 1.70 (1.55-1.84) | 26.0 (25.9-26.0) | 62.7 |
| 30, 1 speaking | DuskHope | 2 | 2.42 (1.69-3.16) | 6.0 (5.9-6.0) | 231 |
| 30, 1 speaking | TeamSpeak 3 | 2 | 2.78 (2.03-3.53) | 27.3 (27.2-27.3) | 202 |
| 30, 5 speaking | DuskHope | 2 | 10.86 (6.89-14.83) | 6.0 (5.8-6.1) | 1147 |
| 30, 5 speaking | TeamSpeak 3 | 2 | 6.05 (5.51-6.60) | 27.5 (27.4-27.5) | 1002 |

Every voice packet arrived and no client dropped, on both.

| Docker image | DuskHope | TeamSpeak 3 |
|---|---|---|
| Size | 77.8 MB | 32.8 MB |
| Size, gzipped | 29.7 MB | 17.1 MB |

**Where DuskHope does better:** it used between a sixth and a quarter of the memory, and less CPU with nobody
connected (next to none) and with 10 clients and 1 speaking.

**Where DuskHope does worse:** the image is more than twice as large, it sends about 15% more bytes for
the same voice, and with 5 people speaking it used more CPU in both runs. CPU varies a lot between runs,
and with 30 clients and 1 speaking the two cannot be told apart.

**Where it does less:** four fixed roles instead of TeamSpeak's fine-grained permissions, and no iOS client.

**Not measured:** latency, audio quality, chat, file transfer, the client apps, more than 30 clients,
TeamSpeak 6, and TeamSpeak with unencrypted voice (the test clients always encrypt). Method and raw
runs: [bench](bench/README.md).

## License

MIT, see [LICENSE](LICENSE). Third-party assets keep
[their own licenses](docs/development.md#third-party-assets).
