//! Losing and regaining a real TeamSpeak server, and commands it refuses. `TS_TEST_RESTART` is a
//! shell command that restarts the server:
//! `TS_TEST_ADDR=127.0.0.1:9987 TS_TEST_RESTART="docker restart ts" DUSKHOPE_TS_IDENTITY=/tmp/id.json cargo test -p duskhope-client-core reconnects -- --ignored`

use super::*;

fn wait_for<T>(what: &str, c: &Client, mut pick: impl FnMut(Event) -> Option<T>) -> T {
    let end = Instant::now() + Duration::from_secs(90);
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

fn chat(c: &Client, text: &str) -> UserId {
    c.send_chat(text.into());
    wait_for("our own message", c, |e| match e {
        Event::Chat { from, text: t, .. } if t == text => Some(from),
        _ => None,
    })
}

#[test]
#[ignore = "needs a TeamSpeak server"]
fn reconnects_as_ourselves() {
    let addr = std::env::var("TS_TEST_ADDR").expect("TS_TEST_ADDR");
    let restart = std::env::var("TS_TEST_RESTART").expect("TS_TEST_RESTART");
    // Takes the first id, so that ours is another one after the restart. The server allows one
    // connection per identity.
    let identity = ts::identity_path();
    let second = identity.with_extension("other.json");
    std::env::set_var("DUSKHOPE_TS_IDENTITY", &second);
    let other = Client::connect_teamspeak(&addr, "other", "", || {}).expect("connect");
    std::env::set_var("DUSKHOPE_TS_IDENTITY", &identity);
    let c = Client::connect_teamspeak(&addr, "reconnect test", "", || {}).expect("connect");
    let old = c.welcome.user;
    assert_eq!(chat(&c, "before"), old);

    c.join_channel(4_000_000, None);
    let e = wait_for("refused channel", &c, |e| if let Event::ServerError(e) = e { Some(e) } else { None });
    assert!(e.contains("could not switch channel"), "{e}");
    // One it refuses, and one it does not even answer.
    for len in [ts::MAX_CHAT_LEN + 1, 20_000] {
        c.send_chat("x".repeat(len));
        let e = wait_for("refused message", &c, |e| match e {
            Event::ServerError(e) => Some(e),
            Event::Chat { .. } => panic!("shown although the server refused it"),
            _ => None,
        });
        assert!(e.contains("message not sent"), "{e}");
    }
    drop(other);
    let _ = std::fs::remove_file(second);

    assert!(std::process::Command::new("sh").args(["-c", &restart]).status().unwrap().success());
    wait_for("reconnect", &c, |e| matches!(e, Event::Reconnected).then_some(()));
    let me = wait_for("snapshot", &c, |e| match e {
        Event::Snapshot { me, users, .. } => users.iter().any(|u| u.id == me && u.name.starts_with("reconnect test")).then_some(me),
        _ => None,
    });
    println!("id before {old}, after {me}");
    assert_ne!(me, old, "the restart was meant to change our id");
    assert_eq!(chat(&c, "after"), me);
}
