//! What sending and receiving files has in common on both kinds of servers.

use std::{
    io,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicU32, Ordering},
        Arc,
    },
    time::{Duration, Instant},
};

use crossbeam_channel::{Receiver, Sender};
use tokio::{
    fs::File,
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
};

use crate::Transfer;

pub const LOST: &str = "connection lost";
pub const UNREACHABLE: &str = "the server's port for files can't be reached";
pub const TOO_LARGE: &str = "the file is too large";
/// How long to wait for the other side before giving up.
pub const PATIENCE: Duration = Duration::from_secs(10);
/// The same in the middle of a file.
const IDLE: Duration = Duration::from_secs(30);
const CHUNK: usize = 64 * 1024;

pub type Wake = Arc<dyn Fn() + Send + Sync>;

/// Tells whoever asked for a transfer how it is going. Dropped before its end, it says that the
/// connection was lost.
pub struct Report {
    tx: Sender<Transfer>,
    wake: Wake,
    now: Transfer,
    told: Option<Instant>,
}

impl Report {
    pub fn new(name: String, upload: bool, total: u64, wake: Wake) -> (Self, Receiver<Transfer>) {
        let (tx, rx) = crossbeam_channel::unbounded();
        let now = Transfer { name, upload, done: 0, total, finished: false, error: None };
        (Self { tx, wake, now, told: None }, rx)
    }

    pub fn name(&self) -> &str {
        &self.now.name
    }

    fn start(&mut self, total: u64) {
        (self.now.done, self.now.total, self.told) = (0, total, None);
    }

    fn add(&mut self, bytes: usize) {
        self.now.done += bytes as u64;
        // A picture of it now and then is enough.
        if self.now.done >= self.now.total || self.told.is_none_or(|t| t.elapsed() >= Duration::from_millis(50)) {
            self.told = Some(Instant::now());
            self.tell();
        }
    }

    fn tell(&self) {
        let _ = self.tx.send(self.now.clone());
        (self.wake)();
    }

    pub fn end(mut self, result: Result<(), String>) {
        (self.now.finished, self.now.error) = (true, result.err());
        self.tell();
    }
}

impl Drop for Report {
    fn drop(&mut self) {
        if !self.now.finished {
            (self.now.finished, self.now.error) = (true, Some(LOST.into()));
            self.tell();
        }
    }
}

/// A file to send, and its size.
pub async fn open(path: &Path) -> Result<(File, u64), String> {
    let unreadable = |_| "the file could not be read".to_string();
    let about = tokio::fs::metadata(path).await.map_err(unreadable)?;
    if about.is_dir() {
        return Err("a folder can't be sent, only files".into());
    }
    if about.len() == 0 {
        return Err("the file is empty".into());
    }
    Ok((File::open(path).await.map_err(unreadable)?, about.len()))
}

async fn in_time<T>(what: impl std::future::Future<Output = io::Result<T>>) -> Result<T, String> {
    match tokio::time::timeout(IDLE, what).await {
        Ok(Ok(t)) => Ok(t),
        _ => Err(LOST.into()),
    }
}

/// Send exactly `size` bytes, as announced.
pub async fn send(file: &mut File, to: &mut (impl AsyncWrite + Unpin), size: u64, report: &mut Report) -> Result<(), String> {
    report.start(size);
    let (mut buf, mut left) = (vec![0; CHUNK], size);
    while left > 0 {
        let want = left.min(CHUNK as u64) as usize;
        let n = file.read(&mut buf[..want]).await.unwrap_or(0);
        if n == 0 {
            return Err("the file could not be read".into()); // or it got shorter
        }
        in_time(to.write_all(&buf[..n])).await?;
        left -= n as u64;
        report.add(n);
    }
    in_time(to.flush()).await
}

/// Take in a file of `size` bytes and put it at `dest`, all at once: nobody should take half a file
/// for a whole one.
pub async fn receive(from: &mut (impl AsyncRead + Unpin), dest: &Path, size: u64, report: &mut Report) -> Result<(), String> {
    report.start(size);
    let mut part = Part::beside(dest).await.map_err(|e| unsaved(&e))?;
    let (mut buf, mut left) = (vec![0; CHUNK], size);
    while left > 0 {
        let want = left.min(CHUNK as u64) as usize;
        let n = in_time(from.read(&mut buf[..want])).await?;
        if n == 0 {
            return Err(LOST.into());
        }
        part.file().write_all(&buf[..n]).await.map_err(|e| unsaved(&e))?;
        left -= n as u64;
        report.add(n);
    }
    part.keep(dest).await.map_err(|e| unsaved(&e))
}

fn unsaved(e: &io::Error) -> String {
    tracing::warn!("download not saved: {e}");
    match e.kind() {
        io::ErrorKind::StorageFull | io::ErrorKind::QuotaExceeded => "there is no space left on this device",
        _ => "the file could not be saved there",
    }
    .into()
}

/// A download that is not complete yet. It is deleted unless it is kept.
struct Part {
    path: PathBuf,
    file: Option<File>,
}

impl Part {
    async fn beside(dest: &Path) -> io::Result<Self> {
        static COUNT: AtomicU32 = AtomicU32::new(0);
        // The name of the file itself may already be as long as names can be.
        let name = format!(".duskhope-{}-{}.part", std::process::id(), COUNT.fetch_add(1, Ordering::Relaxed));
        let path = dest.with_file_name(name);
        let file = File::create(&path).await?;
        Ok(Self { path, file: Some(file) })
    }

    fn file(&mut self) -> &mut File {
        self.file.as_mut().expect("open until it is kept")
    }

    async fn keep(mut self, dest: &Path) -> io::Result<()> {
        let mut file = self.file.take().expect("kept once");
        file.flush().await?;
        // Windows does not rename open files.
        drop(file.into_std().await);
        tokio::fs::rename(&self.path, dest).await
    }
}

impl Drop for Part {
    fn drop(&mut self) {
        self.file = None;
        let _ = std::fs::remove_file(&self.path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run<T>(what: impl std::future::Future<Output = T>) -> T {
        tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(what)
    }

    fn folder(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("duskhope-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn only_a_complete_download_gets_its_name() {
        let dir = folder("receive");
        let dest = dir.join("عکس من.bin");
        std::fs::write(&dest, b"old").unwrap();
        let get = |bytes: &'static [u8], size| {
            let (mut report, rx) = Report::new("x".into(), false, size, Arc::new(|| {}));
            let result = run(receive(&mut &bytes[..], &dest, size, &mut report));
            report.end(result);
            let error = rx.try_iter().find(|t| t.finished).unwrap().error;
            (error, std::fs::read(&dest).unwrap(), std::fs::read_dir(&dir).unwrap().count())
        };
        assert_eq!(get(b"half", 8), (Some(LOST.into()), b"old".to_vec(), 1));
        // What comes after the file is not part of it.
        assert_eq!(get(b"complete and more", 8), (None, b"complete".to_vec(), 1));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn says_what_can_not_be_sent() {
        let dir = folder("open");
        std::fs::write(dir.join("empty"), b"").unwrap();
        let why = |path: PathBuf| run(open(&path)).unwrap_err();
        assert_eq!(why(dir.join("empty")), "the file is empty");
        assert_eq!(why(dir.join("none")), "the file could not be read");
        assert!(why(dir.clone()).contains("folder"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_forgotten_transfer_ends_too() {
        let (report, rx) = Report::new("x".into(), true, 1, Arc::new(|| {}));
        drop(report);
        assert_eq!(rx.recv().unwrap().error.as_deref(), Some(LOST));
    }
}
