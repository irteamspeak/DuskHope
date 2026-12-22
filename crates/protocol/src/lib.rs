//! DuskHope wire protocol.
//!
//! * **Control plane** (TCP): length-prefixed [`postcard`] frames carrying [`ClientMsg`] / [`ServerMsg`].
//! * **Voice plane** (UDP): ChaCha20-Poly1305 encrypted Opus frames, see [`voice`].
//! * **File plane** (TCP, one connection per transfer): see [`FileReq`] / [`FileResp`].

use serde::{de::DeserializeOwned, Deserialize, Serialize};

pub mod voice;

pub const DEFAULT_PORT: u16 = 7878;
pub const MAX_FRAME: usize = 1 << 20;
pub const MAX_CHAT_LEN: usize = 4000;
pub const SAMPLE_RATE: u32 = 48_000;
/// 20 ms of audio at 48 kHz.
pub const FRAME_SAMPLES: usize = 960;

pub type UserId = u32;
pub type ChannelId = u32;
pub type FileId = u64;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChannelInfo {
    pub id: ChannelId,
    pub name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UserInfo {
    pub id: UserId,
    pub name: String,
    pub channel: ChannelId,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileInfo {
    pub id: FileId,
    pub name: String,
    pub size: u64,
    pub from: UserId,
    pub channel: ChannelId,
}

/// First frame on every TCP connection: says what the connection is for.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum Hello {
    Control { name: String, password: String },
    File(FileReq),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum ClientMsg {
    Join { channel: ChannelId },
    Chat { text: String },
    Ping(u64),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum ServerMsg {
    Welcome {
        user: UserId,
        /// Per-session voice key (see `voice`). TODO: protect the control plane with TLS.
        voice_key: [u8; 32],
        /// Authorises file transfer connections for this session.
        file_token: [u8; 16],
        channels: Vec<ChannelInfo>,
        users: Vec<UserInfo>,
        files: Vec<FileInfo>,
    },
    UserJoined(UserInfo),
    UserLeft(UserId),
    UserMoved { user: UserId, channel: ChannelId },
    Chat { from: UserId, channel: ChannelId, text: String, ts_ms: u64 },
    FileShared(FileInfo),
    Pong(u64),
    Error(String),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum FileReq {
    Upload { token: [u8; 16], name: String, size: u64 },
    Download { token: [u8; 16], id: FileId },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum FileResp {
    /// Followed by `size` raw bytes (download) / accepted, send `size` bytes (upload).
    Ok { size: u64 },
    Err(String),
}

#[derive(Debug, thiserror::Error)]
pub enum ProtoError {
    #[error("frame too large")]
    TooLarge,
    #[error("decode: {0}")]
    Decode(#[from] postcard::Error),
}

/// Encode as `[u32 le length][postcard payload]`.
pub fn encode_frame<T: Serialize>(msg: &T) -> Result<Vec<u8>, ProtoError> {
    let body = postcard::to_stdvec(msg)?;
    if body.len() > MAX_FRAME {
        return Err(ProtoError::TooLarge);
    }
    let mut out = Vec::with_capacity(4 + body.len());
    out.extend_from_slice(&(body.len() as u32).to_le_bytes());
    out.extend_from_slice(&body);
    Ok(out)
}

pub fn decode_body<T: DeserializeOwned>(body: &[u8]) -> Result<T, ProtoError> {
    Ok(postcard::from_bytes(body)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_hello_never_decodes_as_control() {
        for i in 0..20_000u32 {
            let mut token = [0u8; 16];
            for (j, b) in token.iter_mut().enumerate() {
                *b = (i.wrapping_mul(2654435761).rotate_left(j as u32 * 2) >> (j % 8)) as u8;
            }
            let req = FileReq::Upload { token, name: "a.txt".into(), size: i as u64 + 1 };
            let f = encode_frame(&Hello::File(req)).unwrap();
            assert!(matches!(decode_body::<Hello>(&f[4..]).unwrap(), Hello::File(_)));
        }
    }

    #[test]
    fn frame_roundtrip() {
        let f = encode_frame(&ClientMsg::Chat { text: "hi".into() }).unwrap();
        let len = u32::from_le_bytes(f[..4].try_into().unwrap()) as usize;
        assert_eq!(len, f.len() - 4);
        match decode_body::<ClientMsg>(&f[4..]).unwrap() {
            ClientMsg::Chat { text } => assert_eq!(text, "hi"),
            _ => panic!(),
        }
    }
}
