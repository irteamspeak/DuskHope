use std::{
    collections::HashMap,
    net::{IpAddr, SocketAddr},
    path::PathBuf,
    sync::{
        atomic::{AtomicU32, AtomicU64, AtomicU8, Ordering},
        Arc,
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use duskhope_protocol::{
    music::{Music, Phase, Shelf},
    video::{ShareInfo, VideoKind},
    voice::{Dialect, VoiceCipher, Window, Wish}, Access, BanInfo, Branch, Change, Channel, ChannelId, ChannelInfo, FileId, FileInfo, Line, LineId, Look, OldLine, Quality, ReportInfo, Role, ServerMsg, Setup, ShareId, UserId,
    Muted, Shared, UserInfo, LEVEL, MAX_AVATAR_LEN, MAX_AWAY_LEN, MAX_DEPTH, MAX_EMOJI_LEN, MAX_IDLE_MINUTES, MAX_NAME_LEN, MAX_POKE_LEN, MAX_REASON_LEN, MAX_REPORTED_LEN, MAX_SERVER_NAME_LEN, MAX_WHY_LEN,
};
use parking_lot::{Mutex, RwLock};
use tokio::sync::{mpsc, Notify};

use crate::{
    files::{Entry, Owner, Shelf as Files},
    history::{react, History},
    limits::{Login, LoginGuard, Storage},
    looks::Album,
    roster::{fold, may_enter, rooms_of, Room, Roster},
    video::{Share, Shares, MAX_SHARES},
    voice::Speech,
};

/// So many changes in a channel at once are told one by one.
const MAX_TOLD: usize = 200;

/// What the writer of a connection gets to do.
pub enum Out {
    Send(ServerMsg),
    /// One that goes to many, encoded once for all of them.
    Same(Arc<[u8]>),
    /// Nothing comes after this; end the connection.
    End(Option<ServerMsg>),
}

/// Messages waiting for one client. A client that stops reading is disconnected instead of
/// being buffered without end.
pub struct Outbox {
    tx: mpsc::Sender<Out>,
    pub overflow: Arc<Notify>,
}

impl Outbox {
    const DEPTH: usize = 1024;

    pub fn new() -> (Self, mpsc::Receiver<Out>) {
        let (tx, rx) = mpsc::channel(Self::DEPTH);
        (Self { tx, overflow: Arc::default() }, rx)
    }

    pub fn send(&self, msg: ServerMsg) {
        self.put(Out::Send(msg));
    }

    fn same(&self, frame: &Arc<[u8]>) {
        self.put(Out::Same(frame.clone()));
    }

    fn end(&self, last: Option<ServerMsg>) {
        self.put(Out::End(last));
    }

    fn put(&self, out: Out) {
        if let Err(mpsc::error::TrySendError::Full(_)) = self.tx.try_send(out) {
            self.overflow.notify_one();
        }
    }
}

/// Tell all of them the same.
fn tell<'a>(to: impl Iterator<Item = &'a Arc<Session>>, msg: &ServerMsg) {
    let mut to = to.peekable();
    if to.peek().is_none() {
        return;
    }
    match duskhope_protocol::encode_frame(msg) {
        Ok(frame) => {
            let frame = frame.into();
            to.for_each(|u| u.tx.same(&frame));
        }
        Err(e) => tracing::warn!("message not sent: {e}"),
    }
}

/// Somebody who may come in.
pub struct Newcomer {
    pub name: String,
    pub ip: IpAddr,
    /// What the client understands, see [`LEVEL`].
    pub level: u8,
    /// The name of their account, whose password they knew.
    pub account: Option<String>,
    pub role: Role,
    /// Tells the music bot what to do.
    pub dj: bool,
    /// The file token of the session they had before their connection was lost.
    pub resume: Option<[u8; 16]>,
}

#[derive(Clone, Default)]
struct Standing {
    account: Option<String>,
    role: Role,
    dj: bool,
}

pub struct Session {
    pub id: UserId,
    pub name: String,
    pub channel: AtomicU32,
    pub cipher: VoiceCipher,
    /// The voice packets it understands, by what it sent: a [`Dialect`].
    pub dialect: AtomicU8,
    /// How it wants to hear the others: a [`Wish`].
    pub wish: AtomicU8,
    pub speech: Mutex<Speech>,
    /// Packets with voice that came from it.
    pub voices: AtomicU32,
    pub file_token: [u8; 16],
    pub tx: Outbox,
    /// What the client understands, see [`LEVEL`].
    level: u8,
    pub ip: IpAddr,
    /// Nobody, but the music bot.
    bot: bool,
    standing: RwLock<Standing>,
    away: RwLock<Option<String>>,
    /// The code of their drawn face.
    avatar: RwLock<Option<String>>,
    pub muted: RwLock<Muted>,
    /// When they last did something themselves, and [`Session::voices`] then.
    active: Mutex<(Instant, u32)>,
    /// When they last poked somebody, and when they last changed a picture.
    pokes: Pace,
    looks: Pace,
    /// When they last reported somebody.
    reports: Pace,
    /// UDP address, learned from the first authenticated voice packet.
    pub udp_addr: RwLock<Option<SocketAddr>>,
    /// Which packets came (replay protection), and which probes, which are counted apart.
    pub came: Mutex<(Window, Window)>,
    /// Outgoing packet counter (AEAD nonce).
    pub out_seq: AtomicU64,
}

/// Keeps somebody from doing the same again at once.
#[derive(Default)]
struct Pace(Mutex<Option<Instant>>);

impl Pace {
    fn ready(&self, after: Duration) -> bool {
        let mut last = self.0.lock();
        let ready = last.is_none_or(|t| t.elapsed() >= after);
        if ready {
            *last = Some(Instant::now());
        }
        ready
    }
}

impl Session {
    /// They did something.
    pub fn touch(&self) {
        *self.active.lock() = (Instant::now(), self.voices.load(Ordering::Relaxed));
    }

    /// For how long they have neither done nor said anything.
    fn idle(&self, now: Instant) -> Duration {
        let mut active = self.active.lock();
        let voices = self.voices.load(Ordering::Relaxed);
        if active.1 != voices {
            *active = (now, voices);
        }
        now.saturating_duration_since(active.0)
    }

    pub fn dialect(&self) -> Dialect {
        self.dialect.load(Ordering::Relaxed).into()
    }

    pub fn wish(&self) -> Wish {
        self.wish.load(Ordering::Relaxed).into()
    }

    /// The number of the next voice packet to it.
    pub fn next_out(&self) -> u64 {
        self.out_seq.fetch_add(1, Ordering::Relaxed)
    }

    pub fn role(&self) -> Role {
        self.standing.read().role
    }

    pub fn dj(&self) -> bool {
        self.standing.read().dj
    }

    pub fn account(&self) -> Option<String> {
        self.standing.read().account.clone()
    }

    fn may_enter(&self, room: &Room) -> bool {
        let s = self.standing.read();
        // The bot goes wherever a DJ is.
        self.bot || may_enter(&room.access, s.role, s.account.as_deref())
    }

    pub fn refuse(&self) {
        self.tx.send(ServerMsg::Error(NOT_ALLOWED.into()));
    }

    /// Whose what they write is.
    pub fn owner(&self) -> Owner {
        Owner { account: self.account(), user: self.id }
    }

    /// What the client understands, see [`LEVEL`].
    pub fn level(&self) -> u8 {
        self.level
    }

    /// Tell them of all channels.
    fn show_rooms(&self, rooms: &[Room]) {
        self.tx.send(self.view(rooms));
        if self.level >= 11 {
            let unusual = rooms.iter().filter(|r| r.quality != Quality::default() || r.idle.is_some());
            self.tx.send(ServerMsg::SetUps(unusual.map(|r| Setup { channel: r.id, quality: r.quality, idle: r.idle }).collect()));
        }
    }

    fn view(&self, rooms: &[Room]) -> ServerMsg {
        let details = self.role() == Role::Admin;
        let channel = |r: &Room| Channel {
            id: r.id,
            name: r.name.clone(),
            closed: r.access != Access::Everyone,
            open_to_us: self.may_enter(r),
            access: details.then(|| r.access.clone()),
        };
        if self.level >= 4 {
            return ServerMsg::Tree(rooms.iter().map(|r| Branch { channel: channel(r), parent: r.parent }).collect());
        }
        ServerMsg::Channels(rooms.iter().map(channel).collect())
    }
}

/// Who can hear whom. Apart from the [`Tables`], and locked only for a moment: files are written while those are
/// locked, and voice does not wait for that.
#[derive(Default)]
pub struct Hall {
    sessions: RwLock<HashMap<UserId, Arc<Session>>>,
    members: RwLock<HashMap<ChannelId, Arc<[Arc<Session>]>>>,
}

impl Hall {
    pub fn session(&self, id: UserId) -> Option<Arc<Session>> {
        self.sessions.read().get(&id).cloned()
    }

    pub fn members(&self, of: ChannelId) -> Option<Arc<[Arc<Session>]>> {
        self.members.read().get(&of).cloned()
    }

    /// Somebody came into these channels, or left them.
    fn follow(&self, t: &Tables, channels: &[ChannelId]) {
        for id in channels {
            let now = t.members.get(id).filter(|m| !m.is_empty()).map(|m| Arc::from(&m[..]));
            let mut members = self.members.write();
            match now {
                Some(now) => members.insert(*id, now),
                None => members.remove(id),
            };
        }
    }
}

#[derive(Default)]
struct Tables {
    /// Everyone starts in the first one, so that one is open to everyone. Those inside others follow them.
    rooms: Vec<Room>,
    sessions: HashMap<UserId, Arc<Session>>,
    /// Members per channel. Voice has its own list of them, see [`Hall`].
    members: HashMap<ChannelId, Vec<Arc<Session>>>,
}

impl Tables {
    fn room(&self, id: ChannelId) -> Option<&Room> {
        self.rooms.iter().find(|r| r.id == id)
    }

    fn start(&self) -> ChannelId {
        self.rooms.first().map_or(0, |r| r.id)
    }

    /// Whether this is still who has that id, and not somebody whose connection was taken over.
    fn has(&self, s: &Arc<Session>) -> bool {
        self.sessions.get(&s.id).is_some_and(|now| Arc::ptr_eq(now, s))
    }
}

fn infos(rooms: &[Room]) -> Vec<ChannelInfo> {
    rooms.iter().map(|r| ChannelInfo { id: r.id, name: r.name.clone() }).collect()
}

const NOT_ALLOWED: &str = "you are not allowed to do that";
const DEFAULT_CHANNELS: [&str; 5] = ["Lobby", "General", "Gaming", "Music", "AFK"];
const MAX_CHANNELS: usize = 64;
/// Files listed at login, the newest ones. Even with the longest names they fit in one frame;
/// older files can still be downloaded by those who already see them.
const MAX_LISTED: usize = 1000;

/// The server's channels from the configured names, or the default set if there are none.
pub fn channels(names: &[String]) -> Vec<ChannelInfo> {
    let mut names: Vec<String> = names.iter().map(|n| n.trim().chars().take(32).collect()).filter(|n: &String| !n.is_empty()).collect();
    if names.is_empty() {
        names = DEFAULT_CHANNELS.map(String::from).to_vec();
    }
    names.into_iter().take(MAX_CHANNELS).enumerate().map(|(i, name)| ChannelInfo { id: i as u32, name }).collect()
}

fn server_name(name: &str) -> String {
    name.chars().filter(|c| !c.is_control()).collect::<String>().trim().chars().take(MAX_SERVER_NAME_LEN).collect()
}

pub struct State {
    started: std::time::Instant,
    tables: RwLock<Tables>,
    pub hall: Arc<Hall>,
    pub roster: Roster,
    files: RwLock<Files>,
    next_user: AtomicU32,
    last_room: AtomicU32,
    next_file: AtomicU64,
    pub files_dir: PathBuf,
    pub max_file_bytes: u64,
    pub password: Option<String>,
    /// How many people may be here. 0: any number.
    pub max_users: usize,
    /// What the server is called. Empty: nothing.
    name: RwLock<String>,
    pub storage: Storage,
    pub logins: LoginGuard,
    status_file: Option<PathBuf>,
    history: History,
    /// Held while something is said or changed, so that everybody hears of it in the same order. Locked after
    /// the tables.
    talk: Mutex<()>,
    pub shares: Shares,
    /// What the bot does, since when. Locked after the tables. Without music there is no `shelf`.
    music: Mutex<Option<(Music, std::time::Instant)>>,
    shelf: Mutex<Option<Shelf>>,
    pub album: Album,
}

impl State {
    #[allow(clippy::too_many_arguments)]
    pub fn new(files_dir: PathBuf, max_file_bytes: u64, password: Option<String>, storage: Storage, first_file: u64, channels: Vec<ChannelInfo>, status_file: Option<PathBuf>, history: usize, older: usize, roster: Roster, video_kbps: u32) -> Self {
        // What was changed in the app wins over the command line.
        let mut rooms = Some(roster.rooms()).filter(|r| !r.is_empty()).unwrap_or_else(|| rooms_of(&channels));
        Room::arrange(&mut rooms);
        let files = Files::load(&files_dir, &infos(&rooms));
        Self {
            started: std::time::Instant::now(),
            history: History::load(&files_dir, history, older, &infos(&rooms), |id| files.files.contains_key(&id)),
            talk: Mutex::default(),
            tables: RwLock::new(Tables { rooms, ..Default::default() }),
            hall: Arc::default(),
            album: Album::new(roster.album()),
            roster,
            files: RwLock::new(files),
            next_user: AtomicU32::new(1),
            last_room: AtomicU32::new(0),
            next_file: AtomicU64::new(first_file),
            files_dir,
            max_file_bytes,
            password,
            max_users: 0,
            name: RwLock::default(),
            storage,
            logins: LoginGuard::default(),
            status_file,
            shares: Shares::new(video_kbps),
            music: Mutex::default(),
            shelf: Mutex::default(),
        }
    }

    /// What it is called unless an admin has given it another name.
    pub fn call(&mut self, name: &str) {
        self.name = RwLock::new(self.roster.name().unwrap_or_else(|| server_name(name)));
    }

    pub fn rename(&self, by: &Session, name: &str) {
        if by.role() < Role::Admin {
            return by.refuse();
        }
        let name = server_name(name);
        if name.is_empty() {
            return by.tx.send(ServerMsg::Error("a server needs a name".into()));
        }
        // Whoever comes in now is told either name after this, or already the new one.
        let t = self.tables.write();
        self.roster.set_name(&name);
        self.name.write().clone_from(&name);
        tracing::info!("{} calls the server {name}", by.name);
        tell(t.sessions.values().filter(|u| u.level >= 9), &ServerMsg::Name(name));
    }

    /// At the start nobody is here.
    pub fn first_status(&self) {
        self.write_status(&self.tables.write());
    }

    /// How many are here, without the music bot.
    pub fn head_count(&self) -> usize {
        self.tables.read().sessions.values().filter(|s| !s.bot).count()
    }

    /// Number of connected users. Called under the tables lock, so writes stay in order.
    fn write_status(&self, t: &Tables) {
        if let Some(path) = &self.status_file {
            // An update need not wait for the music bot.
            let users = t.sessions.values().filter(|s| !s.bot).count();
            if let Err(e) = std::fs::write(path, users.to_string()) {
                tracing::warn!("cannot write {}: {e}", path.display());
            }
        }
    }

    /// Or why they can't come in.
    pub fn add_session(&self, new: Newcomer, tx: Outbox) -> Result<Arc<Session>, &'static str> {
        self.add(new, tx, None)
    }

    /// The music bot, in this channel. Nobody reads what it is told.
    pub fn add_bot(&self, name: &str, channel: ChannelId) -> Arc<Session> {
        let new = Newcomer { name: name.into(), ip: std::net::Ipv4Addr::LOCALHOST.into(), level: 0, account: None, role: Role::Guest, dj: false, resume: None };
        self.add(new, Outbox::new().0, Some(channel)).expect("the bot always gets in")
    }

    fn add(&self, new: Newcomer, tx: Outbox, bot: Option<ChannelId>) -> Result<Arc<Session>, &'static str> {
        let mut t = self.tables.write();
        // Whose connection was lost, but is still here: go on as the same person, unnoticed by the others.
        let before = new.resume.and_then(|token| t.sessions.values().find(|s| s.file_token == token && fold(&s.name) == fold(&new.name)).cloned());
        // Counted under the lock, so that two at once can't both take the last place.
        let full = self.max_users > 0 && t.sessions.values().filter(|s| !s.bot).count() >= self.max_users;
        if full && before.is_none() && bot.is_none() && new.role < Role::Admin {
            return Err("the server is full");
        }
        let id = before.as_ref().map_or_else(|| self.next_user.fetch_add(1, Ordering::Relaxed), |s| s.id);
        let start = bot.filter(|id| t.room(*id).is_some()).unwrap_or(t.start());
        let channel = before.as_ref().map_or(start, |s| s.channel.load(Ordering::Relaxed));
        let voice_key: [u8; 32] = rand::random();
        let file_token: [u8; 16] = rand::random();
        let level = new.level;
        let s = Arc::new(Session {
            id,
            name: new.name,
            channel: AtomicU32::new(channel),
            cipher: VoiceCipher::new(&voice_key),
            dialect: AtomicU8::new(Dialect::Long as u8),
            wish: AtomicU8::new(Wish::Normal as u8),
            speech: Mutex::default(),
            voices: AtomicU32::new(0),
            file_token,
            tx,
            level,
            ip: new.ip,
            bot: bot.is_some(),
            standing: RwLock::new(Standing { account: new.account, role: new.role, dj: new.dj }),
            away: RwLock::new(before.as_ref().and_then(|b| b.away.read().clone())),
            avatar: RwLock::new(before.as_ref().and_then(|b| b.avatar.read().clone())),
            muted: RwLock::new(before.as_ref().map(|b| *b.muted.read()).unwrap_or_default()),
            active: Mutex::new((before.as_ref().map_or_else(Instant::now, |b| b.active.lock().0), 0)),
            pokes: Pace::default(),
            looks: Pace::default(),
            reports: Pace::default(),
            udp_addr: RwLock::new(None),
            came: Mutex::default(),
            out_seq: AtomicU64::new(0),
        });

        let users: Vec<UserInfo> = t.sessions.values().filter(|u| u.id != id).map(|u| user_info(u)).collect();
        match &before {
            Some(before) => {
                before.tx.end(None);
                self.end_video(&t, id, channel);
                t.members.entry(channel).or_default().retain(|u| u.id != id);
            }
            None => {
                tell(t.sessions.values(), &ServerMsg::UserJoined(user_info(&s)));
            }
        }
        t.sessions.insert(id, s.clone());
        t.members.entry(channel).or_default().push(s.clone());
        self.hall.sessions.write().insert(id, s.clone());
        self.hall.follow(&t, &[channel]);
        self.write_status(&t);
        let mut files: Vec<Entry> = self.files.read().files.values().filter(|f| t.room(f.info.channel).is_some_and(|r| s.may_enter(r))).cloned().collect();
        files.sort_unstable_by_key(|f| f.info.id);
        files.drain(..files.len().saturating_sub(MAX_LISTED));
        // Newer clients get a list that says more.
        let (plain, shared) = if level >= 4 { (Vec::new(), files) } else { (files, Vec::new()) };
        let files = plain.into_iter().map(|f| f.info).collect();
        if before.is_some() {
            s.tx.send(ServerMsg::Resumed);
        }
        s.tx.send(ServerMsg::Welcome { user: id, voice_key, file_token, channels: infos(&t.rooms), users, files });
        // Clients take it for channel 0. Those who come back want to know in any case.
        if channel != 0 || (before.is_some() && level >= 2) {
            s.tx.send(ServerMsg::UserMoved { user: id, channel });
        }
        if level >= 1 {
            s.tx.send(ServerMsg::Level(LEVEL));
            for u in t.sessions.values() {
                let away = u.away.read().clone();
                if away.is_some() {
                    s.tx.send(ServerMsg::UserAway { user: u.id, away });
                }
            }
        }
        if level >= 2 {
            s.show_rooms(&t.rooms);
            for u in t.sessions.values().filter(|u| u.role() != Role::Guest) {
                s.tx.send(ServerMsg::UserRole { user: u.id, role: u.role() });
            }
            for u in t.sessions.values() {
                let muted = *u.muted.read();
                if muted != Muted::default() {
                    s.tx.send(ServerMsg::UserMuted { user: u.id, muted });
                }
            }
        }
        if level >= 3 && self.shares.max_kbps > 0 {
            s.tx.send(ServerMsg::Video { max_kbps: self.shares.max_kbps });
        }
        if level >= 4 {
            let me = s.owner();
            s.tx.send(ServerMsg::Files(shared.into_iter().map(|f| Shared { ours: f.owner.is(&me), file: f.info, by: f.by }).collect()));
        }
        if level >= 6 {
            s.tx.send(ServerMsg::About { version: env!("CARGO_PKG_VERSION").into(), up_secs: self.started.elapsed().as_secs() });
        }
        let name = self.name.read().clone();
        if level >= 9 && !name.is_empty() {
            s.tx.send(ServerMsg::Name(name));
        }
        if level >= 11 {
            let (people, banner) = self.roster.looks();
            s.tx.send(ServerMsg::Looks { people, banner });
        }
        if level >= 14 {
            // Also that there is none: they may have one from the last time.
            s.tx.send(ServerMsg::LookChanged { what: Look::Server, picture: self.roster.look(&Look::Server) });
        }
        if level >= 13 {
            for u in t.sessions.values() {
                let avatar = u.avatar.read().clone();
                if avatar.is_some() {
                    s.tx.send(ServerMsg::UserAvatar { user: u.id, avatar });
                }
            }
        }
        self.show_reports(&s, false);
        if level >= 8 && self.shelf.lock().is_some() {
            for u in t.sessions.values().filter(|u| u.dj()) {
                s.tx.send(ServerMsg::UserDj { user: u.id, dj: true });
            }
            s.tx.send(ServerMsg::Music(self.music_for(&t, &s)));
            self.send_shelf(&s);
        }
        self.send_history(&s, channel);
        self.send_shares(&s, channel);
        if s.dj() && before.is_none() {
            self.tell_dj(&t, &s);
        }
        if s.role() != Role::Guest && before.is_none() {
            self.tell_role(&t, &s);
        }
        Ok(s)
    }

    /// Everybody but themselves.
    fn tell_role(&self, t: &Tables, s: &Session) {
        tell(t.sessions.values().filter(|u| u.level >= 2 && u.id != s.id), &ServerMsg::UserRole { user: s.id, role: s.role() });
    }

    /// Everybody but themselves, who already know.
    fn tell_dj(&self, t: &Tables, s: &Session) {
        tell(t.sessions.values().filter(|u| u.level >= 8 && u.id != s.id), &ServerMsg::UserDj { user: s.id, dj: s.dj() });
    }

    /// What the bot does now, if it is where they may be.
    fn music_for(&self, t: &Tables, to: &Session) -> Option<Music> {
        let (mut music, since) = self.music.lock().clone()?;
        t.room(music.channel).filter(|r| to.may_enter(r))?;
        if music.phase == Phase::Playing {
            music.at_ms = music.at_ms.saturating_add(since.elapsed().as_millis() as u32);
        }
        Some(music)
    }

    fn tell_music(&self, t: &Tables) {
        for u in t.sessions.values().filter(|u| u.level >= 8) {
            u.tx.send(ServerMsg::Music(self.music_for(t, u)));
        }
    }

    pub fn set_music(&self, music: Option<Music>) {
        // For reading is enough: whoever comes in meanwhile waits.
        let t = self.tables.read();
        *self.music.lock() = music.map(|m| (m, std::time::Instant::now()));
        self.tell_music(&t);
    }

    fn send_shelf(&self, to: &Session) {
        if let Some(shelf) = self.shelf.lock().clone().filter(|_| to.level >= 8 && to.dj()) {
            to.tx.send(ServerMsg::MusicShelf(shelf));
        }
    }

    /// With `None` there is no music from now on. Whoever is here keeps an empty panel until they come back.
    pub fn set_shelf(&self, shelf: Option<Shelf>) {
        let t = self.tables.read();
        let before = std::mem::replace(&mut *self.shelf.lock(), shelf);
        if before.is_none() {
            self.tell_music(&t);
        }
        t.sessions.values().for_each(|u| self.send_shelf(u));
    }

    /// Make an account a DJ, or no longer.
    pub fn set_dj(&self, by: &Session, account: &str, on: bool) {
        // Also their own: admins decide who plays music, and they may be the ones.
        if by.role() < Role::Admin {
            return by.refuse();
        }
        let found = self.roster.account(account).map(|(name, ..)| name);
        let Some(account) = found.filter(|name| self.roster.set_dj(name, on)) else { return by.tx.send(ServerMsg::Error("they need an account for that".into())) };
        {
            let t = self.tables.write();
            for u in t.sessions.values().filter(|u| u.account().as_ref() == Some(&account)) {
                u.standing.write().dj = on;
                tell(t.sessions.values().filter(|to| to.level >= 8), &ServerMsg::UserDj { user: u.id, dj: on });
                self.send_shelf(u);
            }
        }
        self.people(by);
    }

    /// Called under the tables lock, so nothing said meanwhile is missing or comes twice.
    fn send_history(&self, to: &Session, channel: ChannelId) {
        let Some(lines) = self.history.of(channel, &to.owner()) else { return };
        if to.level >= 4 {
            to.tx.send(ServerMsg::Lines { channel, lines });
        } else if to.level >= 1 && !lines.is_empty() {
            let lines = lines.into_iter().map(|l| OldLine { from: l.from, text: l.text, ts_ms: l.ts_ms, file: l.file }).collect();
            to.tx.send(ServerMsg::History { channel, lines });
        }
    }

    pub fn set_away(&self, s: &Session, away: Option<String>) {
        let away = away.map(|text| text.trim().chars().take(MAX_AWAY_LEN).collect::<String>());
        // The tables lock: somebody logging in now is told once, by one of us.
        let t = self.tables.write();
        s.away.write().clone_from(&away);
        tell(t.sessions.values().filter(|u| u.level >= 1), &ServerMsg::UserAway { user: s.id, away });
    }

    /// Only what can be the code of a face: digits and small letters, and what is between its parts.
    pub fn set_avatar(&self, s: &Session, avatar: Option<String>) {
        let fine = |code: &String| (1..=MAX_AVATAR_LEN).contains(&code.len()) && code.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'z' | b','));
        let avatar = avatar.filter(fine);
        // The tables lock, as for being away.
        let t = self.tables.write();
        if std::mem::replace(&mut *s.avatar.write(), avatar.clone()) == avatar {
            return;
        }
        tell(t.sessions.values().filter(|u| u.level >= 13), &ServerMsg::UserAvatar { user: s.id, avatar });
    }

    pub fn set_muted(&self, s: &Session, muted: Muted) {
        // The tables lock, as for being away.
        let t = self.tables.write();
        if std::mem::replace(&mut *s.muted.write(), muted) == muted {
            return;
        }
        tell(t.sessions.values().filter(|u| u.level >= 2), &ServerMsg::UserMuted { user: s.id, muted });
    }

    pub fn remove_session(&self, s: &Arc<Session>) {
        let mut t = self.tables.write();
        if !t.has(s) {
            return;
        }
        t.sessions.remove(&s.id);
        let ch = s.channel.load(Ordering::Relaxed);
        if let Some(m) = t.members.get_mut(&ch) {
            m.retain(|u| u.id != s.id);
        }
        self.hall.sessions.write().remove(&s.id);
        self.hall.follow(&t, &[ch]);
        self.write_status(&t);
        self.end_video(&t, s.id, ch);
        tell(t.sessions.values(), &ServerMsg::UserLeft(s.id));
    }

    pub fn move_user(&self, s: &Arc<Session>, to: ChannelId) {
        let mut t = self.tables.write();
        match t.room(to) {
            Some(room) if s.may_enter(room) => self.place(&mut t, s, to),
            Some(_) => s.tx.send(ServerMsg::Error("this channel is not open to you".into())),
            None => {}
        }
    }

    fn place(&self, t: &mut Tables, s: &Arc<Session>, to: ChannelId) {
        let from = s.channel.swap(to, Ordering::Relaxed);
        if from == to || !t.has(s) {
            return;
        }
        if let Some(m) = t.members.get_mut(&from) {
            m.retain(|u| u.id != s.id);
        }
        self.end_video(t, s.id, from);
        t.members.entry(to).or_default().push(s.clone());
        self.hall.follow(t, &[from, to]);
        self.send_history(s, to);
        tell(t.sessions.values(), &ServerMsg::UserMoved { user: s.id, channel: to });
        self.send_shares(s, to);
    }

    /// What is shared in the channel that they came into. After they were told that they are in it.
    fn send_shares(&self, to: &Session, channel: ChannelId) {
        for info in self.shares.in_channel(channel).into_iter().filter(|_| to.level >= 3) {
            to.tx.send(ServerMsg::ShareStarted(info));
        }
    }

    /// Somebody left the channel: they neither share nor watch there any more.
    fn end_video(&self, t: &Tables, user: UserId, channel: ChannelId) {
        let mut shares = self.shares.all.lock();
        shares.retain(|_, s| {
            let ends = s.info.user == user;
            if ends {
                self.tell_ended(t, s);
            } else if s.info.channel == channel {
                s.end_viewer(user);
            }
            !ends
        });
    }

    fn tell_ended(&self, t: &Tables, share: &Share) {
        share.end();
        tell(t.members.get(&share.info.channel).into_iter().flatten().filter(|u| u.level >= 3), &ServerMsg::ShareEnded(share.info.id));
    }

    pub fn start_share(&self, by: &Arc<Session>, kind: VideoKind) -> Result<Arc<Share>, &'static str> {
        if self.shares.max_kbps == 0 {
            return Err("sharing is turned off on this server");
        }
        // For writing, so that nobody comes or leaves meanwhile.
        let t = self.tables.write();
        if !t.has(by) {
            return Err("unauthorized");
        }
        let channel = by.channel.load(Ordering::Relaxed);
        let mut shares = self.shares.all.lock();
        // Sharing the same again: the earlier connection was lost.
        shares.retain(|_, s| {
            let again = s.info.user == by.id && s.info.kind == kind;
            if again {
                self.tell_ended(&t, s);
            }
            !again
        });
        if shares.values().filter(|s| s.info.channel == channel).count() >= MAX_SHARES {
            return Err("too many people are sharing in this channel");
        }
        let info = ShareInfo { id: self.shares.next_id(), user: by.id, channel, kind };
        let share = Share::new(info.clone());
        shares.insert(info.id, share.clone());
        tell(t.members.get(&channel).into_iter().flatten().filter(|u| u.level >= 3), &ServerMsg::ShareStarted(info));
        Ok(share)
    }

    pub fn end_share(&self, id: ShareId) {
        let t = self.tables.write();
        if let Some(share) = self.shares.all.lock().remove(&id) {
            self.tell_ended(&t, &share);
        }
    }

    /// Something that is shared in the channel they are in.
    pub fn share_for(&self, to: &Arc<Session>, id: ShareId) -> Option<Arc<Share>> {
        let t = self.tables.read();
        let share = self.shares.all.lock().get(&id).cloned()?;
        (t.has(to) && share.info.channel == to.channel.load(Ordering::Relaxed)).then_some(share)
    }

    /// After channels, or what people may do, changed: tell everyone, and put those out who are now
    /// where they may not be.
    fn settle(&self, t: &mut Tables) {
        for u in t.sessions.values().filter(|u| u.level >= 2) {
            u.show_rooms(&t.rooms);
        }
        let start = t.start();
        let stay = |u: &Session| t.room(u.channel.load(Ordering::Relaxed)).is_some_and(|r| u.may_enter(r));
        let out: Vec<Arc<Session>> = t.sessions.values().filter(|u| !stay(u)).cloned().collect();
        for s in out {
            self.place(t, &s, start);
        }
        let rooms = &t.rooms;
        t.members.retain(|id, _| rooms.iter().any(|r| r.id == *id));
        // Somebody may see it now, or no longer.
        if self.music.lock().is_some() {
            self.tell_music(t);
        }
    }

    fn save_rooms(&self, t: &Tables) {
        self.roster.set_rooms(&t.rooms);
        self.history.follow(&infos(&t.rooms));
        self.files.write().follow(&infos(&t.rooms));
    }

    /// The name and access as they will be, or what is wrong with them.
    fn check_room(&self, t: &Tables, id: Option<ChannelId>, name: &str, access: Access) -> Result<(String, Access), &'static str> {
        let name: String = name.chars().filter(|c| !c.is_control()).collect::<String>().trim().chars().take(MAX_NAME_LEN).collect();
        if name.is_empty() {
            return Err("a channel needs a name");
        }
        if t.rooms.iter().any(|r| Some(r.id) != id && fold(&r.name) == fold(&name)) {
            return Err("there is already a channel with this name");
        }
        if id == Some(t.start()) && access != Access::Everyone {
            return Err("everyone starts in the first channel, so it has to stay open");
        }
        let access = match access {
            // Only accounts that there are: somebody else could take the name later.
            Access::Only(mut names) => {
                let accounts = self.roster.accounts();
                names.retain(|n| accounts.iter().any(|a| a.name == *n));
                names.sort_unstable();
                names.dedup();
                Access::Only(names)
            }
            other => other,
        };
        Ok((name, access))
    }

    /// Change a channel, or make one. `parent` is the channel that it is to be in; without one it stays where it is.
    /// `setup`: how good voices sound there, and after how many minutes idle people are moved there.
    pub fn put_channel(&self, by: &Session, id: Option<ChannelId>, name: &str, access: Access, parent: Option<Option<ChannelId>>, setup: Option<(Quality, Option<u16>)>) {
        if by.role() < Role::Admin {
            return by.refuse();
        }
        let mut t = self.tables.write();
        if let Err(e) = self.try_put(&mut t, id, name, access, parent, setup) {
            return by.tx.send(ServerMsg::Error(e.into()));
        }
        Room::arrange(&mut t.rooms);
        self.save_rooms(&t);
        self.settle(&mut t);
    }

    fn try_put(&self, t: &mut Tables, id: Option<ChannelId>, name: &str, access: Access, parent: Option<Option<ChannelId>>, setup: Option<(Quality, Option<u16>)>) -> Result<(), &'static str> {
        const GONE: &str = "this channel is not there any more";
        if id.is_none() && t.rooms.len() >= MAX_CHANNELS {
            return Err("this server has no room for more channels");
        }
        let (name, access) = self.check_room(t, id, name, access)?;
        let setup = setup.map(|(quality, idle)| (quality, idle.map(|m| m.clamp(1, MAX_IDLE_MINUTES))));
        if id == Some(t.start()) && setup.is_some_and(|(_, idle)| idle.is_some()) {
            return Err("everyone starts in the first channel, so idle people can't be moved there");
        }
        let before = match id {
            Some(id) => t.room(id).ok_or(GONE)?.parent,
            None => None,
        };
        let parent = parent.unwrap_or(before);
        if let Some(to) = parent.filter(|p| Some(*p) != before) {
            if id == Some(t.start()) {
                return Err("everyone starts in the first channel, so it can't be inside another");
            }
            let depth = |id| Room::depth(&t.rooms, id).unwrap_or(MAX_DEPTH);
            t.room(to).ok_or(GONE)?;
            // What is inside it moves along.
            let below = id.map_or(0, |id| {
                if Room::within(&t.rooms, to, id) {
                    return MAX_DEPTH;
                }
                t.rooms.iter().filter(|r| Room::within(&t.rooms, r.id, id)).map(|r| depth(r.id)).max().unwrap_or(0) - depth(id)
            });
            if depth(to) + 1 + below > MAX_DEPTH {
                return Err("a channel can't be in there");
            }
        }
        if setup.is_some_and(|(_, idle)| idle.is_some()) {
            // There is one such channel.
            t.rooms.iter_mut().for_each(|r| r.idle = None);
        }
        if let Some(room) = t.rooms.iter_mut().find(|r| Some(r.id) == id) {
            (room.name, room.access, room.parent) = (name, access, parent);
            if let Some((quality, idle)) = setup {
                (room.quality, room.idle) = (quality, idle);
            }
            return Ok(());
        }
        // Never one that was used in this run: files and moves may still name it.
        let highest = t.rooms.iter().map(|r| r.id).max().unwrap_or(0);
        let id = self.last_room.fetch_max(highest, Ordering::Relaxed).max(highest) + 1;
        self.last_room.store(id, Ordering::Relaxed);
        let (quality, idle) = setup.unwrap_or_default();
        t.rooms.push(Room { id, name, access, parent, quality, idle });
        Ok(())
    }

    /// Those inside it go too.
    pub fn drop_channel(&self, by: &Session, id: ChannelId) {
        if by.role() < Role::Admin {
            return by.refuse();
        }
        let mut t = self.tables.write();
        if id == t.start() {
            return by.tx.send(ServerMsg::Error("everyone starts in the first channel, so it has to stay".into()));
        }
        let (gone, stay): (Vec<Room>, Vec<Room>) = t.rooms.iter().cloned().partition(|r| Room::within(&t.rooms, r.id, id));
        t.rooms = stay;
        let files: Vec<FileId> = self.files.read().files.values().filter(|f| gone.iter().any(|r| r.id == f.info.channel)).map(|f| f.info.id).collect();
        self.drop_files(&t, &files);
        self.save_rooms(&t);
        self.settle(&mut t);
    }

    /// Off the list and off the disk.
    fn drop_files(&self, t: &Tables, ids: &[FileId]) {
        let mut shelf = self.files.write();
        let gone: Vec<Entry> = ids.iter().filter_map(|id| shelf.files.remove(id)).collect();
        if gone.is_empty() {
            return;
        }
        shelf.save();
        drop(shelf);
        let paths: Vec<PathBuf> = gone.iter().map(|f| self.files_dir.join(format!("{}.bin", f.info.id))).collect();
        self.storage.free(gone.iter().map(|f| f.info.size).sum());
        // Large ones take a moment, and voice must not wait for that.
        std::thread::spawn(move || {
            for path in paths {
                if let Err(e) = std::fs::remove_file(&path) {
                    tracing::warn!("cannot delete {}: {e}", path.display());
                }
            }
        });
        tell(t.sessions.values().filter(|u| u.level >= 4), &ServerMsg::FilesGone(gone.iter().map(|f| f.info.id).collect()));
    }

    /// Somebody that `by` may move, kick or ban.
    fn below(&self, by: &Session, user: UserId) -> Option<Arc<Session>> {
        let target = self.session_by_id(user)?;
        if target.bot {
            // That is for DJs, whatever else they are.
            return if by.dj() { Some(target) } else { by.refuse(); None };
        }
        if !by.role().over(target.role()) {
            by.refuse();
            return None;
        }
        Some(target)
    }

    pub fn move_other(&self, by: &Session, user: UserId, to: ChannelId) {
        let Some(target) = self.below(by, user) else { return };
        let mut t = self.tables.write();
        match t.room(to) {
            // Moderators don't get to look into channels that are closed to them this way either.
            Some(room) if target.may_enter(room) && by.may_enter(room) => {
                // Not to be moved away again at once.
                target.touch();
                self.place(&mut t, &target, to);
            }
            Some(_) => by.tx.send(ServerMsg::Error("this channel is not open to them".into())),
            None => {}
        }
    }

    /// Move those who have done nothing for a while to the channel for that, if there is one.
    pub fn move_idle(&self, now: Instant) {
        let place = |t: &Tables| t.rooms.iter().find_map(|r| Some((r.clone(), Duration::from_secs(u64::from(r.idle?) * 60))));
        // Most have none, and need no lock that others wait for.
        if place(&self.tables.read()).is_none() {
            return;
        }
        let mut t = self.tables.write();
        let Some((room, after)) = place(&t) else { return };
        let gone = |s: &Session| {
            if s.bot || s.channel.load(Ordering::Relaxed) == room.id || s.idle(now) < after {
                return false;
            }
            // Whoever shows or watches something is there, and says nothing.
            if self.shares.busy(s.id) {
                s.touch();
                return false;
            }
            s.may_enter(&room)
        };
        let all: Vec<Arc<Session>> = t.sessions.values().filter(|s| gone(s)).cloned().collect();
        for s in all {
            self.place(&mut t, &s, room.id);
            s.tx.send(ServerMsg::Error("you did nothing for a while, so you were moved here".into()));
        }
    }

    /// Somebody else who can be written to.
    fn reach(&self, t: &Tables, by: &Session, user: UserId) -> Result<Arc<Session>, &'static str> {
        let to = t.sessions.get(&user).filter(|u| u.id != by.id).ok_or("they are not here any more")?;
        if to.bot {
            return Err("the music bot reads no messages");
        }
        if to.level < 11 {
            return Err("they need a newer version of DuskHope for that");
        }
        Ok(to.clone())
    }

    /// Nothing of it is kept.
    pub fn private(&self, by: &Session, to: UserId, text: String) {
        let t = self.tables.read();
        let to = match self.reach(&t, by, to) {
            Ok(to) => to,
            Err(e) => return by.tx.send(ServerMsg::Error(e.into())),
        };
        // Both see what they write each other in the same order.
        let _talk = self.talk.lock();
        let ts_ms = now_ms();
        by.tx.send(ServerMsg::Private { with: to.id, name: to.name.clone(), from: by.id, text: text.clone(), ts_ms });
        to.tx.send(ServerMsg::Private { with: by.id, name: by.name.clone(), from: by.id, text, ts_ms });
    }

    pub fn poke(&self, by: &Session, user: UserId, text: &str) {
        let to = match self.reach(&self.tables.read(), by, user) {
            Ok(to) => to,
            Err(e) => return by.tx.send(ServerMsg::Error(e.into())),
        };
        if !by.pokes.ready(Duration::from_secs(3)) {
            return by.tx.send(ServerMsg::Error("you are sending too fast".into()));
        }
        let text = text.chars().filter(|c| !c.is_control()).collect::<String>().trim().chars().take(MAX_POKE_LEN).collect();
        to.tx.send(ServerMsg::Poked { from: by.id, name: by.name.clone(), text });
    }

    pub fn may_set_look(&self, by: &Session, what: &Look) -> Result<(), &'static str> {
        match what {
            Look::Banner | Look::Server if by.role() == Role::Admin => Ok(()),
            Look::Person(name) if by.account().is_some_and(|a| fold(&a) == fold(name)) => Ok(()),
            Look::Person(_) if by.account().is_none() => Err(duskhope_protocol::NO_ACCOUNT),
            _ => Err(NOT_ALLOWED),
        }
    }

    pub fn set_look(&self, by: &Session, what: &Look, picture: &[u8]) -> Result<(), &'static str> {
        // Again: it took a while to come.
        self.may_set_look(by, what)?;
        // Everybody downloads it.
        if !by.looks.ready(Duration::from_secs(5)) {
            return Err("you are sending too fast");
        }
        let _change = self.album.change.lock();
        let name = self.album.add(what, picture)?;
        self.put_look(what, Some(name));
        Ok(())
    }

    pub fn drop_look(&self, by: &Session, what: &Look) {
        let above = |name: &str| self.roster.account(name).is_some_and(|(_, _, role, _)| by.role().over(role));
        if self.may_set_look(by, what).is_err() && !matches!(what, Look::Person(name) if above(name)) {
            return by.refuse();
        }
        self.change_look(what, None);
    }

    fn change_look(&self, what: &Look, picture: Option<String>) {
        let _change = self.album.change.lock();
        self.put_look(what, picture);
    }

    /// While nothing else is changed in the album.
    fn put_look(&self, what: &Look, picture: Option<String>) {
        // By the name as it is in the account.
        let what = match what {
            Look::Person(name) => match self.roster.account(name) {
                Some((name, ..)) => Look::Person(name),
                None => return,
            },
            Look::Banner | Look::Server => what.clone(),
        };
        let level = if what == Look::Server { 14 } else { 11 };
        let before = {
            // Whoever comes in now is told either this, or the new one at once.
            let t = self.tables.write();
            let before = self.roster.look(&what);
            if before == picture || !self.roster.set_look(&what, picture.clone()) {
                return;
            }
            tell(t.sessions.values().filter(|u| u.level >= level), &ServerMsg::LookChanged { what, picture });
            before
        };
        // Two can have the same.
        if let Some(old) = before.filter(|old| !self.roster.uses(old)) {
            self.album.remove(&old);
        }
    }

    /// Kick somebody, and with `ban`, keep them out for that many minutes or for good.
    pub fn remove(&self, by: &Session, user: UserId, reason: &str, ban: Option<Option<u32>>) {
        let Some(target) = self.below(by, user) else { return };
        let reason: String = reason.trim().chars().filter(|c| !c.is_control()).take(MAX_REASON_LEN).collect();
        // There is no keeping out what has no address.
        let ban = ban.filter(|_| !target.bot);
        if let Some(minutes) = ban {
            let now = now_ms();
            let until_ms = minutes.map(|m| now + u64::from(m) * 60_000);
            let info = BanInfo { id: 0, name: target.name.clone(), by: by.name.clone(), reason: reason.clone(), until_ms };
            self.roster.ban(info, target.ip, target.account(), now);
        }
        tracing::info!("{} was {} by {}", target.name, if ban.is_some() { "banned" } else { "kicked" }, by.name);
        let last = if target.level >= 2 {
            ServerMsg::Removed { by: by.name.clone(), reason, banned: ban.is_some() }
        } else {
            ServerMsg::Error(format!("you were removed by {}: {reason}", by.name))
        };
        target.tx.end(Some(last));
        self.remove_session(&target);
    }

    /// Set the password of the account with this name, or make the account.
    pub fn set_secret(&self, s: &Session, hash: String) -> Result<(), String> {
        let t = self.tables.write();
        if let Some(account) = s.account() {
            return if self.roster.set_secret(&account, hash) { Ok(()) } else { Err("your account is gone".into()) };
        }
        if t.sessions.values().any(|u| u.id != s.id && fold(&u.name) == fold(&s.name)) {
            return Err("somebody else is here with the same name".into());
        }
        self.roster.add_account(&s.name, hash)?;
        *s.standing.write() = Standing { account: Some(s.name.clone()), role: Role::Member, dj: false };
        self.changed(t, &s.name);
        Ok(())
    }

    pub fn use_key(&self, s: &Session, key: &str) -> Result<(), String> {
        let correct = self.roster.admin_key().is_some_and(|k| crate::ct_eq(k.as_bytes(), key.trim().as_bytes()));
        match self.logins.attempt(s.ip, correct, std::time::Instant::now()) {
            Login::Ok => {}
            Login::Wrong => return Err("The server did not accept this key: it is wrong or has already been used.".into()),
            Login::Blocked => return Err("too many wrong passwords, try again in a minute".into()),
        }
        // Said last, so that nobody makes one for a key that is wrong.
        let Some(account) = s.account() else { return Err(duskhope_protocol::NO_ACCOUNT.into()) };
        self.roster.new_admin_key().map_err(|e| e.to_string())?;
        tracing::info!("{account} is an admin now");
        self.roster.set_role(&account, Role::Admin);
        self.restand(&account, Some(Role::Admin));
        Ok(())
    }

    pub fn set_role(&self, by: &Session, account: &str, role: Role) {
        // Whoever is here may have typed their name differently.
        let found = self.roster.account(account).map(|(name, ..)| name);
        let account = found.as_deref().unwrap_or(account);
        // Not oneself: that way there is always an admin.
        if by.role() < Role::Admin || by.account().as_deref() == Some(account) || role == Role::Guest {
            return by.refuse();
        }
        if self.roster.set_role(account, role) {
            self.restand(account, Some(role));
        }
        self.people(by);
    }

    pub fn drop_account(&self, by: &Session, account: &str) {
        if by.role() < Role::Admin || by.account().as_deref() == Some(account) {
            return by.refuse();
        }
        self.end_account(account);
        self.people(by);
    }

    /// Delete their own account, and what they wrote and shared with it.
    pub fn drop_me(&self, s: &Session) {
        let Some(account) = s.account() else { return s.refuse() };
        {
            let t = self.tables.read();
            let files: Vec<FileId> = self.files.read().files.values().filter(|f| f.owner.account.as_ref() == Some(&account)).map(|f| f.info.id).collect();
            let talk = self.talk.lock();
            for (channel, changes) in self.history.erase(&account) {
                let here = || t.members.get(&channel).into_iter().flatten();
                // The rest is too old to be on many screens, and would fill the queue of a slow connection.
                for (id, change) in &changes[changes.len().saturating_sub(MAX_TOLD)..] {
                    tell(here().filter(|u| u.level >= 4), &ServerMsg::Changed { channel, id: *id, change: change.clone() });
                }
                if changes.len() > MAX_TOLD {
                    here().filter(|u| u.level >= 4).for_each(|u| self.send_history(u, channel));
                }
            }
            drop(talk);
            self.drop_files(&t, &files);
        }
        self.end_account(&account);
        tracing::info!("{account} deleted their account");
        s.tx.send(ServerMsg::AccountDropped);
    }

    fn end_account(&self, account: &str) {
        let picture = Look::Person(account.into());
        self.change_look(&picture, None);
        if self.roster.drop_account(account) {
            {
                // Whoever takes the name next must not come in with it.
                let mut t = self.tables.write();
                let mut changed = false;
                for room in &mut t.rooms {
                    if let Access::Only(names) = &mut room.access {
                        let before = names.len();
                        names.retain(|n| n != account);
                        changed |= names.len() < before;
                    }
                }
                if changed {
                    self.save_rooms(&t);
                }
            }
            self.history.disown(account);
            self.files.write().disown(account);
            self.restand(account, None);
        }
    }

    /// Tell the moderators about somebody.
    pub fn report(&self, by: &Session, about: &str, line: Option<LineId>, said: &str, why: &str) -> Result<(), String> {
        let tidy = |text: &str, most| text.trim().chars().filter(|c| !c.is_control() || *c == '\n').take(most).collect::<String>();
        // Not only what they say about it, where we know it ourselves.
        let kept = line.map(|id| self.history.line(by.channel.load(Ordering::Relaxed), id).ok_or("this message is not there any more")).transpose()?;
        let sure = kept.is_some();
        let (about, said) = match kept {
            Some(l) => (l.from, l.file.map_or(l.text, |f| f.name)),
            None => (about.to_string(), said.to_string()),
        };
        let report = ReportInfo { id: 0, about: tidy(&about, MAX_NAME_LEN), said: tidy(&said, MAX_REPORTED_LEN), sure, why: tidy(why, MAX_WHY_LEN), by: by.name.clone(), ts_ms: now_ms() };
        if report.about.is_empty() || report.why.is_empty() {
            return Err("say who it is about, and why".into());
        }
        if !by.reports.ready(Duration::from_secs(5)) {
            return Err("you are sending too fast".into());
        }
        self.roster.report(report)?;
        self.tables.read().sessions.values().for_each(|u| self.show_reports(u, false));
        Ok(())
    }

    pub fn close_report(&self, by: &Session, id: u32) {
        if by.role() < Role::Moderator {
            return by.refuse();
        }
        self.roster.close_report(by.role(), id);
        self.people(by);
    }

    /// To those who may see any. `empty`: also that there are none.
    fn show_reports(&self, to: &Session, empty: bool) {
        if to.level < 12 || to.role() < Role::Moderator {
            return;
        }
        let all = self.roster.reports(to.role());
        if empty || !all.is_empty() {
            to.tx.send(ServerMsg::Reports(all));
        }
    }

    /// The role of an account changed, or, without a role, the account is gone.
    fn restand(&self, account: &str, role: Option<Role>) {
        let t = self.tables.write();
        for u in t.sessions.values().filter(|u| u.account().as_deref() == Some(account)) {
            let mut s = u.standing.write();
            let was = s.dj;
            // Without the account they are no DJ either.
            *s = Standing { account: role.map(|_| account.to_string()), role: role.unwrap_or_default(), dj: was && role.is_some() };
            let now = s.dj;
            drop(s);
            if was != now {
                tell(t.sessions.values().filter(|to| to.level >= 8), &ServerMsg::UserDj { user: u.id, dj: now });
            }
        }
        self.changed(t, account);
    }

    fn changed(&self, mut t: parking_lot::RwLockWriteGuard<'_, Tables>, name: &str) {
        for u in t.sessions.values().filter(|u| fold(&u.name) == fold(name)) {
            let role = u.role();
            tell(t.sessions.values().filter(|to| to.level >= 2), &ServerMsg::UserRole { user: u.id, role });
        }
        self.settle(&mut t);
    }

    pub fn unban(&self, by: &Session, id: u32) {
        if by.role() < Role::Moderator {
            return by.refuse();
        }
        self.roster.unban(id);
        self.people(by);
    }

    pub fn people(&self, to: &Session) {
        if to.role() < Role::Moderator {
            return to.refuse();
        }
        let accounts = if to.role() == Role::Admin { self.roster.accounts() } else { Vec::new() };
        to.tx.send(ServerMsg::People { accounts, bans: self.roster.bans(now_ms()) });
        if to.level >= 8 && to.role() == Role::Admin {
            to.tx.send(ServerMsg::Djs(self.roster.djs()));
        }
        self.show_reports(to, true);
    }

    pub fn chat(&self, s: &Arc<Session>, text: String) {
        let channel = s.channel.load(Ordering::Relaxed);
        let t = self.tables.read();
        let _talk = self.talk.lock();
        let line = self.history.add(channel, &s.name, s.owner(), text, now_ms(), None);
        let old = ServerMsg::Chat { from: s.id, channel, text: line.text.clone(), ts_ms: line.ts_ms };
        self.say(t.members.get(&channel).into_iter().flatten(), s, channel, line, &old);
    }

    /// Tell them of a new message, and older clients in the `old` way.
    fn say<'a>(&self, to: impl Iterator<Item = &'a Arc<Session>> + Clone, by: &Session, channel: ChannelId, line: Line, old: &ServerMsg) {
        let said = |ours: bool| ServerMsg::Said { from: by.id, channel, line: Line { ours, ..line.clone() } };
        let new = |u: &&Arc<Session>| u.level >= 4;
        tell(to.clone().filter(|u| new(u) && u.id == by.id), &said(true));
        tell(to.clone().filter(|u| new(u) && u.id != by.id), &said(false));
        tell(to.filter(|u| !new(u)), old);
    }

    /// Change a message in their channel.
    fn change(&self, s: &Session, id: LineId, allow: impl FnOnce(&Line, &Owner) -> Result<Change, &'static str>) {
        let t = self.tables.read();
        let channel = s.channel.load(Ordering::Relaxed);
        let talk = self.talk.lock();
        let (change, before) = match self.history.change(channel, id, allow) {
            Ok(done) => done,
            Err(e) => return s.tx.send(ServerMsg::Error(e.into())),
        };
        tell(t.members.get(&channel).into_iter().flatten().filter(|u| u.level >= 4), &ServerMsg::Changed { channel, id, change: change.clone() });
        drop(talk);
        if let (Change::Gone, Some(file)) = (change, before.file) {
            self.drop_files(&t, &[file.id]);
        }
    }

    pub fn edit_line(&self, s: &Session, id: LineId, text: String) {
        let me = s.owner();
        self.change(s, id, |l, owner| match owner.is(&me) && l.file.is_none() {
            true => Ok(Change::Text(text)),
            false => Err(NOT_ALLOWED),
        });
    }

    pub fn drop_line(&self, s: &Session, id: LineId) {
        let me = s.owner();
        self.change(s, id, |_, owner| if owner.is(&me) || s.role() >= Role::Moderator { Ok(Change::Gone) } else { Err(NOT_ALLOWED) });
    }

    pub fn react(&self, s: &Session, id: LineId, emoji: &str, on: bool) {
        // Not a way to write something below what others say.
        let plain = |c: char| c.is_alphabetic() || c.is_whitespace() || c.is_control();
        if emoji.is_empty() || emoji.len() > MAX_EMOJI_LEN || emoji.contains(plain) {
            return;
        }
        self.change(s, id, |l, _| react(l.reactions.clone(), &s.name, emoji, on).map(Change::Reactions));
    }

    pub fn drop_file(&self, s: &Session, id: FileId) {
        let t = self.tables.read();
        let found = self.files.read().files.get(&id).cloned();
        let Some(f) = found.filter(|f| t.room(f.info.channel).is_some_and(|r| s.may_enter(r))) else { return };
        if !f.owner.is(&s.owner()) && s.role() < Role::Moderator {
            return s.refuse();
        }
        let channel = f.info.channel;
        {
            let _talk = self.talk.lock();
            let line = self.history.of_file(channel, id);
            if let Some((line, Ok(_))) = line.map(|l| (l, self.history.change(channel, l, |_, _| Ok(Change::Gone)))) {
                tell(t.members.get(&channel).into_iter().flatten().filter(|u| u.level >= 4), &ServerMsg::Changed { channel, id: line, change: Change::Gone });
            }
        }
        self.drop_files(&t, &[id]);
    }

    /// For [`crate::history::search`], which takes a while.
    pub fn all_said(&self, s: &Session) -> Vec<Arc<crate::history::Stored>> {
        self.history.all(s.channel.load(Ordering::Relaxed))
    }

    pub fn around(&self, s: &Session, id: LineId) {
        let lines = self.history.around(s.channel.load(Ordering::Relaxed), id, &s.owner());
        s.tx.send(ServerMsg::Around { id, lines });
    }

    pub fn session_by_id(&self, id: UserId) -> Option<Arc<Session>> {
        self.tables.read().sessions.get(&id).cloned()
    }

    pub fn auth_token(&self, token: &[u8; 16]) -> Option<Arc<Session>> {
        self.tables.read().sessions.values().find(|s| &s.file_token == token).cloned()
    }

    pub fn register_file(&self, from: &Session, name: String, size: u64) -> FileInfo {
        let id = self.next_file.fetch_add(1, Ordering::Relaxed);
        FileInfo { id, name, size, from: from.id, channel: from.channel.load(Ordering::Relaxed) }
    }

    /// Tell everyone, like the list at login does: people can move to the file's channel later.
    /// Except those who may not be there.
    pub fn publish_file(&self, by: &Session, info: FileInfo) {
        // Taken first, so somebody logging in right now gets the file once, not twice.
        let t = self.tables.read();
        let Some(room) = t.room(info.channel) else { return };
        {
            let mut shelf = self.files.write();
            shelf.files.insert(info.id, Entry { info: info.clone(), by: by.name.clone(), owner: by.owner() });
            shelf.save();
        }
        let _talk = self.talk.lock();
        let line = self.history.add(info.channel, &by.name, by.owner(), String::new(), now_ms(), Some(info.clone()));
        self.say(t.sessions.values().filter(|u| u.may_enter(room)), by, info.channel, line, &ServerMsg::FileShared(info));
    }

    /// A file, if it is in a channel that they may enter.
    pub fn file(&self, to: &Session, id: FileId) -> Option<FileInfo> {
        let t = self.tables.read();
        let file = self.files.read().files.get(&id)?.info.clone();
        t.room(file.channel).filter(|r| to.may_enter(r)).map(|_| file)
    }
}

pub fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

fn user_info(s: &Session) -> UserInfo {
    UserInfo { id: s.id, name: s.name.clone(), channel: s.channel.load(Ordering::Relaxed) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn channels_come_from_the_configured_names_or_the_defaults() {
        let names = |list: &[&str]| channels(&list.iter().map(|s| s.to_string()).collect::<Vec<_>>()).into_iter().map(|c| c.name).collect::<Vec<_>>();
        assert_eq!(names(&[" Lobby ", "", "Squad 1"]), ["Lobby", "Squad 1"]);
        assert_eq!(names(&[""]), DEFAULT_CHANNELS);
    }

    #[test]
    fn who_does_nothing_is_moved_away() {
        let state = State::new(PathBuf::new(), 1, None, Storage::new(0, 0), 1, channels(&[]), None, 0, 0, Roster::empty(), 1000);
        let come = |name: &str, role| {
            let (tx, rx) = Outbox::new();
            let new = Newcomer { name: name.into(), ip: [127, 0, 0, 1].into(), level: LEVEL, account: None, role, dj: false, resume: None };
            (state.add_session(new, tx).unwrap(), rx)
        };
        let (admin, _a) = come("admin", Role::Admin);
        let (quiet, _q) = come("quiet", Role::Guest);
        let (talks, _t) = come("talks", Role::Guest);
        let (shows, _s) = come("shows", Role::Guest);
        let bot = state.add_bot("Music", 0);
        let at = |s: &Session| s.channel.load(Ordering::Relaxed);
        let set = |id, access, idle| state.put_channel(&admin, Some(id), &format!("c{id}"), access, None, Some((Quality::High, idle)));
        let later = |minutes: u64| Instant::now() + Duration::from_secs(minutes * 60);

        state.move_idle(later(999));
        assert_eq!(at(&quiet), 0, "nobody asked for it");
        set(0, Access::Everyone, Some(5));
        assert!(state.tables.read().rooms.iter().all(|r| r.idle.is_none()), "everyone starts there");
        set(3, Access::Everyone, Some(5));
        set(4, Access::Everyone, Some(10));
        assert_eq!(state.tables.read().rooms.iter().map(|r| r.idle).collect::<Vec<_>>(), [None, None, None, None, Some(10)]);
        // Older apps don't know of it, and leave it as it is.
        state.put_channel(&admin, Some(4), "AFK", Access::Everyone, Some(None), None);
        assert_eq!((state.tables.read().rooms[4].idle, state.tables.read().rooms[4].quality), (Some(10), Quality::High));

        state.move_idle(later(9));
        assert_eq!(at(&quiet), 0);
        let _share = state.start_share(&shows, VideoKind::Screen).unwrap();
        talks.voices.fetch_add(1, Ordering::Relaxed);
        state.move_idle(later(11));
        assert_eq!([&admin, &quiet, &talks, &shows, &bot].map(|s| at(s)), [4, 4, 0, 0, 0]);
        // Back, and that was something they did.
        quiet.touch();
        state.move_user(&quiet, 1);
        state.move_idle(later(9));
        assert_eq!(at(&quiet), 1);
        set(4, Access::Moderators, Some(10));
        state.move_idle(later(11));
        assert_eq!(at(&quiet), 1, "they may not be there");
    }

    #[test]
    fn login_works_however_many_files_are_shared() {
        let state = State::new(PathBuf::new(), 1, None, Storage::new(0, 0), 1, channels(&[]), None, 0, 0, Roster::empty(), 0);
        let newcomer = |name: &str| Newcomer { name: name.into(), ip: [127, 0, 0, 1].into(), level: LEVEL, account: None, role: Role::Guest, dj: false, resume: None };
        let (up, _rx) = Outbox::new();
        let up = state.add_session(newcomer("up"), up).unwrap();
        let shared = MAX_LISTED as u64 * 3;
        for _ in 0..shared {
            state.publish_file(&up, state.register_file(&up, "\u{1F600}".repeat(128), u64::MAX));
        }
        let (late, mut rx) = Outbox::new();
        state.add_session(newcomer("late"), late).unwrap();
        let Ok(Out::Send(welcome)) = rx.try_recv() else { panic!("no message") };
        duskhope_protocol::encode_frame(&welcome).expect("the welcome must fit in a frame");
        assert!(matches!(welcome, ServerMsg::Welcome { files, .. } if files.is_empty()), "they come later");
        let files = std::iter::from_fn(|| rx.try_recv().ok()).find_map(|m| match m {
            Out::Send(m @ ServerMsg::Files(_)) => Some(m),
            _ => None,
        });
        let files = files.expect("no files");
        duskhope_protocol::encode_frame(&files).expect("the files must fit in a frame");
        let ServerMsg::Files(files) = files else { unreachable!() };
        assert_eq!((files.len(), files.last().unwrap().file.id), (MAX_LISTED, shared));
        // An older client.
        let (old, mut rx) = Outbox::new();
        state.add_session(Newcomer { level: 3, ..newcomer("old") }, old).unwrap();
        let Ok(Out::Send(welcome)) = rx.try_recv() else { panic!("no message") };
        duskhope_protocol::encode_frame(&welcome).expect("the welcome must fit in a frame");
        assert!(matches!(welcome, ServerMsg::Welcome { files, .. } if files.len() == MAX_LISTED));
    }

    #[test]
    fn a_full_server_lets_in_only_admins_and_those_who_come_back() {
        let mut state = State::new(PathBuf::new(), 1, None, Storage::new(0, 0), 1, channels(&[]), None, 0, 0, Roster::empty(), 0);
        state.max_users = 2;
        let come = |name: &str, role, resume| {
            let new = Newcomer { name: name.into(), ip: [127, 0, 0, 1].into(), level: LEVEL, account: None, role, dj: false, resume };
            state.add_session(new, Outbox::new().0)
        };
        state.add_bot("music", 0);
        let ali = come("ali", Role::Guest, None).unwrap();
        let sara = come("sara", Role::Guest, None).expect("the bot takes no place");
        for role in [Role::Guest, Role::Member, Role::Moderator] {
            assert_eq!(come("omid", role, None).err(), Some("the server is full"));
        }
        assert_eq!(come("ali", Role::Guest, Some(ali.file_token)).expect("a lost connection").id, ali.id);
        assert!(come("omid", Role::Guest, Some(ali.file_token)).is_err(), "somebody else");
        let boss = come("boss", Role::Admin, None).expect("an admin");
        state.remove_session(&sara);
        assert!(come("omid", Role::Guest, None).is_err(), "the admin counts, too");
        state.remove_session(&boss);
        come("omid", Role::Guest, None).expect("there is a place again");
    }
}
