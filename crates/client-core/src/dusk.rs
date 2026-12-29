//! The connection to a DuskHope server. When it is lost, it is made again, and the server lets us go
//! on where we were: others don't see us leave.

use std::{
    future::Future,
    net::{SocketAddr, UdpSocket},
    path::Path,
    pin::Pin,
    sync::{
        atomic::{AtomicU8, Ordering},
        Arc,
    },
    task,
    thread,
    time::{Duration, Instant},
};

use anyhow::{bail, Context};
use crossbeam_channel::Sender;
use duskhope_protocol::{
    encode_frame, encode_login,
    video::{VideoReq, VideoResp},
    voice::{Ears, FromServer, VoiceCipher, MAX_PACKET},
    Census, ChannelId, ClientMsg, FileId, FileReq, FileResp, Hello, Login, Look, ServerMsg, UserId, DEFAULT_PORT,
};
use parking_lot::Mutex;
use tokio::{
    io::{AsyncRead, AsyncWrite, AsyncWriteExt, ReadBuf, ReadHalf, WriteHalf},
    net::TcpStream,
    sync::mpsc::UnboundedReceiver,
};
use tokio_rustls::client::TlsStream;

use crate::{
    link::{Link, Packer},
    mixer::Mixer,
    now_us, read_msg, split_address, srv,
    transfer::{self, Report},
    video::NoWay,
    ChannelNode, Event, Pulse, Shared, UserInfo, VoiceSink, VoiceWanted, Welcome,
};

const PING: Duration = Duration::from_secs(3);
/// The server answers pings, so this much silence means that nothing gets through.
const SILENCE: Duration = Duration::from_secs(8);
/// How long to try to get back.
const PATIENCE: Duration = Duration::from_secs(5 * 60);

/// If the handshake shows that fewer bits per second get through, voice starts with the light version.
const SLOW: f64 = 64_000.0;
/// It tells nothing if it takes only this much longer than its way there and back.
const SURE: Duration = Duration::from_millis(150);
/// How long it may take to connect.
const CONNECT: Duration = Duration::from_secs(8);
/// Voice packets go before others, where routers and Wi-Fi care: expedited forwarding.
const VOICE_CLASS: u32 = 0xb8;
/// Since this level a server answers probes and takes bundles of frames.
const BUNDLES: u8 = 7;

pub type Conn = TlsStream<Wire>;

/// When something came the last time, be it only a part of a message: over a slow connection a long one takes
/// longer than a server may be silent. And how many bytes went both ways.
#[derive(Clone)]
struct Heard(Arc<Mutex<(Instant, usize)>>);

impl Heard {
    /// Waits for something, as long as anything comes meanwhile.
    async fn wait<T>(&self, what: impl Future<Output = T>) -> Option<T> {
        self.0.lock().0 = Instant::now();
        tokio::select! {
            done = what => Some(done),
            () = self.silence() => None,
        }
    }

    /// Ends when nothing has come for too long.
    async fn silence(&self) {
        loop {
            let left = SILENCE.saturating_sub(self.0.lock().0.elapsed());
            if left.is_zero() {
                return;
            }
            tokio::time::sleep(left).await;
        }
    }
}

/// A connection that notes when something comes.
pub struct Wire(TcpStream, Heard);

impl Wire {
    fn new(sock: TcpStream) -> Self {
        Self(sock, Heard(Arc::new(Mutex::new((Instant::now(), 0)))))
    }
}

impl AsyncRead for Wire {
    fn poll_read(mut self: Pin<&mut Self>, cx: &mut task::Context<'_>, buf: &mut ReadBuf<'_>) -> task::Poll<std::io::Result<()>> {
        let before = buf.filled().len();
        let done = Pin::new(&mut self.0).poll_read(cx, buf);
        let came = buf.filled().len() - before;
        if came > 0 {
            let mut heard = self.1.0.lock();
            *heard = (Instant::now(), heard.1 + came);
        }
        done
    }
}

impl AsyncWrite for Wire {
    fn poll_write(mut self: Pin<&mut Self>, cx: &mut task::Context<'_>, buf: &[u8]) -> task::Poll<std::io::Result<usize>> {
        let done = Pin::new(&mut self.0).poll_write(cx, buf);
        if let task::Poll::Ready(Ok(n)) = done {
            self.1.0.lock().1 += n;
        }
        done
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut task::Context<'_>) -> task::Poll<std::io::Result<()>> {
        Pin::new(&mut self.0).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut task::Context<'_>) -> task::Poll<std::io::Result<()>> {
        Pin::new(&mut self.0).poll_shutdown(cx)
    }

    fn poll_write_vectored(mut self: Pin<&mut Self>, cx: &mut task::Context<'_>, bufs: &[std::io::IoSlice<'_>]) -> task::Poll<std::io::Result<usize>> {
        let done = Pin::new(&mut self.0).poll_write_vectored(cx, bufs);
        if let task::Poll::Ready(Ok(n)) = done {
            self.1.0.lock().1 += n;
        }
        done
    }

    fn is_write_vectored(&self) -> bool {
        self.0.is_write_vectored()
    }
}

/// The domain's record of where its server is.
const RECORD: &str = "_duskhope._tcp";

/// Where the server at this address is. An address without a port can have an SRV record that says it, and
/// is at the usual port otherwise.
pub async fn servers(address: &str) -> anyhow::Result<Vec<SocketAddr>> {
    if let Some(found) = srv::find(RECORD, address, Duration::from_secs(3)).await {
        return Ok(found);
    }
    let at = split_address(address, DEFAULT_PORT).context("bad server address")?;
    let found: Vec<_> = tokio::net::lookup_host(at).await.context("server address did not resolve")?.take(4).collect();
    anyhow::ensure!(!found.is_empty(), "server address did not resolve");
    Ok(found)
}

/// Whether the domain has such a record, which says that a DuskHope server is meant.
pub fn has_record(address: &str, patience: Duration) -> bool {
    let Ok(rt) = tokio::runtime::Builder::new_current_thread().enable_all().build() else { return false };
    let found = rt.block_on(srv::find(RECORD, address, patience)).is_some();
    // A DNS lookup may still be running, on a thread that can't be stopped.
    rt.shutdown_background();
    found
}

/// How many people are on a server that we have been on, without going there.
pub fn census(address: &str, password: &str, patience: Duration) -> Pulse {
    let Ok(rt) = tokio::runtime::Builder::new_current_thread().enable_all().build() else { return Pulse::Down };
    let ask = async {
        let mut sock = None;
        let at = servers(address).await.ok()?;
        for to in &at {
            if let Ok(Ok(s)) = tokio::time::timeout(patience / 2, TcpStream::connect(to)).await {
                sock = Some(s);
                break;
            }
        }
        let sock = sock?;
        // From here on it is up. Servers before 0.9.1 hang up at the question.
        let answer = async {
            let (host, port) = crate::split_address(address, crate::DEFAULT_PORT).context("bad server address")?;
            let name = rustls::pki_types::ServerName::try_from(host.to_string())?;
            let connector = crate::tls::known_connector(&crate::pin_name(host, port), &at[0].to_string(), crate::tls::known_hosts_path())?;
            let mut sock = connector.connect(name, Wire::new(sock)).await?;
            sock.write_all(&encode_frame(&Hello::Census { password: password.into() })?).await?;
            sock.flush().await?;
            read_msg::<Census>(&mut sock).await
        };
        Some(match tokio::time::timeout(patience, answer).await {
            Ok(Ok(Census::People(n))) => Pulse::People(n),
            Ok(Ok(Census::Refused)) => Pulse::Refused,
            Ok(Err(e)) => {
                tracing::debug!("{address} does not say how many are there: {e:#}");
                Pulse::Up
            }
            Err(_) => Pulse::Up,
        })
    };
    let said = rt.block_on(async { tokio::time::timeout(patience * 2, ask).await.ok().flatten() }).unwrap_or(Pulse::Down);
    // A DNS lookup may still be running, on a thread that can't be stopped.
    rt.shutdown_background();
    said
}

/// How to get in.
pub struct Door {
    /// As typed.
    pub address: String,
    pub connector: tokio_rustls::TlsConnector,
    pub server_name: rustls::pki_types::ServerName<'static>,
    pub name: String,
    pub password: String,
    /// Of our account.
    pub secret: Mutex<Option<String>>,
}

/// What is different on every connection.
#[derive(Clone, Copy)]
pub struct Place {
    pub server: SocketAddr,
    pub file_token: [u8; 16],
}

/// Where voice goes, and how it is sealed.
pub struct Voice {
    user: UserId,
    cipher: VoiceCipher,
    ears: Mutex<Ears>,
    link: Mutex<Link>,
    udp: UdpSocket,
}

impl Voice {
    fn new(user: UserId, key: &[u8; 32], server: SocketAddr, slow: bool) -> std::io::Result<Arc<Self>> {
        let udp = UdpSocket::bind(if server.is_ipv4() { "0.0.0.0:0" } else { "[::]:0" })?;
        udp.connect(server)?;
        udp.set_read_timeout(Some(Duration::from_millis(500)))?;
        let sock = socket2::SockRef::from(&udp);
        #[cfg(unix)]
        let _ = if server.is_ipv4() { sock.set_tos_v4(VOICE_CLASS) } else { sock.set_tclass_v6(VOICE_CLASS) };
        #[cfg(not(unix))]
        let _ = sock.set_tos_v4(VOICE_CLASS);
        let link = Mutex::new(Link::new(slow, Instant::now()));
        Ok(Arc::new(Self { user, cipher: VoiceCipher::new(key), ears: Mutex::default(), link, udp }))
    }

    /// An empty `opus` only keeps the way open.
    fn send(&self, seq: u64, opus: &[u8], level: u8, pkt: &mut Vec<u8>) {
        self.cipher.seal_c2s(self.user, seq, opus, level >= 5, pkt);
        let _ = self.udp.send(pkt);
    }
}

/// Our voice on its way out, over this connection and those that follow it.
struct Mouth {
    now: VoiceNow,
    level: Arc<AtomicU8>,
    packer: Packer,
    pkt: Vec<u8>,
}

impl Mouth {
    /// The connection, if the server knows how to tell us how it is.
    fn new_way(&self) -> Option<Arc<Voice>> {
        (self.level.load(Ordering::Relaxed) >= BUNDLES).then(|| self.now.lock().clone())
    }

    fn pack(&mut self, voice: &Voice, seq: u64, normal: Option<&[u8]>, light: Option<&[u8]>) {
        let twice = voice.link.lock().wanted(Instant::now()).twice;
        if self.packer.pack((&voice.cipher, voice.user), seq, normal, light, twice, &mut self.pkt) {
            let _ = voice.udp.send(&self.pkt);
            voice.link.lock().spoke(Instant::now());
        }
    }
}

impl VoiceSink for Mouth {
    fn wanted(&self) -> VoiceWanted {
        self.new_way().map_or(VoiceWanted { normal: true, twice: false, light: false }, |v| v.link.lock().wanted(Instant::now()))
    }

    fn send(&mut self, seq: u64, normal: Option<&[u8]>, light: Option<&[u8]>) {
        match self.new_way() {
            Some(voice) => self.pack(&voice, seq, normal, light),
            None => {
                let (voice, level) = (self.now.lock().clone(), self.level.load(Ordering::Relaxed));
                if let Some(opus) = normal {
                    voice.send(seq, opus, level, &mut self.pkt);
                }
            }
        }
    }

    fn end_talk(&mut self, seq: u64) {
        if let Some(voice) = self.new_way() {
            self.pack(&voice, seq, None, None);
        }
    }

    fn tick(&mut self) {
        let Some(voice) = self.new_way() else { return };
        let due = voice.link.lock().due(Instant::now());
        if let Some((count, probe)) = due {
            voice.cipher.seal_probe(voice.user, count, probe, &mut self.pkt);
            let _ = voice.udp.send(&self.pkt);
        }
    }

    /// Also the first thing an older server hears from us there.
    fn keep_alive(&mut self, seq: u64) -> bool {
        let level = self.level.load(Ordering::Relaxed);
        if level < BUNDLES {
            let voice = self.now.lock().clone();
            voice.send(seq, &[], level, &mut self.pkt);
        }
        level < BUNDLES
    }
}

pub type VoiceNow = Arc<Mutex<Arc<Voice>>>;

pub struct Entered {
    pub welcome: Welcome,
    pub place: Place,
    /// Our earlier session goes on.
    resumed: bool,
    voice: Arc<Voice>,
    rd: ReadHalf<Conn>,
    wr: WriteHalf<Conn>,
    heard: Heard,
}

/// The server does not want us; trying again is no use.
#[derive(Debug)]
struct Refused(String);

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "server refused login: {}", self.0)
    }
}

impl std::error::Error for Refused {}

pub fn node(c: duskhope_protocol::Channel) -> ChannelNode {
    ChannelNode { id: c.id, name: c.name, depth: 0, locked: c.closed, open: c.open_to_us, access: c.access, ..Default::default() }
}

/// Every channel with how deep it is.
fn tree(all: Vec<duskhope_protocol::Branch>) -> Vec<ChannelNode> {
    let mut depths = std::collections::HashMap::new();
    let mut place = |b: duskhope_protocol::Branch| {
        // Whatever it is in came before.
        let depth = b.parent.and_then(|p| depths.get(&p)).map_or(0, |d: &u8| d.saturating_add(1));
        depths.insert(b.channel.id, depth);
        ChannelNode { depth, ..node(b.channel) }
    };
    all.into_iter().map(&mut place).collect()
}

impl Door {
    /// `at`: where the server is, see [`servers`]. `slow`: little got through the last time.
    pub async fn enter(&self, at: Vec<SocketAddr>, resume: Option<[u8; 16]>, slow: bool) -> anyhow::Result<Entered> {
        let mut sock = Err(anyhow::anyhow!("server address did not resolve"));
        let mut started = Instant::now();
        for to in at {
            started = Instant::now();
            sock = match tokio::time::timeout(CONNECT, TcpStream::connect(to)).await {
                Ok(Ok(s)) => Ok(s),
                Ok(Err(e)) => Err(e.into()),
                Err(_) => Err(anyhow::anyhow!("connect timed out")),
            };
            if sock.is_ok() {
                break;
            }
        }
        let sock = sock?;
        sock.set_nodelay(true)?;
        let server = sock.peer_addr()?;
        let there_and_back = started.elapsed();
        started = Instant::now();
        let sock = Wire::new(sock);
        let heard = sock.1.clone();
        let sock = heard
            .wait(self.connector.connect(self.server_name.clone(), sock))
            .await
            .context("TLS handshake timed out")?
            .map_err(|e| anyhow::anyhow!("TLS: {e}"))?;
        let longer = started.elapsed().saturating_sub(there_and_back);
        let bits = heard.0.lock().1 as f64 * 8.0 / longer.as_secs_f64();
        let slow = slow || (longer > SURE && bits < SLOW);
        tracing::debug!("handshake: {there_and_back:?} there and back, {longer:?} longer, {bits:.0} bit/s");
        let (mut rd, mut wr) = tokio::io::split(sock);
        let login = Login { account: self.secret.lock().clone(), resume };
        wr.write_all(&encode_login(&self.name, &self.password, &login)?).await?;
        // Checking the password of an account takes the server a moment.
        let answer = async {
            let mut resumed = false;
            loop {
                match read_msg::<ServerMsg>(&mut rd).await?.unpack()? {
                    ServerMsg::Resumed => resumed = true,
                    m => return anyhow::Ok((m, resumed)),
                }
            }
        };
        let (msg, resumed) = heard.wait(answer).await.context("login timed out")??;
        match msg {
            ServerMsg::Welcome { user, voice_key, file_token, channels, users, files } => {
                let plain = |c: duskhope_protocol::ChannelInfo| ChannelNode { id: c.id, name: c.name, open: true, ..Default::default() };
                let welcome = Welcome {
                    user,
                    channels: channels.into_iter().map(plain).collect(),
                    users: users.into_iter().map(Into::into).collect(),
                    files,
                    server_uid: None,
                };
                let voice = Voice::new(user, &voice_key, server, slow)?;
                Ok(Entered { welcome, place: Place { server, file_token }, resumed, voice, rd, wr, heard })
            }
            ServerMsg::Error(e) => Err(Refused(e).into()),
            _ => bail!("unexpected reply to login"),
        }
    }
}

/// Files, over a connection each.
impl Door {
    async fn files(&self, to: Place, ask: FileReq) -> Result<(Conn, u64), String> {
        let ready = async {
            let mut sock = self.connector.connect(self.server_name.clone(), Wire::new(TcpStream::connect(to.server).await?)).await?;
            sock.write_all(&encode_frame(&Hello::File(ask))?).await?;
            let answer = read_msg::<FileResp>(&mut sock).await?;
            anyhow::Ok((sock, answer))
        };
        match tokio::time::timeout(transfer::PATIENCE, ready).await {
            Ok(Ok((sock, FileResp::Ok { size }))) => Ok((sock, size)),
            Ok(Ok((_, FileResp::Err(e)))) => Err(e),
            Ok(Err(e)) => {
                tracing::warn!("file connection: {e:#}");
                Err(transfer::LOST.into())
            }
            Err(_) => Err("the server did not answer".into()),
        }
    }

    pub async fn upload(&self, to: Place, path: &Path, report: &mut Report) -> Result<(), String> {
        let (mut file, size) = transfer::open(path).await?;
        let (mut sock, _) = self.files(to, FileReq::Upload { token: to.file_token, name: report.name().into(), size }).await?;
        transfer::send(&mut file, &mut sock, size, report).await?;
        match tokio::time::timeout(Duration::from_secs(30), read_msg::<FileResp>(&mut sock)).await {
            Ok(Ok(FileResp::Ok { .. })) => Ok(()),
            Ok(Ok(FileResp::Err(e))) => Err(e),
            _ => Err(transfer::LOST.into()),
        }
    }

    pub async fn download(&self, from: Place, id: FileId, dest: &Path, limit: u64, report: &mut Report) -> Result<(), String> {
        let (mut sock, size) = self.files(from, FileReq::Download { token: from.file_token, id }).await?;
        if size > limit {
            return Err(transfer::TOO_LARGE.into());
        }
        transfer::receive(&mut sock, dest, size, report).await
    }
}

/// Pictures of people and of the server, the same way.
impl Door {
    pub async fn set_look(&self, to: Place, what: Look, picture: &[u8]) -> Result<(), String> {
        let (mut sock, _) = self.files(to, FileReq::SetLook { token: to.file_token, what, size: picture.len() as u64 }).await?;
        let sent = async {
            sock.write_all(picture).await?;
            sock.flush().await?;
            read_msg::<FileResp>(&mut sock).await
        };
        match tokio::time::timeout(Duration::from_secs(30), sent).await {
            Ok(Ok(FileResp::Ok { .. })) => Ok(()),
            Ok(Ok(FileResp::Err(e))) => Err(e),
            _ => Err(transfer::LOST.into()),
        }
    }

    pub async fn look(&self, from: Place, what: Look, dest: &Path, limit: u64, report: &mut Report) -> Result<(), String> {
        let (mut sock, size) = self.files(from, FileReq::GetLook { token: from.file_token, what }).await?;
        if size > limit {
            return Err(transfer::TOO_LARGE.into());
        }
        transfer::receive(&mut sock, dest, size, report).await
    }
}

/// What people share, over a connection for each.
impl Door {
    pub async fn video(&self, to: Place, ask: VideoReq) -> Result<Conn, NoWay> {
        let ready = async {
            let sock = TcpStream::connect(to.server).await?;
            sock.set_nodelay(true)?;
            let mut sock = self.connector.connect(self.server_name.clone(), Wire::new(sock)).await?;
            sock.write_all(&encode_frame(&Hello::Video(ask))?).await?;
            let answer = read_msg::<VideoResp>(&mut sock).await?;
            anyhow::Ok((sock, answer))
        };
        match tokio::time::timeout(transfer::PATIENCE, ready).await {
            Ok(Ok((sock, VideoResp::Ok { .. }))) => Ok(sock),
            Ok(Ok((_, VideoResp::Err(e)))) => Err(NoWay::Refused(e)),
            Ok(Err(e)) => {
                tracing::info!("video connection: {e:#}");
                Err(NoWay::Lost)
            }
            Err(_) => Err(NoWay::Lost),
        }
    }
}

/// Whether nothing but the way to the server can have been the problem.
fn worth_another_try(e: &anyhow::Error) -> bool {
    e.downcast_ref::<Refused>().is_none()
}

/// Everything that goes on over the connections, one after the other.
pub struct Line {
    pub door: Arc<Door>,
    pub place: Arc<Mutex<Place>>,
    /// What the server understands, see [`duskhope_protocol::LEVEL`].
    pub level: Arc<AtomicU8>,
    pub shared: Arc<Shared>,
    pub events: Sender<Event>,
    pub wake: Arc<dyn Fn() + Send + Sync>,
}

/// What we have to tell a server that does not know us any more.
struct Me {
    id: UserId,
    channel: ChannelId,
    away: Option<String>,
    /// A move that the server repeats after a reconnect. It is not news.
    known: Option<ChannelId>,
    /// The new password of our account, until the server has taken it.
    secret: Option<String>,
}

enum End {
    Lost,
    /// The server ended it, and told us why.
    Over,
}

impl Line {
    fn emit(&self, e: Event) {
        let _ = self.events.send(e);
        (self.wake)();
    }

    /// Voice in and out, for this connection and those that follow it.
    pub fn voice(&self, entered: &Entered, mixer: Arc<Mutex<Mixer>>) -> anyhow::Result<(impl VoiceSink + 'static, VoiceNow)> {
        let now: VoiceNow = Arc::new(Mutex::new(entered.voice.clone()));
        {
            let (shared, now) = (self.shared.clone(), now.clone());
            thread::Builder::new().name("voice-rx".into()).spawn(move || {
                let mut buf = [0u8; MAX_PACKET];
                while !shared.stop.load(Ordering::Relaxed) {
                    let voice = now.lock().clone();
                    let n = match voice.udp.recv(&mut buf) {
                        Ok(n) => n,
                        Err(e) => {
                            // Without a network this fails at once.
                            if !matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) {
                                thread::sleep(Duration::from_millis(50));
                            }
                            continue;
                        }
                    };
                    let mut ears = voice.ears.lock();
                    let came = Instant::now();
                    match ears.open(&voice.cipher, &mut buf[..n], came) {
                        Some(FromServer::Alive) => shared.set_udp_ok(true),
                        Some(FromServer::Answer(answer)) => {
                            let tally = ears.tally();
                            voice.link.lock().answered(answer, tally, came);
                            shared.set_udp_ok(true);
                        }
                        Some(FromServer::Voice { from, frames }) => {
                            voice.link.lock().heard(from, frames.last(), came);
                            if !shared.deafened.load(Ordering::Relaxed) {
                                mixer.lock().push_at(from, &frames, came);
                            }
                        }
                        None => {}
                    }
                }
            })?;
        }
        let sink = Mouth { now: now.clone(), level: self.level.clone(), packer: Packer::default(), pkt: Vec::with_capacity(MAX_PACKET) };
        Ok((sink, now))
    }

    pub async fn run(self, entered: Entered, voice: VoiceNow, mut out: UnboundedReceiver<ClientMsg>) {
        let Entered { welcome, mut rd, mut wr, mut heard, .. } = entered;
        let mut me = Me { id: welcome.user, channel: 0, away: None, known: None, secret: None };
        while let End::Lost = self.talk(&mut rd, &mut wr, &heard, &mut out, &mut me).await {
            self.shared.set_udp_ok(false);
            self.emit(Event::ServerError("connection lost, reconnecting…".into()));
            let slow = voice.lock().link.lock().slow();
            let entered = match self.back(slow).await {
                Ok(e) => e,
                Err(e) => return self.emit(Event::Disconnected(format!("{e:#}"))),
            };
            *self.place.lock() = entered.place;
            // Before its voice: it may be an older server now.
            self.level.store(0, Ordering::Relaxed);
            *voice.lock() = entered.voice.clone();
            // Only the next keep-alive would tell the server where our voice comes from now.
            entered.voice.send(1, &[], 0, &mut Vec::new());
            self.shared.video_kbps.store(0, Ordering::Relaxed);
            self.shared.quality.lock().clear();
            (rd, wr, heard) = (entered.rd, entered.wr, entered.heard);

            let Welcome { user, channels, mut users, files, .. } = entered.welcome;
            me.id = user;
            if entered.resumed {
                me.known = Some(me.channel);
            } else {
                // It had given up on us, or was restarted.
                let again = [
                    (me.channel != 0).then_some(ClientMsg::Join { channel: me.channel }),
                    me.away.take().map(|a| ClientMsg::Away(Some(a))),
                ];
                me.channel = 0;
                for m in again.iter().flatten() {
                    if let Ok(f) = encode_frame(m) {
                        let _ = wr.write_all(&f).await; // if it is lost again, we notice below
                    }
                }
            }
            users.push(UserInfo { id: user, name: self.door.name.clone(), channel: me.channel, away: me.away.clone(), ..Default::default() });
            self.emit(Event::Reconnected);
            self.emit(Event::Snapshot { me: user, channels, users });
            self.emit(Event::Files(files));
        }
    }

    async fn back(&self, slow: bool) -> anyhow::Result<Entered> {
        let started = Instant::now();
        let mut wait = Duration::ZERO;
        loop {
            tokio::time::sleep(wait).await;
            wait = (wait * 2).clamp(Duration::from_millis(500), Duration::from_secs(5));
            let token = self.place.lock().file_token;
            // It may have moved to another port.
            let entered = async { self.door.enter(servers(&self.door.address).await?, Some(token), slow).await };
            match entered.await {
                Err(e) if worth_another_try(&e) && started.elapsed() < PATIENCE => tracing::info!("not back yet: {e:#}"),
                result => return result,
            }
        }
    }

    async fn talk(&self, rd: &mut ReadHalf<Conn>, wr: &mut WriteHalf<Conn>, heard: &Heard, out: &mut UnboundedReceiver<ClientMsg>, me: &mut Me) -> End {
        let secret = Mutex::new(me.secret.take());
        let read = async {
            loop {
                match read_msg::<ServerMsg>(rd).await.and_then(|m| Ok(m.unpack()?)) {
                    Ok(m) => {
                        let over = matches!(m, ServerMsg::Removed { .. });
                        if let Some(e) = self.event(m, me, &secret) {
                            self.emit(e);
                        }
                        if over {
                            return End::Over;
                        }
                    }
                    Err(e) => {
                        tracing::info!("connection lost: {e}");
                        return End::Lost;
                    }
                }
            }
        };
        let write = async {
            let mut tick = tokio::time::interval(PING);
            loop {
                let m = tokio::select! {
                    m = out.recv() => m,
                    _ = self.shared.tell_muted.notified() => {
                        if self.level.load(Ordering::Relaxed) < 2 {
                            continue; // the level of the server may still come
                        }
                        Some(ClientMsg::Muted(self.shared.muted_now()))
                    }
                    _ = tick.tick() => Some(ClientMsg::Ping(now_us())),
                };
                // The app is done with us.
                let Some(m) = m else { return End::Over };
                if let ClientMsg::SetSecret(new) = &m {
                    *secret.lock() = Some(new.clone());
                }
                let Ok(f) = encode_frame(&m) else { continue };
                // Without the flush, TLS keeps the end back when the connection is full, until the next message.
                let sent = async {
                    wr.write_all(&f).await?;
                    wr.flush().await
                };
                match tokio::time::timeout(SILENCE, sent).await {
                    Ok(Ok(())) => {}
                    // What the server said last, such as why it ends this, may still be unread.
                    Ok(Err(_)) => std::future::pending().await,
                    Err(_) => return End::Lost,
                }
            }
        };
        tokio::select! {
            end = read => end,
            end = write => end,
            () = heard.silence() => {
                tracing::info!("the server went silent");
                End::Lost
            }
        }
    }

    fn event(&self, m: ServerMsg, me: &mut Me, secret: &Mutex<Option<String>>) -> Option<Event> {
        Some(match m {
            ServerMsg::UserJoined(u) => Event::UserJoined(u.into()),
            ServerMsg::UserLeft(u) => Event::UserLeft(u),
            ServerMsg::UserMoved { user, channel } => {
                if user == me.id {
                    me.channel = channel;
                    self.shared.channel.store(channel, Ordering::Relaxed);
                    if me.known.take() == Some(channel) {
                        return None;
                    }
                }
                Event::UserMoved { user, channel }
            }
            ServerMsg::Chat { from, channel, text, ts_ms } => Event::Chat { from, channel, text, ts_ms },
            ServerMsg::FileShared(f) => Event::FileShared(f),
            ServerMsg::Pong(sent) => Event::Rtt(Duration::from_micros(now_us().saturating_sub(sent))),
            ServerMsg::Error(e) => Event::ServerError(e),
            ServerMsg::UserAway { user, away } => {
                if user == me.id {
                    me.away.clone_from(&away);
                }
                Event::UserAway { user, away }
            }
            ServerMsg::UserMuted { user, muted } => Event::UserMuted { user, muted },
            ServerMsg::UserAvatar { user, avatar } => Event::UserAvatar { user, avatar },
            ServerMsg::History { channel, lines } => Event::History { channel, lines },
            ServerMsg::Level(l) => {
                self.level.store(l, Ordering::Relaxed);
                // It may be a server that does not know yet.
                self.shared.tell_muted.notify_one();
                return None;
            }
            ServerMsg::Welcome { .. } | ServerMsg::Resumed | ServerMsg::Packed(_) => return None,
            ServerMsg::UserRole { user, role } => {
                if user == me.id {
                    *self.shared.role.lock() = role;
                }
                Event::UserRole { user, role }
            }
            ServerMsg::UserDj { user, dj } => Event::UserDj { user, dj },
            ServerMsg::Djs(all) => Event::Djs(all),
            ServerMsg::Music(m) => Event::Music(m),
            ServerMsg::MusicShelf(s) => Event::MusicShelf(s),
            ServerMsg::SongsFound { text, songs } => Event::SongsFound { text, songs },
            ServerMsg::Channels(c) => Event::Channels(c.into_iter().map(node).collect()),
            ServerMsg::SecretSet(r) => {
                let new = secret.lock().take();
                if r.is_ok() && new.is_some() {
                    *self.door.secret.lock() = new;
                }
                Event::SecretSet(r)
            }
            ServerMsg::KeyUsed(r) => Event::PrivilegeKey(r),
            ServerMsg::People { accounts, bans } => Event::People { accounts, bans },
            ServerMsg::Video { max_kbps } => {
                self.shared.video_kbps.store(max_kbps, Ordering::Relaxed);
                return None;
            }
            ServerMsg::ShareStarted(info) => Event::ShareStarted(info),
            ServerMsg::ShareEnded(id) => Event::ShareEnded(id),
            ServerMsg::Said { from, channel, line } => Event::Said { from, channel, line },
            ServerMsg::Lines { channel, lines } => Event::Lines { channel, lines },
            ServerMsg::Changed { channel, id, change } => Event::Changed { channel, id, change },
            ServerMsg::Found { text, lines, more } => Event::Found { text, lines, more },
            ServerMsg::Around { id, lines } => Event::Around { id, lines },
            ServerMsg::Tree(all) => Event::Channels(tree(all)),
            ServerMsg::Files(files) => Event::SharedFiles(files),
            ServerMsg::FilesGone(ids) => Event::FilesGone(ids),
            ServerMsg::About { version, up_secs } => {
                let up = Some((Duration::from_secs(up_secs), std::time::Instant::now()));
                Event::Facts(crate::Facts { version, platform: String::new(), up, room: None, welcome: String::new() })
            }
            ServerMsg::Name(name) => Event::ServerName(name),
            ServerMsg::SetUps(all) => {
                *self.shared.quality.lock() = all.iter().map(|s| (s.channel, s.quality)).collect();
                Event::SetUps(all)
            }
            ServerMsg::Private { with, name, from, text, ts_ms } => Event::Private { with, name, from, text, ts_ms },
            ServerMsg::Poked { from, name, text } => Event::Poked { from, name, text },
            ServerMsg::Looks { people, banner } => Event::Looks { people, banner },
            ServerMsg::LookChanged { what, picture } => Event::LookChanged { what: what.into(), picture },
            ServerMsg::Reported(r) => Event::Reported(r),
            ServerMsg::Reports(all) => Event::Reports(all),
            ServerMsg::AccountDropped => {
                // Or we could not come back when the connection is lost.
                *self.door.secret.lock() = None;
                Event::AccountDropped
            }
            ServerMsg::Removed { by, reason, banned } => Event::Removed { by, reason, banned },
        })
    }
}
