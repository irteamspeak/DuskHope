//! What the music bot gets from elsewhere: files, and from VoiceTeam what a search finds. The addresses of files come
//! from people, so they must not lead into the network that the server is in.

use std::{
    io::Read,
    net::{IpAddr, SocketAddr},
    path::Path,
    time::Duration,
};

use duskhope_protocol::{
    music::{Ask, Music, Source, Wanted, MAX_LINK_LEN},
    ChannelId,
};
use serde::{Deserialize, Serialize};
use ureq::{
    config::Config,
    http::{Response, Uri},
    unversioned::{
        resolver::{DefaultResolver, ResolvedSocketAddrs, Resolver},
        transport::{DefaultConnector, NextTimeout},
    },
    Agent, Body, Error, RequestBuilder,
};

use crate::decode::{tidy, Fetched, MAX_BYTES, TOO_LARGE};

const NOT_FOUND: &str = "the song could not be downloaded";
/// The most songs that a search shows.
const MAX_FOUND: usize = 50;

/// Whether an address is one of the open internet.
fn public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => {
            let [a, b, c, _] = ip.octets();
            !(ip.is_private() || ip.is_loopback() || ip.is_link_local() || ip.is_multicast() || ip.is_documentation() || a == 0 || a >= 240
                // Shared by providers, for tests of networks, and for protocols.
                || (a == 100 && (64..128).contains(&b)) || (a == 198 && (18..20).contains(&b)) || (a, b, c) == (192, 0, 0) || (a, b, c) == (192, 88, 99))
        }
        IpAddr::V6(ip) => {
            let s = ip.segments();
            // Only what is given out at all, and none of it that has an older address in it: that could be any.
            s[0] & 0xe000 == 0x2000 && s[0] != 0x2002 && !(s[0] == 0x2001 && (s[1] < 0x200 || s[1] == 0xdb8))
        }
    }
}

/// Finds only public addresses. It is asked again after every redirect, and what it finds is what is connected to.
#[derive(Debug)]
struct Outside(DefaultResolver);

impl Resolver for Outside {
    fn resolve(&self, uri: &Uri, config: &Config, timeout: NextTimeout) -> Result<ResolvedSocketAddrs, Error> {
        let found = self.0.resolve(uri, config, timeout)?;
        let mut open = self.empty();
        found.iter().filter(|a: &&SocketAddr| public(a.ip())).for_each(|a| open.push(*a));
        if open.is_empty() { Err(Error::HostNotFound) } else { Ok(open) }
    }
}

fn config(whole: Duration) -> ureq::config::ConfigBuilder<ureq::typestate::AgentScope> {
    // No proxy from the environment: it would look addresses up by itself.
    Agent::config_builder().proxy(None).user_agent("DuskHope").max_redirects(5).timeout_connect(Some(Duration::from_secs(10))).timeout_global(Some(whole))
}

/// Straight to the disk: it can be large.
fn save(from: impl Read, dir: &Path) -> Result<Fetched, String> {
    let fail = |e: std::io::Error| {
        tracing::info!("a song was not downloaded: {e}");
        NOT_FOUND.to_string()
    };
    let (song, mut to) = Fetched::create(dir).map_err(fail)?;
    let size = std::io::copy(&mut from.take(MAX_BYTES + 1), &mut to).map_err(fail)?;
    if size > MAX_BYTES { Err(TOO_LARGE.into()) } else { Ok(song) }
}

/// A file from the internet. Takes a while.
fn download(link: &str, dir: &Path) -> Result<Fetched, String> {
    let agent = Agent::with_parts(config(Duration::from_secs(120)).https_only(true).build(), DefaultConnector::default(), Outside(DefaultResolver::default()));
    let mut answer = agent.get(link).call().map_err(|e| {
        // Not the address: it can be a secret.
        tracing::info!("a song was not downloaded: {e}");
        NOT_FOUND
    })?;
    save(answer.body_mut().as_reader(), dir)
}

/// Whether somebody may give this to the bot.
pub fn good_link(link: &str) -> bool {
    link.len() <= MAX_LINK_LEN && link.parse::<Uri>().is_ok_and(|u| u.scheme_str() == Some("https") && u.authority().is_some_and(|a| !a.as_str().contains('@')))
}

const NO_ANSWER: &str = "the search did not answer, try again in a moment";

/// VoiceTeam's side of the music. `GET` says whether a server has music, `GET ?q=…` looks for songs, and the address of
/// a song there says where it is right now. Beside it is the panel, where the owner steers the bot.
pub struct Home {
    address: String,
    panel: String,
    /// Says which server we are.
    key: String,
    agent: Agent,
}

#[derive(Deserialize)]
struct Found {
    songs: Vec<FoundSong>,
}

#[derive(Debug, Deserialize)]
struct FoundSong {
    title: String,
    #[serde(default)]
    artist: String,
    seconds: Option<f64>,
    #[serde(default)]
    id: String,
    /// In place of an id: a file that somebody else has.
    link: Option<String>,
}

/// What the owner wants, who has the same bot in front of them on the website.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Order {
    /// Come into this channel.
    Join(ChannelId),
    Add(Choice),
    Ask(Ask),
    /// Whether everybody in its channel may write to it what they want.
    Listen(bool),
    /// Write this into its channel.
    Say(String),
    /// Play this short sound now, in place of the song.
    Clip(String),
}

#[derive(Debug, Deserialize)]
pub struct Choice {
    songs: Vec<FoundSong>,
    pub now: bool,
    pub by: String,
}

#[derive(Deserialize)]
struct Orders {
    orders: Vec<serde_json::Value>,
}

/// What the bot does, for the website.
#[derive(Debug, Clone, Serialize)]
pub struct Report {
    pub music: Option<Music>,
    pub listen: bool,
    pub said: Vec<Said>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Said {
    pub by: String,
    pub text: String,
}

#[derive(Deserialize)]
struct Place {
    url: String,
}

#[derive(Deserialize)]
struct Refusal {
    error: String,
}

pub enum No {
    /// This server has no music.
    Music,
    Answer(Error),
}

impl From<Error> for No {
    fn from(e: Error) -> Self {
        Self::Answer(e)
    }
}

impl std::fmt::Display for No {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            Self::Music => f.write_str("this server has no music"),
            Self::Answer(e) => e.fmt(f),
        }
    }
}

impl Home {
    pub fn new(key: String) -> Self {
        let mut address = "https://voiceteam.ir/api/app/duskhope/music".to_string();
        // For tests, and to work on both sides.
        if let (true, Ok(other)) = (cfg!(debug_assertions), std::env::var("DUSKHOPE_MUSIC_HOME")) {
            address = other;
        }
        // The key is for nobody else, so it follows no redirect.
        let panel = format!("{}panel", address.trim_end_matches("music"));
        Self { address, panel, key, agent: config(Duration::from_secs(20)).max_redirects(0).http_status_as_error(false).build().into() }
    }

    /// The first header is how the website knows our programs.
    fn signed<B>(&self, ask: RequestBuilder<B>) -> RequestBuilder<B> {
        ask.header("x-duskhope-client", env!("CARGO_PKG_VERSION")).header("authorization", format!("Bearer {}", self.key))
    }

    fn get<T: serde::de::DeserializeOwned>(&self, address: &str, text: Option<&str>) -> Result<T, No> {
        let ask = self.signed(self.agent.get(address));
        Self::read(if let Some(text) = text { ask.query("q", text) } else { ask }.call()?)
    }

    fn read<T: serde::de::DeserializeOwned>(mut answer: Response<Body>) -> Result<T, No> {
        let status = answer.status().as_u16();
        let body = answer.body_mut().with_config().limit(1 << 20);
        match status {
            200 => Ok(body.read_json()?),
            // Something on the way there can refuse us, too.
            403 if body.read_json::<Refusal>().is_ok_and(|r| r.error == "noMusic") => Err(No::Music),
            _ => Err(No::Answer(Error::StatusCode(status))),
        }
    }

    /// Whether this server has music. `None` if there is no telling right now.
    pub fn allows(&self) -> Option<bool> {
        match self.get::<serde::de::IgnoredAny>(&self.address, None) {
            Ok(_) => Some(true),
            Err(No::Music) => Some(false),
            Err(e) => {
                tracing::debug!("VoiceTeam did not say whether there is music: {e}");
                None
            }
        }
    }

    /// Whether this is the address of a song that a search found.
    pub fn has(&self, link: &str) -> bool {
        let id = link.strip_prefix(&self.address).and_then(|rest| rest.strip_prefix('/'));
        id.is_some_and(|id| !id.is_empty() && link.len() <= MAX_LINK_LEN && id.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b)) && !id.contains(".."))
    }

    pub fn find(&self, text: &str) -> Result<Vec<Wanted>, String> {
        self.get(&self.address, Some(text)).map(|found| self.wanted(found)).map_err(|e| {
            tracing::warn!("the search for songs failed: {e}");
            NO_ANSWER.into()
        })
    }

    /// What the owner wants. Waits for some time until there is something.
    pub fn orders(&self) -> Result<Vec<Order>, No> {
        let ask = self.signed(self.agent.get(&self.panel)).config().timeout_global(Some(Duration::from_secs(45))).build();
        let all: Orders = Self::read(ask.call()?)?;
        // One that is newer than we are does not keep us from the others.
        Ok(all.orders.into_iter().filter_map(|o| serde_json::from_value(o).ok()).collect())
    }

    pub fn report(&self, report: &Report) -> Result<(), No> {
        Self::read::<serde::de::IgnoredAny>(self.signed(self.agent.post(&self.panel)).send_json(report)?).map(drop)
    }

    /// The songs of an order.
    pub fn chosen(&self, choice: Choice) -> Vec<Wanted> {
        self.wanted(Found { songs: choice.songs })
    }

    /// A short sound from the website. Takes a while.
    pub fn clip(&self, id: &str, dir: &Path) -> Result<Fetched, String> {
        if id.is_empty() || !id.bytes().all(|b| b.is_ascii_alphanumeric()) {
            return Err(NOT_FOUND.into());
        }
        let mut answer = self.signed(self.agent.get(format!("{}/{id}", self.panel))).call().map_err(|e| e.to_string())?;
        if answer.status() != 200 {
            return Err(NOT_FOUND.into());
        }
        save(answer.body_mut().as_reader(), dir)
    }

    fn wanted(&self, found: Found) -> Vec<Wanted> {
        let song = |s: FoundSong| {
            let ours = s.link.is_none();
            let link = s.link.unwrap_or_else(|| format!("{}/{}", self.address, s.id));
            let title = tidy(&s.title);
            (if ours { self.has(&link) } else { good_link(&link) } && !title.is_empty()).then(|| Wanted { title, artist: tidy(&s.artist), secs: s.seconds.filter(|s| *s >= 1.0).map(|s| s as u32), source: Source::Link(link) })
        };
        found.songs.into_iter().filter_map(song).take(MAX_FOUND).collect()
    }

    /// The file behind an address. Takes a while.
    pub fn song(&self, link: &str, dir: &Path) -> Result<Fetched, String> {
        if !self.has(link) {
            return download(link, dir);
        }
        let place: Place = self.get(link, None).map_err(|e| {
            tracing::info!("a song was not found again: {e}");
            NOT_FOUND
        })?;
        download(&place.url, dir)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stays_out_of_our_own_network() {
        for ip in ["127.0.0.1", "10.0.0.1", "192.168.1.1", "172.16.0.1", "169.254.169.254", "100.64.0.1", "0.0.0.0", "224.0.0.1", "255.255.255.255", "::1", "::", "fe80::1", "fc00::1", "::ffff:10.0.0.1", "64:ff9b::a00:1", "2002:a00:1::", "2001:db8::1", "2001::1", "ff02::1"] {
            assert!(!public(ip.parse().unwrap()), "{ip}");
        }
        for ip in ["1.1.1.1", "8.8.8.8", "172.32.0.1", "100.128.0.1", "2606:4700::1111", "2a00:1450:4001::1", "2001:4860:4860::8888"] {
            assert!(public(ip.parse().unwrap()), "{ip}");
        }
        // Whatever way it is written.
        for link in ["https://127.0.0.1:1/a.mp3", "https://localhost:1/a.mp3", "https://[::1]:1/a.mp3", "http://example.com/a.mp3"] {
            assert_eq!(download(link, &std::env::temp_dir()).unwrap_err(), NOT_FOUND, "{link}");
        }
    }

    #[test]
    fn songs_are_only_on_the_disk_while_they_are_needed() {
        let dir = std::env::temp_dir().join(format!("duskhope-fetch-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let there = || std::fs::read_dir(&dir).unwrap().count();
        let song = save(&b"la la la"[..], &dir).unwrap();
        assert_eq!(there(), 1);
        drop(song);
        assert_eq!(there(), 0);
        assert!(save(std::io::repeat(1).take(MAX_BYTES), &dir).is_ok());
        assert_eq!(save(std::io::repeat(1), &dir).unwrap_err(), TOO_LARGE);
        assert_eq!(there(), 0);
        // The server ended while one played.
        std::mem::forget(save(&b"la"[..], &dir).unwrap());
        std::fs::write(dir.join("7.bin"), "shared").unwrap();
        Fetched::sweep(&dir);
        assert!(there() == 1 && dir.join("7.bin").exists());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn takes_only_plain_https_links() {
        assert!(good_link("https://example.com/a.mp3?x=1") && good_link("https://example.com:8443/a"));
        for bad in ["http://example.com/a.mp3", "file:///etc/passwd", "https://me:pw@example.com/a.mp3", "a.mp3", "", &format!("https://example.com/{}", "a".repeat(MAX_LINK_LEN))] {
            assert!(!good_link(bad), "{bad}");
        }
    }

    #[test]
    fn reads_what_was_found() {
        let home = Home::new("key".into());
        let at = |id: &str| format!("https://voiceteam.ir/api/app/duskhope/music/{id}");
        let text = r#"{"songs":[{"title":" A\nsong ","artist":"Someone","seconds":200.7,"id":"v1.a-_"},{"title":"B","id":"b","seconds":0},{"title":"C","id":"../users"},{"title":" ","id":"d"}],"more":1}"#;
        let found = home.wanted(serde_json::from_str(text).unwrap());
        assert_eq!(found[0].source, Source::Link(at("v1.a-_")));
        assert_eq!(found.iter().map(|s| (s.title.as_str(), s.artist.as_str(), s.secs)).collect::<Vec<_>>(), [("A song", "Someone", Some(200)), ("B", "", None)]);
        // An order can also have songs that are elsewhere.
        let order = r#"{"add":{"songs":[{"title":"A","id":"a"},{"title":"B","link":"https://example.com/b.mp3"},{"title":"C","link":"http://example.com/c.mp3"}],"now":false,"by":"Sara"}}"#;
        let Order::Add(choice) = serde_json::from_str(order).unwrap() else { panic!("songs") };
        assert_eq!(home.chosen(choice).into_iter().map(|s| s.source).collect::<Vec<_>>(), [Source::Link(at("a")), Source::Link("https://example.com/b.mp3".into())]);
        assert!(matches!(serde_json::from_str(r#"{"ask":{"Pause":true}}"#).unwrap(), Order::Ask(Ask::Pause(true))));
        assert!(matches!(serde_json::from_str(r#"{"ask":"Next"}"#).unwrap(), Order::Ask(Ask::Next)));
        // The key goes nowhere else.
        for other in ["https://voiceteam.ir/api/app/duskhope/panel", &at(""), &at("../users"), &at("a/b"), &at("a?b=c"), "https://voiceteam.ir/api/app/duskhope/musical", "https://voiceteam.ir.example.com/api/app/duskhope/music/a", "http://voiceteam.ir/api/app/duskhope/music/a"] {
            assert!(!home.has(other), "{other}");
        }
    }
}
