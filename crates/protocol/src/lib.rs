//! DuskHope wire protocol.
//!
//! * **Control plane** (TCP): length-prefixed [`postcard`] frames carrying [`ClientMsg`] / [`ServerMsg`].
//! * **Voice plane** (UDP): encrypted Opus frames, see [`voice`].
//! * **File plane** (TCP, one connection per transfer): see [`FileReq`] / [`FileResp`].
//! * **Music**: a bot in the server itself, told what to do over the control plane, see [`music`].
//! * **Video plane** (TCP, one connection for everyone who shares or watches): see [`video`].

use serde::{de::DeserializeOwned, Deserialize, Serialize};

pub mod music;
pub mod text;
pub mod video;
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
pub type ShareId = u32;
/// Of a message. Later ones have higher numbers, also after a restart of the server.
pub type LineId = u64;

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

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FileInfo {
    pub id: FileId,
    pub name: String,
    pub size: u64,
    pub from: UserId,
    pub channel: ChannelId,
}

/// A message from before the reader came into the channel, or a file that was shared then.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OldLine {
    /// By name: they may be gone.
    pub from: String,
    pub text: String,
    pub ts_ms: u64,
    pub file: Option<FileInfo>,
}

/// What we understand beyond version 0.1.0, which does not know this number. Unknown messages end a
/// connection, so newer ones are only sent to those who said that they know them.
///
/// * 1: away and history
/// * 2: accounts, roles, channels that change, moderation, taking up a lost session again, and who is muted
/// * 3: sharing the screen or a camera
/// * 4: messages that can be changed, deleted, reacted to and searched for, channels inside others, files that
///   outlive a restart of the server, and the sound of the computer with a shared screen
/// * 5: short voice packets, see [`voice`]
/// * 6: what the server says about itself
/// * 7: voice for slow connections, see [`voice`], and [`ServerMsg::Packed`]
/// * 8: the music bot and its DJs, see [`music`]
/// * 9: what the server is called
/// * 10: giving it another name
/// * 11: private messages, pokes, pictures of people and of the server, how good voices sound in a channel, and
///   the channel that idle people are moved to
/// * 12: reporting people and messages, and deleting one's own account
/// * 13: the drawn faces of people, also of guests
/// * 14: a small picture of the server, see [`Look::Server`]
pub const LEVEL: u8 = 14;
/// The longest code of a drawn face.
pub const MAX_AVATAR_LEN: usize = 40;
/// The longest away message, in characters. The same as TeamSpeak's.
pub const MAX_AWAY_LEN: usize = 80;

/// Of what a poke says, in characters. The same as TeamSpeak's.
pub const MAX_POKE_LEN: usize = 100;
pub const MAX_NAME_LEN: usize = 32;
/// Of a server's name, in characters.
pub const MAX_SERVER_NAME_LEN: usize = 60;
/// The longest reason for a kick or a ban, in characters.
pub const MAX_REASON_LEN: usize = 80;
/// Of why somebody is reported, and of what they said, in characters.
pub const MAX_WHY_LEN: usize = 300;
pub const MAX_REPORTED_LEN: usize = 500;
/// Of an account, in characters and in bytes.
pub const MIN_SECRET_LEN: usize = 8;
/// The answer to the right admin key from somebody without an account. Servers up to 0.8.1 say it about any key.
pub const NO_ACCOUNT: &str = "make an account first";
pub const MAX_SECRET_LEN: usize = 128;

/// What somebody has turned off for themselves.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Muted {
    pub microphone: bool,
    /// They hear nobody.
    pub speakers: bool,
}

/// What somebody may do on the server. Each one may do what those before it may.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Role {
    /// Has no account.
    #[default]
    Guest,
    Member,
    /// Moves, kicks and bans those below.
    Moderator,
    /// Also changes channels and roles.
    Admin,
}

impl Role {
    /// Whether this one may move, kick or ban the other.
    pub fn over(self, other: Role) -> bool {
        self >= Role::Moderator && self > other
    }
}

/// Who may enter a channel, and with that read and hear what is in it. Admins always may.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Access {
    #[default]
    Everyone,
    Members,
    Moderators,
    /// These accounts.
    Only(Vec<String>),
}

/// Level 2. A channel as one person sees it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Channel {
    pub id: ChannelId,
    pub name: String,
    /// Not everyone may enter.
    pub closed: bool,
    /// We may.
    pub open_to_us: bool,
    /// Only admins are told the details.
    pub access: Option<Access>,
}

/// Level 11. How good voices sound in a channel, and with that how much of the connection they take.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Quality {
    Low,
    #[default]
    Normal,
    /// For instruments and singing.
    High,
}

/// Level 11. What else is set up for a channel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Setup {
    pub channel: ChannelId,
    pub quality: Quality,
    /// Whoever does nothing for so many minutes is moved here. At most one channel has it.
    pub idle: Option<u16>,
}

pub const MAX_IDLE_MINUTES: u16 = 24 * 60;

/// Level 11. A picture that the server keeps: a PNG, a JPEG or a WebP.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Look {
    /// Of the account with this name.
    Person(String),
    /// Of the server, wide, for those who are there.
    Banner,
    /// Level 14. Of the server, small and round, for its place in people's lists.
    Server,
}

impl Look {
    /// In bytes.
    pub fn max_size(&self) -> u64 {
        match self {
            Self::Person(_) | Self::Server => 100 << 10,
            Self::Banner => 400 << 10,
        }
    }
}

/// Level 4. A channel, and the one it is in. Those inside follow it, before the next one beside it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Branch {
    pub channel: Channel,
    pub parent: Option<ChannelId>,
}

/// How deep channels can be inside others.
pub const MAX_DEPTH: usize = 4;

/// Level 4. Who reacted to a message with one emoji.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Reaction {
    pub emoji: String,
    /// By name, the first one first.
    pub by: Vec<String>,
}

/// The longest reaction, in bytes: some emoji are made of several.
pub const MAX_EMOJI_LEN: usize = 32;

/// Level 4. A message as one person sees it, or a shared file.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Line {
    pub id: LineId,
    /// By name: they may be gone.
    pub from: String,
    pub text: String,
    pub ts_ms: u64,
    pub file: Option<FileInfo>,
    /// We wrote it, so we may change it.
    pub ours: bool,
    pub edited: bool,
    pub reactions: Vec<Reaction>,
}

/// Level 4. What happened to a message.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Change {
    Text(String),
    Gone,
    Reactions(Vec<Reaction>),
}

/// Level 4. A file, and who shared it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Shared {
    pub file: FileInfo,
    pub by: String,
    pub ours: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AccountInfo {
    pub name: String,
    pub role: Role,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BanInfo {
    pub id: u32,
    pub name: String,
    pub by: String,
    pub reason: String,
    /// `None`: until somebody lifts it.
    pub until_ms: Option<u64>,
}

/// Level 12. What somebody told the moderators about somebody else.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReportInfo {
    pub id: u32,
    pub about: String,
    /// What it is about, if it is a message or a file.
    pub said: String,
    /// The server had that itself. Otherwise it is what `by` says, as with private messages.
    pub sure: bool,
    pub why: String,
    pub by: String,
    pub ts_ms: u64,
}

/// What follows the level in a login, from level 2 on.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Login {
    /// The password of the account with our name.
    pub account: Option<String>,
    /// The file token of a session that lost its connection, to go on with that one.
    pub resume: Option<[u8; 16]>,
}

/// The first frame of a control connection. Older servers don't look at what is behind the hello.
pub fn encode_login(name: &str, password: &str, login: &Login) -> Result<Vec<u8>, ProtoError> {
    encode_frame(&(Hello::Control { name: name.into(), password: password.into() }, LEVEL, login))
}

/// The first frame of any connection, and the level of who sent it.
pub fn decode_hello(body: &[u8]) -> Result<(Hello, u8, Login), ProtoError> {
    let (hello, rest) = postcard::take_from_bytes(body)?;
    let Some((&level, rest)) = rest.split_first() else { return Ok((hello, 0, Login::default())) };
    let login = if level >= 2 { postcard::take_from_bytes(rest)?.0 } else { Login::default() };
    Ok((hello, level, login))
}

/// First frame on every TCP connection: says what the connection is for.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum Hello {
    Control { name: String, password: String },
    File(FileReq),
    /// Level 3.
    Video(video::VideoReq),
    /// From 0.9.1 on. How many people are there, without coming in. Whoever may not come in is not told either.
    /// Answered by [`Census`], and then it is over.
    Census { password: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Census {
    People(u32),
    /// Wrong password.
    Refused,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum ClientMsg {
    Join { channel: ChannelId },
    Chat { text: String },
    Ping(u64),
    /// Level 1. `None` when back.
    Away(Option<String>),
    // The rest is level 2.
    /// Make an account out of our name, or give the one we have another password.
    SetSecret(String),
    /// Become an admin with the key that the server printed.
    UseKey(String),
    AddChannel { name: String, access: Access },
    EditChannel { id: ChannelId, name: String, access: Access },
    DropChannel(ChannelId),
    Move { user: UserId, channel: ChannelId },
    Kick { user: UserId, reason: String },
    /// For so many minutes, or until it is lifted.
    Ban { user: UserId, reason: String, minutes: Option<u32> },
    Unban(u32),
    SetRole { account: String, role: Role },
    DropAccount(String),
    /// Ask for [`ServerMsg::People`].
    People,
    /// Whenever it changes. At first nothing is.
    Muted(Muted),
    // The rest is level 4. Messages are those of the channel we are in.
    /// Change a channel, or make one, inside another or not.
    PutChannel { id: Option<ChannelId>, name: String, access: Access, parent: Option<ChannelId> },
    EditLine { id: LineId, text: String },
    /// Ours, or as a moderator anybody's. A file goes with it.
    DropLine(LineId),
    React { id: LineId, emoji: String, on: bool },
    /// Look for messages, also those that are older than what we were sent. Answered by [`ServerMsg::Found`].
    Search { text: String, before: Option<LineId> },
    /// Ask for a message and those around it, for [`ServerMsg::Around`].
    Around(LineId),
    /// Ours, or as a moderator anybody's.
    DropFile(FileId),
    // The rest is level 8.
    /// As a DJ.
    Music(music::Ask),
    /// Make an account a DJ, or no longer. As an admin, also our own.
    SetDj { account: String, on: bool },
    /// Level 10. What the server is called from now on, as an admin.
    Rename(String),
    // The rest is level 11.
    /// [`ClientMsg::PutChannel`] with everything else about it.
    SetUp { id: Option<ChannelId>, name: String, access: Access, parent: Option<ChannelId>, quality: Quality, idle: Option<u16> },
    /// To one person. The server passes it on, and does not keep it.
    Private { to: UserId, text: String },
    /// Get somebody's attention.
    Poke { user: UserId, text: String },
    /// Take a picture away: ours, as a moderator also of those below, and as an admin the server's. A new one comes
    /// with [`FileReq::SetLook`].
    DropLook(Look),
    // The rest is level 12.
    /// Tell the moderators about somebody. With the number of a message in our channel, the server looks up itself
    /// who wrote what. Answered by [`ServerMsg::Reported`].
    Report { about: String, line: Option<LineId>, said: String, why: String },
    /// A report has been dealt with.
    CloseReport(u32),
    /// Delete our account, and everything that we wrote and shared with it. Answered by [`ServerMsg::AccountDropped`].
    DropMe,
    /// Level 13. Our drawn face, as the code that apps make it from. It is gone when we leave.
    Avatar(Option<String>),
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
    /// Follows the welcome when the client is of level 1 or higher: what the server understands.
    Level(u8),
    /// Level 1. Also sent after the welcome for everyone who is away.
    UserAway { user: UserId, away: Option<String> },
    /// Level 1. Sent before we are moved into the channel.
    History { channel: ChannelId, lines: Vec<OldLine> },
    // The rest is level 2.
    /// Sent after the welcome for everyone who is not a guest, and whenever it changes.
    UserRole { user: UserId, role: Role },
    /// All of them, whenever something about them changes.
    Channels(Vec<Channel>),
    /// To [`ClientMsg::SetSecret`].
    SecretSet(Result<(), String>),
    /// To [`ClientMsg::UseKey`].
    KeyUsed(Result<(), String>),
    /// The accounts and bans, for an admin. Moderators only get the bans.
    People { accounts: Vec<AccountInfo>, bans: Vec<BanInfo> },
    /// We were kicked or banned. The connection ends.
    Removed { by: String, reason: String, banned: bool },
    /// Before the welcome: it goes on with the session that [`Login::resume`] named.
    Resumed,
    /// Also sent after the welcome for everyone who has turned something off.
    UserMuted { user: UserId, muted: Muted },
    // The rest is level 3.
    /// After the welcome: people may share their screen here, with at most so many kilobits per second.
    Video { max_kbps: u32 },
    /// Somebody in our channel shares something. Also sent for what is already shared when we come in.
    ShareStarted(video::ShareInfo),
    /// Leaving the channel ends all of them for us, without this.
    ShareEnded(ShareId),
    // The rest is level 4.
    /// In place of [`ServerMsg::Chat`] and [`ServerMsg::FileShared`].
    Said { from: UserId, channel: ChannelId, line: Line },
    /// In place of [`ServerMsg::History`]. Of what we have from this time on, the rest is gone.
    Lines { channel: ChannelId, lines: Vec<Line> },
    /// To those in the channel.
    Changed { channel: ChannelId, id: LineId, change: Change },
    /// The newest first.
    Found { text: String, lines: Vec<Line>, more: bool },
    /// The oldest first. Empty if the message is gone.
    Around { id: LineId, lines: Vec<Line> },
    /// In place of [`ServerMsg::Channels`].
    Tree(Vec<Branch>),
    /// After the welcome, whose list does not say who shared them.
    Files(Vec<Shared>),
    FilesGone(Vec<FileId>),
    /// Level 6, after the welcome.
    About { version: String, up_secs: u64 },
    /// Level 7. Another message, made smaller with [`pack`].
    Packed(Vec<u8>),
    // The rest is level 8.
    /// After the welcome where there is a music bot, and whenever it does something else. `None`: it is in no
    /// channel that we may enter.
    Music(Option<music::Music>),
    /// After the welcome for everyone who is a DJ, and whenever it changes.
    UserDj { user: UserId, dj: bool },
    /// Behind [`ServerMsg::People`], for an admin: the accounts that are DJs.
    Djs(Vec<String>),
    MusicShelf(music::Shelf),
    /// To [`music::Ask::Find`].
    SongsFound { text: String, songs: Result<Vec<music::Wanted>, String> },
    /// Level 9, after the welcome where the server has a name, and whenever it gets another.
    Name(String),
    // The rest is level 11.
    /// After every [`ServerMsg::Tree`], for the channels where something is not as usual.
    SetUps(Vec<Setup>),
    /// To both of them. `with` is the other one, who is called `name`, and `from` is who wrote it.
    Private { with: UserId, name: String, from: UserId, text: String, ts_ms: u64 },
    Poked { from: UserId, name: String, text: String },
    /// After the welcome: the accounts with a picture, and which one that is, and the same for the server.
    Looks { people: Vec<(String, String)>, banner: Option<String> },
    /// There is another picture now, or none. Behind [`ServerMsg::Looks`] also for [`Look::Server`], from level 14 on.
    LookChanged { what: Look, picture: Option<String> },
    // The rest is level 12.
    /// To [`ClientMsg::Report`].
    Reported(Result<(), String>),
    /// The open ones about people below us, the newest first. To moderators after the welcome if there are any, behind
    /// [`ServerMsg::People`], and whenever there is a new one.
    Reports(Vec<ReportInfo>),
    /// To [`ClientMsg::DropMe`]. We are a guest now.
    AccountDropped,
    /// Level 13. After the welcome for everyone who has a drawn face, and whenever somebody changes theirs.
    UserAvatar { user: UserId, avatar: Option<String> },
}

/// Smaller ones don't get better by packing.
const PACK_FROM: usize = 400;

/// A message as it goes to a client of this level: packed if that makes it much smaller. What a slow connection takes a
/// minute for keeps everything behind it waiting.
pub fn encode_for(level: u8, msg: &ServerMsg) -> Result<Vec<u8>, ProtoError> {
    let plain = encode_frame(msg)?;
    if level < 7 || plain.len() < PACK_FROM {
        return Ok(plain);
    }
    let packed = encode_frame(&ServerMsg::Packed(miniz_oxide::deflate::compress_to_vec(&plain[4..], 4)))?;
    Ok(if packed.len() < plain.len() * 9 / 10 { packed } else { plain })
}

impl ServerMsg {
    /// What is in it, if it is a packed one.
    pub fn unpack(self) -> Result<Self, ProtoError> {
        let Self::Packed(small) = self else { return Ok(self) };
        let body = miniz_oxide::inflate::decompress_to_vec_with_limit(&small, MAX_FRAME).map_err(|_| ProtoError::Packed)?;
        match decode_body(&body)? {
            Self::Packed(_) => Err(ProtoError::Packed),
            msg => Ok(msg),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum FileReq {
    Upload { token: [u8; 16], name: String, size: u64 },
    Download { token: [u8; 16], id: FileId },
    // The rest is level 11.
    /// Our own picture, or as an admin that of the server. It is sent like an upload.
    SetLook { token: [u8; 16], what: Look, size: u64 },
    GetLook { token: [u8; 16], what: Look },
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
    #[error("a packed message is broken")]
    Packed,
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
    fn video_hello_is_taken_for_nothing_else() {
        use video::*;
        /// As the versions before level 3 know it.
        #[derive(Debug, Deserialize)]
        #[allow(dead_code)]
        enum OldHello {
            Control { name: String, password: String },
            File(FileReq),
        }
        for i in 0..20_000u32 {
            let token = std::array::from_fn(|j| (i.wrapping_mul(2654435761).rotate_left(j as u32 * 2) >> (j % 8)) as u8);
            let kind = if i % 2 == 0 { VideoKind::Screen } else { VideoKind::Camera };
            for req in [VideoReq::Share { token, kind }, VideoReq::Watch { token, id: i }] {
                let f = encode_frame(&Hello::Video(req.clone())).unwrap();
                assert!(matches!(decode_hello(&f[4..]).unwrap(), (Hello::Video(r), 0, _) if r == req));
                assert!(decode_body::<OldHello>(&f[4..]).is_err(), "older servers refuse it");
            }
        }
    }

    #[test]
    fn old_and_new_versions_understand_each_others_login() {
        let login = Login { account: Some("s".into()), resume: Some([7; 16]) };
        let new = encode_login("ali", "secret", &login).unwrap();
        assert!(matches!(decode_body::<Hello>(&new[4..]).unwrap(), Hello::Control { name, password } if name == "ali" && password == "secret"));
        assert!(matches!(decode_hello(&new[4..]).unwrap(), (Hello::Control { .. }, LEVEL, l) if l == login));
        let hello = Hello::Control { name: "ali".into(), password: "secret".into() };
        let old = encode_frame(&hello).unwrap();
        assert!(matches!(decode_hello(&old[4..]).unwrap(), (Hello::Control { .. }, 0, l) if l == Login::default()));
        let level_1 = encode_frame(&(hello, 1u8)).unwrap();
        assert!(matches!(decode_hello(&level_1[4..]).unwrap(), (Hello::Control { .. }, 1, l) if l == Login::default()));
    }

    #[test]
    fn roles_rule_over_those_below() {
        assert!(Role::Admin.over(Role::Moderator) && Role::Moderator.over(Role::Guest));
        assert!(!Role::Admin.over(Role::Admin) && !Role::Moderator.over(Role::Moderator));
        assert!(!Role::Member.over(Role::Guest));
    }

    #[test]
    fn long_messages_are_packed_for_those_who_can_unpack() {
        let lines = |text: &dyn Fn(u64) -> String| ServerMsg::Lines {
            channel: 1,
            lines: (0..200).map(|i| Line { id: i, from: "ali".into(), text: text(i), ts_ms: 1_700_000_000_000 + i * 9_999, file: None, ours: false, edited: false, reactions: Vec::new() }).collect(),
        };
        let msg = lines(&|i| format!("shall we play at {i}? سلام"));
        let (old, new) = (encode_for(6, &msg).unwrap(), encode_for(7, &msg).unwrap());
        assert!(new.len() * 3 < old.len(), "{} {}", old.len(), new.len());
        let ServerMsg::Lines { lines, .. } = decode_body::<ServerMsg>(&new[4..]).unwrap().unpack().unwrap() else { panic!() };
        assert_eq!(lines[199].text, "shall we play at 199? سلام");
        assert!(matches!(decode_body(&encode_for(7, &ServerMsg::Pong(1)).unwrap()[4..]).unwrap(), ServerMsg::Pong(1)));
        // Not one that fills the memory, nor one in another.
        let bomb = ServerMsg::Packed(miniz_oxide::deflate::compress_to_vec(&vec![0; MAX_FRAME + 1], 9));
        assert!(bomb.unpack().is_err());
        let inner = encode_frame(&ServerMsg::Packed(Vec::new())).unwrap();
        assert!(ServerMsg::Packed(miniz_oxide::deflate::compress_to_vec(&inner[4..], 1)).unpack().is_err());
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
