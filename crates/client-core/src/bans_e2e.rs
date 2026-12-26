//! Seeing and lifting bans on a real TeamSpeak server without any. Its flood protection has to be off: it
//! refuses the fourth quick connection with the same words as a ban. `TS_TEST_KEY` is an unused key for the
//! group of its admins:
//! `TS_TEST_ADDR=127.0.0.1:9987 TS_TEST_KEY=… DUSKHOPE_TS_IDENTITY=/tmp/id.json cargo test -p duskhope-client-core lifts_bans -- --ignored`

use super::*;

fn wait_for<T>(what: &str, c: &Client, mut pick: impl FnMut(Event) -> Option<T>) -> T {
    let end = Instant::now() + Duration::from_secs(15);
    loop {
        for e in c.poll_events() {
            println!("{:.500}", format!("{e:?}"));
            if let Some(v) = pick(e) {
                return v;
            }
        }
        assert!(Instant::now() < end, "timed out: {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn bans(c: &Client) -> Result<Vec<ServerBan>, String> {
    wait_for("bans", c, |e| if let Event::Bans(r) = e { Some(r) } else { None })
}

fn lifted(c: &Client) -> Result<(), String> {
    wait_for("lifted", c, |e| if let Event::BanLifted(r) = e { Some(r) } else { None })
}

#[test]
#[ignore = "needs a TeamSpeak server"]
fn lifts_bans() {
    let addr = std::env::var("TS_TEST_ADDR").expect("TS_TEST_ADDR");
    let identity = ts::identity_path();
    let connect = |name: &str| {
        std::env::set_var("DUSKHOPE_TS_IDENTITY", identity.with_extension(name));
        Client::connect_teamspeak(&addr, name, "", || {})
    };
    let (ali, sara, guest) = (connect("ali").unwrap(), connect("sara").unwrap(), connect("guest").unwrap());
    ali.use_privilege_key(std::env::var("TS_TEST_KEY").expect("TS_TEST_KEY"));
    wait_for("key", &ali, |e| if let Event::PrivilegeKey(r) = e { Some(r) } else { None }).unwrap();
    let end = Instant::now() + Duration::from_secs(10);
    while !ali.rights().bans {
        assert!(Instant::now() < end, "{:?}", ali.rights());
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(!guest.rights().bans);
    guest.manage(Manage::People);
    assert_eq!(bans(&guest), Err("you are not allowed to do that".into()));
    ali.manage(Manage::People);
    assert_eq!(bans(&ali), Ok(vec![]));

    let s = sara.welcome.user;
    let reason = "بس | است \\ /";
    ali.manage(Manage::Ban { user: s, reason: reason.into(), minutes: Some(60) });
    wait_for("removed", &sara, |e| matches!(e, Event::Removed { banned: true, .. }).then_some(()));
    drop(sara);
    ali.manage(Manage::People);
    let list = bans(&ali).unwrap();
    println!("{list:#?}");
    assert_eq!(list.len(), 1, "one ban, however many entries it has");
    let ban = &list[0];
    assert_eq!((ban.name.as_str(), ban.by.as_str(), ban.reason.as_str(), ban.ours), ("sara", "ali", reason, true));
    assert!(ban.ids.len() > 1 && ban.whom.len() == ban.ids.len(), "address and identity");
    assert_eq!(ban.until_ms, Some(ban.since_ms + 3_600_000));
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as u64;
    assert!(now.abs_diff(ban.since_ms) < 60_000);
    println!("banned: {}", connect("sara").err().expect("a ban keeps out"));

    guest.manage(Manage::LiftBan(ban.ids.clone()));
    assert_eq!(lifted(&guest), Err("you are not allowed to do that".into()));
    // Without the address, which all of us have here, it is about her alone and nobody else with this app.
    let address = ban.whom.iter().position(|w| w.starts_with(|c: char| c.is_ascii_digit()) && w.contains('.')).expect("an address");
    ali.manage(Manage::LiftBan(vec![ban.ids[address]]));
    assert_eq!(lifted(&ali), Ok(()));
    assert_eq!(bans(&ali).unwrap().len(), 1);
    println!("still banned: {}", connect("sara").err().expect("the identity is still banned"));
    drop(connect("omid").expect("somebody else can come in"));

    ali.manage(Manage::LiftBan(ban.ids.clone()));
    assert_eq!(lifted(&ali), Ok(()));
    assert_eq!(bans(&ali), Ok(vec![]), "the new list comes by itself");
    let sara = connect("sara").expect("she can come back");
    // Somebody else may have been faster.
    ali.manage(Manage::LiftBan(ban.ids.clone()));
    assert_eq!(lifted(&ali), Ok(()));
    drop(sara);
}
