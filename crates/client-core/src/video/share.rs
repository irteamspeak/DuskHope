use std::{
    collections::{HashMap, VecDeque},
    sync::{
        atomic::{AtomicU32, Ordering},
        Arc,
    },
    time::{Duration, Instant},
};

use duskhope_protocol::video::{picture_head, sound_head, VideoKind, VideoNote, VideoReq, MAX_PICTURE, MAX_SOUND};
use parking_lot::{Condvar, Mutex};
use tokio::{
    io::AsyncWriteExt,
    sync::{mpsc, Notify},
};

use super::{
    direct::{In, Lines, Out, Peer},
    listen::listen,
    picture::{Encoder, Image},
    screen::{self, Capture, Source, SourceKind},
    NoWay, Way, PAUSE, SILENCE, TRIES,
};
use crate::{
    dusk::{Conn, Door, Place},
    read_msg,
    transfer::LOST,
    ts_streams::{Hub, Said, Sharing, Signal},
    Shared,
};

const FPS: u32 = 15;
/// Faces move all the time, but need fewer pixels and less sharpness than text.
const CAMERA_FPS: u32 = 30;
const CAMERA_KBPS: u32 = 2500;
const MIN_KBPS: u32 = 150;
/// After the last change, this many more pictures make it sharp.
const SETTLE: u32 = 2 * FPS;
/// A picture of what did not change that takes fewer bytes than this makes nothing sharper any more.
const SHARP: usize = 600;
/// Between two whole pictures.
const KEY_PAUSE: Duration = Duration::from_secs(1);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ShareStatus {
    Starting,
    On { viewers: u32 },
    /// The connection was lost, but we try again.
    Lost,
    /// It ended by itself, with the reason if there is one worth telling.
    Over(Option<String>),
}

/// How much we send: as much as gets through without piling up, which would also hold up our voice.
struct Pace {
    kbps: u32,
    max: u32,
    changed: Instant,
    /// When, and how many bytes.
    on_the_way: VecDeque<(Instant, usize)>,
    /// The quickest that a picture arrived.
    quickest: Duration,
}

impl Pace {
    const LATE: Duration = Duration::from_millis(250);
    /// Large enough to tell from it how fast the connection is.
    const LARGE: usize = 60_000;

    fn new(max: u32, now: Instant) -> Self {
        let max = max.max(MIN_KBPS);
        Self { kbps: (max / 2).max(MIN_KBPS), max, changed: now, on_the_way: VecDeque::new(), quickest: Duration::from_secs(1) }
    }

    fn set(&mut self, kbps: u32, now: Instant) {
        (self.kbps, self.changed) = (kbps.clamp(MIN_KBPS, self.max), now);
    }

    fn sent(&mut self, bytes: usize, now: Instant) {
        self.on_the_way.push_back((now, bytes));
    }

    fn arrived(&mut self, pictures: usize, now: Instant) {
        let mut last = None;
        for _ in 0..pictures.min(self.on_the_way.len()) {
            last = self.on_the_way.pop_front().or(last);
        }
        let Some((at, bytes)) = last else { return };
        let took = now - at;
        self.quickest = self.quickest.min(took);
        if bytes >= Self::LARGE && pictures == 1 {
            let ms = (took - self.quickest).as_millis().max(1) as u64;
            let through = (bytes as u64 * 8 / ms).min(u64::from(u32::MAX)) as u32;
            if through / 5 * 4 < self.kbps {
                self.set(through / 5 * 4, now);
            }
        }
    }

    fn late(&self, now: Instant) -> bool {
        self.on_the_way.front().is_some_and(|(at, _)| now - *at > self.quickest + Self::LATE)
    }

    /// Whether another picture may go now, and at which rate.
    fn next(&mut self, now: Instant) -> Option<u32> {
        let since = now - self.changed;
        if self.late(now) {
            // A large one takes its time; that is judged when it has arrived.
            let large = self.on_the_way.iter().any(|(_, bytes)| *bytes >= Self::LARGE);
            if since > Duration::from_secs(1) && !large {
                self.set(self.kbps / 10 * 7, now);
            }
            return None;
        }
        if since > Duration::from_secs(3) && self.kbps < self.max {
            self.set(self.kbps + self.kbps / 6, now);
        }
        Some(self.kbps)
    }
}

struct State {
    status: ShareStatus,
    stopped: bool,
    /// Counts the connections, so that nothing meant for one goes over the next. 0 without one.
    line: u32,
    note: VideoNote,
}

struct Inner {
    state: Mutex<State>,
    news: Condvar,
    stop: Notify,
    wake: Box<dyn Fn() + Send + Sync>,
    kbps: AtomicU32,
    /// What gets through to those who watch directly.
    most: AtomicU32,
    /// Pieces of sound on their way to the connection.
    sounds: AtomicU32,
    /// Why there is no sound, though it was asked for.
    silent: Mutex<Option<String>>,
}

impl Inner {
    fn change(&self, change: impl FnOnce(&mut State)) {
        let mut state = self.state.lock();
        let before = state.status.clone();
        change(&mut state);
        // Once it is over, it stays that way, whatever the connection still says.
        if matches!(before, ShareStatus::Over(_)) {
            state.status = before.clone();
        }
        let told = state.status != before;
        drop(state);
        self.news.notify_all();
        if told {
            (self.wake)();
        }
    }

    fn end(&self, why: Option<String>) {
        self.change(|s| (s.status, s.stopped) = (ShareStatus::Over(why), true));
        self.stop.notify_one();
    }
}

/// We share something, until this is dropped.
pub struct Share {
    pub source: Source,
    pub kind: VideoKind,
    inner: Arc<Inner>,
}

#[derive(Clone, Copy, PartialEq)]
enum What {
    Picture { key: bool },
    Sound,
}

type Outgoing = (u32, Vec<u8>, What);

impl Share {
    pub(crate) fn new(
        rt: &tokio::runtime::Runtime,
        way: Way,
        shared: Arc<Shared>,
        source: Source,
        sound: bool,
        wake: impl Fn() + Send + Sync + 'static,
    ) -> Self {
        let state = State { status: ShareStatus::Starting, stopped: false, line: 0, note: VideoNote::default() };
        let inner = Arc::new(Inner { state: Mutex::new(state), news: Condvar::new(), stop: Notify::new(), wake: Box::new(wake), kbps: 0.into(), most: u32::MAX.into(), sounds: 0.into(), silent: Mutex::default() });
        let (out, pictures) = mpsc::unbounded_channel();
        let (ready_tx, ready) = tokio::sync::oneshot::channel();
        let camera = source.kind == SourceKind::Camera;
        let kind = if camera { VideoKind::Camera } else { VideoKind::Screen };
        let max_kbps = shared.video_kbps.load(Ordering::Relaxed).min(if camera { CAMERA_KBPS } else { u32::MAX });
        if sound {
            let (inner, out) = (inner.clone(), out.clone());
            if let Err(e) = std::thread::Builder::new().name("sound-tx".into()).spawn(move || play_along(&inner, &out)) {
                tracing::error!("no thread for the sound: {e}");
            }
        }
        {
            let (inner, source) = (inner.clone(), source.clone());
            let run = move || {
                let result = produce(&inner, &source, max_kbps, ready_tx, &out);
                inner.end(result.err().filter(|e| e != screen::CANCELLED));
            };
            if let Err(e) = std::thread::Builder::new().name("video-tx".into()).spawn(run) {
                tracing::error!("no thread for sharing: {e}");
            }
        }
        let on = inner.clone();
        rt.spawn(async move {
            let run = async {
                // Nobody has to hear of it if it can't be captured at all.
                if ready.await.is_ok() {
                    let why = match way {
                        Way::Server { door, place } => connected(&on, &door, &place, &shared, kind, pictures).await,
                        Way::Direct(hub) => connected_directly(&on, &hub, &shared, kind, sound, pictures).await,
                    };
                    on.end(why);
                }
            };
            tokio::select! {
                () = run => {}
                () = on.stop.notified() => {}
            }
        });
        Self { source, kind, inner }
    }

    pub fn status(&self) -> ShareStatus {
        self.inner.state.lock().status.clone()
    }

    /// Why the others don't hear the computer, though they were meant to.
    pub fn silent(&self) -> Option<String> {
        self.inner.silent.lock().clone()
    }

    /// What it may take now, for tests and the log.
    pub fn kbps(&self) -> u32 {
        self.inner.kbps.load(Ordering::Relaxed)
    }
}

impl Drop for Share {
    fn drop(&mut self) {
        self.inner.end(None);
    }
}

/// Keeps us connected; returns why it ended, if that is worth telling.
async fn connected(on: &Inner, door: &Door, place: &Mutex<Place>, shared: &Shared, kind: VideoKind, mut pictures: mpsc::UnboundedReceiver<Outgoing>) -> Option<String> {
    let channel = shared.channel.load(Ordering::Relaxed);
    let (mut line, mut tries) = (0, 0);
    while tries < TRIES {
        let to = *place.lock();
        match door.video(to, VideoReq::Share { token: to.file_token, kind }).await {
            Ok(sock) => {
                (line, tries) = (line + 1, 0);
                on.change(|s| (s.line, s.note, s.status) = (line, VideoNote::default(), ShareStatus::On { viewers: 0 }));
                exchange(on, sock, line, &mut pictures).await;
                on.change(|s| (s.line, s.note) = (0, VideoNote::default()));
            }
            Err(NoWay::Refused(why)) if why != "unauthorized" => return Some(why),
            // Until the main connection is back, the server doesn't know us.
            Err(_) => {}
        }
        // It ends where it began, not in the next channel.
        if shared.channel.load(Ordering::Relaxed) != channel {
            return None;
        }
        on.change(|s| s.status = ShareStatus::Lost);
        tries += 1;
        tokio::time::sleep(PAUSE).await;
        if shared.channel.load(Ordering::Relaxed) != channel {
            return None;
        }
    }
    Some(LOST.into())
}

async fn exchange(on: &Inner, sock: Conn, line: u32, pictures: &mut mpsc::UnboundedReceiver<Outgoing>) {
    let (mut rd, mut wr) = tokio::io::split(sock);
    let notes = async {
        while let Ok(Ok(note)) = tokio::time::timeout(SILENCE, read_msg::<VideoNote>(&mut rd)).await {
            on.change(|s| (s.note, s.status) = (note, ShareStatus::On { viewers: note.viewers }));
        }
    };
    let send = async {
        while let Some((of, picture, what)) = pictures.recv().await {
            if what == What::Sound {
                on.sounds.fetch_sub(1, Ordering::Relaxed);
            }
            if of != line {
                continue;
            }
            // Without the flush, TLS keeps the end back when the connection is full, until the next picture.
            let sent = async {
                let head = match what {
                    What::Picture { key } => picture_head(key, picture.len()),
                    What::Sound => sound_head(picture.len()),
                };
                wr.write_all(&head).await?;
                wr.write_all(&picture).await?;
                wr.flush().await
            };
            if sent.await.is_err() {
                return;
            }
        }
    };
    tokio::select! {
        () = notes => {}
        () = send => {}
    }
    let _ = tokio::time::timeout(PAUSE, wr.shutdown()).await;
}

/// The same without a server in between: everyone who watches gets the pictures from us.
async fn connected_directly(on: &Inner, hub: &Arc<Hub>, shared: &Shared, kind: VideoKind, sound: bool, mut pictures: mpsc::UnboundedReceiver<Outgoing>) -> Option<String> {
    let channel = shared.channel.load(Ordering::Relaxed);
    let elsewhere = || shared.channel.load(Ordering::Relaxed) != channel;
    let (mut line, mut tries) = (0, 0);
    while tries < TRIES {
        if hub.there() {
            if elsewhere() {
                return None; // it ends where it began
            }
            let mut to = hub.share(kind);
            match to.begin(sound).await {
                Ok(()) => {
                    (line, tries) = (line + 1, 0);
                    give(on, &mut to, line, sound, elsewhere, &mut pictures).await;
                    on.change(|s| (s.line, s.note) = (0, VideoNote::default()));
                    if elsewhere() {
                        return None;
                    }
                }
                Err(why) if why != LOST => return Some(why),
                Err(_) => {}
            }
        }
        on.change(|s| s.status = ShareStatus::Lost);
        tries += 1;
        tokio::time::sleep(PAUSE).await;
    }
    Some(LOST.into())
}

/// Somebody who watches directly.
struct Viewer {
    to: mpsc::UnboundedSender<In>,
    task: tokio::task::JoinHandle<()>,
    connected: bool,
    /// They have a picture that the next ones can build on.
    has_key: bool,
    /// What gets through to them.
    kbps: u32,
}

impl Drop for Viewer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// Nobody's bad connection makes it worse than this for the others, in kbit/s.
const LEAST: u32 = 500;

/// Until we share it no more, or not over this connection.
async fn give(on: &Inner, to: &mut Sharing, line: u32, sound: bool, elsewhere: impl Fn() -> bool, pictures: &mut mpsc::UnboundedReceiver<Outgoing>) {
    let mut viewers: HashMap<u16, Viewer> = HashMap::new();
    let (news_tx, mut news) = mpsc::unbounded_channel::<(u16, Option<Out>)>();
    let mut note = VideoNote::default();
    loop {
        tokio::select! {
            said = to.said.recv() => match said {
                None | Some(Said::Stopped) => return,
                Some(Said::Started) => on.change(|s| (s.line, s.note, s.status) = (line, note, ShareStatus::On { viewers: 0 })),
                Some(Said::Asked(who)) => {
                    let (voice, server) = (to.voice(), to.server());
                    if let Err(why) = to.may_watch(who) {
                        tokio::spawn(async move { voice.decide(who, Err(why)).await });
                        continue;
                    }
                    let (tx, input) = mpsc::unbounded_channel();
                    let news = news_tx.clone();
                    let task = tokio::spawn(async move {
                        let told = match Peer::send(Lines::open(server).await, sound) {
                            Ok((peer, offer)) => voice.decide(who, Ok(offer)).await.map(|()| peer),
                            Err(e) => Err(e),
                        };
                        match told {
                            Ok(peer) => {
                                let why = peer.run(input, |out| drop(news.send((who, Some(out))))).await;
                                tracing::info!("somebody no longer watches: {why}");
                            }
                            Err(e) => tracing::warn!("nobody was let in: {e}"),
                        }
                        let _ = news.send((who, None));
                    });
                    // Whoever asks again starts from the beginning.
                    viewers.insert(who, Viewer { to: tx, task, connected: false, has_key: false, kbps: u32::MAX });
                }
                Some(Said::Left(who)) => drop(viewers.remove(&who)),
                Some(Said::Signal(who, s @ (Signal::Answer(_) | Signal::Candidate(_)))) => {
                    if let Some(v) = viewers.get(&who) {
                        let _ = v.to.send(In::Signal(s));
                    }
                }
                Some(Said::Moved) => {
                    if elsewhere() {
                        return;
                    }
                    viewers.retain(|who, _| to.may_watch(*who).is_ok());
                }
                Some(Said::Signal(..) | Said::Decided(_)) => {}
            },
            Some((who, out)) = news.recv() => match (viewers.get_mut(&who), out) {
                (Some(v), Some(Out::Connected)) => {
                    v.connected = true;
                    note.keys += 1;
                }
                (Some(_), Some(Out::Key)) => note.keys += 1,
                (Some(v), Some(Out::Through(kbps))) => v.kbps = kbps,
                // Unless they came back in the meantime.
                (Some(v), None) if v.to.is_closed() => drop(viewers.remove(&who)),
                _ => continue,
            },
            Some((of, data, what)) = pictures.recv() => {
                if what == What::Sound {
                    on.sounds.fetch_sub(1, Ordering::Relaxed);
                }
                if of != line {
                    continue;
                }
                let data: Arc<[u8]> = data.into();
                for v in viewers.values_mut().filter(|v| v.connected) {
                    let _ = match what {
                        What::Sound => v.to.send(In::Sound(data.clone())),
                        What::Picture { key } => {
                            v.has_key |= key;
                            if !v.has_key {
                                continue;
                            }
                            v.to.send(In::Picture(data.clone()))
                        }
                    };
                }
                if what == What::Sound {
                    continue;
                }
                // How much gets through is measured on the way to each.
                note.arrived = note.arrived.wrapping_add(1);
            }
        }
        note.viewers = viewers.values().filter(|v| v.connected).count() as u32;
        // Some of it is for the sound, and for what has to be sent twice.
        let most = viewers.values().filter(|v| v.connected).map(|v| v.kbps / 20 * 17).min().unwrap_or(u32::MAX);
        on.most.store(most.max(LEAST), Ordering::Relaxed);
        on.change(|s| {
            if s.line == line {
                (s.note, s.status) = (note, ShareStatus::On { viewers: note.viewers });
            }
        });
    }
}

/// Takes pictures and makes them small, while somebody watches.
fn produce(on: &Inner, source: &Source, max_kbps: u32, ready: tokio::sync::oneshot::Sender<()>, out: &mpsc::UnboundedSender<Outgoing>) -> Result<(), String> {
    // So that whoever shares hears at once if it does not work.
    let mut opener = screen::prepare(source)?;
    opener.open()?.grab(&mut Image::default())?;
    let _ = ready.send(());
    let started = Instant::now();
    loop {
        let line = {
            let mut s = on.state.lock();
            while !s.stopped && (s.line == 0 || s.note.viewers == 0) {
                on.news.wait(&mut s);
            }
            if s.stopped {
                return Ok(());
            }
            s.line
        };
        let fps = if source.kind == SourceKind::Camera { CAMERA_FPS } else { FPS };
        stream(on, line, opener.open()?.as_mut(), (max_kbps, fps), started, out)?;
    }
}

/// Sends what the computer plays, while somebody watches.
fn play_along(on: &Arc<Inner>, out: &mpsc::UnboundedSender<Outgoing>) {
    /// More only wait when the connection is stuck. Then they are too late anyway.
    const WAITING: u32 = 25;
    loop {
        {
            let mut s = on.state.lock();
            while !s.stopped && s.note.viewers == 0 {
                on.news.wait(&mut s);
            }
            if s.stopped {
                return;
            }
        }
        let mut encoder = match SoundEncoder::new() {
            Ok(e) => e,
            Err(e) => return tracing::error!("{e}"),
        };
        let (to, out) = (on.clone(), out.clone());
        let heard = move |some: &[f32]| {
            encoder.push(some, |piece| {
                let line = to.state.lock().line;
                if line != 0 && to.sounds.load(Ordering::Relaxed) < WAITING {
                    to.sounds.fetch_add(1, Ordering::Relaxed);
                    let _ = out.send((line, piece.to_vec(), What::Sound));
                }
            });
        };
        let _listening = match listen(Box::new(heard)) {
            Ok(l) => l,
            Err(e) => {
                *on.silent.lock() = Some(e);
                return (on.wake)();
            }
        };
        let mut s = on.state.lock();
        while !s.stopped && s.note.viewers > 0 {
            on.news.wait(&mut s);
        }
    }
}

/// Until nobody watches, or over this connection no more.
fn stream(on: &Inner, line: u32, capture: &mut dyn Capture, (max_kbps, fps): (u32, u32), started: Instant, out: &mpsc::UnboundedSender<Outgoing>) -> Result<(), String> {
    let tick = Duration::from_secs(1) / fps;
    let mut next = Instant::now();
    let mut pace = Pace::new(max_kbps, next);
    let mut encoder = Encoder::new(pace.kbps, fps, true)?;
    let mut image = Image::default();
    // What the last change still needs: whether it was sent at all, and pictures that make it sharp.
    let (mut owed, mut settle) = (false, 0);
    let (mut keys, mut last_key) = (0, None::<Instant>);
    let mut arrived = 0;
    loop {
        let note = {
            let mut s = on.state.lock();
            while !s.stopped && s.line == line && Instant::now() < next {
                on.news.wait_until(&mut s, next);
                if s.line != line {
                    return Ok(()); // the next one counts from the beginning
                }
                // Not later: how long it took tells how fast the connection is.
                let news = s.note.arrived.wrapping_sub(arrived) as usize;
                arrived = s.note.arrived;
                pace.arrived(news, Instant::now());
            }
            if s.stopped || s.line != line || s.note.viewers == 0 {
                return Ok(());
            }
            s.note
        };
        let now = Instant::now();
        next = (next + tick).max(now);
        let Some(kbps) = pace.next(now) else { continue };
        let kbps = kbps.min(on.most.load(Ordering::Relaxed));
        on.kbps.store(kbps, Ordering::Relaxed);
        let changed = capture.grab(&mut image)?;
        if changed {
            (owed, settle) = (true, SETTLE);
        }
        if image.width < 16 || image.height < 16 {
            continue; // nothing to see of it yet
        }
        let key = note.keys != keys && last_key.is_none_or(|k| now - k > KEY_PAUSE);
        if key {
            keys = note.keys;
            encoder.want_key();
            owed = true;
        }
        if !owed && settle == 0 {
            continue;
        }
        settle = settle.saturating_sub(1);
        encoder.set_kbps(kbps);
        let Some((picture, key)) = encoder.encode(&image, started.elapsed().as_millis() as u64)? else { continue };
        if picture.len() + 5 > MAX_PICTURE {
            return Err("the picture is too large".into());
        }
        owed = false;
        if !changed && !key && picture.len() < SHARP {
            settle = 0;
        }
        if key {
            last_key = Some(now);
        }
        pace.sent(picture.len(), Instant::now());
        if out.send((line, picture, What::Picture { key })).is_err() {
            return Ok(());
        }
    }
}

/// Makes pieces of 20 ms out of sound in stereo.
struct SoundEncoder {
    opus: audiopus::coder::Encoder,
    rest: Vec<f32>,
}

impl SoundEncoder {
    const PIECE: usize = 2 * duskhope_protocol::FRAME_SAMPLES;

    fn new() -> Result<Self, String> {
        use audiopus::{coder::Encoder, Application, Bitrate, Channels, SampleRate};
        let mut opus = Encoder::new(SampleRate::Hz48000, Channels::Stereo, Application::Audio).map_err(|e| e.to_string())?;
        opus.set_bitrate(Bitrate::BitsPerSecond(128_000)).map_err(|e| e.to_string())?;
        Ok(Self { opus, rest: Vec::new() })
    }

    fn push(&mut self, some: &[f32], mut to: impl FnMut(&[u8])) {
        self.rest.extend_from_slice(some);
        let whole = self.rest.len() - self.rest.len() % Self::PIECE;
        let mut buf = [0; MAX_SOUND];
        for piece in self.rest[..whole].as_chunks::<{ Self::PIECE }>().0 {
            // Silence takes nothing.
            if piece.iter().all(|s| s.abs() < 1e-5) {
                continue;
            }
            match self.opus.encode_float(piece, &mut buf) {
                Ok(n) => to(&buf[..n]),
                Err(e) => tracing::warn!("sound: {e}"),
            }
        }
        self.rest.drain(..whole);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Sends over a connection of that speed for some seconds. Returns the last rate and the longest delay
    /// after the first moments.
    fn run(pace: &mut Pace, start: Instant, secs: u64, link_kbps: u64) -> (u32, Duration) {
        let mut free = start;
        let mut going: VecDeque<Instant> = VecDeque::new();
        let mut worst = Duration::ZERO;
        for ms in (0..secs * 1000).step_by(5) {
            let now = start + Duration::from_millis(ms);
            while going.front().is_some_and(|t| *t <= now) {
                going.pop_front();
                pace.arrived(1, now);
            }
            if ms % 65 == 0 {
                if let Some(kbps) = pace.next(now) {
                    let bytes = if ms == 0 { 300_000 } else { kbps as usize * 1000 / 8 / 15 };
                    pace.sent(bytes, now);
                    free = free.max(now) + Duration::from_micros(bytes as u64 * 8 * 1000 / link_kbps);
                    going.push_back(free + Duration::from_millis(40));
                    if ms > 5000 {
                        worst = worst.max(free - now);
                    }
                }
            }
        }
        (pace.kbps, worst)
    }

    #[test]
    fn a_count_that_makes_no_sense_does_no_harm() {
        let now = Instant::now();
        let mut p = Pace::new(4000, now);
        p.sent(1000, now);
        p.arrived(u32::MAX as usize, now + Duration::from_millis(30));
        assert!(p.on_the_way.is_empty() && p.next(now).is_some());
    }

    #[test]
    fn sends_what_gets_through() {
        let start = Instant::now();
        let mut fast = Pace::new(4000, start);
        assert_eq!(run(&mut fast, start, 20, 50_000).0, 4000);
        for link in [600, 1500, 3000] {
            let mut p = Pace::new(4000, start);
            let (kbps, worst) = run(&mut p, start, 30, link);
            assert!(u64::from(kbps) > link / 2 && u64::from(kbps) < link * 5 / 4, "{kbps} over {link}");
            assert!(worst < Duration::from_millis(600), "{worst:?} over {link}");
        }
    }
}
