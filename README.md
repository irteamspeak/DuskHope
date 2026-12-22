# DuskHope

[![CI](https://github.com/irteamspeak/DuskHope/actions/workflows/ci.yml/badge.svg)](https://github.com/irteamspeak/DuskHope/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/irteamspeak/DuskHope?include_prereleases)](https://github.com/irteamspeak/DuskHope/releases)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)

Low-latency voice (and later video) chat in Rust. Think TeamSpeak, built for performance.

## Install

Get a build from the [Releases page](https://github.com/irteamspeak/DuskHope/releases).

| System | File | Then |
|---|---|---|
| Windows x64 | `DuskHope-windows-x64.exe` | run it; the build is unsigned, so SmartScreen asks first |
| Linux x64 (Ubuntu 22.04 or newer) | `DuskHope-linux-x64.tar.gz` | `tar -xzf DuskHope-linux-x64.tar.gz && ./duskhope-client-app` |
| macOS, Apple Silicon | `DuskHope-macos-arm64.tar.gz` | unpack and run; unsigned, so allow it under Privacy & Security |
| Android arm64 | `DuskHope-android-arm64.apk` | sideload |

To try it on one machine: start the server (below), connect to `localhost:7878`, then open a second
client under another name. Use headphones.

## Layout

| crate | role |
|---|---|
| `crates/protocol` | wire formats: control frames (postcard), AEAD-encrypted UDP voice packets |
| `crates/server` | tokio server: SFU-style voice relay (no decode/mix), channels, chat, file transfer |
| `crates/client-core` | UI-free engine: cpal audio, Opus, jitter buffer, stereo mixer (3D hook), networking |
| `crates/client-app` | egui client: Windows, Linux, macOS, Android |

## Run

**Server (Linux, Docker only):**

```bash
git clone https://github.com/irteamspeak/DuskHope && cd DuskHope
./server.sh install gaming      # or community, team, minimal; asks for a password
./server.sh update              # newest release (main until there is one), then restart
./server.sh rollback            # back to the version before the last update
./server.sh auto on             # install new releases by itself while nobody is connected
```

Settings are in `.env`: `DUSKHOPE_CHANNELS` (comma separated, everyone starts in the first) and
`DUSKHOPE_PASSWORD`. After editing it, run `docker compose up -d`. Shared files and the server
certificate live in a Docker volume and survive updates. An update disconnects users, who then reconnect.

With `auto on`, cron checks every 15 minutes and installs a new `v*` release (never unreleased commits)
once nobody has been connected for 10 minutes. A release that fails to start is rolled back and not
retried. See `update.log`; `./server.sh auto off` turns it off.

Open TCP and UDP 7878 in the firewall. Without Docker: `cargo run --release -p duskhope-server` (Linux).
The server runs one UDP socket per CPU core (`SO_REUSEPORT`).

**Client (Windows, Linux and macOS):** use a release build (above), or `cargo run --release -p duskhope-client-app`
(build deps: ALSA, cmake, xkbcommon, wayland, GTK3 dev packages — e.g. Debian/Ubuntu `libasound2-dev cmake libxkbcommon-dev libwayland-dev libgtk-3-dev`, Fedora `alsa-lib-devel cmake libxkbcommon-devel wayland-devel gtk3-devel`, Arch `alsa-lib cmake libxkbcommon wayland gtk3`). Connect to `host:7878`.
Push-to-talk: pick it under the gear next to your name, then hold `` ` `` in the client window.

## Server password

Set `DUSKHOPE_PASSWORD` (or `--password`) to choose the password, e.g.
`DUSKHOPE_PASSWORD=your-secret docker compose up -d`. Without one the server generates a password, keeps
it in `--tls-dir` and prints it at startup (`docker compose logs duskhope`). For a server anyone may join,
set `DUSKHOPE_OPEN=true` (or pass `--open`). Ten wrong passwords from one address block it for a minute.
Clients save the password in the OS keychain (Keychain / Credential Manager / Secret Service), never in
a plain file.

## Shared files

One file may be 512 MiB (`--max-file-mib`) and all of them 10 GiB (`--max-storage-mib`); further uploads
are refused. Files stay on disk after a restart and still count, though they are no longer listed: delete
them from the files directory (`/data/files` in Docker) and restart to free the space.

## Soundboard

Open it with the confetti button above the chat. Drop audio files on it, or use **+** (MP3, WAV, OGG, FLAC, M4A, AAC; up to 2 minutes each),
click one to play it to everyone in your channel, click again to stop. Hover a sound to preview it privately, mark it as a favorite or edit it:
its name, emoji, volume, the part to play, and a hotkey. Hotkeys work while another app is in front, but
only while connected, and not on Wayland. Sounds are mixed into your own voice stream,
so they need no server support and work on TeamSpeak servers too. They play even while your microphone is muted, push-to-talk is
up, or there is no microphone. Files are copied to `sounds/` in the config dir.

The **VoiceTeam** tab has the sounds published on [voiceteam.ir/soundboard](https://voiceteam.ir/soundboard): search, filter by
category, play or preview, no account needed. A sound is downloaded the first time you use it (3 MB at most, checked against the
site's hash) into `site-sounds/` in the config dir, which is capped at 100 MB; downloaded sounds still play when the site can't be
reached. Sounds removed from the site are deleted on the next list refresh. On Android this tab is the whole soundboard, since there
is no file picker there to add your own.

## Music bot

On TeamSpeak servers hosted by [VoiceTeam](https://voiceteam.ir), the music notes button opens the bot's controls: search, play in
your channel, queue, pause, next and stop. Two kinds of people get them:

- **DJs**: anyone with a server group named `DJ` (`🎧 DJ` works too). No account needed: the app proves who you are by signing a
  challenge with your TeamSpeak identity, and the website checks the role on the server. DJs start the bot in the channel they are in.
- **The owner**, by signing in once through the browser. The token is kept in the OS keychain.

Everyone else gets buttons for the bot's chat commands, if the owner allows those. `DUSKHOPE_SITE` points the app at another copy of
the website, for development.

## TeamSpeak servers

The client can also join a **TeamSpeak 3** server: pick *TeamSpeak* on the connect screen and enter
`host[:9987]`, a nickname and the server password if any. Channels (with sub-channels), users, channel chat
and voice work; file sharing and DuskHope-only features are not available there. It uses the unofficial
[`tsclientlib`](https://github.com/ReSpeak/tsclientlib) implementation, so a TeamSpeak update could break it.
If you have the server's privilege ("admin") key, connect and press *Admin key* above the chat: the
server puts you in the key's group. The key is not stored. The group belongs to your TeamSpeak identity, so
keep its file.
A TeamSpeak identity is created on first use and stored next to the saved connections
(`ts_identity.json` in the config dir); servers that require a high identity security level may need it upgraded.

## TLS

Control and file connections run over TLS 1.2/1.3 (rustls); the per-session voice key is delivered inside it.

* **Self-hosted default:** the server generates a self-signed certificate in `--tls-dir` (`/data/tls` in Docker) and logs its SHA-256 fingerprint. Clients pin it on first use and refuse the connection if it ever changes (`known_hosts` in the client config dir).
* **Real certificate:** pass `--tls-cert fullchain.pem --tls-key privkey.pem` (e.g. Let's Encrypt). Clients then verify it against public CAs, no pinning needed.

## Design notes

* Voice: Opus 48 kHz mono, 20 ms frames, 32 kbps VoIP mode with in-band FEC; VAD / PTT / open mic.
* Server forwards encrypted Opus frames per channel; per-session ChaCha20-Poly1305 keys, replay protection, nonce = packet counter.
* Receiver: per-speaker adaptive-free jitter buffer (40 ms), FEC/PLC on loss, constant-power stereo pan per speaker (`Client::set_spatial`) as the hook for 3D audio.
* Files use a separate TCP connection per transfer so they never stall voice or chat.

## Development

```bash
cargo build -p duskhope-server            # the client tests start this binary
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
```

## Releasing

1. Set `version` in `Cargo.toml`, run `cargo build` to update `Cargo.lock`, and merge to `main`.
2. `git tag v0.1.0 && git push origin v0.1.0`. CI builds every platform and publishes the release.

For Android updates to install over an older version, add the repository secrets
`ANDROID_KEYSTORE_BASE64` (`base64 -w0 release.jks`) and `ANDROID_KEYSTORE_PASSWORD` before the first
release, and keep the keystore somewhere safe.

## Roadmap

1. Accounts and channel permissions.
2. Video (hardware H.264/AV1, simulcast through the same relay).
3. 3D audio (HRTF).
4. Jitter-buffer adaptation, `recvmmsg`/io_uring server path.

## Third-party assets

The client embeds the [Inter](https://rsms.me/inter/) font (SIL Open Font License, see
`crates/client-app/assets/LICENSE-Inter.txt`) and [Phosphor](https://phosphoricons.com/) icons (MIT).

## License

MIT, see [LICENSE](LICENSE). Third-party assets keep their own licenses, listed above.
