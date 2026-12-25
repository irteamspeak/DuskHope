//! Saved connections. Profiles (name, address, nickname) live in a small JSON file;
//! passwords go to the OS keychain (Keychain / Credential Manager / Secret Service /
//! Android keystore), never to disk in clear text. All keychain calls happen off the UI thread.

use std::{collections::BTreeMap, fs, path::PathBuf, sync::mpsc::Sender, thread};

use duskhope_client_core::{AudioSettings, ServerKind};
use eframe::egui;
use serde::{Deserialize, Serialize};

use crate::i18n::{trf, Lang};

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
    pub name: String,
    pub address: String,
    pub nickname: String,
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
        if self.name.trim().is_empty() { &self.address } else { &self.name }
    }
}

fn path() -> PathBuf {
    duskhope_client_core::config_dir().join("profiles.json")
}

pub fn load() -> Vec<Profile> {
    fs::read_to_string(path()).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}

pub fn save(profiles: &[Profile]) {
    let p = path();
    if let Some(d) = p.parent() {
        let _ = fs::create_dir_all(d);
    }
    if let Ok(t) = serde_json::to_string_pretty(profiles) {
        let _ = fs::write(p, t);
    }
}

/// How loud people are, by name: servers give out new ids every time. Those at 1 are left out.
pub type Volumes = BTreeMap<String, f32>;

/// Settings of the app itself, not of a connection.
#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
#[serde(default)]
pub struct Settings {
    /// The system's, unless the user chose one.
    pub language: Option<Lang>,
    pub notify_messages: bool,
    pub notify_joins: bool,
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
    /// Hear everyone in the channel from their own direction.
    pub directions: bool,
    /// Show who is talking above other windows.
    pub overlay: bool,
    /// By the server's address.
    pub volumes: BTreeMap<String, Volumes>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            language: None,
            notify_messages: true,
            notify_joins: true,
            tray: false,
            reconnect: false,
            last: None,
            autostart: false,
            audio: Default::default(),
            directions: false,
            overlay: false,
            volumes: Default::default(),
        }
    }
}

impl Settings {
    fn path() -> PathBuf {
        duskhope_client_core::config_dir().join("settings.json")
    }

    pub fn load() -> Self {
        let mut settings: Self = fs::read_to_string(Self::path()).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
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
        if let Ok(t) = serde_json::to_string_pretty(self) {
            let _ = fs::create_dir_all(duskhope_client_core::config_dir());
            let _ = fs::write(Self::path(), t);
        }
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
