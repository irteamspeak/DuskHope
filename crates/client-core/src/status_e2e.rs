//! Recording, commanders, priority speakers and asking to speak on a real TeamSpeak server.
//! `TS_TEST_KEY` is an unused key for the group of its admins:
//! `TS_TEST_ADDR=127.0.0.1:9987 TS_TEST_KEY=… DUSKHOPE_TS_IDENTITY=/tmp/id.json cargo test -p duskhope-client-core status_on -- --ignored`

use super::*;

fn wait_for<T>(what: &str, c: &Client, mut pick: impl FnMut(Event) -> Option<T>) -> T {
    let end = Instant::now() + Duration::from_secs(15);
    loop {
        for e in c.poll_events() {
            println!("{:.700}", format!("{e:?}"));
            if let Some(v) = pick(e) {
                return v;
            }
        }
        assert!(Instant::now() < end, "timed out: {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn status(what: &str, by: &Client, who: u32, ok: impl Fn(&UserInfo) -> bool) -> UserInfo {
    wait_for(what, by, |e| if let Event::Snapshot { users, .. } = e { users.into_iter().find(|u| u.id == who && ok(u)) } else { None })
}

fn raw(c: &Client, name: &'static str, args: &[(&'static str, &str)]) {
    let Net::Ts(tx) = &c.net else { unreachable!() };
    // The server takes only so many commands at a time.
    std::thread::sleep(Duration::from_secs(3));
    tx.send(ts::TsCmd::Raw(name, args.iter().map(|(k, v)| (*k, v.to_string())).collect())).ok().unwrap();
}

/// Whether anything of `who` arrives while they play a sound.
fn heard(by: &Client, who: &Client, clip: &Clip) -> bool {
    who.sounds().play(1, clip, 1.0, false);
    let end = Instant::now() + Duration::from_secs(2);
    let mut heard = false;
    while Instant::now() < end && !heard {
        heard = by.speaking().contains(&who.welcome.user);
        std::thread::sleep(Duration::from_millis(20));
    }
    who.sounds().stop(1);
    std::thread::sleep(Duration::from_millis(700));
    heard
}

#[test]
#[ignore = "needs a TeamSpeak server"]
fn status_on_teamspeak() {
    let addr = std::env::var("TS_TEST_ADDR").expect("TS_TEST_ADDR");
    let identity = ts::identity_path();
    let connect = |name: &str| {
        std::env::set_var("DUSKHOPE_TS_IDENTITY", identity.with_extension(name));
        Client::connect_teamspeak(&addr, name, "", || {}).expect("connect")
    };
    let (ali, sara) = (connect("ali"), connect("sara"));
    let (a, s) = (ali.welcome.user, sara.welcome.user);
    let error = |c: &Client| wait_for("error", c, |e| if let Event::ServerError(e) = e { Some(e) } else { None });
    ali.use_privilege_key(std::env::var("TS_TEST_KEY").expect("TS_TEST_KEY"));
    let admin = status("the admin's group", &sara, a, |u| !u.status.groups.is_empty());
    println!("groups: {:?}", admin.status.groups);

    sara.manage(Manage::AskToSpeak(true));
    println!("asking where everyone may speak: {}", error(&sara));
    ali.manage(Manage::AddChannel(ChannelWish { name: "Stage".into(), ..Default::default() }));
    let stage = wait_for("channel", &sara, |e| if let Event::Snapshot { channels, .. } = e { channels.into_iter().find(|c| c.name == "Stage") } else { None });
    raw(&ali, "channeledit", &[("cid", &stage.id.to_string()), ("channel_needed_talk_power", "50")]);
    let start = admin.channel;
    let file = identity.with_extension("wav");
    std::fs::write(&file, soundboard_e2e::tone(3)).unwrap();
    let clip = Clip::load(&file).unwrap();
    assert!(heard(&ali, &sara, &clip), "everyone may speak in the first channel");
    for c in [&ali, &sara] {
        c.join_channel(stage.id, None);
    }
    let silent = status("silent", &ali, s, |u| u.channel == stage.id && u.status.silent);
    assert_eq!(silent.status, Status { silent: true, ..Default::default() });
    let both = |users: &[UserInfo]| users.iter().filter(|u| u.channel == stage.id && u.status.silent == (u.id == s)).count() == 2;
    wait_for("silent themselves, but not the admin", &sara, |e| matches!(e, Event::Snapshot { users, .. } if both(&users)).then_some(()));
    assert!(!heard(&ali, &sara, &clip), "the server drops it");
    assert!(heard(&sara, &ali, &clip));

    println!("ali: {:?}\nsara: {:?}", ali.rights(), sara.rights());
    assert!(ali.rights().let_speak && !sara.rights().let_speak && sara.rights().ask_to_speak);
    for ask in [true, false, true] {
        sara.manage(Manage::AskToSpeak(ask));
        for c in [&ali, &sara] {
            status("the request", c, s, |u| u.status.asks == ask.then(String::new));
        }
    }
    sara.manage(Manage::LetSpeak { user: s, speak: true });
    println!("{}", error(&sara));
    ali.manage(Manage::LetSpeak { user: s, speak: true });
    println!("granted: {:?}", status("granted", &ali, s, |u| u.status.granted && !u.status.silent && u.status.asks.is_none()).status);
    status("granted, seen by themselves", &sara, s, |u| u.status.granted);
    assert!(heard(&ali, &sara, &clip), "they may speak now");
    ali.manage(Manage::LetSpeak { user: s, speak: false });
    status("revoked", &sara, s, |u| u.status.silent && !u.status.granted);
    assert!(!heard(&ali, &sara, &clip));
    ali.manage(Manage::LetSpeak { user: s, speak: true });
    status("granted again", &sara, s, |u| u.status.granted);
    // It is over once they leave.
    sara.join_channel(start, None);
    status("in the first channel", &sara, s, |u| u.channel == start && u.status == Status::default());
    sara.join_channel(stage.id, None);
    status("silent again", &sara, s, |u| u.channel == stage.id && u.status.silent);

    // Admins can lock themselves out, and let themselves in again.
    raw(&ali, "channeledit", &[("cid", &stage.id.to_string()), ("channel_needed_talk_power", "100")]);
    status("the admin is silent", &ali, a, |u| u.status.silent);
    ali.manage(Manage::LetSpeak { user: a, speak: true });
    status("the admin speaks", &ali, a, |u| u.status.granted);

    raw(&sara, "clientupdate", &[("client_is_recording", "1")]);
    status("recording", &ali, s, |u| u.status.recording);
    raw(&sara, "clientupdate", &[("client_is_recording", "0")]);
    status("no longer recording", &ali, s, |u| !u.status.recording);
    raw(&ali, "clientupdate", &[("client_is_channel_commander", "1")]);
    status("commander", &sara, a, |u| u.status.commander);
    raw(&ali, "servergroupaddperm", &[("sgid", &ali.rights().groups.iter().find(|g| admin.status.groups.contains(&g.name)).unwrap().id.to_string()), ("permsid", "b_client_is_priority_speaker"), ("permvalue", "1"), ("permnegated", "0"), ("permskip", "0")]);
    status("priority", &sara, a, |u| u.status.priority && u.status.commander);
    // Those who come later see it all too.
    let late = connect("late");
    let all = |users: &[UserInfo]| users.iter().any(|u| u.id == a && u.status.priority && u.status.commander) && users.iter().any(|u| u.id == s && u.status.silent);
    if !all(&late.welcome.users) {
        wait_for("everything at once", &late, |e| matches!(e, Event::Snapshot { users, .. } if all(&users)).then_some(()));
    }
}
