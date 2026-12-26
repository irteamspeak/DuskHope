use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use duskhope_protocol::{
    video::{VideoReq, MAX_PICTURE},
    ShareId,
};
use parking_lot::Mutex;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    sync::{mpsc, Notify},
};

use super::{
    picture::{Decoder, Frame},
    NoWay, PAUSE, SILENCE, TRIES,
};
use crate::{dusk::{Door, Place}, transfer::LOST};

/// A picture that nobody took for this long means that nobody looks: the window is minimized, or the phone
/// locked. Then nothing more is sent to us until somebody does.
const UNSEEN: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WatchStatus {
    /// Nothing to see yet, or not any more for a moment.
    Waiting,
    On,
    /// It ended, maybe with a reason.
    Over(String),
}

struct Inner {
    /// The newest, and since when one waits to be taken.
    frame: Mutex<Option<(Instant, Frame)>>,
    taken: Notify,
    status: Mutex<WatchStatus>,
    stop: Notify,
    wake: Box<dyn Fn() + Send + Sync>,
}

impl Inner {
    fn set(&self, status: WatchStatus) {
        let old = std::mem::replace(&mut *self.status.lock(), status.clone());
        if old != status {
            (self.wake)();
        }
    }

    fn unseen(&self) -> bool {
        self.frame.lock().as_ref().is_some_and(|(since, _)| since.elapsed() >= UNSEEN)
    }
}

/// We see what somebody shares, until this is dropped.
pub struct Watch {
    pub id: ShareId,
    inner: Arc<Inner>,
}

impl Watch {
    pub(crate) fn new(rt: &tokio::runtime::Runtime, door: Arc<Door>, place: Arc<Mutex<Place>>, id: ShareId, wake: impl Fn() + Send + Sync + 'static) -> Self {
        let inner = Arc::new(Inner { frame: Mutex::default(), taken: Notify::new(), status: Mutex::new(WatchStatus::Waiting), stop: Notify::new(), wake: Box::new(wake) });
        let on = inner.clone();
        rt.spawn(async move {
            tokio::select! {
                why = watch(&on, &door, &place, id) => on.set(WatchStatus::Over(why)),
                () = on.stop.notified() => {}
            }
        });
        Self { id, inner }
    }

    /// The newest picture, if there is one that was not taken yet.
    pub fn take(&self) -> Option<Frame> {
        let (_, frame) = self.inner.frame.lock().take()?;
        self.inner.taken.notify_one();
        Some(frame)
    }

    pub fn status(&self) -> WatchStatus {
        self.inner.status.lock().clone()
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        self.inner.stop.notify_one();
    }
}

async fn watch(on: &Arc<Inner>, door: &Door, place: &Mutex<Place>, id: ShareId) -> String {
    let mut tries = 0;
    while tries < TRIES {
        while on.unseen() {
            on.taken.notified().await;
        }
        let to = *place.lock();
        match door.video(to, VideoReq::Watch { token: to.file_token, id }).await {
            Ok(sock) => {
                if see(on, sock).await {
                    tries = 0;
                }
                on.set(WatchStatus::Waiting);
                if on.unseen() {
                    continue;
                }
            }
            Err(NoWay::Refused(why)) if why != "unauthorized" => return why,
            // Until the main connection is back, the server doesn't know us.
            Err(_) => {}
        }
        tries += 1;
        tokio::time::sleep(PAUSE).await;
    }
    LOST.into()
}

/// Until the connection ends; whether anything came.
async fn see(on: &Arc<Inner>, sock: crate::dusk::Conn) -> bool {
    let (mut rd, mut wr) = tokio::io::split(sock);
    let (picture_tx, picture_rx) = crossbeam_channel::unbounded::<Vec<u8>>();
    let (done_tx, mut done) = mpsc::unbounded_channel::<()>();
    {
        let on = on.clone();
        let run = move || {
            let Ok(mut decoder) = Decoder::new() else { return };
            for picture in &picture_rx {
                // Only the last of several is worth showing.
                match decoder.decode(&picture, picture_rx.is_empty()) {
                    Ok(Some(frame)) => {
                        let mut last = on.frame.lock();
                        let since = last.as_ref().map_or_else(Instant::now, |(since, _)| *since);
                        *last = Some((since, frame));
                        drop(last);
                        *on.status.lock() = WatchStatus::On;
                        (on.wake)();
                    }
                    Ok(None) => {}
                    Err(e) => {
                        tracing::warn!("a broken picture: {e}");
                        return; // and begin again with a whole one
                    }
                }
                if done_tx.send(()).is_err() {
                    return;
                }
            }
        };
        if std::thread::Builder::new().name("video-rx".into()).spawn(run).is_err() {
            return false;
        }
    }
    let mut any = false;
    let read = async {
        loop {
            let picture = tokio::time::timeout(SILENCE, async {
                let len = rd.read_u32_le().await? as usize;
                anyhow::ensure!(len <= MAX_PICTURE, "too long");
                let mut picture = vec![0; len];
                rd.read_exact(&mut picture).await?;
                anyhow::Ok(picture)
            });
            let Ok(Ok(mut picture)) = picture.await else { return };
            if !picture.is_empty() {
                any = true;
                picture.remove(0); // whether it is a whole one; the server starts with one
                if picture_tx.send(picture).is_err() {
                    return;
                }
            }
        }
    };
    // Those that wait here are not counted as arrived, so whoever is too slow gets fewer.
    let write = async {
        while done.recv().await.is_some() {
            if wr.write_all(&[0]).await.is_err() || wr.flush().await.is_err() {
                return;
            }
        }
    };
    let unseen = async {
        while !on.unseen() {
            tokio::time::sleep(PAUSE).await;
        }
    };
    tokio::select! {
        () = read => {}
        () = write => {}
        () = unseen => {}
    }
    any
}
