//! DuskHope server: SFU-style voice relay (UDP) + control/chat (TCP) + file transfer (TCP).
//!
//! Voice never gets decoded or mixed on the server: each Opus frame is authenticated,
//! then re-encrypted and forwarded to the other members of the sender's channel.

mod files;
mod limits;
mod state;
mod tls;
mod voice;

use std::{net::SocketAddr, path::PathBuf, sync::Arc};

use clap::Parser;
use duskhope_protocol::{
    decode_body, encode_frame, ClientMsg, Hello, ServerMsg, MAX_CHAT_LEN, MAX_FRAME,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
};
use tokio_rustls::TlsAcceptor;
use tracing::{info, warn};

use limits::Login;
use state::{Outbox, Session, State};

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
    /// Where the self-signed certificate is stored/generated.
    #[arg(long, default_value = "tls")]
    tls_dir: PathBuf,
    /// Extra DNS names / IPs for the self-signed certificate.
    #[arg(long)]
    tls_name: Vec<String>,
    /// Password required to log in (also read from DUSKHOPE_PASSWORD). If unset, one is
    /// generated, kept in --tls-dir and printed at startup.
    #[arg(long, env = "DUSKHOPE_PASSWORD", hide_env_values = true)]
    password: Option<String>,
    /// Let anyone log in without a password (also DUSKHOPE_OPEN=true).
    #[arg(long, env = "DUSKHOPE_OPEN", action = clap::ArgAction::SetTrue, value_parser = clap::builder::BoolishValueParser::new())]
    open: bool,
    /// Channel names, comma separated; everyone starts in the first (also DUSKHOPE_CHANNELS).
    #[arg(long, env = "DUSKHOPE_CHANNELS", value_delimiter = ',')]
    channels: Vec<String>,
    /// Keep the number of connected users in this file, so an update can wait for an empty server.
    #[arg(long)]
    status_file: Option<PathBuf>,
    /// UDP receive sockets (SO_REUSEPORT); 0 = one per CPU core.
    #[arg(long, default_value_t = 0)]
    voice_workers: usize,
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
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
    let state = Arc::new(State::new(args.files_dir.clone(), args.max_file_mib << 20, password, storage, last_file + 1, state::channels(&args.channels), args.status_file.clone()));
    state.write_status(0);

    voice::spawn(state.clone(), args.bind, if args.voice_workers == 0 {
            std::thread::available_parallelism().map_or(1, |n| n.get())
        } else {
            args.voice_workers
        }).await?;

    let listener = TcpListener::bind(args.bind).await?;
    info!("listening on {} (tcp+udp)", args.bind);
    loop {
        let (sock, peer) = listener.accept().await?;
        sock.set_nodelay(true).ok();
        let state = state.clone();
        let acceptor = acceptor.clone();
        tokio::spawn(async move {
            if let Err(e) = handle_conn(state, acceptor, sock, peer).await {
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

async fn read_frame(sock: &mut Conn, buf: &mut Vec<u8>) -> anyhow::Result<()> {
    let mut len = [0u8; 4];
    sock.read_exact(&mut len).await?;
    let len = u32::from_le_bytes(len) as usize;
    anyhow::ensure!(len <= MAX_FRAME, "frame too large");
    buf.resize(len, 0);
    sock.read_exact(buf).await?;
    Ok(())
}

/// First frame decides what this connection is: a control session or a file transfer.
async fn handle_conn(state: Arc<State>, acceptor: TlsAcceptor, tcp: TcpStream, peer: SocketAddr) -> anyhow::Result<()> {
    let mut sock = tokio::time::timeout(std::time::Duration::from_secs(10), acceptor.accept(tcp)).await??;
    let mut buf = Vec::new();
    tokio::time::timeout(std::time::Duration::from_secs(10), read_frame(&mut sock, &mut buf)).await??;

    match decode_body::<Hello>(&buf)? {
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
            control_session(state, sock, peer, name).await
        }
        Hello::File(req) => files::handle(state, sock, req).await,
    }
}

async fn control_session(
    state: Arc<State>,
    sock: Conn,
    peer: SocketAddr,
    name: String,
) -> anyhow::Result<()> {
    let name: String = name.trim().chars().take(32).collect();
    anyhow::ensure!(!name.is_empty(), "empty name");

    let (mut rd, mut wr) = tokio::io::split(sock);
    let (outbox, mut rx) = Outbox::new();
    let overflow = outbox.overflow.clone();
    let session = state.add_session(name.clone(), outbox);
    info!("{peer}: {name} logged in as #{}", session.id);

    let writer = tokio::spawn(async move {
        while let Some(msg) = rx.recv().await {
            let Ok(frame) = encode_frame(&msg) else { continue };
            if wr.write_all(&frame).await.is_err() {
                break;
            }
        }
    });

    let mut buf = Vec::new();
    let mut limit = limits::RateLimit::new(std::time::Instant::now());
    let reader = async {
        loop {
            let mut len = [0u8; 4];
            rd.read_exact(&mut len).await?;
            let len = u32::from_le_bytes(len) as usize;
            anyhow::ensure!(len <= MAX_FRAME, "frame too large");
            buf.resize(len, 0);
            rd.read_exact(&mut buf).await?;
            let msg = decode_body::<ClientMsg>(&buf)?;
            if !matches!(msg, ClientMsg::Ping(_)) && !limit.allow(std::time::Instant::now()) {
                session.tx.send(ServerMsg::Error("you are sending too fast".into()));
                continue;
            }
            match msg {
                ClientMsg::Join { channel } => state.move_user(&session, channel),
                ClientMsg::Chat { text } => {
                    if text.len() <= MAX_CHAT_LEN && !text.trim().is_empty() {
                        state.chat(&session, text);
                    }
                }
                ClientMsg::Ping(n) => {
                    session.tx.send(ServerMsg::Pong(n));
                }
            }
        }
    };
    let result: anyhow::Result<()> = tokio::select! {
        result = reader => result,
        () = overflow.notified() => Err(anyhow::anyhow!("client stopped reading")),
    };

    state.remove_session(&session);
    info!("{peer}: {} left", session.name);
    writer.abort();
    result
}

#[allow(dead_code)]
fn _assert_send(_: &Session) {}
