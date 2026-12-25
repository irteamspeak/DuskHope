//! System-wide soundboard hotkeys: they work while a game is in front. The press is handled right
//! on the hotkey thread, not by the UI, which may be asleep.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};

use duskhope_client_core::{Clip, SoundId, SoundPlayer};
use eframe::egui;

use crate::i18n::tr;

/// What a hotkey plays.
#[derive(Clone)]
pub struct Bound {
    pub id: SoundId,
    pub clip: Clip,
    pub gain: f32,
}

#[derive(Default)]
pub struct Live {
    /// The current connection, if any.
    pub player: Option<SoundPlayer>,
    pub hear: bool,
    /// By system hotkey id.
    pub bound: HashMap<u32, Bound>,
}

impl Live {
    /// Same as clicking the tile: play, or stop when it is playing.
    pub fn press(&self, hotkey: u32) {
        let (Some(player), Some(b)) = (&self.player, self.bound.get(&hotkey)) else { return };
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
    pub live: Arc<Mutex<Live>>,
}

#[cfg(not(target_os = "android"))]
impl Hotkeys {
    /// Must be called on the main thread, once the event loop exists.
    pub fn new(ctx: egui::Context) -> Self {
        let live = Arc::new(Mutex::new(Live::default()));
        let target = live.clone();
        global_hotkey::GlobalHotKeyEvent::set_event_handler(Some(move |e: global_hotkey::GlobalHotKeyEvent| {
            if e.state() == global_hotkey::HotKeyState::Pressed {
                target.lock().unwrap().press(e.id());
                ctx.request_repaint();
            }
        }));
        let manager = global_hotkey::GlobalHotKeyManager::new()
            .inspect_err(|e| tracing::warn!("no global hotkeys: {e}"))
            .ok();
        Self { manager, registered: Vec::new(), live }
    }

    /// Replace all hotkeys. Returns the shortcuts that could not be used.
    pub fn set(&mut self, wanted: Vec<(String, Bound)>) -> Vec<String> {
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
        self.live.lock().unwrap().bound = bound;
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
    pub fn set(&mut self, wanted: Vec<(String, Bound)>) -> Vec<String> {
        wanted.into_iter().map(|(k, _)| k).collect()
    }
}
