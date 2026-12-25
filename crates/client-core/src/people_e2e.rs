//! Channel passwords, private messages and pokes on a real TeamSpeak server, with its privilege key:
//! `TS_TEST_ADDR=127.0.0.1:9987 TS_TEST_KEY=… DUSKHOPE_TS_IDENTITY=/tmp/id.json cargo test -p duskhope-client-core private_things -- --ignored`

use super::*;

fn wait_for<T>(what: &str, c: &Client, mut pick: impl FnMut(Event) -> Option<T>) -> T {
    let end = Instant::now() + Duration::from_secs(15);
    loop {
        for e in c.poll_events() {
            println!("{:.200}", format!("{e:?}"));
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
fn private_things() {
    let addr = std::env::var("TS_TEST_ADDR").expect("TS_TEST_ADDR");
    let identity = ts::identity_path();
    let connect = |name: &str| {
        std::env::set_var("DUSKHOPE_TS_IDENTITY", identity.with_extension(name));
        Client::connect_teamspeak(&addr, name, "", || {}).expect("connect")
    };
    let (ali, sara) = (connect("ali"), connect("sara"));
    let (a, s) = (ali.welcome.user, sara.welcome.user);
    // Ali has to know of Sara first.
    wait_for("sara", &ali, |e| matches!(e, Event::Snapshot { users, .. } if users.iter().any(|u| u.id == s)).then_some(()));

    ali.use_privilege_key(std::env::var("TS_TEST_KEY").expect("TS_TEST_KEY"));
    wait_for("the key", &ali, |e| matches!(e, Event::PrivilegeKey(Ok(()))).then_some(()));
    ali.manage(Manage::AddChannel(ChannelWish { name: "Locked".into(), password: Some("سلام 1".into()), ..Default::default() }));
    let locked = wait_for("channels", &sara, |e| match e {
        Event::Snapshot { channels, .. } => channels.into_iter().find(|c| c.name == "Locked"),
        _ => None,
    });
    assert!(locked.locked);
    let refused = |password: Option<&str>| {
        sara.join_channel(locked.id, password.map(Into::into));
        wait_for("refusal", &sara, |e| if let Event::PasswordNeeded { channel, wrong } = e { Some((channel, wrong)) } else { None })
    };
    assert_eq!(refused(None), (locked.id, false));
    assert_eq!(refused(Some("nope")), (locked.id, true));
    sara.join_channel(locked.id, Some("سلام 1".into()));
    wait_for("to be let in", &sara, |e| matches!(e, Event::Snapshot { users, .. } if users.iter().any(|u| u.id == s && u.channel == locked.id)).then_some(()));

    let private = |c: &Client| {
        wait_for("private message", c, |e| if let Event::Private { with, name, from, text, .. } = e { Some((with, name, from, text)) } else { None })
    };
    ali.send_private(s, "salam سلام".into());
    assert_eq!(private(&sara), (a, "ali".into(), a, "salam سلام".into()));
    assert_eq!(private(&ali), (s, "sara".into(), a, "salam سلام".into()));

    for text in ["", "بیا", &"س".repeat(MAX_POKE_LEN)] {
        ali.poke(s, text.into());
        let got = wait_for("poke", &sara, |e| if let Event::Poked { from, name, text } = e { Some((from, name, text)) } else { None });
        assert_eq!(got, (a, "ali".into(), text.to_string()));
    }
    let error = |c: &Client| wait_for("error", c, |e| if let Event::ServerError(e) = e { Some(e) } else { None });
    ali.poke(s, "x".repeat(MAX_POKE_LEN + 1));
    println!("too long: {}", error(&ali));

    let away = |c: &Client, want: Option<&str>| {
        let is = |users: &[UserInfo]| users.iter().any(|u| u.id == s && u.away.as_deref() == want);
        wait_for("away", c, |e| matches!(e, Event::Snapshot { users, .. } if is(&users)).then_some(()));
    };
    for text in ["ناهار | lunch", ""] {
        sara.set_away(Some(text.into()));
        away(&ali, Some(text));
        away(&sara, Some(text));
        sara.set_away(None);
        away(&ali, None);
    }

    drop(sara);
    wait_for("sara leaving", &ali, |e| matches!(e, Event::Snapshot { users, .. } if users.iter().all(|u| u.id != s)).then_some(()));
    ali.send_private(s, "still there?".into());
    assert!(error(&ali).contains("still there?"));
}
