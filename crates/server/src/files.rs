use std::{path::Path, sync::Arc, time::Duration};

use duskhope_protocol::{encode_frame, FileReq, FileResp};
use tokio::{
    fs::File,
    io::{AsyncReadExt, AsyncWriteExt},
};
use tracing::info;

use crate::{state::State, Conn};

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
            state.publish_file(&user.name, info);
            reply(&mut sock, FileResp::Ok { size }).await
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
