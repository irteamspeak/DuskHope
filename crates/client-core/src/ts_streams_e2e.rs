//! Sharing on TeamSpeak 6, straight from one to the other. The first test only pretends to have a server; the
//! second needs one:
//! `TS_TEST_ADDR=127.0.0.1:9987 cargo test -p duskhope-client-core on_teamspeak_6 -- --ignored --nocapture`

use std::{
    sync::{atomic::Ordering, Arc},
    time::{Duration, Instant},
};

use duskhope_protocol::video::VideoKind;

use crate::{
    mixer::Mixer,
    new_shared,
    ts::TsCmd,
    ts_streams::{Hub, KBPS},
    video::{pretend, Way},
    Client, Event, Frame, Share, ShareInfo, ShareStatus, Source, SourceKind, Watch, WatchStatus,
};

#[track_caller]
fn until(what: &str, mut ok: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(25);
    while !ok() {
        assert!(Instant::now() < end, "{what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[track_caller]
fn frame(w: &Watch) -> Frame {
    let mut found = None;
    let at = std::panic::Location::caller().line();
    until(&format!("a picture, line {at}"), || {
        assert!(!matches!(w.status(), WatchStatus::Over(_)), "line {at}: {:?}", w.status());
        found = w.take();
        found.is_some()
    });
    found.unwrap()
}

#[track_caller]
fn viewers(s: &Share, n: u32) {
    let at = std::panic::Location::caller().line();
    until(&format!("{n} viewers, line {at}: {:?}", s.status()), || s.status() == ShareStatus::On { viewers: n });
}

#[test]
fn pictures_go_straight_to_whoever_watches() {
    let (out, mut asked) = tokio::sync::mpsc::unbounded_channel();
    let hub = Arc::new(Hub::new(out));
    hub.pretend("notifycliententerview clid=6 client_is_streaming=0", 6, 1);
    let shared = new_shared();
    shared.channel.store(1, Ordering::Relaxed);
    shared.video_kbps.store(KBPS, Ordering::Relaxed);
    let server = hub.clone();
    std::thread::spawn(move || {
        while let Some(cmd) = asked.blocking_recv() {
            let (name, answer) = match cmd {
                TsCmd::Stream(name, _, answer) => (name, answer),
                TsCmd::StreamGone(id) => {
                    server.stopped(&id);
                    continue;
                }
                _ => continue,
            };
            if let Some(a) = answer {
                let _ = a.send(Ok(()));
            }
            if name == "setupstream" {
                server.pretend("notifystreamstarted clid=6 id=x type=3 return_code=1", 6, 1);
            }
        }
    });
    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
    let share = Share::new(&rt, Way::Direct(hub.clone()), shared, pretend::source(true), true, || {});
    viewers(&share, 0);
    let watch = Watch::new(&rt, Way::Direct(hub.clone()), Arc::new(parking_lot::Mutex::new(Mixer::default())), 1, || {});
    let asked = Instant::now();
    let first = frame(&watch);
    println!("first picture after {:?}", asked.elapsed());
    assert_eq!((first.width, first.height), (960, 540));
    viewers(&share, 1);
    let (mut others, asked) = (0, Instant::now());
    while others < 10 {
        others += u32::from(frame(&watch).rgba != first.rgba);
    }
    println!("{others} more in {:?} at {} kbit/s", asked.elapsed(), share.kbps());
    until("the sound", || watch.has_sound());
    drop(watch);
    viewers(&share, 0);

    // Over a bad network it takes longer, but goes on.
    crate::video::LOSS.store(5, Ordering::Relaxed);
    let watch = Watch::new(&rt, Way::Direct(hub.clone()), Arc::new(parking_lot::Mutex::new(Mixer::default())), 1, || {});
    let (mut seen, asked) = (0, Instant::now());
    while seen < 20 {
        frame(&watch);
        seen += 1;
    }
    println!("with 5% lost: {seen} in {:?} at {} kbit/s", asked.elapsed(), share.kbps());
    crate::video::LOSS.store(0, Ordering::Relaxed);
    drop(watch);
    viewers(&share, 0);
    drop(share);
    until("nothing is shared", || hub.watch(1).is_none());
}

fn enter(name: &str) -> Client {
    let dir = std::env::temp_dir().join("duskhope-streams");
    std::fs::create_dir_all(&dir).unwrap();
    std::env::set_var("DUSKHOPE_TS_IDENTITY", dir.join(format!("{name}.json")));
    Client::connect_teamspeak(&std::env::var("TS_TEST_ADDR").expect("TS_TEST_ADDR"), name, "", || {}).expect("connect")
}

#[track_caller]
fn next<T>(what: &str, c: &Client, mut pick: impl FnMut(&Event) -> Option<T>) -> T {
    let mut found = None;
    until(what, || {
        for e in c.poll_events() {
            if matches!(e, Event::ServerError(_) | Event::Disconnected(_)) {
                println!("{e:?}");
            }
            found = found.take().or_else(|| pick(&e));
        }
        found.is_some()
    });
    found.unwrap()
}

fn started(c: &Client, who: &Client) -> ShareInfo {
    next("a share", c, |e| if let Event::ShareStarted(i) = e { (i.user == who.welcome.user).then(|| i.clone()) } else { None })
}

#[test]
#[ignore = "needs a TeamSpeak 6 server"]
fn on_teamspeak_6() {
    let (ali, sara) = (enter("stream-ali"), enter("stream-sara"));
    until("sharing is possible", || ali.supports_video() && sara.supports_video());
    let share = ali.share(pretend::source(true), false, || {}).unwrap();
    let info = started(&sara, &ali);
    assert_eq!(info.kind, VideoKind::Screen);
    viewers(&share, 0);
    std::thread::sleep(Duration::from_millis(400));
    assert_eq!(share.kbps(), 0, "nothing is sent while nobody watches");
    let asked = Instant::now();
    let watch = sara.watch(info.id, || {}).unwrap();
    let first = frame(&watch);
    println!("first picture after {:?}", asked.elapsed());
    viewers(&share, 1);
    let (mut others, asked) = (0, Instant::now());
    while others < 40 {
        others += u32::from(frame(&watch).rgba != first.rgba);
    }
    println!("{others} more in {:?} at {} kbit/s", asked.elapsed(), share.kbps());

    // Nobody looks: it stops, and goes on when somebody does.
    viewers(&share, 0);
    frame(&watch);
    viewers(&share, 1);
    frame(&watch);

    // Somebody who comes later finds out by themselves.
    let omid = enter("stream-omid");
    let late = omid.watch(started(&omid, &ali).id, || {}).unwrap();
    frame(&late);
    viewers(&share, 2);

    // The camera too, and we can see it ourselves.
    let camera = ali.share(Source { kind: SourceKind::Camera, ..pretend::source(true) }, false, || {}).unwrap();
    let own = std::iter::repeat_with(|| started(&ali, &ali)).find(|i| i.kind == VideoKind::Camera).unwrap();
    let ours = ali.watch(own.id, || {}).unwrap();
    frame(&ours);
    drop((ours, camera));
    next("the camera is off", &ali, |e| matches!(e, Event::ShareEnded(id) if *id == own.id).then_some(()));

    // Whoever watches leaves, and then it ends.
    drop(late);
    drop(omid);
    viewers(&share, 1);
    drop(share);
    next("it ended", &sara, |e| matches!(e, Event::ShareEnded(id) if *id == info.id).then_some(()));
    until("nothing to see", || watch.status() != WatchStatus::On);
}

/// Between two computers: `TS_TEST_ROLE=share` on one, `watch` on the other.
#[test]
#[ignore = "needs a TeamSpeak 6 server and a second computer"]
fn from_one_computer_to_another() {
    let role = std::env::var("TS_TEST_ROLE").expect("TS_TEST_ROLE");
    let me = enter(&format!("stream-{role}"));
    until("sharing is possible", || me.supports_video());
    if role == "share" {
        let share = me.share(pretend::source(true), false, || {}).unwrap();
        let end = Instant::now() + Duration::from_secs(60);
        let mut had_one = false;
        while Instant::now() < end {
            let watched = matches!(share.status(), ShareStatus::On { viewers: 1.. });
            if had_one && !watched {
                return;
            }
            had_one |= watched;
            std::thread::sleep(Duration::from_millis(100));
        }
        panic!("nobody watched: {:?}", share.status());
    }
    let info = next("a share", &me, |e| if let Event::ShareStarted(i) = e { Some(i.clone()) } else { None });
    let asked = Instant::now();
    let watch = me.watch(info.id, || {}).unwrap();
    let first = frame(&watch);
    println!("first picture after {:?}", asked.elapsed());
    let (mut others, asked) = (0, Instant::now());
    while others < 40 {
        others += u32::from(frame(&watch).rgba != first.rgba);
    }
    println!("{others} more in {:?}", asked.elapsed());
}
