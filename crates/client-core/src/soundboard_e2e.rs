//! Soundboard end to end: one client plays a clip, another one in the channel hears it, through
//! the real server. No audio devices involved.
//! Needs the server binary (`cargo build -p duskhope-server` first).
use std::process::{Child, Command};

use super::*;

pub struct Guard(pub Child);
impl Drop for Guard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn wait_for(what: &str, mut ok: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(10);
    while !ok() {
        assert!(Instant::now() < end, "timed out: {what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// 16-bit mono WAV with a 440 Hz tone.
pub fn tone(secs: u32) -> Vec<u8> {
    let rate = 44_100u32;
    let pcm: Vec<u8> = (0..rate * secs)
        .flat_map(|i| (((i as f32 * 440.0 * std::f32::consts::TAU / rate as f32).sin() * 12_000.0) as i16).to_le_bytes())
        .collect();
    let mut w = b"RIFF".to_vec();
    w.extend((36 + pcm.len() as u32).to_le_bytes());
    w.extend(b"WAVEfmt \x10\0\0\0\x01\0\x01\0");
    w.extend(rate.to_le_bytes());
    w.extend((rate * 2).to_le_bytes());
    w.extend(b"\x02\0\x10\0data");
    w.extend((pcm.len() as u32).to_le_bytes());
    w.extend(pcm);
    w
}

#[test]
fn others_hear_a_sound_even_when_muted() {
    let dir = std::env::temp_dir().join(format!("duskhope-board-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::env::set_var("DUSKHOPE_CONFIG_DIR", &dir);
    let addr = "127.0.0.1:47895";
    let bin = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/debug/duskhope-server");
    let _server = Guard(
        Command::new(bin)
            .args(["--open", "--bind", addr, "--files-dir", dir.join("files").to_str().unwrap(), "--tls-dir", dir.join("tls").to_str().unwrap()])
            .spawn()
            .expect("server binary (run `cargo build -p duskhope-server` first)"),
    );
    wait_for("server up", || std::net::TcpStream::connect(addr).is_ok());

    let alice = Client::connect(addr, "alice", "", None, || {}).unwrap();
    let bob = Client::connect(addr, "bob", "", None, || {}).unwrap();
    alice.set_muted(true);
    bob.set_muted(true);
    let muted = Muted { microphone: true, speakers: false };
    wait_for("bob sees that alice is muted", || bob.poll_events().any(|e| matches!(e, Event::UserMuted { user, muted: m } if user == alice.welcome.user && m == muted)));
    wait_for("voice path", || alice.voice_connected() && bob.voice_connected());
    assert!(!bob.speaking().contains(&alice.welcome.user));

    let file = dir.join("tone.wav");
    std::fs::write(&file, tone(2)).unwrap();
    let clip = Clip::load(&file).unwrap();
    alice.sounds().play(7, &clip, 1.0, false);
    // Pull Bob's mixer ourselves, as his speakers would, and look for the tone in his ear.
    let mut frame = vec![0f32; FRAME_SAMPLES * 2];
    let mut heard: Vec<f32> = Vec::new();
    wait_for("bob hears alice", || {
        bob.mixer.lock().mix_frame(&mut frame);
        if bob.speaking().contains(&alice.welcome.user) {
            heard.extend(frame.iter().step_by(2));
        }
        std::thread::sleep(Duration::from_millis(20));
        heard.len() > 48_000 / 2
    });
    let tail = &heard[heard.len() / 2..];
    assert!(rms(tail) > 0.02, "silent: {}", rms(tail));
    let crossings = tail.windows(2).filter(|w| w[0] < 0.0 && w[1] >= 0.0).count() as f32;
    let hz = crossings * 48_000.0 / tail.len() as f32;
    assert!((hz - 440.0).abs() < 60.0, "expected a 440 Hz tone, heard {hz}");
    assert!(alice.transmitting() && alice.sounds().progress(7).is_some());

    alice.sounds().stop(7);
    wait_for("alice goes quiet", || !alice.transmitting());
    let _ = std::fs::remove_dir_all(dir);
}
