//! Saved connections. Profiles (name, address, nickname) live in a small JSON file;
//! passwords go to the OS keychain (Keychain / Credential Manager / Secret Service),
//! never to disk in clear text. All keychain calls happen off the UI thread.

use std::{fs, path::PathBuf, sync::mpsc::Sender};
#[cfg(not(target_os = "android"))]
use std::thread;

use duskhope_client_core::ServerKind;
use eframe::egui;
use serde::{Deserialize, Serialize};

#[cfg(not(target_os = "android"))]
const SERVICE: &str = "DuskHope";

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

/// Settings of the app itself, not of a connection.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Debug)]
#[serde(default)]
pub struct Settings {
    pub notify_messages: bool,
    pub notify_joins: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self { notify_messages: true, notify_joins: true }
    }
}

impl Settings {
    fn path() -> PathBuf {
        duskhope_client_core::config_dir().join("settings.json")
    }

    pub fn load() -> Self {
        fs::read_to_string(Self::path()).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
    }

    pub fn save(&self) {
        if let Ok(t) = serde_json::to_string_pretty(self) {
            let _ = fs::create_dir_all(duskhope_client_core::config_dir());
            let _ = fs::write(Self::path(), t);
        }
    }
}

pub enum KeyMsg {
    Loaded(String, String),
    Failed(String),
}

/// Saved passwords in the OS keychain. Every call returns at once; the work happens on its own thread.
pub struct Keychain {
    #[cfg_attr(target_os = "android", allow(dead_code))]
    tx: Sender<KeyMsg>,
    #[cfg_attr(target_os = "android", allow(dead_code))]
    ctx: egui::Context,
}

impl Keychain {
    pub fn new(tx: Sender<KeyMsg>, ctx: egui::Context) -> Self {
        Self { tx, ctx }
    }
}

#[cfg(not(target_os = "android"))]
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
                match keyring::Entry::new(SERVICE, &id).and_then(|e| e.get_password()) {
                    Ok(pw) => send(KeyMsg::Loaded(id, pw)),
                    Err(keyring::Error::NoEntry) => {}
                    Err(e) => return send(KeyMsg::Failed(format!("Saved passwords are unavailable: {e}"))),
                }
            }
        });
    }

    /// Store (or clear, when empty) a password.
    pub fn set(&self, id: String, password: String) {
        self.run(move |send| {
            let r = keyring::Entry::new(SERVICE, &id).and_then(|e| {
                if !password.is_empty() {
                    return e.set_password(&password);
                }
                match e.delete_credential() {
                    Err(keyring::Error::NoEntry) => Ok(()),
                    r => r,
                }
            });
            if let Err(e) = r {
                send(KeyMsg::Failed(format!("Password not saved: {e}")));
            }
        });
    }

    pub fn delete(&self, id: String) {
        self.run(move |_| {
            if let Ok(e) = keyring::Entry::new(SERVICE, &id) {
                let _ = e.delete_credential();
            }
        });
    }
}

// Android has no OS keychain backend wired up yet: saved connections keep name/address/nickname
// but the password is not stored and must be typed each time.
#[cfg(target_os = "android")]
impl Keychain {
    pub fn load(&self, _ids: Vec<String>) {}
    pub fn set(&self, _id: String, _password: String) {}
    pub fn delete(&self, _id: String) {}
}
