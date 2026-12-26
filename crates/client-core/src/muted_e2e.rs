//! Others see on a real TeamSpeak server who is muted, and still hear the soundboard of those.
//! `TS_TEST_ADDR=127.0.0.1:9987 DUSKHOPE_TS_IDENTITY=/tmp/id.json cargo test -p duskhope-client-core muted_on -- --ignored`

use super::*;

fn until(what: &str, mut ok: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(40);
    while !ok() {
        assert!(Instant::now() < end, "timed out: {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
#[ignore = "needs a TeamSpeak server"]
fn muted_on_teamspeak() {
    let addr = std::env::var("TS_TEST_ADDR").expect("TS_TEST_ADDR");
    let identity = ts::identity_path();
    let connect = |name: &str| {
        std::env::set_var("DUSKHOPE_TS_IDENTITY", identity.with_extension(name));
        Client::connect_teamspeak(&addr, name, "", || {}).expect("connect")
    };
    let (ali, sara) = (connect("ali"), connect("sara"));
    let s = sara.welcome.user;
    let seen = |by: &Client, who: u32, microphone: bool, speakers: bool| {
        let is = |users: &[UserInfo]| users.iter().any(|u| u.id == who && u.muted == Muted { microphone, speakers });
        until(&format!("{who} seen as {microphone} {speakers}"), || by.poll_events().any(|e| matches!(e, Event::Snapshot { users, .. } if is(&users))));
    };
    seen(&ali, s, false, false);
    let file = identity.with_extension("wav");
    std::fs::write(&file, soundboard_e2e::tone(3)).unwrap();
    let clip = Clip::load(&file).unwrap();
    for (microphone, speakers) in [(false, false), (true, false), (false, true), (true, true)] {
        sara.set_muted(microphone);
        sara.set_deafened(speakers);
        if microphone || speakers {
            seen(&ali, s, microphone, speakers);
        }
        // The server drops what comes from a muted microphone.
        sara.sounds().play(1, &clip, 1.0, false);
        until(&format!("the sound with {microphone} {speakers}"), || ali.speaking().contains(&s));
        sara.sounds().stop(1);
        if microphone {
            seen(&ali, s, false, speakers);
            seen(&ali, s, microphone, speakers);
        }
        until("quiet", || !ali.speaking().contains(&s));
    }
    sara.set_muted(false);
    sara.set_deafened(false);
    seen(&ali, s, false, false);
}
