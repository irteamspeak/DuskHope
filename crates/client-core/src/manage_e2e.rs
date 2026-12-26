//! Channels, roles, moving, kicking and banning on a real TeamSpeak server. `TS_TEST_KEY` is an
//! unused key for the group of its admins:
//! `TS_TEST_ADDR=127.0.0.1:9987 TS_TEST_KEY=… DUSKHOPE_TS_IDENTITY=/tmp/id.json cargo test -p duskhope-client-core manages -- --ignored`

use super::*;

fn wait_for<T>(what: &str, c: &Client, mut pick: impl FnMut(Event) -> Option<T>) -> T {
    let end = Instant::now() + Duration::from_secs(15);
    loop {
        for e in c.poll_events() {
            println!("{:.300}", format!("{e:?}"));
            if let Some(v) = pick(e) {
                return v;
            }
        }
        assert!(Instant::now() < end, "timed out: {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
#[ignore = "needs a TeamSpeak server"]
fn manages_a_teamspeak_server() {
    let addr = std::env::var("TS_TEST_ADDR").expect("TS_TEST_ADDR");
    let identity = ts::identity_path();
    let connect = |name: &str| {
        std::env::set_var("DUSKHOPE_TS_IDENTITY", identity.with_extension(name));
        Client::connect_teamspeak(&addr, name, "", || {})
    };
    let (ali, sara) = (connect("ali").unwrap(), connect("sara").unwrap());
    let s = sara.welcome.user;
    let error = |c: &Client| wait_for("error", c, |e| if let Event::ServerError(e) = e { Some(e) } else { None });
    let wish = |name: &str, password: Option<&str>| ChannelWish { name: name.into(), password: password.map(Into::into), ..Default::default() };
    let channel = |c: &Client, name: &str| {
        wait_for(name, c, |e| if let Event::Snapshot { channels, .. } = e { channels.into_iter().find(|c| c.name == name) } else { None })
    };

    ali.use_privilege_key(std::env::var("TS_TEST_KEY").expect("TS_TEST_KEY"));
    wait_for("key", &ali, |e| if let Event::PrivilegeKey(r) = e { Some(r) } else { None }).unwrap();
    let end = Instant::now() + Duration::from_secs(10);
    while ali.rights().groups.is_empty() {
        assert!(Instant::now() < end, "{:?}", ali.rights());
        std::thread::sleep(Duration::from_millis(50));
    }
    println!("ali: {:?}\nsara: {:?}", ali.rights(), sara.rights());
    let all = ali.rights();
    assert!(all.add_channels && all.edit_channels && all.drop_channels && all.people && all.ban);
    let none = sara.rights();
    assert!(!none.edit_channels && !none.drop_channels && !none.people && !none.ban && none.groups.is_empty());

    std::thread::sleep(Duration::from_secs(1));
    println!("sara later: {:?}", sara.rights());
    assert!(sara.rights().add_channels, "guests may make temporary channels");
    sara.manage(Manage::Kick { user: ali.welcome.user, reason: String::new() });
    assert_eq!(error(&sara), "could not kick them: you are not allowed to do that");

    ali.manage(Manage::AddChannel(wish("بازی", Some("سلام 1"))));
    let games = channel(&ali, "بازی");
    assert!(games.locked);
    ali.manage(Manage::AddChannel(ChannelWish { parent: Some(games.id), ..wish("Inside", None) }));
    assert_eq!(channel(&ali, "Inside").depth, 1);
    // The name stays, which must not be a mistake.
    ali.manage(Manage::EditChannel(games.id, wish("بازی", Some(""))));
    wait_for("no password", &ali, |e| matches!(e, Event::Snapshot { channels, .. } if channels.iter().any(|c| c.id == games.id && !c.locked)).then_some(()));
    ali.manage(Manage::EditChannel(games.id, wish("Games", None)));
    assert_eq!(channel(&sara, "Games").id, games.id);

    ali.manage(Manage::Move { user: s, channel: games.id });
    let is = |what: &'static str, c: &Client, ok: &dyn Fn(&UserInfo) -> bool| {
        wait_for(what, c, |e| matches!(e, Event::Snapshot { users, .. } if users.iter().any(|u| u.id == s && ok(u))).then_some(()))
    };
    is("move", &sara, &|u| u.channel == games.id);
    let group = all.groups.last().unwrap().clone();
    ali.manage(Manage::Group { user: s, group: group.id, member: true });
    is("group", &ali, &|u| u.groups.contains(&group.id));
    ali.manage(Manage::Group { user: s, group: group.id, member: false });
    is("no group", &ali, &|u| !u.groups.contains(&group.id));
    ali.manage(Manage::DropChannel(games.id));
    wait_for("deleted", &ali, |e| matches!(e, Event::Snapshot { channels, .. } if channels.len() == 1).then_some(()));

    let removed = |c: &Client| wait_for("removed", c, |e| if let Event::Removed { by, banned, .. } = e { Some((by, banned)) } else { None });
    ali.manage(Manage::Kick { user: s, reason: "بس است".into() });
    assert_eq!(removed(&sara), ("ali".into(), false));
    drop(sara);
    let sara = connect("sara").expect("a kick is not a ban");
    let s = sara.welcome.user;
    wait_for("sara", &ali, |e| matches!(e, Event::Snapshot { users, .. } if users.iter().any(|u| u.id == s)).then_some(()));
    ali.manage(Manage::Ban { user: s, reason: "again".into(), minutes: Some(1) });
    assert_eq!(removed(&sara), ("ali".into(), true));
    drop(sara);
    println!("banned: {}", connect("sara").err().expect("a ban keeps out"));
}
