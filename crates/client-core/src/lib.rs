//! DuskHope client engine: no UI code, so the same core can back every native front-end.

mod audio;
mod clean;
mod dusk;
#[cfg(test)]
mod files_e2e;
#[cfg(test)]
mod dusk_people_e2e;
mod level;
mod link;
mod mixer;
mod noise;
mod permission;
#[cfg(target_os = "linux")]
pub mod portal;
mod sound;
mod srv;
#[cfg(test)]
mod bans_e2e;
#[cfg(test)]
mod key_e2e;
#[cfg(test)]
mod line_e2e;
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
#[cfg(test)]
mod music_e2e;
#[cfg(test)]
mod status_e2e;
mod status;
mod tls;
mod transfer;
mod ts;
mod ts_bans;
mod ts_files;
#[cfg(test)]
mod ts_files_e2e;
mod ts_link;
mod ts_looks;
#[cfg(test)]
mod ts_facts_e2e;
#[cfg(test)]
mod ts_looks_e2e;
mod ts_streams;
#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
mod ts_streams_e2e;
mod video;
#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
mod video_e2e;

pub use audio::{automatic, system_device, devices, AUTOMATIC, SYSTEM, DeviceName, Side};
pub use sound::{Clip, Cue, SoundId, MAX_CLIP_SECS, SOUND_EXTENSIONS};
pub use ts::{prove_identity, saved_identity, Proof};
pub use ts_link::{clean_name, shared_files};
pub use ts_looks::{GroupLook, Look, Looks, Miss, FIRST_ICON};
pub use tls::TlsTrust;
pub use permission::{ask_permission, open_permission_page, permission, Device, Permission, PERMISSION_PAGES};
pub use ts_bans::ServerBan;
pub use video::{Frame, Watch, WatchStatus};
#[cfg(target_os = "android")]
pub use video::phone;
pub use video::{cameras, previews, sound_possible, sources, CAMERAS, Share, ShareStatus, Source, SourceKind};

use std::{
    collections::HashMap,
    net::SocketAddr,
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, AtomicU32, AtomicU8, Ordering},
        OnceLock,
        Arc,
    },
    thread,
    time::{Duration, Instant},
};

use anyhow::Context;
use crossbeam_channel::{Receiver, RecvTimeoutError, Sender};
use duskhope_protocol::{
    decode_body, ClientMsg, DEFAULT_PORT, FRAME_SAMPLES, MAX_FRAME,
};
use parking_lot::Mutex;
use tokio::{
    io::AsyncReadExt,
    sync::mpsc::{unbounded_channel, UnboundedSender},
};

pub use duskhope_protocol::{
    text, video::{ShareInfo, VideoKind}, Change, Line, LineId, Reaction, ShareId, Shared as SharedFile,
    music, Access, AccountInfo, BanInfo, ChannelId, ChannelInfo, FileId, FileInfo, Muted, OldLine, Role, UserId, MAX_AVATAR_LEN, MAX_AWAY_LEN, MAX_DEPTH, MAX_NAME_LEN,
    Quality, ReportInfo, Setup, MAX_POKE_LEN, MAX_REASON_LEN, MAX_REPORTED_LEN, MAX_WHY_LEN, MAX_SECRET_LEN, MAX_SERVER_NAME_LEN, MIN_SECRET_LEN, NO_ACCOUNT,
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
    /// They control the music bot of a DuskHope server.
    pub dj: bool,
    /// Ids of their server groups on TeamSpeak.
    pub groups: Vec<u64>,
    /// Their TeamSpeak identity: the same whenever they come, whatever their name. On DuskHope it is up to the app.
    pub uid: Option<String>,
    /// The other signs of TeamSpeak.
    pub status: Status,
    /// Changes with their picture, and is empty if they have none. With `uid`.
    pub avatar: String,
    pub channel_group: u64,
    /// The number of an icon of their own, or 0.
    pub icon: u32,
}

impl From<duskhope_protocol::UserInfo> for UserInfo {
    fn from(u: duskhope_protocol::UserInfo) -> Self {
        Self { id: u.id, name: u.name, channel: u.channel, ..Default::default() }
    }
}

use mixer::Mixer;
pub use status::Status;
use transfer::Report;

/// A channel in display order; `depth` is how many others it is inside of.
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
    /// The number of its icon on TeamSpeak, or 0.
    pub icon: u32,
    /// How good voices sound, on DuskHope. Comes with [`Event::SetUps`].
    pub quality: Quality,
    /// Whoever does nothing for so many minutes is moved here, on DuskHope. Comes with it, too.
    pub idle: Option<u16>,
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
    /// See the bans and lift them.
    pub bans: bool,
    /// Ask to speak where not everyone may (TeamSpeak).
    pub ask_to_speak: bool,
    /// Let others speak there (TeamSpeak).
    pub let_speak: bool,
    /// Change who has which role, and who may enter which channel (DuskHope).
    pub roles: bool,
    /// Give the server another name (DuskHope).
    pub rename: bool,
    /// Give it a picture, and take away those of others (DuskHope).
    pub banner: bool,
    /// The same for the small one that people have in their lists (DuskHope).
    pub picture: bool,
    pub drop_pictures: bool,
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
    /// The channel that it is in. On TeamSpeak only for a new one.
    pub parent: Option<ChannelId>,
    /// DuskHope, see [`ChannelNode`].
    pub quality: Quality,
    pub idle: Option<u16>,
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
    /// Ask to speak in our channel, or take that back (TeamSpeak).
    AskToSpeak(bool),
    /// Let somebody speak in their channel, or no longer (TeamSpeak).
    LetSpeak { user: UserId, speak: bool },
    /// Lift a ban with all its entries, which [`Event::BanLifted`] answers (TeamSpeak).
    LiftBan(Vec<u32>),
    /// Tell those who look after the server about somebody, which [`Event::Reported`] answers. Everybody may. DuskHope
    /// goes by the name and the number of the message, if it has one, and TeamSpeak by the user.
    Report { about: String, user: Option<UserId>, line: Option<LineId>, said: String, why: String },
    /// Ask for [`Event::People`], or on TeamSpeak for [`Event::Bans`].
    People,
    // The rest is for DuskHope.
    Unban(u32),
    SetRole { account: String, role: Role },
    /// Let an account control the music bot, or no longer.
    SetDj { account: String, on: bool },
    DropAccount(String),
    /// A report has been dealt with.
    CloseReport(u32),
    /// Delete our own account, with all that we wrote and shared with it. [`Event::AccountDropped`] answers.
    DropMe,
    /// Give the server another name.
    Rename(String),
    /// Ours, that of somebody below, or that of the server. A new one comes with [`Client::set_look`].
    DropLook(Look),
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

/// What a server tells about itself.
#[derive(Debug, Clone, PartialEq)]
pub struct Facts {
    pub version: String,
    /// The system it runs on, if it tells.
    pub platform: String,
    /// How long it had been running, and when we heard that.
    pub up: Option<(Duration, std::time::Instant)>,
    /// So many people fit in.
    pub room: Option<u32>,
    /// For everybody who comes. As TeamSpeak writes it, with its tags.
    pub welcome: String,
}

#[derive(Debug, Clone)]
pub enum Event {
    /// After connecting, and to [`Client::ask_facts`]. Older servers of ours never send it.
    Facts(Facts),
    /// What the server is called, after connecting. Servers of ours without a name don't send it.
    ServerName(String),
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
    /// The code of the face that somebody drew, maybe we.
    UserAvatar { user: UserId, avatar: Option<String> },
    /// What was said in a channel we are about to be in, oldest first. Some of it we may know already.
    History { channel: ChannelId, lines: Vec<OldLine> },
    /// Something was said, or a file shared, on a server where that can be changed later. `from` may be gone.
    Said { from: UserId, channel: ChannelId, line: Line },
    /// In place of [`Event::History`] there. What we have from that time on and is not in it, is gone.
    Lines { channel: ChannelId, lines: Vec<Line> },
    Changed { channel: ChannelId, id: LineId, change: Change },
    /// The answer to [`Client::search`], the newest first.
    Found { text: String, lines: Vec<Line>, more: bool },
    /// The answer to [`Client::look_around`]: empty if the message is gone.
    Around { id: LineId, lines: Vec<Line> },
    /// All files, with who shared them.
    SharedFiles(Vec<SharedFile>),
    FilesGone(Vec<FileId>),
    FileShared(FileInfo),
    /// All that are shared: after a reconnect, and on TeamSpeak those of our channel whenever we look.
    Files(Vec<FileInfo>),
    /// We don't get to know which there are (TeamSpeak).
    NoFiles(String),
    /// The channels as they are now (DuskHope; on TeamSpeak it is part of the [`Event::Snapshot`]).
    Channels(Vec<ChannelNode>),
    /// Follows it where a server knows of this: the channels in which something is not as usual.
    SetUps(Vec<Setup>),
    /// After connecting to a DuskHope server: the accounts with a picture, and which one that is, and the same for
    /// the server.
    Looks { people: Vec<(String, String)>, banner: Option<String> },
    LookChanged { what: Look, picture: Option<String> },
    UserRole { user: UserId, role: Role },
    UserDj { user: UserId, dj: bool },
    /// With [`Event::People`], on servers with a music bot.
    Djs(Vec<String>),
    /// The server has a music bot, and this is what it does. `None`: it is off.
    Music(Option<music::Music>),
    MusicShelf(music::Shelf),
    /// The answer to [`music::Ask::Find`].
    SongsFound { text: String, songs: Result<Vec<music::Wanted>, String> },
    /// Somebody in our channel shares something, maybe we. After a [`Event::Reconnected`] or a move, these
    /// come again for all that is shared.
    ShareStarted(ShareInfo),
    ShareEnded(ShareId),
    /// The answer to [`Client::set_secret`].
    SecretSet(Result<(), String>),
    /// The answer to [`Manage::People`].
    People { accounts: Vec<AccountInfo>, bans: Vec<BanInfo> },
    /// Those that are open, the newest first, for moderators of a DuskHope server.
    Reports(Vec<ReportInfo>),
    /// The answer to [`Manage::Report`]. On TeamSpeak an [`Event::ServerError`] says if it failed.
    Reported(Result<(), String>),
    /// Our account is gone, and we are a guest.
    AccountDropped,
    /// The answer to [`Manage::People`] on TeamSpeak. It also comes after a ban was lifted.
    Bans(Result<Vec<ServerBan>, String>),
    /// The answer to [`Manage::LiftBan`].
    BanLifted(Result<(), String>),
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
    /// An id from [`devices`], or [`SYSTEM`]. `None` leaves it to us, see [`automatic`].
    pub microphone: Option<String>,
    /// An id from [`devices`]; `None` is whatever the system uses.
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
    /// The same, held with a key that works in every app.
    ptt_key: AtomicBool,
    muted: AtomicBool,
    deafened: Arc<AtomicBool>,
    /// The server has to hear about the two above.
    tell_muted: tokio::sync::Notify,
    /// f32 bits: linear RMS of the last captured frame.
    level: AtomicU32,
    /// f32 bits: VAD threshold (linear RMS).
    vad_threshold: AtomicU32,
    /// f32 bits: the same, found from the background noise.
    noise_threshold: AtomicU32,
    /// The second one counts.
    vad_auto: AtomicBool,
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
    looks: Mutex<Arc<Looks>>,
    stop: AtomicBool,
    /// Where we are on a DuskHope server.
    channel: AtomicU32,
    /// How good voices sound, where that is not as usual.
    quality: Mutex<HashMap<ChannelId, Quality>>,
    /// What sharing may take on this server, in kbit/s. 0 if it can't be done.
    video_kbps: AtomicU32,
    /// Soundboard clips going out with our voice.
    sounds: Mutex<sound::Player>,
    audio: Mutex<AudioSettings>,
    /// Look at the devices now, not in a while.
    check_devices: AtomicBool,
    /// Wait until something happens, instead of looking for it all the time.
    watcher: OnceLock<thread::Thread>,
    devices: OnceLock<thread::Thread>,
    /// What tests speak into.
    #[cfg(test)]
    mic: Mutex<Option<Sender<Vec<f32>>>>,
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

/// What people share on TeamSpeak goes straight from one to the other.
struct Direct {
    hub: Arc<ts_streams::Hub>,
    /// Only for those who use it.
    rt: std::sync::OnceLock<tokio::runtime::Runtime>,
}

impl Direct {
    fn rt(&self) -> Option<&tokio::runtime::Runtime> {
        if self.rt.get().is_none() {
            let new = tokio::runtime::Builder::new_multi_thread().worker_threads(2).thread_name("direct").enable_all().build();
            let _ = self.rt.set(new.inspect_err(|e| tracing::error!("no threads for sharing: {e}")).ok()?);
        }
        self.rt.get()
    }
}

pub struct Client {
    net: Net,
    direct: Option<Direct>,
    shared: Arc<Shared>,
    mixer: Arc<Mutex<Mixer>>,
    pub kind: ServerKind,
    pub tls_trust: TlsTrust,
    pub welcome: Welcome,
    events: Receiver<Event>,
    audio_errors: Arc<Mutex<Vec<String>>>,
}

fn new_shared() -> Arc<Shared> {
    Arc::new(Shared {
        mode: AtomicU8::new(MicMode::Vad as u8),
        ptt: AtomicBool::new(false),
        ptt_key: AtomicBool::new(false),
        muted: AtomicBool::new(false),
        deafened: Arc::new(AtomicBool::new(false)),
        tell_muted: tokio::sync::Notify::new(),
        level: AtomicU32::new(0),
        vad_threshold: AtomicU32::new(0.015f32.to_bits()),
        noise_threshold: AtomicU32::new(noise::Noise::default().threshold().to_bits()),
        vad_auto: AtomicBool::new(true),
        transmitting: AtomicBool::new(false),
        udp_ok: AtomicBool::new(false),
        dj: AtomicBool::new(false),
        groups: Mutex::default(),
        role: Mutex::default(),
        rights: Mutex::default(),
        looks: Mutex::default(),
        stop: AtomicBool::new(false),
        channel: AtomicU32::new(0),
        quality: Mutex::default(),
        video_kbps: AtomicU32::new(0),
        sounds: Mutex::default(),
        audio: Mutex::default(),
        check_devices: AtomicBool::new(false),
        watcher: OnceLock::new(),
        devices: OnceLock::new(),
        #[cfg(test)]
        mic: Mutex::default(),
    })
}

impl Shared {
    fn vad_threshold(&self) -> f32 {
        let from = if self.vad_auto.load(Ordering::Relaxed) { &self.noise_threshold } else { &self.vad_threshold };
        f32::from_bits(from.load(Ordering::Relaxed))
    }

    /// Something changed that the UI shows.
    fn look(&self) {
        self.watcher.get().into_iter().for_each(thread::Thread::unpark);
    }

    fn look_at_devices(&self) {
        self.devices.get().into_iter().for_each(thread::Thread::unpark);
    }

    fn set_udp_ok(&self, ok: bool) {
        if self.udp_ok.swap(ok, Ordering::Relaxed) != ok {
            self.look();
        }
    }

    /// In our channel.
    fn quality(&self) -> Quality {
        self.quality.lock().get(&self.channel.load(Ordering::Relaxed)).copied().unwrap_or_default()
    }

    fn muted_now(&self) -> Muted {
        Muted { microphone: self.muted.load(Ordering::Relaxed), speakers: self.deafened.load(Ordering::Relaxed) }
    }
}

/// Which versions of our voice are sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct VoiceWanted {
    normal: bool,
    /// The normal one twice.
    twice: bool,
    /// One that needs little of the connection.
    light: bool,
}

/// How encoded voice leaves the machine; the backend decides (encrypted UDP, TeamSpeak, …). `seq` counts 20 ms
/// ticks, and is never used twice.
trait VoiceSink: Send {
    fn wanted(&self) -> VoiceWanted {
        VoiceWanted { normal: true, twice: false, light: false }
    }
    fn send(&mut self, seq: u64, normal: Option<&[u8]>, light: Option<&[u8]>);
    fn end_talk(&mut self, seq: u64);
    /// Called again and again, about every tick.
    fn tick(&mut self) {}
    /// Nobody has spoken for a while. Whether it used the number.
    fn keep_alive(&mut self, _seq: u64) -> bool {
        false
    }
}

/// Start the encoder thread and open the audio devices (on their own thread, which owns
/// the non-Send cpal streams, so a slow device or permission prompt never blocks the UI).
fn start_voice(
    shared: &Arc<Shared>,
    mixer: &Arc<Mutex<Mixer>>,
    sink: impl VoiceSink + 'static,
    wake: Arc<dyn Fn() + Send + Sync>,
) -> anyhow::Result<Arc<Mutex<Vec<String>>>> {
    let (frame_tx, frame_rx): (Sender<Vec<f32>>, Receiver<Vec<f32>>) = crossbeam_channel::bounded(16);
    let (played_tx, played_rx) = crossbeam_channel::bounded(16);
    {
        let shared = shared.clone();
        thread::Builder::new().name("voice-tx".into()).spawn(move || encode_loop(frame_rx, played_rx, sink, shared))?;
    }
    let audio_errors = Arc::new(Mutex::new(Vec::new()));
    #[cfg(test)]
    shared.mic.lock().replace(frame_tx.clone());
    // Unit tests drive the mixer themselves; real devices would compete with them for frames.
    if !cfg!(test) {
        let (errs, mixer, shared) = (audio_errors.clone(), mixer.clone(), shared.clone());
        thread::Builder::new().name("audio-init".into()).spawn(move || {
            let (mut mic, mut speakers): (Option<audio::Device>, Option<audio::Device>) = (None, None);
            // Devices come and go (headphones, permission given later): keep both open.
            let mut wait = Duration::ZERO;
            let mut checked = Instant::now();
            let _ = shared.devices.set(thread::current());
            while !shared.stop.load(Ordering::Relaxed) {
                thread::park_timeout(Duration::from_millis(500).min(wait));
                let broke = [&mic, &speakers].into_iter().flatten().any(audio::Device::broke);
                if !shared.check_devices.swap(false, Ordering::Relaxed) && !broke && checked.elapsed() < wait {
                    continue;
                }
                let AudioSettings { microphone, speakers: speaker, .. } = shared.audio.lock().clone();
                let microphone = microphone.or_else(|| audio::automatic(speaker.as_deref()));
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
                shared.look();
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
    let _ = shared.watcher.set(thread::current());
    mixer.lock().watcher = Some(thread::current());
    let mut last = None;
    while !shared.stop.load(Ordering::Relaxed) {
        let mut speaking = mixer.lock().speaking();
        speaking.sort_unstable();
        // Nobody tells when somebody stops. All else wakes us.
        let pause = Duration::from_millis(if speaking.is_empty() { 2000 } else { 50 });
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
        thread::park_timeout(pause);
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

/// Our microphone and speakers, for keys that work while another app is in front. As cheap as a [`SoundPlayer`].
#[derive(Clone)]
pub struct Controls(Arc<Shared>);

impl Controls {
    pub fn talk(&self, down: bool) {
        self.0.ptt_key.store(down, Ordering::Relaxed);
    }
    pub fn toggle_muted(&self) {
        self.0.muted.fetch_xor(true, Ordering::Relaxed);
        self.0.tell_muted.notify_one();
    }
    pub fn toggle_deafened(&self) {
        self.0.deafened.fetch_xor(true, Ordering::Relaxed);
        self.0.tell_muted.notify_one();
    }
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
        let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build()?;
        let at = rt.block_on(dusk::servers(addr))?;

        let server_name = rustls::pki_types::ServerName::try_from(host.to_string()).context("bad host name")?;
        let (connector, trust) = tls::connector(&pin_name(host, port), &at[0].to_string(), tls::known_hosts_path())?;
        let door = Arc::new(dusk::Door {
            address: addr.into(),
            connector,
            server_name,
            name: name.into(),
            password: password.into(),
            secret: Mutex::new(secret.filter(|s| !s.is_empty()).map(Into::into)),
        });

        let entered = rt.block_on(door.enter(at, None, false))?;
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
            direct: None,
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
        let (welcome, cmd_tx, hub) = ts::start(params, mixer.clone(), shared.clone(), ev_tx, wake.clone())?;
        let audio_errors = start_voice(&shared, &mixer, ts::Sink(cmd_tx.clone()), wake)?;
        Ok(Self {
            net: Net::Ts(cmd_tx),
            direct: Some(Direct { hub, rt: Default::default() }),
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
        self.events.try_iter().inspect(|e| {
            if let Event::Music(m) = e {
                self.mixer.lock().bot = m.as_ref().map(|m| m.user);
            }
        })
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
        match &self.net {
            Net::Dusk(_) => self.supports_looks(),
            Net::Ts(_) => true,
        }
    }

    /// Whether people and the server can have pictures, and channels a quality and idle people.
    pub fn supports_looks(&self) -> bool {
        matches!(&self.net, Net::Dusk(n) if n.level.load(Ordering::Relaxed) >= 11)
    }

    fn supports_look(&self, what: &Look) -> bool {
        self.supports_looks() && (*what != Look::Server || matches!(&self.net, Net::Dusk(n) if n.level.load(Ordering::Relaxed) >= 14))
    }

    /// Whether everybody sees the faces that people draw, also those of guests.
    pub fn supports_avatars(&self) -> bool {
        matches!(&self.net, Net::Dusk(n) if n.level.load(Ordering::Relaxed) >= 13)
    }

    /// Whether people can be reported to those who look after the server.
    pub fn supports_reports(&self) -> bool {
        self.kind == ServerKind::TeamSpeak || self.may_drop_account()
    }

    /// Whether we can delete our own account, if we have one.
    pub fn may_drop_account(&self) -> bool {
        matches!(&self.net, Net::Dusk(n) if n.level.load(Ordering::Relaxed) >= 12)
    }

    /// Write to one person. Comes back as [`Event::Private`] once the server has taken it.
    pub fn send_private(&self, to: UserId, text: String) {
        match &self.net {
            Net::Dusk(n) if self.supports_private() => drop(n.ctrl.send(ClientMsg::Private { to, text })),
            Net::Dusk(_) => {}
            Net::Ts(tx) => drop(tx.send(ts::TsCmd::Private { to, text })),
        }
    }

    /// Get somebody's attention, with at most [`MAX_POKE_LEN`] characters.
    pub fn poke(&self, user: UserId, text: String) {
        match &self.net {
            Net::Dusk(n) if self.supports_private() => drop(n.ctrl.send(ClientMsg::Poke { user, text })),
            Net::Dusk(_) => {}
            Net::Ts(tx) => drop(tx.send(ts::TsCmd::Poke { to: user, text })),
        }
    }

    /// Whether others can see here that we are away.
    pub fn supports_away(&self) -> bool {
        match &self.net {
            Net::Dusk(n) => n.level.load(Ordering::Relaxed) >= 1,
            Net::Ts(_) => true,
        }
    }

    /// Show everybody the face that we drew, or no longer.
    pub fn set_avatar(&self, code: Option<String>) {
        if let Net::Dusk(n) = &self.net {
            if self.supports_avatars() {
                let _ = n.ctrl.send(ClientMsg::Avatar(code));
            }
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
            Net::Dusk(n) => {
                let role = *self.shared.role.lock();
                let rename = role == Role::Admin && n.level.load(Ordering::Relaxed) >= 10;
                let (admin, staff) = (role == Role::Admin, role >= Role::Moderator);
                Rights { add_channels: admin, edit_channels: admin, drop_channels: admin, people: staff, ban: staff, bans: staff, roles: admin, rename, banner: admin && self.supports_looks(), picture: admin && self.supports_look(&Look::Server), drop_pictures: staff && self.supports_looks(), ..Default::default() }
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
        let set_up = |id, w: ChannelWish| ClientMsg::SetUp { id, name: w.name, access: w.access, parent: w.parent, quality: w.quality, idle: w.idle };
        let _ = n.ctrl.send(match what {
            Manage::AddChannel(w) if self.supports_looks() => set_up(None, w),
            Manage::EditChannel(id, w) if self.supports_looks() => set_up(Some(id), w),
            Manage::AddChannel(w) if self.supports_changes() => ClientMsg::PutChannel { id: None, name: w.name, access: w.access, parent: w.parent },
            Manage::EditChannel(id, w) if self.supports_changes() => ClientMsg::PutChannel { id: Some(id), name: w.name, access: w.access, parent: w.parent },
            Manage::AddChannel(w) => ClientMsg::AddChannel { name: w.name, access: w.access },
            Manage::EditChannel(id, w) => ClientMsg::EditChannel { id, name: w.name, access: w.access },
            Manage::DropChannel(id) => ClientMsg::DropChannel(id),
            Manage::Move { user, channel } => ClientMsg::Move { user, channel },
            Manage::Kick { user, reason } => ClientMsg::Kick { user, reason },
            Manage::Ban { user, reason, minutes } => ClientMsg::Ban { user, reason, minutes },
            Manage::Unban(id) => ClientMsg::Unban(id),
            Manage::SetRole { account, role } => ClientMsg::SetRole { account, role },
            Manage::SetDj { .. } if !self.supports_music() => return,
            Manage::SetDj { account, on } => ClientMsg::SetDj { account, on },
            Manage::DropAccount(account) => ClientMsg::DropAccount(account),
            Manage::People => ClientMsg::People,
            Manage::Report { .. } | Manage::CloseReport(_) | Manage::DropMe if !self.supports_reports() => return,
            Manage::Report { about, line, said, why, .. } => ClientMsg::Report { about, line, said, why },
            Manage::CloseReport(id) => ClientMsg::CloseReport(id),
            Manage::DropMe => ClientMsg::DropMe,
            Manage::Rename(_) if !self.rights().rename => return,
            Manage::Rename(name) => ClientMsg::Rename(name),
            Manage::DropLook(what) => match what.on_dusk() {
                Some(on_dusk) if self.supports_look(&what) => ClientMsg::DropLook(on_dusk),
                _ => return,
            },
            Manage::Group { .. } | Manage::LiftBan(_) | Manage::AskToSpeak(_) | Manage::LetSpeak { .. } => return,
        });
    }

    /// The TeamSpeak server groups we are in.
    pub fn server_groups(&self) -> Vec<String> {
        self.shared.groups.lock().clone()
    }

    /// Whether messages can be changed, deleted, reacted to and searched for on the server, and channels be
    /// inside others.
    pub fn supports_changes(&self) -> bool {
        matches!(&self.net, Net::Dusk(n) if n.level.load(Ordering::Relaxed) >= 4)
    }

    fn supports_music(&self) -> bool {
        matches!(&self.net, Net::Dusk(n) if n.level.load(Ordering::Relaxed) >= 8)
    }

    /// Tell the music bot of a DuskHope server what to do, as a DJ.
    pub fn music(&self, ask: music::Ask) {
        if let (Net::Dusk(n), true) = (&self.net, self.supports_music()) {
            let _ = n.ctrl.send(ClientMsg::Music(ask));
        }
    }

    fn tell(&self, m: ClientMsg) {
        if let Net::Dusk(n) = &self.net {
            if self.supports_changes() {
                let _ = n.ctrl.send(m);
            }
        }
    }

    /// Change a message of ours in this channel.
    pub fn edit_line(&self, id: LineId, text: String) {
        self.tell(ClientMsg::EditLine { id, text });
    }

    /// Delete a message in this channel, and the file with it.
    pub fn drop_line(&self, id: LineId) {
        self.tell(ClientMsg::DropLine(id));
    }

    pub fn drop_file(&self, id: FileId) {
        self.tell(ClientMsg::DropFile(id));
    }

    pub fn react(&self, id: LineId, emoji: String, on: bool) {
        self.tell(ClientMsg::React { id, emoji, on });
    }

    /// Search in all that the server has of this channel, or in what is older than a message.
    pub fn search(&self, text: String, before: Option<LineId>) {
        self.tell(ClientMsg::Search { text, before });
    }

    /// Ask for a message of this channel and those before and after it.
    pub fn look_around(&self, id: LineId) {
        self.tell(ClientMsg::Around(id));
    }

    /// Whether those who watch can hear the computer too.
    pub fn supports_shared_sound(&self) -> bool {
        (self.supports_changes() || (self.direct.is_some() && self.supports_video())) && sound_possible()
    }

    /// Ask a TeamSpeak server about itself again. A DuskHope server said everything at the beginning.
    pub fn ask_facts(&self) {
        if let Net::Ts(tx) = &self.net {
            let _ = tx.send(ts::TsCmd::Facts);
        }
    }

    /// What sharing may take here, in kbit/s. 0 if it can't be done.
    pub fn video_kbps(&self) -> u32 {
        self.shared.video_kbps.load(Ordering::Relaxed)
    }

    /// Whether people can share their screen here.
    pub fn supports_video(&self) -> bool {
        self.shared.video_kbps.load(Ordering::Relaxed) > 0
    }

    /// Share a screen, a window or a camera in our channel, with `sound` also what the computer plays. It ends when we
    /// leave the channel.
    pub fn share(&self, source: Source, sound: bool, wake: impl Fn() + Send + Sync + 'static) -> Option<Share> {
        let sound = sound && self.supports_shared_sound();
        Some(match (&self.net, &self.direct) {
            (Net::Dusk(n), _) => Share::new(&n.rt, video::Way::Server { door: n.door.clone(), place: n.place.clone() }, self.shared.clone(), source, sound, wake),
            (_, Some(d)) => Share::new(d.rt()?, video::Way::Direct(d.hub.clone()), self.shared.clone(), source, sound, wake),
            _ => return None,
        })
    }

    /// See what somebody shares. `wake` is called for every picture.
    pub fn watch(&self, id: ShareId, wake: impl Fn() + Send + Sync + 'static) -> Option<Watch> {
        Some(match (&self.net, &self.direct) {
            (Net::Dusk(n), _) => Watch::new(&n.rt, video::Way::Server { door: n.door.clone(), place: n.place.clone() }, self.mixer.clone(), id, wake),
            (_, Some(d)) => Watch::new(d.rt()?, video::Way::Direct(d.hub.clone()), self.mixer.clone(), id, wake),
            _ => return None,
        })
    }

    /// Whether whoever watches connects to whoever shares, so that both can see the other's IP address.
    pub fn shares_directly(&self) -> bool {
        self.direct.is_some()
    }

    /// Look again which files there are. A TeamSpeak server does not tell when others change them.
    pub fn look_for_files(&self) {
        if let Net::Ts(tx) = &self.net {
            let _ = tx.send(ts::TsCmd::Files(ts_files::Ask::List));
        }
    }

    /// Whether a file is on this server. A link in a chat can lead to any.
    pub fn has_file(&self, file: &FileInfo) -> bool {
        match (ts_link::Spot::of(file.id), &self.welcome.server_uid) {
            (Some(spot), Some(server)) => spot.server.is_none_or(|s| ts_link::uid_hex(&s) == *server),
            (spot, _) => spot.is_none() && self.kind == ServerKind::Dusk,
        }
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
    /// `None` follows the background noise.
    pub fn set_vad_threshold(&self, rms: Option<f32>) {
        if let Some(rms) = rms {
            self.shared.vad_threshold.store(rms.to_bits(), Ordering::Relaxed);
        }
        self.shared.vad_auto.store(rms.is_none(), Ordering::Relaxed);
    }
    /// The one that counts now.
    pub fn vad_threshold(&self) -> f32 {
        self.shared.vad_threshold()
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
    pub fn set_volumes(&self, volumes: HashMap<UserId, f32>) {
        self.mixer.lock().volumes = volumes.into_iter().map(|(u, v)| (u, v.clamp(0.0, 4.0))).collect();
    }
    pub fn set_audio(&self, settings: AudioSettings) {
        *self.shared.audio.lock() = settings;
        self.shared.check_devices.store(true, Ordering::Relaxed);
        self.shared.look_at_devices();
    }
    /// From which side we hear people: -1 is left, 1 is right. Those who are not in it are in the middle.
    pub fn set_places(&self, places: HashMap<UserId, f32>) {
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

    pub fn controls(&self) -> Controls {
        Controls(self.shared.clone())
    }

    /// The soundboard of this connection.
    pub fn sounds(&self) -> SoundPlayer {
        SoundPlayer { shared: self.shared.clone(), mixer: self.mixer.clone() }
    }

    /// Share a file in our channel. The receiver hears how it is going until it is finished.
    pub fn upload_file(&self, path: PathBuf, wake: impl Fn() + Send + Sync + 'static) -> Receiver<Transfer> {
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let (mut report, rx) = Report::new(name, true, 0, Arc::new(wake));
        match &self.net {
            Net::Dusk(n) => {
                let (door, place) = (n.door.clone(), *n.place.lock());
                n.rt.spawn(async move {
                    let result = door.upload(place, &path, &mut report).await;
                    report.end(result);
                });
            }
            Net::Ts(tx) => drop(tx.send(ts::TsCmd::Files(ts_files::Ask::Upload { path, report }))),
        }
        rx
    }

    /// Get a shared file, if it is not larger than `limit`.
    pub fn download_file(&self, file: FileInfo, dest: PathBuf, limit: u64, wake: impl Fn() + Send + Sync + 'static) -> Receiver<Transfer> {
        let (mut report, rx) = Report::new(file.name, false, file.size, Arc::new(wake));
        match (&self.net, ts_link::Spot::of(file.id)) {
            (Net::Dusk(n), None) => {
                let (door, place) = (n.door.clone(), *n.place.lock());
                n.rt.spawn(async move {
                    let result = door.download(place, file.id, &dest, limit, &mut report).await;
                    report.end(result);
                });
            }
            (Net::Ts(tx), Some(spot)) => drop(tx.send(ts::TsCmd::Files(ts_files::Ask::Download { spot, dest, limit, report }))),
            _ => report.end(Err("no such file".into())),
        }
        rx
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Relaxed);
        self.shared.look();
        self.shared.look_at_devices();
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

/// What was found out about an address.
enum Found {
    /// Whether the domain has a record of a DuskHope server.
    Record(bool),
    /// Whether one answers at the address itself, or for TeamSpeak where its record points.
    Answers(ServerKind, bool),
}

/// Which kind of server answers at an address. `None` when neither does, which does not prove that
/// there is none: TeamSpeak has more ways to look up an address than are tried here.
pub fn find_server(addr: &str) -> Option<ServerKind> {
    const PATIENCE: Duration = Duration::from_secs(3);
    let (tx, rx) = crossbeam_channel::bounded(3);
    let ask = |ask: fn(&str, Duration) -> Found| {
        let (tx, addr) = (tx.clone(), addr.to_string());
        thread::spawn(move || tx.send(ask(&addr, PATIENCE)));
    };
    ask(|a, patience| Found::Record(dusk::has_record(a, patience)));
    ask(|a, patience| Found::Answers(ServerKind::TeamSpeak, ts::answers(a, patience)));
    ask(|a, patience| Found::Answers(ServerKind::Dusk, dusk_answers(a, patience)));
    which(&rx, PATIENCE)
}

/// A record is the domain's own word, and counts also when that server is down: with many servers on one
/// machine, what answers at the usual ports is somebody else's. Without one TeamSpeak has the preference:
/// an address without a port means its usual one, while DuskHope's can be given.
fn which(found: &Receiver<Found>, patience: Duration) -> Option<ServerKind> {
    /// How long the others get once one has answered.
    const OTHERS: Duration = Duration::from_secs(1);
    let mut end = Instant::now() + patience;
    let (mut record, mut teamspeak, mut dusk) = (None, None, None);
    while let Ok(f) = found.recv_deadline(end) {
        match f {
            Found::Record(true) => return Some(ServerKind::Dusk),
            Found::Record(false) => record = Some(false),
            Found::Answers(kind, answers) => {
                *(if kind == ServerKind::Dusk { &mut dusk } else { &mut teamspeak }) = Some(answers);
                if answers {
                    end = end.min(Instant::now() + OTHERS);
                }
            }
        }
        if record.is_some() && (teamspeak == Some(true) || teamspeak.is_some() && dusk.is_some()) {
            break;
        }
    }
    match (teamspeak, dusk) {
        (Some(true), _) => Some(ServerKind::TeamSpeak),
        (_, Some(true)) => Some(ServerKind::Dusk),
        _ => None,
    }
}

/// What can be known about a server without going there.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pulse {
    /// It does not answer.
    Down,
    /// It does, but does not say how many people are there. TeamSpeak never does.
    Up,
    People(u32),
    /// The password is wrong.
    Refused,
}

/// Ask a server that we have been on. This takes a few seconds if it is down.
pub fn pulse(kind: ServerKind, addr: &str, password: &str) -> Pulse {
    const PATIENCE: Duration = Duration::from_secs(4);
    match kind {
        ServerKind::Dusk => dusk::census(addr, password, PATIENCE),
        ServerKind::TeamSpeak if ts::answers(addr, PATIENCE) => Pulse::Up,
        ServerKind::TeamSpeak => Pulse::Down,
    }
}

/// Whether something takes connections there. TeamSpeak uses UDP, so it is not that.
fn dusk_answers(addr: &str, patience: Duration) -> bool {
    let Some((host, port)) = split_address(addr, DEFAULT_PORT) else { return false };
    let Ok(rt) = tokio::runtime::Builder::new_current_thread().enable_all().build() else { return false };
    let to = rt.block_on(srv::hosts(host, port)).unwrap_or_default();
    // A DNS lookup may still be running, on a thread that can't be stopped.
    rt.shutdown_background();
    to.iter().any(|a| std::net::TcpStream::connect_timeout(a, patience).is_ok())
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
/// Bits per second of voices and sounds, and with `twice` when every frame is sent twice.
fn bitrate(sound: bool, quality: Quality, twice: bool) -> i32 {
    match (sound, quality, twice) {
        (false, Quality::Low, false) => 16_000,
        (false, Quality::Low, true) => 12_000,
        (false, Quality::Normal, false) => 32_000,
        (false, Quality::Normal, true) => 24_000,
        (false, Quality::High, false) => 80_000,
        (false, Quality::High, true) => 48_000,
        (true, Quality::Low, false) => 32_000,
        (true, Quality::Low, true) => 24_000,
        (true, _, false) => 96_000,
        (true, _, true) => 64_000,
    }
}
/// Of the light version. The headers of its packets take 3 kbit/s more, those of all others 17.
const LIGHT_BITRATE: i32 = 6_000;
/// The most bytes in one of its frames. What is hard to encode would take twice of what it should otherwise.
const LIGHT_MOST: usize = 17;
/// Nobody hears what is quieter than this, about -70 dB.
const SILENCE: f32 = 0.0003;
/// Muted for so long, the microphone needs no more cleaning.
const LONG_MUTED: u32 = 500;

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

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Voice,
    Sound,
    Light,
}

fn encoder(kind: Kind) -> audiopus::coder::Encoder {
    use audiopus::{coder::Encoder, Application, Bitrate, Channels, SampleRate, Signal};
    let app = if kind == Kind::Sound { Application::Audio } else { Application::Voip };
    let mut enc = Encoder::new(SampleRate::Hz48000, Channels::Mono, app).expect("opus encoder");
    let bitrate = match kind {
        Kind::Light => LIGHT_BITRATE,
        _ => bitrate(kind == Kind::Sound, Quality::Normal, false),
    };
    let _ = enc.set_bitrate(Bitrate::BitsPerSecond(bitrate));
    match kind {
        Kind::Voice => {
            let _ = enc.set_inband_fec(true);
            let _ = enc.set_packet_loss_perc(8);
            // From 7 on it also finds out whether it is music, which takes half as much again and voice is not.
            let _ = enc.set_complexity(5);
        }
        Kind::Sound => {
            let _ = enc.set_signal(Signal::Music);
            let _ = enc.set_complexity(10);
        }
        Kind::Light => {
            let _ = enc.set_signal(Signal::Voice);
            let _ = enc.set_complexity(5);
        }
    }
    enc
}

/// An encoder, from when it is needed on.
struct Coder {
    kind: Kind,
    enc: Option<audiopus::coder::Encoder>,
    /// The tick of the last frame.
    last: u64,
    /// What it is set to.
    way: (Quality, bool),
    buf: [u8; 480], // TeamSpeak packets hold 487
}

impl Coder {
    fn new(kind: Kind) -> Self {
        Self { kind, enc: None, last: 0, way: (Quality::Normal, false), buf: [0; 480] }
    }

    fn encode(&mut self, seq: u64, frame: &[f32], way: (Quality, bool)) -> Option<&[u8]> {
        use audiopus::{coder::GenericCtl, Bitrate};
        let enc = self.enc.get_or_insert_with(|| encoder(self.kind));
        if self.last != 0 && seq - self.last > 100 {
            let _ = enc.reset_state(); // what it last heard is long gone
        }
        self.last = seq;
        if self.kind != Kind::Light && std::mem::replace(&mut self.way, way) != way {
            let _ = enc.set_bitrate(Bitrate::BitsPerSecond(bitrate(self.kind == Kind::Sound, way.0, way.1)));
        }
        let most = if self.kind == Kind::Light { LIGHT_MOST } else { self.buf.len() };
        let n = enc.encode_float(frame, &mut self.buf[..most]).ok()?;
        // Single-byte packets are Opus DTX/silence markers; empty ones mean keep-alive.
        (n > 1).then(|| &self.buf[..n])
    }
}

fn encode_loop(frames: Receiver<Vec<f32>>, played: Receiver<Vec<f32>>, mut sink: impl VoiceSink, sh: Arc<Shared>) {
    let mut voice = Coder::new(Kind::Voice);
    // The speech encoder filters and distorts music and effects, so sounds get their own.
    let mut sounds = Coder::new(Kind::Sound);
    let mut light = Coder::new(Kind::Light);
    let mut cleaner = clean::Cleaner::new(played);
    let (mut leveler, mut ceiling) = (level::Leveler::default(), level::Leveler::default());

    let mut noise = noise::Noise::default();

    let mut seq: u64 = 0;
    let mut hangover = 0u32;
    let mut was_transmitting = false;
    let (mut muted_for, mut silent_for) = (0u32, 0u32);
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
            // What the speakers play then is left out too, so both still fit together when it goes on.
            muted_for = if sh.muted.load(Ordering::Relaxed) { muted_for.saturating_add(1) } else { 0 };
            if muted_for > LONG_MUTED {
                cleaner.skip();
            } else {
                cleaner.clean(frame, echo, noise);
            }
        } else if source.mic_gone() {
            cleaner.skip();
        }

        let mic_open = mic.as_ref().is_some_and(|frame| {
            let level = rms(frame);
            sh.level.store(level.to_bits(), Ordering::Relaxed);
            noise.hear(level);
            sh.noise_threshold.store(noise.threshold().to_bits(), Ordering::Relaxed);
            let open = match sh.mode.load(Ordering::Relaxed) {
                0 => {
                    silent_for = if level < SILENCE { silent_for.saturating_add(1) } else { 0 };
                    silent_for <= 15
                }
                1 => {
                    if level > sh.vad_threshold() {
                        hangover = 15; // 300 ms tail so word endings are not clipped
                    }
                    let on = hangover > 0;
                    hangover = hangover.saturating_sub(1);
                    on
                }
                _ => sh.ptt.load(Ordering::Relaxed) || sh.ptt_key.load(Ordering::Relaxed),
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
            Some(mut f) if mic_open => {
                // Only now: how loud we have to be to be sent is about the microphone itself.
                leveler.level(&mut f);
                f
            }
            _ => vec![0.0; FRAME_SAMPLES],
        };
        if playing {
            sh.sounds.lock().mix_into(&mut frame);
            // Also for those who listen with something else, which may not do it.
            ceiling.cap(&mut frame);
            frame.iter_mut().for_each(|s| *s = sound::limit(*s));
        }
        let transmit = mic_open || playing;
        // First, or our own voice would take the last place in a line that is full, every time.
        sink.tick();
        if sh.transmitting.swap(transmit, Ordering::Relaxed) != transmit {
            sh.look();
        }

        if transmit {
            seq += 1;
            let wanted = sink.wanted();
            let coder = if playing { &mut sounds } else { &mut voice };
            let normal = if wanted.normal { coder.encode(seq, &frame, (sh.quality(), wanted.twice)) } else { None };
            let light = if wanted.light { light.encode(seq, &frame, (Quality::Normal, false)) } else { None };
            sink.send(seq, normal, light);
        } else if have_mic {
            seq += 1; // silent tick keeps receivers able to tell loss from silence
        }
        if was_transmitting && !transmit {
            seq += u64::from(!have_mic); // it was not counted above
            sink.end_talk(seq);
        }
        was_transmitting = transmit;

        if !transmit && last_keepalive.elapsed() >= Duration::from_secs(2) {
            seq += u64::from(sink.keep_alive(seq + 1));
            last_keepalive = Instant::now();
        }
    }
}

/// Per-user config directory. `DUSKHOPE_CONFIG_DIR` overrides it (set on Android, where `dirs` has none).
pub fn config_dir() -> std::path::PathBuf {
    std::env::var_os("DUSKHOPE_CONFIG_DIR")
        .map(std::path::PathBuf::from)
        .or_else(dirs::config_dir)
        .unwrap_or_else(|| std::path::PathBuf::from("."))
        .join("DuskHope")
}

/// For what can be downloaded again.
pub fn cache_dir() -> std::path::PathBuf {
    let config = config_dir();
    if cfg!(target_os = "android") {
        // The app's own folder for this, next to the one with its files.
        if let Some(app) = config.ancestors().find(|p| p.ends_with("files")).and_then(|p| p.parent()) {
            return app.join("cache").join("DuskHope");
        }
    }
    let system = dirs::cache_dir().filter(|_| std::env::var_os("DUSKHOPE_CONFIG_DIR").is_none());
    system.map_or(config.join("cache"), |d| d.join("DuskHope"))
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
        struct Count(u64, [Arc<AtomicU32>; 3]);
        impl Count {
            fn one(&mut self, what: usize, seq: u64) {
                assert!(seq > self.0, "a number was used twice");
                self.0 = seq;
                self.1[what].fetch_add(1, Ordering::Relaxed);
            }
        }
        impl VoiceSink for Count {
            fn send(&mut self, seq: u64, normal: Option<&[u8]>, light: Option<&[u8]>) {
                assert!(normal.is_some() && light.is_none());
                self.one(0, seq);
            }
            fn end_talk(&mut self, seq: u64) {
                self.one(1, seq);
            }
            fn keep_alive(&mut self, seq: u64) -> bool {
                self.one(2, seq);
                true
            }
        }
        let sink = Count(0, n.clone());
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
    fn a_record_decides_which_server_is_meant() {
        use Found::{Answers, Record};
        use ServerKind::{Dusk, TeamSpeak};
        let which = |all: Vec<Found>| {
            // Kept: one that says nothing more is still being waited for.
            let (tx, rx) = crossbeam_channel::unbounded();
            all.into_iter().for_each(|f| tx.send(f).unwrap());
            which(&rx, Duration::from_millis(50))
        };
        // Another customer's TeamSpeak server answers on the same machine.
        assert_eq!(which(vec![Answers(TeamSpeak, true), Answers(Dusk, false), Record(true)]), Some(Dusk));
        assert_eq!(which(vec![Answers(TeamSpeak, true), Answers(Dusk, true), Record(false)]), Some(TeamSpeak));
        assert_eq!(which(vec![Record(false), Answers(Dusk, true), Answers(TeamSpeak, false)]), Some(Dusk));
        // The DNS server does not answer.
        assert_eq!(which(vec![Answers(TeamSpeak, true)]), Some(TeamSpeak));
        assert_eq!(which(vec![Answers(Dusk, true)]), Some(Dusk));
        assert_eq!(which(vec![Record(false), Answers(TeamSpeak, false), Answers(Dusk, false)]), None);
    }

    #[test]
    #[ignore = "prints what a second of a call costs this computer; only with --release"]
    fn costs() {
        const SECS: usize = 20;
        let mut noise = 1u32;
        let mut random = move || {
            noise = noise.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            noise as f32 / u32::MAX as f32 * 2.0 - 1.0
        };
        let speech: Vec<Vec<f32>> = (0..SECS * 50)
            .map(|f| (0..FRAME_SAMPLES).map(|i| {
                let t = (f * FRAME_SAMPLES + i) as f32 / 48_000.0;
                let buzz: f32 = (1..12).map(|h| (t * 140.0 * h as f32 * std::f32::consts::TAU).sin() / h as f32).sum();
                (0.12 * buzz + 0.02 * random()) * (t * 9.0).sin().max(0.0) + 0.002 * random()
            }).collect())
            .collect();
        let per_sec = |what: &str, t: Instant| println!("{what:32} {:7.2} ms per second of voice", t.elapsed().as_secs_f64() * 1000.0 / SECS as f64);
        for (echo, noise, others) in [(true, true, true), (true, true, false), (false, true, true)] {
            let (tx, rx) = crossbeam_channel::unbounded();
            let mut c = clean::Cleaner::new(rx);
            let t = Instant::now();
            for f in &speech {
                tx.send(f.iter().flat_map(|s| [if others { *s } else { 0.0 }; 2]).collect()).unwrap();
                c.clean(&mut f.clone(), echo, noise);
            }
            per_sec(&format!("clean{}{}{}", if echo { " echo" } else { "" }, if noise { " noise" } else { "" }, if others { ", others speak" } else { "" }), t);
        }
        let encode = |what: &str, kind: Kind, complexity: Option<u8>| {
            let mut enc = encoder(kind);
            if let Some(c) = complexity {
                enc.set_complexity(c).unwrap();
            }
            let mut buf = [0u8; 480];
            let t = Instant::now();
            let packets: Vec<Vec<u8>> = speech.iter().map(|f| { let n = enc.encode_float(f, &mut buf).unwrap(); buf[..n].to_vec() }).collect();
            per_sec(what, t);
            println!("{:32} {:7.0} bit/s", "", packets.iter().map(Vec::len).sum::<usize>() as f64 * 8.0 / SECS as f64);
            packets
        };
        for c in [0, 3, 7, 9] {
            encode(&format!("encode, complexity {c}"), Kind::Voice, Some(c));
        }
        encode("encode the light version", Kind::Light, None);
        encode("the same, complexity 10", Kind::Light, Some(10));
        let packets = encode("encode", Kind::Voice, None);
        for people in [1, 5] {
            let (mut m, mut out) = (Mixer::default(), [0f32; FRAME_SAMPLES * 2]);
            let t = Instant::now();
            for (seq, p) in packets.iter().enumerate() {
                (0..people).for_each(|u| m.push(u, seq as u64, p));
                m.mix_frame(&mut out);
            }
            per_sec(&format!("decode and mix {people}"), t);
        }
        let (mut r, mut n) = (sound::Resampler::<1>::new(44_100, 48_000), 0);
        let t = Instant::now();
        for f in &speech {
            r.push(f.iter().map(|s| [*s]));
            while r.next().is_some() {
                n += 1;
            }
        }
        per_sec(&format!("resample ({n})"), t);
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
