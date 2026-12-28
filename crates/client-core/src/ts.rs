//! TeamSpeak 3 backend (via `tsclientlib`): connects as a normal TS3 client, mapping
//! channels/clients/chat onto the same events the DuskHope backend emits, and plugging
//! into the shared audio engine (capture → Opus → TS, TS → jitter buffer → mixer).

use std::{
    collections::HashMap,
    net::SocketAddr,
    path::PathBuf,
    sync::{atomic::Ordering, Arc},
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use crossbeam_channel::Sender;
use futures::StreamExt;
use parking_lot::Mutex;
use sha2::{Digest, Sha256};
use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver, UnboundedSender};
use tsclientlib::{
    data,
    events::{Event as TsEvent, PropertyId},
    messages::{c2s, s2c::InMessage},
    prelude::*,
    ChannelId as TsChannelId, ChannelType, ClientId, Codec, Connection, DisconnectOptions, GroupType, Identity, MessageHandle,
    MessageTarget, Reason, ServerAddress, ServerGroupId, StreamItem, TsError, Version,
};
use tsproto_packets::packets::{AudioData, CodecType, Direction, Flags, OutAudio, OutC2SInit0, OutCommand, PacketType};

use crate::{
    mixer::Mixer,
    status::Status,
    ts_bans,
    ts_files::{self, Files},
    ts_link, ts_looks::Looks, ts_streams::{self, Hub}, ChannelNode, ChannelWish, Event, Facts, Group, Manage, Muted, Rights, Role, Shared, UserInfo, Welcome,
};

pub struct TsParams {
    pub address: String,
    pub nickname: String,
    pub password: String,
    pub identity_path: PathBuf,
}

/// Voice on its way to a TeamSpeak server.
pub struct Sink(pub tokio::sync::mpsc::UnboundedSender<TsCmd>);

impl crate::VoiceSink for Sink {
    fn send(&mut self, _seq: u64, normal: Option<&[u8]>, _light: Option<&[u8]>) {
        if let Some(opus) = normal {
            let _ = self.0.send(TsCmd::Voice(opus.to_vec()));
        }
    }

    fn end_talk(&mut self, _seq: u64) {
        let _ = self.0.send(TsCmd::VoiceEnd);
    }
}

pub enum TsCmd {
    Join { channel: u32, password: Option<String> },
    Chat(String),
    Private { to: u32, text: String },
    Poke { to: u32, text: String },
    Away(Option<String>),
    Voice(Vec<u8>),
    VoiceEnd,
    Facts,
    /// Redeem a privilege ("admin") key. It is a secret: never log or store it.
    UseKey(String),
    Manage(Manage),
    Files(ts_files::Ask),
    /// About screens and cameras, see [`crate::ts_streams`].
    Stream(&'static str, Vec<(&'static str, String)>, Option<tokio::sync::oneshot::Sender<Result<(), TsError>>>),
    /// We stopped sharing it, which the server doesn't tell us.
    StreamGone(String),
    /// Anything, for tests.
    #[cfg(test)]
    Raw(&'static str, Vec<(&'static str, String)>),
}

pub fn identity_path() -> PathBuf {
    if let Some(p) = std::env::var_os("DUSKHOPE_TS_IDENTITY") {
        return PathBuf::from(p);
    }
    crate::config_dir().join("ts_identity.json")
}

/// The identity is a private key: owner-only permissions where the OS supports it.
fn write_private(path: &PathBuf, data: &[u8]) {
    #[cfg(unix)]
    {
        use std::{io::Write, os::unix::fs::OpenOptionsExt};
        if let Ok(mut f) = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(path) {
            let _ = f.write_all(data);
        }
    }
    #[cfg(not(unix))]
    let _ = std::fs::write(path, data);
}

/// One identity per install: servers remember it (permissions, bans, "recognised" status).
fn load_identity(path: &PathBuf) -> Identity {
    if let Some(id) = std::fs::read_to_string(path).ok().and_then(|t| serde_json::from_str::<Identity>(&t).ok()) {
        return id;
    }
    let id = Identity::create();
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Ok(t) = serde_json::to_string(&id) {
        write_private(path, t.as_bytes());
    }
    id
}

/// Servers keep this with a ban and refuse everybody who sends the same. The library has one for all who use it,
/// so the first ban would keep out everybody with DuskHope. Ours says nothing about the device.
fn hardware_id(identity: &Identity) -> String {
    let hash = crate::tls::hex(&Sha256::digest(format!("DuskHope {}", identity.key().to_pub().get_uid())));
    format!("{},{}", &hash[..32], &hash[32..])
}

/// Where the identity is stored, or `None` when it could not be saved: server groups belong to
/// it, so they would not survive a restart.
pub fn saved_identity() -> Option<PathBuf> {
    let path = identity_path();
    serde_json::from_str::<Identity>(&std::fs::read_to_string(&path).ok()?).ok()?;
    Some(path)
}

fn facts(st: &data::Connection) -> Facts {
    let s = &st.server;
    let up = s.optional_data.as_ref().and_then(|o| Some((Duration::from_secs(o.uptime.whole_seconds().try_into().ok()?), Instant::now())));
    // Without the number of the build.
    let version = s.version.split(" [").next().unwrap_or_default().to_string();
    Facts { version, platform: s.platform.clone(), up, room: Some(s.max_clients.into()), welcome: s.welcome_message.clone() }
}

/// Our own user-visible state that only the server knows.
fn note_me(st: &data::Connection, powers: &Powers, shared: &Shared) {
    *shared.rights.lock() = powers.rights(st);
    let looks = Looks::of(st);
    if **shared.looks.lock() != looks {
        *shared.looks.lock() = Arc::new(looks);
    }
    let Some(me) = st.clients.get(&st.own_client) else { return };
    let mut groups: Vec<String> = me.server_groups.iter().filter_map(|g| st.server_groups.get(g)).map(|g| g.name.clone()).collect();
    groups.sort_unstable();
    shared.channel.store(me.channel.0 as u32, Ordering::Relaxed);
    // TeamSpeak 3 has none of it, and 6 is what came next.
    let six = st.server.version.split('.').next().and_then(|v| v.parse::<u32>().ok()).is_some_and(|v| v >= 6);
    shared.video_kbps.store(if six { ts_streams::KBPS } else { 0 }, Ordering::Relaxed);
    shared.dj.store(groups.iter().any(|g| dj_name(g)), Ordering::Relaxed);
    *shared.groups.lock() = groups;
}

pub(crate) fn start(
    p: TsParams,
    mixer: Arc<Mutex<Mixer>>,
    shared: Arc<Shared>,
    ev: Sender<Event>,
    wake: Arc<dyn Fn() + Send + Sync>,
) -> anyhow::Result<(Welcome, UnboundedSender<TsCmd>, Arc<Hub>)> {
    let (cmd_tx, cmd_rx) = unbounded_channel();
    let hub = Arc::new(Hub::new(cmd_tx.clone()));
    let streams = hub.clone();
    let (ready_tx, ready_rx) = std::sync::mpsc::channel::<Result<Welcome, String>>();
    thread::Builder::new().name("teamspeak".into()).spawn(move || {
        let rt = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
            Ok(rt) => rt,
            Err(e) => {
                let _ = ready_tx.send(Err(e.to_string()));
                return;
            }
        };
        let emit = move |e: Event| {
            let _ = ev.send(e);
            wake();
        };
        rt.block_on(run(p, mixer, shared, emit, cmd_rx, streams, ready_tx));
    })?;
    match ready_rx.recv_timeout(Duration::from_secs(90)) {
        Ok(Ok(w)) => Ok((w, cmd_tx, hub)),
        Ok(Err(e)) => anyhow::bail!("{e}"),
        Err(_) => anyhow::bail!("TeamSpeak connection timed out"),
    }
}

/// The longest message TeamSpeak 3.13 takes, in bytes. Slightly longer ones it refuses, much longer
/// ones it ignores.
pub const MAX_CHAT_LEN: usize = 8192;
/// The longest poke, in characters.
pub const MAX_POKE_LEN: usize = 100;
const TS_PORT: u16 = 9987;
/// How long to wait before telling the server again whether we are muted, at first and at most.
const TELL_AGAIN: (Duration, Duration) = (Duration::from_secs(3), Duration::from_secs(24));
/// How long we count as not muted after a sound, in case another one follows. Going back and forth for
/// each would soon be too much for the server, which then refuses our messages too.
const LINGER: Duration = Duration::from_secs(4);
/// How long the server gets to answer a command.
const ANSWER: Duration = Duration::from_secs(10);

/// Commands the server has yet to answer.
enum Pending {
    Key,
    Facts,
    Join { channel: u32, password: Option<String> },
    Chat { channel: u32, text: String },
    Private { to: u32, name: String, text: String },
    Poke { name: String },
    Bans,
    /// The other entries of the ban, which are next.
    Lift(Vec<u32>),
    /// What went wrong, if it does.
    Manage(&'static str),
    Stream(Option<tokio::sync::oneshot::Sender<Result<(), TsError>>>),
    /// Telling the others about a file.
    Share { channel: u32, text: String },
}

impl Pending {
    /// What to tell the user when it did not work out.
    fn failed(self, why: &str) -> Event {
        match self {
            Self::Facts | Self::Stream(_) => Event::ServerError(format!("the server does not answer: {why}")),
            Self::Key => Event::PrivilegeKey(Err(format!("The server refused the key: {why}"))),
            Self::Join { .. } => Event::ServerError(format!("could not switch channel: {why}")),
            Self::Bans => Event::Bans(Err(why.into())),
            Self::Lift(_) => Event::BanLifted(Err(why.into())),
            Self::Manage(what) => Event::ServerError(format!("{what}: {why}")),
            Self::Share { .. } => Event::ServerError(format!("the file is there, but the others were not told: {why}")),
            Self::Poke { name } => Event::ServerError(format!("could not poke {name}: {why}")),
            Self::Chat { text, .. } | Self::Private { text, .. } => Event::ServerError(format!("message not sent: {why}: “{text}”")),
        }
    }
}

/// The usual reasons in words. The library has only their names.
pub(crate) fn reason(e: TsError) -> String {
    match e {
        TsError::PermissionsClientInsufficient | TsError::Permissions => "you are not allowed to do that".into(),
        TsError::ChannelNameInuse => "there is already a channel with this name".into(),
        TsError::ClientIsFlooding => "you are sending too fast".into(),
        TsError::ClientInvalidId => "they are not connected".into(),
        e => e.to_string(),
    }
}

/// The system we run on, and the version label for it. TeamSpeak signs the labels, so ours can't
/// name DuskHope: they all say "3.?.?".
const SYSTEM: (&str, Version) = if cfg!(target_os = "android") {
    ("Android", Version::Android_3_X_X)
} else if cfg!(target_os = "macos") {
    ("macOS", Version::OS_X_3_X_X)
} else if cfg!(windows) {
    ("Windows", Version::Windows_3_X_X__1)
} else {
    ("Linux", Version::Linux_3_X_X)
};

/// What we really are, for `client_meta_data`: a free text every client may set. The VoiceTeam
/// panel reads it (`clientSoftware` there), so keep the format.
fn software() -> String {
    format!("DuskHope/{} ({})", env!("CARGO_PKG_VERSION"), SYSTEM.0)
}

/// What the server says we may do. It numbers the permissions, and differently in every version.
#[derive(Default)]
struct Powers {
    ids: HashMap<String, u32>,
    values: HashMap<u32, i32>,
}

impl Powers {
    fn hear(&mut self, m: &InMessage) -> bool {
        match m {
            InMessage::PermList(m) => {
                let names = m.iter().filter_map(|p| p.permission_name.clone());
                self.ids = names.enumerate().map(|(i, n)| (n, i as u32 + 1)).collect();
            }
            // Only those that changed.
            InMessage::ClientNeededPermissions(m) => {
                self.values.extend(m.iter().map(|p| (p.permission_id.0, p.permission_value.unwrap_or(0))));
            }
            _ => return false,
        }
        true
    }

    fn of(&self, name: &str) -> i32 {
        self.ids.get(name).and_then(|id| self.values.get(id)).copied().unwrap_or(0)
    }

    fn may(&self, name: &str) -> bool {
        self.of(name) > 0
    }

    fn rights(&self, st: &data::Connection) -> Rights {
        let add = self.of("i_group_member_add_power");
        let mut groups: Vec<_> = st
            .server_groups
            .values()
            // Everyone without another group is in the default one, so it can't be given.
            .filter(|g| matches!(g.group_type, GroupType::Regular) && add > 0 && g.needed_member_add_power <= add && g.id != st.server.default_server_group)
            .collect();
        groups.sort_by_key(|g| (g.sort_id, g.id.0));
        let ban = self.may("b_client_ban_create");
        let edit_channels = self.may("b_channel_modify_name");
        let drop_channels = ["b_channel_delete_permanent", "b_channel_delete_semi_permanent", "b_channel_delete_temporary"].iter().any(|p| self.may(p));
        Rights {
            add_channels: ["b_channel_create_permanent", "b_channel_create_semi_permanent", "b_channel_create_temporary"].iter().any(|p| self.may(p)),
            edit_channels,
            drop_channels,
            // It does not tell this. Whoever looks after channels or people mostly can.
            people: ban || edit_channels || drop_channels || !groups.is_empty(),
            ban,
            bans: self.may("b_client_ban_list"),
            ask_to_speak: self.may("b_client_request_talker"),
            let_speak: self.may("b_client_set_flag_talker"),
            roles: false,
            groups: groups.into_iter().map(|g| Group { id: g.id.0, name: g.name.clone() }).collect(),
        }
    }
}

/// The command for something that only some may do, and what to say when it fails.
fn management(st: &data::Connection, powers: &Powers, what: Manage) -> Option<(&'static str, OutCommand)> {
    let client = |user: u32| st.clients.get(&ClientId(user as u16));
    let db = |user: u32| client(user).map(|c| c.database_id);
    Some(match what {
        Manage::AddChannel(ChannelWish { name, password, parent, .. }) => {
            let kind = if powers.may("b_channel_create_permanent") {
                ChannelType::Permanent
            } else if powers.may("b_channel_create_semi_permanent") {
                ChannelType::SemiPermanent
            } else {
                ChannelType::Temporary
            };
            let parent = TsChannelId(parent.unwrap_or(0).into());
            let mut options = data::ChannelOptions::new(&name).channel_type(kind).parent_id(parent).codec(Codec::OpusVoice).codec_quality(6);
            if let Some(p) = password.as_deref().filter(|p| !p.is_empty()) {
                options = options.password(p);
            }
            if powers.may("b_channel_create_with_sortorder") {
                // Below the others.
                let before: Vec<_> = st.channels.values().filter(|c| c.parent == parent).collect();
                let last = before.iter().find(|c| before.iter().all(|o| o.order != c.id));
                options = options.order(last.map_or(TsChannelId(0), |c| c.id));
            }
            ("could not add the channel", st.server.add_channel(options))
        }
        Manage::EditChannel(id, ChannelWish { name, password, .. }) => {
            let channel = st.channels.get(&TsChannelId(id.into()))?;
            // The server refuses a change that is none.
            let mut edit = channel.edit();
            if channel.name != name {
                edit = edit.set_name(&name);
            }
            if let Some(p) = &password {
                edit = edit.set_password(Some(p.as_str()).filter(|p| !p.is_empty()));
            }
            ("could not change the channel", edit.to_packet())
        }
        Manage::DropChannel(id) => {
            let part = c2s::OutChannelDeletePart { channel_id: TsChannelId(id.into()), force: powers.may("b_channel_delete_flag_force") };
            ("could not delete the channel", c2s::OutChannelDeleteMessage::new(&mut std::iter::once(part)))
        }
        Manage::Move { user, channel } => ("could not move them", client(user)?.client_move(TsChannelId(channel.into())).to_packet()),
        Manage::Kick { user, reason } => ("could not kick them", client(user)?.kick(Reason::KickServer).set_reason_message(&reason).to_packet()),
        Manage::Ban { user, reason, minutes } => {
            let mut cmd = OutCommand::new(Direction::C2S, Flags::empty(), PacketType::Command, "banclient");
            cmd.write_arg("clid", &user);
            // 0 is for good.
            cmd.write_arg("time", &(u64::from(minutes.unwrap_or(0)) * 60));
            cmd.write_arg("banreason", &reason);
            ("could not ban them", cmd)
        }
        Manage::Group { user, group, member } => {
            let (server_group_id, client_db_id) = (ServerGroupId(group), db(user)?);
            let cmd = if member {
                c2s::OutServerGroupAddClientMessage::new(&mut std::iter::once(c2s::OutServerGroupAddClientPart { server_group_id, client_db_id }))
            } else {
                c2s::OutServerGroupDelClientMessage::new(&mut std::iter::once(c2s::OutServerGroupDelClientPart { server_group_id, client_db_id }))
            };
            ("could not change their role", cmd)
        }
        Manage::AskToSpeak(ask) => {
            let mut cmd = OutCommand::new(Direction::C2S, Flags::empty(), PacketType::Command, "clientupdate");
            cmd.write_arg("client_talk_request", &u8::from(ask));
            cmd.write_arg("client_talk_request_msg", &"");
            (if ask { "could not ask to speak" } else { "could not take it back" }, cmd)
        }
        Manage::LetSpeak { user, speak } => {
            let mut cmd = OutCommand::new(Direction::C2S, Flags::empty(), PacketType::Command, "clientedit");
            cmd.write_arg("clid", &user);
            cmd.write_arg("client_is_talker", &u8::from(speak));
            ("could not change who may speak", cmd)
        }
        Manage::LiftBan(_) | Manage::Unban(_) | Manage::SetRole { .. } | Manage::SetDj { .. } | Manage::DropAccount(_) | Manage::People => return None,
    })
}

/// What the server has to hear on every new connection.
fn introduce(con: &mut Connection) {
    let ask = OutCommand::new(Direction::C2S, Flags::empty(), PacketType::Command, "permissionlist");
    if let Err(e) = ask.send(con) {
        tracing::warn!("could not ask what the permissions are called: {e}");
    }
    // The library knows this field but can't set it.
    let mut cmd = OutCommand::new(Direction::C2S, Flags::empty(), PacketType::Command, "clientupdate");
    cmd.write_arg("client_meta_data", &software());
    if let Err(e) = cmd.send(con) {
        tracing::warn!("could not tell the server which app this is: {e}");
    }
    // Without this the server only tells us about people in our own channel.
    if let Ok(cmd) = con.get_state().map(|st| st.server.set_subscribed(true)) {
        if let Err(e) = cmd.send(con) {
            tracing::warn!("could not subscribe to all channels: {e}");
        }
    }
}

pub(crate) fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

/// Channels as a depth-annotated tree in the server's own order.
fn snapshot(st: &data::Connection) -> (Vec<ChannelNode>, Vec<UserInfo>) {
    fn walk(st: &data::Connection, parent: TsChannelId, depth: u8, out: &mut Vec<ChannelNode>) {
        let mut kids: Vec<&data::Channel> = st.channels.values().filter(|c| c.parent == parent).collect();
        // `order` is the id of the sibling above (0 = first): follow that linked list.
        let mut sorted = Vec::with_capacity(kids.len());
        let mut prev = TsChannelId(0);
        while let Some(i) = kids.iter().position(|c| c.order == prev) {
            let c = kids.remove(i);
            prev = c.id;
            sorted.push(c);
        }
        sorted.extend(kids); // anything the list walk missed
        for c in sorted {
            out.push(ChannelNode { id: c.id.0 as u32, name: c.name.clone(), depth, locked: c.has_password.unwrap_or(false), open: true, access: None, icon: c.icon.map_or(0, |i| i.0) });
            if depth < 8 {
                walk(st, c.id, depth + 1, out);
            }
        }
    }
    let mut channels = Vec::new();
    walk(st, TsChannelId(0), 0, &mut channels);
    let users = st
        .clients
        .values()
        // Hide ServerQuery bots (e.g. the "serveradmin" query login): they are not people.
        .filter(|c| !matches!(c.client_type, tsclientlib::ClientType::Query { .. }))
        .map(|c| UserInfo { id: c.id.0 as u32, name: c.name.clone(), channel: c.channel.0 as u32, away: c.away_message.clone(), muted: muted(c), role: Role::Guest, dj: false, groups: c.server_groups.iter().map(|g| g.0).collect(), uid: c.uid.as_ref().map(|u| crate::tls::hex(&u.0)), avatar: c.avatar_hash.clone(), channel_group: c.channel_group.0, icon: c.icon.0, status: Status::of(st, c) })
        .collect();
    (channels, users)
}

/// Without a microphone they are as good as muted.
fn muted(c: &tsclientlib::data::Client) -> Muted {
    Muted { microphone: c.input_muted || !c.input_hardware_enabled, speakers: c.output_muted || !c.output_hardware_enabled }
}

/// Telling the server whether we are muted. It refuses changes that come too fast, so this goes on until it
/// agrees: others must not see something wrong for the rest of the call.
#[derive(Default)]
struct Telling {
    told: Muted,
    answer: Option<MessageHandle>,
    /// When to say it again, unless the server agrees before.
    again: Option<Instant>,
    /// How often it was said in vain.
    tries: u32,
    /// When the last of a soundboard clip was sent.
    sound: Option<Instant>,
}

impl Telling {
    /// The server drops all sound of those whose microphone it knows to be muted. With ours muted, only
    /// the soundboard is sent, so we count as not muted while it plays.
    fn update(&mut self, con: &mut Connection, now: Muted) {
        let playing = self.sound.is_some_and(|at| at.elapsed() < LINGER);
        let now = Muted { microphone: now.microphone && !playing, ..now };
        if now != self.told {
            self.tries = 0;
            self.tell(con, now);
        } else if self.again.is_some_and(|at| at <= Instant::now()) {
            self.tries += 1;
            self.tell(con, now);
        }
    }

    fn tell(&mut self, con: &mut Connection, muted: Muted) {
        let mut cmd = OutCommand::new(Direction::C2S, Flags::empty(), PacketType::Command, "clientupdate");
        cmd.write_arg("client_input_muted", &u8::from(muted.microphone));
        cmd.write_arg("client_output_muted", &u8::from(muted.speakers));
        self.told = muted;
        self.again = Some(Instant::now() + (TELL_AGAIN.0 * 2u32.pow(self.tries.min(4))).min(TELL_AGAIN.1));
        self.answer = cmd.send_with_result(con).ok();
    }

    fn answered(&mut self, agreed: bool) {
        self.answer = None;
        if agreed {
            self.again = None;
        }
    }

    /// A new connection starts with nothing muted.
    fn lost(&mut self) {
        (self.answer, self.again) = (None, Some(Instant::now()));
    }
}

/// The server group "DJ", however it is decorated ("🎧 DJ"). The music bot's website decides for
/// itself (`isDjGroup` there); this only tells whether asking makes sense.
fn dj_name(name: &str) -> bool {
    name.chars().filter(|c| c.is_alphabetic()).collect::<String>().eq_ignore_ascii_case("dj")
}

/// Proof that we are the owner of our TeamSpeak unique id.
pub struct Proof {
    /// Uncompressed P-256 point.
    pub key: Vec<u8>,
    /// ECDSA with SHA-256, DER.
    pub signature: Vec<u8>,
    pub uid: String,
}

/// Sign with our TeamSpeak identity. The text must say what it is for, so that the signature is
/// worth nothing anywhere else.
pub fn prove_identity(text: &str) -> Proof {
    let identity = load_identity(&identity_path());
    let public = identity.key().to_pub();
    Proof { key: public.to_short(), signature: identity.key().clone().sign(text.as_bytes()), uid: public.get_uid() }
}

/// The host to ask for an SRV record, or `None` when the address already says where to go
/// (an IP, an explicit port) or is not a domain (TeamSpeak nicknames, localhost).
fn srv_host(address: &str) -> Option<&str> {
    let host = address.trim().trim_end_matches('.');
    let domain = host.contains('.') && !host.contains(':') && host.parse::<std::net::IpAddr>().is_err();
    domain.then_some(host)
}

/// Where the domain's `_ts3._udp` SRV record points. Hosting providers use it to put each server
/// on its own port. `tsclientlib` looks it up too, but drops records with weight 0 (the usual
/// value) and then tries the default port, so do it here first.
async fn srv_address(address: &str) -> Option<SocketAddr> {
    use hickory_resolver::{
        config::{ResolverConfig, ResolverOpts, CLOUDFLARE},
        net::runtime::TokioRuntimeProvider,
        proto::rr::RData,
        system_conf::read_system_conf,
        TokioResolver,
    };
    let host = srv_host(address)?;
    let (mut config, options) =
        read_system_conf().unwrap_or_else(|_| (ResolverConfig::udp_and_tcp(&CLOUDFLARE), ResolverOpts::default()));
    // Windows lists unreachable site-local (fec0::/10) DNS servers.
    config.name_servers.retain(|ns| !matches!(ns.ip, std::net::IpAddr::V6(ip) if ip.segments()[0] & 0xffc0 == 0xfec0));
    let mut builder = TokioResolver::builder_with_config(config, TokioRuntimeProvider::default());
    *builder.options_mut() = options;
    let resolver = builder.build().ok()?;
    let query = resolver.srv_lookup(format!("_ts3._udp.{host}."));
    let answer = tokio::time::timeout(Duration::from_secs(8), query).await.ok()?.ok()?;
    let best = answer
        .answers()
        .iter()
        .filter_map(|r| match &r.data {
            RData::SRV(srv) => Some(srv),
            _ => None,
        })
        // Lowest priority value first, then the heaviest.
        .min_by_key(|srv| (srv.priority, std::cmp::Reverse(srv.weight)))?;
    let found = tokio::net::lookup_host((best.target.to_ascii().as_str(), best.port)).await.ok()?.next();
    tracing::info!("SRV record of {host}: {found:?}");
    found
}

/// Whether a TeamSpeak server answers there. It gets the first packet of every connection, which
/// commits neither side to anything.
pub(crate) fn answers(address: &str, patience: Duration) -> bool {
    let Ok(rt) = tokio::runtime::Builder::new_current_thread().enable_all().build() else { return false };
    let found = async {
        let direct = async {
            let to = crate::split_address(address, TS_PORT)?;
            let to: Vec<SocketAddr> = tokio::net::lookup_host(to).await.ok()?.take(4).collect();
            answers_any(to).await
        };
        let srv = async { answers_any(srv_address(address).await.into_iter().collect()).await };
        tokio::select! {
            Some(()) = direct => true,
            Some(()) = srv => true,
            else => false,
        }
    };
    let answers = rt.block_on(async { tokio::time::timeout(patience, found).await.unwrap_or(false) });
    // A DNS lookup may still be running, on a thread that can't be stopped.
    rt.shutdown_background();
    answers
}

async fn answers_any(servers: Vec<SocketAddr>) -> Option<()> {
    let asked: Vec<_> = servers.into_iter().map(|to| Box::pin(async move { ask(to).await.ok_or(()) })).collect();
    if asked.is_empty() {
        return None;
    }
    futures::future::select_ok(asked).await.ok().map(|_| ())
}

async fn ask(server: SocketAddr) -> Option<()> {
    let any = if server.is_ipv4() { "0.0.0.0:0" } else { "[::]:0" };
    let socket = tokio::net::UdpSocket::bind(any).await.ok()?;
    socket.connect(server).await.ok()?;
    let now = now_ms() / 1000;
    // The version is when the client was built, in seconds since 2013.
    let hello = OutC2SInit0::new((now - 1_356_998_400) as u32, now as u32, (now_ms() as u32).to_be_bytes()).into_vec();
    let mut reply = [0u8; 256];
    // Packets get lost.
    for _ in 0..4 {
        socket.send(&hello).await.ok()?;
        match tokio::time::timeout(Duration::from_millis(400), socket.recv(&mut reply)).await {
            Ok(Ok(n)) if reply[..n].starts_with(b"TS3INIT1") => return Some(()),
            Ok(Err(_)) => return None, // nothing is running at this port
            _ => {}
        }
    }
    None
}

async fn run(
    p: TsParams,
    mixer: Arc<Mutex<Mixer>>,
    shared: Arc<Shared>,
    emit: impl Fn(Event),
    mut cmds: UnboundedReceiver<TsCmd>,
    streams: Arc<Hub>,
    ready: std::sync::mpsc::Sender<Result<Welcome, String>>,
) {
    let identity = load_identity(&p.identity_path);
    let address: ServerAddress = match srv_address(&p.address).await {
        Some(a) => a.into(),
        None => p.address.clone().into(),
    };
    let hardware = hardware_id(&identity);
    let mut opts = Connection::build(address).name(p.nickname.clone()).identity(identity).version(SYSTEM.1).hardware_id(hardware);
    if !p.password.is_empty() {
        opts = opts.password(p.password.clone());
    }
    let mut con = match opts.connect() {
        Ok(c) => c,
        Err(e) => {
            let _ = ready.send(Err(format!("{e}")));
            return;
        }
    };

    let mut powers = Powers::default();
    // Connected once the first book events arrive.
    loop {
        match tokio::time::timeout(Duration::from_secs(60), con.events().next()).await {
            Ok(Some(Ok(StreamItem::BookEvents(_)))) => break,
            Ok(Some(Ok(StreamItem::MessageEvent(m)))) => {
                powers.hear(&m);
            }
            Ok(Some(Ok(_))) => continue,
            Ok(Some(Err(e))) => {
                let _ = ready.send(Err(format!("{e}")));
                return;
            }
            Ok(None) => {
                let _ = ready.send(Err("connection closed".into()));
                return;
            }
            Err(_) => {
                let _ = ready.send(Err("timed out waiting for the server".into()));
                return;
            }
        }
    }
    let bans = ts_bans::Inbox::default();
    introduce(&mut con);
    bans.listen(&mut con);
    *streams.server.lock() = con.get_tsproto_client().ok().map(|c| c.address);
    let (heard, mut notices) = unbounded_channel();
    ts_streams::listen(&mut con, &heard);
    let mut name = String::new();
    let welcome = match con.get_state() {
        Ok(st) => {
            name.clone_from(&st.server.name);
            let (channels, users) = snapshot(st);
            note_me(st, &powers, &shared);
            Welcome { user: st.own_client.0 as u32, channels, users, files: Vec::new(), server_uid: Some(crate::tls::hex(&st.server.public_key.get_uid_no_base64())) }
        }
        Err(e) => {
            let _ = ready.send(Err(format!("{e}")));
            return;
        }
    };
    let mut me = welcome.user;
    shared.set_udp_ok(true);
    let _ = ready.send(Ok(welcome));
    emit(Event::ServerName(name));

    let mut voice_id: u16 = 0;
    // Per speaker: last raw 16-bit packet id and its unwrapped 64-bit counterpart.
    let mut unwrap: HashMap<u16, (u16, u64)> = HashMap::new();
    let mut tick = tokio::time::interval(Duration::from_millis(200));
    // Changes come in bursts (hundreds after login on a big server): send at most one snapshot
    // per interval, not one per change.
    let mut stale = false;
    let mut last_snapshot = Instant::now();
    let mut pending: HashMap<MessageHandle, (Instant, Pending)> = HashMap::new();
    // The connection dropped; `tsclientlib` is making a new one.
    let mut lost = false;
    let mut telling = Telling::default();
    let (mut files, mut notes) = Files::new(&p.address, TS_PORT);

    loop {
        if shared.stop.load(Ordering::Relaxed) {
            break;
        }
        enum Next {
            Item(Option<Result<StreamItem, tsclientlib::Error>>),
            Cmd(Option<TsCmd>),
            Muted,
            File(Option<ts_files::Note>),
            Stream(Option<ts_streams::Notice>),
            Tick,
        }
        let next = {
            let events = con.events();
            tokio::pin!(events);
            tokio::select! {
                it = events.next() => Next::Item(it),
                c = cmds.recv() => Next::Cmd(c),
                _ = shared.tell_muted.notified() => Next::Muted,
                n = notes.recv() => Next::File(n),
                n = notices.recv() => Next::Stream(n),
                _ = tick.tick() => Next::Tick,
            }
        };
        if stale && last_snapshot.elapsed() >= Duration::from_millis(100) {
            if let Ok(st) = con.get_state() {
                let (channels, users) = snapshot(st);
                note_me(st, &powers, &shared);
                emit(Event::Snapshot { me, channels, users });
                streams.people(st).into_iter().for_each(&emit);
            }
            stale = false;
            last_snapshot = Instant::now();
        }
        let mut shared_file = None;
        match next {
            Next::Tick => {
                files.tick(&mut con, &emit);
                streams.look();
                telling.update(&mut con, shared.muted_now());
                let late: Vec<MessageHandle> = pending.iter().filter(|(_, (sent, _))| sent.elapsed() >= ANSWER).map(|(h, _)| *h).collect();
                for (_, p) in late.iter().filter_map(|h| pending.remove(h)) {
                    emit(match p {
                        Pending::Facts | Pending::Stream(_) => continue,
                        Pending::Key => Event::PrivilegeKey(Err("The server did not answer. Try again.".into())),
                        p => p.failed("the server did not answer"),
                    });
                }
            }
            Next::Stream(n) => n.map_or_else(Vec::new, |n| streams.hear(n)).into_iter().for_each(&emit),
            Next::Cmd(Some(TsCmd::Stream(name, args, answer))) => {
                // Without an answer, whoever waits for one hears that the connection is lost.
                if let Ok(handle) = ts_streams::command(name, &args).send_with_result(&mut con) {
                    pending.insert(handle, (Instant::now(), Pending::Stream(answer)));
                }
            }
            Next::Cmd(Some(TsCmd::StreamGone(id))) => streams.stopped(&id).into_iter().for_each(&emit),
            Next::Muted => telling.update(&mut con, shared.muted_now()),
            Next::File(note) => shared_file = note.and_then(|n| files.noted(&mut con, n)),
            Next::Cmd(None) => break,
            Next::Cmd(Some(TsCmd::Files(ask))) => files.ask(&mut con, ask),
            Next::Cmd(Some(TsCmd::Voice(opus))) => {
                if shared.sounds.lock().active() {
                    telling.sound = Some(Instant::now());
                    telling.update(&mut con, shared.muted_now());
                }
                voice_id = voice_id.wrapping_add(1);
                let pkt = OutAudio::new(&AudioData::C2S { id: voice_id, codec: CodecType::OpusVoice, data: &opus });
                let _ = con.send_audio(pkt);
            }
            Next::Cmd(Some(TsCmd::VoiceEnd)) => {
                voice_id = voice_id.wrapping_add(1);
                let pkt = OutAudio::new(&AudioData::C2S { id: voice_id, codec: CodecType::OpusVoice, data: &[] });
                let _ = con.send_audio(pkt);
            }
            Next::Cmd(Some(TsCmd::Join { channel, password })) => {
                let cmd = con.get_state().ok().and_then(|st| {
                    let mut go = st.clients.get(&st.own_client)?.client_move(TsChannelId(channel as u64));
                    if let Some(p) = &password {
                        go = go.set_password(p);
                    }
                    Some(go.to_packet())
                });
                let join = Pending::Join { channel, password };
                match cmd.map(|cmd| cmd.send_with_result(&mut con).map_err(|e| e.to_string())) {
                    Some(Ok(handle)) => {
                        pending.insert(handle, (Instant::now(), join));
                    }
                    Some(Err(e)) => emit(join.failed(&e)),
                    None => emit(join.failed("not connected")),
                }
            }
            Next::Cmd(Some(cmd @ (TsCmd::Private { to, .. } | TsCmd::Poke { to, .. }))) => {
                let id = tsclientlib::ClientId(to as u16);
                let name = con.get_state().ok().and_then(|st| Some(st.clients.get(&id)?.name.clone()));
                let here = name.is_some();
                let name = name.unwrap_or_else(|| format!("#{to}"));
                let (target, text, wait) = match cmd {
                    TsCmd::Private { text, .. } => (MessageTarget::Client(id), text.clone(), Pending::Private { to, name, text }),
                    TsCmd::Poke { text, .. } => (MessageTarget::Poke(id), text, Pending::Poke { name }),
                    _ => unreachable!(),
                };
                let cmd = con.get_state().ok().filter(|_| here).map(|st| st.send_message(target, &text));
                match cmd.map(|cmd| cmd.send_with_result(&mut con).map_err(|e| e.to_string())) {
                    Some(Ok(handle)) => {
                        pending.insert(handle, (Instant::now(), wait));
                    }
                    Some(Err(e)) => emit(wait.failed(&e)),
                    None => emit(wait.failed("they are not connected")),
                }
            }
            Next::Cmd(Some(TsCmd::Facts)) => {
                // What it said at the beginning is there at once.
                if let Ok(st) = con.get_state() {
                    emit(Event::Facts(facts(st)));
                }
                let cmd = OutCommand::new(Direction::C2S, Flags::empty(), PacketType::Command, "servergetvariables");
                if let Ok(handle) = cmd.send_with_result(&mut con) {
                    pending.insert(handle, (Instant::now(), Pending::Facts));
                }
            }
            // The library keeps it for when it has to connect again, and shows it to us like the others'.
            Next::Cmd(Some(TsCmd::Away(away))) => {
                let mut cmd = OutCommand::new(Direction::C2S, Flags::empty(), PacketType::Command, "clientupdate");
                cmd.write_arg("client_away", &u8::from(away.is_some()));
                cmd.write_arg("client_away_message", &away.unwrap_or_default());
                if let Err(e) = cmd.send(&mut con) {
                    emit(Event::ServerError(format!("could not tell the others that you are away: {e}")));
                }
            }
            Next::Cmd(Some(TsCmd::Chat(text))) => {
                let (cmd, channel) = match con.get_state() {
                    Ok(st) => (
                        Some(st.send_message(MessageTarget::Channel, &text)),
                        st.clients.get(&st.own_client).map_or(0, |c| c.channel.0 as u32),
                    ),
                    Err(_) => (None, 0),
                };
                let chat = Pending::Chat { channel, text };
                match cmd.map(|cmd| cmd.send_with_result(&mut con).map_err(|e| e.to_string())) {
                    // Shown once the server has taken it.
                    Some(Ok(handle)) => {
                        pending.insert(handle, (Instant::now(), chat));
                    }
                    Some(Err(e)) => emit(chat.failed(&e)),
                    None => emit(chat.failed("not connected")),
                }
            }
            Next::Cmd(Some(TsCmd::UseKey(key))) => {
                let cmd = c2s::OutTokenUseMessage::new(&mut std::iter::once(c2s::OutTokenUsePart { token: key.into() }));
                match cmd.send_with_result(&mut con) {
                    Ok(handle) => {
                        pending.insert(handle, (Instant::now(), Pending::Key));
                    }
                    Err(e) => emit(Event::PrivilegeKey(Err(format!("The key was not sent: {e}")))),
                }
            }
            Next::Cmd(Some(TsCmd::Manage(Manage::People))) => match bans.ask(&mut con) {
                Ok(handle) => {
                    pending.insert(handle, (Instant::now(), Pending::Bans));
                }
                Err(e) => emit(Pending::Bans.failed(&e)),
            },
            Next::Cmd(Some(TsCmd::Manage(Manage::LiftBan(mut ids)))) => {
                let Some(id) = ids.pop() else { continue };
                match ts_bans::lift(&mut con, id) {
                    Ok(handle) => {
                        pending.insert(handle, (Instant::now(), Pending::Lift(ids)));
                    }
                    Err(e) => emit(Pending::Lift(ids).failed(&e)),
                }
            }
            Next::Cmd(Some(TsCmd::Manage(what))) => {
                match con.get_state().ok().and_then(|st| management(st, &powers, what)) {
                    Some((failed, cmd)) => match cmd.send_with_result(&mut con) {
                        Ok(handle) => {
                            pending.insert(handle, (Instant::now(), Pending::Manage(failed)));
                        }
                        Err(e) => emit(Event::ServerError(format!("{failed}: {e}"))),
                    },
                    None => emit(Event::ServerError("they are not connected".into())),
                }
            }
            #[cfg(test)]
            Next::Cmd(Some(TsCmd::Raw(name, args))) => {
                let mut cmd = OutCommand::new(Direction::C2S, Flags::empty(), PacketType::Command, name);
                args.iter().for_each(|(k, v)| cmd.write_arg(k, v));
                pending.insert(cmd.send_with_result(&mut con).unwrap(), (Instant::now(), Pending::Manage(name)));
            }
            Next::Item(None) => {
                emit(Event::Disconnected("connection closed".into()));
                return;
            }
            Next::Item(Some(Err(e))) => {
                emit(Event::Disconnected(format!("{e}")));
                return;
            }
            Next::Item(Some(Ok(item))) => match item {
                StreamItem::Audio(buf) => {
                    if shared.deafened.load(Ordering::Relaxed) {
                        continue;
                    }
                    if let AudioData::S2C { id, from, codec, data } = buf.data().data() {
                        if data.is_empty() || !matches!(codec, CodecType::OpusVoice | CodecType::OpusMusic) {
                            continue;
                        }
                        let seq = match unwrap.get(from) {
                            Some(&(last, base)) => (base as i64 + id.wrapping_sub(last) as i16 as i64).max(0) as u64,
                            None => 1_000_000 + *id as u64,
                        };
                        unwrap.insert(*from, (*id, seq));
                        mixer.lock().push(*from as u32, seq, data);
                    }
                }
                StreamItem::BookEvents(events) => {
                    if lost {
                        // A new connection: we have another id and no subscriptions.
                        lost = false;
                        powers = Powers::default();
                        introduce(&mut con);
                        bans.listen(&mut con);
                        ts_streams::listen(&mut con, &heard);
                        if let Ok(st) = con.get_state() {
                            me = st.own_client.0 as u32;
                            emit(Event::Reconnected);
                        }
                        // In a moment: the server is still listing its channels and people.
                        (stale, last_snapshot) = (true, Instant::now());
                    }
                    let mut msgs = Vec::new();
                    for e in &events {
                        if let TsEvent::PropertyRemoved { id: PropertyId::Client(id), invoker, extra, .. } = e {
                            let banned = extra.reason == Some(Reason::KickServerBan);
                            if id.0 as u32 == me && (banned || extra.reason == Some(Reason::KickServer)) {
                                let by = invoker.as_ref().map(|i| i.name.to_string()).unwrap_or_default();
                                emit(Event::Removed { by, reason: String::new(), banned });
                                return;
                            }
                        }
                        match e {
                            TsEvent::Message { target, invoker, message } => {
                                if invoker.id.0 as u32 == me {
                                    continue;
                                }
                                for f in ts_link::shared_files(message).1 {
                                    files.heard_of(f.channel);
                                }
                                let (from, name, text) = (invoker.id.0 as u32, invoker.name.to_string(), message.clone());
                                msgs.push(match target {
                                    MessageTarget::Client(_) => Event::Private { with: from, name, from, text, ts_ms: now_ms() },
                                    MessageTarget::Poke(_) => Event::Poked { from, name, text },
                                    MessageTarget::Server => Event::Chat { from, channel: 0, text: format!("[server] {text}"), ts_ms: now_ms() },
                                    MessageTarget::Channel => Event::Chat { from, channel: 0, text, ts_ms: now_ms() },
                                });
                            }
                            _ => stale = true,
                        }
                    }
                    if let Ok(st) = con.get_state() {
                        // The sender's name must be known before their message shows up.
                        if stale && !msgs.is_empty() {
                            stale = false;
                            last_snapshot = Instant::now();
                            let (channels, users) = snapshot(st);
                            note_me(st, &powers, &shared);
                            emit(Event::Snapshot { me, channels, users });
                            streams.people(st).into_iter().for_each(&emit);
                        }
                        let my_channel = st.clients.get(&st.own_client).map_or(0, |c| c.channel.0 as u32);
                        for mut msg in msgs {
                            if let Event::Chat { from, channel, .. } = &mut msg {
                                *channel = st.clients.get(&tsclientlib::ClientId(*from as u16)).map_or(my_channel, |c| c.channel.0 as u32);
                            }
                            emit(msg);
                        }
                    }
                }
                StreamItem::MessageResult(handle, result) if telling.answer == Some(handle) => telling.answered(result.is_ok()),
                StreamItem::MessageResult(handle, result) => match (pending.remove(&handle).map(|(_, p)| p), result.map_err(|e| e.error)) {
                    (None, result) => drop(files.answered(&mut con, handle, &result, &emit)),
                    (Some(Pending::Stream(to)), result) => {
                        if let Err(e) = &result {
                            tracing::debug!("a stream: {e}");
                        }
                        if let Some(to) = to {
                            let _ = to.send(result);
                        }
                    }
                    (Some(Pending::Poke { .. } | Pending::Manage(_)), Ok(())) => {}
                    (Some(Pending::Join { channel, password }), Ok(())) => files.entered(channel, password),
                    (Some(Pending::Join { channel, password }), Err(TsError::ChannelInvalidPassword)) => {
                        emit(Event::PasswordNeeded { channel, wrong: password.is_some() })
                    }
                    (Some(Pending::Private { to, name, text }), Ok(())) => {
                        emit(Event::Private { with: to, name, from: me, text, ts_ms: now_ms() })
                    }
                    // The error is for an empty list.
                    (Some(Pending::Bans), Ok(()) | Err(TsError::DatabaseEmptyResult)) => {
                        let me = con.get_state().ok().and_then(|st| Some(st.clients.get(&st.own_client)?.database_id.0));
                        let ours = |by| powers.may("b_client_ban_delete") || (powers.may("b_client_ban_delete_own") && Some(by) == me);
                        emit(Event::Bans(Ok(bans.take(ours))));
                    }
                    // One that is gone already is fine too.
                    (Some(Pending::Lift(mut rest)), Ok(()) | Err(TsError::BanInvalidId)) => {
                        let next = rest.pop();
                        let sent = match next {
                            Some(id) => ts_bans::lift(&mut con, id),
                            None => {
                                emit(Event::BanLifted(Ok(())));
                                bans.ask(&mut con)
                            }
                        };
                        let wait = if next.is_some() { Pending::Lift(rest) } else { Pending::Bans };
                        match sent {
                            Ok(handle) => {
                                pending.insert(handle, (Instant::now(), wait));
                            }
                            Err(e) => emit(wait.failed(&e)),
                        }
                    }
                    // Not worth a message: only how long it has been running is missing then.
                    (Some(Pending::Facts), result) => {
                        if let (Ok(()), Ok(st)) = (result, con.get_state()) {
                            emit(Event::Facts(facts(st)));
                        }
                    }
                    (Some(Pending::Key), Ok(())) => emit(Event::PrivilegeKey(Ok(()))),
                    // The server does not echo our own messages back.
                    (Some(Pending::Chat { channel, text } | Pending::Share { channel, text }), Ok(())) => emit(Event::Chat { from: me, channel, text, ts_ms: now_ms() }),
                    (Some(Pending::Key), Err(TsError::PrivilegeKeyInvalid)) => {
                        emit(Event::PrivilegeKey(Err("The server did not accept this key: it is wrong or has already been used.".into())))
                    }
                    (Some(p), Err(e)) => emit(p.failed(&reason(e))),
                },
                StreamItem::DisconnectedTemporarily(_) => {
                    lost = true;
                    telling.lost();
                    files.lost();
                    streams.lost();
                    // The new connection counts its commands from zero again.
                    for (_, (_, p)) in pending.drain() {
                        emit(match p {
                            Pending::Facts | Pending::Stream(_) => continue,
                            Pending::Key => Event::PrivilegeKey(Err("Connection lost before the server answered. Try again.".into())),
                            p => p.failed("connection lost"),
                        });
                    }
                    emit(Event::ServerError("connection lost, reconnecting…".into()));
                }
                StreamItem::MessageEvent(m) if powers.hear(&m) => stale = true,
                item => shared_file = files.item(&mut con, item, &emit),
            },
        }
        if let Some(file) = shared_file {
            let share = Pending::Share { channel: file.channel, text: file.text.clone() };
            let cmd = con.get_state().ok().map(|st| st.send_message(MessageTarget::Channel, &file.text));
            match cmd.and_then(|cmd| cmd.send_with_result(&mut con).ok()) {
                Some(handle) => drop(pending.insert(handle, (Instant::now(), share))),
                None => emit(share.failed("connection lost")),
            }
        }
    }

    // Leave politely, but never hang the shutdown.
    if con.disconnect(DisconnectOptions::new()).is_ok() {
        let _ = tokio::time::timeout(Duration::from_secs(2), con.events().for_each(|_| async {})).await;
    }
}

#[cfg(test)]
mod tests {
    use super::{dj_name, software, srv_host};

    /// The panel's `clientSoftware` reads this format.
    #[test]
    fn names_the_app_and_its_system() {
        let text = software();
        let (version, system) = text.strip_prefix("DuskHope/").and_then(|t| t.strip_suffix(')')).and_then(|t| t.split_once(" (")).expect(&text);
        assert_eq!(version, env!("CARGO_PKG_VERSION"));
        assert!(["Android", "Linux", "macOS", "Windows"].contains(&system), "{system}");
    }

    #[test]
    fn recognizes_the_dj_role() {
        assert!(["DJ", "dj", "🎧 DJ", "[Dj]"].into_iter().all(dj_name));
        assert!(!["Ex-DJ", "DJ Admin", "Guest", ""].into_iter().any(dj_name));
    }

    /// The website checks the same values in `dj.test.ts`.
    #[test]
    #[ignore = "prints a new test vector"]
    fn identity_vector() {
        use tsclientlib::Identity;
        let id = Identity::create();
        let text = "VoiceTeam music bot\nserver:s1\nnonce:n1";
        let hex = |b: Vec<u8>| b.iter().map(|b| format!("{b:02x}")).collect::<String>();
        println!("VECTOR {} {} {}", hex(id.key().to_pub().to_short()), hex(id.key().clone().sign(text.as_bytes())), id.key().to_pub().get_uid());
    }

    #[test]
    fn everybody_has_their_own_hardware_id() {
        use super::{hardware_id, Identity};
        let (a, b) = (Identity::create(), Identity::create());
        assert_eq!(hardware_id(&a), hardware_id(&a));
        assert_ne!(hardware_id(&a), hardware_id(&b));
        assert_eq!(hardware_id(&a).split(',').map(str::len).collect::<Vec<_>>(), [32, 32]);
    }

    #[test]
    fn srv_lookup_only_for_plain_domains() {
        assert_eq!(srv_host(" ts.example.com "), Some("ts.example.com"));
        for direct in ["ts.example.com:9001", "10.0.0.1", "10.0.0.1:9987", "::1", "[::1]:9987", "localhost", "nickname"] {
            assert_eq!(srv_host(direct), None, "{direct}");
        }
    }
}
