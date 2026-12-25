//! Tells when a newer version has been published. Asks GitHub once, when the app starts, and sends
//! nothing about the user.

use std::{
    sync::{Arc, OnceLock},
    thread,
    time::Duration,
};

use eframe::egui;

/// Leads to the page of the newest version, whose address names it.
pub const PAGE: &str = "https://github.com/irteamspeak/DuskHope/releases/latest";

/// The newer version, once one is known.
pub type Newer = Arc<OnceLock<String>>;

pub fn check(ctx: egui::Context) -> Newer {
    let newer = Newer::default();
    let found = newer.clone();
    thread::spawn(move || match latest() {
        Ok(v) if is_newer(&v, env!("CARGO_PKG_VERSION")) => {
            let _ = found.set(v);
            ctx.request_repaint();
        }
        Ok(_) => {}
        Err(e) => tracing::info!("no answer about new versions: {e}"),
    });
    newer
}

fn latest() -> anyhow::Result<String> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(20)))
        .http_status_as_error(false)
        .max_redirects(0)
        .max_redirects_will_error(false)
        .https_only(true)
        .user_agent("DuskHope")
        .build()
        .into();
    let answer = agent.head(PAGE).call()?;
    let to = answer.headers().get("location").and_then(|l| l.to_str().ok()).unwrap_or_default();
    let version = to.rsplit_once("/releases/tag/v").map(|(_, v)| v.to_string());
    version.ok_or_else(|| anyhow::anyhow!("status {}, to {to:?}", answer.status()))
}

fn is_newer(version: &str, than: &str) -> bool {
    let numbers = |v: &str| -> Option<Vec<u32>> { v.split('.').map(|n| n.parse().ok()).collect() };
    match (numbers(version), numbers(than)) {
        (Some(a), Some(b)) => a > b,
        _ => false, // a test version
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compares_versions() {
        assert!(is_newer("0.10.0", "0.9.3"));
        assert!(is_newer("1.0.0", "0.9.3"));
        assert!(!is_newer("0.2.0", "0.2.0"));
        assert!(!is_newer("0.1.9", "0.2.0"));
        assert!(!is_newer("0.3.0-rc1", "0.2.0"));
        assert!(!is_newer("", "0.2.0"));
    }

    #[test]
    #[ignore = "needs the internet"]
    fn asks_github() {
        println!("latest: {}", latest().unwrap());
    }
}
