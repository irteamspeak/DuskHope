//! The music bot of a server, level 8. It is somebody in a channel, whom everyone there hears like anybody else. Only
//! DJs tell it what to do: whoever has an account that an admin made a DJ.

use serde::{Deserialize, Serialize};

use crate::{ChannelId, FileId, UserId};

/// Of a song that waits. The same one can wait twice.
pub type SongId = u64;

/// How many songs can wait, and be in one list.
pub const MAX_SONGS: usize = 200;
/// How many lists a server keeps.
pub const MAX_LISTS: usize = 50;
/// Of a title or a name, in characters.
pub const MAX_TITLE_LEN: usize = 200;
/// Of an address, in bytes.
pub const MAX_LINK_LEN: usize = 2000;

/// Where a song is.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Source {
    /// An HTTPS address of an audio file.
    Link(String),
    /// Shared in a channel here.
    File(FileId),
}

/// A song to be played.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Wanted {
    pub title: String,
    /// Empty if it is not known.
    pub artist: String,
    pub secs: Option<u32>,
    pub source: Source,
}

/// A song that waits, has played or does now. Where it is from is not told: an address can be a secret.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Song {
    pub id: SongId,
    pub title: String,
    pub artist: String,
    pub secs: Option<u32>,
    /// Who wanted it.
    pub by: String,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Repeat {
    #[default]
    Off,
    All,
    One,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Phase {
    /// Nothing is to be played.
    #[default]
    Idle,
    /// The song is on its way.
    Loading,
    Playing,
    Paused,
    /// It goes on once somebody is there to hear it.
    Alone,
}

/// What the bot does.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Music {
    /// The bot itself.
    pub user: UserId,
    pub channel: ChannelId,
    pub phase: Phase,
    /// Also those that have played.
    pub songs: Vec<Song>,
    pub now: Option<SongId>,
    /// How far the song is, at the time this was sent.
    pub at_ms: u32,
    pub repeat: Repeat,
    pub shuffle: bool,
    /// The title of a song that was left out, and why.
    pub failed: Option<(String, String)>,
}

/// What a DJ wants.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Ask {
    /// Come into our channel.
    Come,
    /// Leave, and forget all songs.
    Leave,
    /// At the end, or with `now` right behind the current one and played at once. Without a bot it comes.
    Add { songs: Vec<Wanted>, now: bool },
    Play(SongId),
    Pause(bool),
    Next,
    /// The start of this song, or right after that the one before.
    Back,
    Seek { ms: u32 },
    Remove(SongId),
    /// In front of another one, or to the end.
    Move { id: SongId, before: Option<SongId> },
    /// All but the current one.
    Clear,
    Repeat(Repeat),
    Shuffle(bool),
    /// Look for songs. Answered by [`crate::ServerMsg::SongsFound`].
    Find(String),
    /// Keep what waits as a list with this name, in place of one that has it.
    Keep(String),
    /// Put the songs of a list at the end.
    AddList(String),
    DropList(String),
}

/// A list that was kept.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListInfo {
    pub name: String,
    pub songs: u32,
}

/// What is kept here. To DJs, whenever it changes.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Shelf {
    pub lists: Vec<ListInfo>,
}
