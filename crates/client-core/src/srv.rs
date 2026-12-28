//! SRV records: a domain says with them on which host and port its server is. Hosting providers use
//! them to put each server on its own port, without people having to type it.

use std::{net::SocketAddr, time::Duration};

use hickory_resolver::{
    config::{ResolverConfig, ResolverOpts, CLOUDFLARE},
    net::runtime::TokioRuntimeProvider,
    proto::rr::RData,
    system_conf::read_system_conf,
    TokioResolver,
};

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
    let found = tokio::time::timeout(patience, look_up(service, host)).await.ok()??;
    tracing::info!("{service} record of {host}: {found:?}");
    Some(found)
}

async fn look_up(service: &str, host: &str) -> Option<Vec<SocketAddr>> {
    let (mut config, options) =
        read_system_conf().unwrap_or_else(|_| (ResolverConfig::udp_and_tcp(&CLOUDFLARE), ResolverOpts::default()));
    // Windows lists unreachable site-local (fec0::/10) DNS servers.
    config.name_servers.retain(|ns| !matches!(ns.ip, std::net::IpAddr::V6(ip) if ip.segments()[0] & 0xffc0 == 0xfec0));
    let mut builder = TokioResolver::builder_with_config(config, TokioRuntimeProvider::default());
    *builder.options_mut() = options;
    let resolver = builder.build().ok()?;
    let answer = resolver.srv_lookup(format!("{service}.{host}.")).await.ok()?;
    let best = answer
        .answers()
        .iter()
        .filter_map(|r| match &r.data {
            RData::SRV(srv) => Some(srv),
            _ => None,
        })
        // Lowest priority value first, then the heaviest.
        .min_by_key(|srv| (srv.priority, std::cmp::Reverse(srv.weight)))?;
    let found: Vec<_> = tokio::net::lookup_host((best.target.to_ascii().as_str(), best.port)).await.ok()?.take(4).collect();
    (!found.is_empty()).then_some(found)
}

#[cfg(test)]
mod tests {
    use super::host;

    #[test]
    fn only_plain_domains_are_looked_up() {
        assert_eq!(host(" ts.example.com "), Some("ts.example.com"));
        for direct in ["ts.example.com:9001", "10.0.0.1", "10.0.0.1:9987", "::1", "[::1]:9987", "localhost", "nickname"] {
            assert_eq!(host(direct), None, "{direct}");
        }
    }
}
