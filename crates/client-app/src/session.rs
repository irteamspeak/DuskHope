//! A live connection: its state, and how events from the engine change it. No drawing here.

use std::{
    collections::HashMap,
    path::PathBuf,
    time::{Duration, Instant},
};

use crossbeam_channel::Receiver;
use crate::i18n::{problem, tr, trf};
use crate::{
    archive::{self, Archive, Place},
    avatar::{self, Avatar, Given, Step},
    avatar_ui,
    faces::Faces,
    files,
    format::{self, Span, Text},
    invite::Invite,
    manage::{AccountForm, ChannelForm},
    message::{self, Quote},
    pictures::{self, Pictures, Source},
    store::{BlockList, Blocked, Settings, Volumes},
};
use duskhope_client_core::{shared_files, text, AccountInfo, BanInfo, Change, ChannelId, ChannelNode, Client, Cue, Event, Facts, FileId, FileInfo, Line, LineId, Look, Manage, OldLine, Reaction, ReportInfo, Role, ServerKind, Setup, Transfer, UserId, UserInfo};

/// Chat lines kept per channel.
const MAX_LINES: usize = 1000;
/// How long to say that a file was saved.
pub const SAVED: Duration = Duration::from_secs(5);

pub struct ChatLine {
    pub id: u64,
    pub from: String,
    /// The TeamSpeak identity of who wrote it, if that is certain: anybody can take a name. On DuskHope the name as
    /// accounts have it.
    pub uid: Option<String>,
    /// Without marks; `spans` tells what they did.
    pub text: String,
    pub spans: Vec<Span>,
    pub ts_ms: u64,
    pub system: bool,
    /// What it is a reply to.
    pub quote: Option<Quote>,
    /// In the text.
    pub link: Option<String>,
    /// Shared with this message, which may have no text then.
    pub file: Option<FileInfo>,
    /// TeamSpeak's own client can put several into one.
    pub more: Vec<FileInfo>,
    /// Drawn height, known once the line has been on screen.
    pub height: Option<f32>,
    /// What the server knows of it, where messages can be changed.
    pub kept: Option<Kept>,
}

pub struct Kept {
    pub id: LineId,
    pub ours: bool,
    pub edited: bool,
    /// As it was sent, with its marks.
    pub raw: String,
    pub reactions: Vec<Reaction>,
}

/// A message of ours that is being changed in the box for new ones.
pub struct Editing {
    pub id: LineId,
    raw: String,
    /// What was in the box.
    before: String,
}

/// An old part of a channel's chat, shown in place of the new one.
pub struct Past {
    pub channel: ChannelId,
    pub lines: Vec<ChatLine>,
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
    pub uid: Option<String>,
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
    ended: Option<Instant>,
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
    /// What there is to know about the server.
    Server,
    // Those of `manage`.
    Move { user: UserId },
    Kick { user: UserId },
    Ban { user: UserId, minutes: Option<u32> },
    Channel(ChannelForm),
    DropChannel { channel: ChannelId },
    DropLine { id: LineId, file: bool },
    DropFile { file: FileInfo },
    /// Tell those who look after the server. `said` is what it is about, if it is a message.
    Report { about: String, user: Option<UserId>, line: Option<LineId>, said: String },
    /// Nothing to ask: this is how it went.
    Told(String),
    People,
    /// What the server is to be called.
    Rename,
}

impl ChatLine {
    /// Without an id yet.
    pub fn new(from: String, text: &str, ts_ms: u64, system: bool) -> Self {
        let (quote, Text { text, spans }, files) = if system {
            (None, Text::plain(text), Vec::new())
        } else {
            let (text, files) = shared_files(text);
            let (quote, body) = message::split(&text);
            (quote.map(|q| Quote { text: message::plain(&q.text), ..q }), format::parse(body), files)
        };
        let mut files = files.into_iter();
        let link = message::link(&text).filter(|_| !system).map(str::to_string);
        Self { id: 0, from, uid: None, text, spans, ts_ms, system, quote, link, file: files.next(), more: files.collect(), height: None, kept: None }
    }

    fn of_file(from: String, file: FileInfo, ts_ms: u64) -> Self {
        Self { file: Some(file), ..Self::new(from, "", ts_ms, false) }
    }

    fn kept(l: Line) -> Self {
        let line = match l.file {
            Some(f) => Self::of_file(l.from, f, l.ts_ms),
            None => Self::new(l.from, &l.text, l.ts_ms, false),
        };
        Self { kept: Some(Kept { id: l.id, ours: l.ours, edited: l.edited, raw: l.text, reactions: l.reactions }), ..line }
    }

    fn server_id(&self) -> Option<LineId> {
        self.kept.as_ref().map(|k| k.id)
    }
}

/// What a message says, for a notification.
fn gist(text: &str) -> String {
    let (text, files) = shared_files(text);
    if text.is_empty() {
        return files.iter().map(|f| f.name.as_str()).collect::<Vec<_>>().join(", ");
    }
    message::said(&text)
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
    /// Of a server that keeps no chats itself.
    pub archive: Option<Archive>,
    pub files: Vec<FileInfo>,
    /// Who shared them, and whether that was us, where the server tells.
    shared: HashMap<FileId, (String, bool)>,
    /// Why we don't know them.
    pub no_files: Option<String>,
    pub transfers: Vec<Moving>,
    pub rtt_ms: Option<f32>,
    pub input: String,
    pub key: crate::key::KeyForm,
    pub account: AccountForm,
    /// The password that our account got just now, to be saved.
    pub new_secret: Option<String>,
    /// Accounts and bans, once asked for.
    pub people: Option<(Vec<AccountInfo>, Vec<BanInfo>)>,
    /// What people told the moderators, if we are one.
    pub reports: Vec<ReportInfo>,
    /// The number of the newest that was mentioned.
    last_report: u32,
    /// Our account was deleted just now, so its password is of no more use.
    pub account_gone: bool,
    /// Whom we neither hear nor read. The settings have it.
    pub blocked: Blocked,
    /// Whom to block from now on, or no longer: who and what they are called.
    pub blocking: Vec<(String, String, bool)>,
    /// Those of a TeamSpeak server, once asked for.
    pub bans: crate::bans::Bans,
    /// It is over, and this is why.
    pub disconnected: Option<String>,
    pub talks: Vec<Talk>,
    /// The talk that is open, instead of the channel's chat.
    pub talk: Option<usize>,
    /// Put the cursor in the box for messages.
    pub focus_composer: bool,
    pub ask: Option<Ask>,
    /// The next message answers this one.
    pub reply: Option<Quote>,
    pub editing: Option<Editing>,
    pub past: Option<Past>,
    /// The message that we asked the server to show us.
    looking_for: Option<LineId>,
    pub search: crate::search::Search,
    pub player: crate::player::Player,
    pub pictures: Pictures,
    pub faces: Faces,
    /// Which picture the server has, if any.
    pub banner: Option<String>,
    /// The same for its small one, once it said so.
    pub picture: Option<Option<String>>,
    /// Pictures of ours that are on their way to it.
    setting: Vec<Receiver<Transfer>>,
    /// Our drawn face, on its way there.
    giving: Option<(Given, Receiver<Transfer>)>,
    /// The live ones of people here, and what the server knows of ours.
    drawn: HashMap<UserId, Avatar>,
    told: Option<Option<Avatar>>,
    /// What waits to be sent with the next message.
    pub pasted: crate::paste::Pasted,
    /// When that was last begun, and which one the server did not take.
    gave: (Option<Instant>, Option<Avatar>),
    /// The channels in which something is not as usual.
    setups: Vec<Setup>,
    pub video: crate::video_ui::Video,
    pub view: crate::channels_ui::View,
    pub facts: Option<Facts>,
    /// What the server says it is called, until it is taken.
    pub named: Option<String>,
    /// What it is called itself, whatever it is in our list.
    pub server_name: String,
    /// Shown large.
    pub viewing: Option<(Source, Option<FileInfo>)>,
    /// What to say about being away.
    pub away_text: String,
    /// Whether we were muted before going away.
    muted_before: Option<bool>,
    /// When the invite link was last copied.
    pub invited: Option<Instant>,
    /// Everything in the chat of this channel up to then was on the screen, or there before we came.
    read: (ChannelId, u64),
    /// The newest message we have of each channel, by the server's clock.
    seen: HashMap<ChannelId, u64>,
    pub volumes: Volumes,
    /// Hear everyone from their own direction.
    pub directions: bool,
    /// Where everyone is heard from, as last told to the engine.
    places: HashMap<UserId, f32>,
    /// Channel passwords that were typed during this connection.
    passwords: HashMap<ChannelId, String>,
    /// Since they were last taken.
    pub news: Vec<News>,
    next_line: u64,
    started: Instant,
}

impl Session {
    pub fn new(client: Client, title: String, address: String, nickname: String, volumes: Volumes, archive: Option<Archive>) -> Self {
        let w = client.welcome.clone();
        client.cue(Cue::Entered);
        let mut users: HashMap<UserId, UserInfo> = w.users.into_iter().map(|u| (u.id, u)).collect();
        // DuskHope's welcome omits our own entry; TeamSpeak's snapshot already has the real one.
        users.entry(w.user).or_insert(UserInfo { id: w.user, name: nickname, ..Default::default() });
        let faces = Faces::new(w.server_uid);
        faces.note(&users);
        let blocked = Blocked::on(client.kind);
        let mut s = Self {
            faces,
            blocked,
            blocking: Vec::new(),
            reports: Vec::new(),
            last_report: 0,
            account_gone: false,
            client,
            me: w.user,
            title,
            address,
            channels: w.channels,
            users,
            chat: HashMap::new(),
            archive,
            files: w.files,
            shared: HashMap::new(),
            no_files: None,
            transfers: Vec::new(),
            rtt_ms: None,
            input: String::new(),
            key: Default::default(),
            account: Default::default(),
            new_secret: None,
            people: None,
            bans: Default::default(),
            disconnected: None,
            talks: Vec::new(),
            talk: None,
            focus_composer: false,
            ask: None,
            reply: None,
            editing: None,
            past: None,
            looking_for: None,
            search: Default::default(),
            player: Default::default(),
            pictures: Pictures::default(),
            banner: None,
            picture: None,
            setting: Vec::new(),
            giving: None,
            gave: (None, None),
            drawn: HashMap::new(),
            told: None,
            pasted: Default::default(),
            setups: Vec::new(),
            video: Default::default(),
            view: Default::default(),
            facts: None,
            named: None,
            server_name: String::new(),
            viewing: None,
            away_text: String::new(),
            muted_before: None,
            invited: None,
            read: (ChannelId::MAX, 0),
            seen: HashMap::new(),
            volumes,
            directions: false,
            places: HashMap::new(),
            passwords: HashMap::new(),
            news: Vec::new(),
            next_line: 0,
            started: Instant::now(),
        };
        let old: Vec<_> = s.archive.iter().flat_map(Archive::channels).map(|(id, l)| (id, l.iter().map(from_archive).collect::<Vec<_>>())).collect();
        for (channel, lines) in old {
            let lines = lines.into_iter().map(|l| s.numbered(l)).collect();
            s.chat.insert(channel, lines);
        }
        s.apply_volumes();
        s.identify();
        s
    }

    /// On DuskHope the name of an account is who somebody is. Guests may be anybody.
    fn identify(&mut self) {
        if self.client.kind != ServerKind::Dusk {
            return;
        }
        for u in self.users.values_mut() {
            u.uid = (u.role != Role::Guest).then(|| text::same_name(&u.name));
        }
        for t in &mut self.talks {
            match t.user {
                Some(id) => t.uid = self.users.get(&id).and_then(|u| u.uid.clone()).or(t.uid.take()),
                None if t.uid.is_some() => t.user = self.users.values().find(|u| u.uid == t.uid).map(|u| u.id),
                None => {}
            }
        }
    }

    /// Have this picture as ours, or as that of the server.
    pub fn set_picture(&mut self, what: &Look, path: PathBuf, wake: impl Fn() + Send + Sync + 'static) {
        let (banner, limit) = (*what == Look::Banner, what.max_size());
        let make = move || {
            let made = pictures::for_server(&path, banner, limit);
            files::sent(path);
            made
        };
        self.setting.push(self.client.set_look(what, make, wake));
    }

    /// What our account is remembered under, and what the server calls its picture.
    fn account_picture(&self) -> Option<(String, Option<String>)> {
        let me = self.users.get(&self.me).filter(|u| u.role != Role::Guest)?;
        let uid = me.uid.as_ref().filter(|_| self.client.supports_looks())?;
        Some((format!("{}|{uid}", self.address), self.faces.of_account(uid)?))
    }

    /// Whether others see our drawn face here.
    pub fn place(&self, settings: &Settings) -> avatar_ui::Place {
        use avatar_ui::Place;
        if self.client.kind == ServerKind::TeamSpeak {
            return Place::TeamSpeak;
        }
        if !self.client.supports_looks() {
            return Place::Old;
        }
        if self.my_role() == Role::Guest && !self.client.supports_avatars() {
            return Place::Guest;
        }
        let Some((key, there)) = self.account_picture().filter(|_| self.giving.is_none()) else { return Place::Shown };
        match avatar::step(settings.avatar.as_ref(), settings.given.get(&key), there.as_deref()) {
            Step::Other => Place::Other,
            _ => Place::Shown,
        }
    }

    /// Wear the face that the settings have, and see those of the others. Everybody sees it at once, where the server
    /// knows of drawn faces.
    pub fn wear_avatar(&mut self, settings: &Settings) {
        let me = self.users.get(&self.me);
        let photo = self.client.kind == ServerKind::TeamSpeak && self.faces.has(me.and_then(|u| u.uid.as_deref()));
        let other = photo || self.place(settings) == avatar_ui::Place::Other;
        let mine = settings.avatar.clone().filter(|_| !other);
        // Before the server says who has which picture, we don't know whether ours is a photo.
        if self.client.supports_avatars() && self.faces.of_account("").is_some() && self.told.as_ref() != Some(&mine) {
            self.client.set_avatar(mine.clone().map(String::from));
            self.told = Some(mine.clone());
        }
        let key = |u: &UserInfo| u.uid.clone().unwrap_or_else(|| text::same_name(&u.name));
        let theirs = self.drawn.iter().filter(|(id, _)| **id != self.me).filter_map(|(id, a)| Some((key(self.users.get(id)?), a.clone())));
        let ours = me.zip(mine).map(|(u, a)| (key(u), a));
        self.faces.draw(theirs.chain(ours).collect());
    }

    /// Have the server show the face that the settings have. With `replace` also instead of a picture that we chose
    /// here. True when the settings are to be saved.
    pub fn give_avatar(&mut self, settings: &mut Settings, replace: bool, ctx: &eframe::egui::Context) -> bool {
        /// Servers take one every 5 seconds.
        const PAUSE: Duration = Duration::from_secs(6);
        let Some((key, there)) = self.account_picture() else { return false };
        if let Some((given, rx)) = &self.giving {
            let Some(end) = rx.try_iter().find(|t| t.finished) else { return false };
            let given = given.clone();
            self.giving = None;
            if let Some(e) = end.error {
                self.system(self.my_channel(), trf("The picture was not changed: {}", &[&problem(&e)]));
                self.gave.1 = Some(given.avatar);
                return false;
            }
            // The news of it may come a moment later, on another connection.
            if let Some(uid) = self.users.get(&self.me).and_then(|u| u.uid.clone()) {
                self.faces.changed(uid, Some(given.picture.clone()));
            }
            settings.given.insert(key, given);
            return true;
        }
        match avatar::step(settings.avatar.as_ref(), settings.given.get(&key), there.as_deref()) {
            Step::Nothing => return false,
            Step::Other if !replace => return false,
            Step::Remove => {
                if let Some(me) = self.users.get(&self.me) {
                    self.client.manage(Manage::DropLook(Look::Person(me.name.clone())));
                }
                settings.given.remove(&key);
                return true;
            }
            Step::Give | Step::Other => {}
        }
        let Some(avatar) = settings.avatar.clone().filter(|a| replace || self.gave.1.as_ref() != Some(a)) else { return false };
        if let Some(left) = self.gave.0.and_then(|at| PAUSE.checked_sub(at.elapsed())) {
            ctx.request_repaint_after(left);
            return false;
        }
        let Some((picture, name)) = avatar.png().zip(self.users.get(&self.me).map(|u| u.name.clone())) else { return false };
        let ctx = ctx.clone();
        self.gave = (Some(Instant::now()), None);
        let given = Given { avatar, picture: pictures::name(&picture) };
        self.giving = Some((given, self.client.set_look(&Look::Person(name), move || Ok(picture), move || crate::wake_app(&ctx))));
        false
    }

    fn save_line(&mut self, place: Option<Place>, from: &str, uid: &Option<String>, text: &str, ts_ms: u64) {
        if let (Some(archive), Some(place)) = (&mut self.archive, place) {
            archive.add(archive::Line { place, from: from.into(), text: text.into(), ts_ms, uid: uid.clone() });
        }
    }

    /// The saved chats are to be deleted, and with them those on the screen.
    pub fn forget_chats(&mut self) {
        if let Some(archive) = &mut self.archive {
            archive.forget();
            self.chat.clear();
            self.talks.iter_mut().for_each(|t| t.lines.clear());
            self.reply = None;
        }
    }

    fn apply_volumes(&self) {
        let volume = |u: &UserInfo| match self.blocks(u.id) {
            true => Some((u.id, 0.0)),
            false => self.volumes.get(&u.name).map(|v| (u.id, *v)),
        };
        self.client.set_volumes(self.users.values().filter_map(volume).collect());
    }

    pub fn blocks(&self, user: UserId) -> bool {
        user != self.me && self.users.get(&user).is_some_and(|u| self.blocked.has(u.uid.as_deref(), &u.name))
    }

    /// Hear and read nothing of somebody from now on, or everything again.
    pub fn block(&mut self, uid: Option<&str>, name: &str, on: bool) {
        self.blocking.push((self.blocked.key(uid, name), name.to_string(), on));
        if let Some(i) = self.talk.filter(|_| on) {
            let t = &self.talks[i];
            if self.blocked.key(t.uid.as_deref(), &t.name) == self.blocked.key(uid, name) {
                self.close_talk(i);
            }
        }
    }

    /// Whom the settings say we block on this server.
    pub fn set_blocked(&mut self, list: Option<&BlockList>) {
        if list.map_or(!self.blocked.list.is_empty(), |l| *l != self.blocked.list) {
            self.blocked.list = list.cloned().unwrap_or_default();
            self.apply_volumes();
        }
    }

    /// Whether we wrote a message.
    pub fn wrote(&self, l: &ChatLine) -> bool {
        l.kept.as_ref().is_some_and(|k| k.ours) || self.users.get(&self.me).is_some_and(|me| me.name == l.from)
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
        (self.talk, self.reply) = (None, None);
        self.stop_editing();
        self.client.join_channel(channel, self.passwords.get(&channel).cloned());
    }

    /// Whether the password of a channel was typed before, during this connection.
    pub fn knows_password(&self, channel: ChannelId) -> bool {
        self.passwords.contains_key(&channel)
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
            _ => {}
        }
    }

    /// Show somebody's picture large.
    pub fn view(&mut self, picture: Source) {
        self.pictures.ask(picture.clone());
        self.viewing = Some((picture, None));
    }

    /// The talk with somebody, a new one if there is none yet.
    pub fn talk_with(&mut self, user: UserId, name: &str) -> usize {
        let uid = self.users.get(&user).and_then(|u| u.uid.clone());
        let back = |t: &Talk| t.user.is_none() && t.uid.is_some() && t.uid == uid;
        if let Some(i) = self.talks.iter().position(|t| t.user == Some(user) || back(t)) {
            (self.talks[i].user, self.talks[i].name) = (Some(user), name.to_string());
            return i;
        }
        let old: Vec<ChatLine> = match (&self.archive, &uid) {
            (Some(archive), Some(uid)) => archive.of(&Place::Person(uid.clone())).map(from_archive).collect(),
            _ => Vec::new(),
        };
        let lines = old.into_iter().map(|l| self.numbered(l)).collect();
        self.talks.push(Talk { user: Some(user), uid, name: name.to_string(), lines, unread: 0, input: String::new() });
        self.talks.len() - 1
    }

    /// Nobody should hear a room whose owner has left, so this mutes too.
    pub fn go_away(&mut self) {
        self.muted_before = Some(self.client.muted());
        self.client.set_muted(true);
        self.client.set_away(Some(self.away_text.trim().to_string()));
    }

    pub fn come_back(&mut self) {
        self.client.set_away(None);
        if let Some(muted) = self.muted_before.take() {
            self.client.set_muted(muted);
        }
    }

    /// An invite to the channel we are in.
    pub fn invite(&self) -> Invite {
        Invite { address: self.address.clone(), channel: Some(self.my_channel()), name: self.title.clone(), ..Default::default() }
    }

    /// Change a message of ours: its text goes into the box.
    pub fn edit(&mut self, id: LineId, raw: String) {
        self.stop_editing();
        let before = std::mem::replace(&mut self.input, raw.clone());
        self.editing = Some(Editing { id, raw, before });
        self.reply = None;
        self.focus_composer = true;
    }

    /// What was in the box before comes back.
    pub fn stop_editing(&mut self) {
        if let Some(e) = self.editing.take() {
            self.input = e.before;
        }
    }

    /// The change is done.
    pub fn save_edit(&mut self, text: String) {
        if let Some(e) = &self.editing {
            if text != e.raw {
                self.client.edit_line(e.id, text);
            }
        }
        self.stop_editing();
    }

    /// Show an old message with those around it, wherever it is.
    pub fn look_at(&mut self, id: LineId) {
        self.looking_for = Some(id);
        self.client.look_around(id);
    }

    /// Whether we may delete what others wrote and shared.
    pub fn moderates(&self) -> bool {
        self.client.supports_changes() && self.my_role() >= Role::Moderator
    }

    /// Who shared a file.
    pub fn sharer(&self, f: &FileInfo) -> String {
        self.shared.get(&f.id).map_or_else(|| self.name(f.from), |(by, _)| by.clone())
    }

    pub fn may_drop(&self, f: &FileInfo) -> bool {
        self.moderates() || self.shared.get(&f.id).is_some_and(|(_, ours)| *ours)
    }

    pub fn open_talk(&mut self, i: usize) {
        self.stop_editing();
        self.reply = None;
        self.talks[i].unread = 0;
        self.talk = Some(i);
        // On a phone the keyboard would cover what was written.
        self.focus_composer = !cfg!(target_os = "android");
    }

    pub fn close_talk(&mut self, i: usize) {
        self.reply = None;
        self.talks.remove(i);
        self.talk = match self.talk {
            Some(open) if open == i => None,
            Some(open) if open > i => Some(open - 1),
            open => open,
        };
    }

    fn add_to_talk(&mut self, i: usize, line: ChatLine, theirs: bool) {
        let line = self.numbered(line);
        add_line(&mut self.talks[i].lines, line);
        if theirs {
            self.client.cue(Cue::Called);
            self.talks[i].unread += usize::from(self.talk != Some(i));
        }
    }

    pub fn name(&self, id: UserId) -> String {
        self.users.get(&id).map_or_else(|| format!("#{id}"), |u| u.name.clone())
    }

    pub fn my_role(&self) -> Role {
        self.users.get(&self.me).map_or(Role::Guest, |u| u.role)
    }

    /// Whether everyone comes into this channel first. On TeamSpeak we don't know.
    pub fn is_start(&self, channel: ChannelId) -> bool {
        self.client.kind == ServerKind::Dusk && self.channels.first().is_some_and(|c| c.id == channel)
    }

    /// How many messages of others came into the chat of our channel since it was on the screen.
    pub fn not_read(&mut self) -> usize {
        let ours = self.my_channel();
        let lines = self.chat.get(&ours).map_or(&[][..], |l| l);
        if self.read.0 != ours {
            let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |t| t.as_millis() as u64);
            self.read = (ours, lines.last().map_or(0, |l| l.ts_ms).max(now));
        }
        let me = self.users.get(&self.me).map_or("", |u| u.name.as_str());
        lines.iter().rev().take_while(|l| l.ts_ms > self.read.1).filter(|l| !l.system && l.from != me && !self.blocked.has(l.uid.as_deref(), &l.from)).count()
    }

    /// The chat is on the screen.
    pub fn read_all(&mut self) {
        let ours = self.my_channel();
        if self.talk.is_none() {
            self.read = (ours, self.chat.get(&ours).and_then(|l| l.last()).map_or(0, |l| l.ts_ms));
        }
    }

    pub fn my_channel(&self) -> ChannelId {
        self.users.get(&self.me).map_or(0, |u| u.channel)
    }

    fn push(&mut self, ch: ChannelId, from: String, text: String, ts_ms: u64, system: bool) {
        self.push_line(ch, ChatLine::new(from, &text, ts_ms, system));
    }

    fn push_line(&mut self, ch: ChannelId, line: ChatLine) {
        let line = self.numbered(line);
        add_line(self.chat.entry(ch).or_default(), line);
    }

    fn numbered(&mut self, line: ChatLine) -> ChatLine {
        self.next_line += 1;
        let mut line = ChatLine { id: self.next_line, ..line };
        if self.client.kind == ServerKind::Dusk && !line.system {
            line.uid = Some(text::same_name(&line.from));
        }
        // Anybody can write a link to a file on some other server.
        if let Some(file) = line.file.take_if(|f| !self.client.has_file(f)) {
            line.more.clear();
            if line.text.is_empty() {
                (line.text, line.spans) = (file.name.clone(), Text::plain(&file.name).spans);
            }
        }
        line
    }

    fn system(&mut self, ch: ChannelId, text: String) {
        self.push(ch, String::new(), text, now_ms(), true);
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
        let places = if self.directions { places(&self.users, self.me) } else { HashMap::new() };
        if places != self.places {
            self.client.set_places(places.clone());
            self.places = places;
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
                (m.now.finished, m.now.error, m.ended) = (true, upd.error, Some(Instant::now()));
            }
        }
        let mut failed = Vec::new();
        self.setting.retain(|rx| {
            let end = rx.try_iter().find(|t| t.finished);
            end.is_none_or(|t| {
                failed.extend(t.error);
                false
            })
        });
        for e in failed {
            self.system(self.my_channel(), trf("The picture was not changed: {}", &[&problem(&e)]));
        }
        // What we sent shows up in the chat. A download is mentioned for a moment, which Android does
        // itself, and failures stay until dismissed.
        let mention = |m: &Moving| !m.now.upload && !cfg!(target_os = "android") && m.ended.is_some_and(|at| at.elapsed() < SAVED);
        self.transfers.retain(|m| !m.now.finished || m.now.error.is_some() || mention(m));
    }

    pub fn upload(&mut self, path: PathBuf, wake: impl Fn() + Send + Sync + 'static) {
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let now = Transfer { name, upload: true, done: 0, total: 0, finished: false, error: None };
        let progress = self.client.upload_file(path.clone(), wake);
        self.transfers.push(Moving { progress, now, after: Some(Box::new(move |_| if crate::paste::is_ours(&path) { _ = std::fs::remove_file(path) } else { files::sent(path) })), ended: None });
    }

    pub fn download(&mut self, f: FileInfo, to: files::Place, wake: impl Fn() + Send + Sync + 'static) {
        let now = Transfer { name: f.name.clone(), upload: false, done: 0, total: f.size, finished: false, error: None };
        let progress = self.client.download_file(f, to.path.clone(), u64::MAX, wake);
        self.transfers.push(Moving { progress, now, after: Some(Box::new(move |complete| to.done(complete))), ended: None });
    }

    fn apply(&mut self, ev: Event) {
        match ev {
            Event::Snapshot { me, channels, users } => {
                self.me = me;
                // On DuskHope the server says it again behind this.
                self.drawn.clear();
                self.told = None;
                self.snapshot(channels, users);
            }
            Event::Reconnected => {
                // The server lists everyone again: not news.
                self.started = Instant::now();
                // A DuskHope server may let us go on as if nothing was: the snapshot tells who is still there.
                if self.client.kind == ServerKind::TeamSpeak {
                    self.talks.iter_mut().for_each(|t| t.user = None);
                }
                self.client.cue(Cue::Entered);
                self.faces.reconnected();
                self.told = None;
                self.video.reconnected();
                self.player.reset();
                self.system(self.my_channel(), tr("Connected again").into());
            }
            Event::UserJoined(u) => {
                self.system(u.channel, trf("{} connected", &[&u.name]));
                if u.channel == self.my_channel() {
                    self.client.cue(Cue::Joined);
                    self.news.push(News::Joined { name: u.name.clone() });
                }
                self.users.insert(u.id, u);
                self.identify();
            }
            Event::UserLeft(id) => {
                self.drawn.remove(&id);
                self.talks.iter_mut().filter(|t| t.user == Some(id)).for_each(|t| t.user = None);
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
                    self.stop_editing();
                    self.past = None;
                    self.client.cue(Cue::Entered);
                    self.video.moved();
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
                if from != self.me && !self.blocks(from) {
                    self.news.push(News::Message { from: name.clone(), text: gist(&text) });
                }
                let seen = self.seen.entry(channel).or_default();
                *seen = ts_ms.max(*seen);
                let uid = self.users.get(&from).and_then(|u| u.uid.clone());
                self.save_line(Some(Place::Channel(channel)), &name, &uid, &text, ts_ms);
                self.push_line(channel, ChatLine { uid, ..ChatLine::new(name, &text, ts_ms, false) });
            }
            Event::Private { with, from, .. } if from != self.me && self.blocks(with) => {}
            Event::Poked { from, .. } if self.blocks(from) => {}
            Event::Private { with, name, from, text, ts_ms } => {
                let i = self.talk_with(with, &name);
                let theirs = from != self.me;
                if theirs {
                    self.news.push(News::Message { from: name.clone(), text: gist(&text) });
                }
                let uid = self.users.get(&from).and_then(|u| u.uid.clone());
                let from = if theirs { name } else { self.name(self.me) };
                self.save_line(self.talks[i].uid.clone().map(Place::Person), &from, &uid, &text, ts_ms);
                self.add_to_talk(i, ChatLine { uid, ..ChatLine::new(from, &text, ts_ms, false) }, theirs);
            }
            Event::Poked { from, name, text } => {
                let i = self.talk_with(from, &name);
                self.news.push(News::Poked { from: name.clone(), text: text.clone() });
                let line = if text.is_empty() { trf("{} poked you", &[&name]) } else { trf("{} poked you: {}", &[&name, &text]) };
                self.add_to_talk(i, ChatLine::new(String::new(), &line, now_ms(), true), true);
            }
            Event::PasswordNeeded { channel, wrong } => {
                self.passwords.remove(&channel);
                self.ask(Question::ChannelPassword { channel, wrong });
            }
            Event::FileShared(f) => {
                let line = ChatLine::of_file(self.name(f.from), f.clone(), now_ms());
                if f.from != self.me && f.channel == self.my_channel() && !self.blocks(f.from) {
                    self.news.push(News::Message { from: line.from.clone(), text: f.name.clone() });
                }
                self.push_line(f.channel, line);
                self.files.push(f);
            }
            Event::Said { from, channel, line } => {
                let gist = line.file.as_ref().map_or_else(|| gist(&line.text), |f| f.name.clone());
                if from != self.me && channel == self.my_channel() && !self.blocks(from) {
                    self.news.push(News::Message { from: line.from.clone(), text: gist });
                }
                if let Some(f) = &line.file {
                    self.shared.insert(f.id, (line.from.clone(), line.ours));
                    self.files.push(f.clone());
                }
                self.push_line(channel, ChatLine::kept(line));
            }
            Event::Lines { channel, lines } => {
                let new: Vec<ChatLine> = lines.into_iter().map(|l| self.numbered(ChatLine::kept(l))).collect();
                take_in(self.chat.entry(channel).or_default(), new);
                self.search.forget();
            }
            Event::Changed { channel, id, change } => {
                if change == Change::Gone && self.editing.as_ref().is_some_and(|e| e.id == id) {
                    self.stop_editing();
                }
                let past = self.past.iter_mut().filter(|p| p.channel == channel).map(|p| &mut p.lines);
                past.chain(self.chat.get_mut(&channel)).for_each(|lines| apply_change(lines, id, &change));
                self.search.changed(id, &change);
            }
            Event::Found { text, lines, more } => {
                let lines = lines.into_iter().map(|l| self.numbered(ChatLine::kept(l))).collect();
                self.search.found(&text, lines, more);
            }
            Event::Around { id, lines } => {
                if self.looking_for.take_if(|l| *l == id).is_none() {
                    return;
                }
                let lines: Vec<ChatLine> = lines.into_iter().map(|l| self.numbered(ChatLine::kept(l))).collect();
                match lines.iter().find(|l| l.server_id() == Some(id)).map(|l| l.id) {
                    Some(line) => {
                        self.past = Some(Past { channel: self.my_channel(), lines });
                        self.search.go(line);
                    }
                    None => self.search.changed(id, &Change::Gone),
                }
            }
            Event::SharedFiles(files) => {
                self.shared = files.iter().map(|f| (f.file.id, (f.by.clone(), f.ours))).collect();
                (self.files, self.no_files) = (files.into_iter().map(|f| f.file).collect(), None);
            }
            Event::FilesGone(ids) => {
                self.files.retain(|f| !ids.contains(&f.id));
                self.shared.retain(|id, _| !ids.contains(id));
            }
            Event::UserAway { user, away } => {
                if let Some(u) = self.users.get_mut(&user) {
                    u.away = away;
                }
            }
            Event::UserAvatar { user, avatar } => {
                // A newer app may know parts that we don't.
                match avatar.and_then(|code| code.parse().ok()) {
                    Some(a) => _ = self.drawn.insert(user, a),
                    None => _ = self.drawn.remove(&user),
                }
            }
            Event::UserMuted { user, muted } => {
                if let Some(u) = self.users.get_mut(&user) {
                    u.muted = muted;
                }
            }
            Event::History { channel, lines } => {
                let seen = self.seen.entry(channel).or_default();
                let (new, last) = (unknown(self.chat.get(&channel).map_or(&[], |l| l), lines, *seen), seen);
                *last = new.iter().filter(|l| l.file.is_none()).map(|l| l.ts_ms).fold(*last, u64::max);
                let new: Vec<ChatLine> = new.into_iter().map(|l| self.numbered(l)).collect();
                let lines = self.chat.entry(channel).or_default();
                lines.extend(new);
                lines.sort_by_key(|l| l.ts_ms);
                lines.drain(..lines.len().saturating_sub(MAX_LINES));
            }
            Event::Rtt(d) => self.rtt_ms = Some(d.as_secs_f32() * 1000.0),
            Event::ServerError(e) => {
                self.search.refused();
                self.system(self.my_channel(), trf("Server: {}", &[&problem(&e)]));
            }
            Event::Disconnected(r) => {
                self.news.push(News::Disconnected);
                self.disconnected = Some(trf("Disconnected: {}", &[&problem(&r)]));
            }
            Event::Removed { by, reason, banned } => {
                self.news.push(News::Disconnected);
                let mut why = if banned { trf("{} banned you from this server", &[&by]) } else { trf("{} kicked you from this server", &[&by]) };
                if !reason.is_empty() {
                    why += &format!(": {reason}");
                }
                self.disconnected = Some(why);
            }
            Event::Files(files) => (self.files, self.no_files) = (files, None),
            Event::NoFiles(why) => (self.files, self.no_files) = (Vec::new(), Some(why)),
            Event::Channels(channels) => {
                self.channels = channels;
                self.set_up();
            }
            Event::SetUps(all) => {
                self.setups = all;
                self.set_up();
            }
            Event::Looks { people, banner } => {
                self.faces.accounts(format!("dusk {}", self.address), people.into_iter().map(|(name, hash)| (text::same_name(&name), hash)));
                self.new_banner(banner);
            }
            Event::LookChanged { what: Look::Person(name), picture } => self.faces.changed(text::same_name(&name), picture),
            Event::LookChanged { what: Look::Banner, picture } => self.new_banner(picture),
            Event::LookChanged { what: Look::Server, picture } => self.picture = Some(picture),
            Event::LookChanged { .. } => {}
            Event::UserDj { user, dj } => {
                if let Some(u) = self.users.get_mut(&user) {
                    u.dj = dj;
                }
            }
            Event::Djs(all) => self.player.djs = all,
            Event::Music(m) => self.player.told(m),
            Event::MusicShelf(shelf) => self.player.shelf(shelf),
            Event::SongsFound { text, songs } => self.player.found(&text, songs),
            Event::UserRole { user, role } => {
                if let Some(u) = self.users.get_mut(&user) {
                    u.role = role;
                }
                self.identify();
            }
            Event::SecretSet(r) => {
                let r = r.map_err(|e| problem(&e));
                if self.account.made {
                    if let Some(key) = self.key.account(r.clone()) {
                        self.client.use_privilege_key(key);
                    }
                }
                self.new_secret = self.account.answer(r);
            }
            Event::People { accounts, bans } => self.people = Some((accounts, bans)),
            Event::Reports(all) => {
                let newest = all.iter().map(|r| r.id).max().unwrap_or(0);
                if newest > self.last_report {
                    self.last_report = newest;
                    self.system(self.my_channel(), trf("Open reports: {}. They are under Account, in “Members and bans”.", &[&all.len().to_string()]));
                }
                self.reports = all;
            }
            Event::Reported(r) => {
                let text = match r {
                    Ok(()) => tr("It was reported to those who look after this server.").to_string(),
                    Err(e) => trf("It was not reported: {}", &[&problem(&e)]),
                };
                if self.ask.is_some() {
                    self.system(self.my_channel(), text);
                } else {
                    self.ask(Question::Told(text));
                }
            }
            Event::AccountDropped => {
                self.account_gone = true;
                self.account = Default::default();
                self.reports.clear();
                self.ask(Question::Told(tr("Your account on this server is deleted, with the messages and files that you sent with it. You are a guest now.").into()));
            }
            Event::Bans(r) => self.bans.listed(r),
            Event::BanLifted(r) => self.bans.lifted(r),
            Event::PrivilegeKey(r) => {
                if let Some(secret) = self.key.answer(r) {
                    self.client.set_secret(secret.clone());
                    self.account.make(secret);
                }
            }
            Event::Transfer(_) => {}
            Event::Facts(f) => self.facts = Some(f),
            Event::ServerName(name) => {
                self.server_name.clone_from(&name);
                self.named = Some(name);
            }
            Event::ShareStarted(_) | Event::ShareEnded(_) => crate::video_ui::news(&mut self.video, &ev),
        }
    }

    fn new_banner(&mut self, banner: Option<String>) {
        if let Some(hash) = &banner {
            self.pictures.ask(Source::Banner(hash.clone()));
        }
        self.banner = banner;
    }

    fn set_up(&mut self) {
        for c in &mut self.channels {
            let setup = self.setups.iter().find(|s| s.channel == c.id);
            (c.quality, c.idle) = setup.map_or_else(Default::default, |s| (s.quality, s.idle));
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
        notes.extend(crate::signs::notes(&self.users, &new, self.me, self.client.rights().let_speak));
        let dusk = self.client.kind == ServerKind::Dusk;
        for t in &mut self.talks {
            // After a restart somebody else may have the number.
            if dusk && t.user.is_some_and(|id| new.get(&id).is_none_or(|u| u.name != t.name)) {
                t.user = None;
            }
            // Some, like the server's bots, never show up in the list.
            if t.user.is_some_and(|id| self.users.contains_key(&id) && !new.contains_key(&id)) {
                t.user = None;
            }
            if t.user.is_none() && t.uid.is_some() {
                t.user = new.values().find(|u| u.uid == t.uid).map(|u| u.id);
            }
        }
        self.faces.note(&new);
        self.users = new;
        self.channels = channels;
        self.identify();
        self.set_up();
        for (ch, text) in notes {
            self.system(ch, text);
        }
        if let Some(cue) = cue {
            self.client.cue(cue);
        }
    }
}

fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

/// The part of a channel's history that we don't have yet. `seen`: the time of our newest message.
fn unknown(have: &[ChatLine], history: Vec<OldLine>, seen: u64) -> Vec<ChatLine> {
    let new = history.into_iter().filter(|l| match &l.file {
        Some(f) => !have.iter().any(|h| h.file.as_ref().is_some_and(|h| h.id == f.id)),
        None => l.ts_ms > seen,
    });
    new.map(|l| match l.file {
        Some(f) => ChatLine::of_file(l.from, f, l.ts_ms),
        None => ChatLine::new(l.from, &l.text, l.ts_ms, false),
    })
    .collect()
}

/// The newest messages of a channel as the server has them. What we have from that time on and it does not,
/// was deleted while we were away.
fn take_in(have: &mut Vec<ChatLine>, new: Vec<ChatLine>) {
    let first = new.first().map_or((0, 0), |l| (l.server_id().unwrap_or(0), l.ts_ms));
    let known: HashMap<LineId, u64> = have.iter().filter_map(|l| Some((l.server_id()?, l.id))).collect();
    let none = new.is_empty();
    have.retain(|l| match l.server_id() {
        Some(id) => !none && id < first.0,
        // From before the server could do this.
        None => l.system || none || l.ts_ms < first.1,
    });
    // Those that were there keep their number, and so their place on the screen.
    have.extend(new.into_iter().map(|l| ChatLine { id: l.server_id().and_then(|id| known.get(&id)).copied().unwrap_or(l.id), ..l }));
    have.sort_by_key(|l| l.ts_ms);
    have.drain(..have.len().saturating_sub(MAX_LINES));
}

fn apply_change(lines: &mut Vec<ChatLine>, id: LineId, change: &Change) {
    let Some(at) = lines.iter().position(|l| l.server_id() == Some(id)) else { return };
    let l = &mut lines[at];
    l.height = None;
    match (change, &mut l.kept) {
        (Change::Gone, _) => _ = lines.remove(at),
        (Change::Reactions(all), Some(kept)) => kept.reactions.clone_from(all),
        (Change::Text(text), Some(_)) => {
            let new = ChatLine::new(std::mem::take(&mut l.from), text, l.ts_ms, false);
            let kept = l.kept.take().map(|k| Kept { raw: text.clone(), edited: true, ..k });
            *l = ChatLine { id: l.id, uid: l.uid.take(), kept, ..new };
        }
        _ => {}
    }
}

fn from_archive(l: &archive::Line) -> ChatLine {
    ChatLine { uid: l.uid.clone(), ..ChatLine::new(l.from.clone(), &l.text, l.ts_ms, false) }
}

fn add_line(lines: &mut Vec<ChatLine>, line: ChatLine) {
    if lines.len() >= MAX_LINES {
        lines.drain(..MAX_LINES / 10);
    }
    lines.push(line);
}

/// The same name as far as servers are concerned.
pub fn same_name(a: &str, b: &str) -> bool {
    a.trim().to_lowercase() == b.trim().to_lowercase()
}

/// Everybody else in our channel next to each other in front of us, from -1 (left) to 1 (right).
fn places(users: &Users, me: UserId) -> HashMap<UserId, f32> {
    let Some(here) = users.get(&me).map(|u| u.channel) else { return HashMap::new() };
    let mut ids: Vec<UserId> = users.values().filter(|u| u.id != me && u.channel == here).map(|u| u.id).collect();
    ids.sort_unstable();
    let width = match ids.len() {
        0 | 1 => 0.0,
        2 => 0.5,
        _ => 0.8,
    };
    let step = 2.0 * width / (ids.len().max(2) - 1) as f32;
    ids.into_iter().enumerate().map(|(i, id)| (id, i as f32 * step - width)).collect()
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
            list.iter().map(|&(id, channel)| (id, UserInfo { id, name: id.to_string(), channel, ..Default::default() })).collect()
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
    fn everyone_has_a_place() {
        let users = |n: u32| -> Users { (1..=n).map(|id| (id, UserInfo { id, channel: 5, ..Default::default() })).collect() };
        let sorted = |n| {
            let mut p: Vec<_> = places(&users(n), 1).into_iter().collect();
            p.sort_by_key(|(id, _)| *id);
            p.into_iter().map(|(_, at)| (at * 10.0).round() as i32).collect::<Vec<_>>()
        };
        assert_eq!((sorted(1), sorted(2), sorted(3), sorted(4), sorted(6)), (vec![], vec![0], vec![-5, 5], vec![-8, 0, 8], vec![-8, -4, 0, 4, 8]));
        let mut some = users(3);
        some.get_mut(&3).unwrap().channel = 6;
        assert_eq!(places(&some, 1), [(2, 0.0)].into());
    }

    #[test]
    fn history_adds_only_what_is_new() {
        let file = |id, name: &str| FileInfo { id, name: name.into(), size: 1, from: 7, channel: 0 };
        let old = |text: &str, ts_ms, file| OldLine { from: "ali".into(), text: text.into(), ts_ms, file };
        let have = vec![ChatLine::new("ali".into(), "one", 10, false), ChatLine::of_file("ali".into(), file(1, "a.png"), 11)];
        let history = vec![
            old("one", 10, None),
            old("", 11, Some(file(1, "a.png"))),
            old("> sara: hi\ntwo https://a.com", 12, None),
            old("", 9, Some(file(2, "b.zip"))),
        ];
        let new = unknown(&have, history, 10);
        let got: Vec<_> = new.iter().map(|l| (l.from.as_str(), l.text.as_str(), l.system)).collect();
        assert_eq!(got, [("ali", "two https://a.com", false), ("ali", "", false)]);
        assert_eq!(new[1].file, Some(file(2, "b.zip")));
        assert_eq!((new[0].quote.as_ref().unwrap().text.as_str(), new[0].link.as_deref()), ("hi", Some("https://a.com")));
    }

    #[test]
    fn follows_what_the_server_has() {
        let line = |id: LineId, text: &str| Line { id, from: "ali".into(), text: text.into(), ts_ms: id * 10, file: None, ours: true, edited: false, reactions: vec![] };
        let numbered = |id, l| ChatLine { id, ..ChatLine::kept(l) };
        let mut have = vec![numbered(1, line(1, "one")), numbered(2, line(2, "two")), ChatLine { id: 3, ..ChatLine::new(String::new(), "ali connected", 25, true) }, numbered(4, line(3, "three"))];
        take_in(&mut have, vec![numbered(5, line(2, "TWO")), numbered(6, line(4, "four"))]);
        let all = |have: &[ChatLine]| have.iter().map(|l| (l.id, l.text.clone())).collect::<Vec<_>>();
        assert_eq!(all(&have), [(1, "one".into()), (2, "TWO".into()), (3, "ali connected".into()), (6, "four".into())]);
        apply_change(&mut have, 2, &Change::Text("> sara: hi\n**bold**".into()));
        let kept = have[1].kept.as_ref().unwrap();
        assert_eq!((have[1].text.as_str(), have[1].quote.is_some(), kept.edited, kept.raw.as_str()), ("bold", true, true, "> sara: hi\n**bold**"));
        apply_change(&mut have, 1, &Change::Gone);
        apply_change(&mut have, 99, &Change::Gone);
        assert_eq!(all(&have).len(), 3);
        // Everything was deleted.
        take_in(&mut have, vec![]);
        assert_eq!(all(&have), [(3, "ali connected".into())]);
    }

    #[test]
    fn files_on_teamspeak_are_files_not_links() {
        let link = "[URL=ts3file://h?port=9987&serverUID=x=&channel=5&path=/&filename=a%20b.zip&isDir=0&size=7]a b.zip[/URL]";
        let l = ChatLine::new("ali".into(), link, 1, false);
        assert_eq!((l.text.as_str(), l.link, l.file.map(|f| (f.name, f.size))), ("", None, Some(("a b.zip".into(), 7))));
        let l = ChatLine::new("ali".into(), &format!("بیا {link} و {link}"), 1, false);
        assert_eq!((l.text.as_str(), l.file.is_some(), l.more.len()), ("بیا a b.zip و a b.zip", true, 1));
        assert_eq!((gist(link), gist("> a: b\nc")), ("a b.zip".into(), "c".into()));
        assert!(ChatLine::new(String::new(), link, 1, true).file.is_none());
    }

    #[test]
    fn spacer_channels() {
        let look = |name: &str, depth| {
            let c = ChannelNode { id: 1, name: name.into(), depth, ..Default::default() };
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
