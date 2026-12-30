//! The music panel on DuskHope's own servers, where the bot is a part of the server. DJs decide what plays; everyone
//! sees it, and everyone has their own volume. For the bot of TeamSpeak servers see [`crate::music`].

use std::time::{Duration, Instant};

use duskhope_client_core::{
    music::{Ask, Music, Phase, Repeat, Shelf, Song, SongId, Source, Wanted},
    FileInfo, Manage, Role, UserId,
};
use eframe::egui::{self, Align2, CornerRadius, Frame, Margin, Pos2, Rect, RichText, Sense, Ui, Vec2};
use egui_phosphor::regular as icon;

use crate::{
    channels_ui,
    i18n::{problem, tr, trf},
    music::{self as website, clock, is_bot, paint_song, remote, rows, Change, Held, Row},
    session::Session,
    session_ui::{self, dock_header},
    store::Settings,
    theme::{self, skin},
};

/// What the server can play, by the end of the name.
const AUDIO: [&str; 9] = [".mp3", ".m4a", ".aac", ".flac", ".ogg", ".oga", ".wav", ".mp4", ".mka"];

/// How large the picture of a song is, and how wide the volume beside the buttons.
const TILE: f32 = 64.0;
const LOUD: f32 = 190.0;

#[derive(PartialEq, Clone, Copy, Default)]
enum Tab {
    #[default]
    Queue,
    Add,
    Lists,
}

/// What we know of the bot of this server, and what is being typed.
#[derive(Default)]
pub struct Player {
    /// The server has one, which may be off.
    there: bool,
    music: Option<Music>,
    /// When we were told.
    since: Option<Instant>,
    shelf: Shelf,
    /// The accounts that are DJs, for an admin.
    pub djs: Vec<String>,
    found: Option<Result<Vec<Wanted>, String>>,
    /// Is being looked for.
    looking: Option<String>,
    query: String,
    list_name: String,
    /// This list is really to be deleted.
    dropping: Option<String>,
    tab: Tab,
    held: Held,
    /// Where in the song the handle is, in seconds, while it is moved.
    seeking: Option<f32>,
    /// What went wrong and was seen.
    seen: Option<(String, String)>,
}

impl Player {
    pub fn there(&self) -> bool {
        self.there
    }

    /// Who the bot is, while it is somewhere.
    pub fn bot(&self) -> Option<UserId> {
        self.music.as_ref().map(|m| m.user)
    }

    /// The connection is another one now.
    pub fn reset(&mut self) {
        (self.there, self.music, self.looking) = (false, None, None);
    }

    pub fn told(&mut self, music: Option<Music>) {
        (self.there, self.music, self.since) = (true, music, Some(Instant::now()));
    }

    pub fn shelf(&mut self, shelf: Shelf) {
        self.shelf = shelf;
    }

    pub fn found(&mut self, text: &str, songs: Result<Vec<Wanted>, String>) {
        // Something else may have been looked for since.
        if self.looking.take_if(|l| l == text).is_some() {
            self.found = Some(songs);
        }
    }

    /// How far the song is, in seconds.
    fn at(&self) -> f32 {
        let Some(m) = &self.music else { return 0.0 };
        let on = if m.phase == Phase::Playing { self.since.map_or(0.0, |s| s.elapsed().as_secs_f32()) } else { 0.0 };
        m.at_ms as f32 / 1000.0 + on
    }

    /// What the server is about to do, so nothing jumps back until it answers.
    fn expect(&mut self, ask: &Ask) {
        let at = self.at();
        let Some(m) = &mut self.music else { return };
        match ask {
            Ask::Move { id, before } => shift(&mut m.songs, *id, *before),
            Ask::Remove(id) if m.now != Some(*id) => m.songs.retain(|s| s.id != *id),
            Ask::Repeat(r) => m.repeat = *r,
            Ask::Shuffle(on) => m.shuffle = *on,
            Ask::Seek { ms } => (m.at_ms, self.since) = (*ms, Some(Instant::now())),
            Ask::Pause(true) if matches!(m.phase, Phase::Playing | Phase::Loading | Phase::Alone) => (m.phase, m.at_ms) = (Phase::Paused, (at * 1000.0) as u32),
            _ => {}
        }
    }
}

fn shift(songs: &mut Vec<Song>, id: SongId, before: Option<SongId>) {
    let place = |songs: &[Song], id| songs.iter().position(|s| s.id == id);
    let Some(from) = place(songs, id).filter(|_| before != Some(id) && before.is_none_or(|b| place(songs, b).is_some())) else { return };
    let song = songs.remove(from);
    let to = before.and_then(|b| place(songs, b)).unwrap_or(songs.len());
    songs.insert(to, song);
}

fn is_audio(name: &str) -> bool {
    let name = name.to_lowercase();
    AUDIO.iter().any(|end| name.ends_with(end))
}

/// A file as a song: its name until the server has looked into it.
fn of_file(f: &FileInfo) -> Wanted {
    let title = f.name.rsplit_once('.').map_or(f.name.as_str(), |(name, _)| name).replace('_', " ");
    Wanted { title, artist: String::new(), secs: None, source: Source::File(f.id) }
}

/// An address as a song. Its last part is all that it says.
fn of_link(link: &str) -> Option<Wanted> {
    let link = link.trim();
    link.strip_prefix("https://").filter(|rest| rest.contains('.') && !rest.contains(char::is_whitespace))?;
    let path = link.split(['?', '#']).next().unwrap_or_default();
    let name = path.rsplit('/').next().unwrap_or_default();
    let name = name.rsplit_once('.').map_or(name, |(name, _)| name).replace("%20", " ").replace(['_', '+'], " ");
    let title = if name.trim().is_empty() || !path["https://".len()..].contains('/') { tr("Song from a link").to_string() } else { name };
    Some(Wanted { title, artist: String::new(), secs: None, source: Source::Link(link.into()) })
}

/// The panel. Returns true to close it.
/// The owner of the server signs in with `site`.
pub fn ui(ui: &mut Ui, s: &mut Session, settings: &mut Settings, site: &mut website::Music) -> bool {
    let dj = s.users.get(&s.me).is_some_and(|u| u.dj);
    let on = s.player.music.is_some();
    let low = session_ui::low(ui);
    let mut asks = Vec::new();
    let mut close = false;
    dock_header(ui, tr("Music"), |ui| {
        let c = skin(ui);
        close = theme::icon_button(ui, icon::X, tr("Close"), c.muted).clicked();
        if dj && on && theme::icon_button(ui, icon::SIGN_OUT, tr("Send the bot away, and clear the queue"), c.muted).clicked() {
            asks.push(Ask::Leave);
        }
        if !dj && site.signed_in() && theme::icon_button(ui, icon::SIGN_OUT, tr("Sign out of voiceteam.ir"), c.muted).clicked() {
            site.sign_out();
        }
    });
    let mut inside = |ui: &mut Ui| {
        now_playing(ui, s, settings, dj, low, &mut asks);
        if dj {
            let count = s.player.music.as_ref().map_or(0, |m| m.songs.len());
            let queue = trf("Queue ({})", &[&count.to_string()]);
            theme::segmented(ui, &mut s.player.tab, &[(Tab::Queue, &queue), (Tab::Add, tr("Add songs")), (Tab::Lists, tr("Playlists"))]);
        } else {
            no_dj(ui, s, site);
        }
        let tab = if dj { s.player.tab } else { Tab::Queue };
        // What is typed into stays above what scrolls.
        match tab {
            Tab::Add => search(ui, s, &mut asks),
            Tab::Lists => keep(ui, s, &mut asks),
            Tab::Queue => {}
        }
        let mut list = |ui: &mut Ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            match tab {
                Tab::Queue => queue(ui, &mut s.player, dj, &mut asks),
                Tab::Add => add(ui, s, &mut asks),
                Tab::Lists => lists(ui, &mut s.player, &mut asks),
            }
            ui.add_space(8.0);
        };
        if low {
            list(ui);
        } else {
            egui::ScrollArea::vertical().id_salt(tab as u8).auto_shrink([false, false]).show(ui, list);
        }
    };
    Frame::new().inner_margin(Margin::symmetric(14, 0)).show(ui, |ui| {
        if low {
            // The player would leave nothing for the songs: it goes up with them.
            egui::ScrollArea::vertical().id_salt("low").auto_shrink([false, false]).show(ui, inside);
        } else {
            inside(ui);
        }
    });
    for ask in asks {
        s.player.expect(&ask);
        s.client.music(ask);
        ui.ctx().request_repaint();
    }
    close
}

fn hint(ui: &mut Ui, text: &str) {
    ui.add_space(18.0);
    let c = skin(ui).muted;
    ui.vertical_centered(|ui| ui.add(egui::Label::new(RichText::new(text).size(13.0).color(c)).wrap()));
}

/// Why there are no buttons, and what to do about it.
fn no_dj(ui: &mut Ui, s: &mut Session, site: &mut website::Music) {
    let me = s.users.get(&s.me).map(|u| (u.name.clone(), u.role));
    let c = skin(ui).muted;
    // As on TeamSpeak servers: then the owner has the search and the controls here.
    if !matches!(me, Some((_, Role::Admin))) && site.sign_in(ui) {
        return;
    }
    let text = match me {
        Some((account, Role::Admin)) => {
            if theme::primary_button(ui, tr("Make me a DJ"), egui::vec2(ui.available_width(), 38.0), true).clicked() {
                s.client.manage(Manage::SetDj { account, on: true });
            }
            tr("Only DJs control the music.")
        }
        // The card says that it takes a DJ.
        _ if s.player.music.is_none() => tr("Your server? Use your admin key under “Account”."),
        _ => tr("Only DJs control the music."),
    };
    ui.add(egui::Label::new(RichText::new(text).size(12.5).color(c)).wrap());
}

/// A round button of the player. `on`: it is switched on.
fn round(ui: &mut Ui, r: Rect, symbol: &str, tip: &str, on: bool, main: bool) -> bool {
    let c = skin(ui);
    let resp = ui.interact(r, ui.scope_id().with(("player", tip)), Sense::click());
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, tip));
    let over = resp.hovered() || resp.has_focus();
    let radius = r.width() * 0.5;
    if main {
        let fill = if resp.is_pointer_button_down_on() { c.muted } else if over { c.subtle } else { c.text };
        ui.painter().circle_filled(r.center(), radius, fill);
    } else if over {
        ui.painter().circle_filled(r.center(), radius, if resp.is_pointer_button_down_on() { c.pressed } else { c.hover });
    }
    let ink = if main { c.bg } else if on { c.accent } else { c.text };
    // Which way time goes does not depend on the language, so these don't turn around.
    ui.painter().text(r.center(), Align2::CENTER_CENTER, symbol, theme::icons(if main { 24.0 } else { 20.0 }), ink);
    if on {
        ui.painter().circle_filled(Pos2::new(r.center().x, r.bottom() - 3.0), 2.0, c.accent);
    }
    resp.on_hover_text(tip).clicked()
}

/// Those in the middle of `r`, as on every player.
fn buttons(ui: &mut Ui, m: &Music, r: Rect, asks: &mut Vec<Ask>) {
    let place = |n: f32, size: f32| Rect::from_center_size(Pos2::new(r.center().x + n * 50.0, r.center().y), Vec2::splat(size));
    if round(ui, place(-2.0, 36.0), icon::SHUFFLE, tr("Shuffle"), m.shuffle, false) {
        asks.push(Ask::Shuffle(!m.shuffle));
    }
    if round(ui, place(-1.0, 40.0), icon::SKIP_BACK, tr("Previous song"), false, false) {
        asks.push(Ask::Back);
    }
    let goes = matches!(m.phase, Phase::Playing | Phase::Loading | Phase::Alone);
    let (symbol, tip) = if goes { (icon::PAUSE, tr("Pause")) } else { (icon::PLAY, tr("Play")) };
    if round(ui, place(0.0, 48.0), symbol, tip, false, true) {
        asks.push(Ask::Pause(goes));
    }
    if round(ui, place(1.0, 40.0), icon::SKIP_FORWARD, tr("Next song"), false, false) {
        asks.push(Ask::Next);
    }
    let (symbol, tip, then) = match m.repeat {
        Repeat::Off => (icon::REPEAT, tr("Repeat the queue"), Repeat::All),
        Repeat::All => (icon::REPEAT, tr("Repeat this song"), Repeat::One),
        Repeat::One => (icon::REPEAT_ONCE, tr("Stop repeating"), Repeat::Off),
    };
    if round(ui, place(2.0, 36.0), symbol, tip, m.repeat != Repeat::Off, false) {
        asks.push(Ask::Repeat(then));
    }
}

fn now_playing(ui: &mut Ui, s: &mut Session, settings: &mut Settings, dj: bool, low: bool, asks: &mut Vec<Ask>) {
    let c = skin(ui);
    let ours = s.my_channel();
    let Some(m) = s.player.music.clone() else {
        // On servers before 0.9.3, the one that the owner starts on the website is a guest, and does not listen to this panel.
        let other = s.users.values().any(|u| u.channel == ours && is_bot(&u.name));
        Frame::new().fill(c.card).corner_radius(CornerRadius::same(theme::ROUND)).inner_margin(14.0).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(RichText::new(if other { tr("The bot from the website is here") } else { tr("Nothing is playing") }).font(theme::semibold(16.0)).color(c.text));
            // A DJ sees what to do from the button and the tabs.
            let text = if other { Some(tr("Control it on voiceteam.ir.")) } else { (!dj).then(|| tr("A DJ can start it.")) };
            if let Some(text) = text {
                ui.add(egui::Label::new(RichText::new(text).size(12.5).color(c.subtle)).wrap());
            }
            if dj {
                ui.add_space(4.0);
                if theme::primary_button(ui, tr("Bring the bot here"), egui::vec2(ui.available_width(), 38.0), true).clicked() {
                    asks.push(Ask::Come);
                }
            }
        });
        // A DJ has the search of the server's own bot in the same place.
        if other && !dj {
            remote(ui, &mut s.player.query, &s.client);
        }
        return;
    };
    if let Some(f) = m.failed.as_ref().filter(|f| s.player.seen.as_ref() != Some(f)) {
        let text = trf("“{}” was left out: {}", &[&f.0, &problem(&f.1)]);
        if theme::notice(ui, icon::WARNING, &text, c.danger).interact(Sense::click()).on_hover_text(tr("Click to dismiss")).clicked() {
            s.player.seen = Some(f.clone());
        }
    }
    let song = m.now.and_then(|id| m.songs.iter().find(|x| x.id == id));
    Frame::new().fill(c.card).corner_radius(CornerRadius::same(theme::ROUND)).inner_margin(if low { 10.0 } else { 14.0 }).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.spacing_mut().item_spacing.y = if low { 3.0 } else { 8.0 };
        // Where there is room, everything is in one row, and the queue gets the rest.
        let row = ui.available_width() >= 660.0;
        let (all, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), TILE), Sense::hover());
        let r = if !row { all } else if dj { all.with_max_x(all.center().x - 130.0) } else { all.with_max_x(all.right() - LOUD - 16.0) };
        // The song, beside a tile in its own color.
        let tile = r.with_max_x(r.left() + TILE);
        tile_of(ui, tile, song.map(|x| x.title.as_str()), 30.0);
        let x = tile.right() + 12.0;
        let wide = r.right() - x;
        let channel = s.channels.iter().find(|ch| ch.id == m.channel).map_or("", |ch| ch.name.as_str());
        let (dot, state) = match m.phase {
            Phase::Playing => (c.green, trf("Playing in {}", &[channel])),
            Phase::Paused => (c.muted, trf("Paused in {}", &[channel])),
            Phase::Loading => (c.amber, trf("Getting ready in {}", &[channel])),
            Phase::Alone => (c.amber, trf("Waits for listeners in {}", &[channel])),
            Phase::Idle => (c.muted, trf("Waiting in {}", &[channel])),
        };
        ui.painter().circle_filled(Pos2::new(x + 4.0, r.top() + 9.0), 3.5, dot);
        theme::paint_line(ui, Pos2::new(x + 14.0, r.top() + 9.0), &state, theme::regular(12.0), c.muted, wide - 14.0);
        let (title, by) = match song {
            Some(x) if x.artist.is_empty() => (x.title.as_str(), trf("Added by {}", &[&x.by])),
            Some(x) => (x.title.as_str(), x.artist.clone()),
            None => (tr("Ready"), String::new()),
        };
        paint_song(ui, Pos2::new(x, r.top() + 42.0), wide, (title, theme::semibold(16.5)), (&by, theme::regular(12.5), c.subtle), 10.0);

        if row {
            if dj {
                buttons(ui, &m, all, asks);
            }
            let r = Rect::from_center_size(Pos2::new(all.right() - LOUD * 0.5, all.center().y), egui::vec2(LOUD, 32.0));
            volume(&mut ui.new_child(egui::UiBuilder::new().max_rect(r)), s, settings, m.user);
        }
        time(ui, &mut s.player, song, m.phase, dj, asks);
        if !row {
            if dj {
                let (r, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 48.0), Sense::hover());
                buttons(ui, &m, r, asks);
            }
            volume(ui, s, settings, m.user);
        }
        if dj && m.channel != ours && ui.add_sized([ui.available_width(), 32.0], egui::Button::new(theme::with_icon(icon::ARROW_BEND_DOWN_RIGHT, tr("Bring the bot here"), 13.5, c.text))).clicked() {
            asks.push(Ask::Come);
        }
    });
}

/// A square that stands for a song. There is no picture of it, so it at least has a color of its own.
fn tile_of(ui: &Ui, r: Rect, title: Option<&str>, size: f32) {
    let c = skin(ui);
    let (fill, ink) = match title {
        Some(t) => {
            let hue = (theme::hash(t) % 360) as f32 / 360.0;
            (egui::ecolor::Hsva::new(hue, 0.42, 0.88, 1.0).into(), theme::INK)
        }
        None => (c.bg, c.muted),
    };
    ui.painter().rect_filled(r, CornerRadius::same(14), fill);
    ui.painter().text(r.center(), Align2::CENTER_CENTER, icon::MUSIC_NOTES, theme::icons(size), ink);
}

/// How far the song is. DJs can move it.
fn time(ui: &mut Ui, player: &mut Player, song: Option<&Song>, phase: Phase, dj: bool, asks: &mut Vec<Ask>) {
    let Some(song) = song else { return };
    let c = skin(ui);
    let whole = song.secs.unwrap_or(0) as f32;
    let mut at = player.at();
    if whole > 0.0 {
        at = at.min(whole);
    }
    if phase == Phase::Playing {
        // Redraw when the clock shows the next second, no more often.
        ui.ctx().request_repaint_after(Duration::from_secs_f32(1.05 - at.max(0.0).fract()));
    }
    let (r, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 24.0), Sense::hover());
    let shown = player.seeking.unwrap_or(at);
    ui.painter().text(r.left_center(), Align2::LEFT_CENTER, clock(shown.into()), theme::regular(11.5), c.muted);
    if whole <= 0.0 {
        return;
    }
    ui.painter().text(r.right_center(), Align2::RIGHT_CENTER, clock(whole.into()), theme::regular(11.5), c.muted);
    let bar = r.shrink2(egui::vec2(40.0, 0.0));
    if !dj {
        let bar = Rect::from_center_size(bar.center(), egui::vec2(bar.width(), 4.0));
        ui.painter().rect_filled(bar, CornerRadius::same(2), c.outline);
        ui.painter().rect_filled(bar.with_max_x(bar.left() + bar.width() * at / whole), CornerRadius::same(2), theme::lit());
        return;
    }
    let mut to = shown;
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(bar).layout(egui::Layout::left_to_right(egui::Align::Center)));
    child.spacing_mut().slider_width = bar.width();
    let resp = theme::slider(&mut child, &mut to, 0.0..=whole, 1.0);
    if resp.dragged() {
        player.seeking = Some(to);
    } else if resp.changed() || resp.drag_stopped() {
        player.seeking = None;
        asks.push(Ask::Seek { ms: (to * 1000.0) as u32 });
    } else {
        player.seeking = None;
    }
}

/// How loud we hear it, which is nobody else's business.
fn volume(ui: &mut Ui, s: &mut Session, settings: &mut Settings, bot: UserId) {
    let Some(name) = s.users.get(&bot).map(|u| u.name.clone()) else { return };
    let c = skin(ui);
    let loud = s.volume(&name);
    let mut set = None;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        let (symbol, tip) = if loud <= 0.0 { (icon::SPEAKER_X, tr("Hear the music again")) } else { (icon::SPEAKER_HIGH, tr("Silence the music for you")) };
        if theme::icon_button(ui, symbol, tip, c.subtle).clicked() {
            set = Some((if loud <= 0.0 { 1.0 } else { 0.0 }, true));
        }
        let mut percent = loud * 100.0;
        ui.spacing_mut().slider_width = ui.available_width() - 46.0;
        let r = theme::slider(ui, &mut percent, 0.0..=200.0, 5.0).on_hover_text(tr("How loud you hear the music. Only for you. Double-click for normal."));
        if r.double_clicked() {
            set = Some((1.0, true));
        } else if r.changed() || r.drag_stopped() {
            set = Some((percent / 100.0, !r.dragged()));
        }
        ui.label(RichText::new(format!("{percent:.0}%")).size(12.5).color(c.subtle));
    });
    if let Some((v, done)) = set {
        channels_ui::set_volume(s, settings, &name, v, done);
        ui.ctx().request_repaint();
    }
}

fn queue(ui: &mut Ui, player: &mut Player, dj: bool, asks: &mut Vec<Ask>) {
    let Some(m) = player.music.as_ref().filter(|m| !m.songs.is_empty()) else {
        if dj || player.music.is_some() {
            hint(ui, if dj { tr("The queue is empty") } else { tr("Nothing is waiting") });
        }
        return;
    };
    let by: Vec<String> = m.songs.iter().map(|x| if x.artist.is_empty() { trf("Added by {}", &[&x.by]) } else { format!("{} · {}", x.artist, x.by) }).collect();
    let all = m.songs.iter().zip(&by).map(|(x, by)| Row { key: x.id.to_string(), title: &x.title, by, secs: x.secs.unwrap_or(0).into(), now: m.now == Some(x.id) }).collect();
    let id = |key: &str| key.parse::<SongId>().ok();
    match rows(ui, &mut player.held, all, dj, true) {
        Some(Change::Play(key)) => asks.extend(id(&key).map(Ask::Play)),
        Some(Change::Remove(key)) => asks.extend(id(&key).map(Ask::Remove)),
        Some(Change::Shift(key, to)) => {
            let from = m.songs.iter().position(|x| x.id.to_string() == key);
            // In front of which one, seen from where it is now.
            let before = from.and_then(|from| m.songs.get(if to > from { to + 1 } else { to })).map(|x| x.id);
            asks.extend(id(&key).map(|id| Ask::Move { id, before }));
        }
        None => {}
    }
    if dj && m.songs.len() > 1 {
        ui.add_space(6.0);
        let c = skin(ui).subtle;
        ui.vertical_centered(|ui| {
            if ui.add(egui::Button::new(theme::with_icon(icon::BROOM, tr("Clear the queue"), 13.0, c))).clicked() {
                asks.push(Ask::Clear);
            }
        });
    }
}

fn search(ui: &mut Ui, s: &mut Session, asks: &mut Vec<Ask>) {
    let p = &mut s.player;
    let r = theme::icon_field(ui, icon::MAGNIFYING_GLASS, &mut p.query, tr("Song, artist or link"), false);
    if r.changed() {
        p.found = None;
    }
    if !(r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter))) {
        return;
    }
    if let Some(song) = of_link(&p.query) {
        asks.push(Ask::Add { songs: vec![song], now: false });
        p.query.clear();
        p.tab = Tab::Queue;
    } else if !p.query.trim().is_empty() {
        // As the server has it: in one line, with single spaces, and not endless.
        let text: String = p.query.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(100).collect();
        (p.looking, p.found) = (Some(text.clone()), None);
        asks.push(Ask::Find(text));
    }
}

/// What was found, and the audio files that people shared here.
fn add(ui: &mut Ui, s: &mut Session, asks: &mut Vec<Ask>) {
    let mut pick = |ui: &mut Ui, w: &Wanted, by: &str| if let Some(now) = song_row(ui, &w.title, by, w.secs.unwrap_or(0).into()) {
        asks.push(Ask::Add { songs: vec![w.clone()], now });
    };
    let p = &s.player;
    if p.looking.is_some() {
        ui.add_space(18.0);
        ui.vertical_centered(|ui| ui.spinner());
        return;
    }
    match &p.found {
        Some(Err(why)) => _ = theme::notice(ui, icon::WARNING, &problem(why), skin(ui).danger),
        Some(Ok(songs)) if songs.is_empty() => hint(ui, tr("Nothing found. Try another name.")),
        Some(Ok(songs)) => songs.iter().for_each(|w| pick(ui, w, &w.artist)),
        None => {}
    }
    let query = p.query.trim().to_lowercase();
    let link = of_link(&query).is_some();
    let files: Vec<&FileInfo> = s.files.iter().rev().filter(|f| is_audio(&f.name) && (link || f.name.to_lowercase().contains(&query))).collect();
    if link {
        hint(ui, tr("Press Enter to add this link"));
    } else if !files.is_empty() {
        theme::section(ui, tr("Shared on this server"));
        files.into_iter().for_each(|f| pick(ui, &of_file(f), &s.sharer(f)));
    } else if p.found.is_none() {
        hint(ui, if query.is_empty() { tr("Audio files from the chat show up here") } else { tr("Press Enter to search") });
    }
}

/// A song that can be added. A click puts it at the end of the queue, and its button plays it now, for which this returns
/// `Some(true)`.
fn song_row(ui: &mut Ui, title: &str, by: &str, secs: f64) -> Option<bool> {
    // A finger does not hover.
    const TOUCH: bool = cfg!(target_os = "android");
    let c = skin(ui);
    let (r, resp) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 46.0), Sense::click());
    if !ui.is_rect_visible(r) {
        return None;
    }
    let (tip, now) = (tr("Add to the queue"), tr("Play now"));
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, format!("{tip}: {title}")));
    let play = Rect::from_center_size(Pos2::new(r.right() - 48.0, r.center().y), Vec2::splat(30.0));
    let play = ui.interact(play, resp.id.with("now"), Sense::click());
    play.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, format!("{now}: {title}")));
    let over = TOUCH || resp.contains_pointer() || resp.has_focus() || play.has_focus();
    if over && !TOUCH {
        ui.painter().rect_filled(r, CornerRadius::same(theme::ROUND), c.card);
    }
    let mut right = r.right() - 8.0;
    if over {
        if play.hovered() || play.has_focus() {
            ui.painter().rect_filled(play.rect, CornerRadius::same(theme::ROUND), c.hover);
        }
        ui.painter().text(play.rect.center(), Align2::CENTER_CENTER, icon::PLAY, theme::icons(17.0), c.text);
        ui.painter().text(Pos2::new(right - 10.0, r.center().y), Align2::CENTER_CENTER, icon::PLUS, theme::icons(17.0), c.text);
        right = play.rect.left() - 4.0;
    } else if secs > 0.0 {
        ui.painter().text(Pos2::new(right, r.center().y), Align2::RIGHT_CENTER, clock(secs), theme::regular(12.0), c.muted);
        right -= 40.0;
    }
    let x = r.left() + 8.0;
    paint_song(ui, Pos2::new(x, r.center().y), right - x, (title, theme::regular(13.5)), (by, theme::regular(12.0), c.muted), 9.0);
    if play.on_hover_text(now).clicked() {
        return Some(true);
    }
    resp.on_hover_text(tip).clicked().then_some(false)
}

/// Make a list out of what is waiting.
fn keep(ui: &mut Ui, s: &mut Session, asks: &mut Vec<Ask>) {
    let p = &mut s.player;
    if p.music.as_ref().is_none_or(|m| m.songs.is_empty()) {
        return;
    }
    let r = theme::icon_field(ui, icon::PLAYLIST, &mut p.list_name, tr("Save the queue as…"), false);
    if r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) && !p.list_name.trim().is_empty() {
        asks.push(Ask::Keep(std::mem::take(&mut p.list_name)));
    }
}

fn lists(ui: &mut Ui, p: &mut Player, asks: &mut Vec<Ask>) {
    let c = skin(ui);
    if p.shelf.lists.is_empty() {
        let empty = p.music.as_ref().is_none_or(|m| m.songs.is_empty());
        return hint(ui, if empty { tr("Fill the queue to save it as a playlist") } else { tr("No playlists yet") });
    }
    for l in &p.shelf.lists {
        ui.push_id(&l.name, |ui| {
            let (r, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 52.0), Sense::hover());
            tile_of(ui, Rect::from_center_size(Pos2::new(r.left() + 24.0, r.center().y), Vec2::splat(38.0)), Some(&l.name), 19.0);
            let mut child = ui.new_child(egui::UiBuilder::new().max_rect(r).layout(egui::Layout::right_to_left(egui::Align::Center)));
            child.spacing_mut().item_spacing.x = 2.0;
            // The first click only asks.
            if p.dropping.as_ref() == Some(&l.name) {
                if child.button(RichText::new(tr("Really delete?")).size(12.5).color(c.danger)).clicked() {
                    asks.push(Ask::DropList(l.name.clone()));
                    p.dropping = None;
                }
            } else if theme::icon_button(&mut child, icon::TRASH, tr("Delete the playlist"), c.muted).clicked() {
                p.dropping = Some(l.name.clone());
            }
            if theme::icon_button(&mut child, icon::PLAYLIST, tr("Add it to the queue"), c.text).clicked() {
                asks.push(Ask::AddList(l.name.clone()));
                p.tab = Tab::Queue;
            }
            let x = r.left() + 54.0;
            let songs = trf("{} songs", &[&l.songs.to_string()]);
            paint_song(ui, Pos2::new(x, r.center().y), child.min_rect().left() - x - 6.0, (&l.name, theme::semibold(14.0)), (&songs, theme::regular(12.0), c.muted), 9.0);
        });
    }
}

#[cfg(test)]
impl Player {
    /// As if the bot played, with songs waiting. For pictures.
    pub fn pretend(&mut self, bot: UserId, channel: duskhope_client_core::ChannelId, tab: u8) {
        let songs = [("Nightcall", "Kavinsky", 258), ("Midnight City", "M83", 243), ("Breezeblocks", "alt-J", 227), ("یه شب مهتاب", "فرهاد", 251), ("A title that is much too long to fit into the queue", "Somebody with a long name", 199), ("evening mix", "", 0)];
        let song = |(i, (title, artist, secs)): (usize, &(&str, &str, u32))| Song { id: i as u64, title: (*title).into(), artist: (*artist).into(), secs: Some(*secs).filter(|s| *s > 0), by: "Sara".into() };
        let songs: Vec<Song> = songs.iter().enumerate().map(song).collect();
        let list = |name: &str, songs| duskhope_client_core::music::ListInfo { name: name.into(), songs };
        self.told(Some(Music { user: bot, channel, phase: Phase::Paused, now: Some(1), at_ms: 61_000, repeat: Repeat::All, songs: songs.clone(), ..Default::default() }));
        self.shelf = Shelf { lists: vec![list("Friday night", 24), list("آرام", 12), list("Raid", 40)] };
        self.found = Some(Ok(songs.into_iter().take(4).map(|x| Wanted { title: x.title, artist: x.artist, secs: x.secs, source: Source::File(1) }).collect()));
        self.tab = [Tab::Queue, Tab::Add, Tab::Lists][tab as usize];
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_and_files_become_songs() {
        assert_eq!(of_link(" https://example.com/music/My%20Song_1.mp3?x=1.2 ").unwrap().title, "My Song 1");
        for bare in ["https://example.com", "https://example.com/"] {
            assert_eq!(of_link(bare).unwrap().title, tr("Song from a link"), "{bare}");
        }
        assert!(of_link("http://example.com/a.mp3").is_none() && of_link("nightcall").is_none() && of_link("https://a b.c").is_none());
        assert!(is_audio("A.MP3") && is_audio("b.flac") && !is_audio("mp3.txt"));
        let f = FileInfo { id: 7, name: "evening_mix.v2.mp3".into(), size: 1, from: 1, channel: 0 };
        assert_eq!((of_file(&f).title.as_str(), of_file(&f).source), ("evening mix.v2", Source::File(7)));
    }

    fn player(phase: Phase) -> Player {
        let song = |id| Song { id, title: id.to_string(), artist: String::new(), secs: Some(100), by: "a".into() };
        let mut p = Player::default();
        p.told(Some(Music { phase, at_ms: 5000, songs: (1..=4).map(song).collect(), now: Some(1), ..Default::default() }));
        p
    }

    #[test]
    fn shows_at_once_what_the_server_will_do() {
        let mut p = player(Phase::Paused);
        let ids = |p: &Player| p.music.as_ref().unwrap().songs.iter().map(|s| s.id).collect::<Vec<_>>();
        p.expect(&Ask::Move { id: 4, before: Some(1) });
        p.expect(&Ask::Move { id: 1, before: None });
        p.expect(&Ask::Remove(2));
        assert_eq!(ids(&p), [4, 3, 1]);
        p.expect(&Ask::Remove(1));
        assert_eq!(ids(&p).len(), 3, "what plays goes when the server says what comes next");
        assert_eq!(p.at(), 5.0, "paused");
        p.expect(&Ask::Seek { ms: 9000 });
        assert_eq!(p.at(), 9.0);
        let mut p = player(Phase::Playing);
        std::thread::sleep(Duration::from_millis(20));
        assert!(p.at() > 5.01);
        p.expect(&Ask::Pause(true));
        assert!(p.at() > 5.01 && p.music.unwrap().phase == Phase::Paused, "it stays where it was");
    }

    #[test]
    fn a_song_moves_only_when_somebody_moves_it() {
        use egui::{pos2, vec2, Event, PointerButton, RawInput};
        let ctx = egui::Context::default();
        theme::apply(&ctx);
        let mut p = player(Phase::Playing);
        let frame = |p: &mut Player, events: Vec<Event>| {
            let mut asks = Vec::new();
            let input = RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(300.0, 60.0))), events, ..Default::default() };
            let mut out = ctx.run_ui(input, |ui| {
                let song = p.music.as_ref().unwrap().songs[0].clone();
                time(ui, p, Some(&song), Phase::Playing, true, &mut asks);
            });
            out.textures_delta.clear();
            asks
        };
        for _ in 0..20 {
            std::thread::sleep(Duration::from_millis(3));
            assert_eq!(frame(&mut p, vec![]), [], "nobody touched it");
        }
        let y = 20.0;
        let button = |x, pressed| Event::PointerButton { pos: pos2(x, y), button: PointerButton::Primary, pressed, modifiers: Default::default() };
        let mut asks = frame(&mut p, vec![Event::PointerMoved(pos2(100.0, y))]);
        asks.extend(frame(&mut p, vec![button(100.0, true)]));
        for x in [120.0, 140.0, 150.0] {
            asks.extend(frame(&mut p, vec![Event::PointerMoved(pos2(x, y))]));
        }
        assert_eq!(asks, [], "not before it is let go");
        asks.extend(frame(&mut p, vec![button(150.0, false)]));
        asks.extend(frame(&mut p, vec![]));
        assert!(matches!(asks[..], [Ask::Seek { ms: 45_000..=55_000 }]), "{asks:?}");
    }

    /// What the owner of a new server does first, with the real screens at a real server. Needs the server binary (`cargo build -p duskhope-server`
    /// first), and opens audio devices like the app, but plays nothing on them.
    #[test]
    #[ignore]
    fn whoever_has_the_key_is_admin_and_plays_songs() {
        use duskhope_client_core::{Client, Event};
        use egui::{pos2, vec2, RawInput};
        use std::io::{Read, Write};
        struct Server(std::process::Child);
        impl Drop for Server {
            fn drop(&mut self) {
                _ = self.0.kill();
                _ = self.0.wait();
            }
        }
        // Stands in for VoiceTeam, which says that this server has music.
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let home = format!("http://{}", l.local_addr().unwrap());
        std::thread::spawn(move || for mut s in l.incoming().flatten() {
            _ = s.read(&mut [0; 2048]);
            _ = s.write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 2\r\nconnection: close\r\n\r\n{}");
        });
        let dir = std::env::temp_dir().join(format!("duskhope-panel-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::env::set_var("DUSKHOPE_CONFIG_DIR", &dir);
        let at = "127.0.0.1:27933";
        let bin = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/debug/duskhope-server");
        let mut server = std::process::Command::new(bin);
        server.env("DUSKHOPE_MUSIC_HOME", home).args(["--music-key", "good", "--open", "--bind", at]).arg("--files-dir").arg(dir.join("f")).arg("--tls-dir").arg(dir.join("tls"));
        let _server = Server(server.spawn().expect("server binary"));
        while std::net::TcpStream::connect(at).is_err() {
            std::thread::sleep(Duration::from_millis(20));
        }

        // What the server really does, seen by somebody else.
        let guest = Client::connect(at, "Sara", "", None, || {}).unwrap();
        let mut truth: Option<Music> = None;
        let mut s = Session::new(Client::connect(at, "Amir", "", None, || {}).unwrap(), "Test".into(), at.into(), "Amir".into(), Default::default(), None);
        let mut settings = Settings::default();
        let ctx = egui::Context::default();
        let mut site = website::Music::new(ctx.clone());
        theme::apply(&ctx);
        ctx.enable_accesskit();
        let mut labels: std::collections::HashMap<egui::accesskit::NodeId, (String, Pos2)> = Default::default();
        // For so long, as fast as a screen would, and with a click on what has this name. First our account is on the
        // screen, and then the music.
        enum Do<'a> {
            Nothing,
            Click(&'a str),
            Paste(String),
        }
        let mut run = |s: &mut Session, truth: &mut Option<Music>, secs: f32, what: Do| {
            let end = Instant::now() + Duration::from_secs_f32(secs);
            let mut events = match what {
                Do::Nothing => vec![],
                Do::Click(name) => {
                    let pos = labels.values().find(|l| l.0 == name).unwrap_or_else(|| panic!("no {name} in {labels:?}")).1;
                    [true, false].map(|pressed| vec![egui::Event::PointerMoved(pos), egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() }]).into()
                }
                // The box has the cursor after a moment.
                Do::Paste(text) => vec![vec![], vec![], vec![egui::Event::Paste(text)]],
            };
            events.reverse();
            while Instant::now() < end {
                s.pump();
                for e in guest.poll_events() {
                    if let Event::Music(m) = e {
                        *truth = m;
                    }
                }
                if let Some(bot) = s.player.bot() {
                    s.client.set_volumes([(bot, 0.0)].into());
                }
                let input = RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(340.0, 700.0))), events: events.pop().unwrap_or_default(), ..Default::default() };
                let me = s.users[&s.me].clone();
                let mut out = ctx.run_ui(input, |u| {
                    if me.dj {
                        super::ui(u, s, &mut settings, &mut site);
                    } else {
                        crate::manage::account(u, &s.client, &me, &mut s.account, &mut s.key);
                    }
                });
                out.textures_delta.clear();
                labels.clear();
                for (id, node) in out.platform_output.accesskit_update.iter().flat_map(|u| &u.nodes) {
                    if let (Some(name), Some(b)) = (node.label(), node.bounds()) {
                        labels.insert(*id, (name.to_string(), pos2((b.x0 + b.x1) as f32 / 2.0, (b.y0 + b.y1) as f32 / 2.0)));
                    }
                }
                std::thread::sleep(Duration::from_millis(16));
            }
        };
        // A guest with nothing but the key.
        run(&mut s, &mut truth, 1.0, Do::Nothing);
        s.key.opened(true);
        run(&mut s, &mut truth, 0.3, Do::Paste("not the key".into()));
        run(&mut s, &mut truth, 1.0, Do::Click(tr("Use key")));
        assert!(!s.key.accepted() && s.new_secret.is_none() && s.users[&s.me].role == Role::Guest, "no account for a wrong key");
        s.key.opened(true);
        let key = std::fs::read_to_string(dir.join("tls/admin-key")).unwrap();
        run(&mut s, &mut truth, 0.3, Do::Paste(key));
        run(&mut s, &mut truth, 2.0, Do::Click(tr("Use key")));
        assert!(s.key.accepted() && s.users[&s.me].role == Role::Admin);
        let secret = s.new_secret.take().expect("a password to keep");
        assert!(s.client.rights().rename);
        s.client.manage(Manage::Rename("Night Raiders".into()));
        run(&mut s, &mut truth, 1.0, Do::Nothing);
        assert_eq!((s.server_name.as_str(), s.named.as_deref()), ("Night Raiders", Some("Night Raiders")));
        s.client.manage(Manage::SetDj { account: "Amir".into(), on: true });
        // A minute of silence.
        let bytes = 60 * 16_000u32;
        let mut wav = [b"RIFF", &(36 + bytes).to_le_bytes()[..], b"WAVEfmt \x10\0\0\0\x01\0\x01\0", &8000u32.to_le_bytes(), &16_000u32.to_le_bytes(), b"\x02\0\x10\0data", &bytes.to_le_bytes()].concat();
        wav.resize(44 + bytes as usize, 0);
        std::fs::write(dir.join("song.wav"), wav).unwrap();
        let _sent = s.client.upload_file(dir.join("song.wav"), || {});
        run(&mut s, &mut truth, 4.0, Do::Nothing);
        s.client.music(Ask::Add { songs: vec![Wanted { title: "Song".into(), artist: String::new(), secs: None, source: Source::File(1) }], now: false });
        run(&mut s, &mut truth, 5.0, Do::Nothing);

        let refused = |s: &Session| s.chat.values().flatten().filter(|l| l.system && l.text.contains("too fast")).count();
        eprintln!("refused by the server: {}, at {:.1} s by our clock", refused(&s), s.player.at());
        run(&mut s, &mut truth, 1.0, Do::Click(tr("Pause")));
        let m = truth.clone().unwrap();
        eprintln!("after Pause the server says {:?} at {} ms", m.phase, m.at_ms);
        run(&mut s, &mut truth, 1.0, Do::Click(if m.phase == Phase::Paused { tr("Play") } else { tr("Pause") }));
        let then = truth.clone().unwrap();
        eprintln!("after Play it says {:?} at {} ms", then.phase, then.at_ms);
        drop(s);
        std::thread::sleep(Duration::from_millis(300));
        assert!(Client::connect(at, "Amir", "", None, || {}).is_err(), "the name is taken");
        let back = Client::connect(at, "Amir", "", Some(secret.as_str()), || {}).expect("the password that was made");
        let me = back.welcome.user;
        let end = Instant::now() + Duration::from_secs(5);
        while !back.poll_events().any(|e| matches!(e, Event::UserRole { user, role: Role::Admin } if user == me)) {
            assert!(Instant::now() < end, "still the admin");
            std::thread::sleep(Duration::from_millis(10));
        }
        drop(back);
        _ = std::fs::remove_dir_all(&dir);
        assert!(m.phase == Phase::Paused && (4000..6000).contains(&m.at_ms), "{m:?}");
        assert!(then.phase == Phase::Playing && then.at_ms >= m.at_ms, "{then:?}");
    }

    #[test]
    fn only_the_last_search_counts() {
        let mut p = Player { looking: Some("new".into()), ..Default::default() };
        p.found("old", Ok(Vec::new()));
        assert!(p.found.is_none() && p.looking.is_some());
        p.found("new", Err("no".into()));
        assert!(p.found.is_some() && p.looking.is_none());
    }
}
