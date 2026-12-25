//! End-to-end: real server process, two raw clients, chat + voice relay + replay protection.

use std::{
    io::{Read, Write},
    net::{TcpStream, UdpSocket},
    sync::Arc,
    process::{Child, Command},
    time::Duration,
};

use duskhope_protocol::{
    decode_body, encode_frame, voice::VoiceCipher, ClientMsg, FileReq, FileResp, Hello, ServerMsg,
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

struct Cl {
    tcp: Tls,
    udp: UdpSocket,
    id: u32,
    cipher: VoiceCipher,
}

fn login(port: u16, name: &str) -> Cl {
    let mut tcp = tls_connect(port);
    tcp.write_all(&encode_frame(&Hello::Control { name: name.into(), password: String::new() }).unwrap()).unwrap();
    let ServerMsg::Welcome { user, voice_key, .. } = read_msg(&mut tcp) else { panic!("no welcome") };
    let udp = UdpSocket::bind("127.0.0.1:0").unwrap();
    udp.connect(("127.0.0.1", port)).unwrap();
    udp.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
    let cipher = VoiceCipher::new(&voice_key);
    // Register UDP address with a keep-alive and wait for the echo.
    let mut pkt = Vec::new();
    cipher.seal_c2s(user, 1, &[], &mut pkt);
    udp.send(&pkt).unwrap();
    let mut buf = [0u8; 1500];
    let n = udp.recv(&mut buf).unwrap();
    assert!(cipher.open_s2c(&mut buf[..n]).is_some());
    Cl { tcp, udp, id: user, cipher }
}

#[test]
fn chat_and_voice() {
    let port = 47_878;
    let dir = std::env::temp_dir().join("duskhope-e2e-files");
    let _g = Guard(
        Command::new(env!("CARGO_BIN_EXE_duskhope-server"))
            .args(["--open", "--bind", &format!("127.0.0.1:{port}"), "--files-dir", dir.to_str().unwrap(), "--tls-dir", dir.join("tls").to_str().unwrap()])
            .spawn()
            .unwrap(),
    );
    wait_for(port);

    let mut a = login(port, "alice");
    let mut b = login(port, "bob");

    // alice sees bob join
    assert!(matches!(read_msg(&mut a.tcp), ServerMsg::UserJoined(u) if u.name == "bob"));

    // Both in Lobby: voice from alice reaches bob, not alice.
    let mut pkt = Vec::new();
    a.cipher.seal_c2s(a.id, 10, b"frame-1", &mut pkt);
    a.udp.send(&pkt).unwrap();
    let mut buf = [0u8; 1500];
    let n = b.udp.recv(&mut buf).unwrap();
    let (sender, fseq, opus) = b.cipher.open_s2c(&mut buf[..n]).unwrap();
    assert_eq!((sender, fseq, opus), (a.id, 10, &b"frame-1"[..]));
    a.udp.set_read_timeout(Some(Duration::from_millis(300))).unwrap();
    assert!(a.udp.recv(&mut buf).is_err(), "sender must not hear itself");

    // Replay of the same packet is dropped.
    a.udp.send(&pkt).unwrap();
    b.udp.set_read_timeout(Some(Duration::from_millis(300))).unwrap();
    assert!(b.udp.recv(&mut buf).is_err(), "replayed packet must be dropped");

    // Forged packet (wrong key) is dropped.
    let evil = VoiceCipher::new(&[9; 32]);
    evil.seal_c2s(a.id, 99, b"evil", &mut pkt);
    a.udp.send(&pkt).unwrap();
    assert!(b.udp.recv(&mut buf).is_err(), "forged packet must be dropped");

    // After bob moves to another channel, alice's voice no longer reaches him.
    b.tcp.write_all(&encode_frame(&ClientMsg::Join { channel: 2 }).unwrap()).unwrap();
    std::thread::sleep(Duration::from_millis(200));
    a.cipher.seal_c2s(a.id, 11, b"frame-2", &mut pkt);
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

#[test]
fn plaintext_connection_is_rejected() {
    let port = 47_879;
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
    let port = 47_881;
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
    let mut len = [0u8; 4];
    s.read_exact(&mut len).unwrap();
    let mut buf = vec![0u8; u32::from_le_bytes(len) as usize];
    s.read_exact(&mut buf).unwrap();
    decode_body(&buf).unwrap()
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
    let port = 47_882;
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
    let port = 47_883;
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
fn files_reach_people_in_other_channels_and_long_messages_are_answered() {
    let (port, dir) = (47_884, temp("share"));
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
    let (port, dir) = (47_885, temp("silent"));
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
    let (port, dir) = (47_886, temp("files"));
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
    assert!(matches!(login_as(port, "").1, ServerMsg::Welcome { .. }), "new logins work again");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn newer_clients_get_history_and_see_who_is_away() {
    let port = 47_889;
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
        tcp.write_all(&duskhope_protocol::encode_login(name, "").unwrap()).unwrap();
        let ServerMsg::Welcome { user, .. } = read_msg(&mut tcp) else { panic!("no welcome") };
        assert!(matches!(read_msg(&mut tcp), ServerMsg::Level(1)));
        (tcp, user)
    };
    let send = |s: &mut Tls, m: ClientMsg| s.write_all(&encode_frame(&m).unwrap()).unwrap();
    let history = |s: &mut Tls| {
        let (channel, lines) = next(s, |m| if let ServerMsg::History { channel, lines } = m { Some((channel, lines)) } else { None });
        (channel, lines.into_iter().map(|l| (l.from, l.text)).collect::<Vec<_>>())
    };
    let said = |from: &str, text: &str| (from.to_string(), text.to_string());

    let server = start();
    let (mut old, _) = login_as(port, "");
    let (mut ali, ali_id) = new_login("ali");
    send(&mut ali, ClientMsg::Away(Some(format!("  {}", "ن".repeat(100)))));
    next(&mut ali, |m| matches!(m, ServerMsg::UserAway { .. }).then_some(()));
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
