//! System-wide hotkeys, for the soundboard and our microphone and speakers: they work while a game is in front. The press is handled right
//! on the hotkey thread, not by the UI, which may be asleep.

#[cfg(target_os = "linux")]
#[path = "hotkeys_wayland.rs"]
mod wayland;

use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};

use duskhope_client_core::{Clip, Controls, SoundId, SoundPlayer};
use eframe::egui;
use serde::{Deserialize, Serialize};

use crate::i18n::tr;

/// What a hotkey plays.
#[derive(Clone)]
pub struct Bound {
    pub id: SoundId,
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    pub name: String,
    pub clip: Clip,
    pub gain: f32,
}

/// What the voice keys do.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Voice {
    /// Talk while it is held.
    Talk,
    Mute,
    Deafen,
}

impl Voice {
    pub const ALL: [Self; 3] = [Self::Talk, Self::Mute, Self::Deafen];

    pub fn name(self) -> &'static str {
        match self {
            Self::Talk => tr("Hold to talk"),
            Self::Mute => tr("Microphone on and off"),
            Self::Deafen => tr("Speakers on and off"),
        }
    }
}

/// The voice keys that the user chose.
#[derive(Serialize, Deserialize, Clone, Default, PartialEq, Debug)]
#[serde(default)]
pub struct Keys {
    talk: Option<String>,
    mute: Option<String>,
    deafen: Option<String>,
}

impl Keys {
    pub fn of(&mut self, what: Voice) -> &mut Option<String> {
        match what {
            Voice::Talk => &mut self.talk,
            Voice::Mute => &mut self.mute,
            Voice::Deafen => &mut self.deafen,
        }
    }

    pub fn all(&self) -> Vec<(String, Action)> {
        let all = [(&self.talk, Voice::Talk), (&self.mute, Voice::Mute), (&self.deafen, Voice::Deafen)];
        all.into_iter().filter_map(|(k, v)| Some((k.clone()?, Action::Voice(v)))).collect()
    }
}

#[derive(Clone)]
pub enum Action {
    Sound(Bound),
    Voice(Voice),
}

/// Whether the system lets apps have such keys.
pub fn possible() -> bool {
    !cfg!(target_os = "android")
}

/// Whether the desktop has the last word on which keys they are.
pub fn asks() -> bool {
    #[cfg(target_os = "linux")]
    return duskhope_client_core::portal::wayland();
    #[cfg(not(target_os = "linux"))]
    false
}

#[derive(Default)]
pub struct Live {
    /// The current connection, if any.
    pub player: Option<SoundPlayer>,
    pub controls: Option<Controls>,
    pub hear: bool,
    /// By system hotkey id.
    pub bound: HashMap<u32, Action>,
    /// Why the desktop gives us no keys.
    pub problem: Option<&'static str>,
    #[cfg(all(test, target_os = "linux"))]
    heard: Vec<(Voice, bool)>,
}

impl Live {
    /// A hotkey went down or up.
    pub fn press(&mut self, hotkey: u32, down: bool) {
        #[cfg(all(test, target_os = "linux"))]
        if let Some(Action::Voice(v)) = self.bound.get(&hotkey) {
            self.heard.push((*v, down));
        }
        match (self.bound.get(&hotkey), down) {
            (Some(Action::Sound(b)), true) => self.sound(b),
            (Some(Action::Voice(v)), _) => {
                let Some(c) = &self.controls else { return };
                match v {
                    Voice::Talk => c.talk(down),
                    Voice::Mute if down => c.toggle_muted(),
                    Voice::Deafen if down => c.toggle_deafened(),
                    _ => {}
                }
            }
            _ => {}
        }
    }

    /// Same as clicking the tile: play, or stop when it is playing.
    fn sound(&self, b: &Bound) {
        let Some(player) = &self.player else { return };
        if player.progress(b.id).is_some() {
            player.stop(b.id);
        } else {
            player.play(b.id, &b.clip, b.gain, self.hear);
        }
    }
}

/// A shortcut from this frame's key presses, such as `Ctrl+Shift+K` or `F5`.
pub fn captured(ctx: &egui::Context) -> Option<Result<String, &'static str>> {
    ctx.input(|i| {
        i.events.iter().find_map(|e| {
            let egui::Event::Key { key, pressed: true, modifiers: m, .. } = e else { return None };
            let name = key.name();
            // The modifiers are keys too, and come first.
            if ["Control", "Ctrl", "Shift", "Alt", "Super", "Meta", "Cmd", "Command", "Option"].iter().any(|m| name.contains(m)) {
                return None;
            }
            let function = name.len() > 1 && name.starts_with('F') && name[1..].parse::<u8>().is_ok();
            if !function && !(name.len() == 1 && name.as_bytes()[0].is_ascii_alphanumeric()) {
                return (*key != egui::Key::Escape).then_some(Err(tr("Use a letter, a number or F1 to F24")));
            }
            // A bare letter would stop working everywhere else on the computer.
            if !function && !(m.ctrl || m.alt || m.mac_cmd) {
                return Some(Err(tr("Add Ctrl, Alt or Cmd, or use an F key")));
            }
            let mods = [(m.ctrl, "Ctrl+"), (m.alt, "Alt+"), (m.shift, "Shift+"), (m.mac_cmd, "Cmd+")];
            Some(Ok(mods.iter().filter(|(on, _)| *on).map(|(_, n)| *n).collect::<String>() + name))
        })
    })
}

#[cfg(not(target_os = "android"))]
pub struct Hotkeys {
    manager: Option<global_hotkey::GlobalHotKeyManager>,
    registered: Vec<global_hotkey::hotkey::HotKey>,
    #[cfg(target_os = "linux")]
    desktop: Option<wayland::Desktop>,
    pub live: Arc<Mutex<Live>>,
}

#[cfg(not(target_os = "android"))]
impl Hotkeys {
    /// Must be called on the main thread, once the event loop exists.
    pub fn new(ctx: egui::Context) -> Self {
        let live = Arc::new(Mutex::new(Live::default()));
        #[cfg(target_os = "linux")]
        if asks() {
            let desktop = Some(wayland::Desktop::new(live.clone(), ctx));
            return Self { manager: None, registered: Vec::new(), desktop, live };
        }
        let target = live.clone();
        global_hotkey::GlobalHotKeyEvent::set_event_handler(Some(move |e: global_hotkey::GlobalHotKeyEvent| {
            target.lock().unwrap().press(e.id(), e.state() == global_hotkey::HotKeyState::Pressed);
            crate::wake_app(&ctx);
        }));
        let manager = global_hotkey::GlobalHotKeyManager::new()
            .inspect_err(|e| tracing::warn!("no global hotkeys: {e}"))
            .ok();
        Self {
            manager,
            registered: Vec::new(),
            #[cfg(target_os = "linux")]
            desktop: None,
            live,
        }
    }

    /// Replace all hotkeys. Returns the shortcuts that could not be used.
    pub fn set(&mut self, wanted: Vec<(String, Action)>) -> Vec<String> {
        #[cfg(target_os = "linux")]
        if let Some(desktop) = &self.desktop {
            let bound = desktop.set(wanted);
            self.live.lock().unwrap().bound = bound;
            return Vec::new();
        }
        let Some(m) = &self.manager else { return wanted.into_iter().map(|(k, _)| k).collect() };
        for k in self.registered.drain(..) {
            let _ = m.unregister(k);
        }
        let mut failed = Vec::new();
        let mut bound = HashMap::new();
        for (keys, b) in wanted {
            match keys.parse::<global_hotkey::hotkey::HotKey>() {
                Ok(k) if m.register(k).is_ok() => {
                    bound.insert(k.id(), b);
                    self.registered.push(k);
                }
                _ => failed.push(keys),
            }
        }
        let mut live = self.live.lock().unwrap();
        live.bound = bound;
        // Nobody would hear that it is let go of.
        if let Some(c) = &live.controls {
            c.talk(false);
        }
        drop(live);
        failed
    }
}

#[cfg(target_os = "android")]
pub struct Hotkeys {
    pub live: Arc<Mutex<Live>>,
}

#[cfg(target_os = "android")]
impl Hotkeys {
    pub fn new(_ctx: egui::Context) -> Self {
        Self { live: Default::default() }
    }
    pub fn set(&mut self, wanted: Vec<(String, Action)>) -> Vec<String> {
        wanted.into_iter().map(|(k, _)| k).collect()
    }
}
