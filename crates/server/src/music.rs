//! The music bot: a session like those of people, but without a connection. Everybody in its channel hears it as they
//! hear each other, also those with an older app. It has a thread of its own, which does nothing while there is no bot.

use std::{
    collections::HashSet,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicUsize, Ordering},
        mpsc::{Receiver, RecvTimeoutError, Sender},
        Arc,
    },
    time::{Duration, Instant},
};

use audiopus::{coder::Encoder, Application, Bitrate, Channels, SampleRate, Signal};
use duskhope_protocol::{
    music::{Ask, ListInfo, Music, Phase, Repeat, Shelf, Song, SongId, Source, Wanted, MAX_LISTS, MAX_SONGS},
    voice::{Frames, Wish},
    ChannelId, ServerMsg, FRAME_SAMPLES, MAX_CHAT_LEN, MAX_NAME_LEN,
};
use serde::{Deserialize, Serialize};

use crate::{
    decode::{tidy, About, Fetched, Next, Stream, Tape},
    fetch::{self, Home, No, Order, Report, Said},
    state::{Session, State},
    tls::write_private,
    udp::{Outgoing, Port},
    voice,
};

/// Its name in the channel. The bot that VoiceTeam sends to TeamSpeak servers has the same.
pub const NAME: &str = "VoiceTeam Music";

const FRAME: Duration = Duration::from_millis(20);
const BITRATE: i32 = 96_000;
/// For those with a slow connection, who also get so many frames in one packet.
const LIGHT_BITRATE: i32 = 16_000;
const LIGHT_FRAMES: usize = 3;
/// Further behind than this, it goes on from now and does not hurry.
const LATE: Duration = Duration::from_millis(200);
/// Without music for so long, it leaves.
const IDLE: Duration = Duration::from_secs(20 * 60);
/// A song that says nothing for so long is broken.
const STUCK: Duration = Duration::from_secs(15);
/// So many songs that fail one after the other end it.
const FAILURES: usize = 5;
/// Further into a song than this, "back" means its start.
const RESTART: u32 = 3000;
/// Searches at the same time.
const SEARCHES: usize = 3;
const FULL: &str = "the queue is full";
/// The longest that a short sound may be, in frames.
const CLIP: u32 = 30 * 50;
/// The website forgets a bot that it hears nothing of for longer.
const NEWS: Duration = Duration::from_secs(20);

pub enum Msg {
    Ask(Arc<Session>, Ask),
    /// A song, or another place in it, can begin. Numbered, as something else may be wanted by now.
    Ready(u64, Result<(Tape, Stream, About), String>),
    /// Whether this server has music, as VoiceTeam says.
    Allowed(bool),
    /// From the owner, on the website.
    Order(Order),
    /// Written in a channel, and it may be for the bot.
    Said(Arc<Session>, String),
    /// A short sound can begin. Numbered like the songs.
    Clip(u64, Result<(Tape, Stream), String>),
}

struct Entry {
    song: Song,
    source: Source,
    gain: Option<f32>,
}

#[derive(Clone, Serialize, Deserialize)]
struct List {
    name: String,
    songs: Vec<Wanted>,
}

/// The lists that were kept, in a file that only the server may read: addresses can be secret.
struct Lists {
    path: PathBuf,
    all: Vec<List>,
}

impl Lists {
    fn load(dir: &Path) -> Self {
        let path = dir.join("music.json");
        let all = match std::fs::read(&path) {
            Ok(json) => serde_json::from_slice(&json).unwrap_or_else(|e| {
                tracing::error!("cannot read {}: {e}", path.display());
                let _ = std::fs::rename(&path, path.with_extension("broken"));
                Vec::new()
            }),
            Err(_) => Vec::new(),
        };
        Self { path, all }
    }

    fn save(&self) {
        let new = self.path.with_extension("new");
        let done = serde_json::to_vec_pretty(&self.all).map_err(Into::into).and_then(|json| write_private(&new, &json)).and_then(|()| std::fs::rename(&new, &self.path));
        if let Err(e) = done {
            tracing::error!("cannot save {}: {e}", self.path.display());
        }
    }

    fn keep(&mut self, name: String, songs: Vec<Wanted>) -> Result<(), &'static str> {
        match self.all.iter().position(|l| l.name == name) {
            Some(i) => self.all[i].songs = songs,
            None if self.all.len() >= MAX_LISTS => return Err("this server has no room for more lists"),
            None => self.all.push(List { name, songs }),
        }
        self.all.sort_by_key(|l| l.name.to_lowercase());
        self.save();
        Ok(())
    }

    fn infos(&self) -> Vec<ListInfo> {
        self.all.iter().map(|l| ListInfo { name: l.name.clone(), songs: l.songs.len() as u32 }).collect()
    }
}

/// What is to be played, and what comes next.
#[derive(Default)]
struct Queue {
    songs: Vec<Entry>,
    now: Option<SongId>,
    repeat: Repeat,
    shuffle: bool,
    /// Those that were played, the last one at the end.
    before: Vec<SongId>,
    /// With `shuffle`, those that had their turn.
    round: HashSet<SongId>,
    last_id: SongId,
}

impl Queue {
    fn place(&self, id: SongId) -> Option<usize> {
        self.songs.iter().position(|e| e.song.id == id)
    }

    fn current(&mut self) -> Option<&mut Entry> {
        self.now.and_then(|id| self.songs.iter_mut().find(|e| e.song.id == id))
    }

    /// Adds as many as there is room for, and returns the first of them, and whether that was all.
    fn add(&mut self, songs: Vec<Wanted>, by: &str, at: usize) -> (Option<SongId>, bool) {
        let room = MAX_SONGS - self.songs.len();
        let all = songs.len() <= room;
        let mut first = None;
        for (i, w) in songs.into_iter().take(room).enumerate() {
            self.last_id += 1;
            first = first.or(Some(self.last_id));
            let song = Song { id: self.last_id, title: tidy(&w.title), artist: tidy(&w.artist), secs: w.secs, by: by.into() };
            self.songs.insert(at + i, Entry { song, source: w.source, gain: None });
        }
        (first, all)
    }

    /// `asked`: somebody wants another one, and the song did not just end.
    fn next(&mut self, asked: bool, random: impl FnOnce(usize) -> usize) -> Option<SongId> {
        if self.repeat == Repeat::One && !asked {
            return self.now;
        }
        if self.shuffle {
            self.round.extend(self.now);
            let fresh = |q: &Self| q.songs.iter().map(|e| e.song.id).filter(|id| !q.round.contains(id)).collect::<Vec<_>>();
            let mut left = fresh(self);
            if left.is_empty() && self.repeat != Repeat::Off {
                // Not the one that just ended again.
                self.round = self.now.filter(|_| self.songs.len() > 1).into_iter().collect();
                left = fresh(self);
            }
            return (!left.is_empty()).then(|| left[random(left.len())]);
        }
        let next = self.now.and_then(|id| self.place(id)).map_or(0, |i| i + 1);
        match self.songs.get(next) {
            Some(e) => Some(e.song.id),
            None if self.repeat == Repeat::Off => None,
            None => self.songs.first().map(|e| e.song.id),
        }
    }

    /// The one before, which is no longer among those that were played.
    fn back(&mut self) -> Option<SongId> {
        while let Some(id) = self.before.pop() {
            if self.place(id).is_some() {
                self.round.remove(&id);
                return Some(id);
            }
        }
        let i = self.place(self.now?)?;
        self.songs.get(i.checked_sub(1)?).map(|e| e.song.id)
    }

    fn remove(&mut self, id: SongId) {
        self.songs.retain(|e| e.song.id != id);
        self.before.retain(|b| *b != id);
        self.round.remove(&id);
    }

    fn shift(&mut self, id: SongId, before: Option<SongId>) {
        // Nothing moves when either is gone.
        let Some(from) = self.place(id).filter(|_| before != Some(id) && before.is_none_or(|b| self.place(b).is_some())) else { return };
        let entry = self.songs.remove(from);
        let to = before.and_then(|b| self.place(b)).unwrap_or(self.songs.len());
        self.songs.insert(to, entry);
    }
}

/// Sound on its way out.
struct Voice {
    enc: Encoder,
    light: Option<Encoder>,
    waiting: Vec<Vec<u8>>,
    /// The number of the last frame. It follows the clock, which is how others tell a pause from loss.
    seq: u64,
    born: Instant,
    out: Outgoing,
}

fn encoder(bitrate: i32) -> Encoder {
    let mut enc = Encoder::new(SampleRate::Hz48000, Channels::Mono, Application::Audio).expect("opus encoder");
    let _ = enc.set_bitrate(Bitrate::BitsPerSecond(bitrate));
    let _ = enc.set_signal(Signal::Music);
    let _ = enc.set_complexity(8);
    enc
}

impl Voice {
    fn new() -> Self {
        Self { enc: encoder(BITRATE), light: None, waiting: Vec::new(), seq: 0, born: Instant::now(), out: Outgoing::with_room() }
    }

    /// After a pause.
    fn again(&mut self) {
        self.seq = self.seq.max((self.born.elapsed().as_millis() / FRAME.as_millis()) as u64);
        self.waiting.clear();
    }

    fn say(&mut self, state: &State, me: &Session, port: &mut Port, pcm: &[i16; FRAME_SAMPLES]) {
        let mut buf = [0; 1275];
        self.seq += 1;
        self.out.clear();
        if let Ok(n) = self.enc.encode(pcm, &mut buf) {
            voice::speak(&state.hall, me, &Frames::new(false, self.seq, &[&buf[..n]]), &mut self.out);
        }
        let slow = state.hall.members(me.channel.load(Ordering::Relaxed)).is_some_and(|all| all.iter().any(|u| u.wish() == Wish::Light));
        if slow {
            // Behind the normal one, or that would come too late for the others.
            if let Ok(n) = self.light.get_or_insert_with(|| encoder(LIGHT_BITRATE)).encode(pcm, &mut buf) {
                self.waiting.push(buf[..n].to_vec());
            }
            if self.waiting.len() >= LIGHT_FRAMES {
                let frames: Vec<&[u8]> = self.waiting.iter().map(Vec::as_slice).collect();
                voice::speak(&state.hall, me, &Frames::new(true, self.seq, &frames), &mut self.out);
                self.waiting.clear();
            }
        } else {
            self.light = None;
            self.waiting.clear();
        }
        port.send(&self.out);
    }
}

/// The bot while it is in a channel.
struct Bot {
    me: Arc<Session>,
    queue: Queue,
    phase: Phase,
    tape: Option<Tape>,
    stream: Option<Stream>,
    /// Another place in the song is on its way.
    seeking: bool,
    /// In frames.
    at: u64,
    turn: u64,
    voice: Voice,
    /// When the next frame is due.
    due: Instant,
    /// Since when nothing plays, and since when the song that should does not say anything.
    quiet: Option<Instant>,
    stuck: Option<Instant>,
    failures: usize,
    failed: Option<(String, String)>,
    channel: ChannelId,
    /// Whether everybody here may write to it what they want.
    listen: bool,
    /// A short sound that plays now, and for how many frames at most. The song waits for its end.
    clip: Option<(Tape, Stream, u32)>,
    clips: u64,
    /// When the website heard of us.
    told: Instant,
}

impl Bot {
    fn at_ms(&self) -> u32 {
        (self.at * FRAME.as_millis() as u64) as u32
    }

    fn view(&self) -> Music {
        Music {
            user: self.me.id,
            channel: self.channel,
            phase: self.phase,
            songs: self.queue.songs.iter().map(|e| e.song.clone()).collect(),
            now: self.queue.now,
            at_ms: self.at_ms(),
            repeat: self.queue.repeat,
            shuffle: self.queue.shuffle,
            failed: self.failed.clone(),
        }
    }

    /// Whether anybody is there to hear it.
    fn heard(&self, state: &State) -> bool {
        state.hall.members(self.me.channel.load(Ordering::Relaxed)).is_some_and(|all| all.iter().any(|u| u.id != self.me.id))
    }

    fn sounds(&self) -> bool {
        self.clip.is_some() || self.phase == Phase::Playing && self.stream.is_some()
    }
}

pub struct Jukebox {
    state: Arc<State>,
    port: Port,
    /// To ourselves, for what takes a while.
    tx: Sender<Msg>,
    lists: Lists,
    home: Arc<Home>,
    allowed: bool,
    searches: Arc<AtomicUsize>,
    bot: Option<Bot>,
    /// To the website.
    news: Sender<Report>,
}

/// Music, once VoiceTeam says that this server has it.
pub fn spawn(state: Arc<State>, port: Port, dir: &Path, key: String) -> std::io::Result<Sender<Msg>> {
    let (tx, rx) = std::sync::mpsc::channel();
    Fetched::sweep(&state.files_dir);
    let home = Arc::new(Home::new(key));
    let (news, heard) = std::sync::mpsc::channel();
    let jukebox = Jukebox { news, state, port, tx: tx.clone(), lists: Lists::load(dir), home: home.clone(), allowed: false, searches: Arc::default(), bot: None };
    std::thread::Builder::new().name("music".into()).spawn(move || jukebox.run(&rx))?;
    let (to, site) = (tx.clone(), home.clone());
    std::thread::Builder::new().name("music-orders".into()).spawn(move || loop {
        let asked = Instant::now();
        let wait = match site.orders() {
            Ok(orders) if orders.is_empty() && asked.elapsed() < Duration::from_secs(1) => 1,
            Ok(orders) => {
                if orders.into_iter().any(|o| to.send(Msg::Order(o)).is_err()) {
                    return;
                }
                0
            }
            Err(_) if cfg!(debug_assertions) => 1,
            Err(No::Music) => 300,
            Err(e) => {
                tracing::debug!("VoiceTeam did not say what the owner wants: {e}");
                10
            }
        };
        std::thread::sleep(Duration::from_secs(wait));
    })?;
    let site = home.clone();
    std::thread::Builder::new().name("music-news".into()).spawn(move || {
        while let Ok(mut report) = heard.recv() {
            // Much can happen at once, and only the last of it counts. But not of what was said.
            std::thread::sleep(Duration::from_millis(200));
            for newer in heard.try_iter() {
                let said = std::mem::take(&mut report.said);
                report = newer;
                report.said.splice(0..0, said);
            }
            if let Err(e) = site.report(&report) {
                tracing::debug!("VoiceTeam does not know what the music bot does: {e}");
            }
            std::thread::sleep(Duration::from_millis(1000));
        }
    })?;
    let to = tx.clone();
    // The plan of a server can change while it runs.
    std::thread::Builder::new().name("music-plan".into()).spawn(move || loop {
        let answer = home.allows();
        if answer.is_some_and(|yes| to.send(Msg::Allowed(yes)).is_err()) {
            return;
        }
        // Without an answer it stays as it was. Tests don't wait for minutes.
        std::thread::sleep(Duration::from_secs(if cfg!(debug_assertions) { 2 } else if answer.is_some() { 300 } else { 30 }));
    })?;
    Ok(tx)
}

impl Jukebox {
    fn run(mut self, rx: &Receiver<Msg>) {
        loop {
            let msg = match &self.bot {
                None => rx.recv().map_err(|_| RecvTimeoutError::Disconnected),
                Some(b) if b.sounds() => rx.recv_timeout(b.due.saturating_duration_since(Instant::now())),
                Some(_) => rx.recv_timeout(Duration::from_millis(500)),
            };
            match msg {
                Ok(Msg::Ask(who, ask)) => self.ask(&who, ask),
                Ok(Msg::Ready(turn, song)) => self.ready(turn, song),
                Ok(Msg::Allowed(yes)) => self.allow(yes),
                Ok(Msg::Order(order)) => self.order(order),
                Ok(Msg::Said(who, text)) => self.said(&who, text),
                Ok(Msg::Clip(turn, clip)) => self.clip(turn, clip),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return,
            }
            self.tick();
        }
    }

    fn tell(&mut self) {
        self.state.set_music(self.bot.as_ref().map(Bot::view));
        self.report(Vec::new());
    }

    /// Tell the website.
    fn report(&mut self, said: Vec<Said>) {
        if let Some(b) = &mut self.bot {
            b.told = Instant::now();
        }
        let _ = self.news.send(Report { music: self.bot.as_ref().map(Bot::view), listen: self.bot.as_ref().is_some_and(|b| b.listen), said });
    }

    fn tell_shelf(&self) {
        self.state.set_shelf(self.allowed.then(|| Shelf { lists: self.lists.infos() }));
    }

    fn allow(&mut self, yes: bool) {
        if self.allowed != yes {
            tracing::info!("this server has {}", if yes { "music" } else { "no music any more" });
            self.allowed = yes;
            if yes {
                // Whatever it knows is from before we started.
                self.report(Vec::new());
            } else {
                self.off();
            }
            self.tell_shelf();
        }
    }

    fn off(&mut self) {
        if let Some(b) = self.bot.take() {
            self.state.remove_session(&b.me);
            tracing::info!("the music bot left");
            self.tell();
        }
    }

    /// Brings the bot into this channel, if there is none.
    fn on(&mut self, to: ChannelId, who: &str) -> &mut Bot {
        self.bot.get_or_insert_with(|| {
            tracing::info!("{who} called the music bot");
            let now = Instant::now();
            Bot {
                me: self.state.add_bot(NAME, to),
                queue: Queue::default(),
                phase: Phase::Idle,
                tape: None,
                stream: None,
                seeking: false,
                at: 0,
                turn: 0,
                voice: Voice::new(),
                due: now,
                quiet: Some(now),
                stuck: None,
                failures: 0,
                failed: None,
                channel: to,
                listen: false,
                clip: None,
                clips: 0,
                told: now,
            }
        })
    }

    fn ask(&mut self, who: &Arc<Session>, ask: Ask) {
        let refuse = |why: &str| who.tx.send(ServerMsg::Error(why.into()));
        if !self.allowed {
            return refuse("this server has no music");
        }
        match ask {
            Ask::Find(text) => return self.find(who, text),
            Ask::Keep(name) => {
                let name: String = tidy(&name).chars().take(MAX_NAME_LEN).collect();
                let songs: Vec<Wanted> = self.bot.iter().flat_map(|b| &b.queue.songs).map(|e| Wanted { title: e.song.title.clone(), artist: e.song.artist.clone(), secs: e.song.secs, source: e.source.clone() }).collect();
                if name.is_empty() || songs.is_empty() {
                    return;
                }
                if let Err(e) = self.lists.keep(name, songs) {
                    refuse(e);
                }
                return self.tell_shelf();
            }
            Ask::DropList(name) => {
                self.lists.all.retain(|l| l.name != name);
                self.lists.save();
                return self.tell_shelf();
            }
            Ask::Leave => return self.off(),
            Ask::Come => {
                let to = who.channel.load(Ordering::Relaxed);
                let me = self.on(to, &who.name).me.clone();
                self.state.move_user(&me, to);
            }
            Ask::Add { songs, now } => self.add(who, songs, now),
            Ask::AddList(name) => {
                let songs = self.lists.all.iter().find(|l| l.name == name).map(|l| l.songs.clone());
                self.add(who, songs.unwrap_or_default(), false);
            }
            other => {
                let Some(b) = &mut self.bot else { return };
                b.failed = None; // they have seen it
                self.steer(other);
            }
        }
        self.tell();
    }

    fn add(&mut self, who: &Session, songs: Vec<Wanted>, now: bool) {
        let all = songs.len();
        let good = |w: &Wanted| match &w.source {
            Source::Link(link) => self.home.has(link) || fetch::good_link(link),
            // Not one from a channel that is closed to them.
            Source::File(id) => self.state.file(who, *id).is_some(),
        };
        let songs: Vec<Wanted> = songs.into_iter().filter(good).collect();
        let left_out = songs.len() < all;
        if !songs.is_empty() && !self.put(who.channel.load(Ordering::Relaxed), &who.name, songs, now) {
            who.tx.send(ServerMsg::Error(FULL.into()));
        } else if left_out {
            who.tx.send(ServerMsg::Error("this can't be played: it needs a direct HTTPS link or a file that is shared here".into()));
        }
    }

    /// Returns whether there was room for all.
    fn put(&mut self, to: ChannelId, by: &str, songs: Vec<Wanted>, now: bool) -> bool {
        let q = &mut self.on(to, by).queue;
        let behind = q.now.and_then(|id| q.place(id)).map(|i| i + 1).filter(|_| now);
        let (first, fits) = q.add(songs, by, behind.unwrap_or(q.songs.len()));
        let idle = q.now.is_none();
        if let Some(id) = first.filter(|_| now || idle) {
            self.play(id);
        }
        fits
    }

    /// The owner wants something, on the website.
    fn order(&mut self, order: Order) {
        if !self.allowed {
            return;
        }
        if let Order::Join(to) = order {
            let me = self.on(to, "the owner").me.clone();
            self.state.move_user(&me, to);
            return self.tell();
        }
        // Everything else is for a bot that is there.
        let Some(b) = &mut self.bot else { return };
        match order {
            Order::Join(_) => {}
            Order::Add(choice) => {
                let (to, now) = (b.channel, choice.now);
                let by: String = tidy(&choice.by).chars().take(MAX_NAME_LEN).collect();
                let songs = self.home.chosen(choice);
                if !songs.is_empty() {
                    self.put(to, &by, songs, now);
                }
            }
            Order::Ask(Ask::Leave) => return self.off(),
            Order::Ask(ask) => {
                b.failed = None; // they have seen it
                self.steer(ask);
            }
            Order::Listen(on) => b.listen = on,
            Order::Say(text) => {
                if !text.trim().is_empty() && text.len() <= MAX_CHAT_LEN {
                    self.state.chat(&b.me, text);
                }
                return;
            }
            Order::Clip(id) => {
                b.clips += 1;
                let (tx, turn, files, home) = (self.tx.clone(), b.clips, self.state.files_dir.clone(), self.home.clone());
                std::thread::spawn(move || {
                    let clip = home.clip(&id, &files).and_then(|song| {
                        let tape = Tape::Fetched(song.into());
                        Stream::open(&tape, 0, None).map(|(stream, _)| (tape, stream))
                    });
                    let _ = tx.send(Msg::Clip(turn, clip));
                });
                return;
            }
        }
        self.tell();
    }

    fn clip(&mut self, turn: u64, clip: Result<(Tape, Stream), String>) {
        // Only the last one that was wanted: an older one that took longer must not follow it.
        let Some(b) = self.bot.as_mut().filter(|b| b.clips == turn) else { return };
        match clip {
            Ok((tape, stream)) => {
                b.clip = Some((tape, stream, CLIP));
                b.due = Instant::now();
                b.voice.again();
            }
            Err(why) => tracing::info!("a short sound was left out: {why}"),
        }
    }

    /// The website knows what it means.
    fn said(&mut self, who: &Session, text: String) {
        if self.bot.as_ref().is_some_and(|b| b.listen && b.channel == who.channel.load(Ordering::Relaxed)) {
            self.report(vec![Said { by: who.name.clone(), text }]);
        }
    }

    /// What is only about songs that are there.
    fn steer(&mut self, ask: Ask) {
        let Some(b) = &mut self.bot else { return };
        match ask {
            Ask::Play(id) if b.queue.place(id).is_some() => self.play(id),
            Ask::Pause(true) if matches!(b.phase, Phase::Playing | Phase::Alone | Phase::Loading) => b.phase = Phase::Paused,
            Ask::Pause(false) if b.phase == Phase::Paused => {
                // It may have been stopped before it was there.
                b.phase = if b.tape.is_some() { Phase::Playing } else { Phase::Loading };
                b.due = Instant::now();
                b.voice.again();
            }
            // It has come to the end: from the start again.
            Ask::Pause(false) if b.phase == Phase::Idle => {
                if let Some(id) = b.queue.songs.first().map(|e| e.song.id) {
                    b.queue.round.clear();
                    self.play(id);
                }
            }
            Ask::Next => self.go_on(true),
            Ask::Back => {
                let before = if b.at_ms() > RESTART { None } else { b.queue.back() };
                match before {
                    Some(id) => {
                        // Or it would come up again with the next step back.
                        b.queue.now = None;
                        self.play(id);
                    }
                    None => self.seek(0),
                }
            }
            Ask::Seek { ms } => self.seek(ms),
            Ask::Remove(id) => {
                let current = b.queue.now == Some(id);
                let next = if current { b.queue.next(true, random).filter(|n| *n != id) } else { None };
                b.queue.remove(id);
                if current {
                    b.queue.now = None;
                    match next {
                        Some(id) => self.play(id),
                        None => self.rest(),
                    }
                }
            }
            Ask::Move { id, before } => b.queue.shift(id, before),
            Ask::Clear => {
                let now = b.queue.now;
                b.queue.songs.retain(|e| Some(e.song.id) == now);
                b.queue.before.clear();
                b.queue.round.clear();
            }
            Ask::Repeat(r) => b.queue.repeat = r,
            Ask::Shuffle(on) => {
                b.queue.shuffle = on;
                b.queue.round.clear();
            }
            _ => {}
        }
    }

    /// Begin with this song.
    fn play(&mut self, id: SongId) {
        let Some(b) = &mut self.bot else { return };
        if let Some(last) = b.queue.now.filter(|last| *last != id) {
            b.queue.before.push(last);
            let extra = b.queue.before.len().saturating_sub(MAX_SONGS);
            b.queue.before.drain(..extra);
        }
        b.queue.now = Some(id);
        let Some(entry) = b.queue.current() else { return };
        let (source, gain) = (entry.source.clone(), entry.gain);
        b.turn += 1;
        (b.stream, b.tape, b.at, b.seeking, b.phase) = (None, None, 0, false, Phase::Loading);
        let (tx, turn, files, home) = (self.tx.clone(), b.turn, self.state.files_dir.clone(), self.home.clone());
        std::thread::spawn(move || {
            let tape = match source {
                Source::Link(link) => home.song(&link, &files).map(|song| Tape::Fetched(song.into())),
                Source::File(id) => Ok(Tape::Shared(files.join(format!("{id}.bin")))),
            };
            let song = tape.and_then(|tape| Stream::open(&tape, 0, gain).map(|(stream, about)| (tape, stream, about)));
            let _ = tx.send(Msg::Ready(turn, song));
        });
    }

    fn seek(&mut self, ms: u32) {
        let Some(b) = &mut self.bot else { return };
        // Until it has begun, there is no telling how long it is.
        let Some(tape) = b.tape.clone() else { return };
        let Some(entry) = b.queue.current() else { return };
        let gain = entry.gain;
        // Not behind its end.
        let ms = ms.min(entry.song.secs.map_or(u32::MAX, |s| s.saturating_mul(1000).saturating_sub(1000)));
        b.turn += 1;
        (b.stream, b.at, b.seeking) = (None, u64::from(ms) / FRAME.as_millis() as u64, true);
        let (tx, turn) = (self.tx.clone(), b.turn);
        std::thread::spawn(move || {
            let song = Stream::open(&tape, ms.into(), gain).map(|(stream, about)| (tape, stream, about));
            let _ = tx.send(Msg::Ready(turn, song));
        });
    }

    fn ready(&mut self, turn: u64, song: Result<(Tape, Stream, About), String>) {
        let Some(b) = self.bot.as_mut().filter(|b| b.turn == turn) else { return };
        let (tape, stream, about) = match song {
            Ok(song) => song,
            Err(why) => return self.fail(why),
        };
        let again = std::mem::take(&mut b.seeking);
        (b.tape, b.stream, b.stuck) = (Some(tape), Some(stream), None);
        b.due = Instant::now();
        b.voice.again();
        if again {
            return; // paused or not, as it was
        }
        if let Some(entry) = b.queue.current() {
            entry.gain = Some(about.gain);
            if let Some(ms) = about.ms {
                entry.song.secs = Some((ms / 1000) as u32);
            }
            // The file knows better than whoever only had its name.
            if let Some(title) = about.title.filter(|_| entry.song.artist.is_empty()) {
                entry.song.title = title;
                entry.song.artist = about.artist.unwrap_or_default();
            }
        }
        if b.phase == Phase::Loading {
            b.phase = Phase::Playing;
        }
        self.tell();
    }

    fn fail(&mut self, why: String) {
        let Some(b) = &mut self.bot else { return };
        let title = b.queue.current().map_or_else(String::new, |e| e.song.title.clone());
        tracing::info!("a song was left out: {why}");
        b.failed = Some((title, why));
        b.failures += 1;
        let paused = b.phase == Phase::Paused;
        // Not the same one again and again.
        if b.failures >= FAILURES.min(b.queue.songs.len()) { self.rest() } else { self.go_on(true) }
        if let Some(b) = self.bot.as_mut().filter(|b| paused && b.phase == Phase::Loading) {
            b.phase = Phase::Paused;
        }
        self.tell();
    }

    /// To the next song, if there is one.
    fn go_on(&mut self, asked: bool) {
        let Some(b) = &mut self.bot else { return };
        match b.queue.next(asked, random) {
            Some(id) => self.play(id),
            None => self.rest(),
        }
    }

    /// Nothing is left to play. The songs stay.
    fn rest(&mut self) {
        let Some(b) = &mut self.bot else { return };
        b.turn += 1;
        b.queue.before.extend(b.queue.now.take());
        (b.stream, b.tape, b.at, b.seeking, b.phase, b.failures) = (None, None, 0, false, Phase::Idle, 0);
    }

    fn tick(&mut self) {
        let Some(b) = &mut self.bot else { return };
        let now = Instant::now();
        // Somebody put it out.
        if self.state.hall.session(b.me.id).is_none() {
            return self.off();
        }
        let mut news = false;
        let channel = b.me.channel.load(Ordering::Relaxed);
        if channel != b.channel {
            b.channel = channel;
            news = true;
        }
        match (b.phase, b.heard(&self.state)) {
            (Phase::Playing, false) => (b.phase, news) = (Phase::Alone, true),
            (Phase::Alone, true) => {
                (b.phase, b.due, news) = (Phase::Playing, now, true);
                b.voice.again();
            }
            _ => {}
        }
        if b.clip.is_some() || matches!(b.phase, Phase::Playing | Phase::Loading) {
            b.quiet = None;
        } else if now - *b.quiet.get_or_insert(now) >= IDLE {
            return self.off();
        }
        if news {
            self.tell();
        } else if now - b.told >= NEWS {
            self.report(Vec::new());
        }
        let Some(b) = self.bot.as_mut().filter(|b| b.sounds() && now >= b.due) else { return };
        b.due = if now - b.due > LATE { now } else { b.due } + FRAME;
        if let Some((_, clip, left)) = &mut b.clip {
            *left -= 1;
            match clip.next() {
                Next::Frame(pcm) if *left > 0 => b.voice.say(&self.state, &b.me, &mut self.port, &pcm),
                Next::Wait if *left > 0 => b.voice.seq += 1,
                _ => {
                    b.clip = None;
                    // The song goes on from where it was, which nobody else knows.
                    self.tell();
                }
            }
            return;
        }
        let Some(stream) = &mut b.stream else { return };
        match stream.next() {
            Next::Frame(pcm) => {
                b.voice.say(&self.state, &b.me, &mut self.port, &pcm);
                b.at += 1;
                b.stuck = None;
                // It plays, so what failed before was only about those songs.
                b.failures = 0;
            }
            Next::Wait if now - *b.stuck.get_or_insert(now) < STUCK => b.voice.seq += 1,
            Next::Wait | Next::Broken => self.fail("this file can't be played".into()),
            Next::End => {
                self.go_on(false);
                self.tell();
            }
        }
    }

    fn find(&self, who: &Arc<Session>, text: String) {
        let text: String = tidy(&text).chars().take(100).collect();
        if text.is_empty() {
            return;
        }
        if self.searches.fetch_add(1, Ordering::Relaxed) >= SEARCHES {
            self.searches.fetch_sub(1, Ordering::Relaxed);
            return who.tx.send(ServerMsg::SongsFound { text, songs: Err("the search did not answer, try again in a moment".into()) });
        }
        let (who, searches, home) = (who.clone(), self.searches.clone(), self.home.clone());
        std::thread::spawn(move || {
            let songs = home.find(&text);
            searches.fetch_sub(1, Ordering::Relaxed);
            who.tx.send(ServerMsg::SongsFound { text, songs });
        });
    }
}

fn random(below: usize) -> usize {
    rand::random_range(0..below)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn queue(n: usize) -> Queue {
        let mut q = Queue::default();
        let song = |i| Wanted { title: format!("{i}"), artist: String::new(), secs: None, source: Source::File(i) };
        assert!(q.add((1..=n as u64).map(song).collect(), "ali", 0).1);
        q
    }

    /// Plays to the end, as far as there is one.
    fn order(q: &mut Queue, most: usize) -> Vec<SongId> {
        let mut out = Vec::new();
        while let Some(id) = q.next(false, |n| n - 1).filter(|_| out.len() < most) {
            q.now = Some(id);
            out.push(id);
        }
        out
    }

    fn ids(q: &Queue) -> Vec<SongId> {
        q.songs.iter().map(|e| e.song.id).collect()
    }

    #[test]
    fn repeats_as_wanted() {
        assert_eq!(order(&mut queue(3), 9), [1, 2, 3]);
        let mut q = Queue { repeat: Repeat::All, ..queue(2) };
        assert_eq!(order(&mut q, 5), [1, 2, 1, 2, 1]);
        let mut q = Queue { repeat: Repeat::One, now: Some(2), ..queue(3) };
        assert_eq!(order(&mut q, 3), [2, 2, 2]);
        assert_eq!(q.next(true, |_| 0), Some(3), "whoever presses the button wants another one");
        assert_eq!(Queue::default().next(true, |_| 0), None);
    }

    #[test]
    fn shuffle_plays_each_once_a_round() {
        let mut q = Queue { shuffle: true, ..queue(5) };
        let mut once = order(&mut q, 99);
        once.sort_unstable();
        assert_eq!(once, [1, 2, 3, 4, 5]);
        let mut q = Queue { shuffle: true, repeat: Repeat::All, ..queue(4) };
        let long = order(&mut q, 40);
        assert_eq!(long.len(), 40);
        assert!(long.windows(2).all(|w| w[0] != w[1]), "never the same twice: {long:?}");
        let mut q = Queue { shuffle: true, repeat: Repeat::All, ..queue(1) };
        assert_eq!(order(&mut q, 3), [1, 1, 1]);
    }

    #[test]
    fn goes_back_the_way_it_came() {
        let mut q = Queue { now: Some(3), before: vec![1, 4, 2], ..queue(4) };
        q.remove(2);
        assert_eq!((q.back(), q.back()), (Some(4), Some(1)));
        assert_eq!(q.back(), Some(1), "nothing was played before: the one above");
        q.now = Some(1);
        assert_eq!(q.back(), None);
    }

    #[test]
    fn songs_move_and_there_is_an_end_to_them() {
        let mut q = queue(4);
        q.shift(4, Some(1));
        assert_eq!(ids(&q), [4, 1, 2, 3]);
        q.shift(1, None);
        assert_eq!(ids(&q), [4, 2, 3, 1]);
        for (id, before) in [(9, None), (4, Some(9)), (2, Some(2))] {
            q.shift(id, before);
            assert_eq!(ids(&q), [4, 2, 3, 1], "{id} {before:?}");
        }
        let many = (0..300).map(|i| Wanted { title: "x".into(), artist: String::new(), secs: None, source: Source::File(i) }).collect();
        let (first, all) = q.add(many, "ali", 1);
        assert_eq!((first, all, q.songs.len(), q.songs[1].song.id), (Some(5), false, MAX_SONGS, 5));
    }

    #[test]
    fn lists_outlive_a_restart() {
        let dir = std::env::temp_dir().join(format!("duskhope-lists-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let songs = vec![Wanted { title: "a".into(), artist: "b".into(), secs: Some(3), source: Source::Link("https://example.com/a".into()) }];
        let mut l = Lists::load(&dir);
        l.keep("Night".into(), songs.clone()).unwrap();
        l.keep("day".into(), Vec::new()).unwrap();
        l.keep("Night".into(), [songs.clone(), songs].concat()).unwrap();
        let mut l = Lists::load(&dir);
        assert_eq!(l.infos(), [ListInfo { name: "day".into(), songs: 0 }, ListInfo { name: "Night".into(), songs: 2 }]);
        (2..MAX_LISTS).for_each(|i| l.keep(i.to_string(), Vec::new()).unwrap());
        assert!(l.keep("one more".into(), Vec::new()).is_err());
        std::fs::write(dir.join("music.json"), "{").unwrap();
        assert!(Lists::load(&dir).all.is_empty() && dir.join("music.broken").exists());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
