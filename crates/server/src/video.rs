//! Passes on what people share: their screen or a camera. Pictures are not decoded here. Somebody who can't
//! keep up misses pictures until the next one that needs none before it, and nobody else notices.

use std::{
    collections::{HashMap, VecDeque},
    sync::{
        atomic::{AtomicU32, Ordering},
        Arc,
    },
    time::{Duration, Instant},
};

use duskhope_protocol::{
    encode_frame,
    video::{ShareInfo, VideoKind, VideoNote, VideoReq, VideoResp, ALIVE_SECS, MAX_PICTURE, MAX_SOUND},
    ChannelId, ShareId, UserId,
};
use parking_lot::Mutex;
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    sync::{watch, Notify},
};
use tracing::info;

use crate::{limits::Admitted, state::State, Conn};

/// What one viewer needs at least, in kbit/s: the app shares no picture that takes less. So this says how many
/// can watch within the limit for all of them.
const LEAST_KBPS: usize = 150;
/// At once in one channel.
pub const MAX_SHARES: usize = 4;
const MAX_VIEWERS: usize = 64;
/// Pictures on the way to somebody who watches. More would only make them see everything later.
const ON_THE_WAY: u32 = 8;
/// Pictures that wait for them to get through, about a second.
const WAITING: usize = 15;
const WAITING_BYTES: usize = MAX_PICTURE;
/// Pieces of sound that wait, one second.
const WAITING_SOUND: usize = 50;
/// Somebody who takes nothing for this long is gone.
const PATIENCE: Duration = Duration::from_secs(20);

type Picture = Arc<Vec<u8>>;

#[derive(Default)]
struct Queue {
    pictures: VecDeque<Picture>,
    sound: VecDeque<Picture>,
    /// Pictures were dropped, or none came yet: the others make no sense before a whole one.
    needs_key: bool,
}

impl Queue {
    fn put(&mut self, picture: &Picture, key: bool) {
        if key {
            self.pictures.clear();
            self.needs_key = false;
        } else if self.needs_key {
            return;
        } else if self.pictures.len() >= WAITING || self.pictures.iter().map(|p| p.len()).sum::<usize>() + picture.len() > WAITING_BYTES {
            self.pictures.clear();
            self.needs_key = true;
            return;
        }
        self.pictures.push_back(picture.clone());
    }
}

struct Viewer {
    /// Their client knows what to do with sound.
    hears: bool,
    queue: Mutex<Queue>,
    news: Notify,
    over: watch::Sender<bool>,
}

pub struct Share {
    pub info: ShareInfo,
    viewers: Mutex<HashMap<UserId, Arc<Viewer>>>,
    note: Mutex<VideoNote>,
    news: Notify,
    over: watch::Sender<bool>,
}

impl Share {
    pub fn new(info: ShareInfo) -> Arc<Self> {
        Arc::new(Self { info, viewers: Mutex::default(), note: Mutex::default(), news: Notify::new(), over: watch::channel(false).0 })
    }

    fn change(&self, change: impl FnOnce(&mut VideoNote)) {
        change(&mut self.note.lock());
        self.news.notify_one();
    }

    fn picture(&self, picture: Vec<u8>, key: bool) {
        let picture = Arc::new(picture);
        for v in self.viewers.lock().values() {
            v.queue.lock().put(&picture, key);
            v.news.notify_one();
        }
        self.change(|n| n.arrived = n.arrived.wrapping_add(1));
    }

    fn sound(&self, sound: Vec<u8>) {
        let sound = Arc::new(sound);
        for v in self.viewers.lock().values().filter(|v| v.hears) {
            let mut q = v.queue.lock();
            if q.sound.len() >= WAITING_SOUND {
                q.sound.pop_front();
            }
            q.sound.push_back(sound.clone());
            drop(q);
            v.news.notify_one();
        }
    }

    /// `None` if too many watch already.
    fn add(&self, user: UserId, hears: bool) -> Option<Arc<Viewer>> {
        let queue = Mutex::new(Queue { needs_key: true, ..Default::default() });
        let viewer = Arc::new(Viewer { hears, queue, news: Notify::new(), over: watch::channel(false).0 });
        let mut viewers = self.viewers.lock();
        if viewers.len() >= MAX_VIEWERS && !viewers.contains_key(&user) {
            return None;
        }
        // Whoever watches again has lost the earlier connection.
        if let Some(old) = viewers.insert(user, viewer.clone()) {
            old.over.send_replace(true);
        }
        let n = viewers.len() as u32;
        self.change(|note| (note.viewers, note.keys) = (n, note.keys.wrapping_add(1)));
        Some(viewer)
    }

    pub fn end_viewer(&self, user: UserId) {
        let mut viewers = self.viewers.lock();
        if let Some(v) = viewers.remove(&user) {
            v.over.send_replace(true);
            let n = viewers.len() as u32;
            self.change(|note| note.viewers = n);
        }
    }

    fn left(&self, user: UserId, viewer: &Arc<Viewer>) {
        let mine = self.viewers.lock().get(&user).is_some_and(|v| Arc::ptr_eq(v, viewer));
        if mine {
            self.end_viewer(user);
        }
    }

    pub fn end(&self) {
        self.over.send_replace(true);
        for (_, v) in self.viewers.lock().drain() {
            v.over.send_replace(true);
        }
    }
}

/// Everything that is shared now. Locked after the tables of [`State`], never before.
pub struct Shares {
    pub all: Mutex<HashMap<ShareId, Arc<Share>>>,
    next: AtomicU32,
    /// 0: nobody may share anything.
    pub max_kbps: u32,
    total: Total,
}

impl Shares {
    pub fn new(max_kbps: u32) -> Self {
        Self { all: Mutex::default(), next: AtomicU32::new(1), max_kbps, total: Total::default() }
    }

    /// What may go to all viewers together. 0: as much as it takes.
    pub fn limit(&mut self, kbps: u32) {
        self.total = Total::new(kbps);
    }

    /// Whether what may go out is enough for one more. Whoever watches this already only comes back.
    fn has_room(&self, share: &Share, user: UserId) -> bool {
        let Some(most) = self.total.viewers() else { return true };
        // On its own, so that the viewers are not locked twice.
        let comes_back = share.viewers.lock().contains_key(&user);
        comes_back || self.all.lock().values().map(|s| s.viewers.lock().len()).sum::<usize>() < most
    }

    /// Whether somebody shares something, or watches.
    pub fn busy(&self, user: UserId) -> bool {
        self.all.lock().values().any(|s| s.info.user == user || s.viewers.lock().contains_key(&user))
    }

    pub fn next_id(&self) -> ShareId {
        self.next.fetch_add(1, Ordering::Relaxed)
    }

    pub fn in_channel(&self, channel: ChannelId) -> Vec<ShareInfo> {
        let mut found: Vec<ShareInfo> = self.all.lock().values().filter(|s| s.info.channel == channel).map(|s| s.info.clone()).collect();
        found.sort_unstable_by_key(|s| s.id);
        found
    }
}

async fn over(of: &watch::Sender<bool>) {
    let _ = of.subscribe().wait_for(|over| *over).await;
}

async fn reply(sock: &mut Conn, r: VideoResp) -> anyhow::Result<()> {
    sock.write_all(&encode_frame(&r)?).await?;
    Ok(())
}

/// Without the flush, TLS keeps the end back when the connection is full, until something else is sent.
async fn write(to: &mut (impl AsyncWrite + Unpin), data: &[u8]) -> anyhow::Result<()> {
    tokio::time::timeout(PATIENCE, async {
        to.write_all(data).await?;
        to.flush().await
    })
    .await??;
    Ok(())
}

pub async fn handle(state: Arc<State>, mut sock: Conn, req: VideoReq, admitted: Admitted) -> anyhow::Result<()> {
    let (VideoReq::Share { token, .. } | VideoReq::Watch { token, .. }) = &req;
    let Some(user) = state.auth_token(token) else {
        return reply(&mut sock, VideoResp::Err("unauthorized".into())).await;
    };
    drop(admitted);
    match req {
        VideoReq::Share { kind, .. } => match state.start_share(&user, kind) {
            Ok(share) => {
                info!("{} shares {}", user.name, if kind == VideoKind::Screen { "their screen" } else { "a camera" });
                let result = receive(&mut sock, &share, state.shares.max_kbps, &state.shares.total).await;
                state.end_share(share.info.id);
                info!("{} shares no more", user.name);
                let _ = tokio::time::timeout(Duration::from_secs(2), sock.shutdown()).await;
                result
            }
            Err(why) => reply(&mut sock, VideoResp::Err(why.into())).await,
        },
        VideoReq::Watch { id, .. } => {
            let Some(share) = state.share_for(&user, id) else {
                return reply(&mut sock, VideoResp::Err("this is not shared any more".into())).await;
            };
            let viewer = state.shares.has_room(&share, user.id).then(|| share.add(user.id, user.level() >= 4)).flatten();
            let Some(viewer) = viewer else {
                return reply(&mut sock, VideoResp::Err("too many people are watching".into())).await;
            };
            // They may have left the channel in between.
            if state.share_for(&user, id).is_none() {
                share.end_viewer(user.id);
            }
            let result = send(&mut sock, &share, &viewer, &state.shares.total).await;
            share.left(user.id, &viewer);
            let _ = tokio::time::timeout(Duration::from_secs(2), sock.shutdown()).await;
            result
        }
    }
}

/// Lets through so much and makes the rest wait, so that the sender notices and sends less.
struct Allowance {
    left: f64,
    per_sec: f64,
    burst: f64,
    last: Instant,
}

impl Allowance {
    /// Whole pictures are much larger than the others.
    const BURST: f64 = 2.0 * MAX_PICTURE as f64;

    /// For what one person shares. The app stays below the limit on average, so there is some room above it.
    fn new(max_kbps: u32) -> Self {
        Self::of(f64::from(max_kbps) * 125.0 * 1.5, Self::BURST)
    }

    fn of(per_sec: f64, burst: f64) -> Self {
        Self { left: burst, per_sec, burst, last: Instant::now() }
    }

    fn take(&mut self, bytes: usize, now: Instant) -> Duration {
        self.left = (self.left + (now - self.last).as_secs_f64() * self.per_sec).min(self.burst) - bytes as f64;
        self.last = now;
        Duration::from_secs_f64((-self.left).max(0.0) / self.per_sec)
    }
}

/// What goes to all viewers of the server together. They take what there is, and when that was too much, the next
/// pictures of everyone who shares wait. Their apps notice, as with a slow connection, and send less.
#[derive(Default)]
struct Total(Option<(u32, Mutex<Allowance>)>);

impl Total {
    fn new(kbps: u32) -> Self {
        let per_sec = f64::from(kbps) * 125.0;
        Self((kbps > 0).then(|| (kbps, Mutex::new(Allowance::of(per_sec, per_sec)))))
    }

    /// How many can watch at the same time. `None`: any number.
    fn viewers(&self) -> Option<usize> {
        self.0.as_ref().map(|(kbps, _)| (*kbps as usize / LEAST_KBPS).max(1))
    }

    /// This much goes out. Returns how long nothing more should.
    fn spend(&self, bytes: usize) -> Duration {
        self.0.as_ref().map_or(Duration::ZERO, |(_, a)| {
            let mut a = a.lock();
            a.take(bytes, Instant::now())
        })
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Picture { key: bool },
    Sound,
}

async fn read_picture(from: &mut (impl AsyncRead + Unpin)) -> anyhow::Result<(Vec<u8>, Kind)> {
    let mut head = [0; 5];
    from.read_exact(&mut head).await?;
    let [a, b, c, d, kind] = head;
    let (kind, most) = match kind {
        0 | 1 => (Kind::Picture { key: kind == 1 }, MAX_PICTURE),
        2 => (Kind::Sound, MAX_SOUND + head.len()),
        _ => anyhow::bail!("not a picture"),
    };
    let len = u32::from_le_bytes([a, b, c, d]) as usize;
    anyhow::ensure!(len > 1 && len + 4 <= most, "not a picture");
    let mut picture = Vec::new();
    picture.extend_from_slice(&head);
    // Memory grows only with what really arrives.
    let got = from.take(len as u64 - 1).read_to_end(&mut picture).await?;
    anyhow::ensure!(got == len - 1, "connection lost");
    Ok((picture, kind))
}

async fn receive(sock: &mut Conn, share: &Share, max_kbps: u32, total: &Total) -> anyhow::Result<()> {
    reply(sock, VideoResp::Ok { id: share.info.id }).await?;
    let (mut rd, mut wr) = tokio::io::split(sock);
    let pictures = async {
        let mut allowance = Allowance::new(max_kbps);
        loop {
            let (picture, kind) = read_picture(&mut rd).await?;
            let wait = allowance.take(picture.len(), Instant::now()).max(total.spend(0));
            if !wait.is_zero() {
                tokio::time::sleep(wait).await;
            }
            match kind {
                Kind::Picture { key } => share.picture(picture, key),
                Kind::Sound => share.sound(picture),
            }
        }
    };
    let notes = async {
        loop {
            let note = *share.note.lock();
            write(&mut wr, &encode_frame(&note)?).await?;
            // Also without news, to show that we are here.
            let _ = tokio::time::timeout(Duration::from_secs(ALIVE_SECS), share.news.notified()).await;
        }
    };
    tokio::select! {
        r = pictures => r,
        r = notes => r,
        () = over(&share.over) => Ok(()),
    }
}

async fn send(sock: &mut Conn, share: &Share, viewer: &Viewer, total: &Total) -> anyhow::Result<()> {
    reply(sock, VideoResp::Ok { id: share.info.id }).await?;
    let (mut rd, mut wr) = tokio::io::split(sock);
    let (sent, arrived) = (AtomicU32::new(0), AtomicU32::new(0));
    let arrivals = async {
        let mut buf = [0; 64];
        loop {
            let n = rd.read(&mut buf).await?;
            if n == 0 {
                return anyhow::Ok(());
            }
            arrived.fetch_add(n as u32, Ordering::Relaxed);
            viewer.news.notify_one();
        }
    };
    let pictures = async {
        // When they last took something, or had nothing to take.
        let (mut well, mut asked) = (Instant::now(), false);
        loop {
            let on_the_way = sent.load(Ordering::Relaxed).wrapping_sub(arrived.load(Ordering::Relaxed));
            anyhow::ensure!(on_the_way <= ON_THE_WAY, "more pictures arrived than were sent");
            let (sound, next, needs_key) = {
                let mut q = viewer.queue.lock();
                (std::mem::take(&mut q.sound), if on_the_way < ON_THE_WAY { q.pictures.pop_front() } else { None }, q.needs_key)
            };
            // First: a large picture would make it late. A viewer never says that it arrived.
            for piece in &sound {
                total.spend(piece.len());
                write(&mut wr, piece).await?;
            }
            if let Some(picture) = next {
                total.spend(picture.len());
                sent.fetch_add(1, Ordering::Relaxed);
                write(&mut wr, &picture).await?;
                (well, asked) = (Instant::now(), false);
                continue;
            }
            if on_the_way == 0 {
                well = Instant::now();
                // Not earlier: they would only fall behind again.
                if needs_key && !asked {
                    asked = true;
                    share.change(|n| n.keys = n.keys.wrapping_add(1));
                }
            }
            anyhow::ensure!(well.elapsed() < PATIENCE, "somebody who watched went silent");
            if !sound.is_empty() {
                continue;
            }
            if tokio::time::timeout(Duration::from_secs(ALIVE_SECS), viewer.news.notified()).await.is_err() {
                write(&mut wr, &[0; 4]).await?;
            }
        }
    };
    tokio::select! {
        r = arrivals => r,
        r = pictures => r,
        () = over(&viewer.over) => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn who_falls_behind_goes_on_with_a_whole_picture() {
        let mut q = Queue { needs_key: true, ..Default::default() };
        let p = |n: u8| Arc::new(vec![n]);
        q.put(&p(0), false);
        assert!(q.pictures.is_empty(), "makes no sense without a whole one");
        for n in 1..=WAITING as u8 {
            q.put(&p(n), n == 1);
        }
        assert!(q.pictures.len() == WAITING && !q.needs_key);
        q.put(&p(99), false);
        assert!(q.pictures.is_empty() && q.needs_key);
        q.put(&p(100), false);
        q.put(&p(101), true);
        q.put(&p(102), false);
        assert_eq!(q.pictures.iter().map(|p| p[0]).collect::<Vec<_>>(), [101, 102]);
        q.put(&p(103), true);
        assert_eq!(q.pictures.iter().map(|p| p[0]).collect::<Vec<_>>(), [103], "what came before it is old");
        q.put(&Arc::new(vec![0; WAITING_BYTES]), false);
        assert!(q.needs_key, "no more memory than that");
    }

    #[test]
    fn all_viewers_together_have_a_limit() {
        let none = Total::new(0);
        assert_eq!((none.viewers(), none.spend(usize::MAX)), (None, Duration::ZERO));
        // A megabyte per second, and one at once.
        let total = Total::new(8000);
        assert_eq!(total.viewers(), Some(53));
        assert_eq!(total.spend(1_000_000), Duration::ZERO);
        let wait = total.spend(2_000_000);
        assert!(wait > Duration::from_millis(1900) && wait <= Duration::from_secs(2), "{wait:?}");
        assert!(total.spend(0) > Duration::from_millis(1900), "asking costs nothing, and does not make it shorter");
        assert_eq!(Total::new(1).viewers(), Some(1));
    }

    #[test]
    fn too_much_has_to_wait() {
        let mut a = Allowance::new(1000);
        let start = a.last;
        assert_eq!(a.take(Allowance::BURST as usize, start), Duration::ZERO);
        let second = 187_500;
        assert_eq!(a.take(second, start), Duration::from_secs(1));
        assert_eq!(a.take(second, start + Duration::from_secs(2)), Duration::ZERO);
    }
}
