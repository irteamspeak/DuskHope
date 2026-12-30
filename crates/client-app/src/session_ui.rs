//! The screen shown while connected. In a window: the channels on the left, our own large and orange beside them
//! with the chat below. On a phone our channel is on top, and below it the other channels or the chat. Only what is
//! visible is laid out, and nothing here asks for repaints unless something on screen is moving, so an idle window
//! costs nothing.

use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use duskhope_client_core::{FileInfo, ServerKind, TlsTrust};
use eframe::egui::{self, Align2, Color32, CornerRadius, Frame, Margin, Pos2, Rect, Response, RichText, Sense, Ui, UiBuilder, Vec2};
use egui_phosphor::regular as icon;

use crate::{
    channels_ui::{self, Crowd},
    chat_ui,
    human,
    i18n::{problem, tr, trf},
    manage, search_ui,
    music::{is_bot, Here, Music},
    files::{self, Chosen},
    devices::Devices,
    settings::{self, Section},
    server_faces::ServerFaces,
    session::{Question, Session, SAVED},
    sounds::{Ask, Sounds},
    store::Settings,
    theme::{self, base, slate, Block, CORAL, HEADER, INK, SURFACE},
    server_info,
    update::Updates,
    video_ui,
    voice_ui::{self, Tools},
    wake_app,
};

/// How long the button says that the invite link was copied.
const COPIED: Duration = Duration::from_secs(2);

/// Below this other screens are laid out for a phone.
pub const NARROW: f32 = 600.0;
/// Below this the one for a call is, too.
const PHONE: f32 = 720.0;
/// From here on a docked panel fits beside the chat. Below, it takes its place.
const ALL_THREE: f32 = 1180.0;
const DOCK: f32 = 340.0;
/// Between the parts of the screen, and around them.
const GAP: f32 = 12.0;

#[derive(PartialEq, Clone, Copy, Debug)]
pub enum Dock {
    Sounds,
    Music,
}

impl Dock {
    fn name(self) -> &'static str {
        match self {
            Self::Sounds => "sounds dock",
            Self::Music => "music dock",
        }
    }
}

/// Which of them are open. The one that was opened last is at the end.
#[derive(Default)]
pub struct Docks(Vec<Dock>);

impl Docks {
    pub fn has(&self, d: Dock) -> bool {
        self.0.contains(&d)
    }

    pub fn open(&mut self, d: Dock) {
        self.close(d);
        self.0.push(d);
    }

    pub fn close(&mut self, d: Dock) {
        self.0.retain(|o| *o != d);
    }

    pub fn clear(&mut self) {
        self.0.clear();
    }

    fn switch(&mut self, d: Dock) {
        if self.has(d) { self.close(d) } else { self.open(d) }
    }
}

/// Where the open panels go in `r`, in the order they are in there: the sounds are always first. Each gets half, one
/// above the other, or beside it where that would be too low. Where neither fits, only the newest is there.
fn halves(open: &[Dock], r: Rect) -> Vec<(Dock, Rect)> {
    const LOW: f32 = 280.0;
    const THIN: f32 = 300.0;
    let Some(newest) = open.last() else { return Vec::new() };
    let half = (r.size() - Vec2::splat(GAP)) * 0.5;
    if open.len() < 2 || (half.y < LOW && half.x < THIN) {
        return vec![(*newest, r)];
    }
    let (first, second) = if half.y >= LOW { (r.with_max_y(r.top() + half.y), r.with_min_y(r.bottom() - half.y)) } else { (r.with_max_x(r.left() + half.x), r.with_min_x(r.right() - half.x)) };
    vec![(Dock::Sounds, first), (Dock::Music, second)]
}

/// Panels that outlive a connection.
pub struct Panels {
    pub dock: Docks,
    /// On a phone: show the chat, not the channels.
    pub chat: bool,
    pub sounds: Sounds,
    pub music: Music,
    pub settings: Settings,
    /// Settings were changed, but not saved yet.
    pub unsaved: bool,
    /// The user wants the saved chats deleted.
    pub forget_chats: bool,
    /// Whether others see our drawn face here.
    pub avatar: crate::avatar_ui::Place,
    /// It is to replace the picture that we have here.
    pub replace: bool,
    /// The face that is being made, until it is saved.
    pub draft: Option<Option<crate::avatar::Avatar>>,
    /// The settings were about to be closed with one that is not saved.
    pub leaving: bool,
    /// The settings are open, at this section.
    pub page: Option<Section>,
    /// The one that was open the last time.
    pub last_page: Section,
    pub devices: Devices,
    /// This key is being chosen: waiting for it, and what was wrong with the last one.
    pub choosing: Option<(crate::hotkeys::Voice, Option<&'static str>)>,
}

impl Panels {
    /// Go back one step on a narrow screen. False when already at the channels.
    #[cfg_attr(not(target_os = "android"), allow(dead_code))]
    pub fn back(&mut self, s: &mut Session) -> bool {
        if self.page.is_none() && s.video.full() {
            return s.video.back();
        }
        if self.page.take().is_some() || s.viewing.take().is_some() || s.reply.take().is_some() || s.ask.take().is_some() || self.dock.0.pop().is_some() {
            return true;
        }
        if s.search.open {
            s.search.close();
            return true;
        }
        if s.view.finding {
            s.view.search(false);
            return true;
        }
        if !(self.chat && s.talk.is_some()) && s.video.back() {
            return true;
        }
        // Both: a private chat is open and in front.
        let talk = s.talk.take().is_some();
        std::mem::take(&mut self.chat) || talk
    }
}

/// Whether this panel is so low that it has to do with less, like one of two.
pub fn low(panel: &Ui) -> bool {
    panel.max_rect().height() < 400.0
}

/// Title row of a docked panel. `buttons` go on the right, starting from the edge.
pub fn dock_header(ui: &mut Ui, title: &str, buttons: impl FnOnce(&mut Ui)) {
    let high = if low(ui) { 44.0 } else { HEADER };
    let (rect, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), high), Sense::hover());
    theme::paint_line(ui, Pos2::new(rect.left() + 14.0, rect.center().y), title, theme::semibold(18.0), base().text, rect.width() - 130.0);
    theme::hline(ui, rect.x_range(), rect.bottom() - 0.5);
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(rect.shrink2(egui::vec2(10.0, 0.0))).layout(egui::Layout::right_to_left(egui::Align::Center)));
    child.spacing_mut().item_spacing.x = 2.0;
    buttons(&mut child);
    ui.add_space(2.0);
}

fn dock(ui: &mut Ui, s: &mut Session, panels: &mut Panels, dock: Dock) {
    // The screen around it has none.
    ui.spacing_mut().item_spacing = Vec2::splat(8.0);
    let close = match dock {
        Dock::Sounds => match panels.sounds.ui(ui, &s.client) {
            Some(Ask::Pick) => {
                files::sounds(ui.ctx());
                false
            }
            Some(Ask::Close) => true,
            None => false,
        },
        Dock::Music => {
            // The owner has the same panel as on TeamSpeak. DJs have a better one.
            let dusk = s.client.kind == ServerKind::Dusk;
            let dj = dusk && s.users.get(&s.me).is_some_and(|u| u.dj);
            let names = |id| s.channels.iter().find(|c| c.id == id).map_or_else(String::new, |c| c.name.clone());
            let channel = s.my_channel();
            let bot_here = s.users.values().any(|u| u.channel == channel && is_bot(&u.name));
            let here = Here { client: &s.client, address: &s.address, channel, channel_name: &names(channel), names: &names, bot_here };
            if dj || (dusk && !panels.music.ready(&here)) {
                crate::player::ui(ui, s, &mut panels.settings, &mut panels.music)
            } else {
                panels.music.ui(ui, &here)
            }
        }
    };
    if close {
        panels.dock.close(dock);
    }
}

/// The open panels in `r`, each on a surface of its own.
fn docks(ui: &mut Ui, s: &mut Session, panels: &mut Panels, open: &[Dock], r: Rect) {
    for (d, r) in halves(open, r) {
        ui.painter().rect_filled(r, CornerRadius::same(SURFACE), base().panel);
        let ui = &mut part(ui, d.name(), r);
        slate().wear(ui);
        dock(ui, s, panels, d);
    }
}

/// Draw the session. Returns true when the user wants to leave.
pub fn show(ui: &mut Ui, s: &mut Session, panels: &mut Panels, updates: &Arc<Updates>, faces: &ServerFaces) -> bool {
    let ctx = ui.ctx().clone();
    s.faces.poll(&ctx, &s.client, s.users.get(&s.me).map_or(&[], |u| &u.groups));
    if panels.page.is_none() && search_ui::keys(&ctx, s) {
        show_chat(ui, panels);
    }
    question(&ctx, s, faces);
    chat_ui::viewer(&ctx, s);
    for c in files::take() {
        let ctx = ctx.clone();
        let wake = move || wake_app(&ctx);
        match c {
            Chosen::Upload(path) => s.upload(path, wake),
            Chosen::Save(file, to) => s.download(file, to, wake),
            Chosen::Sounds(paths) => panels.sounds.add(paths),
            Chosen::Picture(what, path) => s.set_picture(&what, path, wake),
        }
    }
    drop_files(&ctx, s, panels);
    let typed = s.talk.map_or(&s.input, |i| &s.talks[i].input);
    let ptt = voice_ui::holds(s) && talk_key(&ctx, writes(&ctx, chat_ui::field(s.talk), typed));
    s.client.set_ptt(ptt);
    if panels.page.is_some() {
        settings::show(ui, panels, Some(&s.client), updates);
        return false;
    }
    if video_ui::begin(ui, s) {
        return false;
    }

    let all = ui.max_rect();
    ui.painter().rect_filled(all, CornerRadius::ZERO, base().bg);
    let screen = &mut part(ui, "connected", all);
    base().wear(screen);
    screen.spacing_mut().item_spacing = Vec2::ZERO;
    let open: Vec<Dock> = panels.dock.0.iter().copied().filter(|d| *d != Dock::Music || has_music(s)).collect();
    // A phone has room for one.
    if all.width() < PHONE { phone(screen, s, panels, updates, open.last().copied(), all) } else { window(screen, s, panels, updates, &open, all) }
}

/// Whether a key now belongs to a text. The message box has the focus again after every message, so an empty one doesn't count.
fn writes(ctx: &egui::Context, message: egui::Id, typed: &str) -> bool {
    if ctx.memory(|m| m.has_focus(message)) { !typed.is_empty() } else { ctx.text_edit_focused() }
}

/// Push-to-talk: whether ` (backtick) is held, wherever the focus is. One that is part of a text is only written, and one
/// that talks is not written.
fn talk_key(ctx: &egui::Context, writes: bool) -> bool {
    let id = egui::Id::unique("talk key");
    let held = ctx.data(|d| d.get_temp(id)).unwrap_or(false);
    let talks = ctx.input_mut(|i| {
        if !i.key_down(egui::Key::Backtick) || (writes && !held) {
            return false;
        }
        // What the key writes comes right behind it, also when it repeats. On another keyboard layout it is another character.
        let mut ours = false;
        i.events.retain(|e| {
            let written = ours && matches!(e, egui::Event::Text(_));
            ours = matches!(e, egui::Event::Key { key: egui::Key::Backtick, pressed: true, .. });
            !written
        });
        true
    });
    ctx.data_mut(|d| d.insert_temp(id, talks));
    talks
}

/// Whether there can be a music bot: that of VoiceTeam on TeamSpeak, or the server's own.
fn has_music(s: &Session) -> bool {
    s.client.kind == ServerKind::TeamSpeak || s.player.there()
}

/// A part of the screen, which is not to be drawn outside of.
fn part(ui: &mut Ui, name: &str, r: Rect) -> Ui {
    let mut part = ui.new_child(UiBuilder::new().id_salt(name).max_rect(r));
    part.set_clip_rect(r.intersect(ui.clip_rect()));
    part
}

// ───────────────────────── in a window ─────────────────────────

fn window(ui: &mut Ui, s: &mut Session, panels: &mut Panels, updates: &Updates, open: &[Dock], all: Rect) -> bool {
    let area = all.shrink(GAP);
    let side = area.with_max_x(area.left() + (area.width() * 0.28).clamp(236.0, 296.0).round());
    let mut main = area.with_min_x(side.right() + GAP);
    let mut below = !open.is_empty();
    if below && all.width() >= ALL_THREE {
        let r = main.with_min_x(main.right() - DOCK);
        main.max.x = r.left() - GAP;
        docks(ui, s, panels, open, r);
        below = false;
    }
    let mut chat = sidebar(&mut part(ui, "sidebar", side), s, panels, updates, side);
    let mut leave = false;
    // A low window may only have room for what is being written.
    if main.height() >= 300.0 {
        let (used, left, talk) = ours(ui, s, panels, main, below);
        main.min.y += used + GAP;
        (leave, chat) = (left, chat || talk);
    }
    let rest = &mut part(ui, "rest", main);
    voice_ui::cards(rest, s, Margin { bottom: GAP as i8, ..Margin::ZERO });
    video_ui::above(rest, s, Margin { bottom: GAP as i8, ..Margin::ZERO });
    let r = rest.available_rect_before_wrap();
    if below {
        docks(rest, s, panels, open, r);
    } else {
        rest.painter().rect_filled(r, CornerRadius::same(SURFACE), base().panel);
        let ui = &mut part(rest, "chat", r);
        slate().wear(ui);
        chat_column(ui, s, false);
    }
    if chat {
        show_chat(ui, panels);
        ui.ctx().request_repaint();
    }
    leave
}

/// The server, its channels, and below them what belongs to the app. Returns true when a private chat was opened.
fn sidebar(ui: &mut Ui, s: &mut Session, panels: &mut Panels, updates: &Updates, r: Rect) -> bool {
    const ROUND: f32 = 48.0;
    let place = Rect::from_center_size(Pos2::new(r.right() - 20.0, r.top() + 28.0), Vec2::splat(40.0));
    let copied = s.invited.is_some_and(|t| t.elapsed() < COPIED);
    let (name, symbol, fill, ink) = if copied { (tr("Invite link copied"), icon::CHECK, base().text, base().bg) } else { (tr("Copy an invite link to this channel"), icon::USER_PLUS, base().bg, base().subtle) };
    if (Block { icon: Some(symbol), text: "", name, fill, ink, size: 15.0 }).show(ui, place, ui.scope_id().with("invite")).clicked() {
        invite(ui, s);
    }
    about(ui, s, Rect::from_min_max(r.min + egui::vec2(16.0, 4.0), Pos2::new(place.left() - 6.0, r.top() + 52.0)));

    let foot = r.with_min_y(r.bottom() - ROUND);
    let mut top = r.top() + 62.0;
    // The channels need the room more.
    if s.banner.is_some() && r.height() >= 520.0 {
        let place = Rect::from_min_size(Pos2::new(r.left(), top), egui::vec2(r.width(), (r.width() / 3.0).round()));
        if server_info::banner(ui, s, place) {
            s.ask(Question::Server);
        }
        top = place.bottom() + GAP;
    }
    if s.view.finding {
        find_field(ui, s, Rect::from_min_size(Pos2::new(r.left(), top), egui::vec2(r.width(), 44.0)));
        top += 52.0;
    }
    let end = newer(ui, panels, updates, foot.with_max_y(foot.top() - GAP));
    let list = Rect::from_min_max(Pos2::new(r.left(), top), Pos2::new(r.right(), end));
    let chat = channels_ui::list(&mut part(ui, "channels", list), s, &mut panels.settings, false);

    let mut x = foot.right();
    let mut place = || {
        x -= ROUND;
        let r = Rect::from_min_size(Pos2::new(x, foot.top()), Vec2::splat(ROUND));
        x -= 8.0;
        r
    };
    let grey = |icon, name, on: bool| Block { icon: Some(icon), text: "", name, fill: if on { base().text } else { base().panel }, ink: if on { base().bg } else { base().text }, size: 15.0 };
    if grey(icon::SLIDERS_HORIZONTAL, tr("Settings"), false).show(ui, place(), ui.scope_id().with("settings")).clicked() {
        settings::open(ui.ctx(), panels);
    }
    let mut people = false;
    if s.client.kind == ServerKind::TeamSpeak {
        let b = grey(icon::KEY, tr("Admin key"), false).show(ui, place(), ui.scope_id().with("key"));
        people = crate::key::button(ui, &b, &s.client, &mut s.key);
    } else if let Some(me) = s.users.get(&s.me).filter(|_| s.client.supports_accounts()) {
        let b = grey(icon::USER, tr("Account"), false).show(ui, place(), ui.scope_id().with("account"));
        people = manage::account_button(ui, &b, &s.client, me, &mut s.account, &mut s.key);
    }
    if has_music(s) {
        let on = panels.dock.has(Dock::Music);
        if grey(icon::MUSIC_NOTES, tr("Music"), on).show(ui, place(), ui.scope_id().with("music")).clicked() {
            panels.dock.switch(Dock::Music);
        }
    }
    let on = panels.dock.has(Dock::Sounds);
    let sounds = Block { text: tr("Sounds"), name: tr("Soundboard"), ..grey(icon::CONFETTI, "", on) };
    if sounds.show(ui, foot.with_max_x(x), ui.scope_id().with("sounds")).clicked() {
        panels.dock.switch(Dock::Sounds);
    }
    if people {
        manage::start(s, Question::People);
    }
    chat
}

/// That there is a newer version, at the bottom of `r`. Returns where the room above it ends.
fn newer(ui: &Ui, panels: &mut Panels, updates: &Updates, r: Rect) -> f32 {
    let Some((text, true)) = updates.offer() else { return r.bottom() };
    let r = Rect::from_min_max(Pos2::new(r.left(), r.bottom() - 44.0), r.max);
    let b = Block { icon: Some(icon::ARROW_CIRCLE_UP), text: &text, name: &text, fill: base().panel, ink: base().accent, size: 13.5 };
    // Not done right here, as it may interrupt the call: the page says so.
    if b.show(ui, r, ui.scope_id().with("newer")).clicked() {
        panels.last_page = Section::About;
        settings::open(ui.ctx(), panels);
    }
    r.top() - 8.0
}

/// Our channel, at the top of `main`: its name, our own buttons, and everybody in it. Returns how high it is, whether
/// to leave the server, and whether a private chat was opened. A panel below (`docked`) needs more room than the chat.
fn ours(ui: &mut Ui, s: &mut Session, panels: &mut Panels, main: Rect, docked: bool) -> (f32, bool, bool) {
    let low = main.height() < 560.0;
    let (tall, pad, size) = if low { (44.0, 16.0, 26.0) } else { (52.0, 24.0, 38.0) };
    let area = main.shrink2(egui::vec2(pad, pad));
    let left = area.left() + 6.0;
    // The name needs some of the row, or gets one for itself.
    let title = theme::line(ui, &our_name(s), theme::display(size), INK, area.width() - 60.0).size().x + 60.0;
    let mut tools = Tools::new(ui, s, tall, area.width() - title.min(area.width() * 0.4) - GAP);
    let beside = area.width() - tools.width() - GAP >= 150.0;
    if !beside {
        tools = Tools::new(ui, s, tall, area.width());
    }
    let mut y = area.top() + if beside { 0.0 } else { size * 1.3 + 8.0 };
    let buttons = Pos2::new(if beside { area.right() - tools.width() } else { left }, y);
    let row = if beside { Rect::from_min_max(Pos2::new(left, area.top()), Pos2::new(buttons.x - GAP, area.top() + tall)) } else { Rect::from_min_size(Pos2::new(left, area.top()), egui::vec2(area.width() - 6.0, size * 1.3)) };
    y += tall + if low { 14.0 } else { 24.0 };
    let hold = voice_ui::holds(s).then(|| {
        let r = Rect::from_min_size(Pos2::new(area.left(), y), egui::vec2(area.width(), 44.0));
        y += 44.0 + if low { 12.0 } else { 20.0 };
        r
    });
    let n = channels_ui::here(s);
    let crowd = Crowd::of(n, area.right() - left, if low || docked || n > 14 { 56.0 } else { 88.0 }, false);
    // The chat needs some room, too.
    let high = if low && docked { 0.0 } else { crowd.within(if docked { 0.0 } else { (main.bottom() - 250.0 - y - pad).min(260.0) }) };
    if high == 0.0 {
        y -= 14.0;
    }
    let faces = Rect::from_min_size(Pos2::new(left, y), egui::vec2(area.right() - left, high));
    let whole = main.with_max_y(faces.bottom() + pad);

    ui.painter().rect_filled(whole, CornerRadius::same(SURFACE), CORAL.bg);
    let ui = &mut part(ui, "ours", whole);
    CORAL.wear(ui);
    our_title(ui, s, panels, row, size);
    let leave = tools.show(ui, s, panels, buttons);
    if let Some(r) = hold {
        voice_ui::push_to_talk(ui, s, r);
    }
    let chat = high > 0.0 && channels_ui::faces(ui, s, &mut panels.settings, faces, &crowd);
    (whole.height(), leave, chat)
}

fn our_name(s: &Session) -> String {
    let ours = s.my_channel();
    s.channels.iter().find(|c| c.id == ours).map_or_else(String::new, |c| c.name.clone())
}

/// The name of our channel, with what belongs to it.
fn our_title(ui: &mut Ui, s: &mut Session, panels: &mut Panels, r: Rect, size: f32) {
    let ours = s.my_channel();
    let Some(ch) = s.channels.iter().find(|c| c.id == ours) else { return };
    let (name, locked, icon) = (ch.name.clone(), ch.locked, ch.icon);
    let y = r.center().y;
    let mut x = theme::paint_line(ui, r.left_center(), &name, theme::display(size), INK, r.width() - 40.0 - if locked { 28.0 } else { 0.0 });
    let label = ui.interact(r.with_max_x(x), ui.scope_id().with("our channel"), Sense::hover());
    label.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Heading, true, trf("You are here, {}", &[&name])));
    if locked {
        theme::paint_icon(ui, Pos2::new(x + 18.0, y + 2.0), icon::LOCK_SIMPLE, 20.0, INK);
        x += 30.0;
    }
    if channels_ui::our_menu(ui, s, &mut panels.settings, Rect::from_center_size(Pos2::new(x + 22.0, y + 2.0), Vec2::splat(36.0))) {
        x += 40.0;
    }
    s.faces.behind(ui, icon, x + 8.0, r.right(), y + 2.0);
}

// ───────────────────────── on a phone ─────────────────────────

fn phone(ui: &mut Ui, s: &mut Session, panels: &mut Panels, updates: &Updates, open: Option<Dock>, all: Rect) -> bool {
    let (mut leave, mut chat) = (false, false);
    // With a keyboard, or on its side.
    let low = all.height() < 520.0;
    let inside = panels.chat || open.is_some();
    let area = all.shrink2(egui::vec2(16.0, 12.0));
    let left = all.left() + 24.0;
    let crowd = Crowd::of(channels_ui::here(s), area.right() - left, 64.0, true);
    let name = area.top() + 44.0 + 14.0;
    let faces = Rect::from_min_size(Pos2::new(left, name + 44.0 + 16.0), egui::vec2(area.right() - left, crowd.within(all.height() * 0.28)));
    let top = if inside { all.top() + if low { 60.0 } else { 72.0 } } else { faces.bottom() + 20.0 };
    theme::paint_top(ui, all.with_max_y(top));
    {
        let ui = &mut part(ui, "ours", all.with_max_y(top));
        CORAL.wear(ui);
        if inside {
            inside_top(ui, s, panels, open, all.with_max_y(top).shrink2(egui::vec2(16.0, 0.0)));
        } else {
            let more = Rect::from_min_size(Pos2::new(area.right() - 44.0, area.top()), Vec2::splat(44.0));
            let b = Block { icon: Some(icon::DOTS_THREE), text: "", name: tr("More"), fill: CORAL.panel, ink: INK, size: 15.0 };
            let b = b.show(ui, more, ui.scope_id().with("more"));
            more_menu(ui, s, panels, &b);
            let word = Block { icon: None, text: tr("Leave"), name: tr("Leave this server"), fill: CORAL.panel, ink: INK, size: 15.0 };
            let r = Rect::from_min_max(Pos2::new(more.left() - 8.0 - word.width(ui) - 36.0, more.top()), more.left_bottom() - egui::vec2(8.0, 0.0));
            leave = word.show(ui, r, ui.scope_id().with("leave")).clicked();
            about(ui, s, Rect::from_min_max(Pos2::new(left, more.top() - 2.0), Pos2::new(r.left() - 8.0, more.bottom() + 2.0)));
            our_title(ui, s, panels, Rect::from_min_size(Pos2::new(left, name), egui::vec2(area.right() - left, 44.0)), 36.0);
            chat = channels_ui::faces(ui, s, &mut panels.settings, faces, &crowd);
        }
    }

    let sheet = all.with_min_y(top);
    ui.painter().rect_filled(sheet, CornerRadius { nw: SURFACE, ne: SURFACE, sw: 0, se: 0 }, if inside { theme::sheet().bg } else { base().bg });
    if let Some(d) = open {
        theme::sheet().wear(ui);
        let mut place = sheet;
        if has_music(s) {
            // The way to the other one, which is only a tap away.
            let r = Rect::from_min_size(sheet.min + egui::vec2(16.0, 14.0), egui::vec2(sheet.width() - 32.0, 34.0));
            let mut to = d;
            theme::segmented(&mut part(ui, "which dock", r), &mut to, &[(Dock::Sounds, tr("Soundboard")), (Dock::Music, tr("Music"))]);
            if to != d {
                panels.dock.open(to);
                ui.ctx().request_repaint();
            }
            place.min.y = r.bottom() + 2.0;
        }
        dock(&mut part(ui, d.name(), place), s, panels, d);
    } else if panels.chat {
        theme::sheet().wear(ui);
        chat_column(&mut part(ui, "chat", sheet), s, true);
    } else {
        const BUTTON: f32 = 56.0;
        let foot = Rect::from_min_max(Pos2::new(area.left(), all.bottom() - 16.0 - BUTTON), Pos2::new(area.right(), all.bottom() - 16.0));
        let mut end = foot.top() - 8.0;
        if voice_ui::holds(s) {
            let r = Rect::from_min_max(Pos2::new(foot.left(), end - 52.0), Pos2::new(foot.right(), end));
            voice_ui::push_to_talk(ui, s, r);
            end = r.top() - 8.0;
        }
        end = newer(ui, panels, updates, foot.with_max_y(end));
        let mut place = foot;
        let mut next = |wide: f32| {
            let r = place.with_min_x(place.right() - wide);
            place.max.x = r.left() - 8.0;
            r
        };
        let r = next(BUTTON);
        let n = unread(s) + s.not_read();
        let text = if n > 0 { format!("{} · {}", tr("Chat"), trf("{} new", &[&n.to_string()])) } else { tr("Chat").to_string() };
        let b = Block { icon: Some(icon::CHAT_CIRCLE), text: "", name: &text, fill: base().panel, ink: base().text, size: 15.0 };
        chat |= b.show(ui, r, ui.scope_id().with("chat")).clicked();
        badge(ui, r.right_top() + egui::vec2(-7.0, 8.0), n);
        let r = next(BUTTON + voice_ui::arrow(BUTTON));
        voice_ui::Do::Deafen.show(ui, s, panels, r);
        voice_ui::Do::Mute.show(ui, s, panels, place);

        let list = &mut part(ui, "list", Rect::from_min_max(sheet.min, Pos2::new(sheet.right(), end)));
        list.add_space(12.0);
        if s.view.finding {
            let (r, _) = list.allocate_exact_size(egui::vec2(sheet.width(), 56.0), Sense::hover());
            find_field(list, s, Rect::from_min_size(r.min + egui::vec2(16.0, 2.0), egui::vec2(r.width() - 32.0, 48.0)));
        }
        let margin = Margin { left: 16, right: 16, top: 0, bottom: 10 };
        voice_ui::cards(list, s, margin);
        video_ui::above(list, s, margin);
        let r = list.available_rect_before_wrap();
        chat |= channels_ui::list(&mut part(list, "channels", r.shrink2(egui::vec2(8.0, 0.0))), s, &mut panels.settings, true);
    }
    if chat {
        show_chat(ui, panels);
        ui.ctx().request_repaint();
    }
    leave
}

/// Above the chat or a panel on a phone: the way back, where we are, and our voice.
fn inside_top(ui: &mut Ui, s: &mut Session, panels: &mut Panels, open: Option<Dock>, r: Rect) {
    const TALL: f32 = 44.0;
    let y = r.center().y;
    let back = Rect::from_center_size(Pos2::new(r.left() + TALL * 0.5, y), Vec2::splat(TALL));
    let b = Block { icon: Some(icon::ARROW_LEFT), text: "", name: tr("Back"), fill: CORAL.panel, ink: INK, size: 15.0 };
    if b.show(ui, back, ui.scope_id().with("back")).clicked() {
        if open.is_some() {
            panels.dock.clear();
        } else {
            panels.chat = false;
        }
        ui.ctx().request_repaint();
    }
    let words = [tr("Mute"), tr("Unmute")].map(|text| Block { icon: Some(icon::MICROPHONE), text, name: "", fill: INK, ink: INK, size: 15.5 }.width(ui));
    let wide = words[0].max(words[1]) + 36.0 + voice_ui::arrow(TALL);
    let mute = Rect::from_center_size(Pos2::new(r.right() - wide * 0.5, y), egui::vec2(wide, TALL));
    // Whoever has to hold a button needs it here, too.
    let mute = if voice_ui::holds(s) && !s.client.muted() {
        let hold = mute.with_min_x(mute.right() - wide.max(148.0));
        voice_ui::push_to_talk(ui, s, hold);
        hold
    } else {
        voice_ui::Do::Mute.show(ui, s, panels, mute);
        mute
    };
    let (x, room) = (back.right() + 12.0, mute.left() - back.right() - 24.0);
    let talking = channels_ui::talkers(s);
    let below = match (s.talk, talking.as_slice()) {
        (Some(_), _) if open.is_none() => tr("Private").to_string(),
        (_, []) => tr("Nobody is talking").to_string(),
        (_, [one]) => trf("{} is talking", &[one]),
        (_, more) => trf("{} are talking", &[&more.join(", ")]),
    };
    let title = s.talk.filter(|_| open.is_none()).map_or_else(|| our_name(s), |i| s.talks[i].name.clone());
    theme::paint_line(ui, Pos2::new(x, y - 9.0), &title, theme::semibold(18.0), INK, room);
    theme::paint_line(ui, Pos2::new(x, y + 11.0), &below, theme::regular(13.5), INK, room);
}

/// Everything else, on a phone.
fn more_menu(ui: &mut Ui, s: &mut Session, panels: &mut Panels, button: &Response) {
    #[derive(Clone, Copy, PartialEq)]
    enum More {
        Share(duskhope_client_core::VideoKind),
        Dock(Dock),
        Find,
        Invite,
        Me,
        Settings,
    }
    // The menu may show the account or key in its place.
    let me_id = egui::Id::unique("more about me");
    if button.clicked() {
        ui.data_mut(|d| d.remove::<bool>(me_id));
    }
    let (teamspeak, music) = (s.client.kind == ServerKind::TeamSpeak, has_music(s));
    let (mut picked, mut people) = (None, false);
    let popup = egui::Popup::menu(button).close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside).align(egui::RectAlign::BOTTOM_END).width(340.0).frame(theme::menu_frame());
    let open = popup.show(|ui| {
        base().wear(ui);
        if ui.data(|d| d.get_temp::<bool>(me_id)).is_some() {
            if teamspeak {
                people = crate::key::popup(ui, &s.client, &mut s.key);
            } else if let Some(me) = s.users.get(&s.me) {
                people = manage::account(ui, &s.client, me, &mut s.account, &mut s.key);
            }
            return;
        }
        let wide = (ui.ctx().content_rect().width() - 56.0).min(304.0);
        ui.set_width(wide);
        ui.spacing_mut().item_spacing.y = 0.0;
        let mut all: Vec<(&str, &str, More)> = video_ui::kinds(s)
            .into_iter()
            .map(|k| {
                let camera = k == duskhope_client_core::VideoKind::Camera;
                let text = match (camera, video_ui::shares(s, k)) {
                    (true, false) => tr("Turn your camera on"),
                    (true, true) => tr("Turn the camera off"),
                    (false, false) => tr("Share your screen"),
                    (false, true) => tr("Stop sharing"),
                };
                (video_ui::symbol(k), text, More::Share(k))
            })
            .collect();
        all.push((icon::CONFETTI, tr("Soundboard"), More::Dock(Dock::Sounds)));
        if music {
            all.push((icon::MUSIC_NOTES, tr("Music"), More::Dock(Dock::Music)));
        }
        all.push((icon::MAGNIFYING_GLASS, tr("Find a channel or person"), More::Find));
        all.push((icon::USER_PLUS, tr("Copy an invite link to this channel"), More::Invite));
        if teamspeak {
            all.push((icon::KEY, tr("Admin key"), More::Me));
        } else if s.client.supports_accounts() {
            all.push((icon::USER, tr("Account"), More::Me));
        }
        all.push((icon::SLIDERS_HORIZONTAL, tr("Settings"), More::Settings));
        for (symbol, text, what) in all {
            let (r, resp) = ui.allocate_exact_size(egui::vec2(wide, 46.0), Sense::click());
            resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, text));
            if resp.hovered() || resp.has_focus() {
                ui.painter().rect_filled(r, CornerRadius::same(theme::ROUND), base().card);
            }
            theme::paint_icon(ui, Pos2::new(r.left() + 20.0, r.center().y), symbol, 20.0, base().subtle);
            theme::paint_line(ui, Pos2::new(r.left() + 42.0, r.center().y), text, theme::regular(15.0), base().text, r.width() - 48.0);
            if resp.clicked() {
                picked = Some(what);
                if what != More::Me {
                    ui.close();
                }
            }
        }
    });
    if open.is_none() && ui.data_mut(|d| d.remove_temp::<bool>(me_id)).is_some() {
        manage::forget(ui, &mut s.account, &mut s.key);
    }
    match picked {
        Some(More::Share(kind)) => video_ui::switch(ui.ctx(), s, kind),
        Some(More::Dock(d)) => panels.dock.open(d),
        Some(More::Find) => {
            s.view.search(true);
            ui.memory_mut(|m| m.request_focus(find_id()));
        }
        Some(More::Invite) => invite(ui, s),
        Some(More::Me) => {
            manage::opened(s);
            ui.data_mut(|d| d.insert_temp(me_id, true));
        }
        Some(More::Settings) => settings::open(ui.ctx(), panels),
        None => {}
    }
    if people {
        manage::start(s, Question::People);
    }
    if picked.is_some() || people {
        ui.ctx().request_repaint();
    }
}

/// Bring the chat to the front, where something else is in its place.
fn show_chat(ui: &Ui, panels: &mut Panels) {
    panels.chat = true;
    if ui.max_rect().width() < ALL_THREE {
        panels.dock.clear();
    }
}

/// Files dragged into the window are shared in our channel. The soundboard takes them itself when it is open.
fn drop_files(ctx: &egui::Context, s: &mut Session, panels: &Panels) {
    if s.talk.is_some() || panels.page.is_some() || panels.dock.has(Dock::Sounds) {
        return;
    }
    let (hovers, dropped) = ctx.input(|i| (!i.raw.hovered_files.is_empty(), i.raw.dropped_files.iter().map(|f| f.path().to_path_buf()).collect::<Vec<_>>()));
    for path in dropped {
        let ctx = ctx.clone();
        s.upload(path, move || wake_app(&ctx));
    }
    if hovers {
        let paint = ctx.layer_painter(egui::LayerId::new(egui::Order::Foreground, egui::Id::unique("drop files")));
        let all = ctx.content_rect();
        paint.rect_filled(all, CornerRadius::ZERO, base().bg.gamma_multiply(0.9));
        paint.text(all.center() - egui::vec2(0.0, 22.0), Align2::CENTER_CENTER, icon::PAPERCLIP, theme::icons(40.0), base().accent);
        paint.text(all.center() + egui::vec2(0.0, 22.0), Align2::CENTER_CENTER, tr("Share a file in this channel"), theme::semibold(16.0), base().text);
    }
}

// ───────────────────────── for both ─────────────────────────

fn invite(ui: &Ui, s: &mut Session) {
    ui.ctx().copy_text(s.invite().link());
    ui.ctx().request_repaint_after(COPIED);
    s.invited = Some(Instant::now());
}

fn find_id() -> egui::Id {
    egui::Id::unique("find a channel or person")
}

/// The box to look for a channel or person, and to put it away again.
fn find_field(ui: &mut Ui, s: &mut Session, r: Rect) {
    let cross = Rect::from_center_size(Pos2::new(r.right() - r.height() * 0.5, r.center().y), Vec2::splat(32.0));
    let field = theme::pill_field(ui, r, find_id(), &mut s.view.find, tr("Find a channel or person"), base().panel, false);
    let mut child = part(ui, "clear", cross);
    let close = theme::icon_button(&mut child, icon::X, tr("Clear search"), base().subtle).clicked();
    if close || ((field.has_focus() || field.lost_focus()) && ui.input(|i| i.key_pressed(egui::Key::Escape))) {
        s.view.search(false);
        ui.ctx().request_repaint();
    }
}

/// The name of the server and who is there. A click tells more, like how safe the connection is; what is not as it
/// should be is told here.
fn about(ui: &Ui, s: &mut Session, r: Rect) {
    let c = theme::skin(ui);
    let trust = match &s.client.tls_trust {
        TlsTrust::CaVerified => tr("Verified"),
        TlsTrust::Pinned(_) => tr("Secure"),
        TlsTrust::NewlyPinned(_) => tr("New server"),
        TlsTrust::Unknown if s.client.kind == ServerKind::TeamSpeak => "TeamSpeak",
        TlsTrust::Unknown => tr("Not verified"),
    };
    let online = trf("{} online", &[&s.users.len().to_string()]);
    let (status, wrong) = if !s.client.voice_connected() {
        (tr("Connecting voice…").to_string(), true)
    } else if s.client.tls_trust == TlsTrust::Unknown && s.client.kind != ServerKind::TeamSpeak {
        (format!("{online} · {trust}"), true)
    } else {
        (online.clone(), false)
    };
    let connected = s.rtt_ms.map_or_else(|| tr("Connected").to_string(), |ms| trf("Connected, {} ms", &[&format!("{ms:.0}")]));
    let hit = r.with_min_x(r.left() - 10.0);
    let resp = ui.interact(hit, ui.scope_id().with("about"), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, format!("{}: {} · {online} · {trust}", tr("About this server"), s.title)));
    if resp.hovered() {
        ui.painter().rect_filled(hit, CornerRadius::same(theme::ROUND), c.panel);
    }
    let y = r.center().y;
    let end = theme::paint_line(ui, Pos2::new(r.left(), y - 10.0), &s.title, theme::semibold(18.0), c.text, r.width() - 6.0);
    s.faces.behind(ui, s.client.looks().icon, end + 6.0, r.right(), y - 10.0);
    theme::paint_line(ui, Pos2::new(r.left(), y + 11.0), &status, theme::regular(13.5), if wrong { c.amber } else { c.muted }, r.width() - 6.0);
    if resp.on_hover_text(format!("{} · {connected} · {trust}", tr("About this server"))).clicked() {
        s.client.ask_facts();
        s.ask(Question::Server);
    }
}

fn unread(s: &Session) -> usize {
    s.talks.iter().map(|t| t.unread).sum()
}

/// How many messages wait. Nothing for none.
fn badge(ui: &Ui, center: Pos2, n: usize) {
    if n > 0 {
        let r = Rect::from_center_size(center, egui::vec2(if n > 9 { 28.0 } else { 21.0 }, 21.0));
        ui.painter().rect_filled(r, CornerRadius::same(theme::PILL), CORAL.bg);
        ui.painter().text(r.center(), Align2::CENTER_CENTER, n.min(99), theme::semibold(12.5), INK);
    }
}

/// An invite to another server was opened. Returns the answer, once there is one.
pub fn ask_to_switch(ctx: &egui::Context, from: &str, to: &str) -> Option<bool> {
    let mut answer = None;
    let modal = egui::Modal::new(egui::Id::unique("switch")).frame(theme::menu_frame()).show(ctx, |ui| {
        ui.set_width(280.0);
        ui.spacing_mut().item_spacing.y = 10.0;
        ui.add(egui::Label::new(RichText::new(trf("Leave {} and go to {}?", &[from, to])).font(theme::semibold(18.0)).color(base().text)).wrap());
        ui.horizontal(|ui| {
            if theme::primary_button(ui, tr("Switch"), egui::vec2(136.0, 40.0), true).clicked() {
                answer = Some(true);
            }
            if ui.add_sized([136.0, 40.0], egui::Button::new(tr("Stay"))).clicked() {
                answer = Some(false);
            }
        });
    });
    answer.or(modal.should_close().then_some(false))
}

/// The dialog for something that has to be typed first.
fn question(ctx: &egui::Context, s: &mut Session, faces: &ServerFaces) {
    let Some(mut ask) = s.ask.take() else { return };
    if matches!(ask.what, Question::Server) {
        match server_info::dialog(ctx, s, faces) {
            server_info::Then::Stay => s.ask = Some(ask),
            server_info::Then::Close => {}
            server_info::Then::Rename => manage::start(s, Question::Rename),
        }
        return;
    }
    if manage::is_ours(&ask.what) {
        s.ask = manage::dialog(ctx, s, ask);
        return;
    }
    let (title, hint, button, password, note) = match &ask.what {
        Question::ChannelPassword { channel, wrong } => {
            let name = s.channels.iter().find(|c| c.id == *channel).map_or(tr("this channel"), |c| &c.name);
            (trf("{} needs a password", &[name]), tr("Channel password"), tr("Join"), true, wrong.then_some(tr("That was not the right password.")))
        }
        Question::Poke { user } => (trf("Poke {}", &[&s.name(*user)]), tr("Message (optional)"), tr("Poke"), false, None),
        _ => return,
    };
    let (mut done, mut cancel) = (false, false);
    let modal = egui::Modal::new(egui::Id::unique("question")).frame(theme::menu_frame()).show(ctx, |ui| {
        ui.set_width(280.0);
        ui.spacing_mut().item_spacing.y = 10.0;
        let line = theme::line(ui, &title, theme::semibold(18.0), base().text, 280.0);
        ui.label(line);
        let r = Frame::new().fill(base().bg).corner_radius(CornerRadius::same(theme::ROUND)).inner_margin(Margin::symmetric(10, 9)).show(ui, |ui| {
            theme::text_box(ui, Some(egui::Id::unique("question text")), &mut ask.input, password, |edit| {
                edit.hint_text(RichText::new(hint).color(base().muted)).desired_width(f32::INFINITY).margin(egui::Vec2::ZERO).align(Align2::LEFT_CENTER).frame(Frame::NONE)
            })
        });
        theme::field_edge(ui, r.response.rect, r.inner.has_focus(), false);
        let r = r.inner;
        if ask.focus && !ui.is_sizing_pass() {
            r.request_focus();
            ask.focus = false;
        }
        if !password {
            if let Some((end, _)) = ask.input.char_indices().nth(duskhope_client_core::MAX_POKE_LEN) {
                ask.input.truncate(end);
            }
        }
        if let Some(note) = note {
            ui.label(RichText::new(note).size(12.5).color(base().danger));
        }
        done = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        ui.horizontal(|ui| {
            done |= theme::primary_button(ui, button, egui::vec2(136.0, 40.0), true).clicked();
            cancel = ui.add_sized([136.0, 40.0], egui::Button::new(tr("Cancel"))).clicked();
        });
    });
    done &= !(password && ask.input.is_empty());
    if done {
        s.answer(ask);
    } else if !cancel && !modal.should_close() {
        s.ask = Some(ask);
    }
}

// ───────────────────────── chat ─────────────────────────

/// The messages of our channel or of a private talk, with the box to write one.
fn chat_column(ui: &mut Ui, s: &mut Session, phone: bool) {
    s.read_all();
    chat_header(ui, s, phone);
    search_ui::bar(ui, s);
    if phone && s.talk.is_none() {
        video_ui::above(ui, s, Margin { left: 16, right: 16, top: 0, bottom: 6 });
    }
    chat_ui::composer(ui, s);
    if !s.transfers.is_empty() {
        let frame = Frame::new().inner_margin(Margin::symmetric(24, 4));
        egui::Panel::bottom("transfers").resizable(false).show_separator_line(false).frame(frame).show(ui, |ui| {
            ui.spacing_mut().item_spacing = Vec2::splat(8.0);
            transfers(ui, s);
        });
    }
    egui::CentralPanel::default().frame(Frame::new()).show(ui, |ui| {
        if !search_ui::results(ui, s) {
            chat_ui::chat(ui, s);
        }
    });
}

/// Above the messages: the chat of the channel and the private ones, to go from one to the other, then its files and
/// looking for something in it.
fn chat_header(ui: &mut Ui, s: &mut Session, phone: bool) {
    let frame = Frame::new().inner_margin(Margin { left: 16, right: 14, top: 12, bottom: 8 });
    egui::Panel::top("chat header").resizable(false).show_separator_line(false).frame(frame).show(ui, |ui| {
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
            ui.set_height(36.0);
            ui.spacing_mut().item_spacing = Vec2::splat(4.0);
            ui.scope(|ui| search_ui::button(ui, s));
            if s.talk.is_none() {
                files_button(ui, s);
            }
            ui.with_layout(egui::Layout::left_to_right(egui::Align::Min), |ui| {
                if !s.talks.is_empty() {
                    talks(ui, s);
                } else if !phone {
                    let (r, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 32.0), Sense::hover());
                    theme::paint_line(ui, r.left_center() + egui::vec2(12.0, 0.0), tr("Chat"), theme::semibold(15.0), theme::skin(ui).muted, r.width() - 12.0);
                }
            });
        });
    });
}

fn talks(ui: &mut Ui, s: &mut Session) {
    let c = theme::skin(ui);
    let (mut open, mut close) = (None, None);
    let channel = our_name(s);
    egui::ScrollArea::vertical().id_salt("talks").max_height(112.0).show(ui, |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::splat(6.0);
            let most = (ui.available_width() - 110.0).clamp(60.0, 180.0);
            let all = std::iter::once((None, channel.as_str(), None, 0)).chain(s.talks.iter().enumerate().map(|(i, t)| (Some(i), t.name.as_str(), t.uid.as_deref(), t.unread)));
            for (i, name, uid, unread) in all {
                let on = s.talk == i;
                let (fill, ink) = if on { (c.text, c.bg) } else { (c.card, c.text) };
                let g = theme::line(ui, name, theme::semibold(14.0), ink, most);
                let face = if i.is_some() { 26.0 } else { 0.0 };
                let more = if unread > 0 { 28.0 } else { 0.0 };
                let end = if i.is_some() { 28.0 } else { 0.0 };
                let (r, resp) = ui.allocate_exact_size(egui::vec2(g.size().x + 28.0 + face + more + end, 36.0), Sense::click());
                let said = if unread > 0 { format!("{name} · {}", trf("{} new", &[&unread.to_string()])) } else { name.to_string() };
                resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, on, &said));
                ui.painter().rect_filled(r, CornerRadius::same(theme::PILL), if resp.hovered() && !on { c.hover } else { fill });
                let y = r.center().y;
                let mut x = r.left() + 14.0;
                if i.is_some() {
                    s.faces.avatar(ui, Rect::from_center_size(Pos2::new(x + 7.0, y), Vec2::splat(24.0)), uid, name, theme::Voice::Quiet);
                    x += face;
                }
                let wide = g.size().x;
                ui.painter().galley(Pos2::new(x, y - g.size().y * 0.5), g, ink);
                badge(ui, Pos2::new(x + wide + 17.0, y), unread);
                if let Some(i) = i {
                    let cross = Rect::from_min_max(Pos2::new(r.right() - 34.0, r.top()), r.max);
                    let x = ui.interact(cross, ui.scope_id().with(("close talk", i)), Sense::click());
                    x.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, format!("{} · {name}", tr("Close"))));
                    if x.hovered() {
                        ui.painter().circle_stroke(cross.center(), 11.0, egui::Stroke::new(1.5, ink));
                    }
                    theme::paint_icon(ui, cross.center(), icon::X, 13.0, ink);
                    if x.on_hover_text(tr("Close")).clicked() {
                        close = Some(i);
                        continue;
                    }
                }
                if resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                    open = Some(i);
                }
            }
        });
    });
    match (close, open) {
        (Some(i), _) => s.close_talk(i),
        (_, Some(Some(i))) => s.open_talk(i),
        (_, Some(None)) => {
            s.reply = None;
            s.talk = None;
        }
        _ => return,
    }
    ui.ctx().request_repaint();
}

/// What was shared in our channel.
fn files_button(ui: &mut Ui, s: &mut Session) {
    let ours = s.my_channel();
    let (mut download, mut drop_file) = (None, None);
    let files: Vec<&FileInfo> = s.files.iter().filter(|f| f.channel == ours).collect();
    // TeamSpeak doesn't tell of new ones, so there it is also for looking.
    let look = s.client.kind == ServerKind::TeamSpeak;
    if !look && files.is_empty() {
        return;
    }
    let count = if files.is_empty() { String::new() } else { files.len().to_string() };
    let b = if files.is_empty() {
        theme::icon_button(ui, icon::FILE, tr("Files shared here"), theme::skin(ui).subtle)
    } else {
        ui.button(theme::with_icon(icon::FILE, &count, 14.0, base().text)).on_hover_text(tr("Files shared here"))
    };
    b.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, format!("{} · {count}", tr("Files shared here"))));
    if look && b.clicked() {
        s.client.look_for_files();
    }
    egui::Popup::menu(&b).align(egui::RectAlign::BOTTOM_END).width(320.0).frame(theme::menu_frame()).show(|ui| {
        if files.is_empty() {
            let text = s.no_files.as_deref().map_or_else(|| tr("No files yet").to_string(), problem);
            ui.label(RichText::new(text).color(base().muted));
        }
        egui::ScrollArea::vertical().max_height(320.0).show(ui, |ui| {
            for f in files.iter().rev() {
                let from = if look { String::new() } else { s.sharer(f) };
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 2.0;
                    let may_drop = s.may_drop(f);
                    if file_row(ui, f, &from, if may_drop { 274.0 } else { 308.0 }, Color32::TRANSPARENT).clicked() {
                        download = Some((*f).clone());
                        ui.close();
                    }
                    if may_drop && theme::icon_button(ui, icon::TRASH, tr("Delete the file"), base().muted).clicked() {
                        drop_file = Some((*f).clone());
                        ui.close();
                    }
                });
            }
        });
    });
    if let Some(file) = drop_file {
        s.ask(Question::DropFile { file });
    }
    if let Some(f) = download {
        files::save(ui.ctx(), f);
    }
}

pub fn file_row(ui: &mut Ui, f: &FileInfo, from: &str, width: f32, color: Color32) -> egui::Response {
    let skin = theme::skin(ui);
    let (r, resp) = ui.allocate_exact_size(egui::vec2(width, 46.0), Sense::click());
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &f.name));
    ui.painter().rect_filled(r, CornerRadius::same(theme::ROUND), if resp.hovered() { skin.hover } else { color });
    // Not every message says how large it is.
    let about = [if f.size > 0 { human(f.size) } else { String::new() }, from.to_string()];
    let about = about.into_iter().filter(|t| !t.is_empty()).collect::<Vec<_>>().join(" · ");
    ui.painter().text(Pos2::new(r.left() + 20.0, r.center().y), Align2::CENTER_CENTER, icon::FILE, theme::icons(20.0), skin.muted);
    theme::paint_line(ui, Pos2::new(r.left() + 40.0, r.center().y - 9.0), &f.name, theme::regular(13.5), skin.text, r.width() - 80.0);
    theme::paint_line(ui, Pos2::new(r.left() + 40.0, r.center().y + 9.0), &about, theme::regular(12.0), skin.muted, r.width() - 80.0);
    ui.painter().text(Pos2::new(r.right() - 20.0, r.center().y), Align2::CENTER_CENTER, icon::DOWNLOAD_SIMPLE, theme::icons(18.0), if resp.hovered() { skin.text } else { skin.muted });
    resp.on_hover_text(tr("Download"))
}

fn transfers(ui: &mut Ui, s: &mut Session) {
    let skin = theme::skin(ui);
    let mut dismiss = None;
    for (i, t) in s.transfers.iter().map(|m| &m.now).enumerate() {
        ui.horizontal(|ui| {
            if let Some(e) = &t.error {
                if theme::icon_button(ui, icon::X, tr("Dismiss"), skin.muted).clicked() {
                    dismiss = Some(i);
                }
                ui.label(RichText::new(trf("{} failed: {}", &[&t.name, &problem(e)])).size(12.5).color(skin.danger));
                return;
            }
            if t.finished {
                ui.label(theme::with_icon(icon::CHECK, &trf("Saved {}", &[&t.name]), 12.5, skin.green));
                ui.ctx().request_repaint_after(SAVED);
                return;
            }
            let text = if t.upload { trf("Uploading {}", &[&t.name]) } else { trf("Downloading {}", &[&t.name]) };
            ui.label(RichText::new(text).size(12.5).color(skin.subtle));
            let part = if t.total > 0 { t.done as f32 / t.total as f32 } else { 0.0 };
            let (r, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 6.0), Sense::hover());
            ui.painter().rect_filled(r, CornerRadius::same(3), skin.card);
            ui.painter().rect_filled(r.with_max_x(r.left() + r.width() * part), CornerRadius::same(3), skin.accent);
        });
    }
    if let Some(i) = dismiss {
        s.transfers.remove(i);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn two_panels_share_the_room() {
        let both = [Dock::Music, Dock::Sounds];
        let place = |w, h| Rect::from_min_size(Pos2::new(10.0, 20.0), egui::vec2(w, h));
        // At the side of the window as it is at first: one above the other, whatever was opened first.
        let r = place(DOCK, 676.0);
        let got = halves(&both, r);
        assert_eq!([got[0].0, got[1].0], [Dock::Sounds, Dock::Music]);
        assert_eq!(got[0].1.size(), got[1].1.size());
        assert_eq!((got[0].1.min, got[1].1.max, got[1].1.top() - got[0].1.bottom()), (r.min, r.max, GAP));
        // Low but wide: side by side.
        let got = halves(&both, place(700.0, 400.0));
        assert_eq!((got[0].1.height(), got[1].1.left() - got[0].1.right()), (400.0, GAP));
        // Neither: the one that was opened last, and one alone has everything.
        assert_eq!(halves(&both, place(500.0, 300.0)), [(Dock::Sounds, place(500.0, 300.0))]);
        assert_eq!(halves(&both[..1], r), [(Dock::Music, r)]);
        assert_eq!(halves(&[], r), []);
    }

    #[test]
    fn the_key_talks_unless_it_is_written() {
        use egui::{Event, Key, Modifiers, RawInput};
        let ctx = egui::Context::default();
        let field = egui::Id::unique("message");
        let key = |pressed| Event::Key { key: Key::Backtick, physical_key: None, pressed, repeat: false, modifiers: Modifiers::NONE };
        let down = |c: &str| vec![key(true), Event::Text(c.into())];
        // One frame with the box in it, or with the focus on something else.
        let frame = |text: &mut String, focus: Option<egui::Id>, events: Vec<Event>| {
            let mut talks = false;
            let mut out = ctx.run_ui(RawInput { events, ..Default::default() }, |ui| {
                talks = talk_key(ui.ctx(), writes(ui.ctx(), field, text));
                ui.add(egui::TextEdit::singleline(text).id(field));
                let button = ui.button("Mute");
                match focus {
                    Some(id) if id == field => ui.memory_mut(|m| m.request_focus(field)),
                    Some(_) => button.request_focus(),
                    None => ui.memory_mut(|m| m.surrender_focus(field)),
                }
            });
            out.textures_delta.clear();
            talks
        };
        let button = Some(egui::Id::unique("a button"));
        // The focus is nowhere, on a button and in the empty box, also when the key repeats and with a Persian keyboard.
        for focus in [None, button, Some(field)] {
            for c in ["`", "\u{200d}"] {
                let mut text = String::new();
                frame(&mut text, focus, vec![]);
                frame(&mut text, focus, vec![]);
                assert!(frame(&mut text, focus, down(c)));
                assert!(frame(&mut text, focus, down(c)));
                assert!(frame(&mut text, focus, vec![]));
                assert!(!frame(&mut text, focus, vec![key(false)]));
                assert_eq!(text, "");
            }
        }
        // Behind something that was typed it is a character.
        let mut text = "run ".to_string();
        frame(&mut text, Some(field), vec![]);
        frame(&mut text, Some(field), vec![Event::Key { key: Key::End, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE }]);
        assert!(!frame(&mut text, Some(field), down("`")));
        assert!(!frame(&mut text, Some(field), vec![key(false)]));
        assert_eq!(text, "run `");
    }

    #[test]
    fn the_newest_panel_is_the_last() {
        let mut d = Docks::default();
        d.switch(Dock::Sounds);
        d.switch(Dock::Music);
        d.open(Dock::Sounds);
        assert_eq!(d.0, [Dock::Music, Dock::Sounds]);
        d.switch(Dock::Music);
        assert_eq!(d.0, [Dock::Sounds]);
    }
}
