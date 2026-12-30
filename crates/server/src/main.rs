//! DuskHope server: SFU-style voice relay (UDP) + control/chat (TCP) + file transfer (TCP) +
//! video relay (TCP).
//!
//! Voice never gets decoded or mixed on the server: each Opus frame is authenticated,
//! then re-encrypted and forwarded to the other members of the sender's channel. Only the music bot (see `music`)
//! makes some of its own.

mod decode;
mod fetch;
mod files;
mod history;
mod limits;
mod looks;
mod music;
mod roster;
mod state;
mod tls;
mod udp;
mod video;
mod voice;

use std::{net::SocketAddr, path::PathBuf, sync::{mpsc::Sender, Arc}, time::Duration};

use clap::Parser;
use duskhope_protocol::{
    decode_body, decode_hello, encode_for, encode_frame, Census, ClientMsg, Hello, Role, ServerMsg, MAX_CHAT_LEN, MAX_FRAME, MAX_NAME_LEN, MAX_SECRET_LEN,
    MIN_SECRET_LEN,
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::Semaphore,
};
use tokio_rustls::TlsAcceptor;
use tracing::{info, warn};

use limits::{Admitted, Login, Waiting};
use state::{Newcomer, Out, Outbox, Session, State};

pub type Conn = tokio_rustls::server::TlsStream<TcpStream>;

#[derive(Parser)]
#[command(version, about = "DuskHope voice server")]
struct Args {
    /// Address for both TCP (control, files) and UDP (voice).
    #[arg(long, default_value = "0.0.0.0:7878")]
    bind: SocketAddr,
    /// Where shared files are stored.
    #[arg(long, default_value = "files")]
    files_dir: PathBuf,
    /// Max size of one shared file in MiB.
    #[arg(long, default_value_t = 512)]
    max_file_mib: u64,
    /// Max total size of all shared files in MiB.
    #[arg(long, default_value_t = 10_240)]
    max_storage_mib: u64,
    /// PEM certificate chain (e.g. Let's Encrypt). Omit to use a self-signed certificate.
    #[arg(long, requires = "tls_key")]
    tls_cert: Option<PathBuf>,
    /// PEM private key matching --tls-cert.
    #[arg(long, requires = "tls_cert")]
    tls_key: Option<PathBuf>,
    /// Where the self-signed certificate, accounts, bans and the admin key are kept.
    #[arg(long, default_value = "tls")]
    tls_dir: PathBuf,
    /// Extra DNS names / IPs for the self-signed certificate.
    #[arg(long)]
    tls_name: Vec<String>,
    /// What the server is called, for people who gave it no name of their own (also DUSKHOPE_NAME).
    #[arg(long, env = "DUSKHOPE_NAME", default_value = "", hide_default_value = true)]
    name: String,
    /// Password required to log in (also read from DUSKHOPE_PASSWORD). If unset, one is
    /// generated, kept in --tls-dir and printed at startup.
    #[arg(long, env = "DUSKHOPE_PASSWORD", hide_env_values = true)]
    password: Option<String>,
    /// Let anyone log in without a password (also DUSKHOPE_OPEN=true).
    #[arg(long, env = "DUSKHOPE_OPEN", action = clap::ArgAction::SetTrue, value_parser = clap::builder::BoolishValueParser::new())]
    open: bool,
    /// Channel names, comma separated; everyone starts in the first (also DUSKHOPE_CHANNELS). Once an
    /// admin changes the channels in the app, those count.
    #[arg(long, env = "DUSKHOPE_CHANNELS", value_delimiter = ',')]
    channels: Vec<String>,
    /// Messages kept per channel, for people who come in later; 0 keeps none. They are stored in
    /// --files-dir (also DUSKHOPE_HISTORY).
    #[arg(long, env = "DUSKHOPE_HISTORY", default_value_t = 200)]
    history: usize,
    /// Messages kept per channel that people can still search for (also DUSKHOPE_OLDER). No effect when
    /// --history is 0.
    #[arg(long, env = "DUSKHOPE_OLDER", default_value_t = 10_000)]
    older: usize,
    /// Kilobits per second that sharing a screen or camera may take for each person who shares, and that again
    /// for everyone who watches; 0 turns it off (also DUSKHOPE_VIDEO_KBPS).
    #[arg(long, env = "DUSKHOPE_VIDEO_KBPS", default_value_t = 4000)]
    video_kbps: u32,
    /// Kilobits per second that may go to everyone who watches something, together; 0 is as much as it takes
    /// (also DUSKHOPE_VIDEO_TOTAL_KBPS). Those who share send less when many watch. Voice does not count.
    #[arg(long, env = "DUSKHOPE_VIDEO_TOTAL_KBPS", default_value_t = 0)]
    video_total_kbps: u32,
    /// How many people may be connected; 0 is any number (also DUSKHOPE_MAX_USERS). Admins always get in,
    /// and the music bot takes no place.
    #[arg(long, env = "DUSKHOPE_MAX_USERS", default_value_t = 0)]
    max_users: usize,
    /// Set by VoiceTeam on the servers that it hosts, for the music bot. Without it there is none.
    #[arg(long, env = "DUSKHOPE_MUSIC_KEY", hide = true, hide_env_values = true)]
    music_key: Option<String>,
    /// Keep the number of connected users in this file, so an update can wait for an empty server.
    #[arg(long)]
    status_file: Option<PathBuf>,
    /// Disconnect a client that sent nothing for this many seconds. Clients ping every 3 seconds.
    #[arg(long, default_value_t = 30, value_parser = clap::value_parser!(u64).range(1..))]
    idle_secs: u64,
    /// UDP receive sockets (SO_REUSEPORT); 0 = one per CPU core.
    #[arg(long, default_value_t = 0)]
    voice_workers: usize,
}

fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    // The music bot started us, for one song.
    match args.split_first() {
        Some((first, rest)) if first == decode::ARG => decode::run(rest),
        _ => serve(),
    }
}

#[tokio::main]
async fn serve() -> anyhow::Result<()> {
    tracing_subscriber::fmt().with_env_filter(
        tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
    ).init();
    let args = Args::parse();

    tokio::fs::create_dir_all(&args.files_dir).await?;
    let acceptor = tls::acceptor(args.tls_cert.as_deref(), args.tls_key.as_deref(), &args.tls_dir, &args.tls_name)?;
    let password = login_password(args.password.clone(), args.open, &args.tls_dir)?;
    let (used, last_file) = limits::scan_files(&args.files_dir)?;
    info!("{} MiB of {} MiB file storage used", used >> 20, args.max_storage_mib);
    let storage = limits::Storage::new(used, args.max_storage_mib << 20);
    let roster = roster::Roster::load(&args.tls_dir)?;
    if let (false, Some(key)) = (roster.has_admin(), roster.admin_key()) {
        warn!("no admin yet. Make an account in the app, then enter this admin key there: {key}");
    }
    let mut state = State::new(args.files_dir.clone(), args.max_file_mib << 20, password, storage, last_file + 1, state::channels(&args.channels), args.status_file.clone(), args.history, args.older, roster, args.video_kbps);
    state.call(&args.name);
    state.max_users = args.max_users;
    state.shares.limit(args.video_total_kbps);
    let state = Arc::new(state);
    state.first_status();

    let port = voice::spawn(state.hall.clone(), args.bind, if args.voice_workers == 0 {
            std::thread::available_parallelism().map_or(1, |n| n.get())
        } else {
            args.voice_workers
        })?;

    let music = match args.music_key.clone().filter(|k| !k.is_empty()) {
        Some(key) => Some(music::spawn(state.clone(), port, &args.tls_dir, key)?),
        None => None,
    };

    {
        let state = state.clone();
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(Duration::from_secs(10));
            loop {
                tick.tick().await;
                state.move_idle(std::time::Instant::now());
            }
        });
    }

    let listener = TcpListener::bind(args.bind).await?;
    info!("listening on {} (tcp+udp)", args.bind);
    let idle = Duration::from_secs(args.idle_secs);
    let waiting = Arc::new(Waiting::default());
    loop {
        let (sock, peer) = match listener.accept().await {
            Ok(accepted) => accepted,
            // Out of file descriptors, or a client that already hung up: no reason to drop everyone.
            Err(e) => {
                warn!("cannot accept a connection: {e}");
                tokio::time::sleep(Duration::from_millis(200)).await;
                continue;
            }
        };
        let Some(admitted) = waiting.admit(peer.ip()) else {
            tracing::debug!("{peer}: too many connections that have not logged in");
            continue;
        };
        sock.set_nodelay(true).ok();
        let state = state.clone();
        let acceptor = acceptor.clone();
        let music = music.clone();
        tokio::spawn(async move {
            if let Err(e) = handle_conn(state, acceptor, sock, peer, admitted, idle, music).await {
                if e.to_string().contains("close_notify") {
                    tracing::debug!("{peer}: {e}");
                } else {
                    warn!("{peer}: {e}");
                }
            }
        });
    }
}

/// The configured password, else the generated one from an earlier run, else a new one.
fn login_password(given: Option<String>, open: bool, dir: &std::path::Path) -> anyhow::Result<Option<String>> {
    if let Some(password) = given.filter(|p| !p.is_empty()) {
        return Ok(Some(password));
    }
    if open {
        warn!("running open: anyone who can reach this server can log in");
        return Ok(None);
    }
    let path = dir.join("password");
    let password = match std::fs::read_to_string(&path) {
        Ok(saved) if !saved.trim().is_empty() => saved.trim().to_string(),
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
        _ => {
            let new = format!("{:016x}", rand::random::<u64>());
            std::fs::create_dir_all(dir)?;
            tls::write_private(&path, new.as_bytes())?;
            new
        }
    };
    warn!("no password set, using the generated one: {password} (saved in {})", path.display());
    Ok(Some(password))
}

/// Constant-time comparison so password checks don't leak length-of-match timing.
fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    let mut d = (a.len() ^ b.len()) as u8;
    for i in 0..a.len().max(b.len()) {
        d |= a.get(i).copied().unwrap_or(0) ^ b.get(i).copied().unwrap_or(0);
    }
    d == 0
}

async fn read_frame(sock: &mut (impl AsyncRead + Unpin), buf: &mut Vec<u8>) -> anyhow::Result<()> {
    let mut len = [0u8; 4];
    sock.read_exact(&mut len).await?;
    let len = u32::from_le_bytes(len) as usize;
    anyhow::ensure!(len <= MAX_FRAME, "frame too large");
    buf.resize(len, 0);
    sock.read_exact(buf).await?;
    Ok(())
}

/// How long the handshake may take, and then the login. Over a very slow connection that is several seconds each.
const ENTER: Duration = Duration::from_secs(20);
/// What goes to a client at once, in bytes, if more waits for it.
const TOGETHER: usize = 16 << 10;

/// First frame decides what this connection is: a control session or a file transfer.
async fn handle_conn(state: Arc<State>, acceptor: TlsAcceptor, tcp: TcpStream, peer: SocketAddr, admitted: Admitted, idle: Duration, music: Option<Sender<music::Msg>>) -> anyhow::Result<()> {
    let mut sock = tokio::time::timeout(ENTER, acceptor.accept(tcp)).await??;
    let mut buf = Vec::new();
    tokio::time::timeout(ENTER, read_frame(&mut sock, &mut buf)).await??;

    let (hello, level, login) = decode_hello(&buf)?;
    match hello {
        Hello::Control { name, password } => {
            if let Some(want) = &state.password {
                let correct = ct_eq(want.as_bytes(), password.as_bytes());
                let refusal = match state.logins.attempt(peer.ip(), correct, std::time::Instant::now()) {
                    Login::Ok => None,
                    Login::Wrong => Some("wrong password"),
                    Login::Blocked => Some("too many wrong passwords, try again in a minute"),
                };
                if let Some(why) = refusal {
                    let _ = sock.write_all(&encode_frame(&ServerMsg::Error(why.into()))?).await;
                    let _ = sock.shutdown().await;
                    anyhow::bail!(why);
                }
            }
            let name: String = name.trim().chars().filter(|c| !c.is_control()).take(MAX_NAME_LEN).collect();
            anyhow::ensure!(!name.is_empty(), "empty name");
            let (account, role, dj) = match who(&state, peer, &name, login.account).await {
                Ok(who) => who,
                Err(why) => {
                    let _ = sock.write_all(&encode_frame(&ServerMsg::Error(why.clone()))?).await;
                    let _ = sock.shutdown().await;
                    anyhow::bail!(why);
                }
            };
            drop(admitted);
            let new = Newcomer { name, ip: peer.ip(), level, account, role, dj, resume: login.resume };
            control_session(state, sock, peer, new, idle, music).await
        }
        Hello::File(req) => {
            drop(admitted);
            files::handle(state, sock, req).await
        }
        Hello::Video(req) => video::handle(state, sock, req, admitted).await,
        Hello::Census { password } => {
            // Counted like a login, or this would be a way to guess the password.
            let correct = state.password.as_ref().is_none_or(|want| ct_eq(want.as_bytes(), password.as_bytes()));
            let may = state.password.is_none() || state.logins.attempt(peer.ip(), correct, std::time::Instant::now()) == Login::Ok;
            let answer = if may { Census::People(state.head_count() as u32) } else { Census::Refused };
            let send = async {
                sock.write_all(&encode_frame(&answer)?).await?;
                Ok(sock.shutdown().await?)
            };
            tokio::time::timeout(ENTER, send).await?
        }
    }
}

/// Hashing takes much memory, so not too many at once.
static HASHING: Semaphore = Semaphore::const_new(2);
/// Nor should searching take all of the processor.
static SEARCHING: Semaphore = Semaphore::const_new(2);
/// The longest text to search for, in characters.
const MAX_SEARCH: usize = 100;

async fn slowly<T: Send + 'static>(turns: &Semaphore, work: impl FnOnce() -> T + Send + 'static) -> anyhow::Result<T> {
    let _turn = turns.acquire().await?;
    Ok(tokio::task::spawn_blocking(work).await?)
}

/// The account and role of somebody who logs in, or why they can't.
async fn who(state: &State, peer: SocketAddr, name: &str, secret: Option<String>) -> Result<(Option<String>, Role, bool), String> {
    let mut found = (None, Role::Guest, false);
    if let Some((account, hash, role, dj)) = state.roster.account(name) {
        let Some(secret) = secret.filter(|s| !s.is_empty() && s.len() <= MAX_SECRET_LEN) else {
            return Err("this name belongs to an account".into());
        };
        if state.logins.attempt(peer.ip(), false, std::time::Instant::now()) == Login::Blocked {
            return Err("too many wrong passwords, try again in a minute".into());
        }
        if !slowly(&HASHING, move || roster::verify(&secret, &hash)).await.map_err(|e| e.to_string())? {
            return Err("wrong account password".into());
        }
        state.logins.forgive(peer.ip());
        found = (Some(account), role, dj);
    } else if roster::fold(name) == roster::fold(music::NAME) {
        return Err("this name belongs to an account".into());
    }
    let Some(ban) = state.roster.banned(peer.ip(), found.0.as_deref(), found.1, state::now_ms()) else { return Ok(found) };
    let why = if ban.until_ms.is_some() { "you are banned from this server for a while" } else { "you are banned from this server" };
    Err(if ban.reason.is_empty() { why.into() } else { format!("{why}: {}", ban.reason) })
}

async fn set_secret(state: &State, session: &Session, secret: String) -> Result<(), String> {
    if secret.chars().count() < MIN_SECRET_LEN || secret.len() > MAX_SECRET_LEN {
        return Err("the password is too short or too long".into());
    }
    let hash = slowly(&HASHING, move || roster::hash(&secret)).await.and_then(|h| h).map_err(|e| e.to_string())?;
    state.set_secret(session, hash)
}

async fn control_session(state: Arc<State>, sock: Conn, peer: SocketAddr, new: Newcomer, idle: Duration, music: Option<Sender<music::Msg>>) -> anyhow::Result<()> {
    let (name, level) = (new.name.clone(), new.level);
    let (mut rd, mut wr) = tokio::io::split(sock);
    let (outbox, mut rx) = Outbox::new();
    let overflow = outbox.overflow.clone();
    let session = match state.add_session(new, outbox) {
        Ok(session) => session,
        Err(why) => {
            let _ = wr.write_all(&encode_frame(&ServerMsg::Error(why.into()))?).await;
            let _ = wr.shutdown().await;
            anyhow::bail!("{name}: {why}");
        }
    };
    info!("{peer}: {name} logged in as #{}", session.id);

    let mut writer = tokio::spawn(async move {
        // Together what waits, such as all that somebody who comes in is told: that is fewer packets and less work.
        let mut together = Vec::new();
        let mut last = false;
        while !last {
            let mut next = rx.recv().await;
            loop {
                let msg = match next {
                    Some(Out::Send(msg)) => Some(msg),
                    Some(Out::Same(frame)) => {
                        together.extend_from_slice(&frame);
                        None
                    }
                    Some(Out::End(msg)) => {
                        last = true;
                        msg
                    }
                    None => {
                        last = true;
                        None
                    }
                };
                match msg.map(|m| encode_for(level, &m)) {
                    Some(Ok(frame)) => together.extend_from_slice(&frame),
                    Some(Err(e)) => warn!("{peer}: message not sent: {e}"),
                    None => {}
                }
                if last || together.len() >= TOGETHER {
                    break;
                }
                match rx.try_recv() {
                    Ok(more) => next = Some(more),
                    Err(_) => break,
                }
            }
            // Without the flush, TLS keeps the end back when the connection is full, until the next message.
            if wr.write_all(&together).await.is_err() || wr.flush().await.is_err() {
                break;
            }
            together.clear();
            together.shrink_to(TOGETHER);
        }
        let _ = tokio::time::timeout(Duration::from_secs(2), wr.shutdown()).await;
    });

    let mut buf = Vec::new();
    let mut limit = limits::RateLimit::new(std::time::Instant::now());
    let reader = async {
        loop {
            // A client that lost its network never says goodbye.
            tokio::time::timeout(idle, read_frame(&mut rd, &mut buf)).await.map_err(|_| anyhow::anyhow!("client went silent"))??;
            let msg = decode_body::<ClientMsg>(&buf)?;
            if !matches!(msg, ClientMsg::Ping(_)) && !limit.allow(std::time::Instant::now()) {
                session.tx.send(ServerMsg::Error("you are sending too fast".into()));
                continue;
            }
            // These also come without anybody being there.
            let by_itself = match &msg {
                ClientMsg::Ping(_) | ClientMsg::Away(Some(_)) | ClientMsg::Avatar(_) => true,
                ClientMsg::Muted(muted) => *session.muted.read() == *muted,
                _ => false,
            };
            if !by_itself {
                session.touch();
            }
            match msg {
                ClientMsg::Join { channel } => state.move_user(&session, channel),
                ClientMsg::Chat { text } => {
                    if text.len() > MAX_CHAT_LEN {
                        session.tx.send(ServerMsg::Error(format!("message not sent: longer than {MAX_CHAT_LEN} bytes")));
                    } else if !text.trim().is_empty() {
                        let order = music.as_ref().filter(|_| text.trim_start().starts_with('!')).map(|to| (to, text.clone()));
                        state.chat(&session, text);
                        if let Some((to, text)) = order {
                            let _ = to.send(music::Msg::Said(session.clone(), text));
                        }
                    }
                }
                ClientMsg::Away(away) => state.set_away(&session, away),
                ClientMsg::Avatar(avatar) => state.set_avatar(&session, avatar),
                ClientMsg::Muted(muted) => state.set_muted(&session, muted),
                ClientMsg::Ping(n) => {
                    session.tx.send(ServerMsg::Pong(n));
                }
                ClientMsg::SetSecret(secret) => {
                    let set = set_secret(&state, &session, secret).await;
                    session.tx.send(ServerMsg::SecretSet(set));
                }
                ClientMsg::UseKey(key) => {
                    session.tx.send(ServerMsg::KeyUsed(state.use_key(&session, &key)));
                }
                ClientMsg::AddChannel { name, access } => state.put_channel(&session, None, &name, access, None, None),
                ClientMsg::EditChannel { id, name, access } => state.put_channel(&session, Some(id), &name, access, None, None),
                ClientMsg::PutChannel { id, name, access, parent } => state.put_channel(&session, id, &name, access, Some(parent), None),
                ClientMsg::SetUp { id, name, access, parent, quality, idle } => state.put_channel(&session, id, &name, access, Some(parent), Some((quality, idle))),
                ClientMsg::Private { to, text } => {
                    if text.len() > MAX_CHAT_LEN {
                        session.tx.send(ServerMsg::Error(format!("message not sent: longer than {MAX_CHAT_LEN} bytes")));
                    } else if !text.trim().is_empty() {
                        state.private(&session, to, text);
                    }
                }
                ClientMsg::Poke { user, text } => state.poke(&session, user, &text),
                ClientMsg::DropLook(what) => state.drop_look(&session, &what),
                ClientMsg::DropChannel(id) => state.drop_channel(&session, id),
                ClientMsg::Move { user, channel } => state.move_other(&session, user, channel),
                ClientMsg::Kick { user, reason } => state.remove(&session, user, &reason, None),
                ClientMsg::Ban { user, reason, minutes } => state.remove(&session, user, &reason, Some(minutes)),
                ClientMsg::Unban(id) => state.unban(&session, id),
                ClientMsg::SetRole { account, role } => state.set_role(&session, &account, role),
                ClientMsg::Report { about, line, said, why } => {
                    session.tx.send(ServerMsg::Reported(state.report(&session, &about, line, &said, &why)));
                }
                ClientMsg::CloseReport(id) => state.close_report(&session, id),
                ClientMsg::DropMe => state.drop_me(&session),
                ClientMsg::DropAccount(account) => state.drop_account(&session, &account),
                ClientMsg::People => state.people(&session),
                ClientMsg::EditLine { id, text } => {
                    if text.len() > MAX_CHAT_LEN {
                        session.tx.send(ServerMsg::Error(format!("message not sent: longer than {MAX_CHAT_LEN} bytes")));
                    } else if !text.trim().is_empty() {
                        state.edit_line(&session, id, text);
                    }
                }
                ClientMsg::DropLine(id) => state.drop_line(&session, id),
                ClientMsg::React { id, emoji, on } => state.react(&session, id, &emoji, on),
                ClientMsg::Search { text, before } => {
                    let text: String = text.chars().take(MAX_SEARCH).collect();
                    let (all, me) = (state.all_said(&session), session.owner());
                    let found = slowly(&SEARCHING, move || {
                        let (lines, more) = history::search(&all, &text, before, &me);
                        ServerMsg::Found { text, lines, more }
                    });
                    session.tx.send(found.await?);
                }
                ClientMsg::Around(id) => state.around(&session, id),
                ClientMsg::DropFile(id) => state.drop_file(&session, id),
                ClientMsg::Rename(name) => state.rename(&session, &name),
                ClientMsg::SetDj { account, on } => state.set_dj(&session, &account, on),
                ClientMsg::Music(_) if !session.dj() => session.refuse(),
                ClientMsg::Music(ask) => {
                    if let Some(to) = &music {
                        let _ = to.send(music::Msg::Ask(session.clone(), ask));
                    }
                }
            }
        }
    };
    let result: anyhow::Result<()> = tokio::select! {
        result = reader => result,
        () = overflow.notified() => Err(anyhow::anyhow!("client stopped reading")),
        // It was told to end: somebody was removed, or came back on another connection.
        _ = &mut writer => Ok(()),
    };

    state.remove_session(&session);
    info!("{peer}: {} left", session.name);
    writer.abort();
    result
}

#[allow(dead_code)]
fn _assert_send(_: &Session) {}
