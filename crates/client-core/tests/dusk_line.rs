//! Real server, real clients, and a network between them that fails: the call goes on.
//! Needs the server binary (`cargo build -p duskhope-server` first).
use std::{
    io::{Read, Write},
    net::{Shutdown, TcpListener, TcpStream, UdpSocket},
    path::{Path, PathBuf},
    process::{Child, Command},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use duskhope_client_core::{Access, ChannelWish, Client, Clip, Event, Manage, Role};

struct Guard(Child);
impl Drop for Guard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn server(port: u16, dir: &Path) -> Guard {
    let bin = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/debug/duskhope-server");
    let at = format!("127.0.0.1:{port}");
    let files = dir.join("f");
    let args = ["--open", "--bind", &at, "--files-dir", files.to_str().unwrap(), "--tls-dir", dir.to_str().unwrap()];
    let g = Guard(Command::new(bin).args(args).spawn().expect("server binary (run `cargo build -p duskhope-server` first)"));
    let started = Instant::now();
    while TcpStream::connect(&at).is_err() {
        assert!(started.elapsed() < Duration::from_secs(20), "server did not start");
        std::thread::sleep(Duration::from_millis(20));
    }
    g
}

/// Stands between a client and the server.
#[derive(Clone, Default)]
struct Network(Arc<Mutex<Vec<Wire>>>);

struct Wire {
    client: TcpStream,
    works: Arc<Mutex<bool>>,
}

impl Network {
    fn new(port: u16, to: u16) -> Self {
        let net = Self::default();
        let tcp = TcpListener::bind(("127.0.0.1", port)).unwrap();
        let wires = net.0.clone();
        std::thread::spawn(move || {
            for client in tcp.incoming().flatten() {
                let Ok(server) = TcpStream::connect(("127.0.0.1", to)) else { continue };
                let works = Arc::new(Mutex::new(true));
                for (mut from, mut to) in [(client.try_clone().unwrap(), server.try_clone().unwrap()), (server, client.try_clone().unwrap())] {
                    let works = works.clone();
                    std::thread::spawn(move || {
                        let mut buf = [0; 4096];
                        while let Ok(n @ 1..) = from.read(&mut buf) {
                            if *works.lock().unwrap() && to.write_all(&buf[..n]).is_err() {
                                break;
                            }
                        }
                        // Whoever is behind a broken network does not learn that it is over.
                        if *works.lock().unwrap() {
                            let _ = to.shutdown(Shutdown::Both);
                        } else {
                            std::thread::sleep(Duration::from_secs(60));
                        }
                    });
                }
                wires.lock().unwrap().push(Wire { client, works });
            }
        });
        // Voice, for one client at a time.
        let (inside, outside) = (UdpSocket::bind(("127.0.0.1", port)).unwrap(), Arc::new(UdpSocket::bind("127.0.0.1:0").unwrap()));
        outside.connect(("127.0.0.1", to)).unwrap();
        std::thread::spawn(move || {
            let last = Arc::new(Mutex::new(None));
            let (back, to_client, l) = (outside.clone(), inside.try_clone().unwrap(), last.clone());
            std::thread::spawn(move || loop {
                let mut buf = [0; 1500];
                if let (Ok(n), Some(at)) = (back.recv(&mut buf), *l.lock().unwrap()) {
                    let _ = to_client.send_to(&buf[..n], at);
                }
            });
            loop {
                let mut buf = [0; 1500];
                if let Ok((n, at)) = inside.recv_from(&mut buf) {
                    *last.lock().unwrap() = Some(at);
                    let _ = outside.send(&buf[..n]);
                }
            }
        });
        net
    }

    /// Nothing gets through any more. With `noticed`, the client's system says so.
    fn fail(&self, noticed: bool) {
        for w in self.0.lock().unwrap().drain(..) {
            *w.works.lock().unwrap() = false;
            if noticed {
                let _ = w.client.shutdown(Shutdown::Both);
            }
        }
    }
}

fn next<T>(what: &str, c: &Client, mut pick: impl FnMut(Event) -> Option<T>) -> T {
    let end = Instant::now() + Duration::from_secs(20);
    loop {
        // One at a time: the rest is for the next call.
        if let Some(v) = c.poll_events().find_map(&mut pick) {
            return v;
        }
        assert!(Instant::now() < end, "timed out: {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn until(what: &str, mut ok: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(20);
    while !ok() {
        assert!(Instant::now() < end, "timed out: {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Back, as whom, and in which channel.
fn back(c: &Client) -> (u32, u32) {
    next("reconnect", c, |e| matches!(e, Event::Reconnected).then_some(()));
    next("snapshot", c, |e| match e {
        Event::Snapshot { me, users, .. } => Some((me, users.iter().find(|u| u.id == me).unwrap().channel)),
        _ => None,
    })
}

#[test]
fn calls_survive_a_broken_connection() {
    let dir = std::env::temp_dir().join(format!("duskhope-line-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::env::set_var("DUSKHOPE_KNOWN_HOSTS", dir.join("known"));
    let running = server(47_896, &dir);
    let network = Network::new(47_897, 47_896);

    let bob = Client::connect("127.0.0.1:47896", "bob", "", None, || {}).unwrap();
    let ali = Client::connect("127.0.0.1:47897", "ali", "", None, || {}).unwrap();
    let me = ali.welcome.user;
    until("level", || ali.supports_accounts());
    ali.set_secret("correct horse".into());
    next("account", &ali, |e| if let Event::SecretSet(r) = e { Some(r) } else { None }).unwrap();
    for c in [&ali, &bob] {
        c.set_muted(true);
        c.join_channel(2, None);
        next("move", c, |e| matches!(e, Event::UserMoved { channel: 2, .. }).then_some(()));
    }
    until("voice", || ali.voice_connected() && bob.voice_connected());

    let samples: Vec<u8> = (0..48_000i32 * 40).flat_map(|i| (((i % 100) * 200 - 10_000) as i16).to_le_bytes()).collect();
    let mut wav = b"RIFF".to_vec();
    wav.extend((36 + samples.len() as u32).to_le_bytes());
    wav.extend(b"WAVEfmt \x10\0\0\0\x01\0\x01\0\x80\xbb\0\0\0\x77\x01\0\x02\0\x10\0data");
    wav.extend((samples.len() as u32).to_le_bytes());
    wav.extend(samples);
    std::fs::write(dir.join("tone.wav"), wav).unwrap();
    ali.sounds().play(1, &Clip::load(&dir.join("tone.wav")).unwrap(), 1.0, false);
    until("bob hears ali", || bob.speaking().contains(&me));

    for noticed in [true, false] {
        let _ = bob.poll_events().count();
        network.fail(noticed);
        assert_eq!(back(&ali), (me, 2), "as the same person, where we were");
        until("voice is back", || ali.voice_connected());
        until("bob hears ali again", || bob.speaking().contains(&me));
        ali.send_chat("still here".into());
        next("chat", &bob, |e| match e {
            Event::Chat { from, .. } => {
                assert_eq!(from, me);
                Some(())
            }
            Event::UserLeft(u) | Event::UserMoved { user: u, .. } if u == me => panic!("bob saw ali leave"),
            _ => None,
        });
    }

    // A server that was restarted knows nobody. We go back to our channel.
    drop(running);
    let _running = server(47_896, &dir);
    let (me, _) = back(&ali);
    next("our channel", &ali, |e| matches!(e, Event::UserMoved { user, channel: 2 } if user == me).then_some(()));
    back(&bob);

    // Ali becomes an admin, makes a channel and kicks Bob, who stays out.
    assert_eq!(ali.rights(), Default::default());
    ali.use_privilege_key(std::fs::read_to_string(dir.join("admin-key")).unwrap());
    next("key", &ali, |e| if let Event::PrivilegeKey(r) = e { Some(r) } else { None }).unwrap();
    until("admin", || ali.rights().roles);
    ali.manage(Manage::AddChannel(ChannelWish { name: "Staff".into(), access: Access::Members, ..Default::default() }));
    let staff = next("channel", &bob, |e| if let Event::Channels(c) = e { c.into_iter().find(|c| c.name == "Staff") } else { None });
    assert!(staff.locked && !staff.open);
    ali.manage(Manage::People);
    let people = next("people", &ali, |e| if let Event::People { accounts, .. } = e { Some(accounts) } else { None });
    assert_eq!((people.len(), people[0].role), (1, Role::Admin));
    let bob_id = next("bob", &ali, {
        ali.manage(Manage::Move { user: 1, channel: 1 });
        ali.manage(Manage::Move { user: 2, channel: 1 });
        |e| if let Event::UserMoved { user, channel: 1 } = e { Some(user) } else { None }
    });
    ali.manage(Manage::Kick { user: bob_id, reason: "bye".into() });
    let removed = next("kick", &bob, |e| if let Event::Removed { by, reason, banned } = e { Some((by, reason, banned)) } else { None });
    assert_eq!(removed, ("ali".into(), "bye".into(), false));
    std::thread::sleep(Duration::from_secs(1));
    assert_eq!(bob.poll_events().count(), 0, "bob comes back by himself");
    let _ = std::fs::remove_dir_all(&dir);
}
