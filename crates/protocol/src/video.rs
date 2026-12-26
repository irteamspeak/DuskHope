//! Sharing the screen or a camera. Whoever shares and everyone who watches has a connection of their own,
//! so that pictures never hold up anything else. The server passes the pictures on without looking at them.
//!
//! After the [`Hello::Video`](crate::Hello::Video) and a [`VideoResp`]:
//! * who shares sends pictures, and the server sends a [`VideoNote`] whenever something in it changes;
//! * who watches gets pictures, and sends one byte for each that arrived.
//!
//! A picture is `[u32 le length][1 if it needs none before it, else 0][H.264, Annex B]`. The length counts
//! everything after it. Nothing, with a length of 0, only shows that the connection still works.
//!
//! From level 4 on there can be sound between them: `[u32 le length][2][Opus, 20 ms in stereo]`. It does not
//! count as a picture, and only viewers of that level get it.

use serde::{Deserialize, Serialize};

use crate::{ChannelId, ShareId, UserId};

/// The longest picture, with what is in front of it.
pub const MAX_PICTURE: usize = 4 << 20;
/// The longest piece of sound, in bytes.
pub const MAX_SOUND: usize = 1500;
/// At least this often, in seconds, something comes from the server.
pub const ALIVE_SECS: u64 = 5;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum VideoKind {
    Screen,
    Camera,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ShareInfo {
    pub id: ShareId,
    pub user: UserId,
    pub channel: ChannelId,
    pub kind: VideoKind,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum VideoReq {
    /// Share in the channel we are in. Ends when we leave it.
    Share { token: [u8; 16], kind: VideoKind },
    Watch { token: [u8; 16], id: ShareId },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum VideoResp {
    Ok { id: ShareId },
    Err(String),
}

/// How things are, for whoever shares.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct VideoNote {
    /// While nobody watches, nothing has to be sent.
    pub viewers: u32,
    /// Grows when somebody needs a picture that needs none before it.
    pub keys: u32,
    /// How many pictures have arrived.
    pub arrived: u32,
}

/// The beginning of a picture of so many bytes.
pub fn picture_head(key: bool, bytes: usize) -> [u8; 5] {
    let [a, b, c, d] = (bytes as u32 + 1).to_le_bytes();
    [a, b, c, d, key.into()]
}

/// The beginning of a piece of sound of so many bytes.
pub fn sound_head(bytes: usize) -> [u8; 5] {
    let [a, b, c, d] = (bytes as u32 + 1).to_le_bytes();
    [a, b, c, d, 2]
}
