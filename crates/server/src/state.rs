use std::{
    collections::HashMap,
    net::SocketAddr,
    path::PathBuf,
    sync::{
        atomic::{AtomicU32, AtomicU64, Ordering},
        Arc,
    },
    time::{SystemTime, UNIX_EPOCH},
};

use duskhope_protocol::{
    voice::VoiceCipher, ChannelId, ChannelInfo, FileId, FileInfo, OldLine, ServerMsg, UserId, UserInfo, LEVEL, MAX_AWAY_LEN,
};
use parking_lot::RwLock;
use tokio::sync::{mpsc, Notify};

use crate::{
    history::History,
    limits::{LoginGuard, Storage},
};

/// Messages waiting for one client. A client that stops reading is disconnected instead of
/// being buffered without end.
pub struct Outbox {
    tx: mpsc::Sender<ServerMsg>,
    pub overflow: Arc<Notify>,
}

impl Outbox {
    const DEPTH: usize = 1024;

    pub fn new() -> (Self, mpsc::Receiver<ServerMsg>) {
        let (tx, rx) = mpsc::channel(Self::DEPTH);
        (Self { tx, overflow: Arc::default() }, rx)
    }

    pub fn send(&self, msg: ServerMsg) {
        if let Err(mpsc::error::TrySendError::Full(_)) = self.tx.try_send(msg) {
            self.overflow.notify_one();
        }
    }
}

pub struct Session {
    pub id: UserId,
    pub name: String,
    pub channel: AtomicU32,
    pub cipher: VoiceCipher,
    pub file_token: [u8; 16],
    pub tx: Outbox,
    /// What the client understands, see [`LEVEL`].
    level: u8,
    away: RwLock<Option<String>>,
    /// UDP address, learned from the first authenticated voice packet.
    pub udp_addr: RwLock<Option<SocketAddr>>,
    /// Highest client packet seq seen (replay protection).
    pub last_seq: AtomicU64,
    /// Outgoing packet counter (AEAD nonce).
    pub out_seq: AtomicU64,
}

#[derive(Default)]
struct Tables {
    sessions: HashMap<UserId, Arc<Session>>,
    /// Members per channel, kept separately so the voice hot path only touches one channel.
    members: HashMap<ChannelId, Vec<Arc<Session>>>,
}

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

pub struct State {
    tables: RwLock<Tables>,
    pub channels: Vec<ChannelInfo>,
    files: RwLock<HashMap<FileId, FileInfo>>,
    next_user: AtomicU32,
    next_file: AtomicU64,
    pub files_dir: PathBuf,
    pub max_file_bytes: u64,
    pub password: Option<String>,
    pub storage: Storage,
    pub logins: LoginGuard,
    status_file: Option<PathBuf>,
    history: History,
}

impl State {
    #[allow(clippy::too_many_arguments)]
    pub fn new(files_dir: PathBuf, max_file_bytes: u64, password: Option<String>, storage: Storage, first_file: u64, channels: Vec<ChannelInfo>, status_file: Option<PathBuf>, history: usize) -> Self {
        Self {
            history: History::load(files_dir.join("chat-history"), history, &channels),
            tables: RwLock::default(),
            channels,
            files: RwLock::default(),
            next_user: AtomicU32::new(1),
            next_file: AtomicU64::new(first_file),
            files_dir,
            max_file_bytes,
            password,
            storage,
            logins: LoginGuard::default(),
            status_file,
        }
    }

    /// Number of connected users. Called under the tables lock, so writes stay in order.
    pub fn write_status(&self, users: usize) {
        if let Some(path) = &self.status_file {
            if let Err(e) = std::fs::write(path, users.to_string()) {
                tracing::warn!("cannot write {}: {e}", path.display());
            }
        }
    }

    pub fn add_session(&self, name: String, level: u8, tx: Outbox) -> Arc<Session> {
        let id = self.next_user.fetch_add(1, Ordering::Relaxed);
        let voice_key: [u8; 32] = rand::random();
        let file_token: [u8; 16] = rand::random();
        let s = Arc::new(Session {
            id,
            name,
            channel: AtomicU32::new(0),
            cipher: VoiceCipher::new(&voice_key),
            file_token,
            tx,
            level,
            away: RwLock::default(),
            udp_addr: RwLock::new(None),
            last_seq: AtomicU64::new(0),
            out_seq: AtomicU64::new(0),
        });

        let mut t = self.tables.write();
        let users: Vec<UserInfo> = t.sessions.values().map(|u| user_info(u)).collect();
        let info = user_info(&s);
        for u in t.sessions.values() {
            u.tx.send(ServerMsg::UserJoined(info.clone()));
        }
        t.sessions.insert(id, s.clone());
        t.members.entry(0).or_default().push(s.clone());
        self.write_status(t.sessions.len());
        let mut files: Vec<FileInfo> = self.files.read().values().cloned().collect();
        files.sort_unstable_by_key(|f| f.id);
        files.drain(..files.len().saturating_sub(MAX_LISTED));
        s.tx.send(ServerMsg::Welcome {
            user: id,
            voice_key,
            file_token,
            channels: self.channels.clone(),
            users,
            files,
        });
        if level >= 1 {
            s.tx.send(ServerMsg::Level(LEVEL));
            for u in t.sessions.values() {
                let away = u.away.read().clone();
                if away.is_some() {
                    s.tx.send(ServerMsg::UserAway { user: u.id, away });
                }
            }
            self.send_history(&s, 0);
        }
        s
    }

    /// Called under the tables lock, so nothing said meanwhile is missing or comes twice.
    fn send_history(&self, to: &Session, channel: ChannelId) {
        let lines = self.history.of(channel);
        if to.level >= 1 && !lines.is_empty() {
            to.tx.send(ServerMsg::History { channel, lines });
        }
    }

    pub fn set_away(&self, s: &Session, away: Option<String>) {
        let away = away.map(|text| text.trim().chars().take(MAX_AWAY_LEN).collect::<String>());
        // The tables lock: somebody logging in now is told once, by one of us.
        let t = self.tables.write();
        s.away.write().clone_from(&away);
        for u in t.sessions.values().filter(|u| u.level >= 1) {
            u.tx.send(ServerMsg::UserAway { user: s.id, away: away.clone() });
        }
    }

    pub fn remove_session(&self, s: &Arc<Session>) {
        let mut t = self.tables.write();
        t.sessions.remove(&s.id);
        self.write_status(t.sessions.len());
        let ch = s.channel.load(Ordering::Relaxed);
        if let Some(m) = t.members.get_mut(&ch) {
            m.retain(|u| u.id != s.id);
        }
        for u in t.sessions.values() {
            u.tx.send(ServerMsg::UserLeft(s.id));
        }
    }

    pub fn move_user(&self, s: &Arc<Session>, to: ChannelId) {
        if !self.channels.iter().any(|c| c.id == to) {
            return;
        }
        let mut t = self.tables.write();
        let from = s.channel.swap(to, Ordering::Relaxed);
        if from == to {
            return;
        }
        if let Some(m) = t.members.get_mut(&from) {
            m.retain(|u| u.id != s.id);
        }
        t.members.entry(to).or_default().push(s.clone());
        self.send_history(s, to);
        for u in t.sessions.values() {
            u.tx.send(ServerMsg::UserMoved { user: s.id, channel: to });
        }
    }

    pub fn chat(&self, s: &Arc<Session>, text: String) {
        let channel = s.channel.load(Ordering::Relaxed);
        let ts_ms = now_ms();
        let t = self.tables.read();
        self.history.add(channel, OldLine { from: s.name.clone(), text: text.clone(), ts_ms, file: None });
        for u in t.members.get(&channel).into_iter().flatten() {
            u.tx.send(ServerMsg::Chat { from: s.id, channel, text: text.clone(), ts_ms });
        }
    }

    pub fn session_by_id(&self, id: UserId) -> Option<Arc<Session>> {
        self.tables.read().sessions.get(&id).cloned()
    }

    /// Hot path: run `f` for every member of `channel` except `skip`.
    pub fn for_each_peer(&self, channel: ChannelId, skip: UserId, mut f: impl FnMut(&Arc<Session>)) {
        let t = self.tables.read();
        for u in t.members.get(&channel).into_iter().flatten() {
            if u.id != skip {
                f(u);
            }
        }
    }

    pub fn auth_token(&self, token: &[u8; 16]) -> Option<Arc<Session>> {
        self.tables.read().sessions.values().find(|s| &s.file_token == token).cloned()
    }

    pub fn register_file(&self, from: &Session, name: String, size: u64) -> FileInfo {
        let id = self.next_file.fetch_add(1, Ordering::Relaxed);
        FileInfo { id, name, size, from: from.id, channel: from.channel.load(Ordering::Relaxed) }
    }

    /// Tell everyone, like the list at login does: people can move to the file's channel later.
    pub fn publish_file(&self, from: &str, info: FileInfo) {
        // Taken first, so somebody logging in right now gets the file once, not twice.
        let t = self.tables.read();
        self.files.write().insert(info.id, info.clone());
        self.history.add(info.channel, OldLine { from: from.into(), text: String::new(), ts_ms: now_ms(), file: Some(info.clone()) });
        for u in t.sessions.values() {
            u.tx.send(ServerMsg::FileShared(info.clone()));
        }
    }

    pub fn file(&self, id: FileId) -> Option<FileInfo> {
        self.files.read().get(&id).cloned()
    }
}

fn now_ms() -> u64 {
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
    fn login_works_however_many_files_are_shared() {
        let state = State::new(PathBuf::new(), 1, None, Storage::new(0, 0), 1, channels(&[]), None, 0);
        let (up, _rx) = Outbox::new();
        let up = state.add_session("up".into(), LEVEL, up);
        let shared = MAX_LISTED as u64 * 3;
        for _ in 0..shared {
            state.publish_file("up", state.register_file(&up, "\u{1F600}".repeat(128), u64::MAX));
        }
        let (late, mut rx) = Outbox::new();
        state.add_session("late".into(), LEVEL, late);
        let welcome = rx.try_recv().unwrap();
        duskhope_protocol::encode_frame(&welcome).expect("the welcome must fit in a frame");
        let ServerMsg::Welcome { files, .. } = welcome else { panic!("no welcome") };
        assert_eq!((files.len(), files.last().unwrap().id), (MAX_LISTED, shared));
    }
}
