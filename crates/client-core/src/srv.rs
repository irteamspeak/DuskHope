//! From an address to the IP addresses of its server. SRV records: a domain says with them on which host and port its
//! server is. Hosting providers use them to put each server on its own port, without people having to type it.
//!
//! The DNS of some providers, in Iran above all, often has no answer for names that exist. So when this computer's has
//! none, others are asked, and after those we go where the server was the last time. To VoiceTeam's servers we go without
//! asking for their IP address, which we know; only the port may have to be looked up.

use std::{
    future::Future,
    io,
    net::{IpAddr, Ipv4Addr, SocketAddr},
    path::{Path, PathBuf},
    time::Duration,
};

use futures::future::select_ok;
use hickory_resolver::{
    config::{NameServerConfig, ResolverConfig, ResolverOpts, CLOUDFLARE},
    net::runtime::TokioRuntimeProvider,
    proto::rr::RData,
    system_conf::read_system_conf,
    TokioResolver,
};
use parking_lot::Mutex;

/// Asked when this computer's DNS has no answer: Cloudflare, Google, and Shecan, which is in Iran.
const OTHERS: [Ipv4Addr; 3] = [Ipv4Addr::new(1, 1, 1, 1), Ipv4Addr::new(8, 8, 8, 8), Ipv4Addr::new(178, 22, 122, 100)];
/// How long this computer's DNS has before the others are asked too.
const HEAD_START: Duration = Duration::from_millis(700);
/// How long all of them have if we know another way.
const GIVE_UP: Duration = Duration::from_secs(2);
/// Where VoiceTeam's servers are. If nothing answers there any more, DNS is asked.
const VOICETEAM: (&str, IpAddr) = (".voiceteam.ir", IpAddr::V4(Ipv4Addr::new(78, 108, 123, 145)));
/// How long a server has to answer there.
const KNOCK: Duration = Duration::from_millis(1_500);
/// The most addresses to remember.
const MOST: usize = 200;

/// The host to ask for a record, or `None` when the address already says where to go
/// (an IP, an explicit port) or is not a domain (TeamSpeak nicknames, localhost).
fn host(address: &str) -> Option<&str> {
    let host = address.trim().trim_end_matches('.');
    let domain = host.contains('.') && !host.contains(':') && host.parse::<std::net::IpAddr>().is_err();
    domain.then_some(host)
}

/// Where the record of `service` (like `_ts3._udp`) at this address points. `None` when there is none,
/// or it could not be found out within `patience`.
pub async fn find(service: &str, address: &str, patience: Duration) -> Option<Vec<SocketAddr>> {
    let host = host(address)?;
    let name = format!("{service}.{host}.");
    let known = known(&places(), &name);
    let patience = if known.is_some() { patience.min(GIVE_UP) } else { patience };
    // For ours all are asked at once.
    let head_start = if is_ours(host) { Duration::ZERO } else { HEAD_START };
    let asked = first(head_start, async { record(system(), &name).await }, others(|dns| record(dns, &name)));
    let found = match tokio::time::timeout(patience, asked).await.ok().flatten() {
        Some(Some((target, port))) => hosts(&target, port).await.ok(),
        Some(None) => {
            remember(&places(), &name, &[]);
            return None;
        }
        None => None,
    };
    match found {
        Some(found) => {
            tracing::info!("{service} record of {host}: {found:?}");
            remember(&places(), &name, &found);
            Some(found)
        }
        None => {
            tracing::info!("no answer about the {service} record of {host}, last time it was {known:?}");
            known
        }
    }
}

/// The addresses of a host, which may also be an IP address.
pub async fn hosts(name: &str, port: u16) -> io::Result<Vec<SocketAddr>> {
    let ask = async {
        let found: Vec<_> = tokio::net::lookup_host((name, port)).await?.take(4).collect();
        if found.is_empty() { Err(io::ErrorKind::NotFound.into()) } else { Ok(found) }
    };
    let Some(host) = host(name) else { return ask.await };
    if let Some(at) = ours(host, port) {
        if answers(at[0]).await {
            return Ok(at);
        }
    }
    let key = format!("{host}:{port}");
    let last = known(&places(), &key).or_else(|| ours(host, port));
    // Kept, so that what went wrong can be told.
    let mut wrong = None;
    let system = async { ask.await.map_err(|e| wrong = Some(e)) };
    let others = others(|dns| async move {
        let answer = dns.ipv4_lookup(format!("{host}.")).await.map_err(drop)?;
        let found = answer.answers().iter().filter_map(|r| match &r.data {
            RData::A(ip) => Some(SocketAddr::new(ip.0.into(), port)),
            _ => None,
        });
        Some(found.take(4).collect::<Vec<_>>()).filter(|f| !f.is_empty()).ok_or(())
    });
    let asked = first(HEAD_START, system, others);
    let found = match last {
        Some(_) => tokio::time::timeout(GIVE_UP, asked).await.ok().flatten(),
        None => asked.await,
    };
    match found {
        Some(found) => {
            remember(&places(), &key, &found);
            Ok(found)
        }
        None => last.inspect(|at| tracing::info!("no answer about {host}, trying {at:?}")).ok_or_else(|| wrong.unwrap_or_else(|| io::ErrorKind::NotFound.into())),
    }
}

/// Whether a server of either kind is there.
async fn answers(at: SocketAddr) -> bool {
    let found = async {
        tokio::select! {
            Ok(_) = tokio::net::TcpStream::connect(at) => true,
            Some(()) = crate::ts::ask(at) => true,
            else => false,
        }
    };
    tokio::time::timeout(KNOCK, found).await.unwrap_or(false)
}

/// What `system` says, or `others` if it fails or takes longer than `head_start`. An error means that there was no answer.
async fn first<T>(head_start: Duration, system: impl Future<Output = Result<T, ()>>, others: impl Future<Output = Result<T, ()>>) -> Option<T> {
    tokio::pin!(system);
    let failed = match tokio::time::timeout(head_start, &mut system).await {
        Ok(Ok(said)) => return Some(said),
        Ok(Err(())) => true,
        Err(_) => false,
    };
    tokio::select! {
        Ok(said) = others => Some(said),
        Ok(said) = &mut system, if !failed => Some(said),
        else => None,
    }
}

/// The first answer of `OTHERS`.
async fn others<T, F: Future<Output = Result<T, ()>>>(ask: impl Fn(TokioResolver) -> F) -> Result<T, ()> {
    let asked = OTHERS.iter().filter_map(|&ip| {
        let config = ResolverConfig::from_parts(None, vec![], vec![NameServerConfig::udp_and_tcp(ip.into())]);
        resolver(config, ResolverOpts::default()).map(|dns| Box::pin(ask(dns)))
    });
    select_ok(asked).await.map(|(said, _)| said)
}

fn resolver(config: ResolverConfig, options: ResolverOpts) -> Option<TokioResolver> {
    let mut builder = TokioResolver::builder_with_config(config, TokioRuntimeProvider::default());
    *builder.options_mut() = options;
    builder.build().ok()
}

/// The DNS servers that this computer is set to.
fn system() -> Option<TokioResolver> {
    let (mut config, options) =
        read_system_conf().unwrap_or_else(|_| (ResolverConfig::udp_and_tcp(&CLOUDFLARE), ResolverOpts::default()));
    // Windows lists unreachable site-local (fec0::/10) DNS servers.
    config.name_servers.retain(|ns| !matches!(ns.ip, IpAddr::V6(ip) if ip.segments()[0] & 0xffc0 == 0xfec0));
    resolver(config, options)
}

/// Host and port of an SRV record. `Ok(None)`: there is none.
async fn record(dns: impl Into<Option<TokioResolver>>, name: &str) -> Result<Option<(String, u16)>, ()> {
    let answer = match dns.into().ok_or(())?.srv_lookup(name).await {
        Ok(answer) => answer,
        Err(e) if e.is_no_records_found() => return Ok(None),
        Err(_) => return Err(()),
    };
    let best = answer
        .answers()
        .iter()
        .filter_map(|r| match &r.data {
            RData::SRV(srv) => Some(srv),
            _ => None,
        })
        // Lowest priority value first, then the heaviest.
        .min_by_key(|srv| (srv.priority, std::cmp::Reverse(srv.weight)));
    Ok(best.map(|srv| (srv.target.to_ascii(), srv.port)))
}

pub fn is_ours(host: &str) -> bool {
    host.trim_end_matches('.').to_ascii_lowercase().ends_with(VOICETEAM.0)
}

/// VoiceTeam's servers never have the usual ports, so with one of those the real one is not known.
fn ours(host: &str, port: u16) -> Option<Vec<SocketAddr>> {
    let usual = [crate::DEFAULT_PORT, crate::ts::TS_PORT].contains(&port);
    (!usual && is_ours(host)).then(|| vec![SocketAddr::new(VOICETEAM.1, port)])
}

/// Where servers were the last time: a line for each, with what was asked and the addresses.
fn places() -> PathBuf {
    crate::config_dir().join("places")
}

static FILE: Mutex<()> = Mutex::new(());

fn known(path: &Path, what: &str) -> Option<Vec<SocketAddr>> {
    let _one = FILE.lock();
    let text = std::fs::read_to_string(path).ok()?;
    let at = text.lines().find_map(|l| l.split_once(' ').filter(|(w, _)| w.eq_ignore_ascii_case(what)))?.1;
    let found: Vec<_> = at.split(' ').filter_map(|a| a.parse().ok()).collect();
    (!found.is_empty()).then_some(found)
}

/// Without addresses it is forgotten.
fn remember(path: &Path, what: &str, at: &[SocketAddr]) {
    let _one = FILE.lock();
    let old = std::fs::read_to_string(path).unwrap_or_default();
    let mut lines: Vec<_> = old.lines().filter(|l| !l.split(' ').next().is_some_and(|w| w.eq_ignore_ascii_case(what))).collect();
    let new = at.iter().fold(what.to_ascii_lowercase(), |line, a| format!("{line} {a}"));
    if old.lines().any(|l| l == new) || at.is_empty() && lines.len() == old.lines().count() {
        return;
    }
    if !at.is_empty() {
        lines.push(&new);
    }
    let text: String = lines[lines.len().saturating_sub(MOST)..].iter().map(|l| format!("{l}\n")).collect();
    // It only helps, so it does not matter if this fails. Another running app never sees half of it.
    let part = path.with_extension("part");
    let _ = path.parent().map(std::fs::create_dir_all);
    let _ = std::fs::write(&part, text).and_then(|()| std::fs::rename(&part, path));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_plain_domains_are_looked_up() {
        assert_eq!(host(" ts.example.com "), Some("ts.example.com"));
        for direct in ["ts.example.com:9001", "10.0.0.1", "10.0.0.1:9987", "::1", "[::1]:9987", "localhost", "nickname"] {
            assert_eq!(host(direct), None, "{direct}");
        }
    }

    #[tokio::test]
    async fn others_are_asked_only_if_the_first_has_no_answer() {
        async fn after<T>(ms: u64, said: Result<T, ()>) -> Result<T, ()> {
            tokio::time::sleep(Duration::from_millis(ms)).await;
            said
        }
        // Also when it says that there is nothing, which is an answer.
        assert_eq!(first(HEAD_START, after(10, Ok(None)), after(0, Ok(Some(2)))).await, Some(None));
        assert_eq!(first(HEAD_START, after(10, Err(())), after(10, Ok(2))).await, Some(2));
        // Too slow.
        assert_eq!(first(HEAD_START, after(1_200, Ok(1)), after(10, Ok(2))).await, Some(2));
        // Slow, but the others know nothing.
        assert_eq!(first(HEAD_START, after(1_200, Ok(1)), after(10, Err(()))).await, Some(1));
        assert_eq!(first(HEAD_START, after(10, Err(())), after(10, Err::<u8, _>(()))).await, None);
        // All at once.
        assert_eq!(first(Duration::ZERO, after(300, Ok(1)), after(10, Ok(2))).await, Some(2));
        assert_eq!(first(Duration::ZERO, after(10, Ok(1)), after(300, Ok(2))).await, Some(1));
    }

    #[tokio::test]
    async fn somebody_has_to_be_there() {
        let server = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let at = server.local_addr().unwrap();
        assert!(answers(at).await);
        drop(server);
        assert!(!answers(at).await);
    }

    #[test]
    fn where_servers_were_is_remembered() {
        let path = std::env::temp_dir().join(format!("duskhope-places-{}", std::process::id()));
        let at = |ip: &str| vec![ip.parse::<SocketAddr>().unwrap()];
        assert_eq!(known(&path, "a.example.com:9001"), None);
        remember(&path, "a.example.com:9001", &at("192.0.2.1:9001"));
        remember(&path, "B.example.com:9001", &[at("192.0.2.2:9001"), at("[2001:db8::1]:9001")].concat());
        remember(&path, "a.example.com:9001", &at("192.0.2.3:9001"));
        assert_eq!(known(&path, "A.example.com:9001"), Some(at("192.0.2.3:9001")));
        assert_eq!(known(&path, "b.example.com:9001").unwrap().len(), 2);
        remember(&path, "a.example.com:9001", &[]);
        assert_eq!(known(&path, "a.example.com:9001"), None);
        (0..MOST + 5).for_each(|i| remember(&path, &format!("{i}.example.com:1"), &at("192.0.2.1:1")));
        assert_eq!(std::fs::read_to_string(&path).unwrap().lines().count(), MOST);
        assert!(known(&path, "0.example.com:1").is_none() && known(&path, "204.example.com:1").is_some());
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn only_our_own_servers_have_a_built_in_address() {
        assert_eq!(ours("L14.voiceteam.ir", 9004), Some(vec!["78.108.123.145:9004".parse().unwrap()]));
        for (host, port) in [("voiceteam.ir", 9004), ("l14.voiceteam.ir", 7878), ("l14.voiceteam.ir", 9987), ("l14.voiceteam.ir.example.com", 9004)] {
            assert_eq!(ours(host, port), None, "{host}:{port}");
        }
    }
}
