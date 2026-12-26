//! Files of the channels on a TeamSpeak server. The server is asked over the connection in `ts.rs`; the
//! files themselves go over a TCP connection each, in tasks of their own, so that voice never waits.

use std::{
    collections::{HashMap, HashSet, VecDeque},
    path::PathBuf,
    time::{Duration, Instant},
};

use tokio::{
    fs::File,
    io::AsyncReadExt,
    net::TcpStream,
    sync::mpsc::{unbounded_channel, UnboundedReceiver, UnboundedSender},
};
use tsclientlib::{
    data,
    messages::{c2s, s2c::InMessage},
    ChannelId as TsChannelId, Connection, Error, FiletransferHandle, MessageHandle, OutCommandExt, StreamItem, TsError,
};
use tsproto_types::crypto::encode_password;

use crate::{
    transfer::{self, Report, LOST, PATIENCE, TOO_LARGE, UNREACHABLE},
    ts_link::{self, Spot},
    ChannelId, Event, FileInfo,
};

/// Folders of a channel that are looked into. Each takes a question, and the server counts those.
const MAX_FOLDERS: usize = 10;
/// Files in the list of a channel, the newest.
const MAX_LISTED: usize = 1000;
/// The longest name, in bytes: servers keep files under it.
const MAX_NAME: usize = 200;
/// How many names to try for a file when there already are others with its name.
const MAX_TRIES: u32 = 100;
/// Between two looks at the list of files, for changes that others tell about.
const LOOK_AGAIN: Duration = Duration::from_secs(2);
/// How long to wait after the server found us too fast.
const SLOW_DOWN: Duration = Duration::from_secs(3);

pub enum Ask {
    Upload { path: PathBuf, report: Report },
    Download { spot: Spot, dest: PathBuf, limit: u64, report: Report },
    /// A picture of somebody or a group. Everything else goes first.
    Look { path: String, dest: PathBuf, limit: u64, report: Report },
    /// Look for new files in our channel.
    List,
}

pub const NOT_ALLOWED: &str = "you are not allowed to get files here";
pub const LIMIT: &str = "the server's limit for files is reached";

/// Something that a task has to say.
pub enum Note {
    Opened { file: File, size: u64, report: Report },
    Sent { id: u16, result: Result<(), String>, report: Report },
}

enum What {
    /// `file` is with the task that sends it, once the server is ready for it.
    Upload { file: Option<(File, Report)>, name: String, size: u64, tries: u32 },
    Download { dest: PathBuf, limit: u64, report: Report },
}

struct Job {
    what: What,
    channel: ChannelId,
    path: String,
    since: Instant,
    /// The command, until it is answered.
    asked: Option<MessageHandle>,
    /// How it ended on the server's side.
    verdict: Option<Result<(), String>>,
    /// The task's part of an upload is over.
    sent: Option<Report>,
    /// How often it was too fast for the server.
    refused: u32,
    /// Nobody waits for it, so the others go first.
    quiet: bool,
}

impl Job {
    fn new(what: What, channel: ChannelId, path: String) -> Self {
        Self { what, channel, path, since: Instant::now(), asked: None, verdict: None, sent: None, refused: 0, quiet: false }
    }

    fn end(self, result: Result<(), String>) {
        let report = match self.what {
            What::Upload { file, .. } => file.map(|(_, r)| r).or(self.sent),
            What::Download { report, .. } => Some(report),
        };
        // Otherwise a task has it. Its connection ends with the server's side.
        if let Some(report) = report {
            report.end(result);
        }
    }

    fn uploads(&self) -> bool {
        matches!(self.what, What::Upload { .. })
    }
}

#[derive(Default)]
struct List {
    channel: ChannelId,
    /// Folders to ask for, and the one we wait for.
    folders: VecDeque<String>,
    asked: Option<(MessageHandle, Instant)>,
    seen: HashSet<String>,
    found: Vec<(i64, FileInfo)>,
    /// When to look again.
    due: Option<Instant>,
}

/// A file that others can be told about.
pub struct Shared {
    pub channel: ChannelId,
    pub text: String,
}

pub struct Files {
    host: String,
    port: u16,
    notes: UnboundedSender<Note>,
    jobs: HashMap<u16, Job>,
    next: u16,
    /// Not asked for yet: servers refuse commands that come too fast.
    waiting: VecDeque<Job>,
    pause: Option<Instant>,
    list: List,
    /// The files that the channel's list showed last.
    known: HashSet<String>,
    /// Those that let us into a channel.
    passwords: HashMap<ChannelId, String>,
}

fn why(e: TsError, upload: bool) -> String {
    use TsError::*;
    match e {
        PermissionsClientInsufficient | Permissions if upload => "you are not allowed to send files here",
        PermissionsClientInsufficient | Permissions => NOT_ALLOWED,
        ChannelInvalidPassword => "the channel needs its password: enter it first",
        ChannelInvalidId => "the channel is gone",
        FileInvalidName | FileInvalidPath | FileAlreadyExists | FileAlreadyInUse if upload => "the server does not take a file with this name",
        FileAlreadyInUse => "the file is still on its way to the server",
        FileNotFound | FileNoFilesAvailable | FileInvalidName | FileInvalidPath => "the file is no longer there",
        FileTransferServerQuotaExceeded | FileTransferClientQuotaExceeded | FileTransferLimitReached => LIMIT,
        FileNoSpaceLeftOnDevice | FileExceedsFileSystemMaximumSize => "the server has no room for this file",
        FileCouldNotOpenConnection | FileTransferConnectionTimeout => UNREACHABLE,
        FileConnectionLost | FileTransferInterrupted | FileTransferCanceled | FileTransferReset => LOST,
        ChannelNoFiletransferSupported => "this server has no files",
        ClientIsFlooding => "you are sending too fast",
        e => return e.to_string(),
    }
    .into()
}

/// `name (2).ext` for the second try, and never longer than servers take.
fn numbered(name: &str, n: u32) -> String {
    let (stem, ending) = match name.rfind('.') {
        Some(dot) if dot > 0 && name.len() - dot <= 16 => name.split_at(dot),
        _ => (name, ""),
    };
    let number = if n > 1 { format!(" ({n})") } else { String::new() };
    let mut end = stem.len().min(MAX_NAME - ending.len() - number.len());
    while !stem.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}{number}{ending}", &stem[..end])
}

fn my_channel(st: &data::Connection) -> Option<ChannelId> {
    Some(st.clients.get(&st.own_client)?.channel.0 as u32).filter(|c| *c != 0)
}

impl Files {
    /// `host`: as typed, for the links that others get.
    pub fn new(address: &str, default_port: u16) -> (Self, UnboundedReceiver<Note>) {
        let (host, port) = crate::split_address(address, default_port).unwrap_or((address, default_port));
        let (notes, rx) = unbounded_channel();
        let files = Self { host: host.into(), port, notes, jobs: HashMap::new(), next: 1, waiting: VecDeque::new(), pause: None, list: List::default(), known: HashSet::new(), passwords: HashMap::new() };
        (files, rx)
    }

    pub fn entered(&mut self, channel: ChannelId, password: Option<String>) {
        self.passwords.extend(password.map(|p| (channel, p)));
    }

    fn password(&self, channel: ChannelId) -> String {
        self.passwords.get(&channel).map(|p| encode_password(p.as_bytes())).unwrap_or_default()
    }

    pub fn ask(&mut self, con: &mut Connection, what: Ask) {
        match what {
            Ask::List => self.list.due = Some(Instant::now()),
            Ask::Upload { path, report } => {
                let notes = self.notes.clone();
                tokio::spawn(async move {
                    match transfer::open(&path).await {
                        Ok((file, size)) => drop(notes.send(Note::Opened { file, size, report })),
                        Err(e) => report.end(Err(e)),
                    }
                });
            }
            Ask::Look { path, dest, limit, report } => {
                self.waiting.push_back(Job { quiet: true, ..Job::new(What::Download { dest, limit, report }, 0, path) });
            }
            Ask::Download { spot, dest, limit, report } => {
                let ours = |st: &data::Connection| spot.server.as_ref().is_none_or(|s| *s == st.server.public_key.get_uid());
                if !con.get_state().is_ok_and(ours) {
                    report.end(Err("the file is on another server".into()));
                    return;
                }
                self.waiting.push_back(Job::new(What::Download { dest, limit, report }, spot.channel, spot.path));
            }
        }
    }

    /// Ask the server for the next one.
    fn start(&mut self, con: &mut Connection) {
        let next = self.waiting.iter().position(|j| !j.quiet).unwrap_or(0);
        let Some(mut job) = self.waiting.remove(next) else { return };
        let id = self.next;
        self.next = self.next.wrapping_add(1).max(1);
        let (channel_id, channel_password) = (TsChannelId(job.channel.into()), self.password(job.channel).into());
        let sent = match &job.what {
            What::Upload { size, .. } => c2s::OutInitUploadMessage::new(&mut std::iter::once(c2s::OutInitUploadPart {
                client_filetransfer_id: id,
                name: job.path.as_str().into(),
                channel_id,
                channel_password,
                size: *size,
                overwrite: false,
                resume: false,
                protocol: 1,
            })),
            What::Download { .. } => c2s::OutInitDownloadMessage::new(&mut std::iter::once(c2s::OutInitDownloadPart {
                client_filetransfer_id: id,
                name: job.path.as_str().into(),
                channel_id,
                channel_password,
                seek_position: 0,
                protocol: 1,
            })),
        }
        .send_with_result(con);
        match sent {
            Ok(handle) => {
                (job.asked, job.since) = (Some(handle), Instant::now());
                self.jobs.insert(id, job);
            }
            Err(_) => job.end(Err(LOST.into())),
        }
    }

    pub fn noted(&mut self, con: &mut Connection, note: Note) -> Option<Shared> {
        match note {
            Note::Opened { file, size, report } => {
                let Some(channel) = con.get_state().ok().and_then(my_channel) else {
                    report.end(Err(LOST.into()));
                    return None;
                };
                let name = ts_link::clean_name(report.name());
                let path = |n: u32| format!("/{}", numbered(&name, n));
                let known = |p: &String| channel == self.list.channel && self.known.contains(p);
                let ours = |p: &String| self.jobs.values().chain(&self.waiting).any(|j| j.uploads() && j.channel == channel && j.path == *p);
                let tries = (1..MAX_TRIES).find(|n| !known(&path(*n)) && !ours(&path(*n))).unwrap_or(1);
                let path = path(tries);
                self.waiting.push_back(Job::new(What::Upload { file: Some((file, report)), name, size, tries }, channel, path));
                None
            }
            Note::Sent { id, result, report } => {
                // Without a job, the connection was lost.
                let job = self.jobs.get_mut(&id)?;
                job.sent = Some(report);
                // What the server said about it explains more.
                job.verdict.get_or_insert(result);
                self.finish(con, id)
            }
        }
    }

    /// Both sides have to be done with an upload.
    fn finish(&mut self, con: &mut Connection, id: u16) -> Option<Shared> {
        if self.jobs.get(&id).is_none_or(|j| j.sent.is_none() || j.verdict.is_none()) {
            return None;
        }
        let mut job = self.jobs.remove(&id)?;
        let result = job.verdict.take()?;
        let (fine, channel, path) = (result.is_ok(), job.channel, job.path.clone());
        let What::Upload { size, .. } = job.what else { return None };
        job.end(result);
        if !fine {
            self.remove(con, channel, &path);
            return None;
        }
        if self.list.channel == channel {
            self.list.due = Some(Instant::now());
            self.known.insert(path.clone());
        }
        let st = con.get_state().ok()?;
        // Others hear it in the channel that the file is in, or not at all.
        my_channel(st).filter(|c| *c == channel)?;
        let text = ts_link::message(&self.host, self.port, &st.server.public_key.get_uid(), channel, &path, size, crate::ts::now_ms() / 1000);
        Some(Shared { channel, text })
    }

    /// What is left of an upload that did not work out.
    fn remove(&self, con: &mut Connection, channel: ChannelId, path: &str) {
        let part = c2s::OutDeleteFilePart { channel_id: TsChannelId(channel.into()), channel_password: self.password(channel).into(), name: path.into() };
        let _ = c2s::OutDeleteFileMessage::new(&mut std::iter::once(part)).send_with_result(con);
    }

    /// The server's answer to a command, if it was one of ours.
    pub fn answered(&mut self, con: &mut Connection, handle: MessageHandle, result: &Result<(), TsError>, emit: &impl Fn(Event)) -> bool {
        if self.list.asked.is_some_and(|(h, _)| h == handle) {
            match result {
                Ok(()) => {}
                // An empty folder.
                Err(TsError::DatabaseEmptyResult) => self.next_folder(con, emit),
                Err(TsError::ClientIsFlooding) => (self.list.asked, self.list.due) = (None, Some(Instant::now() + SLOW_DOWN)),
                Err(e) if self.list.seen.len() > 1 => {
                    tracing::info!("folder not listed: {e}");
                    self.next_folder(con, emit);
                }
                Err(e) => {
                    self.list.asked = None;
                    emit(Event::NoFiles(match e {
                        TsError::PermissionsClientInsufficient | TsError::Permissions => "you are not allowed to see the files here".into(),
                        e => why(*e, false),
                    }));
                }
            }
            return true;
        }
        let Some(id) = self.jobs.iter().find(|(_, j)| j.asked == Some(handle)).map(|(id, _)| *id) else { return false };
        match result {
            Ok(()) => {
                if let Some(job) = self.jobs.get_mut(&id) {
                    job.asked = None;
                }
            }
            Err(e) => self.refused(id, *e),
        }
        true
    }

    fn refused(&mut self, id: u16, e: TsError) {
        let Some(mut job) = self.jobs.remove(&id) else { return };
        let upload = job.uploads();
        match &mut job.what {
            What::Upload { name, tries, .. } if matches!(e, TsError::FileAlreadyExists | TsError::FileAlreadyInUse) && *tries < MAX_TRIES => {
                *tries += 1;
                job.path = format!("/{}", numbered(name, *tries));
                self.waiting.push_front(job);
            }
            _ if e == TsError::ClientIsFlooding && job.refused < 5 => {
                job.refused += 1;
                self.pause = Some(Instant::now() + SLOW_DOWN);
                self.waiting.push_front(job);
            }
            _ => job.end(Err(why(e, upload))),
        }
    }

    /// The part of the library's news that is about files.
    pub fn item(&mut self, con: &mut Connection, item: StreamItem, emit: &impl Fn(Event)) -> Option<Shared> {
        match item {
            StreamItem::FileUpload(FiletransferHandle(id), ready) => {
                let Some(What::Upload { file, size, .. }) = self.jobs.get_mut(&id).map(|j| &mut j.what) else { return None };
                let ((mut file, mut report), size, notes) = (file.take()?, *size, self.notes.clone());
                tokio::spawn(async move {
                    let result = upload(&mut file, ready.stream, size, &mut report).await;
                    let _ = notes.send(Note::Sent { id, result, report });
                });
                None
            }
            StreamItem::FileDownload(FiletransferHandle(id), mut ready) => {
                let What::Download { dest, limit, mut report } = self.jobs.remove(&id)?.what else { return None };
                if ready.size > limit {
                    report.end(Err(TOO_LARGE.into()));
                    return None;
                }
                tokio::spawn(async move {
                    let result = transfer::receive(&mut ready.stream, &dest, ready.size, &mut report).await;
                    report.end(result);
                });
                None
            }
            StreamItem::FiletransferFailed(FiletransferHandle(id), e) => {
                let job = self.jobs.get_mut(&id)?;
                match e {
                    Error::CommandError(e) if matches!(e.error, TsError::FileTransferComplete | TsError::Ok) => job.verdict = Some(Ok(())),
                    Error::CommandError(e) if matches!(job.what, What::Upload { file: None, .. }) => job.verdict = Some(Err(why(e.error, true))),
                    Error::CommandError(e) => self.refused(id, e.error),
                    _ => self.unreachable(con, id),
                }
                self.finish(con, id)
            }
            StreamItem::MessageEvent(InMessage::FileList(m)) => {
                for f in m.iter().filter(|f| f.channel_id.0 == u64::from(self.list.channel)) {
                    let path = format!("{}/{}", f.path.trim_end_matches('/'), f.name);
                    self.known.insert(path.clone());
                    if !f.is_file {
                        self.list.folders.push_back(path);
                        continue;
                    }
                    let spot = Spot { server: con.get_state().ok().map(|st| st.server.public_key.get_uid()), channel: self.list.channel, path };
                    let info = FileInfo { id: spot.id(), name: ts_link::clean_name(&f.name), size: f.size, from: 0, channel: self.list.channel };
                    // Seconds on TeamSpeak 3 and milliseconds on 6, but never both in a list.
                    self.list.found.push((f.date_time.unix_timestamp(), info));
                }
                None
            }
            StreamItem::MessageEvent(InMessage::FileListFinished(m)) => {
                if m.iter().any(|m| m.channel_id.0 == u64::from(self.list.channel)) {
                    self.next_folder(con, emit);
                }
                None
            }
            _ => None,
        }
    }

    fn unreachable(&mut self, con: &mut Connection, id: u16) {
        let Some(job) = self.jobs.remove(&id) else { return };
        if job.uploads() {
            self.remove(con, job.channel, &job.path);
        }
        job.end(Err(UNREACHABLE.into()));
    }

    /// Others say that there is a new file in a channel.
    pub fn heard_of(&mut self, channel: ChannelId) {
        if channel == self.list.channel && self.list.due.is_none() {
            self.list.due = Some(Instant::now() + LOOK_AGAIN);
        }
    }

    /// Now and then: what takes too long, and which channel we are in.
    pub fn tick(&mut self, con: &mut Connection, emit: &impl Fn(Event)) {
        // A running transfer looks after itself.
        let waits = |j: &Job| !matches!(j.what, What::Upload { file: None, .. });
        let late = self.jobs.iter().find(|(_, j)| waits(j) && j.since.elapsed() >= PATIENCE).map(|(id, j)| (*id, j.asked.is_some()));
        match late {
            Some((id, true)) => {
                if let Some(job) = self.jobs.remove(&id) {
                    job.end(Err("the server did not answer".into()));
                }
            }
            Some((id, false)) => self.unreachable(con, id),
            None => {}
        }

        if self.pause.is_none_or(|end| end <= Instant::now()) {
            self.pause = None;
            self.start(con);
        }

        let Some(here) = con.get_state().ok().and_then(my_channel) else { return };
        if here != self.list.channel {
            self.list = List { channel: here, due: Some(Instant::now()), ..List::default() };
            self.known.clear();
        }
        let busy = self.list.asked.is_some_and(|(_, at)| at.elapsed() < PATIENCE);
        if !busy && self.list.due.is_some_and(|at| at <= Instant::now()) {
            self.list = List { channel: here, folders: ["/".to_string()].into(), ..List::default() };
            self.known.clear();
            self.next_folder(con, emit);
        }
    }

    /// Ask for the next folder, or tell what was found.
    fn next_folder(&mut self, con: &mut Connection, emit: &impl Fn(Event)) {
        self.list.asked = None;
        while let Some(path) = self.list.folders.pop_front() {
            if self.list.seen.len() >= MAX_FOLDERS || !self.list.seen.insert(path.clone()) {
                continue;
            }
            let channel = self.list.channel;
            let part = c2s::OutFileListRequestPart { channel_id: TsChannelId(channel.into()), channel_password: self.password(channel).into(), path: path.into() };
            let sent = c2s::OutFileListRequestMessage::new(&mut std::iter::once(part)).send_with_result(con);
            self.list.asked = sent.ok().map(|h| (h, Instant::now()));
            return;
        }
        let mut found = std::mem::take(&mut self.list.found);
        found.sort_by_key(|(at, _)| *at);
        let old = found.len().saturating_sub(MAX_LISTED);
        emit(Event::Files(found.into_iter().skip(old).map(|(_, f)| f).collect()));
    }

    /// Nothing that was asked will be answered.
    pub fn lost(&mut self) {
        let all = self.jobs.drain().map(|(_, job)| job).chain(self.waiting.drain(..));
        all.for_each(|job| job.end(Err(LOST.into())));
        self.list = List::default();
    }
}

async fn upload(file: &mut File, mut to: TcpStream, size: u64, report: &mut Report) -> Result<(), String> {
    transfer::send(file, &mut to, size, report).await?;
    // It says nothing at the end, but hangs up once it has everything.
    match tokio::time::timeout(Duration::from_secs(60), to.read(&mut [0; 16])).await {
        Ok(Ok(0)) => Ok(()),
        _ => Err(LOST.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_another_name() {
        assert_eq!(numbered("a.tar.gz", 1), "a.tar.gz");
        assert_eq!(numbered("عکس من.png", 2), "عکس من (2).png");
        assert_eq!((numbered("README", 3), numbered(".env", 2)), ("README (3)".into(), ".env (2)".into()));
        for name in ["س".repeat(300) + ".png", "x".repeat(300), "a.".repeat(200)] {
            let long = numbered(&name, 12);
            assert!(long.len() <= MAX_NAME && long.contains(" (12)"), "{long}");
        }
        assert!(numbered(&("س".repeat(300) + ".png"), 2).ends_with(" (2).png"));
    }
}
