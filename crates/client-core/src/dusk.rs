//! The connection to a DuskHope server. When it is lost, it is made again, and the server lets us go
//! on where we were: others don't see us leave.

use std::{
    net::{SocketAddr, UdpSocket},
    path::Path,
    sync::{
        atomic::{AtomicU8, Ordering},
        Arc,
    },
    thread,
    time::{Duration, Instant},
};

use anyhow::{bail, Context};
use crossbeam_channel::Sender;
use duskhope_protocol::{
    encode_frame, encode_login,
    video::{VideoReq, VideoResp},
    voice::{Ears, VoiceCipher, MAX_PACKET},
    ChannelId, ClientMsg, FileId, FileReq, FileResp, Hello, Login, ServerMsg, UserId,
};
use parking_lot::Mutex;
use tokio::{
    io::{AsyncWriteExt, ReadHalf, WriteHalf},
    net::TcpStream,
    sync::mpsc::UnboundedReceiver,
};
use tokio_rustls::client::TlsStream;

use crate::{
    mixer::Mixer,
    now_us, read_msg,
    transfer::{self, Report},
    video::NoWay,
    ChannelNode, Event, Shared, UserInfo, VoiceSink, Welcome,
};

const PING: Duration = Duration::from_secs(3);
/// The server answers pings, so this much silence means that nothing gets through.
const SILENCE: Duration = Duration::from_secs(8);
/// How long to try to get back.
const PATIENCE: Duration = Duration::from_secs(5 * 60);

pub type Conn = TlsStream<TcpStream>;

/// How to get in.
pub struct Door {
    pub host: String,
    pub port: u16,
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
    udp: UdpSocket,
}

impl Voice {
    fn new(user: UserId, key: &[u8; 32], server: SocketAddr) -> std::io::Result<Arc<Self>> {
        let udp = UdpSocket::bind(if server.is_ipv4() { "0.0.0.0:0" } else { "[::]:0" })?;
        udp.connect(server)?;
        udp.set_read_timeout(Some(Duration::from_millis(250)))?;
        Ok(Arc::new(Self { user, cipher: VoiceCipher::new(key), ears: Mutex::default(), udp }))
    }

    /// An empty `opus` only keeps the way open.
    fn send(&self, seq: u64, opus: &[u8], level: u8, pkt: &mut Vec<u8>) {
        self.cipher.seal_c2s(self.user, seq, opus, level >= 5, pkt);
        let _ = self.udp.send(pkt);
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
    ChannelNode { id: c.id, name: c.name, depth: 0, locked: c.closed, open: c.open_to_us, access: c.access, icon: 0 }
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
    pub async fn enter(&self, resume: Option<[u8; 16]>) -> anyhow::Result<Entered> {
        let at = tokio::net::lookup_host((self.host.as_str(), self.port)).await.context("server address did not resolve")?;
        let mut sock = Err(anyhow::anyhow!("server address did not resolve"));
        for to in at.take(4) {
            sock = match tokio::time::timeout(Duration::from_secs(5), TcpStream::connect(to)).await {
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
        let sock = tokio::time::timeout(Duration::from_secs(10), self.connector.connect(self.server_name.clone(), sock))
            .await
            .context("TLS handshake timed out")?
            .map_err(|e| anyhow::anyhow!("TLS: {e}"))?;
        let (mut rd, mut wr) = tokio::io::split(sock);
        let login = Login { account: self.secret.lock().clone(), resume };
        wr.write_all(&encode_login(&self.name, &self.password, &login)?).await?;
        // Checking the password of an account takes the server a moment.
        let answer = async {
            let mut resumed = false;
            loop {
                match read_msg::<ServerMsg>(&mut rd).await? {
                    ServerMsg::Resumed => resumed = true,
                    m => return anyhow::Ok((m, resumed)),
                }
            }
        };
        let (msg, resumed) = tokio::time::timeout(Duration::from_secs(10), answer).await.context("login timed out")??;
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
                let voice = Voice::new(user, &voice_key, server)?;
                Ok(Entered { welcome, place: Place { server, file_token }, resumed, voice, rd, wr })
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
            let mut sock = self.connector.connect(self.server_name.clone(), TcpStream::connect(to.server).await?).await?;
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

/// What people share, over a connection for each.
impl Door {
    pub async fn video(&self, to: Place, ask: VideoReq) -> Result<Conn, NoWay> {
        let ready = async {
            let sock = TcpStream::connect(to.server).await?;
            sock.set_nodelay(true)?;
            let mut sock = self.connector.connect(self.server_name.clone(), sock).await?;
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
    pub fn voice(&self, entered: &Entered, mixer: Arc<Mutex<Mixer>>) -> anyhow::Result<(VoiceSink, VoiceNow)> {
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
                    let Some((sender, seq, opus)) = ears.open(&voice.cipher, &mut buf[..n], Instant::now()) else { continue };
                    if opus.is_empty() {
                        shared.udp_ok.store(true, Ordering::Relaxed);
                    } else if !shared.deafened.load(Ordering::Relaxed) {
                        mixer.lock().push(sender, seq, opus);
                    }
                }
            })?;
        }
        let (v1, v2) = (now.clone(), now.clone());
        let (l1, l2) = (self.level.clone(), self.level.clone());
        let (mut p1, mut p2) = (Vec::with_capacity(MAX_PACKET), Vec::with_capacity(MAX_PACKET));
        let sink = VoiceSink {
            send: Box::new(move |seq, opus| v1.lock().clone().send(seq, opus, l1.load(Ordering::Relaxed), &mut p1)),
            // Also the first thing the server hears from us there.
            keepalive: Some(Box::new(move |seq| v2.lock().clone().send(seq, &[], l2.load(Ordering::Relaxed), &mut p2))),
            end_talk: Box::new(|| {}),
        };
        Ok((sink, now))
    }

    pub async fn run(self, entered: Entered, voice: VoiceNow, mut out: UnboundedReceiver<ClientMsg>) {
        let Entered { welcome, mut rd, mut wr, .. } = entered;
        let mut me = Me { id: welcome.user, channel: 0, away: None, known: None, secret: None };
        while let End::Lost = self.talk(&mut rd, &mut wr, &mut out, &mut me).await {
            self.shared.udp_ok.store(false, Ordering::Relaxed);
            self.emit(Event::ServerError("connection lost, reconnecting…".into()));
            let entered = match self.back().await {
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
            (rd, wr) = (entered.rd, entered.wr);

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

    async fn back(&self) -> anyhow::Result<Entered> {
        let started = Instant::now();
        let mut wait = Duration::ZERO;
        loop {
            tokio::time::sleep(wait).await;
            wait = (wait * 2).clamp(Duration::from_millis(500), Duration::from_secs(5));
            let token = self.place.lock().file_token;
            match self.door.enter(Some(token)).await {
                Err(e) if worth_another_try(&e) && started.elapsed() < PATIENCE => tracing::info!("not back yet: {e:#}"),
                result => return result,
            }
        }
    }

    async fn talk(&self, rd: &mut ReadHalf<Conn>, wr: &mut WriteHalf<Conn>, out: &mut UnboundedReceiver<ClientMsg>, me: &mut Me) -> End {
        let secret = Mutex::new(me.secret.take());
        let read = async {
            loop {
                match tokio::time::timeout(SILENCE, read_msg::<ServerMsg>(rd)).await {
                    Ok(Ok(m)) => {
                        let over = matches!(m, ServerMsg::Removed { .. });
                        if let Some(e) = self.event(m, me, &secret) {
                            self.emit(e);
                        }
                        if over {
                            return End::Over;
                        }
                    }
                    Ok(Err(e)) => {
                        tracing::info!("connection lost: {e}");
                        return End::Lost;
                    }
                    Err(_) => {
                        tracing::info!("the server went silent");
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
            ServerMsg::History { channel, lines } => Event::History { channel, lines },
            ServerMsg::Level(l) => {
                self.level.store(l, Ordering::Relaxed);
                // It may be a server that does not know yet.
                self.shared.tell_muted.notify_one();
                return None;
            }
            ServerMsg::Welcome { .. } | ServerMsg::Resumed => return None,
            ServerMsg::UserRole { user, role } => {
                if user == me.id {
                    *self.shared.role.lock() = role;
                }
                Event::UserRole { user, role }
            }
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
            ServerMsg::Removed { by, reason, banned } => Event::Removed { by, reason, banned },
        })
    }
}
