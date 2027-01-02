//! Finds out when a newer version has been published, and on a computer gets it and puts it in place
//! (`install.rs`). Asks voiceteam.ir, or GitHub if that has no answer, and sends nothing about the user.

use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    thread,
    time::Duration,
};

use eframe::egui;

#[cfg(not(target_os = "android"))]
use crate::install::{Package, Place};
use crate::i18n::trf;

/// Where new versions are, in the order to ask. VoiceTeam has copies under the same paths as GitHub: many people can't
/// reach GitHub, or only slowly. Neither has to be trusted, as we only install what was signed.
const SOURCES: [&str; 2] = ["https://voiceteam.ir/clients/duskhope/releases", "https://github.com/irteamspeak/DuskHope/releases"];

/// Where the user gets the newest version.
#[cfg(not(target_os = "android"))]
const PAGE: &str = "latest";
/// The file itself, which the browser downloads and Android then offers to install.
#[cfg(target_os = "android")]
const PAGE: &str = "latest/download/DuskHope-android-arm64.apk";

/// Some leave the app open for weeks.
const EVERY: Duration = Duration::from_secs(6 * 60 * 60);

#[derive(Clone, PartialEq, Debug, Default)]
#[cfg_attr(target_os = "android", allow(dead_code))]
pub enum State {
    /// We have the newest version, as far as we know.
    #[default]
    Newest,
    /// The user has to get it from the web page. Maybe because something went wrong.
    Page { version: String, problem: Option<String> },
    /// We could get it, but it would slow down the call.
    Waiting { version: String },
    Loading { version: String, percent: u8 },
    Ready { version: String },
    Installing { version: String },
    /// In place. The app has to start again.
    Installed,
}

#[derive(Default)]
pub struct Updates {
    ctx: egui::Context,
    state: Mutex<State>,
    /// The one of `SOURCES` that told us about the version.
    source: Mutex<Option<&'static str>>,
    in_call: AtomicBool,
    /// The app came from a store, which brings new versions itself, and does not allow others to.
    store: AtomicBool,
    /// The user wants it now, call or not.
    #[cfg(not(target_os = "android"))]
    asked: AtomicBool,
    /// What is ready, and where it goes.
    #[cfg(not(target_os = "android"))]
    package: Mutex<Option<(Package, Place)>>,
}

/// Start looking for new versions.
pub fn check(ctx: egui::Context) -> Arc<Updates> {
    let updates = Arc::new(Updates { ctx, ..Default::default() });
    #[cfg(target_os = "android")]
    if crate::android::from_play() {
        updates.store.store(true, Ordering::Relaxed);
        return updates;
    }
    let to = updates.clone();
    // Before anything moves the app.
    #[cfg(not(target_os = "android"))]
    let place = Place::of_app();
    let look = move || {
        #[cfg(not(target_os = "android"))]
        let place = place.filter(Place::prepare);
        loop {
            match first_of(&SOURCES, latest) {
                Ok((v, source)) if is_newer(&v, env!("CARGO_PKG_VERSION")) => {
                    *to.source.lock().unwrap() = Some(source);
                    #[cfg(not(target_os = "android"))]
                    if let Some(place) = &place {
                        if to.get(v, place) {
                            return;
                        }
                        thread::sleep(EVERY);
                        continue;
                    }
                    return to.set(State::Page { version: v, problem: None });
                }
                #[cfg(not(target_os = "android"))]
                Ok(_) => crate::install::forget(),
                #[cfg(target_os = "android")]
                Ok(_) => {}
                Err(e) => tracing::info!("no answer about new versions: {e}"),
            }
            thread::sleep(EVERY);
        }
    };
    if let Err(e) = thread::Builder::new().name("updates".into()).spawn(look) {
        tracing::warn!("can't look for new versions: {e}");
    }
    updates
}

impl Updates {
    pub fn state(&self) -> State {
        self.state.lock().unwrap().clone()
    }

    pub fn by_store(&self) -> bool {
        self.store.load(Ordering::Relaxed)
    }

    pub fn set(&self, state: State) {
        *self.state.lock().unwrap() = state;
        self.ctx.request_repaint();
    }

    /// While in a call, nothing is downloaded that nobody asked for.
    pub fn in_call(&self, yes: bool) {
        self.in_call.store(yes, Ordering::Relaxed);
    }

    /// What to tell the user, and whether there is something to click.
    pub fn offer(&self) -> Option<(String, bool)> {
        Some(match self.state() {
            State::Newest | State::Installed => return None,
            State::Page { version, .. } | State::Waiting { version } => (trf("Version {} is out. Download it", &[&version]), true),
            State::Loading { version, percent } => (trf("Downloading version {}: {}%", &[&version, &percent.to_string()]), false),
            State::Ready { version } => (trf("Restart to get version {}", &[&version]), true),
            State::Installing { version } => (trf("Installing version {}…", &[&version]), false),
        })
    }

    /// Whether it is put somewhere else than where the app was started from.
    pub fn moves(&self) -> bool {
        #[cfg(not(target_os = "android"))]
        return self.package.lock().unwrap().as_ref().is_some_and(|(_, place)| place.moves());
        #[cfg(target_os = "android")]
        false
    }

    /// The user clicked on the offer.
    pub fn accept(self: &Arc<Self>) {
        match self.state() {
            State::Page { .. } => {
                let source = self.source.lock().unwrap().unwrap_or(SOURCES[0]);
                self.ctx.open_url(egui::OpenUrl::new_tab(format!("{source}/{PAGE}")));
            }
            #[cfg(not(target_os = "android"))]
            State::Waiting { version } => {
                self.asked.store(true, Ordering::Relaxed);
                self.set(State::Loading { version, percent: 0 });
            }
            #[cfg(not(target_os = "android"))]
            State::Ready { version } => {
                let Some((package, place)) = self.package.lock().unwrap().take() else { return };
                self.set(State::Installing { version: version.clone() });
                let to = self.clone();
                thread::spawn(move || {
                    to.set(match package.read().and_then(|p| place.install(&p)) {
                        Ok(()) => {
                            crate::install::restart_from(place);
                            State::Installed
                        }
                        Err(e) => {
                            tracing::warn!("could not install version {version}: {e:#}");
                            State::Page { version, problem: Some(format!("{e:#}")) }
                        }
                    });
                });
            }
            _ => {}
        }
    }

    /// Download a version. True once it is ready, or there is no use in trying again.
    #[cfg(not(target_os = "android"))]
    fn get(&self, version: String, place: &Place) -> bool {
        let wait = || {
            while self.in_call.load(Ordering::Relaxed) && !self.asked.load(Ordering::Relaxed) {
                if !matches!(self.state(), State::Waiting { .. }) {
                    self.set(State::Waiting { version: version.clone() });
                }
                thread::sleep(Duration::from_millis(500));
            }
        };
        let progress = |percent| {
            let now = State::Loading { version: version.clone(), percent };
            if self.state() != now {
                self.set(now);
            }
        };
        // The next one goes on with what the one before it has sent.
        let get = |source: &str| Package::get(source, crate::install::KEY, &version, &crate::install::folder(), wait, progress);
        match first_of(&SOURCES, get).map(|(package, _)| package) {
            Ok(Some(package)) => {
                *self.package.lock().unwrap() = Some((package, place.clone()));
                self.set(State::Ready { version });
                true
            }
            // Not built for this system yet. It is added later.
            Ok(None) => {
                self.set(State::Newest);
                false
            }
            Err(e) => {
                tracing::warn!("could not get version {version}: {e:#}");
                self.asked.store(false, Ordering::Relaxed);
                self.set(State::Page { version, problem: Some(format!("{e:#}")) });
                false
            }
        }
    }
}

/// What the first of `sources` says that has an answer, and which one it is.
fn first_of<'a, T>(sources: &[&'a str], ask: impl Fn(&'a str) -> anyhow::Result<T>) -> anyhow::Result<(T, &'a str)> {
    let mut wrong = anyhow::anyhow!("nobody to ask");
    for &source in sources {
        match ask(source) {
            Ok(said) => return Ok((said, source)),
            Err(e) => {
                tracing::info!("nothing from {source}: {e:#}");
                wrong = e;
            }
        }
    }
    Err(wrong)
}

fn latest(releases: &str) -> anyhow::Result<String> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(20)))
        .http_status_as_error(false)
        .max_redirects(0)
        .max_redirects_will_error(false)
        .https_only(releases.starts_with("https://"))
        .user_agent("DuskHope")
        .build()
        .into();
    let answer = agent.head(format!("{releases}/latest")).call()?;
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

    /// Gives every request the same answer, and counts them.
    fn answers(answer: &'static str) -> (String, Arc<std::sync::atomic::AtomicUsize>) {
        use std::io::{BufRead, BufReader, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        let asked = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let count = asked.clone();
        thread::spawn(move || {
            for mut s in listener.incoming().flatten() {
                let _ = BufReader::new(&s).lines().map_while(Result::ok).take_while(|l| !l.is_empty()).count();
                count.fetch_add(1, Ordering::Relaxed);
                let _ = write!(s, "HTTP/1.1 {answer}\r\ncontent-length: 0\r\nconnection: close\r\n\r\n");
            }
        });
        (address, asked)
    }

    #[test]
    fn asks_the_next_one_only_without_an_answer() {
        let (ours, _) = answers("302 Found\r\nlocation: /clients/duskhope/releases/tag/v1.2.3");
        let (github, asked) = answers("302 Found\r\nlocation: https://github.com/irteamspeak/DuskHope/releases/tag/v1.3.0");
        assert_eq!(first_of(&[&ours, &github], latest).unwrap(), ("1.2.3".into(), &*ours));
        assert_eq!(asked.load(Ordering::Relaxed), 0);
        for broken in ["502 Bad Gateway", "404 Not Found", "200 OK", "302 Found\r\nlocation: https://example.com/blocked"] {
            let (broken, _) = answers(broken);
            assert_eq!(first_of(&[&broken, &github], latest).unwrap(), ("1.3.0".into(), &*github));
        }
        assert_eq!(first_of(&["http://127.0.0.1:1", &github], latest).unwrap().1, github);
        assert!(first_of(&["http://127.0.0.1:1"], latest).is_err());
    }

    #[test]
    #[ignore = "needs the internet"]
    fn asks_both() {
        for source in SOURCES {
            println!("{source}: {:?}", latest(source));
        }
    }
}
