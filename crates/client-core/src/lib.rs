//! DuskHope client engine: no UI code, so the same core can back every native front-end.

mod audio;
mod clean;
mod dusk;
mod mixer;
mod sound;
#[cfg(test)]
mod key_e2e;
#[cfg(test)]
mod manage_e2e;
#[cfg(test)]
mod muted_e2e;
#[cfg(test)]
mod people_e2e;
#[cfg(test)]
mod reconnect_e2e;
#[cfg(test)]
mod soundboard_e2e;
mod tls;
mod ts;

pub use audio::{devices, DeviceName, Side};
pub use sound::{Clip, Cue, SoundId, MAX_CLIP_SECS, SOUND_EXTENSIONS};
pub use ts::{MAX_POKE_LEN, prove_identity, saved_identity, Proof};
pub use tls::TlsTrust;

use std::{
    net::{SocketAddr, ToSocketAddrs},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicU32, AtomicU8, Ordering},
        Arc,
    },
    thread,
    time::{Duration, Instant},
};

use anyhow::{bail, Context};
use crossbeam_channel::{Receiver, RecvTimeoutError, Sender};
use duskhope_protocol::{
    decode_body, encode_frame, ClientMsg, FileReq, FileResp, Hello, DEFAULT_PORT, FRAME_SAMPLES, MAX_FRAME,
};
use parking_lot::Mutex;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    sync::mpsc::{unbounded_channel, UnboundedSender},
};

pub use duskhope_protocol::{
    Access, AccountInfo, BanInfo, ChannelId, ChannelInfo, FileId, FileInfo, Muted, OldLine, Role, UserId, MAX_AWAY_LEN, MAX_NAME_LEN,
    MAX_REASON_LEN, MAX_SECRET_LEN, MIN_SECRET_LEN,
};

#[derive(Debug, Clone, Default, PartialEq)]
pub struct UserInfo {
    pub id: UserId,
    pub name: String,
    pub channel: ChannelId,
    /// Not at the computer; the text may be empty.
    pub away: Option<String>,
    pub muted: Muted,
    /// On DuskHope servers.
    pub role: Role,
    /// Ids of their server groups on TeamSpeak.
    pub groups: Vec<u64>,
    /// Their TeamSpeak identity: the same whenever they come, whatever their name.
    pub uid: Option<String>,
}

impl From<duskhope_protocol::UserInfo> for UserInfo {
    fn from(u: duskhope_protocol::UserInfo) -> Self {
        Self { id: u.id, name: u.name, channel: u.channel, ..Default::default() }
    }
}

use mixer::Mixer;

/// A channel in display order; `depth` is its nesting level (TeamSpeak has sub-channels).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ChannelNode {
    pub id: ChannelId,
    pub name: String,
    pub depth: u8,
    /// Not everyone gets in: on TeamSpeak it has a password.
    pub locked: bool,
    /// We may try to enter.
    pub open: bool,
    /// Who may enter, if we are an admin on a DuskHope server.
    pub access: Option<Access>,
}

/// A server group on TeamSpeak.
#[derive(Debug, Clone, PartialEq)]
pub struct Group {
    pub id: u64,
    pub name: String,
}

/// What we may do on this server. On TeamSpeak it does not tell everything, so the server may still refuse.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Rights {
    pub add_channels: bool,
    pub edit_channels: bool,
    pub drop_channels: bool,
    /// Move and kick people.
    pub people: bool,
    pub ban: bool,
    /// Change who has which role, and who may enter which channel (DuskHope).
    pub roles: bool,
    /// Those that we may give and take (TeamSpeak).
    pub groups: Vec<Group>,
}

/// How a channel is to be.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ChannelWish {
    pub name: String,
    /// DuskHope.
    pub access: Access,
    /// TeamSpeak: `None` leaves it as it is, an empty one takes it away.
    pub password: Option<String>,
    /// TeamSpeak: a new channel goes into this one.
    pub parent: Option<ChannelId>,
}

/// Something only some people may do. If the server refuses, an [`Event::ServerError`] says so.
#[derive(Debug, Clone)]
pub enum Manage {
    AddChannel(ChannelWish),
    EditChannel(ChannelId, ChannelWish),
    DropChannel(ChannelId),
    Move { user: UserId, channel: ChannelId },
    Kick { user: UserId, reason: String },
    /// For so many minutes, or for good.
    Ban { user: UserId, reason: String, minutes: Option<u32> },
    /// Put into a server group, or take out (TeamSpeak).
    Group { user: UserId, group: u64, member: bool },
    // The rest is for DuskHope.
    Unban(u32),
    SetRole { account: String, role: Role },
    DropAccount(String),
    /// Ask for [`Event::People`].
    People,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServerKind {
    Dusk,
    TeamSpeak,
}

#[derive(Debug, Clone)]
pub struct Welcome {
    pub user: UserId,
    pub channels: Vec<ChannelNode>,
    pub users: Vec<UserInfo>,
    pub files: Vec<FileInfo>,
    /// The TeamSpeak server's identity, whatever its address.
    pub server_uid: Option<String>,
}

#[derive(Debug, Clone)]
pub struct Transfer {
    pub name: String,
    pub upload: bool,
    pub done: u64,
    pub total: u64,
    pub finished: bool,
    pub error: Option<String>,
}

#[derive(Debug, Clone)]
pub enum Event {
    /// Full channel/user state (TeamSpeak sends these instead of incremental events). `me` is our
    /// own id, which changes when the connection is made again.
    Snapshot { me: UserId, channels: Vec<ChannelNode>, users: Vec<UserInfo> },
    /// The connection was lost and is back; a [`Event::Snapshot`] follows.
    Reconnected,
    UserJoined(UserInfo),
    UserLeft(UserId),
    UserMoved { user: UserId, channel: ChannelId },
    Chat { from: UserId, channel: ChannelId, text: String, ts_ms: u64 },
    /// A private message to us, or one of ours (`from` tells). `with` is the other person.
    Private { with: UserId, name: String, from: UserId, text: String, ts_ms: u64 },
    /// Somebody wants our attention. The text may be empty.
    Poked { from: UserId, name: String, text: String },
    /// This channel needs a password, or another one than we gave.
    PasswordNeeded { channel: ChannelId, wrong: bool },
    /// On TeamSpeak it is part of the [`Event::Snapshot`].
    UserAway { user: UserId, away: Option<String> },
    UserMuted { user: UserId, muted: Muted },
    /// What was said in a channel we are about to be in, oldest first. Some of it we may know already.
    History { channel: ChannelId, lines: Vec<OldLine> },
    FileShared(FileInfo),
    /// All that are shared, after a reconnect.
    Files(Vec<FileInfo>),
    /// The channels as they are now (DuskHope; on TeamSpeak it is part of the [`Event::Snapshot`]).
    Channels(Vec<ChannelNode>),
    UserRole { user: UserId, role: Role },
    /// The answer to [`Client::set_secret`].
    SecretSet(Result<(), String>),
    /// The answer to [`Manage::People`].
    People { accounts: Vec<AccountInfo>, bans: Vec<BanInfo> },
    /// We were kicked or banned, which ends the connection.
    Removed { by: String, reason: String, banned: bool },
    Transfer(Transfer),
    /// Control-channel round trip time.
    Rtt(Duration),
    ServerError(String),
    /// The server's answer to [`Client::use_privilege_key`].
    PrivilegeKey(Result<(), String>),
    Disconnected(String),
}

/// How the user wants to be heard, and through what.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct AudioSettings {
    /// Take steady background noise out of the microphone.
    pub noise: bool,
    /// Take what our own speakers play out of the microphone.
    pub echo: bool,
    /// Ids from [`devices`]; `None` is whatever the system uses.
    pub microphone: Option<String>,
    pub speakers: Option<String>,
}

impl Default for AudioSettings {
    fn default() -> Self {
        Self { noise: true, echo: true, microphone: None, speakers: None }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[repr(u8)]
pub enum MicMode {
    /// Always transmit.
    Open = 0,
    /// Voice activity detection.
    Vad = 1,
    /// Push to talk.
    Ptt = 2,
}

struct Shared {
    mode: AtomicU8,
    ptt: AtomicBool,
    muted: AtomicBool,
    deafened: Arc<AtomicBool>,
    /// The server has to hear about the two above.
    tell_muted: tokio::sync::Notify,
    /// f32 bits: linear RMS of the last captured frame.
    level: AtomicU32,
    /// f32 bits: VAD threshold (linear RMS).
    vad_threshold: AtomicU32,
    transmitting: AtomicBool,
    udp_ok: AtomicBool,
    /// We hold the TeamSpeak server group "DJ".
    dj: AtomicBool,
    /// Names of the TeamSpeak server groups we hold.
    groups: Mutex<Vec<String>>,
    /// Ours on a DuskHope server.
    role: Mutex<Role>,
    /// On TeamSpeak.
    rights: Mutex<Rights>,
    stop: AtomicBool,
    /// Soundboard clips going out with our voice.
    sounds: Mutex<sound::Player>,
    audio: Mutex<AudioSettings>,
    /// Look at the devices now, not in a while.
    check_devices: AtomicBool,
}

struct DuskNet {
    rt: tokio::runtime::Runtime,
    ctrl: UnboundedSender<ClientMsg>,
    door: Arc<dusk::Door>,
    place: Arc<Mutex<dusk::Place>>,
    /// What the server understands, see [`duskhope_protocol::LEVEL`].
    level: Arc<AtomicU8>,
}

enum Net {
    Dusk(DuskNet),
    Ts(UnboundedSender<ts::TsCmd>),
}

pub struct Client {
    net: Net,
    shared: Arc<Shared>,
    mixer: Arc<Mutex<Mixer>>,
    pub kind: ServerKind,
    pub tls_trust: TlsTrust,
    pub welcome: Welcome,
    events: Receiver<Event>,
    audio_errors: Arc<Mutex<Vec<String>>>,
}

fn unsupported_transfer(tx: Sender<Transfer>, rx: Receiver<Transfer>, upload: bool) -> Receiver<Transfer> {
    let _ = tx.send(Transfer {
        name: String::new(),
        upload,
        done: 0,
        total: 0,
        finished: true,
        error: Some("file sharing is not supported on TeamSpeak servers yet".into()),
    });
    rx
}

fn new_shared() -> Arc<Shared> {
    Arc::new(Shared {
        mode: AtomicU8::new(MicMode::Vad as u8),
        ptt: AtomicBool::new(false),
        muted: AtomicBool::new(false),
        deafened: Arc::new(AtomicBool::new(false)),
        tell_muted: tokio::sync::Notify::new(),
        level: AtomicU32::new(0),
        vad_threshold: AtomicU32::new(0.015f32.to_bits()),
        transmitting: AtomicBool::new(false),
        udp_ok: AtomicBool::new(false),
        dj: AtomicBool::new(false),
        groups: Mutex::default(),
        role: Mutex::default(),
        rights: Mutex::default(),
        stop: AtomicBool::new(false),
        sounds: Mutex::default(),
        audio: Mutex::default(),
        check_devices: AtomicBool::new(false),
    })
}

impl Shared {
    fn muted_now(&self) -> Muted {
        Muted { microphone: self.muted.load(Ordering::Relaxed), speakers: self.deafened.load(Ordering::Relaxed) }
    }
}

type SendVoice = Box<dyn FnMut(u64, &[u8]) + Send>;

/// How encoded voice leaves the machine; the backend decides (encrypted UDP, TeamSpeak, …).
struct VoiceSink {
    send: SendVoice,
    keepalive: Option<Box<dyn FnMut(u64) + Send>>,
    end_talk: Box<dyn FnMut() + Send>,
}

/// Start the encoder thread and open the audio devices (on their own thread, which owns
/// the non-Send cpal streams, so a slow device or permission prompt never blocks the UI).
fn start_voice(
    shared: &Arc<Shared>,
    mixer: &Arc<Mutex<Mixer>>,
    sink: VoiceSink,
    wake: Arc<dyn Fn() + Send + Sync>,
) -> anyhow::Result<Arc<Mutex<Vec<String>>>> {
    let (frame_tx, frame_rx): (Sender<Vec<f32>>, Receiver<Vec<f32>>) = crossbeam_channel::bounded(16);
    let (played_tx, played_rx) = crossbeam_channel::bounded(16);
    {
        let shared = shared.clone();
        thread::Builder::new().name("voice-tx".into()).spawn(move || encode_loop(frame_rx, played_rx, sink, shared))?;
    }
    let audio_errors = Arc::new(Mutex::new(Vec::new()));
    // Unit tests drive the mixer themselves; real devices would compete with them for frames.
    if !cfg!(test) {
        let (errs, mixer, shared) = (audio_errors.clone(), mixer.clone(), shared.clone());
        thread::Builder::new().name("audio-init".into()).spawn(move || {
            let (mut mic, mut speakers): (Option<audio::Device>, Option<audio::Device>) = (None, None);
            // Devices come and go (headphones, permission given later): keep both open.
            let mut wait = Duration::ZERO;
            let mut checked = Instant::now();
            while !shared.stop.load(Ordering::Relaxed) {
                thread::park_timeout(Duration::from_millis(100));
                let broke = [&mic, &speakers].into_iter().flatten().any(audio::Device::broke);
                if !shared.check_devices.swap(false, Ordering::Relaxed) && !broke && checked.elapsed() < wait {
                    continue;
                }
                let AudioSettings { microphone, speakers: speaker, .. } = shared.audio.lock().clone();
                if mic.as_ref().is_none_or(|d| d.stale(microphone.as_deref())) {
                    drop(mic.take());
                    mic = opened("microphone", audio::start_capture(microphone, frame_tx.clone()), &errs);
                }
                if speakers.as_ref().is_none_or(|d| d.stale(speaker.as_deref())) {
                    drop(speakers.take());
                    let opening = audio::start_playback(speaker, mixer.clone(), played_tx.clone(), shared.deafened.clone());
                    speakers = opened("speakers", opening, &errs);
                }
                let fine = |d: &Option<audio::Device>| d.as_ref().is_some_and(|d| !d.stand_in());
                let secs = if fine(&mic) && fine(&speakers) { 1 } else { 5 };
                (wait, checked) = (Duration::from_secs(secs), Instant::now());
            }
        })?;
    }
    {
        let (errs, mixer, shared) = (audio_errors.clone(), mixer.clone(), shared.clone());
        thread::Builder::new().name("voice-watch".into()).spawn(move || watch_voice(shared, mixer, errs, wake))?;
    }
    Ok(audio_errors)
}

/// Keep the list of audio problems in step with an attempt to open a device.
fn opened(what: &str, res: anyhow::Result<audio::Device>, errors: &Mutex<Vec<String>>) -> Option<audio::Device> {
    let mut errors = errors.lock();
    errors.retain(|e| !e.starts_with(what));
    res.map_err(|e| errors.push(format!("{what}: {e}"))).ok()
}

/// Wake the UI when who is speaking (or the state of our audio) changes, so that it can sleep
/// the rest of the time instead of polling.
fn watch_voice(shared: Arc<Shared>, mixer: Arc<Mutex<Mixer>>, errors: Arc<Mutex<Vec<String>>>, wake: Arc<dyn Fn() + Send + Sync>) {
    let mut last = None;
    while !shared.stop.load(Ordering::Relaxed) {
        let mut speaking = mixer.lock().speaking();
        speaking.sort_unstable();
        let now = (
            speaking,
            shared.transmitting.load(Ordering::Relaxed),
            shared.udp_ok.load(Ordering::Relaxed),
            errors.lock().clone(),
        );
        if last.as_ref() != Some(&now) {
            last = Some(now);
            wake();
        }
        thread::sleep(Duration::from_millis(50));
    }
}

fn rms(frame: &[f32]) -> f32 {
    (frame.iter().map(|s| s * s).sum::<f32>() / frame.len() as f32).sqrt()
}

/// Plays soundboard clips into a connection. A cheap handle that can go to other threads, so a
/// hotkey works without waiting for the UI.
#[derive(Clone)]
pub struct SoundPlayer {
    shared: Arc<Shared>,
    mixer: Arc<Mutex<Mixer>>,
}

/// Previews share our local mixer with sounds sent to the channel, under ids of their own.
const PREVIEW: SoundId = 1 << 63;

impl SoundPlayer {
    /// Play a clip to the channel, from the start. `hear` also plays it on our own speakers.
    /// Muting only silences the microphone, not sounds.
    pub fn play(&self, id: SoundId, clip: &Clip, gain: f32, hear: bool) {
        self.shared.sounds.lock().play(id, clip.clone(), gain);
        if hear {
            self.mixer.lock().sounds.play(id, clip.clone(), gain);
        }
    }
    /// Play a clip on our own speakers only.
    pub fn preview(&self, id: SoundId, clip: &Clip, gain: f32) {
        self.mixer.lock().sounds.play(id | PREVIEW, clip.clone(), gain);
    }
    pub fn stop(&self, id: SoundId) {
        self.shared.sounds.lock().stop(id);
        self.mixer.lock().sounds.stop(id);
    }
    pub fn stop_preview(&self, id: SoundId) {
        self.mixer.lock().sounds.stop(id | PREVIEW);
    }
    pub fn stop_all(&self) {
        self.shared.sounds.lock().stop_all();
        self.mixer.lock().sounds.stop_all();
    }
    /// How far a sound is (0..1), `None` when it is not being sent.
    pub fn progress(&self, id: SoundId) -> Option<f32> {
        self.shared.sounds.lock().progress(id)
    }
    pub fn preview_progress(&self, id: SoundId) -> Option<f32> {
        self.mixer.lock().sounds.progress(id | PREVIEW)
    }
    /// Volume of all sounds, for the channel and for us (0..1).
    pub fn set_volume(&self, volume: f32) {
        let volume = volume.clamp(0.0, 1.0);
        self.shared.sounds.lock().volume = volume;
        self.mixer.lock().sounds.volume = volume;
    }
}

impl Client {
    /// Connect, log in and start audio. `secret` is the password of our account, if we have one. `wake` is invoked whenever an event is queued
    /// (use it to request a UI repaint).
    pub fn connect(
        addr: &str,
        name: &str,
        password: &str,
        secret: Option<&str>,
        wake: impl Fn() + Send + Sync + 'static,
    ) -> anyhow::Result<Self> {
        let (host, port) = split_address(addr, DEFAULT_PORT).context("bad server address")?;
        let server = (host, port)
            .to_socket_addrs()
            .context("bad server address")?
            .next()
            .context("server address did not resolve")?;

        let server_name = rustls::pki_types::ServerName::try_from(host.to_string()).context("bad host name")?;
        let (connector, trust) = tls::connector(&pin_name(host, port), &server.to_string(), tls::known_hosts_path())?;
        let door = Arc::new(dusk::Door {
            host: host.into(),
            port,
            connector,
            server_name,
            name: name.into(),
            password: password.into(),
            secret: Mutex::new(secret.filter(|s| !s.is_empty()).map(Into::into)),
        });

        let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build()?;
        let entered = rt.block_on(door.enter(None))?;
        let (welcome, place) = (entered.welcome.clone(), Arc::new(Mutex::new(entered.place)));
        let (ev_tx, ev_rx) = crossbeam_channel::unbounded::<Event>();
        let wake: Arc<dyn Fn() + Send + Sync> = Arc::new(wake);
        let (ctrl, ctrl_rx) = unbounded_channel::<ClientMsg>();
        let level = Arc::new(AtomicU8::new(0));
        let shared = new_shared();
        let mixer = Arc::new(Mutex::new(Mixer::default()));
        let line = dusk::Line { door: door.clone(), place: place.clone(), level: level.clone(), shared: shared.clone(), events: ev_tx, wake: wake.clone() };
        let (sink, voice) = line.voice(&entered, mixer.clone())?;
        rt.spawn(line.run(entered, voice, ctrl_rx));
        let audio_errors = start_voice(&shared, &mixer, sink, wake)?;

        let tls_trust = trust.lock().clone();
        Ok(Self {
            net: Net::Dusk(DuskNet { rt, ctrl, door, place, level }),
            kind: ServerKind::Dusk,
            shared,
            mixer,
            tls_trust,
            welcome,
            events: ev_rx,
            audio_errors,
        })
    }

    /// Connect to a TeamSpeak 3 server as a regular TS3 client.
    pub fn connect_teamspeak(
        addr: &str,
        nickname: &str,
        password: &str,
        wake: impl Fn() + Send + Sync + 'static,
    ) -> anyhow::Result<Self> {
        let (ev_tx, ev_rx) = crossbeam_channel::unbounded::<Event>();
        let wake: Arc<dyn Fn() + Send + Sync> = Arc::new(wake);
        let shared = new_shared();
        let mixer = Arc::new(Mutex::new(Mixer::default()));
        let params = ts::TsParams {
            address: addr.to_string(),
            nickname: nickname.to_string(),
            password: password.to_string(),
            identity_path: ts::identity_path(),
        };
        let (welcome, cmd_tx) = ts::start(params, mixer.clone(), shared.clone(), ev_tx, wake.clone())?;
        let (tx1, tx2) = (cmd_tx.clone(), cmd_tx.clone());
        let sink = VoiceSink {
            send: Box::new(move |_, opus| {
                let _ = tx1.send(ts::TsCmd::Voice(opus.to_vec()));
            }),
            keepalive: None,
            end_talk: Box::new(move || {
                let _ = tx2.send(ts::TsCmd::VoiceEnd);
            }),
        };
        let audio_errors = start_voice(&shared, &mixer, sink, wake)?;
        Ok(Self {
            net: Net::Ts(cmd_tx),
            kind: ServerKind::TeamSpeak,
            shared,
            mixer,
            tls_trust: TlsTrust::Unknown,
            welcome,
            events: ev_rx,
            audio_errors,
        })
    }

    /// Problems opening the microphone or speakers (filled in asynchronously).
    pub fn audio_errors(&self) -> Vec<String> {
        self.audio_errors.lock().clone()
    }

    pub fn poll_events(&self) -> impl Iterator<Item = Event> + '_ {
        self.events.try_iter()
    }

    /// Only TeamSpeak channels have passwords. Without the right one, [`Event::PasswordNeeded`]
    /// follows.
    pub fn join_channel(&self, channel: ChannelId, password: Option<String>) {
        match &self.net {
            Net::Dusk(n) => {
                let _ = n.ctrl.send(ClientMsg::Join { channel });
            }
            Net::Ts(tx) => {
                let _ = tx.send(ts::TsCmd::Join { channel, password });
            }
        }
    }

    /// Whether people can write to each other here, and poke each other.
    pub fn supports_private(&self) -> bool {
        self.kind == ServerKind::TeamSpeak
    }

    /// Write to one person. Comes back as [`Event::Private`] once the server has taken it.
    pub fn send_private(&self, to: UserId, text: String) {
        if let Net::Ts(tx) = &self.net {
            let _ = tx.send(ts::TsCmd::Private { to, text });
        }
    }

    /// Get somebody's attention, with at most [`MAX_POKE_LEN`] characters.
    pub fn poke(&self, user: UserId, text: String) {
        if let Net::Ts(tx) = &self.net {
            let _ = tx.send(ts::TsCmd::Poke { to: user, text });
        }
    }

    /// Whether others can see here that we are away.
    pub fn supports_away(&self) -> bool {
        match &self.net {
            Net::Dusk(n) => n.level.load(Ordering::Relaxed) >= 1,
            Net::Ts(_) => true,
        }
    }

    /// Tell everyone that we are away, with at most [`MAX_AWAY_LEN`] characters on why, or back.
    pub fn set_away(&self, away: Option<String>) {
        match &self.net {
            Net::Dusk(n) if self.supports_away() => {
                let _ = n.ctrl.send(ClientMsg::Away(away));
            }
            Net::Dusk(_) => {}
            Net::Ts(tx) => {
                let _ = tx.send(ts::TsCmd::Away(away));
            }
        }
    }

    pub fn send_chat(&self, text: String) {
        match &self.net {
            Net::Dusk(n) => {
                let _ = n.ctrl.send(ClientMsg::Chat { text });
            }
            Net::Ts(tx) => {
                let _ = tx.send(ts::TsCmd::Chat(text));
            }
        }
    }

    /// The longest message this server takes, in bytes.
    pub fn max_chat_len(&self) -> usize {
        match self.kind {
            ServerKind::Dusk => duskhope_protocol::MAX_CHAT_LEN,
            ServerKind::TeamSpeak => ts::MAX_CHAT_LEN,
        }
    }

    /// Redeem a TeamSpeak privilege key or the admin key of a DuskHope server; the answer arrives
    /// as [`Event::PrivilegeKey`].
    pub fn use_privilege_key(&self, key: String) {
        match &self.net {
            Net::Dusk(n) => {
                let _ = n.ctrl.send(ClientMsg::UseKey(key));
            }
            Net::Ts(tx) => {
                let _ = tx.send(ts::TsCmd::UseKey(key));
            }
        }
    }

    /// Whether this server has accounts: a name that nobody else can use, with a password.
    pub fn supports_accounts(&self) -> bool {
        matches!(&self.net, Net::Dusk(n) if n.level.load(Ordering::Relaxed) >= 2)
    }

    /// Make an account out of our name, or give the one we have another password. The answer
    /// arrives as [`Event::SecretSet`].
    pub fn set_secret(&self, secret: String) {
        if let Net::Dusk(n) = &self.net {
            let _ = n.ctrl.send(ClientMsg::SetSecret(secret));
        }
    }

    pub fn rights(&self) -> Rights {
        match &self.net {
            Net::Dusk(_) => {
                let role = *self.shared.role.lock();
                let (admin, staff) = (role == Role::Admin, role >= Role::Moderator);
                Rights { add_channels: admin, edit_channels: admin, drop_channels: admin, people: staff, ban: staff, roles: admin, groups: Vec::new() }
            }
            Net::Ts(_) => self.shared.rights.lock().clone(),
        }
    }

    pub fn manage(&self, what: Manage) {
        let n = match &self.net {
            Net::Dusk(n) => n,
            Net::Ts(tx) => {
                let _ = tx.send(ts::TsCmd::Manage(what));
                return;
            }
        };
        let _ = n.ctrl.send(match what {
            Manage::AddChannel(w) => ClientMsg::AddChannel { name: w.name, access: w.access },
            Manage::EditChannel(id, w) => ClientMsg::EditChannel { id, name: w.name, access: w.access },
            Manage::DropChannel(id) => ClientMsg::DropChannel(id),
            Manage::Move { user, channel } => ClientMsg::Move { user, channel },
            Manage::Kick { user, reason } => ClientMsg::Kick { user, reason },
            Manage::Ban { user, reason, minutes } => ClientMsg::Ban { user, reason, minutes },
            Manage::Unban(id) => ClientMsg::Unban(id),
            Manage::SetRole { account, role } => ClientMsg::SetRole { account, role },
            Manage::DropAccount(account) => ClientMsg::DropAccount(account),
            Manage::People => ClientMsg::People,
            Manage::Group { .. } => return,
        });
    }

    /// The TeamSpeak server groups we are in.
    pub fn server_groups(&self) -> Vec<String> {
        self.shared.groups.lock().clone()
    }

    /// Whether this server supports file sharing (DuskHope does, TeamSpeak is not wired up yet).
    pub fn supports_files(&self) -> bool {
        self.kind == ServerKind::Dusk
    }

    pub fn set_mode(&self, m: MicMode) {
        self.shared.mode.store(m as u8, Ordering::Relaxed);
    }
    pub fn mode(&self) -> MicMode {
        match self.shared.mode.load(Ordering::Relaxed) {
            0 => MicMode::Open,
            1 => MicMode::Vad,
            _ => MicMode::Ptt,
        }
    }
    pub fn set_ptt(&self, down: bool) {
        self.shared.ptt.store(down, Ordering::Relaxed);
    }
    pub fn set_muted(&self, v: bool) {
        self.shared.muted.store(v, Ordering::Relaxed);
        self.shared.tell_muted.notify_one();
    }
    pub fn muted(&self) -> bool {
        self.shared.muted.load(Ordering::Relaxed)
    }
    pub fn set_deafened(&self, v: bool) {
        self.shared.deafened.store(v, Ordering::Relaxed);
        self.shared.tell_muted.notify_one();
    }
    pub fn deafened(&self) -> bool {
        self.shared.deafened.load(Ordering::Relaxed)
    }
    pub fn set_vad_threshold(&self, rms: f32) {
        self.shared.vad_threshold.store(rms.to_bits(), Ordering::Relaxed);
    }
    pub fn vad_threshold(&self) -> f32 {
        f32::from_bits(self.shared.vad_threshold.load(Ordering::Relaxed))
    }
    /// Linear RMS of the microphone (0..1) for a level meter.
    pub fn input_level(&self) -> f32 {
        f32::from_bits(self.shared.level.load(Ordering::Relaxed))
    }
    pub fn transmitting(&self) -> bool {
        self.shared.transmitting.load(Ordering::Relaxed)
    }
    /// True once the server has confirmed the UDP voice path.
    pub fn voice_connected(&self) -> bool {
        self.shared.udp_ok.load(Ordering::Relaxed)
    }
    pub fn speaking(&self) -> Vec<UserId> {
        self.mixer.lock().speaking()
    }
    /// How loud we hear people (0..4). Those who are not in it are at 1.
    pub fn set_volumes(&self, volumes: std::collections::HashMap<UserId, f32>) {
        self.mixer.lock().volumes = volumes.into_iter().map(|(u, v)| (u, v.clamp(0.0, 4.0))).collect();
    }
    pub fn set_audio(&self, settings: AudioSettings) {
        *self.shared.audio.lock() = settings;
        self.shared.check_devices.store(true, Ordering::Relaxed);
    }
    /// From which side we hear people: -1 is left, 1 is right. Those who are not in it are in the middle.
    pub fn set_places(&self, places: std::collections::HashMap<UserId, f32>) {
        self.mixer.lock().places = places;
    }

    /// Whether we have the DJ role on this TeamSpeak server.
    pub fn is_dj(&self) -> bool {
        self.shared.dj.load(Ordering::Relaxed)
    }

    /// Play one of the app's own sounds on our speakers. Silent while deafened.
    pub fn cue(&self, cue: Cue) {
        self.mixer.lock().cues.play(0, cue.clip(), 1.0);
    }

    /// The soundboard of this connection.
    pub fn sounds(&self) -> SoundPlayer {
        SoundPlayer { shared: self.shared.clone(), mixer: self.mixer.clone() }
    }

    pub fn upload_file(&self, path: PathBuf, wake: impl Fn() + Send + Sync + 'static) -> Receiver<Transfer> {
        let (tx, rx) = crossbeam_channel::unbounded();
        let Net::Dusk(n) = &self.net else { return unsupported_transfer(tx, rx, true) };
        let dusk::Place { server, file_token: token } = *n.place.lock();
        let (conn, sn) = (n.door.connector.clone(), n.door.server_name.clone());
        n.rt.spawn(async move {
            let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            let res = upload(server, (&conn, sn), token, &path, &name, &tx, &wake).await;
            let _ = tx.send(Transfer {
                name,
                upload: true,
                done: 0,
                total: 0,
                finished: true,
                error: res.err().map(|e| e.to_string()),
            });
            wake();
        });
        rx
    }

    pub fn download_file(&self, file: FileInfo, dest: PathBuf, wake: impl Fn() + Send + Sync + 'static) -> Receiver<Transfer> {
        let (tx, rx) = crossbeam_channel::unbounded();
        let Net::Dusk(n) = &self.net else { return unsupported_transfer(tx, rx, false) };
        let dusk::Place { server, file_token: token } = *n.place.lock();
        let (conn, sn) = (n.door.connector.clone(), n.door.server_name.clone());
        n.rt.spawn(async move {
            let res = download(server, (&conn, sn), token, &file, &dest, &tx, &wake).await;
            let _ = tx.send(Transfer {
                name: file.name,
                upload: false,
                done: file.size,
                total: file.size,
                finished: true,
                error: res.err().map(|e| e.to_string()),
            });
            wake();
        });
        rx
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Relaxed);
    }
}

/// Host and port of an address as people type it: a name, an IPv4 or an IPv6 address (with or
/// without brackets), and maybe a port.
fn split_address(addr: &str, default: u16) -> Option<(&str, u16)> {
    if addr.parse::<std::net::Ipv6Addr>().is_ok() {
        return Some((addr, default));
    }
    if let Some((host, rest)) = addr.strip_prefix('[').and_then(|a| a.split_once(']')) {
        let port = if rest.is_empty() { default } else { rest.strip_prefix(':')?.parse().ok()? };
        return Some((host, port));
    }
    let (host, port) = match addr.split_once(':') {
        Some((host, port)) => (host, port.parse().ok()?),
        None => (addr, default),
    };
    (!host.is_empty()).then_some((host, port))
}

/// Which kind of server answers at an address. `None` when neither does, which does not prove that
/// there is none: TeamSpeak has more ways to look up an address than are tried here.
pub fn find_server(addr: &str) -> Option<ServerKind> {
    const PATIENCE: Duration = Duration::from_secs(3);
    /// Both can run on one machine, and then TeamSpeak has the preference: an address without a
    /// port means its usual one, while DuskHope's can be given.
    const TEAMSPEAK_FIRST: Duration = Duration::from_secs(1);
    let (tx, rx) = crossbeam_channel::bounded(2);
    let (tx2, a, b) = (tx.clone(), addr.to_string(), addr.to_string());
    thread::spawn(move || tx.send((ServerKind::TeamSpeak, ts::answers(&a, PATIENCE))));
    thread::spawn(move || tx2.send((ServerKind::Dusk, dusk_answers(&b, PATIENCE))));
    let mut end = Instant::now() + PATIENCE;
    let mut found = None;
    while let Ok((kind, answers)) = rx.recv_deadline(end) {
        match kind {
            ServerKind::TeamSpeak if answers => return Some(kind),
            ServerKind::TeamSpeak if found.is_some() => break,
            ServerKind::Dusk if answers => {
                found = Some(kind);
                end = end.min(Instant::now() + TEAMSPEAK_FIRST);
            }
            _ => {}
        }
    }
    found
}

/// Whether something takes connections there. TeamSpeak uses UDP, so it is not that.
fn dusk_answers(addr: &str, patience: Duration) -> bool {
    let Some(mut to) = split_address(addr, DEFAULT_PORT).and_then(|a| a.to_socket_addrs().ok()) else { return false };
    to.any(|a| std::net::TcpStream::connect_timeout(&a, patience).is_ok())
}

/// What a server's certificate is remembered under: the address as typed, not what it resolves to,
/// or whoever controls the DNS could pass off another server as a new one.
fn pin_name(host: &str, port: u16) -> String {
    match host.parse::<std::net::IpAddr>() {
        Ok(ip) => SocketAddr::new(ip, port).to_string(),
        Err(_) => format!("{}:{port}", host.trim_end_matches('.').to_lowercase()),
    }
}

fn now_us() -> u64 {
    use std::time::{SystemTime, UNIX_EPOCH};
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_micros() as u64)
}

async fn read_msg<T: serde::de::DeserializeOwned>(rd: &mut (impl AsyncReadExt + Unpin)) -> anyhow::Result<T> {
    let mut len = [0u8; 4];
    rd.read_exact(&mut len).await?;
    let len = u32::from_le_bytes(len) as usize;
    anyhow::ensure!(len <= MAX_FRAME, "frame too large");
    let mut buf = vec![0u8; len];
    rd.read_exact(&mut buf).await?;
    Ok(decode_body(&buf)?)
}

const FRAME: Duration = Duration::from_millis(20);
const VOICE_BITRATE: i32 = 32_000;
const SOUND_BITRATE: i32 = 96_000;

/// Waits for microphone frames, which normally pace the encoder. When there is no microphone
/// (none present, permission denied, stalled) it paces playing sounds with the system clock.
struct FrameSource {
    frames: Receiver<Vec<f32>>,
    last_mic: Option<Instant>,
    next_tick: Instant,
}

impl FrameSource {
    /// The next microphone frame, or `None` if there is none right now.
    fn next(&mut self, sounds_playing: bool) -> Option<Vec<f32>> {
        let wait = if sounds_playing && self.mic_gone() {
            let now = Instant::now();
            // Resynchronise instead of bursting after a pause.
            self.next_tick = if now > self.next_tick + FRAME * 5 { now } else { self.next_tick + FRAME };
            self.next_tick.saturating_duration_since(now)
        } else if sounds_playing || self.mic_gone() {
            FRAME * 2 // stay responsive to sounds starting or the microphone dying
        } else {
            FRAME * 5 // some devices deliver several frames at a time
        };
        match self.frames.recv_timeout(wait) {
            Ok(f) => {
                self.last_mic = Some(Instant::now());
                Some(f)
            }
            Err(RecvTimeoutError::Timeout) => None,
            Err(RecvTimeoutError::Disconnected) => {
                thread::sleep(wait);
                None
            }
        }
    }

    /// Whether a missing frame means "tick anyway" rather than "the microphone is a bit late".
    fn mic_gone(&self) -> bool {
        self.last_mic.is_none_or(|t| t.elapsed() >= Duration::from_millis(200))
    }
}

fn encoder(sound: bool) -> audiopus::coder::Encoder {
    use audiopus::{coder::Encoder, Application, Bitrate, Channels, SampleRate, Signal};
    let app = if sound { Application::Audio } else { Application::Voip };
    let mut enc = Encoder::new(SampleRate::Hz48000, Channels::Mono, app).expect("opus encoder");
    let _ = enc.set_bitrate(Bitrate::BitsPerSecond(if sound { SOUND_BITRATE } else { VOICE_BITRATE }));
    if sound {
        let _ = enc.set_signal(Signal::Music);
        let _ = enc.set_complexity(10);
    } else {
        let _ = enc.set_inband_fec(true);
        let _ = enc.set_packet_loss_perc(8);
        let _ = enc.set_complexity(7);
    }
    enc
}

fn encode_loop(frames: Receiver<Vec<f32>>, played: Receiver<Vec<f32>>, mut sink: VoiceSink, sh: Arc<Shared>) {
    let mut voice_enc = encoder(false);
    // The speech encoder filters and distorts music and effects, so sounds get their own.
    let mut sound_enc = encoder(true);
    let mut cleaner = clean::Cleaner::new(played);

    let mut seq: u64 = 0;
    let mut opus_buf = [0u8; 480] /* TeamSpeak packets hold 487 */;
    let mut hangover = 0u32;
    let mut was_transmitting = false;
    let mut was_playing = false;
    let mut last_keepalive = Instant::now() - Duration::from_secs(10);
    let mut source = FrameSource { frames, last_mic: None, next_tick: Instant::now() };

    while !sh.stop.load(Ordering::Relaxed) {
        let playing = sh.sounds.lock().active();
        let mut mic = source.next(playing).filter(|f| f.len() == FRAME_SAMPLES);
        if let Some(frame) = &mut mic {
            let (echo, noise) = {
                let a = sh.audio.lock();
                (a.echo, a.noise)
            };
            cleaner.clean(frame, echo, noise);
        }

        let mic_open = mic.as_ref().is_some_and(|frame| {
            let level = rms(frame);
            sh.level.store(level.to_bits(), Ordering::Relaxed);
            let open = match sh.mode.load(Ordering::Relaxed) {
                0 => true,
                1 => {
                    if level > f32::from_bits(sh.vad_threshold.load(Ordering::Relaxed)) {
                        hangover = 15; // 300 ms tail so word endings are not clipped
                    }
                    let on = hangover > 0;
                    hangover = hangover.saturating_sub(1);
                    on
                }
                _ => sh.ptt.load(Ordering::Relaxed),
            };
            open && !sh.muted.load(Ordering::Relaxed)
        });

        // One 20 ms tick: a microphone frame, or our own clock when there is no microphone.
        let have_mic = mic.is_some();
        let tick = have_mic || (playing && source.mic_gone());
        if playing && !tick {
            continue; // microphone frame is late: keep the talk spurt going
        }
        let mut frame = match mic {
            Some(f) if mic_open => f,
            _ => vec![0.0; FRAME_SAMPLES],
        };
        if playing {
            sh.sounds.lock().mix_into(&mut frame);
            frame.iter_mut().for_each(|s| *s = sound::limit(*s));
        }
        let transmit = mic_open || playing;
        sh.transmitting.store(transmit, Ordering::Relaxed);

        if transmit {
            let enc = if playing { &mut sound_enc } else { &mut voice_enc };
            if playing != was_playing {
                was_playing = playing;
                let _ = audiopus::coder::GenericCtl::reset_state(enc); // what it last heard is long gone
            }
            seq += 1;
            if let Ok(n) = enc.encode_float(&frame, &mut opus_buf) {
                // Single-byte packets are Opus DTX/silence markers; empty ones mean keep-alive.
                if n > 1 {
                    (sink.send)(seq, &opus_buf[..n]);
                }
            }
        } else if have_mic {
            seq += 1; // silent tick keeps receivers able to tell loss from silence
        }
        if was_transmitting && !transmit {
            (sink.end_talk)();
        }
        was_transmitting = transmit;

        if !transmit && last_keepalive.elapsed() >= Duration::from_secs(2) {
            if let Some(k) = sink.keepalive.as_mut() {
                seq += 1;
                k(seq);
            }
            last_keepalive = Instant::now();
        }
    }
}

async fn upload(
    server: SocketAddr,
    tls: (&tokio_rustls::TlsConnector, rustls::pki_types::ServerName<'static>),
    token: [u8; 16],
    path: &Path,
    name: &str,
    tx: &Sender<Transfer>,
    wake: &(impl Fn() + Send + Sync),
) -> anyhow::Result<()> {
    let mut f = tokio::fs::File::open(path).await?;
    let size = f.metadata().await?.len();
    let mut s = tls.0.connect(tls.1, TcpStream::connect(server).await?).await?;
    s.write_all(&encode_frame(&Hello::File(FileReq::Upload { token, name: name.into(), size }))?).await?;
    match read_msg::<FileResp>(&mut s).await? {
        FileResp::Ok { .. } => {}
        FileResp::Err(e) => bail!(e),
    }
    let mut buf = vec![0u8; 64 * 1024];
    let mut done = 0u64;
    loop {
        let n = f.read(&mut buf).await?;
        if n == 0 {
            break;
        }
        s.write_all(&buf[..n]).await?;
        done += n as u64;
        let _ = tx.send(Transfer { name: name.into(), upload: true, done, total: size, finished: false, error: None });
        wake();
    }
    s.flush().await?;
    match read_msg::<FileResp>(&mut s).await? {
        FileResp::Ok { .. } => Ok(()),
        FileResp::Err(e) => bail!(e),
    }
}

async fn download(
    server: SocketAddr,
    tls: (&tokio_rustls::TlsConnector, rustls::pki_types::ServerName<'static>),
    token: [u8; 16],
    file: &FileInfo,
    dest: &Path,
    tx: &Sender<Transfer>,
    wake: &(impl Fn() + Send + Sync),
) -> anyhow::Result<()> {
    let mut s = tls.0.connect(tls.1, TcpStream::connect(server).await?).await?;
    s.write_all(&encode_frame(&Hello::File(FileReq::Download { token, id: file.id }))?).await?;
    let size = match read_msg::<FileResp>(&mut s).await? {
        FileResp::Ok { size } => size,
        FileResp::Err(e) => bail!(e),
    };
    let mut out = tokio::fs::File::create(dest).await?;
    let mut buf = vec![0u8; 64 * 1024];
    let mut done = 0u64;
    while done < size {
        let want = buf.len().min((size - done) as usize);
        let n = s.read(&mut buf[..want]).await?;
        anyhow::ensure!(n > 0, "connection closed early");
        out.write_all(&buf[..n]).await?;
        done += n as u64;
        let _ = tx.send(Transfer { name: file.name.clone(), upload: false, done, total: size, finished: false, error: None });
        wake();
    }
    out.flush().await?;
    Ok(())
}

/// Per-user config directory. `DUSKHOPE_CONFIG_DIR` overrides it (set on Android, where `dirs` has none).
pub fn config_dir() -> std::path::PathBuf {
    std::env::var_os("DUSKHOPE_CONFIG_DIR")
        .map(std::path::PathBuf::from)
        .or_else(dirs::config_dir)
        .unwrap_or_else(|| std::path::PathBuf::from("."))
        .join("DuskHope")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_as_people_type_them() {
        let pin = |a: &str| split_address(a, DEFAULT_PORT).map(|(h, p)| pin_name(h, p));
        for (typed, want) in [
            ("Voice.Example.com", "voice.example.com:7878"),
            ("voice.example.com.:99", "voice.example.com:99"),
            ("10.0.0.1", "10.0.0.1:7878"),
            ("10.0.0.1:99", "10.0.0.1:99"),
            ("::1", "[::1]:7878"),
            ("[::1]", "[::1]:7878"),
            ("[::1]:99", "[::1]:99"),
        ] {
            assert_eq!(pin(typed).as_deref(), Some(want), "{typed}");
        }
        for bad in ["", ":99", "host:", "host:port", "host:1:2", "[::1]99"] {
            assert_eq!(pin(bad), None, "{bad}");
        }
    }

    /// Run the encoder for `run`, returning (voice packets sent, talk spurts ended, keep-alives).
    fn encode(shared: &Arc<Shared>, frames: Receiver<Vec<f32>>, run: Duration) -> (usize, usize, usize) {
        let n: [Arc<AtomicU32>; 3] = Default::default();
        let [sent, ended, alive] = n.clone();
        let sink = VoiceSink {
            send: Box::new(move |_, _| { sent.fetch_add(1, Ordering::Relaxed); }),
            end_talk: Box::new(move || { ended.fetch_add(1, Ordering::Relaxed); }),
            keepalive: Some(Box::new(move |_| { alive.fetch_add(1, Ordering::Relaxed); })),
        };
        let sh = shared.clone();
        let t = thread::spawn(move || encode_loop(frames, crossbeam_channel::never(), sink, sh));
        thread::sleep(run);
        shared.stop.store(true, Ordering::Relaxed);
        t.join().unwrap();
        let get = |i: usize| n[i].load(Ordering::Relaxed) as usize;
        (get(0), get(1), get(2))
    }

    #[test]
    fn finds_out_which_server_it_is() {
        // Answers like TeamSpeak (UDP) and takes connections like DuskHope (TCP).
        let server = |ts: bool, dusk: bool| {
            let tcp = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let at = tcp.local_addr().unwrap();
            let udp = std::net::UdpSocket::bind(at).unwrap();
            thread::spawn(move || {
                let mut buf = [0; 64];
                while let Ok((n, from)) = udp.recv_from(&mut buf) {
                    assert!(buf[..n].starts_with(b"TS3INIT1"));
                    if ts {
                        let _ = udp.send_to(b"TS3INIT1 and more", from);
                    }
                }
            });
            (at.to_string(), dusk.then_some(tcp))
        };
        for (ts, dusk, want) in [
            (true, false, Some(ServerKind::TeamSpeak)),
            (false, true, Some(ServerKind::Dusk)),
            (true, true, Some(ServerKind::TeamSpeak)),
            (false, false, None),
        ] {
            let (at, _tcp) = server(ts, dusk);
            assert_eq!(find_server(&at), want, "TeamSpeak {ts}, DuskHope {dusk}");
        }
        assert_eq!(find_server("not an address"), None);
    }

    #[test]
    fn sounds_play_without_a_microphone() {
        let shared = new_shared();
        shared.sounds.lock().play(1, sound::test_clip(FRAME_SAMPLES * 10, 0.3), 1.0);
        let (tx, rx) = crossbeam_channel::bounded(1);
        drop(tx);
        let (sent, ended, alive) = encode(&shared, rx, Duration::from_millis(800));
        assert_eq!((sent, ended), (10, 1));
        assert!(alive >= 1, "a listener without a microphone still needs keep-alives");
    }

    #[test]
    fn sounds_play_while_muted_but_the_microphone_does_not() {
        for clip_frames in [0, 10] {
            let shared = new_shared();
            shared.muted.store(true, Ordering::Relaxed);
            shared.mode.store(MicMode::Open as u8, Ordering::Relaxed);
            if clip_frames > 0 {
                shared.sounds.lock().play(1, sound::test_clip(FRAME_SAMPLES * clip_frames, 0.3), 1.0);
            }
            let (tx, rx) = crossbeam_channel::bounded(64);
            for _ in 0..30 {
                tx.send(vec![0.5; FRAME_SAMPLES]).unwrap();
            }
            let (sent, _, _) = encode(&shared, rx, Duration::from_millis(400));
            assert_eq!(sent, clip_frames);
        }
    }
}
