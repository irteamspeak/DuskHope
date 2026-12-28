//! The music bot of a server of ours: a DJ plays a song, and it can be heard. Needs the server binary
//! (`cargo build -p duskhope-server` first).
use super::{
    music::{Ask, Music, Phase, Source, Wanted},
    soundboard_e2e::{tone, Guard},
    *,
};

fn until<T>(what: &str, mut get: impl FnMut() -> Option<T>) -> T {
    let end = Instant::now() + Duration::from_secs(10);
    loop {
        if let Some(t) = get() {
            return t;
        }
        assert!(Instant::now() < end, "timed out: {what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// What the bot does, once it is as wanted.
fn bot(c: &Client, ok: impl Fn(&Music) -> bool) -> Music {
    until("the bot", || c.poll_events().find_map(|e| if let Event::Music(Some(m)) = e { Some(m).filter(&ok) } else { None }))
}

/// So much sound as our speakers would play.
fn hear(c: &Client, frames: usize) -> Vec<f32> {
    let mut frame = vec![0f32; FRAME_SAMPLES * 2];
    let mut heard = Vec::new();
    let started = Instant::now();
    for i in 0..frames {
        c.mixer.lock().mix_frame(&mut frame);
        heard.extend(frame.iter().step_by(2));
        std::thread::sleep((Duration::from_millis(20) * (i as u32 + 1)).saturating_sub(started.elapsed()));
    }
    heard
}

/// Stands in for VoiceTeam, which says that this server has music.
fn voiceteam() -> String {
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let home = format!("http://{}", l.local_addr().unwrap());
    std::thread::spawn(move || {
        for mut s in l.incoming().flatten() {
            let _ = std::io::Read::read(&mut s, &mut [0; 2048]);
            let _ = std::io::Write::write_all(&mut s, b"HTTP/1.1 200 OK\r\ncontent-length: 2\r\nconnection: close\r\n\r\n{}");
        }
    });
    home
}

#[test]
fn a_song_is_heard_as_loud_as_everybody_wants() {
    let dir = std::env::temp_dir().join(format!("duskhope-music-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::env::set_var("DUSKHOPE_CONFIG_DIR", &dir);
    let addr = "127.0.0.1:47902";
    let bin = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/debug/duskhope-server");
    let mut server = std::process::Command::new(bin);
    server.env("DUSKHOPE_MUSIC_HOME", voiceteam()).args(["--music-key", "good", "--open", "--bind", addr, "--files-dir", dir.join("files").to_str().unwrap(), "--tls-dir", dir.join("tls").to_str().unwrap()]);
    let _server = Guard(server.spawn().expect("server binary (run `cargo build -p duskhope-server` first)"));
    until("server up", || std::net::TcpStream::connect(addr).ok());

    let (dj, sara) = (Client::connect(addr, "ali", "", None, || {}).unwrap(), Client::connect(addr, "sara", "", None, || {}).unwrap());
    until("voice path", || (dj.voice_connected() && sara.voice_connected()).then_some(()));
    until("there is a bot", || sara.poll_events().find(|e| matches!(e, Event::Music(None))));
    dj.set_secret("correct horse".into());
    until("an account", || dj.poll_events().find(|e| matches!(e, Event::SecretSet(Ok(())))));
    dj.use_privilege_key(std::fs::read_to_string(dir.join("tls/admin-key")).unwrap().trim().into());
    until("an admin", || dj.poll_events().find(|e| matches!(e, Event::PrivilegeKey(Ok(())))));
    dj.manage(Manage::SetDj { account: "ali".into(), on: true });
    until("a DJ", || sara.poll_events().find(|e| matches!(e, Event::UserDj { user, dj: true } if *user == dj.welcome.user)));

    let song = dir.join("song.wav");
    std::fs::write(&song, tone(30)).unwrap();
    let _sent = dj.upload_file(song, || {});
    let file = until("the file", || dj.poll_events().find_map(|e| if let Event::Said { line, .. } = e { line.file } else { None }));
    dj.music(Ask::Add { songs: vec![Wanted { title: "Song".into(), artist: String::new(), secs: None, source: Source::File(file.id) }], now: false });
    let m = bot(&sara, |m| m.phase == Phase::Playing);
    until("it speaks", || {
        hear(&sara, 1);
        sara.speaking().contains(&m.user).then_some(())
    });
    let heard = hear(&sara, 60);
    let tail = &heard[heard.len() / 2..];
    let hz = tail.windows(2).filter(|w| w[0] < 0.0 && w[1] >= 0.0).count() as f32 * 48_000.0 / tail.len() as f32;
    assert!((hz - 440.0).abs() < 10.0, "expected a 440 Hz tone, heard {hz}");
    let normal = rms(tail);
    assert!(normal > 0.05, "too quiet: {normal}");

    // For her alone.
    let louder = |v: f32| {
        sara.set_volumes([(m.user, v)].into());
        hear(&sara, 15);
        rms(&hear(&sara, 15))
    };
    let half = louder(0.5);
    assert!((half / normal - 0.5).abs() < 0.1, "{half} of {normal}");
    assert!(louder(0.0) < 0.001, "silent");
    louder(1.0);

    dj.music(Ask::Pause(true));
    bot(&sara, |m| m.phase == Phase::Paused);
    hear(&sara, 30);
    assert!(rms(&hear(&sara, 10)) < 0.001, "paused");
    assert!(!sara.speaking().contains(&m.user));
    dj.music(Ask::Seek { ms: 20_000 });
    dj.music(Ask::Pause(false));
    assert!(bot(&sara, |m| m.phase == Phase::Playing).at_ms >= 20_000);
    hear(&sara, 30);
    assert!(rms(&hear(&sara, 15)) > normal * 0.8, "it goes on");
    let _ = std::fs::remove_dir_all(dir);
}
