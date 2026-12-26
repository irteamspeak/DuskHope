//! Files on a real TeamSpeak server. `TS_TEST_KEY` is its privilege key, for the one who may send files:
//! `TS_TEST_ADDR=127.0.0.1:9987 TS_TEST_KEY=… DUSKHOPE_TS_IDENTITY=/tmp/id.json cargo test -p duskhope-client-core files_on_teamspeak -- --ignored`

use super::*;

fn wait_for<T>(what: &str, c: &Client, mut pick: impl FnMut(Event) -> Option<T>) -> T {
    let end = Instant::now() + Duration::from_secs(30);
    loop {
        for e in c.poll_events() {
            if !matches!(e, Event::Snapshot { .. }) {
                println!("{:.400}", format!("{e:?}"));
            }
            if let Some(v) = pick(e) {
                return v;
            }
        }
        assert!(Instant::now() < end, "timed out: {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn ended(rx: Receiver<Transfer>) -> Result<(), String> {
    let end = Instant::now() + Duration::from_secs(60);
    loop {
        let t = rx.recv_deadline(end).expect("the transfer ends");
        if t.finished {
            println!("finished: {t:?}");
            return t.error.map_or(Ok(()), Err);
        }
    }
}

fn dir() -> PathBuf {
    let dir = std::env::temp_dir().join(format!("duskhope-files-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn connect(name: &str) -> Client {
    static IDENTITY: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    std::env::set_var("DUSKHOPE_TS_IDENTITY", IDENTITY.get_or_init(ts::identity_path).with_extension(name));
    let addr = std::env::var("TS_TEST_ADDR").expect("TS_TEST_ADDR");
    let c = Client::connect_teamspeak(&addr, name, "", || {}).expect("connect");
    if let Some(key) = std::env::var("TS_TEST_KEY").ok().filter(|_| name == "ali") {
        c.use_privilege_key(key); // the second time it is used up, but ali has the group already
    }
    c
}

/// Servers only take a few of us at once, and this program ends right away.
fn leave<const N: usize>(all: [Client; N]) {
    drop(all);
    std::thread::sleep(Duration::from_millis(1500));
}

/// Not all the same, so that nothing can get mixed up.
fn bytes(len: usize) -> Vec<u8> {
    (0..len as u64).map(|i| (i.wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 40) as u8).collect()
}

#[test]
#[ignore = "needs a TeamSpeak server"]
fn files_on_teamspeak() {
    let (ali, sara) = (connect("ali"), connect("sara"));
    std::thread::sleep(Duration::from_secs(1));
    let dir = dir();
    let round = |name: &str, len: usize| {
        let (from, to, data) = (dir.join(name), dir.join("got"), bytes(len));
        std::fs::write(&from, &data).unwrap();
        ended(ali.upload_file(from, || {})).expect("upload");
        let text = wait_for("the message", &sara, |e| if let Event::Chat { text, .. } = e { Some(text) } else { None });
        let (rest, files) = shared_files(&text);
        assert_eq!((rest.as_str(), files.len(), files[0].size), ("", 1, len as u64));
        assert!(sara.has_file(&files[0]));
        let listed = wait_for("the list", &sara, |e| if let Event::Files(l) = e { l.into_iter().find(|f| f.id == files[0].id) } else { None });
        assert_eq!((listed.name, listed.size), (files[0].name.clone(), len as u64));
        ended(sara.download_file(files[0].clone(), to.clone(), u64::MAX, || {})).expect("download");
        assert!(std::fs::read(&to).unwrap() == data, "other bytes");
        std::fs::remove_file(to).unwrap();
        files[0].clone()
    };
    let stem = format!("عکس من {}", std::process::id());
    let first = round(&format!("{stem}.png"), 1234);
    assert_eq!(first.name, format!("{stem}.png"));
    assert_eq!(round(&format!("{stem}.png"), 777).name, format!("{stem} (2).png"));
    round("50% [x] & y=z+1#.zip", 20 << 20);
    assert_eq!(ended(sara.download_file(first.clone(), dir.join("got"), 1000, || {})), Err(transfer::TOO_LARGE.into()));
    let none = ts_link::Spot { server: None, channel: first.channel, path: "/none".into() }.id();
    assert_eq!(ended(sara.download_file(FileInfo { id: none, ..first }, dir.join("got"), 1000, || {})), Err("the file is no longer there".into()));
    // Guests may not send files.
    assert_eq!(ended(sara.upload_file(dir.join(format!("{stem}.png")), || {})), Err("you are not allowed to send files here".into()));
    assert!(!dir.join("got").exists());
    std::fs::remove_dir_all(dir).unwrap();
    leave([ali, sara]);
}

#[test]
#[ignore = "needs a TeamSpeak server"]
fn files_in_a_locked_channel() {
    let (ali, sara, omid) = (connect("ali"), connect("sara"), connect("omid"));
    let dir = dir().join("locked");
    std::fs::create_dir_all(&dir).unwrap();
    let name = format!("Locked {}", std::process::id());
    std::thread::sleep(Duration::from_secs(1)); // the key has to work first
    ali.manage(Manage::AddChannel(ChannelWish { name: name.clone(), password: Some("سلام 1".into()), ..Default::default() }));
    let channel = wait_for("the channel", &sara, |e| match e {
        Event::Snapshot { channels, .. } => channels.into_iter().find(|c| c.name == name).map(|c| c.id),
        _ => None,
    });
    for c in [&ali, &sara] {
        c.join_channel(channel, Some("سلام 1".into()));
        let me = c.welcome.user;
        wait_for("to be in", c, |e| matches!(e, Event::Snapshot { users, .. } if users.iter().any(|u| u.id == me && u.channel == channel)).then_some(()));
    }
    let data = bytes(300_000);
    std::fs::write(dir.join("a.bin"), &data).unwrap();
    ended(ali.upload_file(dir.join("a.bin"), || {})).expect("upload");
    let file = wait_for("the list", &sara, |e| if let Event::Files(l) = e { l.into_iter().next() } else { None });
    ended(sara.download_file(file.clone(), dir.join("got"), u64::MAX, || {})).expect("download");
    assert!(std::fs::read(dir.join("got")).unwrap() == data);
    let why = ended(omid.download_file(file, dir.join("not"), u64::MAX, || {})).unwrap_err();
    assert_eq!(why, "the channel needs its password: enter it first");
    // Many at once are only slow, and all of them arrive.
    let all: Vec<_> = (0..40).map(|_| ali.upload_file(dir.join("a.bin"), || {})).collect();
    assert!(all.into_iter().all(|rx| ended(rx).is_ok()));
    let files = wait_for("all in the list", &sara, |e| if let Event::Files(l) = e { Some(l).filter(|l| l.len() == 41) } else { None });
    let all: Vec<_> = files.iter().map(|f| (f.id, sara.download_file(f.clone(), dir.join(f.id.to_string()), u64::MAX, || {}))).collect();
    for (id, rx) in all {
        ended(rx).expect("download");
        assert!(std::fs::read(dir.join(id.to_string())).unwrap() == data);
    }
    ali.manage(Manage::DropChannel(channel));
    std::fs::remove_dir_all(dir).unwrap();
    leave([ali, sara, omid]);
}

/// `TS_TEST_CLOSED_ADDR` is a server whose port for files is closed, with its key in `TS_TEST_KEY`.
#[test]
#[ignore = "needs a TeamSpeak server"]
fn files_without_a_way_to_them() {
    std::env::set_var("TS_TEST_ADDR", std::env::var("TS_TEST_CLOSED_ADDR").expect("TS_TEST_CLOSED_ADDR"));
    let ali = connect("ali");
    std::thread::sleep(Duration::from_secs(1));
    let file = dir().join("closed.bin");
    std::fs::write(&file, bytes(1000)).unwrap();
    let started = Instant::now();
    assert_eq!(ended(ali.upload_file(file, || {})), Err(transfer::UNREACHABLE.into()));
    assert!(started.elapsed() < Duration::from_secs(12), "{:?}", started.elapsed());
    ali.look_for_files();
    let left = wait_for("the list", &ali, |e| if let Event::Files(l) = e { Some(l) } else { None });
    assert!(left.is_empty(), "{left:?}");
    leave([ali]);
}
