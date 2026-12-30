//! End-to-end: real server process, two raw clients, chat + voice relay + replay protection.
//!
//! Every test has a port of its own. They are below 32768, where Linux starts to give ports to outgoing connections:
//! one of those could otherwise be in the way of a server.

use std::{
    io::{Read, Write},
    net::{TcpStream, UdpSocket},
    sync::Arc,
    process::{Child, Command},
    time::{Duration, Instant},
};

use duskhope_protocol::{
    decode_body, encode_frame,
    music::{Ask, ListInfo, Music, Phase, Shelf, Source, Wanted},
    video::{picture_head, ShareInfo, VideoKind, VideoNote, VideoReq, VideoResp},
    voice::{Answer, Ears, Frames, FromServer, Probe, VoiceCipher, Wish}, Access, Change, ClientMsg, FileReq, FileResp, Hello, Login, Look, Muted, Quality, Reaction, Role, ServerMsg,
    Setup, UserInfo,
};

struct Guard(Child);
impl Drop for Guard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        // Until it is gone, it may still take a connection meant for the next one.
        let _ = self.0.wait();
    }
}

/// Waits until the server accepts connections, however busy the machine is.
fn wait_for(port: u16) {
    let started = std::time::Instant::now();
    while TcpStream::connect(("127.0.0.1", port)).is_err() {
        assert!(started.elapsed() < Duration::from_secs(20), "server did not start");
        std::thread::sleep(Duration::from_millis(20));
    }
}

type Tls = rustls::StreamOwned<rustls::ClientConnection, TcpStream>;

#[derive(Debug)]
struct AcceptAny(Arc<rustls::crypto::CryptoProvider>);
impl rustls::client::danger::ServerCertVerifier for AcceptAny {
    fn verify_server_cert(&self, _: &rustls::pki_types::CertificateDer<'_>, _: &[rustls::pki_types::CertificateDer<'_>], _: &rustls::pki_types::ServerName<'_>, _: &[u8], _: rustls::pki_types::UnixTime) -> Result<rustls::client::danger::ServerCertVerified, rustls::Error> {
        Ok(rustls::client::danger::ServerCertVerified::assertion())
    }
    fn verify_tls12_signature(&self, m: &[u8], c: &rustls::pki_types::CertificateDer<'_>, d: &rustls::DigitallySignedStruct) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(m, c, d, &self.0.signature_verification_algorithms)
    }
    fn verify_tls13_signature(&self, m: &[u8], c: &rustls::pki_types::CertificateDer<'_>, d: &rustls::DigitallySignedStruct) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(m, c, d, &self.0.signature_verification_algorithms)
    }
    fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
        self.0.signature_verification_algorithms.supported_schemes()
    }
}

fn tls_connect(port: u16) -> Tls {
    // Ring keeps the build free of aws-lc; moving to it is what post-quantum TLS needs.
    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let cfg = rustls::ClientConfig::builder_with_provider(provider.clone())
        .with_safe_default_protocol_versions()
        .unwrap()
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(AcceptAny(provider)))
        .with_no_client_auth();
    let tcp = TcpStream::connect(("127.0.0.1", port)).unwrap();
    tcp.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
    let conn = rustls::ClientConnection::new(Arc::new(cfg), "localhost".try_into().unwrap()).unwrap();
    rustls::StreamOwned::new(conn, tcp)
}

fn read_msg(s: &mut Tls) -> ServerMsg {
    let mut len = [0u8; 4];
    s.read_exact(&mut len).unwrap();
    let mut buf = vec![0u8; u32::from_le_bytes(len) as usize];
    s.read_exact(&mut buf).unwrap();
    decode_body(&buf).unwrap()
}

/// Who said it, and the number and content of the frame.
fn hear(ears: &mut Ears, cipher: &VoiceCipher, pkt: &mut [u8]) -> Option<(u32, u64, Vec<u8>)> {
    match ears.open(cipher, pkt, std::time::Instant::now())? {
        FromServer::Voice { from, frames } => frames.iter().last().map(|(seq, opus)| (from, seq, opus.to_vec())),
        _ => None,
    }
}

struct Cl {
    tcp: Tls,
    udp: UdpSocket,
    id: u32,
    cipher: VoiceCipher,
    ears: Ears,
    /// Sends short voice packets.
    short: bool,
    token: [u8; 16],
}

fn login(port: u16, name: &str, short: bool) -> Cl {
    let mut tcp = tls_connect(port);
    tcp.write_all(&encode_frame(&Hello::Control { name: name.into(), password: String::new() }).unwrap()).unwrap();
    let ServerMsg::Welcome { user, voice_key, file_token: token, .. } = read_msg(&mut tcp) else { panic!("no welcome") };
    let udp = UdpSocket::bind("127.0.0.1:0").unwrap();
    udp.connect(("127.0.0.1", port)).unwrap();
    udp.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
    let cipher = VoiceCipher::new(&voice_key);
    // Register UDP address with a keep-alive and wait for the echo.
    let mut pkt = Vec::new();
    let mut ears = Ears::default();
    cipher.seal_c2s(user, 1, &[], short, &mut pkt);
    udp.send(&pkt).unwrap();
    let mut buf = [0u8; 1500];
    let n = udp.recv(&mut buf).unwrap();
    assert!(ears.open(&cipher, &mut buf[..n], std::time::Instant::now()).is_some());
    Cl { tcp, udp, id: user, cipher, ears, short, token }
}

#[test]
fn chat_and_voice() {
    let port = 27_878;
    let dir = std::env::temp_dir().join("duskhope-e2e-files");
    let _g = Guard(
        Command::new(env!("CARGO_BIN_EXE_duskhope-server"))
            .args(["--open", "--bind", &format!("127.0.0.1:{port}"), "--files-dir", dir.to_str().unwrap(), "--tls-dir", dir.join("tls").to_str().unwrap()])
            .spawn()
            .unwrap(),
    );
    wait_for(port);

    // An app from before short voice packets, and a newer one.
    let mut a = login(port, "alice", false);
    let mut b = login(port, "bob", true);

    // alice sees bob join
    assert!(matches!(read_msg(&mut a.tcp), ServerMsg::UserJoined(u) if u.name == "bob"));

    // Both in Lobby: voice from alice reaches bob, not alice.
    let mut pkt = Vec::new();
    a.cipher.seal_c2s(a.id, 10, b"frame-1", a.short, &mut pkt);
    a.udp.send(&pkt).unwrap();
    let mut buf = [0u8; 1500];
    let n = b.udp.recv(&mut buf).unwrap();
    assert_eq!(n, 7 + 14, "bob gets short packets");
    let (sender, fseq, opus) = hear(&mut b.ears, &b.cipher, &mut buf[..n]).unwrap();
    assert_eq!((sender, fseq % (1 << 16), &opus[..]), (a.id, 10, &b"frame-1"[..]));
    // And the other way, where they are long.
    b.cipher.seal_c2s(b.id, 10, b"frame-1", b.short, &mut pkt);
    b.udp.send(&pkt).unwrap();
    let n = a.udp.recv(&mut buf).unwrap();
    assert_eq!(n, 7 + 36, "alice only knows long ones");
    assert_eq!(hear(&mut a.ears, &a.cipher, &mut buf[..n]).unwrap(), (b.id, 10, b"frame-1".to_vec()));
    b.udp.send(&pkt).unwrap();
    a.cipher.seal_c2s(a.id, 10, b"frame-1", a.short, &mut pkt);
    a.udp.set_read_timeout(Some(Duration::from_millis(300))).unwrap();
    assert!(a.udp.recv(&mut buf).is_err(), "sender must not hear itself");

    // Replay of the same packet is dropped.
    a.udp.send(&pkt).unwrap();
    b.udp.set_read_timeout(Some(Duration::from_millis(300))).unwrap();
    assert!(b.udp.recv(&mut buf).is_err(), "replayed packet must be dropped");

    // Forged packet (wrong key) is dropped.
    let evil = VoiceCipher::new(&[9; 32]);
    for short in [false, true] {
        evil.seal_c2s(a.id, 99, b"evil", short, &mut pkt);
        a.udp.send(&pkt).unwrap();
    }
    assert!(b.udp.recv(&mut buf).is_err(), "forged packet must be dropped");

    // After bob moves to another channel, alice's voice no longer reaches him.
    b.tcp.write_all(&encode_frame(&ClientMsg::Join { channel: 2 }).unwrap()).unwrap();
    std::thread::sleep(Duration::from_millis(200));
    a.cipher.seal_c2s(a.id, 11, b"frame-2", a.short, &mut pkt);
    a.udp.send(&pkt).unwrap();
    assert!(b.udp.recv(&mut buf).is_err(), "other channel must not hear");

    // Chat is delivered per channel.
    a.tcp.write_all(&encode_frame(&ClientMsg::Chat { text: "hello".into() }).unwrap()).unwrap();
    loop {
        match read_msg(&mut a.tcp) {
            ServerMsg::Chat { text, .. } => {
                assert_eq!(text, "hello");
                break;
            }
            _ => continue,
        }
    }
}

/// Says `probe`, and waits for the answer.
fn ask(c: &mut Cl, count: u64, wish: Wish) -> Answer {
    let mut pkt = Vec::new();
    c.cipher.seal_probe(c.id, count, Probe { stamp: 77, wish, ballast: 100 }, &mut pkt);
    let len = pkt.len();
    c.udp.send(&pkt).unwrap();
    let mut buf = [0u8; 1500];
    let n = c.udp.recv(&mut buf).unwrap();
    assert!(n <= len + 1, "nobody gets more than they sent");
    let Some(FromServer::Answer(a)) = c.ears.open(&c.cipher, &mut buf[..n], std::time::Instant::now()) else { panic!("no answer") };
    assert_eq!(a.stamp, 77);
    a
}

/// All voice that comes in the next moment: the numbers of the frames in each packet, and whether it is the light version.
fn all_heard(c: &mut Cl) -> Vec<(bool, Vec<u64>)> {
    c.udp.set_read_timeout(Some(Duration::from_millis(200))).unwrap();
    let (mut buf, mut all) = ([0u8; 1500], Vec::new());
    while let Ok(n) = c.udp.recv(&mut buf) {
        if let Some(FromServer::Voice { frames, .. }) = c.ears.open(&c.cipher, &mut buf[..n], std::time::Instant::now()) {
            frames.iter().for_each(|(seq, opus)| assert_eq!(opus, [seq as u8; 9]));
            all.push((frames.light, frames.iter().map(|f| f.0 % (1 << 16)).collect()));
        }
    }
    c.udp.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
    all
}

#[test]
fn everybody_hears_the_version_that_fits_their_connection() {
    let port = 27_888;
    let dir = std::env::temp_dir().join("duskhope-e2e-versions");
    let _g = Guard(
        Command::new(env!("CARGO_BIN_EXE_duskhope-server"))
            .args(["--open", "--bind", &format!("127.0.0.1:{port}"), "--files-dir", dir.to_str().unwrap(), "--tls-dir", dir.join("tls").to_str().unwrap()])
            .spawn()
            .unwrap(),
    );
    wait_for(port);
    let mut speaker = login(port, "speaker", true);
    let (mut oldest, mut old) = (login(port, "oldest", false), login(port, "old", true));
    let (mut normal, mut twice, mut light) = (login(port, "normal", true), login(port, "twice", true), login(port, "light", true));
    ask(&mut normal, 1, Wish::Normal);
    ask(&mut twice, 1, Wish::Twice);
    assert!(!ask(&mut speaker, 1, Wish::Normal).light, "nobody wants it yet");
    assert!(!ask(&mut light, 1, Wish::Light).light, "nobody else does");
    let before = ask(&mut speaker, 2, Wish::Normal);
    assert!(before.light);

    // Says these frames, in one packet with number `seq`.
    let say = |speaker: &Cl, seq: u64, frames: std::ops::RangeInclusive<u64>, light: Option<std::ops::RangeInclusive<u64>>, only_light: bool| {
        let bodies = |r: &std::ops::RangeInclusive<u64>| r.clone().map(|n| [n as u8; 9]).collect::<Vec<_>>();
        let (first, more) = (bodies(&frames), light.as_ref().map_or(Vec::new(), bodies));
        let first: Vec<&[u8]> = first.iter().map(|b| &b[..]).collect();
        let more: Vec<&[u8]> = more.iter().map(|b| &b[..]).collect();
        let first = Frames::new(only_light, *frames.end(), &first);
        let more = light.map(|l| Frames::new(true, *l.end(), &more));
        let mut pkt = Vec::new();
        speaker.cipher.seal_bundles(speaker.id, seq, &first, more.as_ref(), &mut pkt);
        speaker.udp.send(&pkt).unwrap();
    };
    let one = |n: std::ops::RangeInclusive<u64>| n.map(|n| (false, vec![n])).collect::<Vec<_>>();

    // Before any light version comes, those who want it hear the normal one.
    say(&speaker, 10, 10..=10, None, false);
    assert_eq!(all_heard(&mut light), one(10..=10));
    say(&speaker, 11, 10..=11, None, false);
    // 12 gets lost, but comes with 13.
    say(&speaker, 13, 12..=13, Some(8..=13), false);
    say(&speaker, 14, 14..=14, None, false);
    for c in [&mut oldest, &mut old] {
        assert_eq!(all_heard(c), one(10..=14), "one at a time, and each once");
    }
    assert_eq!(all_heard(&mut normal), [(false, vec![10]), (false, vec![11]), (false, vec![12, 13]), (false, vec![14])]);
    assert_eq!(all_heard(&mut twice), [(false, vec![10]), (false, vec![10, 11]), (false, vec![12, 13]), (false, vec![13, 14])]);
    // From then on the normal one is left out.
    assert_eq!(all_heard(&mut light), [(false, vec![11]), (false, vec![12, 13]), (true, vec![8, 9, 10, 11, 12, 13])]);

    // Now the speaker is the one whose connection is slow: everybody gets what there is.
    say(&speaker, 20, 14..=19, None, true);
    for c in [&mut oldest, &mut old] {
        assert_eq!(all_heard(c), one(15..=19));
    }
    assert_eq!(all_heard(&mut normal), [(true, vec![15, 16, 17, 18, 19])]);
    assert_eq!(all_heard(&mut light), [(true, vec![14, 15, 16, 17, 18, 19])]);
    let after = ask(&mut speaker, 3, Wish::Normal);
    assert_eq!(after.received.wrapping_sub(before.received), 5, "so many packets came");

    // Whoever turned the speakers off gets nothing.
    normal.tcp.write_all(&encode_frame(&ClientMsg::Muted(Muted { microphone: false, speakers: true })).unwrap()).unwrap();
    std::thread::sleep(Duration::from_millis(200));
    say(&speaker, 30, 30..=30, None, false);
    assert_eq!(all_heard(&mut normal), []);
    assert_eq!(all_heard(&mut old), one(30..=30));
}

#[test]
fn plaintext_connection_is_rejected() {
    let port = 27_879;
    let dir = std::env::temp_dir().join("duskhope-e2e-files2");
    let _g = Guard(
        Command::new(env!("CARGO_BIN_EXE_duskhope-server"))
            .args(["--open", "--bind", &format!("127.0.0.1:{port}"), "--files-dir", dir.to_str().unwrap(), "--tls-dir", dir.join("tls").to_str().unwrap()])
            .spawn()
            .unwrap(),
    );
    wait_for(port);
    let mut raw = TcpStream::connect(("127.0.0.1", port)).unwrap();
    raw.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
    raw.write_all(&encode_frame(&Hello::Control { name: "eve".into(), password: String::new() }).unwrap()).unwrap();
    let mut buf = [0u8; 64];
    // Server must not answer with a Welcome: it closes (or sends a TLS alert).
    let n = raw.read(&mut buf).unwrap_or(0);
    assert!(n == 0 || buf[0] == 0x15, "plaintext login must not be served");
}

#[test]
fn server_password() {
    let port = 27_881;
    let dir = std::env::temp_dir().join("duskhope-e2e-files3");
    let _g = Guard(
        Command::new(env!("CARGO_BIN_EXE_duskhope-server"))
            .args(["--bind", &format!("127.0.0.1:{port}"), "--files-dir", dir.to_str().unwrap(), "--tls-dir", dir.join("tls").to_str().unwrap(), "--password", "hunter2"])
            .spawn()
            .unwrap(),
    );
    wait_for(port);

    let attempt = |pw: &str| {
        let mut tcp = tls_connect(port);
        tcp.write_all(&encode_frame(&Hello::Control { name: "x".into(), password: pw.into() }).unwrap()).unwrap();
        read_msg(&mut tcp)
    };
    assert!(matches!(attempt("wrong"), ServerMsg::Error(_)));
    assert!(matches!(attempt(""), ServerMsg::Error(_)));
    assert!(matches!(attempt("hunter2"), ServerMsg::Welcome { .. }));
    // Two misses so far; eight more and even the right password is refused.
    for _ in 0..8 {
        assert!(matches!(attempt("wrong"), ServerMsg::Error(_)));
    }
    assert!(matches!(attempt("hunter2"), ServerMsg::Error(e) if e.contains("too many")));
}

fn serve(port: u16, dir: &std::path::Path, extra: &[&str]) -> Guard {
    let guard = Guard(
        Command::new(env!("CARGO_BIN_EXE_duskhope-server"))
            .args(["--bind", &format!("127.0.0.1:{port}"), "--files-dir", dir.to_str().unwrap(), "--tls-dir", dir.join("tls").to_str().unwrap()])
            .args(extra)
            .env_remove("DUSKHOPE_PASSWORD")
            .env_remove("DUSKHOPE_OPEN")
            .spawn()
            .unwrap(),
    );
    wait_for(port);
    guard
}

fn login_as(port: u16, password: &str) -> (Tls, ServerMsg) {
    let mut tcp = tls_connect(port);
    tcp.write_all(&encode_frame(&Hello::Control { name: "up".into(), password: password.into() }).unwrap()).unwrap();
    let msg = read_msg(&mut tcp);
    (tcp, msg)
}

fn read_resp(s: &mut Tls) -> FileResp {
    read_any(s).expect("an answer")
}

/// `None` when the connection ends.
fn read_any<T: serde::de::DeserializeOwned>(s: &mut Tls) -> Option<T> {
    let mut len = [0u8; 4];
    s.read_exact(&mut len).ok()?;
    let mut buf = vec![0u8; u32::from_le_bytes(len) as usize];
    s.read_exact(&mut buf).ok()?;
    Some(decode_body(&buf).unwrap())
}

/// The next message that `pick` wants.
fn next<T>(s: &mut Tls, pick: impl Fn(ServerMsg) -> Option<T>) -> T {
    loop {
        if let Some(found) = pick(read_msg(s)) {
            return found;
        }
    }
}

fn temp(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("duskhope-e2e-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// Uploads `body`; false if the server refuses it.
fn upload(port: u16, token: [u8; 16], body: &[u8]) -> bool {
    let mut s = tls_connect(port);
    let req = FileReq::Upload { token, name: "a".into(), size: body.len() as u64 };
    s.write_all(&encode_frame(&Hello::File(req)).unwrap()).unwrap();
    if matches!(read_resp(&mut s), FileResp::Err(_)) {
        return false;
    }
    s.write_all(body).unwrap();
    matches!(read_resp(&mut s), FileResp::Ok { .. })
}

#[test]
fn generated_password_and_storage_limit_survive_a_restart() {
    let port = 27_882;
    let dir = std::env::temp_dir().join(format!("duskhope-e2e-limits-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let limit = ["--max-storage-mib", "1"];
    let body = vec![7u8; 600 * 1024];

    let server = serve(port, &dir, &limit);
    assert!(matches!(login_as(port, "").1, ServerMsg::Error(_)), "no password set must not mean open");
    let password = std::fs::read_to_string(dir.join("tls/password")).unwrap();
    let (_session, ServerMsg::Welcome { file_token, .. }) = login_as(port, &password) else { panic!("no welcome") };
    assert!(upload(port, file_token, &body));
    assert!(!upload(port, file_token, &body), "over the storage limit");
    drop(server);
    std::thread::sleep(Duration::from_millis(300));

    let _server = serve(port, &dir, &limit);
    let (_session, ServerMsg::Welcome { file_token, .. }) = login_as(port, &password) else { panic!("password changed") };
    assert!(!upload(port, file_token, &body), "earlier files still count");
    assert!(upload(port, file_token, b"new"));
    assert_eq!(std::fs::read(dir.join("1.bin")).unwrap(), body, "the earlier file must not be overwritten");
    assert_eq!(std::fs::read(dir.join("2.bin")).unwrap(), b"new");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn status_file_counts_connected_users() {
    let port = 27_883;
    let dir = std::env::temp_dir().join(format!("duskhope-e2e-status-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let status = dir.join("users");
    let _server = serve(port, &dir, &["--open", "--status-file", status.to_str().unwrap()]);
    let count = || std::fs::read_to_string(&status).unwrap();
    assert_eq!(count(), "0");
    let session = login_as(port, "");
    assert_eq!(count(), "1");
    drop(session);
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(count(), "0");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_server_tells_its_name_to_those_who_know_what_that_is() {
    let (port, dir) = (27_949, temp("name"));
    let _server = serve(port, &dir, &["--open", "--name", " Night\u{7} Raiders "]);
    let heard = |level: u8| {
        let mut tcp = tls_connect(port);
        tcp.write_all(&encode_frame(&(Hello::Control { name: "ali".into(), password: String::new() }, level, Login::default())).unwrap()).unwrap();
        tcp.write_all(&encode_frame(&ClientMsg::Ping(7)).unwrap()).unwrap();
        let mut name = None;
        loop {
            match read_msg(&mut tcp) {
                ServerMsg::Name(n) => name = Some(n),
                ServerMsg::Pong(7) => return name,
                _ => {}
            }
        }
    };
    assert_eq!(heard(duskhope_protocol::LEVEL).as_deref(), Some("Night Raiders"));
    assert_eq!(heard(8), None);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn an_admin_gives_the_server_another_name_and_it_stays() {
    let (port, dir) = (27_957, temp("rename"));
    let args = ["--open", "--name", "First"];
    let server = serve(port, &dir, &args);
    let key = std::fs::read_to_string(dir.join("tls/admin-key")).unwrap();
    let name = |s: &mut Tls| next(s, |m| if let ServerMsg::Name(n) = m { Some(n) } else { None });
    let (mut ali, ..) = enter(port, "ali", &Login::default()).unwrap();
    let (mut eve, ..) = enter(port, "eve", &Login::default()).unwrap();
    assert_eq!((name(&mut ali), name(&mut eve)), ("First".into(), "First".into()));

    say(&mut eve, ClientMsg::Rename("Mine".into()));
    assert!(error(&mut eve).contains("not allowed"));
    register(&mut ali, "correct horse");
    use_key(&mut ali, &key).unwrap();
    say(&mut ali, ClientMsg::Rename(" \u{7} ".into()));
    assert!(error(&mut ali).contains("needs a name"));
    say(&mut ali, ClientMsg::Rename(format!(" شب\n{} ", "x".repeat(99))));
    let new = format!("شب{}", "x".repeat(58));
    assert_eq!((name(&mut ali), name(&mut eve)), (new.clone(), new.clone()));

    // What was said at the start does not come back.
    drop((ali, eve, server));
    let _server = serve(port, &dir, &args);
    let (mut late, ..) = enter(port, "late", &Login::default()).unwrap();
    assert_eq!(name(&mut late), new);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn people_write_to_one_another() {
    let (port, dir) = (27_958, temp("private"));
    let _server = serve(port, &dir, &["--open"]);
    let (mut ali, a, _) = enter(port, "ali", &Login::default()).unwrap();
    let (mut eve, e, _) = enter(port, "eve", &Login::default()).unwrap();
    let (mut old, _) = login_as(port, "");
    let old_id = next(&mut ali, |m| if let ServerMsg::UserJoined(u) = m { (u.id != e).then_some(u.id) } else { None });
    let said = |s: &mut Tls| next(s, |m| if let ServerMsg::Private { with, name, from, text, .. } = m { Some((with, name, from, text)) } else { None });

    say(&mut ali, ClientMsg::Private { to: e, text: "سلام".into() });
    assert_eq!(said(&mut ali), (e, "eve".into(), a, "سلام".into()));
    assert_eq!(said(&mut eve), (a, "ali".into(), a, "سلام".into()));
    say(&mut ali, ClientMsg::Private { to: 999, text: "hi".into() });
    assert!(error(&mut ali).contains("not here any more"));
    say(&mut ali, ClientMsg::Private { to: old_id, text: "hi".into() });
    assert!(error(&mut ali).contains("newer version"));
    say(&mut ali, ClientMsg::Private { to: e, text: "x".repeat(4001) });
    assert!(error(&mut ali).contains("longer than"));

    say(&mut eve, ClientMsg::Poke { user: a, text: format!(" hey\n{}", "x".repeat(200)) });
    say(&mut eve, ClientMsg::Poke { user: a, text: "again".into() });
    assert!(error(&mut eve).contains("too fast"));
    let (from, text) = next(&mut ali, |m| if let ServerMsg::Poked { from, text, .. } = m { Some((from, text)) } else { None });
    assert_eq!((from, text), (e, format!("hey{}", "x".repeat(97))));
    // The older one still gets on, and heard nothing of it.
    old.write_all(&encode_frame(&ClientMsg::Ping(7)).unwrap()).unwrap();
    while !matches!(read_msg(&mut old), ServerMsg::Pong(7)) {}
    let _ = std::fs::remove_dir_all(&dir);
}

fn set_look(port: u16, token: [u8; 16], what: Look, picture: &[u8]) -> Result<(), String> {
    let mut s = tls_connect(port);
    s.write_all(&encode_frame(&Hello::File(FileReq::SetLook { token, what, size: picture.len() as u64 })).unwrap()).unwrap();
    for _ in 0..2 {
        if let FileResp::Err(e) = read_resp(&mut s) {
            return Err(e);
        }
        s.write_all(picture).unwrap();
    }
    Ok(())
}

fn get_look(port: u16, token: [u8; 16], what: Look) -> Result<Vec<u8>, String> {
    let mut s = tls_connect(port);
    s.write_all(&encode_frame(&Hello::File(FileReq::GetLook { token, what })).unwrap()).unwrap();
    match read_resp(&mut s) {
        FileResp::Ok { size } => {
            let mut picture = vec![0; size as usize];
            s.read_exact(&mut picture).unwrap();
            Ok(picture)
        }
        FileResp::Err(e) => Err(e),
    }
}

#[test]
fn accounts_and_the_server_have_pictures() {
    let (port, dir) = (27_959, temp("looks"));
    let server = serve(port, &dir, &["--open"]);
    let key = std::fs::read_to_string(dir.join("tls/admin-key")).unwrap();
    let (mut ali, _, a) = enter(port, "ali", &Login::default()).unwrap();
    let (mut eve, _, e) = enter(port, "Eve", &Login::default()).unwrap();
    let changed = |s: &mut Tls| next(s, |m| if let ServerMsg::LookChanged { what, picture } = m { Some((what, picture)) } else { None });
    assert_eq!((changed(&mut ali), changed(&mut eve)), ((Look::Server, None), (Look::Server, None)));
    let picture = |n: u8| [b"\x89PNG\r\n\x1a\n", &[n; 500][..]].concat();
    let of = |name: &str| Look::Person(name.into());

    assert!(set_look(port, e, of("Eve"), &picture(1)).unwrap_err().contains("account"));
    register(&mut eve, "correct horse");
    register(&mut ali, "correct horse");
    use_key(&mut ali, &key).unwrap();
    assert!(set_look(port, e, of("ali"), &picture(1)).unwrap_err().contains("not allowed"));
    assert!(set_look(port, e, Look::Banner, &picture(1)).unwrap_err().contains("not allowed"));
    assert!(set_look(port, e, of("eve"), &vec![0; 200 << 10]).unwrap_err().contains("too large"));
    assert!(set_look(port, [0; 16], of("eve"), &picture(1)).unwrap_err().contains("unauthorized"));
    set_look(port, e, of("eve"), &picture(1)).unwrap();
    let (what, first) = changed(&mut ali);
    assert_eq!((what, first.is_some()), (of("Eve"), true));
    assert_eq!(get_look(port, a, of("eve")).unwrap(), picture(1));
    assert!(get_look(port, a, of("ali")).is_err() && get_look(port, [0; 16], of("eve")).is_err());
    assert!(set_look(port, a, Look::Banner, b"<svg/>").unwrap_err().contains("not a picture"));
    std::thread::sleep(Duration::from_secs(5));
    // The same as hers.
    set_look(port, a, Look::Banner, &picture(1)).unwrap();
    assert_eq!(changed(&mut ali), (Look::Banner, first.clone()));
    // The small one is only for those who know what that is.
    assert!(set_look(port, e, Look::Server, &picture(1)).unwrap_err().contains("not allowed"));
    let pictures = |level: u8| {
        let mut tcp = tls_connect(port);
        tcp.write_all(&encode_frame(&(Hello::Control { name: "old".into(), password: String::new() }, level, Login::default())).unwrap()).unwrap();
        tcp.write_all(&encode_frame(&ClientMsg::Ping(7)).unwrap()).unwrap();
        let mut all = Vec::new();
        loop {
            match read_msg(&mut tcp).unpack().unwrap() {
                ServerMsg::LookChanged { what, picture } => all.push((what, picture)),
                ServerMsg::Pong(7) => return all,
                _ => {}
            }
        }
    };
    std::thread::sleep(Duration::from_secs(5));
    set_look(port, a, Look::Server, &picture(1)).unwrap();
    assert_eq!((changed(&mut ali), get_look(port, a, Look::Server)), ((Look::Server, first.clone()), Ok(picture(1))));
    assert_eq!((pictures(13), pictures(14)), (vec![], vec![(Look::Server, first.clone())]));

    // They outlive a restart.
    drop((ali, eve, server));
    let _server = serve(port, &dir, &["--open"]);
    let (mut ali, _, a) = enter(port, "ali", &with_secret("correct horse")).unwrap();
    let looks = next(&mut ali, |m| if let ServerMsg::Looks { people, banner } = m { Some((people, banner)) } else { None });
    assert_eq!(looks, (vec![("Eve".into(), first.clone().unwrap())], first.clone()));
    assert_eq!(changed(&mut ali), (Look::Server, first));
    let (mut eve, ..) = enter(port, "eve", &with_secret("correct horse")).unwrap();
    say(&mut eve, ClientMsg::DropLook(Look::Banner));
    assert!(error(&mut eve).contains("not allowed"));
    say(&mut ali, ClientMsg::DropLook(of("EVE")));
    assert_eq!(changed(&mut ali), (of("Eve"), None));
    assert!(get_look(port, a, of("eve")).is_err());
    assert_eq!(get_look(port, a, Look::Banner).unwrap(), picture(1), "still in use");
    say(&mut ali, ClientMsg::DropLook(Look::Banner));
    assert_eq!(changed(&mut ali), (Look::Banner, None));
    assert_eq!(get_look(port, a, Look::Server).unwrap(), picture(1), "still in use");
    say(&mut ali, ClientMsg::DropLook(Look::Server));
    assert_eq!(changed(&mut ali), (Look::Server, None));
    let left = || std::fs::read_dir(dir.join("tls/looks")).unwrap().count();
    let end = std::time::Instant::now() + Duration::from_secs(5);
    while left() > 0 {
        assert!(std::time::Instant::now() < end, "the picture is still on the disk");
        std::thread::sleep(Duration::from_millis(20));
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn channels_are_set_up() {
    let (port, dir) = (27_960, temp("setup"));
    let server = serve(port, &dir, &["--open"]);
    let key = std::fs::read_to_string(dir.join("tls/admin-key")).unwrap();
    let (mut ali, ..) = enter(port, "ali", &Login::default()).unwrap();
    let setups = |s: &mut Tls| next(s, |m| if let ServerMsg::SetUps(all) = m { Some(all) } else { None });
    assert_eq!(setups(&mut ali), []);
    let set = ClientMsg::SetUp { id: Some(2), name: "Band".into(), access: Access::Everyone, parent: None, quality: Quality::High, idle: Some(0) };
    say(&mut ali, set.clone());
    assert!(error(&mut ali).contains("not allowed"));
    register(&mut ali, "correct horse");
    use_key(&mut ali, &key).unwrap();
    say(&mut ali, set);
    let new = [Setup { channel: 2, quality: Quality::High, idle: Some(1) }];
    let end = std::time::Instant::now() + Duration::from_secs(3);
    while setups(&mut ali) != new {
        assert!(std::time::Instant::now() < end);
    }
    drop((ali, server));
    let _server = serve(port, &dir, &["--open"]);
    let (mut eve, ..) = enter(port, "eve", &Login::default()).unwrap();
    assert_eq!(setups(&mut eve), new);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn files_reach_people_in_other_channels_and_long_messages_are_answered() {
    let (port, dir) = (27_884, temp("share"));
    let _server = serve(port, &dir, &["--open"]);
    let (mut lobby, _) = login_as(port, "");
    let (mut other, ServerMsg::Welcome { file_token, .. }) = login_as(port, "") else { panic!("no welcome") };
    other.write_all(&encode_frame(&ClientMsg::Join { channel: 1 }).unwrap()).unwrap();
    next(&mut other, |m| matches!(m, ServerMsg::UserMoved { .. }).then_some(()));
    assert!(upload(port, file_token, b"plan"));
    let file = next(&mut lobby, |m| if let ServerMsg::FileShared(f) = m { Some(f) } else { None });
    assert_eq!(file.channel, 1);

    let long = "x".repeat(duskhope_protocol::MAX_CHAT_LEN + 1);
    lobby.write_all(&encode_frame(&ClientMsg::Chat { text: long }).unwrap()).unwrap();
    let error = next(&mut lobby, |m| if let ServerMsg::Error(e) = m { Some(e) } else { None });
    assert!(error.contains("not sent"), "{error}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn silent_clients_are_disconnected_but_pinging_ones_stay() {
    let (port, dir) = (27_885, temp("silent"));
    let _server = serve(port, &dir, &["--open", "--idle-secs", "1"]);
    let (mut alive, _) = login_as(port, "");
    let (_silent, ServerMsg::Welcome { user: silent, .. }) = login_as(port, "") else { panic!("no welcome") };
    let started = std::time::Instant::now();
    let mut left = false;
    while started.elapsed() < Duration::from_millis(2500) {
        alive.write_all(&encode_frame(&ClientMsg::Ping(1)).unwrap()).unwrap();
        left |= next(&mut alive, |m| match m {
            ServerMsg::UserLeft(id) => Some(id == silent),
            ServerMsg::Pong(_) => Some(false),
            _ => None,
        });
        std::thread::sleep(Duration::from_millis(200));
    }
    assert!(left, "the silent client is still listed");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Connections that never log in must not end the server or anybody's session.
#[cfg(unix)]
#[test]
fn survives_running_out_of_file_descriptors() {
    let (port, dir) = (27_886, temp("files"));
    // Fewer than the limit on waiting connections, so that accepting really fails.
    let _server = Guard(
        Command::new("sh")
            .args(["-c", "ulimit -n 40; exec \"$@\"", "sh", env!("CARGO_BIN_EXE_duskhope-server"), "--open", "--voice-workers", "1"])
            .args(["--bind", &format!("127.0.0.1:{port}"), "--files-dir", dir.to_str().unwrap(), "--tls-dir", dir.join("tls").to_str().unwrap()])
            .spawn()
            .unwrap(),
    );
    wait_for(port);
    let (mut session, _) = login_as(port, "");
    let held: Vec<TcpStream> = (0..60).map(|_| TcpStream::connect(("127.0.0.1", port)).unwrap()).collect();
    std::thread::sleep(Duration::from_millis(500));
    session.write_all(&encode_frame(&ClientMsg::Ping(7)).unwrap()).unwrap();
    next(&mut session, |m| matches!(m, ServerMsg::Pong(7)).then_some(()));
    drop(held);
    // Until it is through with those that are gone, it may still turn somebody away.
    let again = (0..50).any(|_| {
        std::thread::sleep(Duration::from_millis(100));
        let mut tcp = tls_connect(port);
        let hello = encode_frame(&Hello::Control { name: "up".into(), password: String::new() }).unwrap();
        tcp.write_all(&hello).is_ok() && matches!(read_any(&mut tcp), Some(ServerMsg::Welcome { .. }))
    });
    assert!(again, "new logins work again");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn newer_clients_get_history_and_see_who_is_away() {
    let port = 27_889;
    let dir = std::env::temp_dir().join("duskhope-e2e-history");
    let _ = std::fs::remove_dir_all(&dir);
    let start = || {
        let server = Guard(
            Command::new(env!("CARGO_BIN_EXE_duskhope-server"))
                .args(["--open", "--bind", &format!("127.0.0.1:{port}"), "--files-dir", dir.join("files").to_str().unwrap(), "--tls-dir", dir.join("tls").to_str().unwrap()])
                .spawn()
                .unwrap(),
        );
        wait_for(port);
        server
    };
    let new_login = |name: &str| {
        let mut tcp = tls_connect(port);
        tcp.write_all(&duskhope_protocol::encode_login(name, "", &Default::default()).unwrap()).unwrap();
        let ServerMsg::Welcome { user, .. } = read_msg(&mut tcp) else { panic!("no welcome") };
        assert!(matches!(read_msg(&mut tcp), ServerMsg::Level(duskhope_protocol::LEVEL)));
        (tcp, user)
    };
    let send = |s: &mut Tls, m: ClientMsg| s.write_all(&encode_frame(&m).unwrap()).unwrap();
    let history = |s: &mut Tls| {
        let (channel, lines) = next(s, |m| if let ServerMsg::Lines { channel, lines } = m { Some((channel, lines)) } else { None });
        (channel, lines.into_iter().map(|l| (l.from, l.text)).collect::<Vec<_>>())
    };
    let said = |from: &str, text: &str| (from.to_string(), text.to_string());

    let server = start();
    let (mut old, _) = login_as(port, "");
    let (mut ali, ali_id) = new_login("ali");
    send(&mut ali, ClientMsg::Away(Some(format!("  {}", "ن".repeat(100)))));
    next(&mut ali, |m| matches!(m, ServerMsg::UserAway { .. }).then_some(()));
    let muted = Muted { microphone: true, speakers: false };
    send(&mut ali, ClientMsg::Muted(muted));
    next(&mut ali, |m| matches!(m, ServerMsg::UserMuted { .. }).then_some(()));
    send(&mut ali, ClientMsg::Chat { text: "in the lobby".into() });
    // A client of version 0.1.0 would end the connection at anything it does not know.
    loop {
        match read_msg(&mut old) {
            ServerMsg::UserJoined(_) => {}
            ServerMsg::Chat { text, .. } => break assert_eq!(text, "in the lobby"),
            m => panic!("an old client was sent {m:?}"),
        }
    }
    send(&mut ali, ClientMsg::Join { channel: 1 });
    next(&mut ali, |m| matches!(m, ServerMsg::UserMoved { .. }).then_some(()));
    send(&mut ali, ClientMsg::Chat { text: "in general".into() });

    let (mut sara, _) = new_login("sara");
    let away = next(&mut sara, |m| if let ServerMsg::UserAway { user, away } = m { Some((user, away)) } else { None });
    assert_eq!(away, (ali_id, Some("ن".repeat(80))));
    assert_eq!(history(&mut sara), (0, vec![said("ali", "in the lobby")]));
    send(&mut sara, ClientMsg::Join { channel: 1 });
    assert_eq!(history(&mut sara), (1, vec![said("ali", "in general")]));
    send(&mut ali, ClientMsg::Away(None));
    let back = next(&mut sara, |m| if let ServerMsg::UserAway { away, .. } = m { Some(away) } else { None });
    assert_eq!(back, None);

    drop(server);
    let _server = start();
    let (mut later, _) = new_login("later");
    assert_eq!(history(&mut later), (0, vec![said("ali", "in the lobby")]));
}

/// Logs in like the current app; the error if the server refuses.
fn enter(port: u16, name: &str, login: &Login) -> Result<(Tls, u32, [u8; 16]), String> {
    let mut tcp = tls_connect(port);
    tcp.write_all(&duskhope_protocol::encode_login(name, "", login).unwrap()).unwrap();
    let first = match read_msg(&mut tcp) {
        ServerMsg::Resumed => {
            assert!(login.resume.is_some());
            read_msg(&mut tcp)
        }
        m => m,
    };
    match first {
        ServerMsg::Welcome { user, file_token, .. } => Ok((tcp, user, file_token)),
        ServerMsg::Error(e) => Err(e),
        m => panic!("{m:?}"),
    }
}

fn say(s: &mut Tls, m: ClientMsg) {
    s.write_all(&encode_frame(&m).unwrap()).unwrap();
}

fn error(s: &mut Tls) -> String {
    next(s, |m| if let ServerMsg::Error(e) = m { Some(e) } else { None })
}

fn with_secret(secret: &str) -> Login {
    Login { account: Some(secret.into()), resume: None }
}

/// Makes an account for somebody who is logged in.
fn register(s: &mut Tls, secret: &str) {
    say(s, ClientMsg::SetSecret(secret.into()));
    next(s, |m| if let ServerMsg::SecretSet(r) = m { Some(r) } else { None }).unwrap();
}

fn use_key(s: &mut Tls, key: &str) -> Result<(), String> {
    say(s, ClientMsg::UseKey(key.into()));
    next(s, |m| if let ServerMsg::KeyUsed(r) = m { Some(r) } else { None })
}

#[test]
fn accounts_keep_their_name_and_the_admin_key_works_once() {
    let (port, dir) = (27_890, temp("accounts"));
    let server = serve(port, &dir, &["--open"]);
    let key = std::fs::read_to_string(dir.join("tls/admin-key")).unwrap();
    let (mut ali, ali_id, _) = enter(port, "Ali", &Login::default()).unwrap();
    let (mut sara, _, _) = enter(port, "sara", &Login::default()).unwrap();
    assert!(use_key(&mut ali, "wrong").unwrap_err().contains("did not accept"), "nobody makes an account for this one");
    assert_eq!(use_key(&mut ali, &key).unwrap_err(), duskhope_protocol::NO_ACCOUNT, "a guest has nothing to give the role to");
    say(&mut ali, ClientMsg::SetSecret("short".into()));
    assert!(next(&mut ali, |m| if let ServerMsg::SecretSet(r) = m { Some(r) } else { None }).is_err());
    register(&mut ali, "correct horse");
    assert!(use_key(&mut ali, "wrong").is_err());
    use_key(&mut ali, &key).unwrap();
    let role = |want| move |m| matches!(m, ServerMsg::UserRole { user, role } if user == ali_id && role == want).then_some(());
    next(&mut sara, role(Role::Member));
    next(&mut sara, role(Role::Admin));
    register(&mut sara, "battery staple");
    assert!(use_key(&mut sara, &key).is_err(), "every key works once");

    let refused = |name: &str, login: &Login| enter(port, name, login).map(|_| ()).expect_err("let in");
    assert_eq!(refused("ali", &Login::default()), "this name belongs to an account");
    assert_eq!(refused(" ALI ", &with_secret("battery staple")), "wrong account password");
    let ServerMsg::Error(_) = ({
        let mut old = tls_connect(port);
        old.write_all(&encode_frame(&Hello::Control { name: "ali".into(), password: String::new() }).unwrap()).unwrap();
        read_msg(&mut old)
    }) else {
        panic!("an old client took the name of an account")
    };

    // Everything is still there after a restart.
    drop(server);
    let _server = serve(port, &dir, &["--open"]);
    let (mut ali, ali_id, _) = enter(port, "Ali", &with_secret("correct horse")).unwrap();
    next(&mut ali, move |m| matches!(m, ServerMsg::UserRole { user, role: Role::Admin } if user == ali_id).then_some(()));
    say(&mut ali, ClientMsg::SetRole { account: "sara".into(), role: Role::Moderator });
    let people = next(&mut ali, |m| if let ServerMsg::People { accounts, .. } = m { Some(accounts) } else { None });
    assert_eq!(people.iter().map(|a| (a.name.as_str(), a.role)).collect::<Vec<_>>(), [("Ali", Role::Admin), ("sara", Role::Moderator)]);
    say(&mut ali, ClientMsg::SetRole { account: "Ali".into(), role: Role::Member });
    assert!(error(&mut ali).contains("not allowed"), "an admin can't step down");
    say(&mut ali, ClientMsg::DropAccount("sara".into()));
    next(&mut ali, |m| matches!(m, ServerMsg::People { accounts, .. } if accounts.len() == 1).then_some(()));
    enter(port, "sara", &Login::default()).unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn people_report_others_and_delete_their_own_account() {
    let (port, dir) = (27_860, temp("reports"));
    let _server = serve(port, &dir, &["--open"]);
    let key = std::fs::read_to_string(dir.join("tls/admin-key")).unwrap();
    let (mut ali, _, _) = enter(port, "ali", &Login::default()).unwrap();
    register(&mut ali, "correct horse");
    use_key(&mut ali, &key).unwrap();
    let (mut eve, eve_id, eve_token) = enter(port, "eve", &Login::default()).unwrap();
    register(&mut eve, "battery staple");
    let (mut sara, _, _) = enter(port, "sara", &Login::default()).unwrap();
    let said = |s: &mut Tls| next(s, |m| if let ServerMsg::Said { line, .. } = m { Some(line) } else { None });
    let reported = |s: &mut Tls| next(s, |m| if let ServerMsg::Reported(r) = m { Some(r) } else { None });
    let reports = |s: &mut Tls| next(s, |m| if let ServerMsg::Reports(all) = m { Some(all) } else { None });

    say(&mut eve, ClientMsg::Chat { text: "something rude".into() });
    let rude = said(&mut sara);
    // Who wrote what is not up to the one who reports it.
    say(&mut sara, ClientMsg::Report { about: "ali".into(), line: Some(rude.id), said: "made up".into(), why: " insults ".into() });
    assert_eq!(reported(&mut sara), Ok(()));
    let all = reports(&mut ali);
    let r = &all[0];
    assert_eq!((all.len(), r.about.as_str(), r.said.as_str(), r.sure, r.why.as_str(), r.by.as_str()), (1, "eve", "something rude", true, "insults", "sara"));
    say(&mut sara, ClientMsg::Report { about: "eve".into(), line: None, said: String::new(), why: "again".into() });
    assert!(reported(&mut sara).unwrap_err().contains("too fast"));
    say(&mut sara, ClientMsg::Report { about: "eve".into(), line: Some(1), said: String::new(), why: "x".into() });
    assert!(reported(&mut sara).is_err(), "there is no such message");
    say(&mut sara, ClientMsg::CloseReport(r.id));
    assert!(error(&mut sara).contains("not allowed"));
    say(&mut ali, ClientMsg::CloseReport(r.id));
    assert!(reports(&mut ali).is_empty());

    // Eve goes, and with her what she wrote and shared. What others wrote stays.
    say(&mut sara, ClientMsg::Chat { text: "mine".into() });
    let mine = next(&mut eve, |m| if let ServerMsg::Said { line, .. } = m { (line.text == "mine").then_some(line) } else { None });
    say(&mut eve, ClientMsg::React { id: mine.id, emoji: "👍".into(), on: true });
    next(&mut sara, |m| matches!(m, ServerMsg::Changed { change: Change::Reactions(all), .. } if all.len() == 1).then_some(()));
    assert!(upload(port, eve_token, b"holiday"));
    let file = next(&mut sara, |m| if let ServerMsg::Said { line, .. } = m { line.file } else { None });
    let on_disk = dir.join(format!("{}.bin", file.id));
    assert!(on_disk.exists());
    say(&mut sara, ClientMsg::DropMe);
    assert!(error(&mut sara).contains("not allowed"), "a guest has none");
    say(&mut eve, ClientMsg::DropMe);
    next(&mut eve, |m| matches!(m, ServerMsg::AccountDropped).then_some(()));
    next(&mut sara, |m| matches!(m, ServerMsg::Changed { id, change: Change::Gone, .. } if id == rude.id).then_some(()));
    next(&mut sara, |m| matches!(m, ServerMsg::Changed { id, change: Change::Reactions(all), .. } if id == mine.id && all.is_empty()).then_some(()));
    next(&mut sara, |m| matches!(m, ServerMsg::FilesGone(ids) if ids == [file.id]).then_some(()));
    next(&mut sara, |m| matches!(m, ServerMsg::UserRole { user, role: Role::Guest } if user == eve_id).then_some(()));
    let gone = Instant::now() + Duration::from_secs(5);
    while on_disk.exists() {
        assert!(Instant::now() < gone, "the file is still there");
        std::thread::sleep(Duration::from_millis(10));
    }
    let (mut late, _, _) = enter(port, "late", &Login::default()).unwrap();
    let left = next(&mut late, |m| if let ServerMsg::Lines { lines, .. } = m { Some(lines) } else { None });
    assert_eq!(left.iter().map(|l| (l.text.as_str(), l.reactions.len())).collect::<Vec<_>>(), [("mine", 0)]);
    let saved = std::fs::read_to_string(dir.join("tls/roster.json")).unwrap();
    assert!(!saved.contains("\"eve\"") && saved.contains("\"ali\""));
    drop(eve);
    // The name is free again.
    let (mut other, _, _) = loop {
        match enter(port, "eve", &Login::default()) {
            Ok(e) => break e,
            Err(_) => std::thread::sleep(Duration::from_millis(20)),
        }
    };
    register(&mut other, "tr0ub4dor&3");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn closed_channels_stay_closed() {
    let (port, dir) = (27_891, temp("closed"));
    let _server = serve(port, &dir, &["--open", "--channels", "Lobby,Games"]);
    let key = std::fs::read_to_string(dir.join("tls/admin-key")).unwrap();
    let (mut ali, _, ali_token) = enter(port, "ali", &Login::default()).unwrap();
    register(&mut ali, "correct horse");
    use_key(&mut ali, &key).unwrap();
    let (mut old, _) = login_as(port, "");
    let (mut eve, eve_id, eve_token) = enter(port, "eve", &Login::default()).unwrap();
    let channels = |s: &mut Tls, n: usize| next(s, |m| if let ServerMsg::Tree(c) = m { (c.len() == n).then(|| c.into_iter().map(|b| b.channel).collect::<Vec<_>>()) } else { None });
    channels(&mut eve, 2);

    say(&mut eve, ClientMsg::AddChannel { name: "Mine".into(), access: Access::Everyone });
    assert!(error(&mut eve).contains("not allowed"));
    say(&mut ali, ClientMsg::EditChannel { id: 0, name: "Lobby".into(), access: Access::Members });
    assert!(error(&mut ali).contains("has to stay open"));
    say(&mut ali, ClientMsg::AddChannel { name: "games".into(), access: Access::Everyone });
    assert!(error(&mut ali).contains("already a channel"));
    let only = Access::Only(vec!["ali".into(), "nobody".into()]);
    say(&mut ali, ClientMsg::AddChannel { name: "Staff".into(), access: only });
    let staff = channels(&mut ali, 3).pop().unwrap();
    assert_eq!((staff.closed, staff.open_to_us, staff.access), (true, true, Some(Access::Only(vec!["ali".into()]))));
    let seen = channels(&mut eve, 3).pop().unwrap();
    assert_eq!((seen.name.as_str(), seen.closed, seen.open_to_us, seen.access), ("Staff", true, false, None));

    // Eve gets in neither herself nor on an old client, and learns nothing of what is in there.
    say(&mut eve, ClientMsg::Join { channel: staff.id });
    assert!(error(&mut eve).contains("not open to you"));
    say(&mut old, ClientMsg::Join { channel: staff.id });
    assert!(error(&mut old).contains("not open to you"));
    say(&mut ali, ClientMsg::Join { channel: staff.id });
    next(&mut ali, |m| matches!(m, ServerMsg::UserMoved { .. }).then_some(()));
    say(&mut ali, ClientMsg::Chat { text: "secret".into() });
    assert!(upload(port, ali_token, b"plan"));
    let file = next(&mut ali, |m| if let ServerMsg::Said { line, .. } = m { line.file } else { None });
    let download = |token| {
        let mut s = tls_connect(port);
        s.write_all(&encode_frame(&Hello::File(FileReq::Download { token, id: file.id })).unwrap()).unwrap();
        matches!(read_resp(&mut s), FileResp::Ok { .. })
    };
    assert!(download(ali_token) && !download(eve_token));
    say(&mut eve, ClientMsg::Ping(1));
    loop {
        match read_msg(&mut eve) {
            ServerMsg::Pong(_) => break,
            ServerMsg::Chat { .. } | ServerMsg::FileShared(_) | ServerMsg::Said { .. } => panic!("eve was told"),
            _ => {}
        }
    }
    let mut late = tls_connect(port);
    late.write_all(&encode_frame(&Hello::Control { name: "late".into(), password: String::new() }).unwrap()).unwrap();
    assert!(matches!(read_msg(&mut late), ServerMsg::Welcome { files, .. } if files.is_empty()));

    // Closing a channel puts out who may not be there; so does deleting it.
    let moved_to = |s: &mut Tls, to: u32| next(s, |m| matches!(m, ServerMsg::UserMoved { user, channel } if user == eve_id && channel == to).then_some(()));
    say(&mut eve, ClientMsg::Join { channel: 1 });
    moved_to(&mut eve, 1);
    say(&mut ali, ClientMsg::EditChannel { id: 1, name: "Play".into(), access: Access::Members });
    moved_to(&mut eve, 0);
    register(&mut eve, "battery staple");
    say(&mut eve, ClientMsg::Join { channel: 1 });
    moved_to(&mut eve, 1);
    say(&mut ali, ClientMsg::DropChannel(1));
    moved_to(&mut eve, 0);
    say(&mut ali, ClientMsg::DropChannel(0));
    assert!(error(&mut ali).contains("has to stay"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn moderators_move_kick_and_ban_those_below() {
    let (port, dir) = (27_892, temp("moderate"));
    let _server = serve(port, &dir, &["--open"]);
    let key = std::fs::read_to_string(dir.join("tls/admin-key")).unwrap();
    let (mut ali, ali_id, _) = enter(port, "ali", &Login::default()).unwrap();
    register(&mut ali, "correct horse");
    use_key(&mut ali, &key).unwrap();
    let (mut mod_, _, _) = enter(port, "mod", &Login::default()).unwrap();
    let (mut eve, eve_id, _) = enter(port, "eve", &Login::default()).unwrap();
    say(&mut mod_, ClientMsg::Kick { user: eve_id, reason: String::new() });
    assert!(error(&mut mod_).contains("not allowed"));
    register(&mut mod_, "battery staple");
    say(&mut ali, ClientMsg::SetRole { account: "mod".into(), role: Role::Moderator });
    next(&mut mod_, |m| matches!(m, ServerMsg::UserRole { role: Role::Moderator, .. }).then_some(()));

    say(&mut mod_, ClientMsg::Kick { user: ali_id, reason: String::new() });
    assert!(error(&mut mod_).contains("not allowed"), "not an admin");
    say(&mut mod_, ClientMsg::Move { user: eve_id, channel: 1 });
    next(&mut eve, |m| matches!(m, ServerMsg::UserMoved { user, channel: 1 } if user == eve_id).then_some(()));
    say(&mut mod_, ClientMsg::Kick { user: eve_id, reason: "spam".into() });
    let removed = next(&mut eve, |m| if let ServerMsg::Removed { by, reason, banned } = m { Some((by, reason, banned)) } else { None });
    assert_eq!(removed, ("mod".into(), "spam".into(), false));
    let mut end = [0u8; 1];
    assert_eq!(eve.read(&mut end).unwrap_or(0), 0, "the connection ends");
    next(&mut ali, |m| matches!(m, ServerMsg::UserLeft(id) if id == eve_id).then_some(()));

    let (mut eve, eve_id, _) = enter(port, "eve", &Login::default()).expect("a kick is not a ban");
    say(&mut mod_, ClientMsg::Ban { user: eve_id, reason: "again".into(), minutes: Some(60) });
    next(&mut eve, |m| matches!(m, ServerMsg::Removed { banned: true, .. }).then_some(()));
    assert!(enter(port, "other name", &Login::default()).err().unwrap().contains("banned"));
    assert!(enter(port, "mod", &with_secret("battery staple")).is_ok(), "the staff shares the address");
    say(&mut mod_, ClientMsg::People);
    let (accounts, bans) = next(&mut mod_, |m| if let ServerMsg::People { accounts, bans } = m { Some((accounts, bans)) } else { None });
    assert!(accounts.is_empty() && bans.len() == 1 && bans[0].name == "eve" && bans[0].by == "mod" && bans[0].until_ms.is_some());
    say(&mut mod_, ClientMsg::Unban(bans[0].id));
    next(&mut mod_, |m| matches!(m, ServerMsg::People { bans, .. } if bans.is_empty()).then_some(()));
    assert!(enter(port, "eve", &Login::default()).is_ok());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_lost_connection_is_taken_up_again() {
    let (port, dir) = (27_893, temp("resume"));
    let _server = serve(port, &dir, &["--open"]);
    let (mut sara, _, _) = enter(port, "sara", &Login::default()).unwrap();
    let (mut ali, ali_id, token) = enter(port, "ali", &Login::default()).unwrap();
    say(&mut ali, ClientMsg::Join { channel: 2 });
    say(&mut ali, ClientMsg::Away(Some("lunch".into())));
    next(&mut sara, |m| matches!(m, ServerMsg::UserAway { .. }).then_some(()));
    let deaf = Muted { microphone: true, speakers: true };
    say(&mut ali, ClientMsg::Muted(deaf));
    next(&mut sara, |m| matches!(m, ServerMsg::UserMuted { user, muted } if user == ali_id && muted == deaf).then_some(()));
    let (mut late, _, _) = enter(port, "late", &Login::default()).unwrap();
    next(&mut late, |m| matches!(m, ServerMsg::UserMuted { user, muted } if user == ali_id && muted == deaf).then_some(()));
    drop(late);

    let resume = |token| Login { account: None, resume: Some(token) };
    let (_, thief_id, _) = enter(port, "eve", &resume(token)).unwrap();
    assert_ne!(thief_id, ali_id, "only under the same name");
    let (mut again, id, new_token) = enter(port, "ali", &resume(token)).unwrap();
    assert!(id == ali_id && new_token != token);
    next(&mut again, |m| matches!(m, ServerMsg::UserMoved { user, channel: 2 } if user == ali_id).then_some(()));
    next(&mut again, |m| matches!(m, ServerMsg::UserAway { user, away: Some(a) } if user == ali_id && a == "lunch").then_some(()));
    next(&mut again, |m| matches!(m, ServerMsg::UserMuted { user, muted } if user == ali_id && muted == deaf).then_some(()));
    let mut rest = Vec::new();
    let _ = ali.read_to_end(&mut rest); // the old connection ends
    std::thread::sleep(Duration::from_millis(300));

    // Nobody else noticed, and the end of the old connection did not take the new one along.
    say(&mut again, ClientMsg::Join { channel: 1 });
    loop {
        match read_msg(&mut sara) {
            ServerMsg::UserMoved { user, channel: 1 } if user == ali_id => break,
            ServerMsg::UserLeft(id) | ServerMsg::UserJoined(UserInfo { id, .. }) if id == ali_id => panic!("seen to come or go"),
            _ => {}
        }
    }
    let (_, other, _) = enter(port, "ali", &resume([9; 16])).unwrap();
    assert_ne!(other, ali_id, "an unknown session is a new login");
    let _ = std::fs::remove_dir_all(&dir);
}

fn video(port: u16, req: VideoReq) -> Result<Tls, String> {
    let mut s = tls_connect(port);
    s.write_all(&encode_frame(&Hello::Video(req)).unwrap()).unwrap();
    match read_any(&mut s).expect("an answer") {
        VideoResp::Ok { .. } => Ok(s),
        VideoResp::Err(e) => Err(e),
    }
}

fn show(s: &mut Tls, key: bool, picture: &[u8]) {
    s.write_all(&picture_head(key, picture.len())).unwrap();
    s.write_all(picture).unwrap();
}

/// The next picture, and tells the server that it arrived. `None` when it is over.
fn look(s: &mut Tls) -> Option<(bool, Vec<u8>)> {
    loop {
        let mut len = [0; 4];
        s.read_exact(&mut len).ok()?;
        let mut picture = vec![0; u32::from_le_bytes(len) as usize];
        s.read_exact(&mut picture).ok()?;
        if !picture.is_empty() {
            s.write_all(&[0]).unwrap();
            let key = picture.remove(0) == 1;
            return Some((key, picture));
        }
    }
}

/// Waits until the server says so.
fn noted(s: &mut Tls, what: &str, ok: impl Fn(VideoNote) -> bool) -> VideoNote {
    let end = std::time::Instant::now() + Duration::from_secs(10);
    loop {
        let note = read_any::<VideoNote>(s).unwrap_or_else(|| panic!("ended before: {what}"));
        if ok(note) {
            return note;
        }
        assert!(std::time::Instant::now() < end, "{what}: {note:?}");
    }
}

fn started(s: &mut Tls) -> ShareInfo {
    next(s, |m| if let ServerMsg::ShareStarted(i) = m { Some(i) } else { None })
}

fn ended(s: &mut Tls, id: u32) {
    next(s, |m| matches!(m, ServerMsg::ShareEnded(e) if e == id).then_some(()));
}

#[test]
fn what_is_shared_reaches_the_channel_and_nobody_else() {
    let (port, dir) = (27_895, temp("video"));
    let _server = serve(port, &dir, &["--open"]);
    let (mut ali, ali_id, ali_token) = enter(port, "ali", &Login::default()).unwrap();
    let (mut sara, _, sara_token) = enter(port, "sara", &Login::default()).unwrap();
    next(&mut sara, |m| matches!(m, ServerMsg::Video { max_kbps: 4000 }).then_some(()));
    // Of level 2: it would not understand.
    let mut old = tls_connect(port);
    old.write_all(&encode_frame(&(Hello::Control { name: "old".into(), password: String::new() }, 2u8, Login::default())).unwrap()).unwrap();

    let share = |token, kind| video(port, VideoReq::Share { token, kind });
    let watch = |token, id| video(port, VideoReq::Watch { token, id });
    assert!(share([1; 16], VideoKind::Screen).is_err());
    let mut screen = share(ali_token, VideoKind::Screen).unwrap();
    let info = started(&mut sara);
    assert_eq!((info.user, info.channel, info.kind), (ali_id, 0, VideoKind::Screen));
    assert_eq!(read_any::<VideoNote>(&mut screen).unwrap(), VideoNote::default(), "nobody watches yet");

    assert!(watch([1; 16], info.id).is_err());
    let mut eyes = watch(sara_token, info.id).unwrap();
    let note = noted(&mut screen, "she watches", |n| n.viewers == 1 && n.keys > 0);
    show(&mut screen, false, b"makes no sense alone");
    show(&mut screen, true, b"whole");
    show(&mut screen, false, b"change");
    assert_eq!(look(&mut eyes).unwrap(), (true, b"whole".to_vec()));
    assert_eq!(look(&mut eyes).unwrap(), (false, b"change".to_vec()));
    noted(&mut screen, "all arrived", |n| n.arrived == 3);

    // Somebody who comes later is told, and gets a whole picture without waiting.
    let (mut late, _, late_token) = enter(port, "late", &Login::default()).unwrap();
    assert_eq!(started(&mut late), info);
    let mut late_eyes = watch(late_token, info.id).unwrap();
    noted(&mut screen, "a whole one is needed", |n| n.viewers == 2 && n.keys > note.keys);
    show(&mut screen, false, b"for sara");
    assert_eq!(look(&mut eyes).unwrap().1, b"for sara");
    show(&mut screen, true, b"for both");
    assert_eq!(look(&mut late_eyes).unwrap().1, b"for both");
    assert_eq!(look(&mut eyes).unwrap().1, b"for both");

    // Leaving the channel ends watching, and it can't be watched from outside.
    say(&mut late, ClientMsg::Join { channel: 1 });
    assert_eq!(look(&mut late_eyes), None);
    noted(&mut screen, "one left", |n| n.viewers == 1);
    assert!(watch(late_token, info.id).is_err());
    say(&mut late, ClientMsg::Join { channel: 0 });
    assert_eq!(started(&mut late), info);
    // A camera besides it; the same thing again replaces the first.
    let camera = share(ali_token, VideoKind::Camera).unwrap();
    let second = started(&mut late);
    assert_eq!(second.kind, VideoKind::Camera);
    drop(camera);
    ended(&mut late, second.id);
    let mut again = share(ali_token, VideoKind::Screen).unwrap();
    ended(&mut late, info.id);
    let info = started(&mut late);
    assert_eq!(look(&mut eyes), None);

    // Whoever shares leaves the channel.
    let mut eyes = watch(late_token, info.id).unwrap();
    say(&mut ali, ClientMsg::Join { channel: 2 });
    ended(&mut late, info.id);
    assert_eq!(look(&mut eyes), None);
    while read_any::<VideoNote>(&mut again).is_some() {}
    // Or loses the connection.
    let _third = share(ali_token, VideoKind::Screen).unwrap();
    say(&mut late, ClientMsg::Join { channel: 2 });
    let info = started(&mut late);
    drop(ali);
    ended(&mut late, info.id);

    // The old client heard of none of it.
    old.sock.set_read_timeout(Some(Duration::from_millis(300))).unwrap();
    while let Some(m) = read_any::<ServerMsg>(&mut old) {
        assert!(!matches!(m, ServerMsg::Video { .. } | ServerMsg::ShareStarted(_) | ServerMsg::ShareEnded(_)), "{m:?}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_operator_can_turn_sharing_off() {
    let (port, dir) = (27_896, temp("novideo"));
    let _server = serve(port, &dir, &["--open", "--video-kbps", "0"]);
    let (mut ali, _, token) = enter(port, "ali", &Login::default()).unwrap();
    assert!(video(port, VideoReq::Share { token, kind: VideoKind::Screen }).unwrap_err().contains("turned off"));
    say(&mut ali, ClientMsg::Ping(1));
    loop {
        match read_msg(&mut ali) {
            ServerMsg::Pong(1) => break,
            ServerMsg::Video { .. } => panic!("offered"),
            _ => {}
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn who_is_slow_holds_up_nobody_and_goes_on_with_a_whole_picture() {
    let (port, dir) = (27_897, temp("slowvideo"));
    let _server = serve(port, &dir, &["--open", "--video-kbps", "1000000"]);
    let ((_ali, _, a), (_sara, _, s), (_omid, _, o)) = (enter(port, "ali", &Login::default()).unwrap(), enter(port, "sara", &Login::default()).unwrap(), enter(port, "omid", &Login::default()).unwrap());
    let mut screen = video(port, VideoReq::Share { token: a, kind: VideoKind::Screen }).unwrap();
    let mut fast = video(port, VideoReq::Watch { token: s, id: 1 }).unwrap();
    let mut slow = video(port, VideoReq::Watch { token: o, id: 1 }).unwrap();
    noted(&mut screen, "both", |n| n.viewers == 2);
    // 200 pictures of 100 KB; omid looks at none for now.
    let picture = |n: u32| [n.to_le_bytes().to_vec(), vec![7; 100_000]].concat();
    let number = |p: &[u8]| u32::from_le_bytes(p[..4].try_into().unwrap());
    let started = std::time::Instant::now();
    for n in 0..200 {
        show(&mut screen, n == 0, &picture(n));
        assert_eq!(number(&look(&mut fast).unwrap().1), n, "all of them, in order");
    }
    let took = started.elapsed();
    assert!(took < Duration::from_secs(8), "held up: {took:?}");
    let before = noted(&mut screen, "all arrived", |n| n.arrived == 200).keys;
    // He sees what was already on the way, and then has to be sent a whole one.
    // That is 8 at most, and fewer where the system takes less at a time, like macOS.
    slow.sock.set_read_timeout(Some(Duration::from_secs(1))).unwrap();
    let mut seen = Vec::new();
    while let Some((key, p)) = look(&mut slow) {
        assert_eq!(key, seen.is_empty());
        seen.push(number(&p));
    }
    slow.sock.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
    assert!((1..=8).contains(&seen.len()), "{seen:?}");
    assert_eq!(seen, (0..seen.len() as u32).collect::<Vec<_>>());
    noted(&mut screen, "a whole one is needed", |n| n.keys > before);
    show(&mut screen, false, &picture(200));
    show(&mut screen, true, &picture(201));
    let (key, p) = look(&mut slow).unwrap();
    assert!(key && number(&p) == 201);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn all_who_watch_share_one_limit() {
    let (port, dir) = (27_861, temp("totalvideo"));
    // A megabyte per second.
    let _server = serve(port, &dir, &["--open", "--video-kbps", "1000000", "--video-total-kbps", "8000"]);
    let ((_ali, _, a), (_sara, _, s), (_omid, _, o)) = (enter(port, "ali", &Login::default()).unwrap(), enter(port, "sara", &Login::default()).unwrap(), enter(port, "omid", &Login::default()).unwrap());
    let mut screen = video(port, VideoReq::Share { token: a, kind: VideoKind::Screen }).unwrap();
    let eyes = [s, o].map(|token| video(port, VideoReq::Watch { token, id: 1 }).unwrap());
    noted(&mut screen, "both", |n| n.viewers == 2);
    let started = std::time::Instant::now();
    let seen = eyes.map(|mut e| std::thread::spawn(move || (0..30).map(|_| look(&mut e).expect("a picture").1.len()).sum::<usize>()));
    for n in 0..30 {
        show(&mut screen, n == 0, &[7; 100_000]);
        noted(&mut screen, "it arrived", |note| note.arrived > n);
    }
    let seen = seen.map(|t| t.join().unwrap());
    // Six megabytes in all, the first of them at once.
    let took = started.elapsed();
    assert_eq!(seen, [3_000_000; 2], "nobody misses any");
    assert!(took > Duration::from_millis(4500) && took < Duration::from_secs(9), "{took:?}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn only_so_many_can_watch_within_the_limit() {
    let (port, dir) = (27_862, temp("fewviewers"));
    let _server = serve(port, &dir, &["--open", "--video-total-kbps", "200"]);
    let ((_ali, _, a), (_sara, _, s), (_omid, _, o)) = (enter(port, "ali", &Login::default()).unwrap(), enter(port, "sara", &Login::default()).unwrap(), enter(port, "omid", &Login::default()).unwrap());
    let mut screen = video(port, VideoReq::Share { token: a, kind: VideoKind::Screen }).unwrap();
    let watch = |token| video(port, VideoReq::Watch { token, id: 1 });
    let first = watch(s).unwrap();
    assert!(watch(o).unwrap_err().contains("too many"));
    let again = watch(s).expect("the same person again");
    drop((first, again));
    noted(&mut screen, "nobody", |n| n.viewers == 0);
    watch(o).expect("there is room now");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_full_server_says_so_and_still_lets_admins_in() {
    let (port, dir) = (27_863, temp("full"));
    let _server = serve(port, &dir, &["--open", "--max-users", "2"]);
    let key = std::fs::read_to_string(dir.join("tls/admin-key")).unwrap();
    let (mut boss, ..) = enter(port, "boss", &Login::default()).unwrap();
    register(&mut boss, "correct horse");
    use_key(&mut boss, &key).unwrap();
    drop(boss);
    std::thread::sleep(Duration::from_millis(300));
    let (_ali, _, token) = enter(port, "ali", &Login::default()).unwrap();
    let (sara, ..) = enter(port, "sara", &Login::default()).unwrap();
    assert_eq!(enter(port, "omid", &Login::default()).unwrap_err(), "the server is full");
    enter(port, "ali", &Login { resume: Some(token), ..Default::default() }).expect("only comes back");
    let (boss, ..) = enter(port, "boss", &with_secret("correct horse")).expect("an admin");
    drop((sara, boss));
    let end = std::time::Instant::now() + Duration::from_secs(5);
    while enter(port, "omid", &Login::default()).is_err() {
        assert!(std::time::Instant::now() < end, "still full");
        std::thread::sleep(Duration::from_millis(100));
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_end_of_a_picture_does_not_wait_for_the_next() {
    let (port, dir) = (27_899, temp("wholevideo"));
    let _server = serve(port, &dir, &["--open", "--video-kbps", "1000000"]);
    let ((_ali, _, a), (_sara, _, s)) = (enter(port, "ali", &Login::default()).unwrap(), enter(port, "sara", &Login::default()).unwrap());
    let mut screen = video(port, VideoReq::Share { token: a, kind: VideoKind::Screen }).unwrap();
    let mut viewer = video(port, VideoReq::Watch { token: s, id: 1 }).unwrap();
    noted(&mut screen, "sara", |n| n.viewers == 1);
    // More than the system takes at once, while she reads nothing yet.
    show(&mut screen, true, &vec![7; 3_900_000]);
    noted(&mut screen, "arrived", |n| n.arrived == 1);
    std::thread::sleep(Duration::from_millis(500));
    let started = std::time::Instant::now();
    assert_eq!(look(&mut viewer).expect("all of it").1.len(), 3_900_000);
    assert!(started.elapsed() < Duration::from_secs(2), "{:?}", started.elapsed());
    let _ = std::fs::remove_dir_all(&dir);
}

/// How late voice packets are, sorted; none may be missing.
fn delays(from: &Cl, to: &mut Cl, first: u64, count: u64) -> Vec<Duration> {
    let (mut pkt, mut buf, mut late) = (Vec::new(), [0u8; 1500], Vec::new());
    for n in first..first + count {
        let sent = std::time::Instant::now();
        from.cipher.seal_c2s(from.id, n, &[5; 80], from.short, &mut pkt);
        from.udp.send(&pkt).unwrap();
        let len = to.udp.recv(&mut buf).expect("a voice packet was lost");
        assert_eq!(hear(&mut to.ears, &to.cipher, &mut buf[..len]).unwrap().1 % (1 << 16), n);
        late.push(sent.elapsed());
        std::thread::sleep(Duration::from_millis(20).saturating_sub(sent.elapsed()));
    }
    late.sort();
    late
}

#[test]
fn voice_goes_on_beside_a_share() {
    let (port, dir) = (27_898, temp("voicevideo"));
    let _server = serve(port, &dir, &["--open", "--video-kbps", "1000000"]);
    let (ali, mut sara) = (login(port, "ali", true), login(port, "sara", true));
    let alone = delays(&ali, &mut sara, 10, 100);
    let mut screen = video(port, VideoReq::Share { token: ali.token, kind: VideoKind::Screen }).unwrap();
    for _ in 0..4 {
        let mut watch = video(port, VideoReq::Watch { token: sara.token, id: 1 }).unwrap();
        std::thread::spawn(move || while look(&mut watch).is_some() {});
    }
    // 24 Mbit/s, several times what the app sends at most.
    std::thread::spawn(move || {
        for n in 0..300 {
            show(&mut screen, n % 30 == 0, &[9; 100_000]);
            std::thread::sleep(Duration::from_millis(33));
        }
    });
    std::thread::sleep(Duration::from_millis(500));
    let beside = delays(&ali, &mut sara, 200, 200);
    let at = |d: &[Duration], percent: usize| d[(d.len() * percent / 100).min(d.len() - 1)];
    println!("voice alone: {:?}, {:?}; beside a share: {:?}, {:?} (half, 95 %)", at(&alone, 50), at(&alone, 95), at(&beside, 50), at(&beside, 95));
    assert!(at(&beside, 95) < Duration::from_millis(20), "{:?}", at(&beside, 95));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn messages_can_be_changed_and_found_and_outlive_a_restart() {
    let (port, dir) = (27_971, temp("changes"));
    let args = ["--open", "--channels", "Lobby,Games", "--history", "3"];
    let server = serve(port, &dir, &args);
    let key = std::fs::read_to_string(dir.join("tls/admin-key")).unwrap();
    let (mut ali, _, ali_token) = enter(port, "ali", &Login::default()).unwrap();
    register(&mut ali, "correct horse");
    let (mut sara, _, sara_token) = enter(port, "sara", &Login::default()).unwrap();
    let (mut old, _) = login_as(port, "");
    let said = |s: &mut Tls| next(s, |m| if let ServerMsg::Said { line, .. } = m { Some(line) } else { None });
    let changed = |s: &mut Tls| next(s, |m| if let ServerMsg::Changed { id, change, .. } = m { Some((id, change)) } else { None });

    say(&mut ali, ClientMsg::Chat { text: "سلام".into() });
    let (mine, theirs) = (said(&mut ali), said(&mut sara));
    assert!(mine.ours && !theirs.ours && mine.id == theirs.id);
    // Only who wrote it may change it, and everybody may react.
    say(&mut sara, ClientMsg::EditLine { id: mine.id, text: "no".into() });
    assert!(error(&mut sara).contains("not allowed"));
    say(&mut sara, ClientMsg::DropLine(mine.id));
    assert!(error(&mut sara).contains("not allowed"));
    say(&mut ali, ClientMsg::EditLine { id: mine.id, text: "سلام علی".into() });
    assert_eq!(changed(&mut sara), (mine.id, Change::Text("سلام علی".into())));
    say(&mut sara, ClientMsg::React { id: mine.id, emoji: "not one".into(), on: true });
    say(&mut sara, ClientMsg::React { id: mine.id, emoji: "👍".into(), on: true });
    let thumb = |by: &[&str]| vec![Reaction { emoji: "👍".into(), by: by.iter().map(|n| n.to_string()).collect() }];
    assert_eq!(changed(&mut sara), (mine.id, Change::Reactions(thumb(&["sara"]))));
    // An old client is told nothing of that, which would end its connection.
    say(&mut old, ClientMsg::Ping(1));
    loop {
        match read_msg(&mut old) {
            ServerMsg::Pong(_) => break,
            ServerMsg::UserJoined(_) | ServerMsg::Chat { .. } => {}
            m => panic!("an old client was sent {m:?}"),
        }
    }

    // Older ones than are shown are found.
    for i in 0..5 {
        say(&mut ali, ClientMsg::Chat { text: format!("number {i}") });
    }
    say(&mut sara, ClientMsg::Search { text: "علي".into(), before: None });
    let found = |s: &mut Tls| next(s, |m| if let ServerMsg::Found { lines, more, .. } = m { Some((lines, more)) } else { None });
    let (lines, more) = found(&mut sara);
    assert_eq!((lines.len(), lines[0].text.as_str(), lines[0].edited, more), (1, "سلام علی", true, false));
    say(&mut sara, ClientMsg::Around(mine.id));
    let around = next(&mut sara, |m| if let ServerMsg::Around { lines, .. } = m { Some(lines) } else { None });
    assert_eq!(around.iter().map(|l| l.text.as_str()).take(2).collect::<Vec<_>>(), ["سلام علی", "number 0"]);

    // Files: with who shared them, deleted by them or by those who look after the server.
    assert!(upload(port, ali_token, b"one") && upload(port, sara_token, b"two"));
    let files: Vec<_> = (0..2).map(|_| next(&mut ali, |m| if let ServerMsg::Said { line, .. } = m { line.file.map(|f| (line.id, f)) } else { None })).collect();
    say(&mut sara, ClientMsg::DropFile(files[0].1.id));
    assert!(error(&mut sara).contains("not allowed"));
    drop(server);

    let _server = serve(port, &dir, &args);
    let list = |s: &mut Tls| next(s, |m| if let ServerMsg::Files(f) = m { Some(f) } else { None });
    let lines = |s: &mut Tls| next(s, |m| if let ServerMsg::Lines { lines, .. } = m { Some(lines) } else { None });
    let account = Login { account: Some("correct horse".into()), ..Default::default() };
    let (mut ali, ..) = enter(port, "ali", &account).unwrap();
    let kept = list(&mut ali);
    assert_eq!(kept.iter().map(|f| (f.by.as_str(), f.ours)).collect::<Vec<_>>(), [("ali", true), ("sara", false)]);
    let shown = lines(&mut ali);
    assert_eq!(shown.len(), 3);
    assert_eq!((shown[1].id, shown[1].ours, shown[2].ours), (files[0].0, true, false));
    // Somebody else with the name of who had no account.
    let (mut sara, ..) = enter(port, "sara", &Login::default()).unwrap();
    assert!(list(&mut sara).iter().all(|f| !f.ours) && lines(&mut sara).iter().all(|l| !l.ours));
    say(&mut sara, ClientMsg::DropLine(files[1].0));
    assert!(error(&mut sara).contains("not allowed"));
    std::thread::sleep(Duration::from_secs(1));
    say(&mut ali, ClientMsg::DropLine(files[1].0));
    assert!(error(&mut ali).contains("not allowed"));
    use_key(&mut ali, &key).unwrap();
    let gone = |s: &mut Tls| next(s, |m| if let ServerMsg::FilesGone(f) = m { Some(f) } else { None });
    let on_disk = |id| dir.join(format!("{id}.bin")).exists();
    let (mine, theirs) = (files[0].1.id, files[1].1.id);
    assert!(on_disk(mine) && on_disk(theirs));
    // The message with it, or the file with its message.
    say(&mut ali, ClientMsg::DropLine(files[1].0));
    assert_eq!((changed(&mut sara), gone(&mut sara)), ((files[1].0, Change::Gone), vec![theirs]));
    say(&mut ali, ClientMsg::DropFile(mine));
    assert_eq!((changed(&mut sara), gone(&mut sara)), ((files[0].0, Change::Gone), vec![mine]));
    let end = std::time::Instant::now() + Duration::from_secs(3);
    while on_disk(mine) || on_disk(theirs) {
        assert!(std::time::Instant::now() < end, "still on the disk");
        std::thread::sleep(Duration::from_millis(10));
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn channels_go_inside_others() {
    let (port, dir) = (27_972, temp("tree"));
    let args = ["--open", "--channels", "Lobby,Games,Music"];
    let server = serve(port, &dir, &args);
    let key = std::fs::read_to_string(dir.join("tls/admin-key")).unwrap();
    let (mut ali, ali_id, token) = enter(port, "ali", &Login::default()).unwrap();
    register(&mut ali, "correct horse");
    use_key(&mut ali, &key).unwrap();
    // One of the version before.
    let mut old = tls_connect(port);
    let hello = Hello::Control { name: "old".into(), password: String::new() };
    old.write_all(&encode_frame(&(hello, 3u8, Login::default())).unwrap()).unwrap();
    let put = |s: &mut Tls, id, name: &str, parent| say(s, ClientMsg::PutChannel { id, name: name.into(), access: Access::Everyone, parent });
    let tree = |s: &mut Tls| next(s, |m| if let ServerMsg::Tree(t) = m { Some(t.into_iter().map(|b| (b.channel.id, b.parent)).collect::<Vec<_>>()) } else { None });

    put(&mut ali, None, "Chess", Some(1));
    assert_eq!(std::iter::repeat_with(|| tree(&mut ali)).find(|t| t.len() == 4).unwrap(), [(0, None), (1, None), (3, Some(1)), (2, None)]);
    put(&mut ali, Some(2), "Music", Some(3));
    assert_eq!(tree(&mut ali), [(0, None), (1, None), (3, Some(1)), (2, Some(3))]);
    for (id, parent) in [(1, 2), (1, 1), (0, 1), (2, 77)] {
        put(&mut ali, Some(id), "x", Some(parent));
        error(&mut ali);
    }
    // Not faster than the server lets anybody send.
    std::thread::sleep(Duration::from_secs(3));
    // An older client that edits one leaves it where it is.
    say(&mut ali, ClientMsg::EditChannel { id: 2, name: "Songs".into(), access: Access::Everyone });
    assert_eq!(tree(&mut ali)[3], (2, Some(3)));
    let names = |s: &mut Tls| next(s, |m| if let ServerMsg::Channels(c) = m { c.iter().any(|c| c.name == "Songs").then_some(c.len()) } else { None });
    assert_eq!(names(&mut old), 4);

    // Deleting one deletes those inside, with their files.
    say(&mut ali, ClientMsg::Join { channel: 2 });
    let moved = |s: &mut Tls, to| next(s, |m| matches!(m, ServerMsg::UserMoved { user, channel } if user == ali_id && channel == to).then_some(()));
    moved(&mut ali, 2);
    assert!(upload(port, token, b"song"));
    next(&mut ali, |m| matches!(m, ServerMsg::Said { .. }).then_some(()));
    drop(server);
    let _server = serve(port, &dir, &args);
    let account = Login { account: Some("correct horse".into()), ..Default::default() };
    let (mut ali, ..) = enter(port, "ali", &account).unwrap();
    say(&mut ali, ClientMsg::DropChannel(1));
    next(&mut ali, |m| matches!(m, ServerMsg::FilesGone(f) if f.len() == 1).then_some(()));
    assert_eq!(tree(&mut ali), [(0, None)]);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A tone as a WAV file.
fn tone(secs: u32) -> Vec<u8> {
    const RATE: u32 = 48_000;
    let pcm: Vec<u8> = (0..RATE * secs).flat_map(|i| (((std::f32::consts::TAU * 440.0 * i as f32 / RATE as f32).sin() * 9000.0) as i16).to_le_bytes()).collect();
    let mut w = b"RIFF".to_vec();
    w.extend((36 + pcm.len() as u32).to_le_bytes());
    w.extend(b"WAVEfmt ");
    w.extend(16u32.to_le_bytes());
    w.extend([1, 0, 1, 0]);
    w.extend(RATE.to_le_bytes());
    w.extend((RATE * 2).to_le_bytes());
    w.extend([2, 0, 16, 0]);
    w.extend(b"data");
    w.extend((pcm.len() as u32).to_le_bytes());
    w.extend(pcm);
    w
}

/// Shares a file in the channel of `s`, and returns its id.
fn share(s: &mut Tls, port: u16, token: [u8; 16], name: &str, body: &[u8]) -> u64 {
    let mut to = tls_connect(port);
    to.write_all(&encode_frame(&Hello::File(FileReq::Upload { token, name: name.into(), size: body.len() as u64 })).unwrap()).unwrap();
    assert!(!matches!(read_resp(&mut to), FileResp::Err(_)));
    to.write_all(body).unwrap();
    assert!(matches!(read_resp(&mut to), FileResp::Ok { .. }));
    next(s, |m| if let ServerMsg::Said { line, .. } = m { line.file } else { None }).id
}

/// What the bot does, once it is as wanted.
fn bot(s: &mut Tls, ok: impl Fn(&Music) -> bool) -> Music {
    next(s, |m| if let ServerMsg::Music(Some(m)) = m { Some(m).filter(&ok) } else { None })
}

/// Whether the key "plan" has music at the stand-in for VoiceTeam.
static PLAN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// Whether something in front of VoiceTeam refuses everybody with that key.
static WALL: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// What the owner of the server with the key "site" wants on the website, and what that server said it does.
static ORDERS: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());
static REPORTS: std::sync::Mutex<Vec<serde_json::Value>> = std::sync::Mutex::new(Vec::new());

/// Stands in for VoiceTeam: it lets the key "good" have music, and finds one song.
fn voiceteam() -> String {
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let home = format!("http://{}/music", l.local_addr().unwrap());
    std::thread::spawn(move || {
        for mut s in l.incoming().flatten() {
            let mut asked = Vec::new();
            let mut buf = [0; 1024];
            while !asked.windows(4).any(|w| w == b"\r\n\r\n") {
                match std::io::Read::read(&mut s, &mut buf) {
                    Ok(n @ 1..) => asked.extend(&buf[..n]),
                    _ => break,
                }
            }
            let head = asked.windows(4).position(|w| w == b"\r\n\r\n").map_or(asked.len(), |i| i + 4);
            let mut sent = asked.split_off(head);
            let asked = String::from_utf8_lossy(&asked).to_lowercase();
            let site = asked.contains("authorization: bearer site\r\n");
            if site && asked.starts_with("post /panel ") {
                let size: usize = asked.lines().find_map(|l| l.strip_prefix("content-length: ")).unwrap().parse().unwrap();
                while sent.len() < size {
                    let n = std::io::Read::read(&mut s, &mut buf).unwrap();
                    sent.extend(&buf[..n]);
                }
                REPORTS.lock().unwrap().push(serde_json::from_slice(&sent).unwrap());
            }
            if site && asked.starts_with("get /panel/c11b ") {
                let clip = tone(1);
                let _ = std::io::Write::write_all(&mut s, format!("HTTP/1.1 200 OK\r\ncontent-length: {}\r\nconnection: close\r\n\r\n", clip.len()).as_bytes());
                let _ = std::io::Write::write_all(&mut s, &clip);
                continue;
            }
            let (status, body): (_, String) = match asked.lines().next().unwrap_or_default() {
                _ if !asked.contains("x-duskhope-client: ") => ("503 Service Unavailable", "Coming soon".into()),
                _ if asked.contains("bearer plan\r\n") && WALL.load(std::sync::atomic::Ordering::Relaxed) => ("403 Forbidden", "<html>".into()),
                l if site && l.starts_with("get /panel ") => {
                    let all = std::mem::take(&mut *ORDERS.lock().unwrap());
                    ("200 OK", format!(r#"{{"orders":[{}]}}"#, all.join(",")))
                }
                _ if site => ("200 OK", "{}".into()),
                _ if !(asked.contains("authorization: bearer good\r\n") || PLAN.load(std::sync::atomic::Ordering::Relaxed) && asked.contains("authorization: bearer plan\r\n")) => ("403 Forbidden", r#"{"error":"noMusic"}"#.into()),
                l if l.contains("?q=") => ("200 OK", r#"{"songs":[{"title":"Found","artist":"Somebody","seconds":200,"id":"v1.abc"},{"title":"Elsewhere","id":"https://example.com/a.mp3"}]}"#.into()),
                l if l.contains("/v1.abc") => ("200 OK", r#"{"url":"https://127.0.0.1/a.mp3"}"#.into()),
                _ => ("200 OK", "{}".into()),
            };
            let _ = std::io::Write::write_all(&mut s, format!("HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len()).as_bytes());
        }
    });
    home
}

/// What it does after this, which is not one of the answers to what was asked before.
fn bot_now(s: &mut Tls, ask: Ask) -> Music {
    say(s, ClientMsg::Ping(99));
    next(s, |m| matches!(m, ServerMsg::Pong(99)).then_some(()));
    say(s, ClientMsg::Music(ask));
    bot(s, |_| true)
}

#[test]
fn the_bot_plays_what_djs_want_and_everybody_hears_it() {
    let (port, dir) = (27_901, temp("music"));
    std::env::set_var("DUSKHOPE_MUSIC_HOME", voiceteam());
    let status = dir.join("status");
    let _g = serve(port, &dir, &["--open", "--channels", "Lobby,Games", "--status-file", status.to_str().unwrap(), "--music-key", "good"]);
    let ask = |s: &mut Tls, a: Ask| say(s, ClientMsg::Music(a));
    let song = |id, title: &str| Wanted { title: title.into(), artist: String::new(), secs: None, source: Source::File(id) };

    let (mut boss, boss_id, token) = enter(port, "boss", &Login::default()).unwrap();
    register(&mut boss, "correct horse");
    use_key(&mut boss, std::fs::read_to_string(dir.join("tls/admin-key")).unwrap().trim()).unwrap();
    let first = share(&mut boss, port, token, "one.wav", &tone(3));
    let second = share(&mut boss, port, token, "two.wav", &tone(20));
    let words = share(&mut boss, port, token, "words.txt", b"no music at all");

    // Also an admin is no DJ until they say so.
    ask(&mut boss, Ask::Come);
    error(&mut boss);
    say(&mut boss, ClientMsg::SetDj { account: "nobody".into(), on: true });
    error(&mut boss);
    say(&mut boss, ClientMsg::SetDj { account: "Boss".into(), on: true });
    let shelf = next(&mut boss, |m| if let ServerMsg::MusicShelf(s) = m { Some(s) } else { None });
    assert_eq!(shelf, Shelf::default());
    assert_eq!(next(&mut boss, |m| if let ServerMsg::Djs(d) = m { Some(d) } else { None }), ["boss"]);

    // Somebody with an app from before the bot, who hears it all the same.
    let mut old = login(port, "old", true);
    let (mut guest, ..) = enter(port, "guest", &Login::default()).unwrap();
    assert_eq!(next(&mut guest, |m| if let ServerMsg::UserDj { user, dj } = m { Some((user, dj)) } else { None }), (boss_id, true));
    assert!(next(&mut guest, |m| if let ServerMsg::Music(m) = m { Some(m) } else { None }).is_none());
    ask(&mut guest, Ask::Come);
    error(&mut guest);
    say(&mut guest, ClientMsg::SetDj { account: "boss".into(), on: false });
    error(&mut guest);

    ask(&mut boss, Ask::Add { songs: vec![song(first, "One"), song(words, "Words"), song(second, "Two")], now: false });
    let m = bot(&mut boss, |m| m.phase == Phase::Playing);
    assert_eq!(m.songs.iter().map(|s| (s.title.as_str(), s.by.as_str())).collect::<Vec<_>>(), [("One", "boss"), ("Words", "boss"), ("Two", "boss")]);
    assert_eq!((m.now, m.songs[0].secs), (Some(m.songs[0].id), Some(3)));
    assert_eq!(bot(&mut guest, |m| m.phase == Phase::Playing).user, m.user);

    // The sound, in time and without gaps.
    let heard = |c: &mut Cl, count: usize| {
        let mut buf = [0; 1500];
        let mut seqs = Vec::new();
        while seqs.len() < count {
            let n = c.udp.recv(&mut buf).expect("music");
            if let Some((from, seq, opus)) = hear(&mut c.ears, &c.cipher, &mut buf[..n]) {
                assert_eq!(from, m.user);
                assert!(opus.len() > 20);
                seqs.push(seq);
            }
        }
        seqs
    };
    let started = std::time::Instant::now();
    let seqs = heard(&mut old, 50);
    assert!(started.elapsed() > Duration::from_millis(500), "too fast: {:?}", started.elapsed());
    assert!(seqs.windows(2).all(|w| w[1] == w[0] + 1), "{seqs:?}");

    // It counts as nobody, so an update need not wait for it.
    assert_eq!(std::fs::read_to_string(&status).unwrap(), "3");

    // Pause, another place, and on.
    ask(&mut boss, Ask::Pause(true));
    let paused = bot(&mut boss, |m| m.phase == Phase::Paused).at_ms;
    assert!(paused >= 500, "{paused}");
    ask(&mut boss, Ask::Seek { ms: 2500 });
    assert_eq!(bot(&mut boss, |m| m.at_ms >= 2000).at_ms, 2000, "never behind the last second");
    ask(&mut boss, Ask::Pause(false));
    // What is no music is left out, and it says so.
    let m = bot(&mut boss, |m| m.phase == Phase::Playing && m.now == Some(m.songs[2].id));
    assert_eq!(m.failed.unwrap().0, "Words");
    ask(&mut boss, Ask::Back);
    bot(&mut boss, |m| m.now == Some(m.songs[1].id));
    bot(&mut boss, |m| m.phase == Phase::Playing && m.now == Some(m.songs[2].id));

    // Nobody clicks faster than the server allows.
    let breathe = || std::thread::sleep(Duration::from_millis(2500));
    breathe();
    // What it can't get, and nobody may make it try.
    for link in ["http://example.com/a.mp3", "file:///etc/passwd"] {
        ask(&mut boss, Ask::Add { songs: vec![Wanted { source: Source::Link(link.into()), ..song(0, "x") }], now: true });
        error(&mut boss);
    }

    // It can be stopped before it has begun, and then waits.
    let two = bot_now(&mut boss, Ask::Shuffle(false)).songs[2].id;
    ask(&mut boss, Ask::Play(two));
    ask(&mut boss, Ask::Pause(true));
    bot(&mut boss, |m| m.now == Some(two) && m.phase == Phase::Paused);
    std::thread::sleep(Duration::from_millis(1000));
    assert_eq!(bot_now(&mut boss, Ask::Shuffle(false)).phase, Phase::Paused);
    ask(&mut boss, Ask::Pause(false));
    bot(&mut boss, |m| m.phase == Phase::Playing);

    breathe();
    // Moving it is for DJs, and it goes on in the other channel.
    let games = 1;
    say(&mut boss, ClientMsg::Join { channel: games });
    ask(&mut boss, Ask::Come);
    assert_eq!(bot(&mut boss, |m| m.channel == games && m.phase == Phase::Playing).songs.len(), 3);

    // Whoever is alone with it and leaves, stops it for so long.
    say(&mut boss, ClientMsg::Join { channel: 0 });
    bot(&mut boss, |m| m.phase == Phase::Alone);
    say(&mut guest, ClientMsg::Join { channel: games });
    bot(&mut guest, |m| m.phase == Phase::Playing);

    breathe();
    // What VoiceTeam finds, and only from there. This song can't be had: it leads into our own network.
    ask(&mut boss, Ask::Find("  some\nsong ".into()));
    let (text, songs) = next(&mut boss, |m| if let ServerMsg::SongsFound { text, songs } = m { Some((text, songs.unwrap())) } else { None });
    assert_eq!((text.as_str(), songs.len(), songs[0].title.as_str(), songs[0].secs), ("some song", 1, "Found", Some(200)));
    ask(&mut boss, Ask::Add { songs, now: true });
    // It was the last one, so nothing plays until somebody wants to.
    let m = bot(&mut boss, |m| m.phase == Phase::Idle && m.failed.as_ref().is_some_and(|f| f.0 == "Found"));
    assert_eq!(m.failed.unwrap().1, "the song could not be downloaded");
    let id = |title: &str| m.songs.iter().find(|s| s.title == title).unwrap().id;
    let left_out = id("Found");
    ask(&mut boss, Ask::Play(id("Two")));
    bot(&mut boss, |m| m.phase == Phase::Playing);
    ask(&mut boss, Ask::Remove(left_out));

    breathe();
    // Lists outlive the bot.
    ask(&mut boss, Ask::Keep(" Night ".into()));
    let lists = next(&mut boss, |m| if let ServerMsg::MusicShelf(s) = m { Some(s.lists) } else { None });
    assert_eq!(lists, [ListInfo { name: "Night".into(), songs: 3 }]);
    ask(&mut boss, Ask::Leave);
    next(&mut guest, |m| matches!(m, ServerMsg::Music(None)).then_some(()));
    ask(&mut boss, Ask::AddList("Night".into()));
    assert_eq!(bot(&mut boss, |m| m.phase == Phase::Playing).channel, 0);

    // Without the account nobody is a DJ.
    say(&mut boss, ClientMsg::SetDj { account: "boss".into(), on: false });
    assert_eq!(next(&mut guest, |m| if let ServerMsg::UserDj { user, dj } = m { Some((user, dj)) } else { None }), (boss_id, false));
    ask(&mut boss, Ask::Leave);
    error(&mut boss);
    drop(old);
    let _ = std::fs::remove_dir_all(&dir);
}

/// The panel on the website and the one in the app are about the same bot.
#[test]
fn the_owner_steers_the_same_bot_on_the_website() {
    let (port, dir) = (27_906, temp("site-music"));
    std::env::set_var("DUSKHOPE_MUSIC_HOME", voiceteam());
    let _g = serve(port, &dir, &["--open", "--channels", "Lobby,Games", "--music-key", "site"]);
    let order = |o: &str| ORDERS.lock().unwrap().push(o.into());
    // The last thing that it said, once it is as wanted.
    let report = |what: &str, ok: &dyn Fn(&serde_json::Value) -> bool| {
        let end = std::time::Instant::now() + Duration::from_secs(10);
        loop {
            if let Some(r) = REPORTS.lock().unwrap().iter().rev().find(|r| ok(r)) {
                return r.clone();
            }
            assert!(std::time::Instant::now() < end, "{what}: {:?}", REPORTS.lock().unwrap().last());
            std::thread::sleep(Duration::from_millis(30));
        }
    };
    let (mut boss, _, token) = enter(port, "boss", &Login::default()).unwrap();
    register(&mut boss, "correct horse");
    use_key(&mut boss, std::fs::read_to_string(dir.join("tls/admin-key")).unwrap().trim()).unwrap();
    say(&mut boss, ClientMsg::SetDj { account: "boss".into(), on: true });
    let long = share(&mut boss, port, token, "long.wav", &tone(20));
    report("it forgets what was before", &|r| r["music"].is_null());

    // Nothing comes of what is for a bot that is not there, or of what nobody knows yet.
    order(r#"{"ask":"Next"}"#);
    order(r#"{"dance":true}"#);
    order(r#"{"join":0}"#);
    order(r#"{"listen":true}"#);
    let m = bot(&mut boss, |m| m.channel == 0);
    assert_eq!(m.phase, Phase::Idle);
    report("it is there", &|r| r["music"]["phase"] == "Idle" && r["listen"] == true);

    // A DJ plays a song in the app, and the website shows it.
    say(&mut boss, ClientMsg::Music(Ask::Add { songs: vec![Wanted { title: "Long".into(), artist: String::new(), secs: None, source: Source::File(long) }], now: false }));
    let r = report("the song", &|r| r["music"]["phase"] == "Playing");
    assert_eq!((&r["music"]["songs"][0]["title"], &r["music"]["songs"][0]["by"]), (&"Long".into(), &"boss".into()));
    // The owner stops it there, and the app shows that.
    order(r#"{"ask":{"Pause":true}}"#);
    bot(&mut boss, |m| m.phase == Phase::Paused);
    order(r#"{"add":{"songs":[{"title":"Found","id":"v1.abc","seconds":200},{"title":"No","id":"../x"}],"now":false,"by":"Sara"}}"#);
    let m = bot(&mut boss, |m| m.songs.len() == 2);
    assert_eq!((m.songs[1].title.as_str(), m.songs[1].by.as_str(), m.phase), ("Found", "Sara", Phase::Paused));

    // A short sound is heard although the song waits, which then is where it was.
    let mut old = login(port, "old", true);
    order(r#"{"clip":"c11b"}"#);
    let mut buf = [0; 1500];
    let mut frames = 0;
    while frames < 40 {
        let n = old.udp.recv(&mut buf).expect("the short sound");
        frames += usize::from(hear(&mut old.ears, &old.cipher, &mut buf[..n]).is_some());
    }
    assert_eq!(bot(&mut boss, |_| true).at_ms, m.at_ms);

    // What people write to it goes to the website, and it answers.
    say(&mut boss, ClientMsg::Chat { text: "hello".into() });
    say(&mut boss, ClientMsg::Chat { text: "!now".into() });
    let r = report("the message", &|r| r["said"][0].is_object());
    assert_eq!(r["said"], serde_json::json!([{ "by": "boss", "text": "!now" }]));
    order(r#"{"say":"Long"}"#);
    let from = next(&mut boss, |s| if let ServerMsg::Said { from, line, .. } = s { (line.text == "Long").then_some(from) } else { None });
    assert_eq!(from, m.user);

    order(r#"{"join":1}"#);
    bot(&mut boss, |m| m.channel == 1);
    let before = REPORTS.lock().unwrap().len();
    order(r#"{"ask":"Leave"}"#);
    next(&mut boss, |m| matches!(m, ServerMsg::Music(None)).then_some(()));
    let end = std::time::Instant::now() + Duration::from_secs(5);
    while !REPORTS.lock().unwrap()[before..].iter().any(|r| r["music"].is_null()) {
        assert!(std::time::Instant::now() < end, "it said that it left");
        std::thread::sleep(Duration::from_millis(30));
    }
    drop(old);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn only_servers_of_voiceteam_have_music() {
    std::env::set_var("DUSKHOPE_MUSIC_HOME", voiceteam());
    for (port, more) in [(27_903, &["--open", "--channels", "Lobby", "--music-key", "made up"][..]), (27_904, &["--open", "--channels", "Lobby"])] {
        let dir = temp(&format!("no-music-{port}"));
        let _g = serve(port, &dir, more);
        std::thread::sleep(Duration::from_millis(500));
        let (mut boss, ..) = enter(port, "boss", &Login::default()).unwrap();
        register(&mut boss, "correct horse");
        use_key(&mut boss, std::fs::read_to_string(dir.join("tls/admin-key")).unwrap().trim()).unwrap();
        say(&mut boss, ClientMsg::SetDj { account: "boss".into(), on: true });
        say(&mut boss, ClientMsg::Music(Ask::Come));
        say(&mut boss, ClientMsg::Ping(7));
        next(&mut boss, |m| match m {
            ServerMsg::Pong(7) => Some(()),
            ServerMsg::Music(_) | ServerMsg::MusicShelf(_) => panic!("there is music on {port}"),
            _ => None,
        });
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[test]
fn music_comes_and_goes_with_the_plan() {
    let (port, dir) = (27_905, temp("plan"));
    std::env::set_var("DUSKHOPE_MUSIC_HOME", voiceteam());
    let _g = serve(port, &dir, &["--open", "--channels", "Lobby", "--music-key", "plan"]);
    let (mut boss, ..) = enter(port, "boss", &Login::default()).unwrap();
    register(&mut boss, "correct horse");
    use_key(&mut boss, std::fs::read_to_string(dir.join("tls/admin-key")).unwrap().trim()).unwrap();
    say(&mut boss, ClientMsg::SetDj { account: "boss".into(), on: true });
    say(&mut boss, ClientMsg::Music(Ask::Come));
    error(&mut boss);

    // Whoever is there already gets it, too.
    PLAN.store(true, std::sync::atomic::Ordering::Relaxed);
    assert!(next(&mut boss, |m| if let ServerMsg::Music(m) = m { Some(m) } else { None }).is_none());
    next(&mut boss, |m| matches!(m, ServerMsg::MusicShelf(_)).then_some(()));
    say(&mut boss, ClientMsg::Music(Ask::Come));
    bot(&mut boss, |m| m.phase == Phase::Idle);

    // Being kept from asking is no answer, so it stays.
    WALL.store(true, std::sync::atomic::Ordering::Relaxed);
    std::thread::sleep(Duration::from_secs(5));
    say(&mut boss, ClientMsg::Music(Ask::Shuffle(true)));
    bot(&mut boss, |m| m.shuffle);
    WALL.store(false, std::sync::atomic::Ordering::Relaxed);

    PLAN.store(false, std::sync::atomic::Ordering::Relaxed);
    next(&mut boss, |m| matches!(m, ServerMsg::Music(None)).then_some(()));
    say(&mut boss, ClientMsg::Music(Ask::Come));
    error(&mut boss);
    let _ = std::fs::remove_dir_all(&dir);
}

/// What the process that decodes a song answers: what it says about it, and how many samples come.
fn decode(args: &[&str], song: &[u8]) -> (bool, Option<(serde_json::Value, usize)>) {
    use std::process::Stdio;
    let dir = temp("decode");
    std::fs::write(dir.join("song"), song).unwrap();
    let file = std::fs::File::open(dir.join("song")).unwrap();
    std::fs::remove_dir_all(dir).unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_duskhope-server")).arg("decode-song").args(args).stdin(file).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().unwrap();
    let mut out = Vec::new();
    child.stdout.take().unwrap().read_to_end(&mut out).unwrap();
    let told = out.split_first_chunk::<4>().map(|(len, rest)| {
        let (head, sound) = rest.split_at(u32::from_le_bytes(*len) as usize);
        (serde_json::from_slice(head).unwrap(), sound.len() / 2)
    });
    (child.wait().unwrap().success(), told)
}

#[test]
fn songs_are_decoded_in_a_process_that_may_fail() {
    let song = tone(10);
    let (ok, told) = decode(&["0"], &song);
    let (about, samples) = told.unwrap();
    assert!(ok && samples.abs_diff(480_000) < 100, "{samples}");
    assert_eq!(about["ms"], 10_000);
    // From the middle, as loud as before.
    let gain = about["gain"].to_string();
    let (ok, told) = decode(&["6000", &gain], &song);
    assert!(ok && told.unwrap().1.abs_diff(192_000) < 100);
    for broken in [&b""[..], b"no music at all", &song[..30]] {
        assert!(matches!(decode(&["0"], broken), (false, None)));
    }
    // The end is missing: what is there plays.
    assert!(decode(&["0"], &song[..480_044]).1.unwrap().1.abs_diff(240_000) < 100);
}
