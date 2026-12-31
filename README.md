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

For iPhone there is a [web app](web/), for servers at VoiceTeam: open [voiceteam.ir/app](https://voiceteam.ir/app/) in Safari and
add it to the Home Screen. More in [docs/web.md](docs/web.md).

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

Server only, measured on 2026-12-26: DuskHope against TeamSpeak 3.13.9 without a license, one at a time on one
machine (i7-6700HQ, 8 threads, Docker). Headless clients sit in one channel; each speaker sends an 80 byte
voice packet every 20 ms. One 30 second run of each case, and with 5 speaking one or two more of 15 seconds: the
figure is the median, with lowest and highest in brackets. Memory is the server process's resident set.

![Bar charts of server memory, upload and CPU for DuskHope and TeamSpeak 3; the figures are in the table below](docs/benchmark.svg)

| Clients | Server | Runs | CPU, % of one core | Memory, MiB | Server sends, kB/s |
|---|---|---|---|---|---|
| none | DuskHope | 1 | 0.0 | 5.2 | 0 |
| none | TeamSpeak 3 | 1 | 0.7 | 26.5 | 0 |
| 30, silent | DuskHope | 1 | 0.4 | 6.5 | 1.8 |
| 30, silent | TeamSpeak 3 | 1 | 1.8 | 27.0 | 3.0 |
| 10, 1 speaking | DuskHope | 1 | 1.9 | 5.7 | 61.7 |
| 10, 1 speaking | TeamSpeak 3 | 1 | 4.9 | 25.7 | 62.6 |
| 30, 1 speaking | DuskHope | 1 | 4.6 | 6.2 | 199 |
| 30, 1 speaking | TeamSpeak 3 | 1 | 9.8 | 27.1 | 201 |
| 30, 5 speaking | DuskHope | 2 | 21.1 (19.2-23.0) | 6.4 (6.3-6.4) | 985 |
| 30, 5 speaking | TeamSpeak 3 | 3 | 53.0 (52.4-82.1) | 27.0 (26.8-27.2) | 1001 |

Every voice packet arrived and no client dropped, on both.

| Docker image | DuskHope | TeamSpeak 3 |
|---|---|---|
| Size | 118.7 MB | 53.2 MB |
| Size, gzipped | 29.7 MB | 17.5 MB |

**Where DuskHope does better:** it used about a quarter of the memory and, in these runs, less than half the CPU.
It sends 1 to 2% less for the same voice.

**Where DuskHope does worse:** the Docker image is more than twice as large.

**How sure this is:** what the servers send hardly changes between runs; CPU does. In
[older runs](bench/README.md#earlier-runs) on another machine, TeamSpeak used less CPU with 5 people speaking. Those
were of a DuskHope that sent about 15% more than TeamSpeak. Servers and apps from before the shorter voice packets
go on working with newer ones, but the server sends such an app as much as before.

**Where it does less:** four fixed roles instead of TeamSpeak's fine-grained permissions, and on iPhone only a
[web app](docs/web.md).

**Not measured:** latency, audio quality, chat, file transfer, the client apps, more than 30 clients,
TeamSpeak 6, and TeamSpeak with unencrypted voice (the test clients always encrypt). Method and raw
runs: [bench](bench/README.md).

## License

MIT, see [LICENSE](LICENSE). Third-party assets keep
[their own licenses](docs/development.md#third-party-assets).
