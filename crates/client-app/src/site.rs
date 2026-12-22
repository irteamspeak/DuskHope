//! The VoiceTeam website, which runs the music bot and publishes a soundboard (`/api/app` there).
//! Calls block: use a thread.

use std::time::Duration;

use base64::{prelude::BASE64_STANDARD as BASE64, Engine};
use duskhope_client_core::prove_identity;
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use serde_json::{json, Value};

use crate::library::Published;

/// Overridable for testing against another copy of the site.
fn base() -> String {
    std::env::var("DUSKHOPE_SITE").unwrap_or_else(|_| "https://voiceteam.ir".into()).trim_end_matches('/').into()
}

#[derive(Debug)]
pub enum Error {
    /// Our token is no longer accepted.
    SignedOut,
    /// A code from the site.
    Code(String),
    Network,
}

#[derive(Clone)]
pub struct Site {
    agent: ureq::Agent,
    base: String,
}

#[derive(Deserialize, Clone)]
pub struct Link {
    pub code: String,
    pub secret: String,
    path: String,
}

#[derive(Deserialize, Clone)]
pub struct Server {
    pub id: String,
    pub name: String,
    pub addresses: Vec<String>,
    pub premium: bool,
    pub running: bool,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Track {
    pub id: String,
    pub title: String,
    pub artist: String,
    pub seconds: f64,
}

#[derive(Deserialize, Clone, Copy, Debug, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum Phase {
    Idle,
    Connecting,
    Playing,
    Paused,
    Failed,
}

#[derive(Deserialize, Clone, Debug)]
pub struct Queued {
    pub key: String,
    pub track: Track,
}

#[derive(Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Playback {
    pub id: String,
    pub channel_id: String,
    #[serde(default)]
    pub chat: bool,
    pub phase: Phase,
    pub track: Option<Track>,
    pub elapsed: f64,
    pub sequence: Option<u64>,
    #[serde(default)]
    pub queue: Vec<Queued>,
    pub error: Option<String>,
}

/// Every music answer: a state (none when the bot is off) and maybe a problem.
#[derive(Deserialize, Debug)]
pub struct Answer {
    pub state: Option<Playback>,
    pub error: Option<String>,
}

pub enum Poll {
    Waiting,
    Token(String),
    Expired,
}

fn agent(https: bool) -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(20)))
        .http_status_as_error(false)
        // The token must never follow a redirect to somewhere else.
        .max_redirects(0)
        .https_only(https)
        // The site refuses requests without it.
        .middleware(|mut req: ureq::http::Request<ureq::SendBody>, next: ureq::middleware::MiddlewareNext| {
            req.headers_mut().insert("x-duskhope-client", ureq::http::HeaderValue::from_static(env!("CARGO_PKG_VERSION")));
            next.handle(req)
        })
        .user_agent(format!("DuskHope ({})", std::env::consts::OS))
        .build()
        .into()
}

impl Site {
    pub fn new() -> Self {
        Self::at(base())
    }

    pub fn at(base: String) -> Self {
        Self { agent: agent(base.starts_with("https://")), base }
    }

    fn read(res: Result<ureq::http::Response<ureq::Body>, ureq::Error>) -> Result<(u16, Value), Error> {
        Self::read_up_to(res, 1 << 20)
    }

    fn read_up_to(res: Result<ureq::http::Response<ureq::Body>, ureq::Error>, limit: u64) -> Result<(u16, Value), Error> {
        let mut res = res.map_err(|e| {
            tracing::warn!("site: {e}");
            Error::Network
        })?;
        let status = res.status().as_u16();
        let json = res.headers().get("content-type").is_some_and(|v| v.as_bytes().starts_with(b"application/json"));
        if matches!(status, 404 | 503) && !json {
            return Err(Error::Code("missing".into())); // a site without this API
        }
        let body = res.body_mut().with_config().limit(limit).read_json().map_err(|_| Error::Network)?;
        Ok((status, body))
    }

    fn parse<T: DeserializeOwned>((status, body): (u16, Value)) -> Result<T, Error> {
        match status {
            401 => Err(Error::SignedOut),
            200 => serde_json::from_value(body).map_err(|e| {
                tracing::warn!("site: unexpected answer: {e}");
                Error::Network
            }),
            _ => Err(Error::Code(body["error"].as_str().unwrap_or_default().into())),
        }
    }

    pub fn link(&self) -> Result<Link, Error> {
        Self::parse(Self::read(self.agent.post(format!("{}/api/app/link", self.base)).send_json(json!({})))?)
    }

    /// The page to approve `link` on.
    pub fn page(&self, link: &Link) -> String {
        // Always on the site itself, whatever the answer said.
        format!("{}/{}", self.base, link.path.trim_start_matches('/'))
    }

    pub fn poll_link(&self, link: &Link) -> Result<Poll, Error> {
        let body = json!({ "code": link.code, "secret": link.secret });
        let (status, body) = Self::read(self.agent.post(format!("{}/api/app/token", self.base)).send_json(body))?;
        match (status, body["token"].as_str()) {
            (200, Some(t)) => Ok(Poll::Token(t.into())),
            (202, _) => Ok(Poll::Waiting),
            (410, _) => Ok(Poll::Expired),
            _ => Err(Error::Network),
        }
    }

    /// Access to the bot of the server at `address`, for a DJ: a token and the server's id. We
    /// prove which TeamSpeak user we are; the site looks up whether that one has the role.
    pub fn dj(&self, address: &str) -> Result<(String, String), Error> {
        #[derive(Deserialize)]
        struct Found {
            id: String,
        }
        #[derive(Deserialize)]
        struct Challenge {
            nonce: String,
            server: Found,
        }
        let ask = self.agent.post(format!("{}/api/app/dj", self.base)).send_json(json!({ "address": address.trim() }));
        let c: Challenge = Self::parse(Self::read(ask)?)?;
        // Built here from two plain ids, so the site can't have us sign a text of its own.
        let plain = |s: &str| s.len() <= 64 && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
        if !plain(&c.server.id) || !plain(&c.nonce) {
            return Err(Error::Network);
        }
        let proof = prove_identity(&format!("VoiceTeam music bot\nserver:{}\nnonce:{}", c.server.id, c.nonce));
        let body = json!({ "nonce": c.nonce, "key": BASE64.encode(proof.key), "signature": BASE64.encode(proof.signature) });
        let answer = self.agent.post(format!("{}/api/app/dj/token", self.base)).send_json(body);
        let (_, body) = match Self::read(answer)? {
            (200, b) => (200, b),
            other => return Self::parse(other),
        };
        Ok((body["token"].as_str().ok_or(Error::Network)?.to_string(), c.server.id))
    }

    pub fn sign_out(&self, token: &str) {
        let _ = self.agent.delete(format!("{}/api/app/token", self.base)).header("Authorization", format!("Bearer {token}")).call();
    }

    pub fn servers(&self, token: &str) -> Result<Vec<Server>, Error> {
        #[derive(Deserialize)]
        struct All {
            servers: Vec<Server>,
        }
        let res = self.agent.get(format!("{}/api/app/servers", self.base)).header("Authorization", format!("Bearer {token}")).call();
        Self::parse::<All>(Self::read(res)?).map(|a| a.servers)
    }

    pub fn music<T: DeserializeOwned>(&self, token: &str, body: Value) -> Result<T, Error> {
        let req = self.agent.post(format!("{}/api/app/music", self.base)).header("Authorization", format!("Bearer {token}"));
        Self::parse(Self::read(req.send_json(body))?)
    }

    /// The soundboard published on the site. No sign-in needed.
    pub fn sounds(&self) -> Result<Vec<Published>, Error> {
        #[derive(Deserialize)]
        struct All {
            sounds: Vec<Published>,
        }
        let res = self.agent.get(format!("{}/api/app/sounds", self.base)).call();
        Self::parse::<All>(Self::read_up_to(res, 4 << 20)?).map(|a| a.sounds)
    }

    /// The audio of one of them. `id` must already be checked: it goes into the address.
    pub fn sound_audio(&self, id: &str, mime: &str, limit: u64) -> Result<Vec<u8>, Error> {
        let network = |e: ureq::Error| {
            tracing::warn!("site: {e}");
            Error::Network
        };
        let mut res = self.agent.get(format!("{}/soundboard/audio/{id}", self.base)).call().map_err(network)?;
        match res.status().as_u16() {
            200 => {}
            404 => return Err(Error::Code("gone".into())),
            _ => return Err(Error::Code(String::new())),
        }
        if res.headers().get("content-type").is_none_or(|v| v.as_bytes() != mime.as_bytes()) {
            return Err(Error::Code("damaged".into()));
        }
        res.body_mut().with_config().limit(limit).read_to_vec().map_err(network)
    }
}

/// Whether one of the server's addresses is the one we typed to connect.
pub fn same_server(server: &Server, typed: &str) -> bool {
    let clean = |a: &str| a.trim().trim_end_matches('.').to_lowercase().trim_end_matches(":9987").to_string();
    server.addresses.iter().any(|a| clean(a) == clean(typed))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn says_which_app_it_is() {
        use std::io::{Read, Write};
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let site = Site::at(format!("http://{}", server.local_addr().unwrap()));
        let asked = std::thread::spawn(move || {
            let (mut s, _) = server.accept().unwrap();
            let mut buf = [0; 4096];
            let n = s.read(&mut buf).unwrap();
            s.write_all(b"HTTP/1.1 429 x\r\ncontent-type: application/json\r\ncontent-length: 16\r\n\r\n{\"error\":\"slow\"}").unwrap();
            String::from_utf8_lossy(&buf[..n]).to_lowercase()
        });
        assert!(matches!(site.servers("t"), Err(Error::Code(c)) if c == "slow"));
        assert!(asked.join().unwrap().contains(concat!("x-duskhope-client: ", env!("CARGO_PKG_VERSION"))));
    }

    #[test]
    fn finds_the_connected_server() {
        let s = Server { id: "1".into(), name: "x".into(), addresses: vec!["56s.voiceteam.ir".into(), "1.2.3.4:9001".into()], premium: true, running: true };
        assert!(same_server(&s, " 56S.voiceteam.ir "));
        assert!(same_server(&s, "1.2.3.4:9001"));
        assert!(!same_server(&s, "1.2.3.4"));
        assert!(!same_server(&s, "6s.voiceteam.ir"));
    }

    #[test]
    fn reads_the_players_state() {
        let a: Answer = serde_json::from_value(json!({ "state": { "id": "a", "channelId": "1", "phase": "playing", "elapsed": 3, "sequence": 1,
            "track": { "id": "t", "title": "x", "artist": "y", "seconds": 200.5 }, "queue": [] } })).unwrap();
        let s = a.state.unwrap();
        assert_eq!((s.phase, s.channel_id.as_str(), s.chat), (Phase::Playing, "1", false));
        // Just started: no track yet.
        let a: Answer = serde_json::from_value(json!({ "state": { "id": "a", "channelId": "1", "chat": true, "phase": "connecting", "elapsed": 0 }, "error": null })).unwrap();
        assert!(a.state.unwrap().track.is_none());
    }
}
