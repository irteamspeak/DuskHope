# Development

## Layout

| crate | role |
|---|---|
| `crates/protocol` | wire formats: control frames (postcard), AEAD-encrypted UDP voice packets |
| `crates/server` | tokio server: SFU-style voice relay (no decode/mix), channels, chat, file transfer |
| `crates/client-core` | UI-free engine: cpal audio, Opus, jitter buffer, stereo mixer (3D hook), networking |
| `crates/client-app` | egui client: Windows, Linux, macOS, Android |
| `bench` | load generator and script behind the README's comparison, see [bench](../bench/README.md) |

## Design notes

* Voice: Opus 48 kHz mono, 20 ms frames, 32 kbps VoIP mode with in-band FEC; VAD / PTT / open mic.
* Server forwards encrypted Opus frames per channel; per-session ChaCha20-Poly1305 keys, replay
  protection, nonce = packet counter.
* Receiver: per-speaker jitter buffer (40 ms, not adaptive), FEC/PLC on loss, constant-power stereo pan
  per speaker (`Client::set_spatial`) as the hook for 3D audio.
* Files use a separate TCP connection per transfer so they never stall voice or chat.

## Checks

```bash
cargo build -p duskhope-server            # the client tests start this binary
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
```

## Android

```bash
rustup target add aarch64-linux-android && cargo install cargo-apk --locked
export ANDROID_HOME=~/Android/Sdk ANDROID_NDK_HOME=/path/to/ndk ANDROID_NDK_ROOT=/path/to/ndk
export CARGO_APK_RELEASE_KEYSTORE=/path/to/key.jks CARGO_APK_RELEASE_KEYSTORE_PASSWORD=...
cargo apk build --release -p duskhope-client-app --lib    # target/release/apk/
```

This also needs a JDK and CMake: `build.rs` compiles `android/java/TextInput.java`, which connects the on-screen
keyboard. The APK runs in an x86_64 emulator with a Google Play image, which translates ARM code.

Not there yet: voice while the app is in the background (needs a foreground service), saved passwords and
sharing files.

## Releasing

CI runs only for versions, so run the [checks](#checks) before merging. To build every platform without
publishing, start it by hand: Actions → ci → Run workflow. For a version, which the connect screen shows:

1. Set `version` in `Cargo.toml`, run `cargo build` to update `Cargo.lock`, and merge to `main`.
2. `git tag v0.1.0 && git push origin v0.1.0`. CI builds every platform and publishes the release.
   If GitHub has no Mac free, the macOS app is added later: CI tries again for about an hour, and after that
   "Re-run failed jobs" does it.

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
