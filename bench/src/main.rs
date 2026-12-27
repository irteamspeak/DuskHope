//! Headless load for a DuskHope or TeamSpeak 3 server: N clients in the default channel, S of
//! them sending one voice packet of the same size every 20 ms. The server never decodes voice,
//! so the payload is filler, except that it says when it was sent: everybody is in this process, so
//! that tells how long the server took. Prints `START` and `END` around the measured window so that the
//! caller can sample the server, then what was sent and received inside it.

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant},
};

use anyhow::{bail, Context};
use duskhope_protocol::{
    decode_body, encode_frame,
    voice::{Ears, FromServer, VoiceCipher, MAX_PACKET},
    ClientMsg, Hello, ServerMsg,
};
use futures::StreamExt;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpStream, UdpSocket},
    time::{interval, timeout},
};
use tsclientlib::{prelude::*, Connection, DisconnectOptions, Identity, StreamItem};
use tsproto_packets::packets::{AudioData, CodecType, Flags, OutAudio};

/// 20 ms of Opus at 32 kbit/s, what the DuskHope client sends.
const PAYLOAD: [u8; 80] = [0x5a; 80];
const FRAME: Duration = Duration::from_millis(20);

fn payload(started: Instant) -> [u8; 80] {
    let mut p = PAYLOAD;
    p[..8].copy_from_slice(&(started.elapsed().as_nanos() as u64).to_le_bytes());
    p
}

struct Count {
    started: Instant,
    /// How long every packet took from one client to another, in microseconds.
    took: RefCell<Vec<u32>>,
    counting: Cell<bool>,
    stop: Cell<bool>,
    sent: Cell<u64>,
    received: Cell<u64>,
    /// TeamSpeak only: received voice packets that arrived encrypted.
    encrypted: Cell<u64>,
    lost_clients: Cell<u64>,
}

impl Count {
    fn new() -> Self {
        let zero = Cell::default;
        Self { started: Instant::now(), took: RefCell::default(), counting: Cell::new(false), stop: Cell::new(false), sent: zero(), received: zero(), encrypted: zero(), lost_clients: zero() }
    }

    fn arrived(&self, voice: &[u8]) {
        self.add(&self.received);
        if let Some(sent) = voice.first_chunk().filter(|_| self.counting.get()) {
            self.took.borrow_mut().push(((self.started.elapsed().as_nanos() as u64).saturating_sub(u64::from_le_bytes(*sent)) / 1000) as u32);
        }
    }

    /// The middle one, and those that only one in 100 and one in 1000 packets exceed, and the longest.
    fn latency(&self) -> [u32; 4] {
        let mut took = self.took.borrow_mut();
        took.sort_unstable();
        [500, 990, 999, 1000].map(|p| took.get((took.len() * p / 1000).min(took.len().saturating_sub(1))).copied().unwrap_or(0))
    }

    fn add(&self, c: &Cell<u64>) {
        if self.counting.get() {
            c.set(c.get() + 1);
        }
    }
}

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

async fn dusk(addr: String, password: String, n: usize, speaker: bool, count: Rc<Count>) -> anyhow::Result<tokio::task::JoinHandle<()>> {
    // The same ring provider and protocol versions as the real client.
    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let cfg = rustls::ClientConfig::builder_with_provider(provider.clone())
        .with_safe_default_protocol_versions()?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(AcceptAny(provider)))
        .with_no_client_auth();
    let server = tokio::net::lookup_host(&addr).await?.next().context("no address")?;
    let tcp = TcpStream::connect(server).await?;
    tcp.set_nodelay(true)?;
    let mut tls = tokio_rustls::TlsConnector::from(Arc::new(cfg)).connect("localhost".try_into()?, tcp).await?;
    tls.write_all(&encode_frame(&Hello::Control { name: format!("bench{n}"), password })?).await?;
    let (mut rd, mut wr) = tokio::io::split(tls);
    let mut len = [0u8; 4];
    rd.read_exact(&mut len).await?;
    let mut body = vec![0; u32::from_le_bytes(len) as usize];
    rd.read_exact(&mut body).await?;
    let ServerMsg::Welcome { user, voice_key, .. } = decode_body(&body)? else { bail!("login refused") };

    let udp = UdpSocket::bind("0.0.0.0:0").await?;
    udp.connect(server).await?;
    let (cipher, mut ears) = (VoiceCipher::new(&voice_key), Ears::default());

    Ok(tokio::task::spawn_local(async move {
        // The server drops a client that stops reading its control messages.
        let reader = tokio::task::spawn_local(async move {
            let mut sink = [0u8; 4096];
            while matches!(rd.read(&mut sink).await, Ok(n) if n > 0) {}
        });
        let (mut pkt, mut buf, mut seq) = (Vec::new(), [0u8; MAX_PACKET], 0u64);
        // As the real client: a control ping every 3 s, a voice keep-alive every 2 s when silent.
        let (mut ping, mut keep, mut talk) = (interval(Duration::from_secs(3)), interval(Duration::from_secs(2)), interval(FRAME));
        while !count.stop.get() {
            tokio::select! {
                _ = talk.tick(), if speaker => {
                    seq += 1;
                    cipher.seal_c2s(user, seq, &payload(count.started), true, &mut pkt);
                    if udp.send(&pkt).await.is_ok() { count.add(&count.sent); }
                }
                _ = keep.tick() => {
                    seq += 1;
                    cipher.seal_c2s(user, seq, &[], true, &mut pkt);
                    let _ = udp.send(&pkt).await;
                }
                _ = ping.tick() => {
                    if reader.is_finished() || wr.write_all(&encode_frame(&ClientMsg::Ping(seq)).unwrap()).await.is_err() {
                        count.lost_clients.set(count.lost_clients.get() + 1);
                        break;
                    }
                }
                r = udp.recv(&mut buf) => {
                    let Ok(len) = r else { continue };
                    // Keep-alive echoes are empty and not voice.
                    if let Some(FromServer::Voice { frames, .. }) = ears.open(&cipher, &mut buf[..len], Instant::now()) {
                        frames.iter().for_each(|(_, opus)| count.arrived(opus));
                    }
                }
            }
        }
        reader.abort();
    }))
}

async fn teamspeak(addr: String, password: String, n: usize, speaker: bool, count: Rc<Count>) -> anyhow::Result<tokio::task::JoinHandle<()>> {
    let mut opts = Connection::build(addr).name(format!("bench{n}")).identity(Identity::create());
    if !password.is_empty() {
        opts = opts.password(password);
    }
    let mut con = opts.connect()?;
    loop {
        match timeout(Duration::from_secs(30), con.events().next()).await.context("connect timed out")? {
            Some(Ok(StreamItem::BookEvents(_))) => break,
            Some(Ok(_)) => {}
            Some(Err(e)) => return Err(e.into()),
            None => bail!("connection closed"),
        }
    }
    let cmd = con.get_state()?.server.set_subscribed(true);
    cmd.send(&mut con)?;

    Ok(tokio::task::spawn_local(async move {
        let mut talk = interval(FRAME);
        let mut id = 0u16;
        // A silent client still has to be polled: that is what answers the server's pings.
        let mut stop = interval(Duration::from_millis(200));
        while !count.stop.get() {
            enum Next {
                Talk,
                Stop,
                Item(Option<Result<StreamItem, tsclientlib::Error>>),
            }
            let next = {
                let events = con.events();
                tokio::pin!(events);
                tokio::select! {
                    _ = talk.tick(), if speaker => Next::Talk,
                    _ = stop.tick() => Next::Stop,
                    it = events.next() => Next::Item(it),
                }
            };
            match next {
                Next::Talk => {
                    id = id.wrapping_add(1);
                    let pkt = OutAudio::new(&AudioData::C2S { id, codec: CodecType::OpusVoice, data: &payload(count.started) });
                    if con.send_audio(pkt).is_ok() {
                        count.add(&count.sent);
                    }
                }
                Next::Stop => {}
                Next::Item(Some(Ok(StreamItem::Audio(a)))) => {
                    if let AudioData::S2C { data: voice @ [_, ..], .. } = a.data().data() {
                        count.arrived(voice);
                        if !a.data().packet().header().flags().contains(Flags::UNENCRYPTED) {
                            count.add(&count.encrypted);
                        }
                    }
                }
                Next::Item(Some(Ok(_))) => {}
                Next::Item(_) => {
                    count.lost_clients.set(count.lost_clients.get() + 1);
                    return;
                }
            }
        }
        if con.disconnect(DisconnectOptions::new()).is_ok() {
            let _ = timeout(Duration::from_secs(2), con.events().for_each(|_| async {})).await;
        }
    }))
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [kind, addr, clients, speakers, warmup, secs, password] = args.as_slice() else {
        bail!("usage: duskhope-bench dusk|ts HOST:PORT CLIENTS SPEAKERS WARMUP_SECS SECS PASSWORD");
    };
    let (clients, speakers): (usize, usize) = (clients.parse()?, speakers.parse()?);
    let (warmup, secs) = (Duration::from_secs(warmup.parse()?), Duration::from_secs(secs.parse()?));
    let count = Rc::new(Count::new());

    tokio::task::LocalSet::new()
        .run_until(async move {
            let mut tasks = Vec::new();
            for n in 0..clients {
                let (addr, password, speaker, count) = (addr.clone(), password.clone(), n < speakers, count.clone());
                let task = match kind.as_str() {
                    "dusk" => dusk(addr, password, n, speaker, count).await,
                    "ts" => teamspeak(addr, password, n, speaker, count).await,
                    _ => bail!("unknown server kind {kind}"),
                };
                tasks.push(task.with_context(|| format!("client {n}"))?);
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            tokio::time::sleep(warmup).await;
            println!("START");
            count.counting.set(true);
            let started = Instant::now();
            tokio::time::sleep(secs).await;
            count.counting.set(false);
            println!("END");
            let [half, p99, p999, most] = count.latency();
            println!(
                "secs={:.2} sent={} received={} encrypted={} lost_clients={} us_p50={half} us_p99={p99} us_p999={p999} us_max={most}",
                started.elapsed().as_secs_f64(),
                count.sent.get(),
                count.received.get(),
                // DuskHope voice is always encrypted: a packet that does not decrypt is not counted.
                if kind == "ts" { count.encrypted.get() } else { count.received.get() },
                count.lost_clients.get()
            );
            // Stay connected while the caller samples the server and us.
            tokio::time::sleep(Duration::from_secs(3)).await;
            count.stop.set(true);
            for t in tasks {
                let _ = t.await;
            }
            Ok(())
        })
        .await
}
