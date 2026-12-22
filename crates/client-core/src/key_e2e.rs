//! Privilege keys against a real TeamSpeak server. Needs a fresh one and its unused admin key:
//! `TS_TEST_ADDR=127.0.0.1:9987 TS_TEST_KEY=... DUSKHOPE_TS_IDENTITY=/tmp/id.json cargo test -p duskhope-client-core privilege_key -- --ignored`

use super::*;

fn connect() -> Client {
    let addr = std::env::var("TS_TEST_ADDR").expect("TS_TEST_ADDR");
    Client::connect_teamspeak(&addr, "key test", "", || {}).expect("connect")
}

fn wait_for<T>(what: &str, mut f: impl FnMut() -> Option<T>) -> T {
    let end = Instant::now() + Duration::from_secs(15);
    loop {
        if let Some(v) = f() {
            return v;
        }
        assert!(Instant::now() < end, "timed out: {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn redeem(c: &Client, key: &str) -> Result<(), String> {
    c.use_privilege_key(key.into());
    wait_for("answer", || c.poll_events().find_map(|e| if let Event::PrivilegeKey(r) = e { Some(r) } else { None }))
}

#[test]
#[ignore = "needs a TeamSpeak server"]
fn privilege_key() {
    let key = std::env::var("TS_TEST_KEY").expect("TS_TEST_KEY");
    let admin = |c: &Client| c.server_groups().iter().any(|g| g.contains("Admin"));

    let c = connect();
    wait_for("groups", || (!c.server_groups().is_empty()).then_some(()));
    assert!(!admin(&c), "already admin: {:?}", c.server_groups());
    let wrong = redeem(&c, "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA").unwrap_err();
    println!("wrong key: {wrong}");
    assert!(wrong.contains("wrong or has already been used"));
    redeem(&c, &key).expect("valid key");
    wait_for("group", || admin(&c).then_some(()));
    println!("groups after the key: {:?}", c.server_groups());
    let used = redeem(&c, &key).unwrap_err();
    println!("used key: {used}");
    assert!(used.contains("wrong or has already been used"));
    drop(c);

    assert!(saved_identity().is_some());
    let c = connect();
    wait_for("group after reconnect", || admin(&c).then_some(()));
    println!("groups after reconnecting: {:?}", c.server_groups());
}
