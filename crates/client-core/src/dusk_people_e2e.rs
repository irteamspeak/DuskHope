//! What people have on a DuskHope server from level 11 on, through the real one: `cargo build -p duskhope-server` first.
use super::*;

fn wait_for<T>(what: &str, c: &Client, mut pick: impl FnMut(Event) -> Option<T>) -> T {
    let end = Instant::now() + Duration::from_secs(10);
    loop {
        if let Some(v) = c.poll_events().find_map(&mut pick) {
            return v;
        }
        assert!(Instant::now() < end, "timed out: {what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn ended(rx: Receiver<Transfer>) -> Result<(), String> {
    let end = Instant::now() + Duration::from_secs(20);
    loop {
        let t = rx.recv_deadline(end).expect("the transfer ends");
        if t.finished {
            return t.error.map_or(Ok(()), Err);
        }
    }
}

#[test]
fn people_write_poke_and_have_pictures() {
    let dir = std::env::temp_dir().join(format!("duskhope-people-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::env::set_var("DUSKHOPE_CONFIG_DIR", &dir);
    let addr = "127.0.0.1:27899";
    let bin = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/debug/duskhope-server");
    let mut server = std::process::Command::new(bin);
    let args = ["--open", "--bind", addr, "--files-dir", dir.join("files").to_str().unwrap(), "--tls-dir", dir.join("tls").to_str().unwrap()].map(String::from);
    let _server = soundboard_e2e::Guard(server.args(args).spawn().expect("server binary (run `cargo build -p duskhope-server` first)"));
    let end = Instant::now() + Duration::from_secs(10);
    while std::net::TcpStream::connect(addr).is_err() {
        assert!(Instant::now() < end, "timed out: server up");
        std::thread::sleep(Duration::from_millis(20));
    }
    let (ali, sara) = (Client::connect(addr, "ali", "", None, || {}).unwrap(), Client::connect(addr, "sara", "", None, || {}).unwrap());
    let (a, s) = (ali.welcome.user, sara.welcome.user);
    // It says so after the level.
    let banner = |c: &Client| wait_for("looks", c, |e| if let Event::Looks { people, banner } = e { Some((people.len(), banner)) } else { None });
    assert_eq!((banner(&ali), banner(&sara)), ((0, None), (0, None)));
    assert!(ali.supports_private() && ali.supports_looks() && !ali.rights().banner);

    // Drawn faces, also of guests, and also for those who come later.
    let drawn = |c: &Client| wait_for("a drawn face", c, |e| if let Event::UserAvatar { user, avatar } = e { Some((user, avatar)) } else { None });
    let face = Some("428449c405,,7a3cc8,".to_string());
    ali.set_avatar(face.clone());
    assert_eq!((drawn(&ali), drawn(&sara)), ((a, face.clone()), (a, face.clone())));
    let omid = Client::connect(addr, "omid", "", None, || {}).unwrap();
    assert_eq!(drawn(&omid), (a, face));
    drop(omid);
    ali.set_avatar(Some("<svg/>".into()));
    assert_eq!(drawn(&sara), (a, None), "that is no code of a face");

    ali.send_private(s, "سلام".into());
    let private = |c: &Client| wait_for("private", c, |e| if let Event::Private { with, name, from, text, .. } = e { Some((with, name, from, text)) } else { None });
    assert_eq!(private(&ali), (s, "sara".into(), a, "سلام".into()));
    assert_eq!(private(&sara), (a, "ali".into(), a, "سلام".into()));
    sara.poke(a, "بیا".into());
    let poked = wait_for("poke", &ali, |e| if let Event::Poked { from, name, text } = e { Some((from, name, text)) } else { None });
    assert_eq!(poked, (s, "sara".into(), "بیا".into()));

    let picture = [b"\x89PNG\r\n\x1a\n", &[7; 5000][..]].concat();
    let (of_ali, sent) = (Look::Person("ali".into()), picture.clone());
    assert_eq!(ended(ali.set_look(&of_ali, move || Ok(sent), || {})), Err(NO_ACCOUNT.into()));
    ali.set_secret("correct horse".into());
    wait_for("account", &ali, |e| if let Event::SecretSet(r) = e { Some(r) } else { None }).unwrap();
    ali.use_privilege_key(std::fs::read_to_string(dir.join("tls/admin-key")).unwrap().trim().into());
    wait_for("admin", &ali, |e| matches!(e, Event::PrivilegeKey(Ok(()))).then_some(()));
    assert_eq!(ended(ali.set_look(&of_ali, || Err("no".into()), || {})), Err("no".into()));
    let sent = picture.clone();
    assert_eq!(ended(ali.set_look(&of_ali, move || Ok(sent), || {})), Ok(()));
    let changed = |c: &Client| wait_for("picture", c, |e| if let Event::LookChanged { what, picture } = e { Some((what, picture.is_some())) } else { None });
    assert_eq!(changed(&sara), (of_ali.clone(), true));
    let to = dir.join("got.png");
    assert_eq!(ended(sara.download_look(&of_ali, to.clone(), 100, || {})), Err(transfer::TOO_LARGE.into()));
    assert_eq!(ended(sara.download_look(&of_ali, to.clone(), 1 << 20, || {})), Ok(()));
    assert!(std::fs::read(&to).unwrap() == picture);
    assert_eq!(ended(sara.download_look(&Look::Banner, to, 1 << 20, || {})), Err("no such file".into()));
    wait_for("admin", &ali, |_| ali.rights().banner.then_some(()));
    ali.manage(Manage::DropLook(of_ali.clone()));
    assert_eq!(changed(&sara), (of_ali, false));
    assert!(ali.rights().picture && !sara.rights().picture);
    std::thread::sleep(Duration::from_secs(5));
    let sent = picture.clone();
    assert_eq!(ended(ali.set_look(&Look::Server, move || Ok(sent), || {})), Ok(()));
    assert_eq!(changed(&sara), (Look::Server, true));
    let to = dir.join("got.png");
    assert_eq!(ended(sara.download_look(&Look::Server, to.clone(), 1 << 20, || {})), Ok(()));
    assert!(std::fs::read(&to).unwrap() == picture);

    // Going there is enough for another quality.
    ali.manage(Manage::EditChannel(1, ChannelWish { name: "Band".into(), quality: Quality::High, idle: Some(30), ..Default::default() }));
    let setup = Setup { channel: 1, quality: Quality::High, idle: Some(30) };
    wait_for("setup", &sara, |e| matches!(e, Event::SetUps(all) if all == [setup]).then_some(()));
    assert_eq!(sara.shared.quality(), Quality::Normal);
    sara.join_channel(1, None);
    let end = Instant::now() + Duration::from_secs(5);
    while sara.shared.quality() != Quality::High {
        assert!(Instant::now() < end, "timed out: quality");
        std::thread::sleep(Duration::from_millis(5));
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_better_channel_takes_more() {
    let noise: Vec<f32> = (0..FRAME_SAMPLES as u32).map(|i| (i.wrapping_mul(2_654_435_761) >> 16) as f32 / 65536.0 * 0.4 - 0.2).collect();
    let mut voice = Coder::new(Kind::Voice);
    let mut seq = 0;
    let mut bytes = |way| {
        (0..50).map(|_| {
            seq += 1;
            voice.encode(seq, &noise, way).map_or(0, <[u8]>::len)
        }).sum::<usize>()
    };
    let all = [(Quality::Low, true), (Quality::Low, false), (Quality::Normal, false), (Quality::High, false)].map(&mut bytes);
    assert!(all.is_sorted_by(|a, b| a < b) && all[3] < 14_000, "{all:?}");
    assert!((bytes)((Quality::Normal, false)) < all[3], "and less again");
}
