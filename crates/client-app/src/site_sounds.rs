//! The soundboard's "VoiceTeam" tab: the sounds published on the site, downloaded when first used.

use std::{
    collections::{BTreeSet, HashMap, HashSet},
    sync::mpsc::{channel, Receiver, Sender},
    thread,
};

use duskhope_client_core::{Clip, SoundId, SoundPlayer};
use eframe::egui::{self, Align2, CornerRadius, Pos2, Rect, RichText, Sense, Ui, Vec2};
use egui_phosphor::regular as icon;

use crate::{
    i18n::{problem, tr, trf},
    library::{Library, Published},
    site::{Error, Site},
    theme::{self, base},
};

/// Decoded clips kept in memory.
const KEEP_CLIPS: usize = 40;

#[derive(Clone, Copy)]
enum Want {
    Play,
    Preview,
}

enum Msg {
    /// The list, the ids already downloaded, and what went wrong asking the site.
    List(Vec<Published>, HashSet<String>, Option<Error>),
    Clip(String, Result<Clip, String>),
}

pub struct SiteSounds {
    library: Library,
    list: Vec<Published>,
    on_disk: HashSet<String>,
    asked: bool,
    asking: bool,
    problem: Option<&'static str>,
    clips: HashMap<String, Clip>,
    /// Downloads under way, and what to do when each arrives (nothing after a second click).
    busy: HashMap<String, Option<Want>>,
    failed: HashMap<String, String>,
    search: String,
    category: String,
    tx: Sender<Msg>,
    rx: Receiver<Msg>,
    ctx: egui::Context,
}

/// Ids of their own, clear of the user's sounds (small numbers) and previews (the top bit).
fn sound_id(id: &str) -> SoundId {
    (1 << 62) | u64::from_str_radix(id.get(id.len().saturating_sub(15)..).unwrap_or_default(), 16).unwrap_or_default()
}

/// For searching: case, and the Arabic letters and half-space people type differently, don't matter.
fn fold(s: &str) -> String {
    s.chars()
        .map(|c| match c {
            'ي' | 'ى' => 'ی',
            'ك' => 'ک',
            '\u{200c}' => ' ',
            c => c,
        })
        .flat_map(char::to_lowercase)
        .collect()
}

fn explain(e: &Error) -> &'static str {
    match e {
        Error::Network => tr("Can't reach voiceteam.ir"),
        Error::Code(c) if c == "missing" => tr("The site doesn't offer its sounds to the app yet"),
        Error::Code(c) if c == "slow" => tr("Too many requests. Try again in a minute"),
        Error::Code(c) if c == "gone" => tr("No longer on the site. Refresh the list"),
        Error::Code(c) if c == "damaged" => tr("The download was damaged"),
        Error::Code(c) if c == "disk" => tr("Couldn't save the download"),
        _ => tr("The site couldn't answer"),
    }
}

impl SiteSounds {
    pub fn new(ctx: egui::Context) -> Self {
        let (tx, rx) = channel();
        Self {
            library: Library::new(Site::new(), duskhope_client_core::config_dir().join("site-sounds")),
            list: Vec::new(),
            on_disk: HashSet::new(),
            asked: false,
            asking: false,
            problem: None,
            clips: HashMap::new(),
            busy: HashMap::new(),
            failed: HashMap::new(),
            search: String::new(),
            category: String::new(),
            tx,
            rx,
            ctx,
        }
    }

    fn refresh(&mut self) {
        if self.asking {
            return;
        }
        (self.asked, self.asking, self.problem) = (true, true, None);
        self.failed.clear();
        let (library, tx, ctx) = (self.library.clone(), self.tx.clone(), self.ctx.clone());
        thread::spawn(move || {
            let send = |list: Vec<Published>, problem: Option<Error>| {
                let on_disk = list.iter().filter(|s| library.has(s)).map(|s| s.id.clone()).collect();
                let _ = tx.send(Msg::List(list, on_disk, problem));
                ctx.request_repaint();
            };
            match library.refresh() {
                Ok(list) => send(list, None),
                Err(e) => send(library.saved(), Some(e)),
            }
        });
    }

    /// Take in finished background work. `player` is the current connection, if any.
    pub fn poll(&mut self, player: Option<&SoundPlayer>, hear: bool) {
        while let Ok(m) = self.rx.try_recv() {
            match m {
                Msg::List(list, on_disk, problem) => {
                    self.asking = false;
                    self.problem = problem.as_ref().map(explain);
                    (self.list, self.on_disk) = (list, on_disk);
                    if !self.list.iter().any(|s| s.category == self.category) {
                        self.category.clear();
                    }
                }
                Msg::Clip(id, Err(e)) => {
                    self.busy.remove(&id);
                    self.failed.insert(id, e);
                }
                Msg::Clip(id, Ok(clip)) => {
                    let want = self.busy.remove(&id).flatten();
                    if let (Some(player), Some(want)) = (player, want) {
                        start(player, &id, &clip, want, hear);
                    }
                    if self.clips.len() >= KEEP_CLIPS {
                        self.clips.clear(); // what is playing holds its own copy
                    }
                    self.on_disk.insert(id.clone());
                    self.clips.insert(id, clip);
                }
            }
        }
    }

    /// The connection is gone: nothing still downloading should play into the next one.
    pub fn detach(&mut self) {
        self.busy.values_mut().for_each(|w| *w = None);
    }

    /// Whether any of these sounds is going out or being previewed.
    pub fn playing(&self, player: &SoundPlayer) -> bool {
        self.clips.keys().any(|id| player.progress(sound_id(id)).is_some() || player.preview_progress(sound_id(id)).is_some())
    }

    /// A click on a sound: stop it, play it, or fetch it first.
    fn press(&mut self, i: usize, want: Want, player: &SoundPlayer, hear: bool) {
        let s = self.list[i].clone();
        let id = sound_id(&s.id);
        match want {
            Want::Play if player.progress(id).is_some() => return player.stop(id),
            Want::Preview if player.preview_progress(id).is_some() => return player.stop_preview(id),
            _ => {}
        }
        if let Some(clip) = self.clips.get(&s.id) {
            return start(player, &s.id, clip, want, hear);
        }
        if let Some(waiting) = self.busy.get_mut(&s.id) {
            *waiting = if waiting.is_some() { None } else { Some(want) };
            return;
        }
        self.failed.remove(&s.id);
        self.busy.insert(s.id.clone(), Some(want));
        let (library, tx, ctx) = (self.library.clone(), self.tx.clone(), self.ctx.clone());
        thread::spawn(move || {
            let clip = library.fetch(&s).map_err(|e| explain(&e).to_string()).and_then(|p| Clip::load(&p).map_err(|e| problem(&format!("{e:#}"))));
            let _ = tx.send(Msg::Clip(s.id, clip));
            ctx.request_repaint();
        });
    }

    /// `low`: there is little room, so the categories keep to one row.
    pub fn ui(&mut self, ui: &mut Ui, player: &SoundPlayer, hear: bool, low: bool) {
        if !self.asked {
            self.refresh();
        }
        if let Some(why) = self.problem {
            let text = if self.list.is_empty() { why.to_string() } else { trf("{}. Downloaded sounds still play.", &[why]) };
            theme::notice(ui, icon::CLOUD_SLASH, &text, base().danger);
        }
        ui.horizontal(|ui| {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if self.asking {
                    ui.spinner();
                } else if theme::icon_button(ui, icon::ARROW_CLOCKWISE, tr("Get the latest list"), base().subtle).clicked() {
                    self.refresh();
                }
                theme::icon_field(ui, icon::MAGNIFYING_GLASS, &mut self.search, tr("Find a sound"), false);
            });
        });
        if self.list.is_empty() {
            if !self.asking {
                let title = if self.problem.is_some() { tr("Not available") } else { tr("No sounds yet") };
                theme::empty_state(ui, icon::CONFETTI, title, tr("Sounds from voiceteam.ir/soundboard"));
            }
            return;
        }
        let categories: BTreeSet<&str> = self.list.iter().map(|s| s.category.as_str()).filter(|c| !c.is_empty()).collect();
        if !categories.is_empty() {
            let mut chosen = self.category.clone();
            let row = |ui: &mut Ui| {
                for c in std::iter::once("").chain(categories) {
                    let text = if c.is_empty() { tr("All") } else { c };
                    let on = chosen == c;
                    let (fill, color) = if on { (base().text, base().bg) } else { (base().card, base().text) };
                    let r = ui.add(egui::Button::new(RichText::new(text).size(13.0).color(color)).fill(fill));
                    r.widget_info(|| egui::WidgetInfo::selected(egui::Role::RadioButton, true, on, text));
                    if r.clicked() {
                        chosen = c.to_string();
                    }
                }
            };
            if low {
                ui.scope(|ui| {
                    // The wheel moves it sideways.
                    ui.style_mut().always_scroll_the_only_direction = true;
                    let bar = egui::scroll_area::ScrollBarVisibility::AlwaysHidden;
                    let source = egui::scroll_area::ScrollSource::ALL;
                    egui::ScrollArea::horizontal().id_salt("categories").scroll_bar_visibility(bar).scroll_source(source).show(ui, |ui| ui.horizontal(row));
                });
            } else {
                ui.horizontal_wrapped(row);
            }
            self.category = chosen;
        }
        if !low {
            ui.add_space(4.0);
        }
        let find = fold(self.search.trim());
        let hits: Vec<usize> = (0..self.list.len())
            .filter(|&i| {
                let s = &self.list[i];
                (self.category.is_empty() || s.category == self.category) && fold(&s.title).contains(&find)
            })
            .collect();
        if hits.is_empty() {
            ui.label(RichText::new(tr("Nothing found")).color(base().muted));
            return;
        }
        let mut act = None;
        egui::ScrollArea::vertical().id_salt("site-sounds").auto_shrink([false, false]).min_scrolled_height(0.0).show(ui, |ui| {
            let w = (ui.available_width() - 8.0) / 2.0;
            for pair in hits.chunks(2) {
                ui.horizontal(|ui| {
                    for &i in pair {
                        if let Some(want) = self.tile(ui, &self.list[i], player, w) {
                            act = Some((i, want));
                        }
                    }
                });
            }
            ui.add_space(8.0);
        });
        if let Some((i, want)) = act {
            self.press(i, want, player, hear);
            ui.ctx().request_repaint();
        }
    }

    fn tile(&self, ui: &mut Ui, s: &Published, player: &SoundPlayer, width: f32) -> Option<Want> {
        let (rect, resp) = ui.allocate_exact_size(egui::vec2(width, 62.0), Sense::click());
        if !ui.is_rect_visible(rect) {
            return None;
        }
        resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &s.title));
        let id = sound_id(&s.id);
        let round = CornerRadius::same(theme::ROUND);
        ui.painter().rect_filled(rect, round, if ui.rect_contains_pointer(rect) { base().hover } else { base().card });
        let progress = player.progress(id);
        if let Some(p) = progress {
            ui.painter().rect_filled(rect, round, base().marked.gamma_multiply(0.5));
            let done = rect.with_max_x(rect.left() + rect.width() * p);
            ui.painter().with_clip_rect(done.intersect(ui.clip_rect())).rect_filled(rect, round, base().marked);
        }
        let failed = self.failed.get(&s.id);
        // Offline, what was never downloaded can't be played.
        let away = self.problem.is_some() && !self.on_disk.contains(&s.id);
        let color = if failed.is_some() { base().danger } else if away { base().muted } else { base().text };
        let name = theme::lines(ui, &s.title, theme::regular(13.0), color, rect.width() - 20.0, 2);
        ui.painter().galley(Pos2::new(rect.left() + 10.0, rect.top() + 6.0), name, color);

        let y = rect.bottom() - 12.0;
        let previewing = player.preview_progress(id).is_some();
        let ear = Rect::from_center_size(Pos2::new(rect.right() - 17.0, y), Vec2::splat(22.0));
        let ear_resp = ui.interact(ear, ui.scope_id().with(&s.id), Sense::click()).on_hover_text(tr("Preview, only you hear it"));
        if ear_resp.hovered() {
            ui.painter().rect_filled(ear, CornerRadius::same(theme::ROUND), base().bg);
        }
        let mark = if previewing { icon::STOP } else { icon::EAR };
        ui.painter().text(ear.center(), Align2::CENTER_CENTER, mark, theme::icons(15.0), if progress.is_some() { base().text } else { base().subtle });

        let info = match self.clips.get(&s.id) {
            _ if self.busy.get(&s.id).is_some_and(Option::is_some) => tr("Downloading…").into(),
            _ if failed.is_some() => tr("Failed, click to retry").into(),
            Some(c) => trf("{} s", &[&format!("{:.1}", c.seconds())]),
            None if self.on_disk.contains(&s.id) => tr("Downloaded").into(),
            None if away => tr("Not downloaded").into(),
            None => format!("{} KB", s.size.div_ceil(1024)),
        };
        let info_color = if progress.is_some() { base().text } else { base().muted };
        theme::paint_line(ui, Pos2::new(rect.left() + 10.0, y), &info, theme::regular(11.0), info_color, rect.width() - 44.0);
        let tip = failed.map_or_else(|| s.title.clone(), |e| format!("{}: {e}", s.title));
        let resp = resp.on_hover_text(tip);
        if ear_resp.clicked() {
            Some(Want::Preview)
        } else {
            resp.clicked().then_some(Want::Play)
        }
    }
}

fn start(player: &SoundPlayer, id: &str, clip: &Clip, want: Want, hear: bool) {
    match want {
        Want::Play => player.play(sound_id(id), clip, 1.0, hear),
        Want::Preview => player.preview(sound_id(id), clip, 1.0),
    }
}

#[cfg(test)]
impl SiteSounds {
    /// A list as the site sends it. For pictures.
    pub fn pretend(&mut self) {
        let sound = |(i, (title, category)): (usize, (&str, &str))| Published { id: format!("{i:024x}"), title: title.into(), category: category.into(), mime: "audio/mpeg".into(), size: 48_000, sha256: String::new() };
        self.list = [("Victory", "Games"), ("صدای خنده", "Funny"), ("Boom", "Games"), ("Sad violin", "Funny"), ("شکستن سپر", "بازی"), ("ضربه‌های پیاپی", "طبل و ساز"), ("Rain", "طبیعت"), ("Alarm", "هشدار"), ("Wow", "واکنش"), ("Level up", "Games")].into_iter().enumerate().map(sound).collect();
        (self.asked, self.asking, self.problem) = (true, false, None);
        self.category = "Games".into();
        self.failed.insert(self.list[2].id.clone(), "no answer".into());
    }
}

#[cfg(test)]
mod tests {
    use super::{fold, sound_id};

    #[test]
    fn searches_persian_as_typed_and_keeps_ids_apart() {
        assert!(fold("صدای خنده‌دار Boom").contains(&fold("صدای خنده دار boom")));
        assert!(fold("کیک").contains(&fold("كيك")));
        let id = sound_id("ffffffffffffffffffffffff");
        assert!((1 << 62..1 << 63).contains(&id));
    }
}
