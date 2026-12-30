# Development

## Layout

| crate | role |
|---|---|
| `crates/protocol` | wire formats: control frames (postcard), AEAD-encrypted UDP voice packets |
| `crates/server` | tokio server: SFU-style voice relay (no decode/mix), channels, chat, file transfer, music bot |
| `crates/audio` | resampling and limiting, for the music bot and the client |
| `crates/client-core` | UI-free engine: cpal audio, Opus, jitter buffer, stereo mixer (3D hook), networking |
| `crates/client-app` | egui client: Windows, Linux, macOS, Android |
| `web` | web app for iPhone, without a build step: see [web](web.md) |
| `bench` | load generator and script behind the README's comparison, see [bench](../bench/README.md) |

## Design notes

* Voice: Opus 48 kHz mono, 20 ms frames, 32 kbps VoIP mode with in-band FEC; VAD / PTT / open mic.
* Server forwards encrypted Opus frames per channel; per-session keys, replay protection, nonce = packet
  counter. AES-256-CCM with an 8 byte tag, which keeps packets short; ChaCha20-Poly1305 with clients and servers
  from before that (`protocol/src/voice.rs`).
* Voice fits itself to the connection, each direction on its own (`client-core/src/link.rs`). The client asks the
  server how things are once a second while somebody speaks, and every 5 seconds otherwise. From the answers it knows
  how many packets get lost and whether they queue up. If more than 3 % get lost, every frame is sent twice, in two
  packets. If they queue, or sending twice makes it worse, there is a light version: Opus at 6 kbit/s, six frames in a
  packet, about 10 kbit/s with all headers. If that gets lost just as much, it is not because of how much we send, and
  everything is sent twice again. If the light version queues too, nothing is sent for a moment until the line is
  empty. Those with a good connection go on hearing the normal one. Before the client goes back to that, a few larger
  probes show whether there is room, so nobody hears a failed attempt. A login that takes long starts with the light one.
* What a slow connection has to carry to get in is packed (deflate) from 400 bytes on, and the client waits as long as
  anything arrives, however long a message takes.
* The server passes on voice on threads of its own, many packets with one system call, and without the lock that chat,
  channels and files use (`server/src/voice.rs`, `udp.rs`).
* Receiver: per-speaker jitter buffer that follows how unevenly packets arrive (40 to 400 ms, `Jitter` in
  `client-core/src/mixer.rs`), FEC/PLC on loss, constant-power stereo pan
  per speaker (`Client::set_spatial`) as the hook for 3D audio.
* The music bot (`server/src/music.rs`) is a session without a connection, on a thread of its own, so to everybody else
  it is somebody who speaks. A song is decoded by the server's own program, started again as another process
  (`decode.rs`), which hands back sound. `fetch.rs` gets links and checks the address it really connects to, also after
  a redirect. Only servers with a key from VoiceTeam have the bot (`fetch::Home`); a debug build takes another address
  for that from `DUSKHOPE_MUSIC_HOME`. DJ is not a `Role`: those are in an order, and older clients would not know a new one.
* Files use a separate TCP connection per transfer so they never stall voice or chat.
* So does a shared screen, one for whoever shares and one for each viewer (`client-core/src/video`,
  `server/src/video.rs`). It is H.264, read by OpenH264 on the CPU, and made by it or by the graphics card
  (`video/chip`: VideoToolbox, Media Foundation, MediaCodec), which first has to make a few pictures that OpenH264
  reads back right. The server only passes pictures
  on. A viewer who falls behind is skipped until the next whole picture, which the server asks for. The sender
  measures how long pictures take to arrive and sends less before they pile up, as that would hold up voice.
  The computer's sound (Opus, stereo, 128 kbps) goes between the pictures (`client-core/src/video/listen`).
* On TeamSpeak 6 the same pictures go over WebRTC (`client-core/src/video/direct.rs`, with `str0m`) straight to each
  viewer. The server only passes on what both sides agree on (`client-core/src/ts_streams.rs`). Nobody documents
  this, so it was worked out with a real server. `Hub::may_watch` lets in only DuskHope: before that changes, it has
  to be tried with TeamSpeak's own app, which others saw crash from H.264 Constrained Baseline and from senders
  that are not made with libwebrtc.
* Pictures of accounts and of the server are named by their hash (`server/src/looks.rs`), so an app loads each only once.
  The server's small one (level 14) is kept for the list of servers (`client-app/src/server_faces.rs`), as only those who are there can get it.
  The app makes them small before it sends them (`pictures::for_server`); the server only looks at the size and the first
  bytes. On DuskHope a picture belongs to the name of an account, on TeamSpeak to an identity (`client-app/src/faces.rs`).
* The drawn face (`client-app/src/avatar.rs`) is the website's: ten digits, one for each part, and the same drawings as SVG.
  Only ever add to the end of its lists, there and here, or saved faces change. Colors that are not in the
  palette are behind the digits, and only the app knows them. Servers of level 13 pass the code
  on (`ClientMsg::Avatar`), so apps draw it live, and it is gone when its owner leaves. Older ones get a picture of it for the account.
* `Hello::Census` asks how many are online without joining (`client-app/src/pulses.rs`). Older servers hang up on it, and TeamSpeak has
  nothing like it: `serverinfo` and `clientlist` need rights that guests don't have.
* Messages of the protocol are only ever added at the end, and sent only to those whose `LEVEL` knows them, so
  older clients and servers go on working with newer ones.

## Checks

```bash
cargo build -p duskhope-server            # the client tests start this binary
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
```

Some tests need more than this repository, so they only run by name with `-- --ignored`: the ones in
`reconnect_e2e.rs`, `people_e2e.rs` and `ts_streams_e2e.rs` (TeamSpeak 6) need a TeamSpeak server and say how to use one. `sees_this_screen` and
`hears_this_computer` need a real screen, and a computer that plays something. `hears_others_only` needs Linux with `pacat`,
`hears_the_desktop` a Wayland desktop where somebody presses the keys, and `card_or_processor` compares both encoders.
`SCREENS=<folder> cargo test --release -p duskhope-client-app screens -- --ignored` draws every screen into pictures, in
both languages; `SCREENS_IN=en` or `fa` takes only one of them. It needs `cargo build --release -p duskhope-server` first.
`costs` prints what a second of voice costs the CPU, and `bench/line.sh` lets two clients talk over bad connections.

## Texts and languages

Write every text of the client in English inside `tr("…")`, or `trf("… {} …", &[…])` when it has names or
numbers in it, and add the Persian one to the table in `crates/client-app/src/i18n.rs`. A test fails when
one is missing. Errors from the engine and the server are matched there too. The few texts that Android
shows from Java are next to where they are used, in `Texts.of(…)`.

Lay out the screen from left to right as usual: egui knows nothing else. `mirror.rs` puts Persian words
in the right order and, in Persian, turns the finished picture and the mouse around. Wrap what must not be
turned around, like a waveform, in `mirror::island`.

## Android

```bash
rustup target add aarch64-linux-android
export ANDROID_HOME=~/Android/Sdk ANDROID_NDK_ROOT=/path/to/ndk
export ANDROID_KEYSTORE=/path/to/key.jks ANDROID_KEYSTORE_PASSWORD=...
crates/client-app/android/build.sh    # target/android/DuskHope.apk
```

This also needs a JDK, CMake, `zip` and `unzip`. The C++ library of the NDK is linked into ours. The Java part is small: `TextInput` connects the on-screen
keyboard, `CallService` keeps a call going while another app is in front or the screen is off, `Files` opens
the file picker, `Screen` shares the screen, and `Secrets` keeps passwords. The APK runs in an
x86_64 emulator with a Google Play image, which translates ARM code.

For Google Play, set `BUNDLETOOL` to the `.jar` of [bundletool](https://github.com/google/bundletool/releases),
and the script also makes `target/android/DuskHope.aab`. CI makes one in every build, as the artifact
`duskhope-client-Android-bundle`. Nothing uploads it to the store. An app that Play installed leaves updates to Play
(`android::from_play`).

Play wants two public web pages: [privacy.md](privacy.md) and [delete-account.md](delete-account.md). Fill in the contact, put
both on the website, and keep them true when the app or the server stores something new. When Play asks about the key for
signing, give it the one of our own releases: otherwise the app from Play and the APK can't replace each other, and invite links
need Play's fingerprint in `assetlinks.json`, too.

## macOS

`crates/client-app/macos/build.sh` makes `target/macos/DuskHope.app` with the icon and the text that macOS
shows when it asks for the microphone, on a Mac with Apple Silicon. It is signed without a certificate, so
macOS warns at the first start, and may ask for the permissions again after an update.

## Releasing

CI runs only for versions, so run the [checks](#checks) before merging. To build every platform without
publishing, start it by hand: Actions → ci → Run workflow. For a version, which the settings show under **About**:

1. Set `version` in `Cargo.toml`, run `cargo build` to update `Cargo.lock`, and merge to `main`.
2. `git tag v0.1.0 && git push origin v0.1.0`. CI builds every platform and publishes the release.
   Before that it publishes the server as `ghcr.io/irteamspeak/duskhope-server`, with the version as its tag.
   VoiceTeam looks for new releases by itself and gives new servers that image, if it starts. The package
   is private, so its nodes need a token to download it.
   If GitHub has no Mac free, the macOS app is added later: CI tries again for about an hour, and after that
   "Re-run failed jobs" does it.

For Android updates to install over an older version, add the repository secrets
`ANDROID_KEYSTORE_BASE64` (`base64 -w0 release.jks`) and `ANDROID_KEYSTORE_PASSWORD` before the first
release, and keep the keystore somewhere safe.

### The key for updates

The app installs a new version by itself only if `SHA256SUMS` of the release is signed
(`client-app/src/install.rs`). CI does that with [minisign](https://jedisct1.github.io/minisign/), and stops a
version early if it can't. The key is made once, as Ed25519 (`-E`), since Ubuntu's minisign knows nothing newer:

```bash
minisign -G -E -W -p crates/client-app/release.pub -s ~/duskhope-release.key
gh secret set RELEASE_KEY < ~/duskhope-release.key
```

Commit `release.pub`, and keep `duskhope-release.key` somewhere safe, away from the repository. Whoever has it can
give every user a program of their own. If it is lost, or has to be changed, everybody
has to download the next version by hand once.

## Roadmap

1. Video: the camera of a phone, encoding on the graphics card on Linux (VAAPI), and the sound of a phone that shares its screen.
2. An iPhone app.
3. `recvmmsg`/io_uring server path.

## Third-party assets

The client embeds the [Inter](https://rsms.me/inter/) and [Vazirmatn](https://github.com/rastikerdar/vazirmatn)
fonts (SIL Open Font License, see `LICENSE-Inter.txt` and `LICENSE-Vazirmatn.txt` in `crates/client-app/assets`) and [Phosphor](https://phosphoricons.com/) icons (MIT).
It contains Cisco's [OpenH264](https://www.openh264.org/) (BSD-2-Clause), built from source. The patent licence that
Cisco pays for covers only the binaries that Cisco itself hands out, not such a build.
