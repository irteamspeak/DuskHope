//! The files that people share: the list of them, which outlives a restart, and sending them.

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use duskhope_protocol::{encode_frame, ChannelId, ChannelInfo, FileId, FileInfo, FileReq, FileResp, UserId};
use serde::{Deserialize, Serialize};
use tokio::{
    fs::File,
    io::{AsyncReadExt, AsyncWriteExt},
};
use tracing::info;

use crate::{state::State, tls::write_private, Conn};

/// Whose a message or a file is: the account's, or without one only of this very session.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Owner {
    pub account: Option<String>,
    /// Ids begin again at 1 after a restart, so this one is not kept.
    #[serde(skip)]
    pub user: UserId,
}

impl Owner {
    pub fn is(&self, who: &Owner) -> bool {
        (self.user != 0 && self.user == who.user) || (self.account.is_some() && self.account == who.account)
    }
}

#[derive(Clone)]
pub struct Entry {
    pub info: FileInfo,
    pub by: String,
    pub owner: Owner,
}

/// On the disk. By the channel's name, like the chats.
#[derive(Serialize, Deserialize)]
struct Saved {
    id: FileId,
    name: String,
    size: u64,
    channel: String,
    by: String,
    account: Option<String>,
}

/// All shared files.
pub struct Shelf {
    path: PathBuf,
    names: HashMap<ChannelId, String>,
    pub files: HashMap<FileId, Entry>,
}

impl Shelf {
    /// Without a folder, for tests, only in memory.
    pub fn load(dir: &Path, channels: &[ChannelInfo]) -> Self {
        let path = if dir.as_os_str().is_empty() { PathBuf::new() } else { dir.join("file-list.json") };
        let mut shelf = Self { path, names: channels.iter().map(|c| (c.id, c.name.clone())).collect(), files: HashMap::new() };
        let Ok(json) = std::fs::read(&shelf.path) else { return shelf };
        match serde_json::from_slice::<Vec<Saved>>(&json) {
            Ok(saved) => {
                for f in saved {
                    let Some(c) = channels.iter().find(|c| c.name == f.channel) else { continue };
                    // Whoever runs the server may have deleted some.
                    if dir.join(format!("{}.bin", f.id)).exists() {
                        let info = FileInfo { id: f.id, name: f.name, size: f.size, from: 0, channel: c.id };
                        shelf.files.insert(f.id, Entry { info, by: f.by, owner: Owner { account: f.account, user: 0 } });
                    }
                }
            }
            Err(e) => {
                // Not written over: the files are still there.
                tracing::error!("cannot read {}: {e}", shelf.path.display());
                shelf.path = PathBuf::new();
            }
        }
        shelf
    }

    pub fn save(&self) {
        if self.path.as_os_str().is_empty() {
            return;
        }
        let saved = |e: &Entry| {
            let channel = self.names.get(&e.info.channel)?.clone();
            Some(Saved { id: e.info.id, name: e.info.name.clone(), size: e.info.size, channel, by: e.by.clone(), account: e.owner.account.clone() })
        };
        let mut all: Vec<Saved> = self.files.values().filter_map(saved).collect();
        all.sort_unstable_by_key(|f| f.id);
        let new = self.path.with_extension("new");
        let written = serde_json::to_vec(&all).map_err(Into::into).and_then(|json| write_private(&new, &json)).and_then(|()| std::fs::rename(&new, &self.path));
        if let Err(e) = written {
            tracing::error!("cannot save {}: {e}", self.path.display());
        }
    }

    /// The channels are these now.
    pub fn follow(&mut self, channels: &[ChannelInfo]) {
        self.names = channels.iter().map(|c| (c.id, c.name.clone())).collect();
        self.save();
    }

    pub fn disown(&mut self, account: &str) {
        for e in self.files.values_mut().filter(|e| e.owner.account.as_deref() == Some(account)) {
            e.owner.account = None;
        }
        self.save();
    }
}

async fn reply(sock: &mut Conn, r: FileResp) -> anyhow::Result<()> {
    sock.write_all(&encode_frame(&r)?).await?;
    Ok(())
}

/// An upload that sends nothing for this long is dropped, so it can't hold storage forever.
const IDLE: Duration = Duration::from_secs(60);

/// Write exactly `size` bytes to a new file; never overwrites one.
async fn receive(sock: &mut Conn, path: &Path, size: u64) -> anyhow::Result<()> {
    let mut f = File::options().write(true).create_new(true).open(path).await?;
    let result = async {
        let mut body = sock.take(size);
        let mut buf = vec![0u8; 64 * 1024];
        let mut copied = 0;
        while copied < size {
            let n = tokio::time::timeout(IDLE, body.read(&mut buf)).await??;
            anyhow::ensure!(n > 0, "upload truncated");
            f.write_all(&buf[..n]).await?;
            copied += n as u64;
        }
        f.flush().await?;
        Ok(())
    }
    .await;
    if result.is_err() {
        let _ = tokio::fs::remove_file(path).await;
    }
    result
}

/// Strip any path components and control characters from a client-supplied name.
fn sanitize(name: &str) -> String {
    let base = name.rsplit(['/', '\\']).next().unwrap_or("");
    let clean: String = base.chars().filter(|c| !c.is_control()).take(128).collect();
    if clean.trim().is_empty() { "file".into() } else { clean }
}

pub async fn handle(state: Arc<State>, mut sock: Conn, req: FileReq) -> anyhow::Result<()> {
    match req {
        FileReq::Upload { token, name, size } => {
            let Some(user) = state.auth_token(&token) else {
                return reply(&mut sock, FileResp::Err("unauthorized".into())).await;
            };
            if size == 0 || size > state.max_file_bytes {
                return reply(&mut sock, FileResp::Err("file size not allowed".into())).await;
            }
            let Some(room) = state.storage.reserve(size) else {
                return reply(&mut sock, FileResp::Err("the server's file storage is full".into())).await;
            };
            let info = state.register_file(&user, sanitize(&name), size);
            let path = state.files_dir.join(format!("{}.bin", info.id));
            reply(&mut sock, FileResp::Ok { size }).await?;
            receive(&mut sock, &path, size).await?;
            room.keep();
            info!("{} shared {} ({} bytes)", user.name, info.name, size);
            state.publish_file(&user, info);
            reply(&mut sock, FileResp::Ok { size }).await
        }
        FileReq::SetLook { token, what, size } => {
            let Some(user) = state.auth_token(&token) else {
                return reply(&mut sock, FileResp::Err("unauthorized".into())).await;
            };
            if size == 0 || size > what.max_size() {
                return reply(&mut sock, FileResp::Err("the picture is too large".into())).await;
            }
            if let Err(why) = state.may_set_look(&user, &what) {
                return reply(&mut sock, FileResp::Err(why.into())).await;
            }
            reply(&mut sock, FileResp::Ok { size }).await?;
            let mut picture = vec![0; size as usize];
            tokio::time::timeout(IDLE, sock.read_exact(&mut picture)).await??;
            let answer = match state.set_look(&user, &what, &picture) {
                Ok(()) => FileResp::Ok { size },
                Err(why) => FileResp::Err(why.into()),
            };
            reply(&mut sock, answer).await
        }
        FileReq::GetLook { token, what } => {
            if state.auth_token(&token).is_none() {
                return reply(&mut sock, FileResp::Err("unauthorized".into())).await;
            }
            let Some(picture) = state.roster.look(&what).and_then(|name| state.album.get(&name)) else {
                return reply(&mut sock, FileResp::Err("no such file".into())).await;
            };
            reply(&mut sock, FileResp::Ok { size: picture.len() as u64 }).await?;
            sock.write_all(&picture).await?;
            sock.flush().await?;
            Ok(())
        }
        FileReq::Download { token, id } => {
            let Some(user) = state.auth_token(&token) else {
                return reply(&mut sock, FileResp::Err("unauthorized".into())).await;
            };
            let Some(info) = state.file(&user, id) else {
                return reply(&mut sock, FileResp::Err("no such file".into())).await;
            };
            let mut f = File::open(state.files_dir.join(format!("{}.bin", info.id))).await?;
            reply(&mut sock, FileResp::Ok { size: info.size }).await?;
            tokio::io::copy(&mut f, &mut sock).await?;
            Ok(())
        }
    }
}
