//! End-to-end: real server process, two raw clients, chat + voice relay + replay protection.

use std::{
    io::{Read, Write},
    net::{TcpStream, UdpSocket},
    sync::Arc,
    process::{Child, Command},
    time::Duration,
};

use duskhope_protocol::{
    decode_body, encode_frame, voice::VoiceCipher, ClientMsg, Hello, ServerMsg,
};

struct Guard(Child);
impl Drop for Guard {
    fn drop(&mut self) {
        let _ = self.0.kill();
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
            .args(["--bind", &format!("127.0.0.1:{port}"), "--files-dir", dir.to_str().unwrap(), "--tls-dir", dir.join("tls").to_str().unwrap()])
            .spawn()
            .unwrap(),
    );
    std::thread::sleep(Duration::from_millis(500));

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
            .args(["--bind", &format!("127.0.0.1:{port}"), "--files-dir", dir.to_str().unwrap(), "--tls-dir", dir.join("tls").to_str().unwrap()])
            .spawn()
            .unwrap(),
    );
    std::thread::sleep(Duration::from_millis(500));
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
    std::thread::sleep(Duration::from_millis(500));

    let attempt = |pw: &str| {
        let mut tcp = tls_connect(port);
        tcp.write_all(&encode_frame(&Hello::Control { name: "x".into(), password: pw.into() }).unwrap()).unwrap();
        read_msg(&mut tcp)
    };
    assert!(matches!(attempt("wrong"), ServerMsg::Error(_)));
    assert!(matches!(attempt(""), ServerMsg::Error(_)));
    assert!(matches!(attempt("hunter2"), ServerMsg::Welcome { .. }));
}
