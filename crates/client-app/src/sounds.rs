//! The user's soundboard: a list of short audio files, copied into the config dir so moving or
//! deleting the originals does not break it. Decoding and copying happen off the UI thread.
//!
//! Laid out like Discord's (a searchable grid of emoji tiles, favorites first, private preview)
//! with what TeamSpeak's soundboard plugins add: hotkeys, trimming, volume per sound, and stop.
//! A second tab plays the sounds published on voiceteam.ir (`site_sounds`).

use std::{
    fs,
    path::{Path, PathBuf},
    sync::mpsc::{channel, Receiver, Sender},
    thread,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use duskhope_client_core::{Client, Clip, SoundId, SoundPlayer};
use eframe::egui::{self, Align2, CornerRadius, Pos2, Rect, RichText, Sense, Stroke, Ui, Vec2};
use egui_phosphor::regular as icon;
use serde::{Deserialize, Serialize};

use crate::{
    hotkeys::{captured, Action, Bound, Hotkeys, Keys},
    i18n::{problem, tr, trf},
    mirror,
    session_ui::{self, dock_header},
    site_sounds::SiteSounds,
    theme::{self, base},
};

#[derive(Serialize, Deserialize, Clone)]
#[serde(default)]
struct Entry {
    name: String,
    /// File name inside `dir()`.
    file: String,
    emoji: String,
    favorite: bool,
    /// 1.0 is the level all sounds are brought to when loaded.
    volume: f32,
    /// The part to play, in seconds. `end` is `None` for the end of the file.
    start: f32,
    end: Option<f32>,
    hotkey: Option<String>,
}

impl Default for Entry {
    fn default() -> Self {
        Self { name: String::new(), file: String::new(), emoji: "🔊".into(), favorite: false, volume: 1.0, start: 0.0, end: None, hotkey: None }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(default)]
struct Saved {
    volume: f32,
    hear: bool,
    sounds: Vec<Entry>,
}

impl Default for Saved {
    fn default() -> Self {
        Self { volume: 0.8, hear: true, sounds: Vec::new() }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Tab {
    Mine,
    VoiceTeam,
}

enum Audio {
    Loading,
    Ready(Clip),
    Failed(String),
}

struct Sound {
    id: SoundId,
    entry: Entry,
    audio: Audio,
}

impl Sound {
    /// What to play, once loaded.
    fn clip(&self) -> Option<Clip> {
        match &self.audio {
            Audio::Ready(c) => Some(c.trimmed(self.entry.start, self.entry.end.unwrap_or(f32::MAX))),
            _ => None,
        }
    }
}

enum Msg {
    Loaded(SoundId, Result<Clip, String>),
    Added(Entry, Clip),
    NotAdded(String),
    AddDone,
    LoadDone,
}

/// The sound being edited, in place of the grid.
struct Edit {
    id: SoundId,
    peaks: Vec<f32>,
    /// Waiting for a key press.
    capture: bool,
    problem: Option<String>,
}

pub struct Sounds {
    volume: f32,
    /// Also play sounds on our own speakers.
    hear: bool,
    list: Vec<Sound>,
    /// Whether they are in memory, or will be soon.
    loaded: bool,
    next_id: SoundId,
    adding: usize,
    errors: Vec<String>,
    search: String,
    edit: Option<Edit>,
    tab: Tab,
    site: SiteSounds,
    hotkeys: Hotkeys,
    /// The other hotkeys, which are not for sounds.
    voice: Keys,
    /// Those that can't be used.
    pub failed: Vec<String>,
    tx: Sender<Msg>,
    rx: Receiver<Msg>,
    ctx: egui::Context,
}

fn dir() -> PathBuf {
    duskhope_client_core::config_dir().join("sounds")
}

fn index() -> PathBuf {
    duskhope_client_core::config_dir().join("soundboard.json")
}

/// Downloaded files are named like `vine-boom_sound`.
fn title(file: &str) -> String {
    file.split(|c: char| c == '_' || c == '-' || c.is_whitespace()).filter(|w| !w.is_empty()).collect::<Vec<_>>().join(" ")
}

/// Check that a file is playable, then copy it into our folder.
fn import(path: &Path, n: usize) -> anyhow::Result<(Entry, Clip)> {
    let clip = Clip::load(path)?;
    let name = title(&path.file_stem().unwrap_or_default().to_string_lossy());
    let ext = path.extension().map(|s| s.to_string_lossy().to_lowercase()).unwrap_or_default();
    let stamp = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis());
    let file = format!("{stamp}-{n}.{ext}");
    fs::create_dir_all(dir())?;
    fs::copy(path, dir().join(&file))?;
    Ok((Entry { name, file, ..Default::default() }, clip))
}

impl Sounds {
    pub fn load(ctx: egui::Context) -> Self {
        let saved: Saved = fs::read_to_string(index()).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
        let (tx, rx) = channel();
        let list: Vec<Sound> = saved
            .sounds
            .into_iter()
            .enumerate()
            .map(|(i, entry)| Sound { id: i as SoundId, entry, audio: Audio::Loading })
            .collect();
        Self {
            volume: saved.volume.clamp(0.0, 1.0),
            hear: saved.hear,
            next_id: list.len() as SoundId,
            loaded: list.is_empty(),
            list,
            adding: 0,
            errors: Vec::new(),
            search: String::new(),
            edit: None,
            // Adding files needs a picker, so without one there are only the site's sounds.
            tab: Tab::Mine,
            site: SiteSounds::new(ctx.clone()),
            hotkeys: Hotkeys::new(ctx.clone()),
            voice: Keys::default(),
            failed: Vec::new(),
            tx,
            rx,
            ctx,
        }
    }

    fn save(&mut self) {
        let saved = Saved { volume: self.volume, hear: self.hear, sounds: self.list.iter().map(|s| s.entry.clone()).collect() };
        let res = serde_json::to_string_pretty(&saved).map_err(anyhow::Error::from).and_then(|t| {
            fs::create_dir_all(duskhope_client_core::config_dir())?;
            Ok(fs::write(index(), t)?)
        });
        if let Err(e) = res {
            self.errors.push(trf("soundboard not saved: {}", &[&e.to_string()]));
        }
    }

    /// Decoded they are large, so they only come into memory once there is somebody to hear them.
    fn read(&mut self) {
        if std::mem::replace(&mut self.loaded, true) {
            return;
        }
        let waiting = self.list.iter().filter(|s| matches!(s.audio, Audio::Loading));
        let jobs: Vec<(SoundId, PathBuf)> = waiting.map(|s| (s.id, dir().join(&s.entry.file))).collect();
        let (tx, ctx) = (self.tx.clone(), self.ctx.clone());
        thread::spawn(move || {
            for (id, path) in jobs {
                let _ = tx.send(Msg::Loaded(id, Clip::load(&path).map_err(|e| format!("{e:#}"))));
            }
            let _ = tx.send(Msg::LoadDone);
            ctx.request_repaint();
        });
    }

    /// Apply our settings to a fresh connection.
    pub fn attach(&mut self, client: &Client, voice: &Keys) {
        self.read();
        client.sounds().set_volume(self.volume);
        {
            let mut live = self.hotkeys.live.lock().unwrap();
            (live.player, live.controls) = (Some(client.sounds()), Some(client.controls()));
        }
        self.set_voice(voice);
    }

    /// Why the desktop gives us no keys.
    pub fn no_keys(&self) -> Option<&'static str> {
        self.hotkeys.live.lock().unwrap().problem
    }

    /// The voice keys were changed.
    pub fn set_voice(&mut self, voice: &Keys) {
        self.voice = voice.clone();
        self.rebind();
    }

    /// The connection is gone: do not keep it alive, and give the keys back to other apps.
    pub fn detach(&mut self) {
        self.hotkeys.set(Vec::new());
        let mut live = self.hotkeys.live.lock().unwrap();
        (live.player, live.controls) = (None, None);
        drop(live);
        self.site.detach();
    }

    /// Hand the current clips, volumes and shortcuts to the hotkeys.
    fn rebind(&mut self) {
        {
            let mut live = self.hotkeys.live.lock().unwrap();
            live.hear = self.hear;
            if live.player.is_none() {
                return;
            }
        }
        // The voice keys first: they matter more.
        let sounds = self
            .list
            .iter()
            .filter_map(|s| Some((s.entry.hotkey.clone()?, Action::Sound(Bound { id: s.id, name: s.entry.name.clone(), clip: s.clip()?, gain: s.entry.volume }))));
        let voice = self.voice.all();
        let voices: Vec<String> = voice.iter().map(|(k, _)| k.clone()).collect();
        let mut failed = self.hotkeys.set(voice.into_iter().chain(sounds).collect());
        self.failed = failed.extract_if(.., |k| voices.contains(k) && self.list.iter().all(|s| s.entry.hotkey.as_ref() != Some(k))).collect();
        let text = |k: &String| trf("{} is used by another app or not available here", &[k]);
        match &mut self.edit {
            Some(e) => {
                let mine = self.list.iter().find(|s| s.id == e.id).and_then(|s| s.entry.hotkey.as_ref());
                e.problem = failed.iter().find(|k| Some(*k) == mine).map(text);
            }
            None if !failed.is_empty() => self.errors = failed.iter().map(text).collect(),
            None => {}
        }
    }

    pub fn add(&mut self, paths: Vec<PathBuf>) {
        self.errors.clear();
        self.tab = Tab::Mine;
        self.adding += 1;
        let (tx, ctx) = (self.tx.clone(), self.ctx.clone());
        thread::spawn(move || {
            for (n, path) in paths.iter().enumerate() {
                let _ = tx.send(match import(path, n) {
                    Ok((entry, clip)) => Msg::Added(entry, clip),
                    Err(e) => {
                        let name = path.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
                        Msg::NotAdded(format!("{name}: {}", problem(&format!("{e:#}"))))
                    }
                });
                ctx.request_repaint();
            }
            let _ = tx.send(Msg::AddDone);
            ctx.request_repaint();
        });
    }

    /// Take in finished background work.
    pub fn poll(&mut self) {
        let msgs: Vec<Msg> = self.rx.try_iter().collect();
        // Hotkeys are system-wide state: touch them only when something they use changed.
        let changed = msgs.iter().any(|m| matches!(m, Msg::LoadDone));
        for m in msgs {
            match m {
                Msg::LoadDone => {}
                Msg::Loaded(id, res) => {
                    if let Some(s) = self.list.iter_mut().find(|s| s.id == id) {
                        s.audio = match res {
                            Ok(c) => Audio::Ready(c),
                            Err(e) => Audio::Failed(e),
                        };
                    }
                }
                Msg::Added(entry, clip) => {
                    self.list.push(Sound { id: self.next_id, entry, audio: Audio::Ready(clip) });
                    self.next_id += 1;
                    self.save();
                }
                Msg::NotAdded(e) => self.errors.push(e),
                Msg::AddDone => self.adding -= 1,
            }
        }
        if changed {
            self.rebind();
        }
        let player = self.hotkeys.live.lock().unwrap().player.clone();
        self.site.poll(player.as_ref(), self.hear);
    }

    /// Draw the panel. `Pick` asks for files to add, `Close` closes it.
    pub fn ui(&mut self, ui: &mut Ui, client: &Client) -> Option<Ask> {
        let player = client.sounds();
        let moving = self.list.iter().any(|s| player.progress(s.id).is_some() || player.preview_progress(s.id).is_some())
            || self.site.playing(&player);
        if moving {
            ui.ctx().request_repaint_after(Duration::from_millis(33)); // moving progress bars
        }
        if self.edit.is_some() {
            return self.editor(ui, &player);
        }
        let dropped: Vec<PathBuf> = ui.input(|i| i.raw.dropped_files.iter().map(|f| f.path().to_path_buf()).filter(|p| p.is_file()).collect());
        if !dropped.is_empty() {
            self.add(dropped);
        }
        let (panel, low) = (ui.max_rect(), session_ui::low(ui));
        let mut ask = None;
        let tabs = [(Tab::Mine, tr("My sounds")), (Tab::VoiceTeam, "VoiceTeam")];
        // Where there is little room, the two lists take the place of the title.
        dock_header(ui, if low { "" } else { tr("Soundboard") }, |ui| {
            if theme::icon_button(ui, icon::X, tr("Close"), base().muted).clicked() {
                ask = Some(Ask::Close);
            }
            if theme::icon_button(ui, icon::PLUS, tr("Add sounds: MP3, WAV, OGG, FLAC, M4A or AAC, up to 2 minutes"), base().subtle).clicked() {
                ask = Some(Ask::Pick);
            }
            if self.adding > 0 {
                ui.spinner();
            }
            if low {
                ui.add_space(4.0);
                theme::segmented(ui, &mut self.tab, &tabs);
            }
        });
        let foot = egui::Frame::new().inner_margin(egui::Margin::symmetric(14, if low { 6 } else { 10 }));
        egui::Panel::bottom("sound-foot").resizable(false).show_separator_line(false).frame(foot).show(ui, |ui| self.footer(ui, &player, low));
        egui::Frame::new().inner_margin(egui::Margin::symmetric(14, 0)).show(ui, |ui| {
            if !low {
                ui.add_space(6.0);
                theme::segmented(ui, &mut self.tab, &tabs);
                ui.add_space(6.0);
            }
            if self.tab == Tab::VoiceTeam {
                self.site.ui(ui, &player, self.hear, low);
                return;
            }
            for e in &self.errors {
                theme::notice(ui, icon::WARNING, e, base().danger);
            }
            if self.list.is_empty() {
                let hint = if cfg!(target_os = "android") { tr("Add audio files, up to 2 minutes each") } else { tr("Drop audio files here, or") };
                theme::empty_state(ui, icon::CONFETTI, tr("No sounds yet"), hint);
                let below = ui.available_rect_before_wrap().center() + egui::vec2(0.0, 72.0);
                let size = egui::vec2(130.0, 34.0);
                let place = egui::UiBuilder::new().max_rect(Rect::from_center_size(below, size));
                if ui.scope_builder(place, |ui| theme::primary_button(ui, tr("Choose files"), size, true)).inner.clicked() {
                    ask = Some(Ask::Pick);
                }
                return;
            }
            theme::icon_field(ui, icon::MAGNIFYING_GLASS, &mut self.search, tr("Find a sound"), false);
            if !low {
                ui.add_space(4.0);
            }
            self.grid(ui, &player, low);
        });
        if ui.input(|i| !i.raw.hovered_files.is_empty()) {
            let p = ui.painter();
            p.rect_filled(panel, CornerRadius::ZERO, base().bg.gamma_multiply(0.9));
            p.text(panel.center(), Align2::CENTER_CENTER, tr("Drop to add to your soundboard"), theme::semibold(14.0), base().text);
        }
        ask
    }

    /// `low`: all of it in one row, so that there is room for the sounds.
    fn footer(&mut self, ui: &mut Ui, player: &SoundPlayer, low: bool) {
        let playing = self.list.iter().any(|s| player.progress(s.id).is_some()) || self.site.playing(player);
        let mut changed = false;
        ui.horizontal(|ui| {
            ui.label(RichText::new(icon::SPEAKER_HIGH).font(theme::icons(17.0)).color(base().subtle));
            ui.spacing_mut().slider_width = ui.available_width() - if low { 52.0 + 80.0 } else { 52.0 };
            let mut percent = self.volume * 100.0;
            let r = theme::slider(ui, &mut percent, 0.0..=100.0, 0.0).on_hover_text(tr("How loud everyone hears your sounds"));
            ui.label(RichText::new(format!("{percent:.0}%")).size(12.5).color(base().muted));
            if r.changed() {
                self.volume = percent / 100.0;
                player.set_volume(self.volume);
            }
            // Write the file once per drag, not on every pixel.
            changed |= r.drag_stopped() || (r.changed() && !r.dragged());
            if !low {
                return;
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let (symbol, color) = if self.hear { (icon::EAR, base().text) } else { (icon::EAR_SLASH, base().muted) };
                let r = theme::icon_button(ui, symbol, tr("I hear them too"), color);
                r.widget_info(|| egui::WidgetInfo::selected(egui::Role::CheckBox, true, self.hear, tr("I hear them too")));
                if r.clicked() {
                    self.hear = !self.hear;
                    changed = true;
                    self.rebind();
                }
                if playing && theme::icon_button(ui, icon::STOP, tr("Stop all"), base().text).clicked() {
                    player.stop_all();
                }
            });
        });
        if !low {
            ui.horizontal(|ui| {
                ui.set_min_height(30.0);
                let tip = tr("Off: only the others in the channel hear them");
                if theme::checkbox(ui, &mut self.hear, RichText::new(tr("I hear them too")).size(13.0).color(base().subtle)).on_hover_text(tip).changed() {
                    changed = true;
                    self.rebind();
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if playing && ui.button(theme::with_icon(icon::STOP, tr("Stop all"), 13.5, base().text)).clicked() {
                        player.stop_all();
                    }
                });
            });
        }
        if changed {
            self.save();
        }
    }

    /// `low`: without headings. The favorites are still the first.
    fn grid(&mut self, ui: &mut Ui, player: &SoundPlayer, low: bool) {
        let find = self.search.trim().to_lowercase();
        let hits: Vec<usize> = (0..self.list.len()).filter(|&i| self.list[i].entry.name.to_lowercase().contains(&find)).collect();
        if hits.is_empty() {
            ui.add_space(12.0);
            ui.label(RichText::new(tr("Nothing found")).color(base().muted));
            return;
        }
        let (mut fav, mut rest): (Vec<usize>, Vec<usize>) = hits.into_iter().partition(|&i| self.list[i].entry.favorite);
        if low {
            fav.append(&mut rest);
            std::mem::swap(&mut fav, &mut rest);
        }
        let mut act = None;
        egui::ScrollArea::vertical().auto_shrink([false, false]).min_scrolled_height(0.0).show(ui, |ui| {
            let title = if fav.is_empty() { tr("Sounds") } else { tr("Other sounds") };
            for (title, group) in [(tr("Favorites"), fav), (title, rest)] {
                if group.is_empty() {
                    continue;
                }
                if !low {
                    theme::section(ui, title);
                }
                let w = (ui.available_width() - 8.0) / 2.0;
                for pair in group.chunks(2) {
                    ui.horizontal(|ui| {
                        for &i in pair {
                            if let Some(a) = tile(ui, &self.list[i], player, w, self.hear) {
                                act = Some((i, a));
                            }
                        }
                    });
                }
            }
            ui.add_space(8.0);
        });
        match act {
            Some((i, Act::Favorite)) => {
                self.list[i].entry.favorite ^= true;
                self.save();
            }
            Some((i, Act::Edit)) => self.start_edit(i),
            Some((i, Act::Remove)) => self.remove(i, player),
            None => {}
        }
    }

    fn start_edit(&mut self, i: usize) {
        let s = &self.list[i];
        let peaks = if let Audio::Ready(c) = &s.audio { c.peaks(100) } else { Vec::new() };
        self.edit = Some(Edit { id: s.id, peaks, capture: false, problem: None });
    }

    fn remove(&mut self, i: usize, player: &SoundPlayer) {
        let s = self.list.remove(i);
        player.stop(s.id);
        player.stop_preview(s.id);
        let _ = fs::remove_file(dir().join(&s.entry.file)); // our copy, never the original
        self.save();
        if s.entry.hotkey.is_some() {
            self.rebind();
        }
    }

    fn editor(&mut self, ui: &mut Ui, player: &SoundPlayer) -> Option<Ask> {
        let edit = self.edit.as_mut()?;
        let Some(i) = self.list.iter().position(|s| s.id == edit.id) else {
            self.edit = None;
            return None;
        };
        let (mut done, mut remove, mut rebind) = (false, false, false);
        dock_header(ui, tr("Edit sound"), |ui| {
            done = theme::icon_button(ui, icon::X, tr("Back to the soundboard"), base().muted).clicked();
        });
        let foot = egui::Frame::new().inner_margin(egui::Margin::symmetric(14, 10));
        egui::Panel::bottom("sound-done").resizable(false).show_separator_line(false).frame(foot).show(ui, |ui| {
            ui.horizontal(|ui| {
                done |= theme::primary_button(ui, tr("Done"), egui::vec2(140.0, 40.0), true).clicked();
                let delete = egui::Button::new(theme::with_icon(icon::TRASH, tr("Delete"), 13.5, base().danger));
                remove = ui.add_sized([ui.available_width(), 40.0], delete).clicked();
            });
        });
        let no_keys = self.hotkeys.live.lock().unwrap().problem;
        let sound = &mut self.list[i];
        egui::Frame::new().inner_margin(egui::Margin::symmetric(14, 0)).show(ui, |ui| {
            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                theme::section(ui, tr("Name"));
                theme::icon_field(ui, icon::PENCIL_SIMPLE, &mut sound.entry.name, tr("Name"), false);

                theme::section(ui, tr("Emoji"));
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = egui::vec2(2.0, 2.0);
                    for e in EMOJI {
                        let (r, resp) = ui.allocate_exact_size(Vec2::splat(32.0), Sense::click());
                        let on = sound.entry.emoji == e;
                        if on || resp.hovered() {
                            ui.painter().rect_filled(r, CornerRadius::same(theme::ROUND), if on { base().text } else { base().hover });
                        }
                        // Not all of them have colors of their own.
                        ui.painter().text(r.center(), Align2::CENTER_CENTER, e, theme::regular(18.0), if on { base().bg } else { base().text });
                        if resp.clicked() {
                            sound.entry.emoji = e.into();
                        }
                    }
                });

                theme::section(ui, tr("Volume"));
                ui.horizontal(|ui| {
                    ui.spacing_mut().slider_width = ui.available_width() - 60.0;
                    let mut percent = sound.entry.volume * 100.0;
                    if theme::slider(ui, &mut percent, 0.0..=200.0, 0.0).changed() {
                        sound.entry.volume = percent / 100.0;
                    }
                    ui.label(RichText::new(format!("{percent:.0}%")).size(13.0).color(base().subtle));
                });

                if let Audio::Ready(clip) = &sound.audio {
                    let total = clip.seconds();
                    let end = sound.entry.end.unwrap_or(total).min(total);
                    theme::section(ui, &trf("Part to play: {} s of {} s", &[&format!("{:.1}", end - sound.entry.start), &format!("{total:.1}")]));
                    // Time goes to the right in every language.
                    let at = player.preview_progress(sound.id);
                    mirror::island(ui, true, |ui| trim(ui, &edit.peaks, total, &mut sound.entry, at), |r| *r);
                    ui.horizontal(|ui| {
                        let on = player.preview_progress(sound.id).is_some();
                        let (i, text) = if on { (icon::STOP, tr("Stop")) } else { (icon::PLAY, tr("Preview")) };
                        if ui.button(theme::with_icon(i, text, 13.5, base().text)).on_hover_text(tr("Only you hear this")).clicked() {
                            match sound.clip() {
                                Some(c) if !on => player.preview(sound.id, &c, sound.entry.volume),
                                _ => player.stop_preview(sound.id),
                            }
                        }
                        if (sound.entry.start > 0.0 || sound.entry.end.is_some()) && ui.button(tr("Play all of it")).clicked() {
                            (sound.entry.start, sound.entry.end) = (0.0, None);
                        }
                    });
                }

                theme::section(ui, tr("Hotkey, also works in games"));
                ui.horizontal(|ui| {
                    let text = match (&sound.entry.hotkey, edit.capture) {
                        (_, true) => tr("Press the keys…"),
                        (Some(k), _) => k.as_str(),
                        _ => tr("Set a hotkey"),
                    };
                    let b = ui.button(theme::with_icon(icon::KEYBOARD, text, 13.5, if edit.capture { base().accent } else { base().text }));
                    if b.clicked() {
                        edit.capture = !edit.capture;
                        edit.problem = None;
                    }
                    if sound.entry.hotkey.is_some() && theme::icon_button(ui, icon::X, tr("Remove the hotkey"), base().muted).clicked() {
                        sound.entry.hotkey = None;
                        rebind = true;
                    }
                });
                if edit.capture {
                    match captured(ui.ctx()) {
                        Some(Ok(k)) => {
                            sound.entry.hotkey = Some(k);
                            edit.capture = false;
                            rebind = true;
                        }
                        Some(Err(e)) => edit.problem = Some(e.into()),
                        None => edit.capture = !ui.input(|i| i.key_pressed(egui::Key::Escape)),
                    }
                }
                if let Some(p) = edit.problem.as_deref().or(no_keys) {
                    theme::notice(ui, icon::WARNING, p, base().danger);
                }

                ui.add_space(10.0);
            });
        });
        if rebind {
            self.rebind();
            self.save();
        }
        if done || remove {
            player.stop_preview(self.list[i].id);
            self.edit = None;
            if remove {
                self.remove(i, player);
            } else {
                if self.list[i].entry.name.trim().is_empty() {
                    self.list[i].entry.name = tr("Sound").into();
                }
                self.save();
                self.rebind(); // the clip or volume may have changed
            }
        }
        None
    }
}

/// What the panel wants from the screen around it.
pub enum Ask {
    Pick,
    Close,
}

enum Act {
    Favorite,
    Edit,
    Remove,
}

const EMOJI: [&str; 32] = [
    "🔊", "🎉", "😂", "🤣", "😎", "😱", "😭", "😡", "🤡", "💀", "👻", "🤖", "👏", "👍", "👎", "🙏", "🔥", "💥", "💯", "❤", "🎵", "🥁",
    "📯", "🎺", "🔔", "🚨", "🦆", "🐸", "🐐", "🦗", "🏆", "💩",
];

fn length(secs: f32) -> String {
    if secs < 10.0 { trf("{} s", &[&format!("{secs:.1}")]) } else { format!("{}:{:02}", secs as u32 / 60, secs as u32 % 60) }
}

/// The waveform with a handle at each end of the part that plays.
fn trim(ui: &mut Ui, peaks: &[f32], total: f32, e: &mut Entry, at: Option<f32>) -> Rect {
    let (r, resp) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 64.0), Sense::click_and_drag());
    let p = ui.painter();
    p.rect_filled(r, CornerRadius::same(theme::ROUND), base().bg);
    let inner = r.shrink2(egui::vec2(6.0, 6.0));
    let x_of = |t: f32| inner.left() + inner.width() * (t / total).clamp(0.0, 1.0);
    let end = e.end.unwrap_or(total).min(total);
    let step = inner.width() / peaks.len().max(1) as f32;
    for (i, v) in peaks.iter().enumerate() {
        let x = inner.left() + step * (i as f32 + 0.5);
        let on = x >= x_of(e.start) && x <= x_of(end);
        let h = (inner.height() * v).max(2.0);
        let bar = Rect::from_center_size(Pos2::new(x, inner.center().y), egui::vec2((step * 0.6).max(1.0), h));
        p.rect_filled(bar, CornerRadius::same(1), if on { theme::lit() } else { base().hover });
    }
    if let Some(f) = at {
        let x = x_of(e.start + (end - e.start) * f);
        p.vline(x, inner.y_range(), Stroke::new(1.5, base().text));
    }
    for t in [e.start, end] {
        let handle = Rect::from_center_size(Pos2::new(x_of(t), r.center().y), egui::vec2(5.0, r.height()));
        p.rect_filled(handle, CornerRadius::same(2), if resp.hovered() || resp.dragged() { base().text } else { base().subtle });
    }
    // The handle nearest to where the drag began follows the pointer.
    let grabbed = ui.scope_id().with("trim-end");
    if let Some(pos) = resp.interact_pointer_pos() {
        let t = ((pos.x - inner.left()) / inner.width()).clamp(0.0, 1.0) * total;
        // Decide on the press: a drag is only recognized a few frames later.
        if ui.input(|i| i.pointer.any_pressed()) {
            ui.data_mut(|d| d.insert_temp(grabbed, (pos.x - x_of(end)).abs() < (pos.x - x_of(e.start)).abs()));
        }
        let min = 0.1f32.min(total);
        if ui.data(|d| d.get_temp(grabbed)).unwrap_or(false) {
            let t = t.max(e.start + min);
            e.end = (t < total - 0.02).then_some(t);
        } else {
            e.start = t.min(end - min).max(0.0);
        }
    }
    resp.on_hover_cursor(egui::CursorIcon::ResizeHorizontal);
    r
}

/// One sound: click to play it to everyone, click again to stop. Hovering shows the rest.
fn tile(ui: &mut Ui, s: &Sound, player: &SoundPlayer, width: f32, hear: bool) -> Option<Act> {
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(width, 62.0), Sense::click());
    if !ui.is_rect_visible(rect) {
        return None;
    }
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &s.entry.name));
    let mut act = None;
    let round = CornerRadius::same(theme::ROUND);
    let hover = ui.rect_contains_pointer(rect);
    ui.painter().rect_filled(rect, round, if hover { base().hover } else { base().card });
    let progress = player.progress(s.id);
    if let Some(p) = progress {
        ui.painter().rect_filled(rect, round, base().marked.gamma_multiply(0.5));
        let done = rect.with_max_x(rect.left() + rect.width() * p);
        ui.painter().with_clip_rect(done.intersect(ui.clip_rect())).rect_filled(rect, round, base().marked);
    }
    let color = match s.audio {
        Audio::Loading => base().muted,
        Audio::Ready(_) => base().text,
        Audio::Failed(_) => base().danger,
    };
    ui.painter().text(Pos2::new(rect.left() + 20.0, rect.top() + 18.0), Align2::CENTER_CENTER, &s.entry.emoji, theme::regular(18.0), base().text);
    let x = rect.left() + 38.0;
    let name = theme::lines(ui, &s.entry.name, theme::regular(13.0), color, rect.right() - x - 6.0, 2);
    let elided = name.elided || name.text().ends_with('…');
    ui.painter().galley(Pos2::new(x, rect.top() + 6.0), name, color);

    let y = rect.bottom() - 12.0;
    let mut right = rect.right() - 6.0;
    if hover {
        let previewing = player.preview_progress(s.id).is_some();
        let star = if s.entry.favorite { theme::base().amber } else { base().subtle };
        let buttons = [
            (icon::PENCIL_SIMPLE, tr("Edit: name, emoji, volume, trim, hotkey"), base().subtle),
            (icon::STAR, if s.entry.favorite { tr("Remove from favorites") } else { tr("Add to favorites") }, star),
            (if previewing { icon::STOP } else { icon::EAR }, tr("Preview, only you hear it"), base().subtle),
        ];
        for (n, (i, tip, color)) in buttons.into_iter().enumerate() {
            let b = Rect::from_center_size(Pos2::new(right - 11.0, y), Vec2::splat(22.0));
            let r = ui.interact(b, ui.scope_id().with((s.id, n)), Sense::click()).on_hover_text(tip);
            if r.hovered() {
                ui.painter().rect_filled(b, CornerRadius::same(theme::ROUND), base().bg);
            }
            ui.painter().text(b.center(), Align2::CENTER_CENTER, i, theme::icons(15.0), if progress.is_some() { base().text } else { color });
            if r.clicked() {
                match (n, s.clip()) {
                    (0, _) => act = Some(Act::Edit),
                    (1, _) => act = Some(Act::Favorite),
                    _ if previewing => player.stop_preview(s.id),
                    (_, Some(c)) => player.preview(s.id, &c, s.entry.volume),
                    _ => {}
                }
            }
            right -= 24.0;
        }
    }
    let info = match &s.audio {
        Audio::Loading => tr("Loading…").to_string(),
        Audio::Failed(_) => tr("Can't be played").to_string(),
        Audio::Ready(_) => s.clip().map_or_else(String::new, |c| length(c.playing_seconds())),
    };
    let hotkey = s.entry.hotkey.as_ref().filter(|_| !hover);
    let info = hotkey.map_or(info.clone(), |k| format!("{info}  ·  {k}"));
    let info_color = if progress.is_some() { base().text } else { base().muted };
    theme::paint_line(ui, Pos2::new(rect.left() + 12.0, y), &info, theme::regular(11.0), info_color, right - rect.left() - 12.0);
    if resp.clicked() {
        match s.clip() {
            _ if progress.is_some() => player.stop(s.id),
            Some(c) => player.play(s.id, &c, s.entry.volume, hear),
            None => {}
        }
        ui.ctx().request_repaint();
    }
    let resp = match &s.audio {
        Audio::Failed(e) => resp.on_hover_text(format!("{}: {}", s.entry.name, problem(e))),
        _ if elided => resp.on_hover_text(&s.entry.name),
        _ => resp,
    };
    resp.context_menu(|ui| {
        for (i, text, a) in [(icon::PENCIL_SIMPLE, tr("Edit"), Act::Edit), (icon::TRASH, tr("Delete"), Act::Remove)] {
            if ui.button(theme::with_icon(i, text, 13.5, base().text)).clicked() {
                act = Some(a);
                ui.close();
            }
        }
    });
    act
}

#[cfg(test)]
impl Sounds {
    /// Some sounds, and the first one is being changed or not. For pictures.
    pub fn pretend(&mut self, file: &Path, edit: bool) {
        self.tab = Tab::Mine;
        if self.list.is_empty() {
            let end = std::time::Instant::now() + Duration::from_secs(10);
            self.add(vec![file.to_path_buf(); 5]);
            while (self.list.len() < 5 || self.list.iter().any(|s| !matches!(s.audio, Audio::Ready(_)))) && std::time::Instant::now() < end {
                self.poll();
                thread::sleep(Duration::from_millis(10));
            }
            for (s, (name, emoji)) in self.list.iter_mut().zip([("Air horn", "📯"), ("Drum roll", "🥁"), ("A name that is too long for its tile", "🎉"), ("صدای خنده", "😂"), ("Duck", "🦆")]) {
                (s.entry.name, s.entry.emoji) = (name.into(), emoji.into());
            }
            self.list[0].entry.favorite = true;
        }
        self.edit = None;
        if edit {
            self.start_edit(0);
        }
    }

    pub fn pretend_site(&mut self) {
        self.edit = None;
        self.tab = Tab::VoiceTeam;
        self.site.pretend();
    }
}

#[cfg(test)]
mod tests {
    use super::{length, title};

    #[test]
    fn readable_names_and_lengths() {
        assert_eq!(title("fnaf-freddys-music-box"), "fnaf freddys music box");
        assert_eq!(title("_صدای__خنده (1)"), "صدای خنده (1)");
        assert_eq!((length(0.84).as_str(), length(16.8).as_str(), length(75.0).as_str()), ("0.8 s", "0:16", "1:15"));
    }
}
