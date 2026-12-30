//! Saved connections. Profiles (name, address, nickname) live in a small JSON file;
//! passwords go to the OS keychain (Keychain / Credential Manager / Secret Service /
//! Android keystore), never to disk in clear text. All keychain calls happen off the UI thread.

use std::{collections::BTreeMap, fs, path::PathBuf, sync::mpsc::Sender, thread};

use duskhope_client_core::{AudioSettings, Client, MicMode, ServerKind};
use eframe::egui;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{
    avatar::{Avatar, Given},
    i18n::{trf, Lang},
};

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Kind {
    #[default]
    Dusk,
    TeamSpeak,
}

impl From<ServerKind> for Kind {
    fn from(kind: ServerKind) -> Self {
        match kind {
            ServerKind::Dusk => Self::Dusk,
            ServerKind::TeamSpeak => Self::TeamSpeak,
        }
    }
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Debug)]
pub struct Profile {
    #[serde(default)]
    pub kind: Kind,
    /// What the user calls it. Mostly empty.
    pub name: String,
    /// What the server itself was called when we were last there.
    #[serde(default)]
    pub server: String,
    pub address: String,
    pub nickname: String,
    /// The address was changed and we have not been there yet, so `kind` may be wrong.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub moved: bool,
    /// The one we gave it, which only we see.
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "face")]
    pub face: Option<Avatar>,
    /// What it calls the picture that it has of itself, once that is here, see [`crate::server_faces`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub picture: Option<String>,
}

/// One that we don't know, like from a newer version, must not cost the whole list.
fn face<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<Avatar>, D::Error> {
    Ok(Option::<String>::deserialize(d)?.and_then(|code| code.parse().ok()))
}

impl Profile {
    pub fn id(&self) -> String {
        let base = format!("{}|{}", self.address.trim(), self.nickname.trim());
        match self.kind {
            Kind::Dusk => base,
            Kind::TeamSpeak => format!("ts:{base}"),
        }
    }
    pub fn title(&self) -> &str {
        [&self.name, &self.server].into_iter().find(|n| !n.trim().is_empty()).unwrap_or(&self.address)
    }
}

/// All of it or nothing: a full disk or a crash halfway must not cost what was saved before.
fn write(path: PathBuf, value: &(impl Serialize + ?Sized)) {
    let new = path.with_extension("json.new");
    let saved = serde_json::to_string_pretty(value).map_err(std::io::Error::from).and_then(|text| {
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir)?;
        }
        fs::write(&new, text)?;
        fs::rename(&new, &path)
    });
    if let Err(e) = saved {
        tracing::warn!("could not save {}: {e}", path.display());
    }
}

fn path() -> PathBuf {
    duskhope_client_core::config_dir().join("profiles.json")
}

pub fn load() -> Vec<Profile> {
    fs::read_to_string(path()).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}

pub fn save(profiles: &[Profile]) {
    write(path(), profiles);
}

/// How loud people are, by name: servers give out new ids every time. Those at 1 are left out.
pub type Volumes = BTreeMap<String, f32>;

/// Those we want to hear and read nothing of: who they are, see [`Blocked::key`], and what they were called.
pub type BlockList = BTreeMap<String, String>;

/// Whom we block on one server.
#[derive(Default)]
pub struct Blocked {
    teamspeak: bool,
    pub list: BlockList,
}

impl Blocked {
    pub fn on(kind: ServerKind) -> Self {
        Self { teamspeak: kind == ServerKind::TeamSpeak, list: BlockList::new() }
    }

    /// On TeamSpeak their identity. On DuskHope guests have nothing but a name.
    pub fn key(&self, uid: Option<&str>, name: &str) -> String {
        match uid {
            Some(uid) if self.teamspeak => uid.to_string(),
            _ => duskhope_client_core::text::same_name(name),
        }
    }

    pub fn has(&self, uid: Option<&str>, name: &str) -> bool {
        !self.list.is_empty() && self.list.contains_key(&self.key(uid, name))
    }
}

/// Settings of the app itself, not of a connection.
#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
#[serde(default)]
pub struct Settings {
    /// What we are called where a saved connection doesn't say otherwise. Asked for at the first start.
    pub name: String,
    /// Our drawn face, if we made one.
    pub avatar: Option<Avatar>,
    /// Where others see it, by the server's address and the name of our account.
    pub given: BTreeMap<String, Given>,
    /// The system's, unless the user chose one.
    pub language: Option<Lang>,
    /// Dark or light.
    pub look: crate::theme::Look,
    pub notify_messages: bool,
    pub notify_joins: bool,
    /// Those on TeamSpeak servers, on this device.
    pub save_chats: bool,
    /// Closing the window leaves the app in the system tray.
    pub tray: bool,
    /// When the app opens, go back to the server that we were on when it was closed.
    pub reconnect: bool,
    /// [`Profile::id`] of that server.
    pub last: Option<String>,
    /// Start with the computer. The system keeps this one.
    #[serde(skip)]
    pub autostart: bool,
    pub audio: AudioSettings,
    pub mic_mode: MicMode,
    /// Keys that work while another app is in front.
    pub keys: crate::hotkeys::Keys,
    /// Find out from the background noise how loud one has to be to be sent with [`MicMode::Vad`].
    pub mic_auto: bool,
    /// How loud that is otherwise.
    pub mic_marker: f32,
    /// Hear everyone in the channel from their own direction.
    pub directions: bool,
    /// Show who is talking above other windows.
    pub overlay: bool,
    /// Channels with nobody in them are left out of the list.
    pub hide_empty: bool,
    /// By the server's address.
    pub volumes: BTreeMap<String, Volumes>,
    /// The same way.
    pub blocked: BTreeMap<String, BlockList>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            name: String::new(),
            avatar: None,
            given: Default::default(),
            language: None,
            look: Default::default(),
            notify_messages: true,
            notify_joins: true,
            save_chats: true,
            tray: false,
            reconnect: false,
            last: None,
            autostart: false,
            audio: Default::default(),
            mic_mode: MicMode::Vad,
            keys: Default::default(),
            mic_auto: true,
            mic_marker: 0.015,
            directions: false,
            overlay: false,
            hide_empty: false,
            volumes: Default::default(),
            blocked: Default::default(),
        }
    }
}

impl Settings {
    fn path() -> PathBuf {
        duskhope_client_core::config_dir().join("settings.json")
    }

    pub fn load() -> Self {
        let mut settings = fs::read_to_string(Self::path()).map(|t| Self::read(&t)).unwrap_or_default();
        #[cfg(not(target_os = "android"))]
        {
            settings.autostart = crate::desktop::starts_with_system();
        }
        #[cfg(target_os = "android")]
        {
            settings.autostart = false;
        }
        settings
    }

    pub fn save(&self) {
        write(Self::path(), self);
    }

    /// One value that can't be understood, from another version or an edit by hand, does not cost the others.
    fn read(text: &str) -> Self {
        let Ok(Value::Object(saved)) = serde_json::from_str(text) else { return Self::default() };
        let Ok(Value::Object(mut good)) = serde_json::to_value(Self::default()) else { return Self::default() };
        let older = !saved.contains_key("mic_auto");
        for (name, value) in saved {
            let mut with = good.clone();
            with.insert(name.clone(), value);
            match serde_json::from_value::<Self>(Value::Object(with.clone())) {
                Ok(_) => good = with,
                Err(e) => tracing::warn!("ignoring the saved setting {name}: {e}"),
            }
        }
        let mut settings: Self = serde_json::from_value(Value::Object(good)).unwrap_or_default();
        if older {
            // Whoever moved the marker, before it could move by itself, wants it there.
            settings.mic_auto = settings.mic_marker == Self::default().mic_marker;
        }
        settings
    }

    /// Block somebody on a server, or no longer.
    pub fn block(&mut self, address: &str, key: String, name: String, on: bool) {
        let list = self.blocked.entry(address.to_string()).or_default();
        if on {
            list.insert(key, name);
        } else {
            list.remove(&key);
        }
        self.blocked.retain(|_, l| !l.is_empty());
    }

    /// Tell a new connection how we want to be heard.
    pub fn apply_all(&self, client: &Client) {
        client.set_audio(self.audio.clone());
        client.set_mode(self.mic_mode);
        client.set_vad_threshold(self.marker());
    }

    /// Where the marker was put by hand.
    fn marker(&self) -> Option<f32> {
        (!self.mic_auto).then_some(self.mic_marker)
    }

    /// Tell a connection what is different from `before`.
    pub fn apply(&self, client: &Client, before: &Self) {
        if self.audio != before.audio {
            client.set_audio(self.audio.clone());
        }
        client.set_mode(self.mic_mode);
        client.set_vad_threshold(self.marker());
    }
}

/// Where the keychain has the password of our account on a server, by [`Profile::id`].
pub fn account_key(id: &str) -> String {
    format!("account:{id}")
}

pub enum KeyMsg {
    Loaded(String, String),
    /// All that were asked for have come.
    Ready,
    Failed(String),
}

/// Saved passwords in the OS keychain. Every call returns at once; the work happens on its own thread.
pub struct Keychain {
    tx: Sender<KeyMsg>,
    ctx: egui::Context,
}

impl Keychain {
    pub fn new(tx: Sender<KeyMsg>, ctx: egui::Context) -> Self {
        Self { tx, ctx }
    }
}

/// The operating system's own storage.
#[cfg(not(target_os = "android"))]
mod system {
    use keyring::{Entry, Error};

    const SERVICE: &str = "DuskHope";

    pub fn load(id: &str) -> Result<Option<String>, String> {
        match Entry::new(SERVICE, id).and_then(|e| e.get_password()) {
            Ok(password) => Ok(Some(password)),
            Err(Error::NoEntry) => Ok(None),
            Err(e) => Err(e.to_string()),
        }
    }

    /// An empty password removes it.
    pub fn save(id: &str, password: &str) -> Result<(), String> {
        let saved = Entry::new(SERVICE, id).and_then(|e| {
            if !password.is_empty() {
                return e.set_password(password);
            }
            match e.delete_credential() {
                Err(Error::NoEntry) => Ok(()),
                r => r,
            }
        });
        saved.map_err(|e| e.to_string())
    }
}

#[cfg(target_os = "android")]
use crate::android::{load_password, save_password};
#[cfg(not(target_os = "android"))]
use system::{load as load_password, save as save_password};

impl Keychain {
    fn run(&self, job: impl FnOnce(&dyn Fn(KeyMsg)) + Send + 'static) {
        let (tx, ctx) = (self.tx.clone(), self.ctx.clone());
        thread::spawn(move || {
            job(&|m| {
                let _ = tx.send(m);
                ctx.request_repaint();
            })
        });
    }

    /// Fetch all saved passwords.
    pub fn load(&self, ids: Vec<String>) {
        self.run(move |send| {
            for id in ids {
                match load_password(&id) {
                    Ok(Some(pw)) => send(KeyMsg::Loaded(id, pw)),
                    Ok(None) => {}
                    Err(e) => {
                        send(KeyMsg::Failed(trf("Saved passwords are unavailable: {}", &[&e])));
                        break;
                    }
                }
            }
            send(KeyMsg::Ready);
        });
    }

    /// Store (or clear, when empty) a password.
    pub fn set(&self, id: String, password: String) {
        self.run(move |send| {
            if let Err(e) = save_password(&id, &password) {
                send(KeyMsg::Failed(trf("Password not saved: {}", &[&e])));
            }
        });
    }

    pub fn delete(&self, id: String) {
        self.run(move |_| {
            let _ = save_password(&id, "");
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_bad_setting_does_not_cost_the_others() {
        let s = Settings::read(r#"{"tray": true, "mic_mode": "Telepathy", "mic_marker": null, "audio": {"noise": false}, "from_the_future": 1, "language": "Persian"}"#);
        assert!(s.tray && !s.audio.noise && s.audio.echo && s.language == Some(Lang::Persian));
        assert_eq!((s.mic_mode, s.mic_marker), (MicMode::Vad, 0.015));
        assert_eq!(Settings::read("{ half a fi"), Settings::default());
        let mine = Settings { mic_mode: MicMode::Ptt, mic_marker: 0.05, ..Default::default() };
        assert_eq!(Settings::read(&serde_json::to_string(&mine).unwrap()), mine);
    }

    #[test]
    fn a_marker_that_was_moved_stays_there() {
        assert!(Settings::read("{}").mic_auto);
        let read = |s: &Settings, older: bool| {
            let mut saved = serde_json::to_value(s).unwrap();
            if older {
                saved.as_object_mut().unwrap().remove("mic_auto");
            }
            Settings::read(&saved.to_string())
        };
        assert!(read(&Settings::default(), true).mic_auto);
        let moved = Settings { mic_marker: 0.03, ..Default::default() };
        assert_eq!(read(&moved, true).marker(), Some(0.03));
        // They turned it on later.
        assert_eq!(read(&moved, false).marker(), None);
    }

    #[test]
    fn an_unknown_face_does_not_cost_the_list() {
        let read = |more: &str| serde_json::from_str::<Profile>(&format!(r#"{{"name": "", "address": "a", "nickname": "b"{more}}}"#)).unwrap();
        assert_eq!(read("").face, None);
        assert_eq!(read(r#", "face": "from the future""#).face, None);
        let mine = Profile { face: Some(Avatar::of("x")), picture: Some("ab".into()), ..read("") };
        assert_eq!(serde_json::from_str::<Profile>(&serde_json::to_string(&mine).unwrap()).unwrap(), mine);
    }

    #[test]
    fn blocks_who_they_are_on_one_server() {
        let mut s = Settings::default();
        let mut dusk = Blocked::on(ServerKind::Dusk);
        s.block("a", dusk.key(Some("whatever"), "Eve "), "Eve".into(), true);
        dusk.list = s.blocked["a"].clone();
        assert!(dusk.has(None, "eve") && !dusk.has(None, "ali") && !s.blocked.contains_key("b"));
        let mut ts = Blocked::on(ServerKind::TeamSpeak);
        s.block("b", ts.key(Some("id="), "Eve"), "Eve".into(), true);
        ts.list = s.blocked["b"].clone();
        assert!(ts.has(Some("id="), "Another name") && !ts.has(Some("other="), "Eve"));
        assert_eq!(Settings::read(&serde_json::to_string(&s).unwrap()), s);
        s.block("a", dusk.key(None, "EVE"), String::new(), false);
        assert!(!s.blocked.contains_key("a"));
    }

    #[test]
    fn saving_replaces_the_file_as_a_whole() {
        let dir = std::env::temp_dir().join(format!("duskhope-store-{}", std::process::id()));
        let file = dir.join("x.json");
        write(file.clone(), &[1, 2]);
        write(file.clone(), &[3]);
        assert_eq!(serde_json::from_str::<Vec<u8>>(&fs::read_to_string(&file).unwrap()).unwrap(), [3]);
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
        fs::remove_dir_all(dir).unwrap();
    }
}
