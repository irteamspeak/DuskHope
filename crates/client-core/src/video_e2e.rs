//! Real server, real clients: somebody shares, others watch. Needs the server binary
//! (`cargo build -p duskhope-server` first).
use std::time::{Duration, Instant};

use duskhope_protocol::video::VideoKind;

use crate::{video::pretend, Client, Event, Frame, ShareInfo, ShareStatus, SourceKind, Watch, WatchStatus};

#[path = "../tests/net/mod.rs"]
mod net;

fn enter(port: u16, name: &str) -> Client {
    Client::connect(&format!("127.0.0.1:{port}"), name, "", None, || {}).unwrap()
}

fn next<T>(what: &str, c: &Client, mut pick: impl FnMut(Event) -> Option<T>) -> T {
    let end = Instant::now() + Duration::from_secs(20);
    loop {
        if let Some(found) = c.poll_events().find_map(&mut pick) {
            return found;
        }
        assert!(Instant::now() < end, "{what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn started(c: &Client) -> ShareInfo {
    next("a share", c, |e| if let Event::ShareStarted(i) = e { Some(i) } else { None })
}

#[track_caller]
fn until(what: &str, mut ok: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(20);
    while !ok() {
        assert!(Instant::now() < end, "{what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[track_caller]
fn frame(w: &Watch) -> Frame {
    let mut found = None;
    let at = std::panic::Location::caller().line();
    until(&format!("a picture, line {at}: {:?}", w.status()), || {
        found = w.take();
        found.is_some()
    });
    found.unwrap()
}

fn viewers(s: &crate::Share, n: u32) {
    until("so many viewers", || s.status() == ShareStatus::On { viewers: n });
}

#[test]
fn others_see_what_somebody_shares() {
    let dir = std::env::temp_dir().join(format!("duskhope-video-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::env::set_var("DUSKHOPE_KNOWN_HOSTS", dir.join("known"));
    let _server = net::server(27_941, &dir);
    // Sara's network will fail, and later Ali's.
    let (sara_net, ali_net) = (net::Network::new(27_942, 27_941), net::Network::new(27_943, 27_941));
    let (ali, sara, omid) = (enter(27_943, "ali"), enter(27_942, "sara"), enter(27_941, "omid"));
    until("sharing is possible", || ali.supports_video());

    let share = ali.share(pretend::source(true), true, || {}).unwrap();
    let info = started(&sara);
    assert_eq!(info.user, ali.welcome.user);
    viewers(&share, 0);
    std::thread::sleep(Duration::from_millis(400));
    assert_eq!(share.kbps(), 0, "nothing is sent while nobody watches");

    let watch = sara.watch(info.id, || {}).unwrap();
    let asked = Instant::now();
    let first = frame(&watch);
    println!("first picture after {:?}", asked.elapsed());
    assert_eq!((first.width, first.height), (960, 540));
    viewers(&share, 1);
    // How many per second depends on the computer: a busy one sends fewer.
    let (mut others, asked) = (0, Instant::now());
    while others < 10 {
        others += u32::from(frame(&watch).rgba != first.rgba);
    }
    println!("{others} more in {:?}", asked.elapsed());
    // With the sound of the computer, on the sides where it was.
    until("the sound", || watch.has_sound());
    let mut sides = [0f32; 2];
    until("the sound is played", || {
        let mut out = [0f32; 2 * duskhope_protocol::FRAME_SAMPLES];
        sara.mixer.lock().mix_frame(&mut out);
        sides = [0, 1].map(|side| out.iter().skip(side).step_by(2).fold(0f32, |m, s| m.max(s.abs())));
        sides[0] > 0.2
    });
    assert!(sides[1] > 0.05 && sides[1] < 0.15, "{sides:?}");
    assert_eq!(share.silent(), None);

    // Somebody who comes later does not wait long, and the first goes on.
    let late = omid.watch(started(&omid).id, || {}).unwrap();
    let asked = Instant::now();
    frame(&late);
    assert!(asked.elapsed() < Duration::from_secs(3), "{:?}", asked.elapsed());
    viewers(&share, 2);
    frame(&watch);
    drop(late);
    viewers(&share, 1);

    // Nobody looks at it: nothing is sent, until somebody does.
    viewers(&share, 0);
    frame(&watch);
    viewers(&share, 1);
    until("it goes on", || watch.status() == WatchStatus::On);
    watch.take();
    frame(&watch);

    // The viewer's connection is lost: it goes on by itself.
    sara_net.fail(true);
    until("lost", || watch.status() == WatchStatus::Waiting);
    watch.take();
    frame(&watch);
    assert_eq!(watch.status(), WatchStatus::On);

    // The connection of whoever shares: it is shared again, as something new.
    ali_net.fail(true);
    let again = started(&omid);
    assert!(again.user == info.user && again.id != info.id);
    until("it ended", || matches!(watch.status(), WatchStatus::Over(_)));
    let watch = sara.watch(again.id, || {}).unwrap();
    frame(&watch);
    viewers(&share, 1);

    // Leaving the channel ends it.
    ali.join_channel(1, None);
    until("over", || share.status() == ShareStatus::Over(None));
    next("told", &omid, |e| matches!(e, Event::ShareEnded(id) if id == again.id).then_some(()));
    until("nothing to see", || matches!(watch.status(), WatchStatus::Over(_)));
    // And so does letting go of it.
    let share = ali.share(pretend::source(false), false, || {}).unwrap();
    viewers(&share, 0);
    sara.join_channel(1, None);
    let info = std::iter::repeat_with(|| started(&sara)).find(|i| i.channel == 1).unwrap();
    let watch = sara.watch(info.id, || {}).unwrap();
    frame(&watch);
    drop(share);
    next("told", &sara, |e| matches!(e, Event::ShareEnded(id) if id == info.id).then_some(()));
    // A window that is closed ends it, and whoever shared it is told why.
    let share = ali.share(crate::Source { id: pretend::CLOSES, ..pretend::source(false) }, false, || {}).unwrap();
    let watch = sara.watch(started(&sara).id, || {}).unwrap();
    frame(&watch);
    until("closed", || matches!(share.status(), ShareStatus::Over(Some(_))));
    until("nothing to see", || matches!(watch.status(), WatchStatus::Over(_)));
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(share.status(), ShareStatus::Over(Some("the window was closed".into())));

    // The screen and the camera at the same time, and whoever shares can see what the others see.
    let screen = ali.share(pretend::source(true), false, || {}).unwrap();
    assert_eq!(started(&sara).kind, VideoKind::Screen);
    let camera = ali.share(crate::Source { kind: SourceKind::Camera, ..pretend::source(true) }, false, || {}).unwrap();
    let info = started(&sara);
    assert_eq!((info.kind, camera.kind), (VideoKind::Camera, VideoKind::Camera));
    let own = std::iter::repeat_with(|| started(&ali)).find(|i| i.id == info.id).unwrap();
    let (theirs, ours) = (sara.watch(info.id, || {}).unwrap(), ali.watch(own.id, || {}).unwrap());
    frame(&theirs);
    frame(&ours);
    viewers(&camera, 2);
    viewers(&screen, 0);
    drop(camera);
    next("the camera is off", &sara, |e| matches!(e, Event::ShareEnded(id) if id == info.id).then_some(()));
    viewers(&screen, 0);

    let new = enter(27_941, "new");
    let facts = next("facts", &new, |e| if let Event::Facts(f) = e { Some(f) } else { None });
    assert_eq!(facts.version, env!("CARGO_PKG_VERSION"));
    assert!(facts.up.is_some_and(|(up, _)| up < Duration::from_secs(300)));
    let _ = std::fs::remove_dir_all(&dir);
}
