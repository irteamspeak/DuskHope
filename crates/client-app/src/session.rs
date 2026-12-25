//! A live connection: its state, and how events from the engine change it. No drawing here.

use std::{
    collections::HashMap,
    path::PathBuf,
    time::{Duration, Instant},
};

use crossbeam_channel::Receiver;
use crate::i18n::{problem, tr, trf};
use crate::{files, store::Volumes};
use duskhope_client_core::{ChannelId, ChannelNode, Client, Cue, Event, FileInfo, Transfer, UserId, UserInfo};

/// Chat lines kept per channel.
const MAX_LINES: usize = 1000;

pub struct ChatLine {
    pub id: u64,
    pub from: String,
    pub text: String,
    pub ts_ms: u64,
    pub system: bool,
    /// Drawn height, known once the line has been on screen.
    pub height: Option<f32>,
}

/// Something worth telling a user who is not looking at the app.
#[derive(Debug, Clone, PartialEq)]
pub enum News {
    Message { from: String, text: String },
    /// Came into our channel.
    Joined { name: String },
    Poked { from: String, text: String },
    Disconnected,
}

/// Private messages with one person.
pub struct Talk {
    /// `None` once they left: the server may give their id to somebody else.
    pub user: Option<UserId>,
    pub name: String,
    pub lines: Vec<ChatLine>,
    pub unread: usize,
    pub input: String,
}

/// A file on its way.
pub struct Moving {
    progress: Receiver<Transfer>,
    pub now: Transfer,
    /// What to do once it is over, and whether it went well.
    after: Option<Box<dyn FnOnce(bool) + Send>>,
}

/// Something to type before going on.
pub struct Ask {
    pub what: Question,
    pub input: String,
    /// Put the cursor in the box.
    pub focus: bool,
}

pub enum Question {
    ChannelPassword { channel: ChannelId, wrong: bool },
    Poke { user: UserId },
}

pub struct Session {
    pub client: Client,
    pub me: UserId,
    pub title: String,
    /// As typed on the connect screen.
    pub address: String,
    pub channels: Vec<ChannelNode>,
    pub users: HashMap<UserId, UserInfo>,
    pub chat: HashMap<ChannelId, Vec<ChatLine>>,
    pub files: Vec<FileInfo>,
    pub transfers: Vec<Moving>,
    pub rtt_ms: Option<f32>,
    pub input: String,
    pub key: crate::key::KeyForm,
    pub disconnected: Option<String>,
    pub talks: Vec<Talk>,
    /// The talk that is open, instead of the channel's chat.
    pub talk: Option<usize>,
    /// Put the cursor in the box for messages.
    pub focus_composer: bool,
    pub ask: Option<Ask>,
    pub volumes: Volumes,
    /// Channel passwords that were typed during this connection.
    passwords: HashMap<ChannelId, String>,
    /// Since they were last taken.
    pub news: Vec<News>,
    next_line: u64,
    started: Instant,
}

impl Session {
    pub fn new(client: Client, title: String, address: String, nickname: String, volumes: Volumes) -> Self {
        let w = client.welcome.clone();
        client.cue(Cue::Entered);
        let mut users: HashMap<UserId, UserInfo> = w.users.into_iter().map(|u| (u.id, u)).collect();
        // DuskHope's welcome omits our own entry; TeamSpeak's snapshot already has the real one.
        users.entry(w.user).or_insert(UserInfo { id: w.user, name: nickname, channel: 0 });
        let s = Self {
            client,
            me: w.user,
            title,
            address,
            channels: w.channels,
            users,
            chat: HashMap::new(),
            files: w.files,
            transfers: Vec::new(),
            rtt_ms: None,
            input: String::new(),
            key: Default::default(),
            disconnected: None,
            talks: Vec::new(),
            talk: None,
            focus_composer: false,
            ask: None,
            volumes,
            passwords: HashMap::new(),
            news: Vec::new(),
            next_line: 0,
            started: Instant::now(),
        };
        s.apply_volumes();
        s
    }

    fn apply_volumes(&self) {
        let volume = |u: &UserInfo| self.volumes.get(&u.name).map(|v| (u.id, *v));
        self.client.set_volumes(self.users.values().filter_map(volume).collect());
    }

    pub fn volume(&self, name: &str) -> f32 {
        self.volumes.get(name).copied().unwrap_or(1.0)
    }

    pub fn set_volume(&mut self, name: &str, volume: f32) {
        if (volume - 1.0).abs() < 0.005 {
            self.volumes.remove(name);
        } else {
            self.volumes.insert(name.to_string(), volume);
        }
        self.apply_volumes();
    }

    /// Go to a channel, with its password if we know it.
    pub fn join(&mut self, channel: ChannelId) {
        self.talk = None;
        self.client.join_channel(channel, self.passwords.get(&channel).cloned());
    }

    pub fn ask(&mut self, what: Question) {
        self.ask = Some(Ask { what, input: String::new(), focus: true });
    }

    pub fn answer(&mut self, ask: Ask) {
        match ask.what {
            Question::ChannelPassword { channel, .. } => {
                self.passwords.insert(channel, ask.input);
                self.join(channel);
            }
            Question::Poke { user } => self.client.poke(user, ask.input.trim().to_string()),
        }
    }

    /// The talk with somebody, a new one if there is none yet.
    pub fn talk_with(&mut self, user: UserId, name: &str) -> usize {
        if let Some(i) = self.talks.iter().position(|t| t.user == Some(user)) {
            self.talks[i].name = name.to_string();
            return i;
        }
        self.talks.push(Talk { user: Some(user), name: name.to_string(), lines: Vec::new(), unread: 0, input: String::new() });
        self.talks.len() - 1
    }

    pub fn open_talk(&mut self, i: usize) {
        self.talks[i].unread = 0;
        self.talk = Some(i);
        // On a phone the keyboard would cover what was written.
        self.focus_composer = !cfg!(target_os = "android");
    }

    pub fn close_talk(&mut self, i: usize) {
        self.talks.remove(i);
        self.talk = match self.talk {
            Some(open) if open == i => None,
            Some(open) if open > i => Some(open - 1),
            open => open,
        };
    }

    fn add_to_talk(&mut self, i: usize, from: String, text: String, ts_ms: u64, system: bool, theirs: bool) {
        let line = ChatLine { id: self.next_line, from, text, ts_ms, system, height: None };
        self.next_line += 1;
        add_line(&mut self.talks[i].lines, line);
        if theirs {
            self.client.cue(Cue::Called);
            self.talks[i].unread += usize::from(self.talk != Some(i));
        }
    }

    pub fn name(&self, id: UserId) -> String {
        self.users.get(&id).map_or_else(|| format!("#{id}"), |u| u.name.clone())
    }

    pub fn my_channel(&self) -> ChannelId {
        self.users.get(&self.me).map_or(0, |u| u.channel)
    }

    fn push(&mut self, ch: ChannelId, from: String, text: String, ts_ms: u64, system: bool) {
        let line = ChatLine { id: self.next_line, from, text, ts_ms, system, height: None };
        self.next_line += 1;
        add_line(self.chat.entry(ch).or_default(), line);
    }

    fn system(&mut self, ch: ChannelId, text: String) {
        self.push(ch, String::new(), text, 0, true);
    }

    /// Take in everything that happened since the last call.
    pub fn pump(&mut self) {
        let events: Vec<Event> = self.client.poll_events().collect();
        if !events.is_empty() {
            for ev in events {
                self.apply(ev);
            }
            self.apply_volumes();
        }
        for m in &mut self.transfers {
            for upd in m.progress.try_iter() {
                if !upd.finished {
                    m.now = upd;
                    continue;
                }
                if let Some(after) = m.after.take() {
                    after(upd.error.is_none());
                }
                (m.now.finished, m.now.error) = (true, upd.error);
            }
        }
        // Finished ones speak for themselves (the file shows up); failures stay until dismissed.
        self.transfers.retain(|m| !m.now.finished || m.now.error.is_some());
    }

    pub fn upload(&mut self, path: PathBuf, wake: impl Fn() + Send + Sync + 'static) {
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let now = Transfer { name, upload: true, done: 0, total: 0, finished: false, error: None };
        let progress = self.client.upload_file(path.clone(), wake);
        self.transfers.push(Moving { progress, now, after: Some(Box::new(move |_| files::sent(path))) });
    }

    pub fn download(&mut self, f: FileInfo, to: files::Place, wake: impl Fn() + Send + Sync + 'static) {
        let now = Transfer { name: f.name.clone(), upload: false, done: 0, total: f.size, finished: false, error: None };
        let progress = self.client.download_file(f, to.path.clone(), wake);
        self.transfers.push(Moving { progress, now, after: Some(Box::new(move |complete| to.done(complete))) });
    }

    fn apply(&mut self, ev: Event) {
        match ev {
            Event::Snapshot { me, channels, users } => {
                self.me = me;
                self.snapshot(channels, users);
            }
            Event::Reconnected => {
                // The server lists everyone again: not news.
                self.started = Instant::now();
                self.talks.iter_mut().for_each(|t| t.user = None);
                self.client.cue(Cue::Entered);
                self.system(self.my_channel(), tr("Connected again").into());
            }
            Event::UserJoined(u) => {
                self.system(u.channel, trf("{} connected", &[&u.name]));
                if u.channel == self.my_channel() {
                    self.client.cue(Cue::Joined);
                    self.news.push(News::Joined { name: u.name.clone() });
                }
                self.users.insert(u.id, u);
            }
            Event::UserLeft(id) => {
                if let Some(u) = self.users.remove(&id) {
                    if u.channel == self.my_channel() {
                        self.client.cue(Cue::Left);
                    }
                    self.system(u.channel, trf("{} disconnected", &[&u.name]));
                }
            }
            Event::UserMoved { user, channel } => {
                let name = self.name(user);
                let before = self.users.get_mut(&user).map(|u| std::mem::replace(&mut u.channel, channel));
                if user == self.me {
                    self.client.cue(Cue::Entered);
                } else if channel == self.my_channel() {
                    self.client.cue(Cue::Joined);
                    self.news.push(News::Joined { name: name.clone() });
                } else if before == Some(self.my_channel()) {
                    self.client.cue(Cue::Left);
                }
                self.system(channel, trf("{} joined the channel", &[&name]));
            }
            Event::Chat { from, channel, text, ts_ms } => {
                let name = self.name(from);
                if from != self.me {
                    self.news.push(News::Message { from: name.clone(), text: text.clone() });
                }
                self.push(channel, name, text, ts_ms, false);
            }
            Event::Private { with, name, from, text, ts_ms } => {
                let i = self.talk_with(with, &name);
                let theirs = from != self.me;
                if theirs {
                    self.news.push(News::Message { from: name.clone(), text: text.clone() });
                }
                self.add_to_talk(i, if theirs { name } else { self.name(self.me) }, text, ts_ms, false, theirs);
            }
            Event::Poked { from, name, text } => {
                let i = self.talk_with(from, &name);
                self.news.push(News::Poked { from: name.clone(), text: text.clone() });
                let line = if text.is_empty() { trf("{} poked you", &[&name]) } else { trf("{} poked you: {}", &[&name, &text]) };
                self.add_to_talk(i, String::new(), line, 0, true, true);
            }
            Event::PasswordNeeded { channel, wrong } => {
                self.passwords.remove(&channel);
                self.ask(Question::ChannelPassword { channel, wrong });
            }
            Event::FileShared(f) => {
                self.system(f.channel, trf("{} shared “{}”", &[&self.name(f.from), &f.name]));
                self.files.push(f);
            }
            Event::Rtt(d) => self.rtt_ms = Some(d.as_secs_f32() * 1000.0),
            Event::ServerError(e) => self.system(self.my_channel(), trf("Server: {}", &[&problem(&e)])),
            Event::Disconnected(r) => {
                self.news.push(News::Disconnected);
                self.disconnected = Some(r);
            }
            Event::PrivilegeKey(r) => self.key.answer(r.map_err(|e| problem(&e))),
            Event::Transfer(_) => {}
        }
    }

    fn snapshot(&mut self, channels: Vec<ChannelNode>, users: Vec<UserInfo>) {
        let new: HashMap<UserId, UserInfo> = users.into_iter().map(|u| (u.id, u)).collect();
        let mut notes = Vec::new();
        let mut cue = moved(&self.users, &new, self.me).then_some(Cue::Entered);
        // Right after (re)connecting the server is still listing who was already there.
        if self.started.elapsed() > Duration::from_secs(3) {
            for (id, u) in new.iter().filter(|(id, _)| **id != self.me) {
                match self.users.get(id) {
                    None => notes.push((u.channel, trf("{} connected", &[&u.name]))),
                    Some(old) if old.channel != u.channel => notes.push((u.channel, trf("{} joined the channel", &[&u.name]))),
                    _ => {}
                }
            }
            // Coming into a channel, everybody there would look new.
            if cue.is_none() {
                let joined = who_joined(&self.users, &new, self.me);
                cue = if !joined.is_empty() {
                    Some(Cue::Joined)
                } else {
                    // The same the other way round.
                    (!who_joined(&new, &self.users, self.me).is_empty()).then_some(Cue::Left)
                };
                self.news.extend(joined.into_iter().map(|u| News::Joined { name: u.name.clone() }));
            }
            for (_, u) in self.users.iter().filter(|(id, _)| !new.contains_key(id)) {
                notes.push((u.channel, trf("{} disconnected", &[&u.name])));
            }
        }
        for t in &mut self.talks {
            // Some, like the server's bots, never show up in the list.
            if t.user.is_some_and(|id| self.users.contains_key(&id) && !new.contains_key(&id)) {
                t.user = None;
            }
        }
        self.users = new;
        self.channels = channels;
        for (ch, text) in notes {
            self.system(ch, text);
        }
        if let Some(cue) = cue {
            self.client.cue(cue);
        }
    }
}

fn add_line(lines: &mut Vec<ChatLine>, line: ChatLine) {
    if lines.len() >= MAX_LINES {
        lines.drain(..MAX_LINES / 10);
    }
    lines.push(line);
}

type Users = HashMap<UserId, UserInfo>;

/// Whether we are in another channel than before.
fn moved(old: &Users, new: &Users, me: UserId) -> bool {
    match (old.get(&me), new.get(&me)) {
        // Channel 0: the server had not told us yet where we are.
        (Some(a), Some(b)) => a.channel != 0 && a.channel != b.channel,
        _ => false,
    }
}

/// Who else came into our channel, from another one or by connecting.
fn who_joined<'a>(old: &Users, new: &'a Users, me: UserId) -> Vec<&'a UserInfo> {
    let Some(here) = new.get(&me).map(|u| u.channel) else { return Vec::new() };
    new.values().filter(|u| u.id != me && u.channel == here && old.get(&u.id).is_none_or(|o| o.channel != here)).collect()
}

/// How a TeamSpeak channel is meant to look. Admins build headings and dividers out of channels
/// named like `[cspacer1]Gaming` or `[*spacer2]_`.
#[derive(Debug, PartialEq)]
pub enum ChannelLook<'a> {
    Normal,
    Divider,
    Heading(Align, &'a str),
}

#[derive(Debug, PartialEq, Clone, Copy)]
pub enum Align {
    Left,
    Center,
    Right,
}

pub fn channel_look(c: &ChannelNode) -> ChannelLook<'_> {
    // TeamSpeak only treats top-level channels this way.
    let tag = (c.depth == 0).then(|| c.name.strip_prefix('[')?.split_once(']')).flatten();
    let Some((tag, text)) = tag else { return ChannelLook::Normal };
    let Some(at) = tag.find("spacer") else { return ChannelLook::Normal };
    let align = match &tag[..at] {
        "" | "l" => Align::Left,
        "c" => Align::Center,
        "r" => Align::Right,
        "*" => return ChannelLook::Divider,
        _ => return ChannelLook::Normal,
    };
    let text = text.trim();
    if text.chars().all(|c| !c.is_alphanumeric()) {
        return ChannelLook::Divider; // "---", "___", "..." or nothing at all
    }
    ChannelLook::Heading(align, text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notices_who_comes_into_our_channel() {
        let users = |list: &[(UserId, ChannelId)]| -> Users {
            list.iter().map(|&(id, channel)| (id, UserInfo { id, name: id.to_string(), channel })).collect()
        };
        let someone_joined = |old: &Users, new: &Users, me| !who_joined(old, new, me).is_empty();
        let before = users(&[(1, 5), (2, 5), (3, 6)]);
        assert_eq!(who_joined(&before, &users(&[(1, 5), (2, 5), (3, 5)]), 1)[0].name, "3");
        assert!(someone_joined(&before, &users(&[(1, 5), (2, 5), (3, 5)]), 1), "from another channel");
        assert!(someone_joined(&before, &users(&[(1, 5), (2, 5), (3, 6), (4, 5)]), 1), "by connecting");
        assert!(!someone_joined(&before, &users(&[(1, 5), (2, 6), (4, 6)]), 1), "not into ours");
        assert!(!someone_joined(&before, &before, 1));
        // Swapped, it tells who left.
        assert!(someone_joined(&users(&[(1, 5), (2, 6)]), &before, 1), "to another channel");
        assert!(someone_joined(&users(&[(1, 5), (3, 6)]), &before, 1), "by disconnecting");
        assert!(!someone_joined(&users(&[(1, 5), (2, 5)]), &before, 1), "from another channel");

        assert!(moved(&before, &users(&[(1, 6)]), 1));
        assert!(!moved(&before, &before, 1));
        assert!(!moved(&users(&[(1, 0)]), &before, 1), "only learned where we are");
    }

    #[test]
    fn spacer_channels() {
        let look = |name: &str, depth| {
            let c = ChannelNode { id: 1, name: name.into(), depth, locked: false };
            format!("{:?}", channel_look(&c))
        };
        assert_eq!(look("Lobby", 0), "Normal");
        assert_eq!(look("[VIP] Room", 0), "Normal");
        assert_eq!(look("[cspacer1] Gaming ", 0), "Heading(Center, \"Gaming\")");
        assert_eq!(look("[spacer]بازی", 0), "Heading(Left, \"بازی\")");
        assert_eq!(look("[*spacer3]_", 0), "Divider");
        assert_eq!(look("[lspacer3]---", 0), "Divider");
        assert_eq!(look("[cspacer1]Gaming", 1), "Normal");
    }
}
