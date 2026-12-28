//! What a real TeamSpeak server tells about itself.
//! `TS_TEST_ADDR=127.0.0.1:9987 DUSKHOPE_TS_IDENTITY=/tmp/id.json cargo test -p duskhope-client-core facts_of -- --ignored --nocapture`

use super::*;

#[test]
#[ignore = "needs a TeamSpeak server"]
fn facts_of_teamspeak() {
    let addr = std::env::var("TS_TEST_ADDR").expect("TS_TEST_ADDR");
    let c = Client::connect_teamspeak(&addr, "facts", "", || {}).expect("connect");
    c.ask_facts();
    let end = Instant::now() + Duration::from_secs(20);
    let (mut heard, mut name) = (Vec::new(), None);
    while heard.len() < 2 {
        assert!(Instant::now() < end, "{heard:?}");
        for e in c.poll_events() {
            match e {
                Event::Facts(f) => heard.push(f),
                Event::ServerName(n) => name = Some(n),
                _ => {}
            }
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    println!("{name:?} {:#?}", heard[1]);
    assert!(name.is_some_and(|n| !n.is_empty()));
    assert!(heard[0].up.is_none(), "at once, with what is known already");
    assert!(heard[1].up.is_some_and(|(up, _)| up > Duration::ZERO) && heard[1].room > Some(0));
    assert!(!heard[1].version.is_empty() && !heard[1].version.contains('['));
}
