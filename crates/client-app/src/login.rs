//! The first screen: who we are, the servers we know, and a button to add another one. What a connection needs is
//! in a dialog. At the first start there is only the question what we are called.

use std::sync::Arc;

use eframe::egui::{self, Color32, CornerRadius, Rect, RichText, Sense, Ui, UiBuilder, Vec2};
use duskhope_client_core::Pulse;
use egui_phosphor::regular as icon;

use crate::{
    bidi,
    i18n::{problem, tr, trf},
    invite::{same_address, Invite},
    session_ui::NARROW,
    settings,
    store::{account_key, Profile},
    theme::{self, base, Block, CORAL, INK, SURFACE},
    avatar::{self, Avatar, Mood, Part},
    avatar_ui,
    update::Updates,
    App,
};

/// Between the parts of the screen, and around them.
const GAP: f32 = 12.0;
/// The server's face in the dialog.
const FACE: f32 = 44.0;

#[derive(Default)]
pub struct Home {
    /// What we are called, except where a saved connection says otherwise.
    pub me: String,
    /// While it is being changed.
    naming: Option<String>,
    /// The dialog with everything about the selected connection.
    pub form: bool,
    /// Which of its fields comes first, until it has the focus.
    first: Option<&'static str>,
    /// The face of the server in the form, while it is being made.
    face: Option<Option<Avatar>>,
    /// We are on our way, and wait only for the saved passwords.
    go: bool,
}

impl Home {
    pub fn of(me: &str) -> Self {
        Self { me: me.trim().to_string(), ..Default::default() }
    }

    /// It did not work. What can be put right in the form is asked for there.
    pub fn failed(&mut self, error: &str) {
        self.form |= wants_form(error);
        self.first = if wants_password(error) { Some(PASSWORD) } else { wants_account(error).then_some(ACCOUNT) };
    }

    #[cfg(test)]
    pub fn make_face(&mut self, face: Avatar) {
        assert!(self.face.replace(Some(face)).is_some(), "the dialog is open");
    }

    /// We are on the server: nothing that was typed is needed any more.
    pub fn arrived(&mut self) {
        *self = Self::of(&self.me);
    }
}

enum Pick {
    Add,
    Join(usize),
    Edit(usize),
}

/// Something to tell, between ourselves and the servers.
struct Note {
    icon: &'static str,
    text: String,
    color: Color32,
    /// In full, under the pointer.
    more: String,
}

/// A dot in the color of a state, and what it is. Returns its right end.
fn dot(ui: &Ui, at: egui::Pos2, (color, text): &(Color32, String), size: f32, room: f32) -> f32 {
    ui.painter().circle_filled(at + egui::vec2(4.0, 0.0), 4.0, *color);
    theme::paint_line(ui, at + egui::vec2(14.0, 0.0), text, theme::regular(size), theme::base().subtle, room - 14.0)
}

impl App {
    pub(crate) fn login_ui(&mut self, ui: &mut Ui) {
        if self.panels.page.is_some() {
            return settings::show(ui, &mut self.panels, None, &self.updates);
        }
        if self.keys_ready && self.pending.is_none() {
            self.pulses.poll(ui.ctx(), &self.profiles, &self.passwords);
        }
        let mut pick = None;
        egui::CentralPanel::default().frame(egui::Frame::new().fill(base().bg)).show(ui, |ui| {
            // With a keyboard on a small phone there is less room than this needs.
            egui::ScrollArea::vertical().id_salt("home").auto_shrink([false, false]).show(ui, |ui| {
                let space = egui::vec2(ui.available_width(), ui.available_height().max(330.0));
                let (rect, _) = ui.allocate_exact_size(space, Sense::hover());
                if space.x < NARROW { self.small_home(ui, rect, &mut pick) } else { self.large_home(ui, rect, &mut pick) }
            });
        });
        // The user has something else in mind.
        if pick.is_some() || (self.pending.is_none() && ui.input(|i| i.pointer.any_pressed() || i.events.iter().any(|e| matches!(e, egui::Event::Key { .. })))) {
            self.returning = None;
        }
        match pick.filter(|_| !self.busy()) {
            Some(Pick::Add) => {
                self.finish_naming();
                self.new_connection();
                (self.home.form, self.home.first) = (true, Some(ADDRESS));
            }
            Some(Pick::Join(i)) => {
                self.select(i);
                self.home.go = true;
            }
            Some(Pick::Edit(i)) => {
                self.select(i);
                self.home.form = true;
            }
            None => {}
        }
        if self.home.form && self.dialog(ui.ctx()) {
            self.recognize();
            self.form.replaces = self.selected.map(|i| self.profiles[i].id());
            self.home.go = true;
        }
        if self.home.go && self.keys_ready && self.pending.is_none() {
            self.home.go = false;
            self.start_connect();
        }
    }

    fn busy(&self) -> bool {
        self.pending.is_some() || self.home.go
    }

    /// Nothing is known about us yet, so that comes before the servers.
    fn first_start(&self) -> bool {
        self.home.me.is_empty() && self.profiles.is_empty()
    }

    /// What the server at the address in the form calls itself, as far as we know.
    pub(crate) fn known_as(&self) -> &str {
        let f = &self.form;
        let saved = self.selected.is_some_and(|i| same_address(&self.profiles[i].address, &f.address));
        if saved || f.invite.as_ref().is_some_and(|i| i.leads_to(&f.address)) { &f.server } else { "" }
    }

    /// Somebody adds a server that is in the list already: its passwords and names are known.
    fn recognize(&mut self) {
        let f = &self.form;
        let as_typed = |p: &Profile| f.nickname.trim().is_empty() || p.nickname.trim() == f.nickname.trim();
        let known = self.profiles.iter().position(|p| same_address(&p.address, &f.address) && as_typed(p));
        let Some(i) = known.filter(|_| self.selected.is_none()) else { return };
        let typed = self.form.clone();
        self.select(i);
        self.form.face = typed.face.or(self.form.face.take());
        for (field, typed) in [(&mut self.form.name, typed.name), (&mut self.form.password, typed.password), (&mut self.form.account, typed.account)] {
            if !typed.trim().is_empty() {
                *field = typed;
            }
        }
        self.form.save = typed.save;
        self.form.invite = typed.invite.map(|v| Invite { address: self.form.address.clone(), ..v });
    }

    /// Take the new name, if there is one. Saved connections follow, except those to an account: that belongs to
    /// the name.
    fn finish_naming(&mut self) {
        // Which ones have an account is only known with the passwords, and the one being connected to is saved as it
        // was when that began.
        if self.busy() || (!self.keys_ready && !self.profiles.is_empty()) {
            return;
        }
        let Some(name) = self.home.naming.as_ref().map(|n| n.trim().to_string()).filter(|n| !n.is_empty()) else { return };
        self.home.naming = None;
        self.show_missing = false;
        let old = self.home.me.clone();
        self.call_me(&name);
        if old == name {
            return;
        }
        for i in 0..self.profiles.len() {
            let p = Profile { nickname: name.clone(), ..self.profiles[i].clone() };
            let (from, to) = (self.profiles[i].id(), p.id());
            let account = self.passwords.get(&account_key(&from)).is_some_and(|a| !a.is_empty());
            if self.profiles[i].nickname.trim() != old.trim() || account || self.profiles.iter().any(|q| q.id() == to) {
                continue;
            }
            self.profiles[i] = p;
            if let Some(password) = self.passwords.remove(&from) {
                self.keys.delete(from.clone());
                self.keep(to.clone(), password);
            }
            if self.panels.settings.last.as_ref() == Some(&from) {
                self.remember(Some(to));
            }
        }
        crate::store::save(&self.profiles);
    }

    fn notes(&self) -> Vec<Note> {
        let mut out = Vec::new();
        // The dialog tells it where it can be put right.
        if let Some(e) = self.error.as_ref().filter(|_| !self.home.form) {
            let mut text = friendly(e);
            if self.returning.is_some() && !self.busy() {
                text = format!("{text} {}", tr("Trying again in a few seconds…"));
            }
            out.push(Note { icon: icon::WARNING, text, color: base().danger, more: e.clone() });
        }
        out.extend(self.notice.iter().map(|n| Note { icon: icon::INFO, text: n.clone(), color: base().muted, more: n.clone() }));
        out
    }

    fn large_home(&mut self, ui: &mut Ui, rect: Rect, pick: &mut Option<Pick>) {
        let area = rect.shrink(GAP);
        let notes = self.notes();
        let told: f32 = notes.iter().map(|n| n.height(ui, area.width()) + GAP).sum();
        let low = rect.height() < 620.0;
        let high = if low { 92.0 } else { 148.0 };
        // The button to add one stays where it is, next to the list.
        let grid = area.width() - high - GAP;
        let columns = if grid < 840.0 { 2 } else { 3 };
        let card = egui::vec2((grid - GAP * (columns as f32 - 1.0)) / columns as f32, high);
        let rows = if self.first_start() { 0 } else { self.profiles.len().div_ceil(columns).max(1) };
        let all = rows as f32 * (card.y + GAP);
        let free = area.height() + GAP - told;
        // Those that don't fit are scrolled.
        let list = all.min((free - (free * 0.42).max(130.0)).max(card.y + GAP));
        let mut y = area.top() + free - list;
        self.hero(ui, Rect::from_min_max(area.min, egui::pos2(area.right(), y - GAP)), false);
        for n in &notes {
            y += n.show(ui, egui::pos2(area.left(), y), area.width()) + GAP;
        }
        if rows > 0 {
            let row = Rect::from_min_size(egui::pos2(area.left(), y), egui::vec2(area.width(), list - GAP));
            let place = row.with_max_x(row.left() + grid);
            ui.scope_builder(UiBuilder::new().max_rect(place), |ui| {
                egui::ScrollArea::vertical().id_salt("servers").auto_shrink([false, false]).show(ui, |ui| {
                    let (r, _) = ui.allocate_exact_size(egui::vec2(place.width(), all - GAP), Sense::hover());
                    for i in 0..self.profiles.len() {
                        let at = r.min + egui::vec2((i % columns) as f32 * (card.x + GAP), (i / columns) as f32 * (card.y + GAP));
                        *pick = self.server(ui, Rect::from_min_size(at, card), i, false).or(pick.take());
                    }
                });
            });
            let alone = self.profiles.is_empty();
            if add_button(ui, if alone { row } else { row.with_min_x(row.right() - high) }, alone) {
                *pick = Some(Pick::Add);
            }
        }
    }

    fn small_home(&mut self, ui: &mut Ui, rect: Rect, pick: &mut Option<Pick>) {
        const SIDE: f32 = 16.0;
        if self.first_start() {
            return self.small_start(ui, rect);
        }
        let hero = rect.with_max_y(rect.top() + (rect.height() * 0.36).clamp(150.0, 300.0));
        self.hero(ui, hero, true);
        let sheet = rect.with_min_y(hero.bottom());
        ui.painter().rect_filled(sheet, CornerRadius { nw: SURFACE, ne: SURFACE, sw: 0, se: 0 }, base().bg);
        let foot = Rect::from_min_max(egui::pos2(sheet.left() + SIDE, sheet.bottom() - SIDE - 56.0), sheet.max - Vec2::splat(SIDE));
        let list = Rect::from_min_max(sheet.min + egui::vec2(SIDE, 2.0), egui::pos2(foot.right(), foot.top() - GAP));
        ui.scope_builder(UiBuilder::new().max_rect(list), |ui| {
            egui::ScrollArea::vertical().id_salt("servers").auto_shrink([false, false]).show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 8.0;
                ui.add_space(6.0);
                for n in self.notes() {
                    let (r, _) = ui.allocate_exact_size(egui::vec2(list.width(), n.height(ui, list.width())), Sense::hover());
                    n.show(ui, r.min, list.width());
                }
                for i in 0..self.profiles.len() {
                    let (r, _) = ui.allocate_exact_size(egui::vec2(list.width(), 84.0), Sense::hover());
                    *pick = self.server(ui, r, i, true).or(pick.take());
                }
                if self.profiles.is_empty() {
                    ui.add_space(14.0);
                    for (text, size, color) in [(tr("Join a TeamSpeak or DuskHope server."), 17.0, base().text), (tr("Servers you connect to will show up here."), 14.0, base().muted)] {
                        ui.add(egui::Label::new(RichText::new(text).size(size).color(color)).wrap());
                    }
                }
                if self.updates.offer().is_some() {
                    let (r, _) = ui.allocate_exact_size(egui::vec2(list.width(), 48.0), Sense::hover());
                    newer(ui, r, &self.updates, base().panel, base().text);
                }
            });
        });
        let add = Block { icon: Some(icon::PLUS), text: tr("Add a server"), name: tr("Add a server"), fill: base().text, ink: base().bg, size: 16.0 };
        if add.show(ui, foot, ui.scope_id().with("add")).clicked() {
            *pick = Some(Pick::Add);
        }
    }

    /// The first start on a small screen.
    fn small_start(&mut self, ui: &mut Ui, rect: Rect) {
        let mut area = rect.shrink2(egui::vec2(24.0, 20.0));
        area.min.y = area.max.y - 56.0 * 2.0 - 12.0;
        let title = theme::line(ui, tr("What's your name?"), theme::display(30.0), base().text, area.width());
        let notes = self.notes();
        let told: f32 = notes.iter().map(|n| n.height(ui, area.width()) + GAP).sum();
        let mut y = area.top() - title.size().y - 16.0 - told;
        let hero = rect.with_max_y(y - 24.0);
        self.hero(ui, hero, true);
        ui.painter().rect_filled(rect.with_min_y(hero.bottom()), CornerRadius { nw: SURFACE, ne: SURFACE, sw: 0, se: 0 }, base().bg);
        for n in &notes {
            y += n.show(ui, egui::pos2(area.left(), y), area.width()) + GAP;
        }
        ui.painter().galley(egui::pos2(area.left(), y), title, base().text);
        let field = area.with_max_y(area.top() + 56.0);
        self.naming(ui, field, area.with_min_y(area.bottom() - 56.0), (base().panel, base().text, base().bg));
    }

    /// Ourselves, and what is about the app.
    fn hero(&mut self, ui: &mut Ui, rect: Rect, small: bool) {
        ui.scope_builder(UiBuilder::new().max_rect(rect), |ui| {
            CORAL.wear(ui);
            if small {
                theme::paint_top(ui, rect);
            } else {
                ui.painter().rect_filled(rect, CornerRadius::same(SURFACE), CORAL.bg);
            }
            ui.set_clip_rect(rect.intersect(ui.clip_rect()));
            let area = if small { rect.shrink2(egui::vec2(24.0, 16.0)) } else { Rect::from_min_max(rect.min + egui::vec2(32.0, 24.0), rect.max - egui::vec2(24.0, 32.0)) };
            let naming = self.home.naming.is_some() || self.home.me.is_empty();
            // It looks over the lower edge.
            let first = small && self.first_start();
            let wide = if first { (rect.height() * 0.62).min(300.0) } else if small { (rect.height() * 0.66).min(188.0) } else { (rect.height() * 0.84).min(440.0) };
            let end = area.right() - if first { (area.width() - wide) * 0.5 } else if small { 0.0 } else { (area.width() - wide - 420.0).clamp(0.0, 72.0) };
            let face = Rect::from_min_size(egui::pos2(end - wide, rect.bottom() - wide * if small { 0.84 } else { 0.68 }), Vec2::splat(wide));
            let room = if naming && small { area.width() } else { face.left() - 16.0 - area.left() };
            if first || (!(naming && small) && room > 90.0) {
                match &self.panels.settings.avatar {
                    Some(a) => a.paint(ui, face, if theme::blinks(ui) { Mood::Blinking } else { Mood::Still }),
                    None => theme::paint_large_face(ui, face),
                }
                if !first {
                    let name = tr("Change your avatar");
                    let resp = ui.interact(face.intersect(rect), ui.scope_id().with("avatar"), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
                    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, name));
                    if resp.on_hover_text(name).clicked() {
                        settings::open_at(ui.ctx(), &mut self.panels, settings::Section::Avatar);
                    }
                }
            }
            let button = if small { 44.0 } else { 48.0 };
            let logo = if small { 40.0 } else { 52.0 };
            // In a low window its place is needed.
            let low = rect.height() < 220.0;
            if !low {
                theme::paint_logo(ui, Rect::from_min_size(area.min + egui::vec2(-logo * 0.11, (button - logo) * 0.5), Vec2::splat(logo)));
            }
            let gear = Rect::from_min_size(egui::pos2(rect.right() - 16.0 - button, area.top()), Vec2::splat(button));
            let soft = |icon, text, name| Block { icon, text, name, fill: CORAL.panel, ink: INK, size: 15.0 };
            if !small {
                newer(ui, Rect::from_min_max(egui::pos2(area.left() + 90.0, area.top()), egui::pos2(gear.left() - 8.0, gear.bottom())), &self.updates, CORAL.panel, INK);
            }

            if soft(Some(icon::SLIDERS_HORIZONTAL), "", tr("Settings")).show(ui, gear, ui.scope_id().with("settings")).clicked() {
                settings::open(ui.ctx(), &mut self.panels);
            }
            if first {
                return;
            }
            let foot = Rect::from_min_max(egui::pos2(area.left(), area.bottom() - 44.0), area.max);
            let size = if small { 44.0 } else { 76.0_f32 }.min((foot.top() - if low { area.top() } else { gear.bottom() }) * if small { 0.42 } else { 0.5 }).max(22.0);
            let above = foot.top() - size * 0.3;
            if naming {
                let size = size.min(if small { 30.0 } else { 52.0 });
                let g = theme::line(ui, tr("What's your name?"), theme::display(size), INK, room);
                ui.painter().galley(egui::pos2(area.left(), above - g.size().y), g, INK);
                let foot = foot.with_max_x(foot.left() + room.min(400.0));
                let button = foot.with_min_x(foot.right() - theme::line(ui, self.naming_word(), theme::semibold(15.0), INK, room).size().x - 40.0);
                // At the first start nothing else is to be done.
                if self.home.naming.is_none() {
                    ui.memory_mut(|m| m.request_focus(field_id(ME)));
                }
                self.naming(ui, foot.with_max_x(button.left() - 8.0), button, (Color32::WHITE, INK, Color32::WHITE));
            } else {
                let name = &self.home.me;
                let words = if small { vec![tr("Hi").to_string(), name.clone()] } else { vec![trf("Hi {}", &[name])] };
                let mut y = above;
                for w in words.iter().rev() {
                    let g = theme::line(ui, w, theme::display(size), INK, room);
                    y -= size * 1.1;
                    ui.painter().galley(egui::pos2(area.left(), y - (g.size().y - size * 1.1) * 0.5), g, INK);
                }
                let change = soft(None, tr("Change name"), tr("Change name"));
                let r = Rect::from_min_size(foot.min, egui::vec2(change.width(ui) + 40.0, 44.0));
                if change.show(ui, r, ui.scope_id().with("change name")).clicked() {
                    self.home.naming = Some(self.home.me.clone());
                    ui.memory_mut(|m| m.request_focus(field_id(ME)));
                }
            }
        });
    }

    fn naming_word(&self) -> &'static str {
        if self.home.me.is_empty() { tr("Continue") } else { tr("Save") }
    }

    /// The box for our own name, and the button to take it. The colors are those of the box, the button and its text.
    fn naming(&mut self, ui: &mut Ui, rect: Rect, button: Rect, (fill, dark, ink): (Color32, Color32, Color32)) {
        let word = self.naming_word();
        let save = Block { icon: None, text: word, name: word, fill: dark, ink, size: 15.0 };
        let mut name = self.home.naming.take().unwrap_or_default();
        let missing = self.show_missing && !self.home.form && name.trim().is_empty();
        let r = theme::pill_field(ui, rect, field_id(ME), &mut name, tr("How others see you"), fill, missing);
        let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        let given_up = ui.input(|i| i.key_pressed(egui::Key::Escape)) && !self.home.me.is_empty();
        let empty = name.trim().is_empty();
        self.home.naming = (!given_up).then_some(name);
        if save.show(ui, button, ui.scope_id().with("save name")).clicked() || enter {
            if empty {
                self.show_missing = true;
                ui.memory_mut(|m| m.request_focus(field_id(ME)));
            }
            self.finish_naming();
        }
    }

    /// A saved connection. The button for all about it shows under the pointer, or always on a `small` screen, where
    /// there is none.
    fn server(&self, ui: &mut Ui, rect: Rect, i: usize, small: bool) -> Option<Pick> {
        let p = &self.profiles[i];
        let going = self.busy() && self.selected == Some(i);
        let resp = ui.interact(rect, ui.scope_id().with(("server", i)), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
        resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, match self.pulses.of(p) {
            Some(Pulse::People(n)) => format!("{}, {}", trf("Join {}", &[p.title()]), trf("{} online", &[&n.to_string()])),
            _ => trf("Join {}", &[p.title()]),
        }));
        let side = if small { 44.0 } else { 40.0 };
        let center = if small { egui::pos2(rect.right() - 30.0, rect.center().y) } else { egui::pos2(rect.right() - 32.0, rect.top() + 32.0) };
        let more = Rect::from_center_size(center, Vec2::splat(side));
        let more_resp = ui.interact(more, ui.scope_id().with(("edit", i)), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
        more_resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, trf("Edit {}", &[p.title()])));

        let over = resp.hovered() || more_resp.hovered();
        let (fill, text, dim) = if going { (base().text, base().bg, base().bg) } else if over { (base().hover, base().text, theme::base().subtle) } else { (base().panel, base().text, base().muted) };
        let paint = ui.painter();
        paint.rect_filled(rect, CornerRadius::same(24), fill);
        let detail = if going {
            tr("Connecting…").to_string()
        } else if p.nickname.trim() != self.home.me.trim() {
            format!("{} · {}", p.nickname, p.address)
        } else if p.title() == p.address {
            String::new()
        } else {
            p.address.clone()
        };
        // It sleeps while the server does not answer.
        let pulse = self.pulses.of(p);
        let down = pulse == Some(Pulse::Down) && !going;
        let low_card = !small && rect.height() < 120.0;
        let beside = small || low_card;
        let face = if beside { Rect::from_center_size(egui::pos2(rect.left() + 42.0, rect.center().y), Vec2::splat(48.0)) } else { Rect::from_min_size(rect.min + egui::vec2(20.0, 18.0), Vec2::splat(44.0)) };
        self.server_face(ui, face, p.face.as_ref(), p.picture.as_deref(), &p.address, down);
        let state = match pulse {
            _ if going => None,
            Some(Pulse::People(0)) => Some((theme::base().outline, tr("Nobody there").to_string())),
            Some(Pulse::People(n)) => Some((theme::base().green, trf("{} online", &[&n.to_string()]))),
            Some(Pulse::Up | Pulse::Refused) => Some((theme::base().green, tr("Online").to_string())),
            Some(Pulse::Down) => Some((theme::base().outline, tr("Not answering").to_string())),
            None => None,
        };
        let left = if beside { face.right() + 14.0 } else { rect.left() + 24.0 };
        let (name, below) = if small { (19.0, 14.5) } else if rect.height() < 120.0 { (18.0, 14.0) } else { (22.0, 15.0) };
        let room = rect.right() - left - if small { 60.0 } else { 56.0 };
        // Beside the face it is in the line of the address.
        let inline = state.as_ref().filter(|_| beside);
        let low = if beside { rect.center().y + if detail.is_empty() && inline.is_none() { 12.0 } else { 23.0 } } else { rect.bottom() - 20.0 };
        if let Some(state) = state.as_ref().filter(|_| !beside) {
            dot(ui, egui::pos2(face.right() + 12.0, face.center().y), state, 14.0, rect.right() - face.right() - 68.0);
        }
        let mut y = low;
        if !detail.is_empty() || inline.is_some() {
            let line = y - below * 0.65;
            let x = inline.map_or(left, |s| dot(ui, egui::pos2(left, line), s, below, room) + 10.0);
            if !detail.is_empty() && left + room - x > 40.0 {
                theme::paint_line(ui, egui::pos2(x, line), &detail, theme::regular(below), dim, left + room - x);
            }
            y -= below * 1.5;
        }
        theme::paint_line(ui, egui::pos2(left, y - name * 0.62), p.title(), theme::semibold(name), text, room);
        if !small {
            theme::paint_icon(ui, egui::pos2(rect.right() - 34.0, rect.bottom() - 32.0), icon::ARROW_RIGHT, 22.0, text);
        }
        if !going && (small || over || resp.has_focus() || more_resp.has_focus()) {
            if more_resp.hovered() {
                ui.painter().circle_filled(center, side * 0.5, theme::base().outline.gamma_multiply(0.45));
            }
            theme::paint_icon(ui, center, icon::DOTS_THREE_VERTICAL, 22.0, dim);
        }
        if more_resp.on_hover_text(tr("Edit")).clicked() {
            Some(Pick::Edit(i))
        } else {
            resp.clicked().then_some(Pick::Join(i))
        }
    }

    /// What a server looks like: as we made it, or else its own picture, or else a face that is always the same.
    fn server_face(&self, ui: &Ui, r: Rect, ours: Option<&Avatar>, picture: Option<&str>, address: &str, asleep: bool) {
        let tint = if asleep { Color32::from_gray(120) } else { Color32::WHITE };
        if ours.is_none() && picture.is_some_and(|name| self.server_faces.paint(ui, r, name, tint)) {
            return;
        }
        let looks = ours.cloned().unwrap_or_else(|| Avatar::of(address.trim()));
        let looks = if asleep { looks.with(Part::Eyes, avatar::ASLEEP) } else { looks };
        looks.paint_tinted(ui, r, Mood::Still, tint);
    }

    /// The picture of the server at the address in the form, if we have it.
    fn form_picture(&self) -> Option<&str> {
        self.profiles.iter().filter(|p| same_address(&p.address, &self.form.address)).find_map(|p| p.picture.as_deref())
    }

    /// Make a face for the server in the form.
    fn face_dialog(&mut self, ctx: &egui::Context) {
        let Some(mut face) = self.home.face.take() else { return };
        let width = (ctx.content_rect().width() - 50.0).min(360.0);
        let (mut save, mut close) = (false, false);
        let modal = egui::Modal::new(egui::Id::unique("server face")).frame(theme::menu_frame()).show(ctx, |ui| {
            ui.set_width(width);
            ui.horizontal(|ui| {
                ui.label(theme::line(ui, tr("The server's face"), theme::semibold(22.0), base().text, width - 44.0));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| close = theme::icon_button(ui, icon::X, tr("Close"), base().muted).clicked());
            });
            // The same height for every part, or the buttons would jump.
            let height = (ctx.content_rect().height() - 190.0).clamp(120.0, 440.0);
            egui::ScrollArea::vertical().max_height(height).auto_shrink([false, false]).show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 8.0;
                let shown = Avatar::of(self.form.address.trim());
                avatar_ui::of_server(ui, &mut face, &shown, |ui, r| self.server_face(ui, r, None, self.form_picture(), &self.form.address, false));
            });
            ui.add_space(4.0);
            save = theme::primary_button(ui, tr("Save"), egui::vec2(width, 48.0), true).clicked();
        });
        if save {
            self.form.face.clone_from(&face);
            if let Some(i) = self.selected {
                self.profiles[i].face = face;
                crate::store::save(&self.profiles);
            }
        } else if !close && !modal.should_close() {
            self.home.face = Some(face);
        }
    }

    /// Everything about one connection. True to go there.
    fn dialog(&mut self, ctx: &egui::Context) -> bool {
        if self.home.face.is_some() {
            self.face_dialog(ctx);
            return false;
        }
        let width = (ctx.content_rect().width() - 50.0).min(360.0);
        let (mut join, mut save, mut close, mut remove) = (false, false, false, false);
        // Nothing can have the focus yet in the first frame of a dialog, so this may take two.
        self.home.first = self.home.first.filter(|f| !ctx.memory(|m| m.has_focus(field_id(f))));
        if let Some(first) = self.home.first {
            ctx.memory_mut(|m| m.request_focus(field_id(first)));
        }
        let modal = egui::Modal::new(egui::Id::unique("connection")).frame(theme::menu_frame()).show(ctx, |ui| {
            ui.set_width(width);
            let title = match self.selected {
                Some(i) => self.profiles[i].title(),
                None if self.known_as().is_empty() => tr("Add a server"),
                None => self.known_as(),
            };
            let title = theme::line(ui, title, theme::semibold(22.0), base().text, width - 44.0 - FACE - 12.0);
            ui.horizontal(|ui| {
                if self.face_button(ui) {
                    self.home.face = Some(self.form.face.clone());
                }
                ui.add_space(4.0);
                ui.label(title);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| close = theme::icon_button(ui, icon::X, tr("Close"), base().muted).clicked());
            });
            let height = (ctx.content_rect().height() - 220.0).max(120.0);
            egui::ScrollArea::vertical().max_height(height).show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 8.0;
                join = self.fields_ui(ui);
            });
            ui.add_space(4.0);
            ui.spacing_mut().item_spacing.y = 8.0;
            let busy = self.busy();
            let saved = self.selected.is_some() && !busy;
            let size = egui::vec2(if saved { (width - 16.0) / 3.0 } else { width }, 48.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                if saved {
                    remove = remove_button(ui, size);
                    // Until the passwords are here, the form does not have them.
                    let button = egui::Button::new(tr("Save")).min_size(size);
                    save = ui.add_enabled(self.keys_ready, button).clicked();
                }
                join |= theme::primary_button(ui, if busy { tr("Connecting…") } else { tr("Join") }, size, !busy).clicked();
            });
        });
        if let Some(i) = self.selected.filter(|_| remove) {
            self.delete_profile(i);
        }
        if remove || close || modal.should_close() {
            ctx.data_mut(|d| d.remove::<bool>(sure_id()));
            self.home.form = false;
            self.show_missing = false;
            self.error = None;
            return false;
        }
        // A link is as good as an address. Not while it is being typed: it would be taken before its end.
        let typing = ctx.memory(|m| m.has_focus(field_id(ADDRESS))) && !ctx.input(|i| i.events.iter().any(|e| matches!(e, egui::Event::Paste(_))));
        if let Some(invite) = Invite::parse(&self.form.address).filter(|_| join || save || !typing) {
            self.take_in(invite);
        }
        let named = [&self.form.nickname, &self.home.me].into_iter().any(|n| !n.trim().is_empty());
        let first_empty = [(ADDRESS, !self.form.address.trim().is_empty()), (NICKNAME, named)].into_iter().find(|(_, there)| !there);
        if let (true, Some((label, _))) = (join || save, first_empty) {
            (join, save) = (false, false);
            self.show_missing = true;
            ctx.memory_mut(|m| m.request_focus(field_id(label)));
        }
        if save {
            self.save_form();
            self.home.form = false;
            self.show_missing = false;
            self.error = None;
            return false;
        }
        join && !self.busy()
    }

    /// The face of the server in the form. True to make another one.
    fn face_button(&self, ui: &mut Ui) -> bool {
        let (r, resp) = ui.allocate_exact_size(Vec2::splat(FACE), Sense::click());
        resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, tr("Change its face")));
        self.server_face(ui, r, self.form.face.as_ref(), self.form_picture(), &self.form.address, false);
        if resp.has_focus() {
            ui.painter().circle_stroke(r.center(), FACE * 0.5 + 1.0, egui::Stroke::new(2.0, base().text));
        }
        let pen = r.right_bottom() - Vec2::splat(6.0);
        ui.painter().circle_filled(pen, 10.0, base().panel);
        ui.painter().circle_filled(pen, 8.5, if resp.hovered() { base().text } else { base().hover });
        theme::paint_icon(ui, pen, icon::PENCIL_SIMPLE, 11.0, if resp.hovered() { base().bg } else { base().text });
        resp.on_hover_text(tr("Change its face")).on_hover_cursor(egui::CursorIcon::PointingHand).clicked()
    }

    fn fields_ui(&mut self, ui: &mut Ui) -> bool {
        let busy = self.busy();
        let mut enter = false;
        let locked = self.error.as_deref().is_some_and(wants_password);
        if let Some(e) = &self.error {
            let text = if locked && self.form.password.is_empty() { tr("This server needs a password.").into() } else { friendly(e) };
            theme::notice(ui, icon::WARNING, &text, base().danger).on_hover_text(e);
        } else if self.form.invite.is_some() && !busy {
            theme::notice(ui, icon::LINK, tr("This is an invite. Press Join to go there."), base().accent);
        }
        ui.add_enabled_ui(!busy, |ui| {
            let told = self.show_missing;
            enter |= field(ui, ADDRESS, tr("Address or invite link"), &mut self.form.address, false, true, told);
            enter |= field(ui, PASSWORD, if locked { "" } else { tr("Leave empty if there is none") }, &mut self.form.password, true, locked, locked);
            // Only for those who have an account there.
            let wanted = self.error.as_deref().is_some_and(wants_account);
            if !self.form.account.is_empty() || wanted {
                enter |= field(ui, ACCOUNT, tr("This name has an account there"), &mut self.form.account, true, true, wanted);
            }
            // What is used when these stay empty is what they show.
            let me = Some(self.home.me.as_str()).filter(|n| !n.is_empty());
            enter |= field(ui, NICKNAME, me.unwrap_or(tr("How others see you")), &mut self.form.nickname, false, me.is_none(), told);
            let theirs = Some(self.known_as().to_string()).filter(|n| !n.is_empty());
            enter |= field(ui, "Server name", theirs.as_deref().unwrap_or(tr("The server's own name")), &mut self.form.name, false, false, false);
            if self.selected.is_none() {
                ui.add_space(2.0);
                theme::checkbox_row(ui, &mut self.form.save, tr("Save this connection"), tr("It stays in your list. Its passwords go to your system's keychain."));
            }
        });
        enter && !busy
    }
}

impl Note {
    const TEXT_X: f32 = 46.0;

    fn text(&self, ui: &Ui, width: f32) -> std::sync::Arc<egui::Galley> {
        ui.painter().layout(bidi::apart(&self.text).into_owned(), theme::regular(14.5), base().text, width - Self::TEXT_X - 20.0)
    }

    fn height(&self, ui: &Ui, width: f32) -> f32 {
        self.text(ui, width).size().y + 26.0
    }

    /// Returns how high it is.
    fn show(&self, ui: &mut Ui, at: egui::Pos2, width: f32) -> f32 {
        let text = self.text(ui, width);
        let rect = Rect::from_min_size(at, egui::vec2(width, text.size().y + 26.0));
        ui.painter().rect_filled(rect, CornerRadius::same(24), base().panel);
        theme::paint_icon(ui, egui::pos2(rect.left() + 27.0, rect.center().y), self.icon, 20.0, self.color);
        ui.painter().galley(rect.min + egui::vec2(Self::TEXT_X, 13.0), text, base().text);
        let r = ui.interact(rect, ui.scope_id().with(&self.text), Sense::hover());
        r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, &self.text));
        r.on_hover_text(&self.more);
        rect.height()
    }
}

/// The button for another server. When it is `alone` in its row there is room to say what servers are meant.
fn add_button(ui: &Ui, rect: Rect, alone: bool) -> bool {
    let resp = ui.interact(rect, ui.scope_id().with("add"), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, tr("Add a server")));
    ui.painter().rect_filled(rect, CornerRadius::same(24), if resp.hovered() { base().hover } else { base().panel });
    // In a small window there is only room for the sign.
    let low = rect.height().min(rect.width()) < 120.0;
    let side = if low { 48.0 } else { 56.0 };
    let center = if alone {
        egui::pos2(rect.left() + 24.0 + side * 0.5, rect.center().y)
    } else {
        rect.center() - egui::vec2(0.0, if low { 0.0 } else { 14.0 })
    };
    ui.painter().circle_filled(center, side * 0.5, base().text);
    theme::paint_icon(ui, center, icon::PLUS, 24.0, base().bg);
    if alone {
        let x = center.x + side * 0.5 + 20.0;
        let room = rect.right() - x - 24.0;
        theme::paint_line(ui, egui::pos2(x, center.y - 13.0), tr("Add a server"), theme::semibold(22.0), base().text, room);
        theme::paint_line(ui, egui::pos2(x, center.y + 15.0), tr("Join a TeamSpeak or DuskHope server."), theme::regular(15.0), base().muted, room);
    } else if !low {
        let g = theme::line(ui, tr("Add a server"), theme::semibold(15.0), base().text, rect.width() - 16.0);
        let at = egui::pos2(center.x - g.size().x * 0.5, center.y + side * 0.5 + 12.0);
        ui.painter().galley(at, g, base().text);
    }
    if resp.has_focus() {
        ui.painter().rect_stroke(rect, CornerRadius::same(24), egui::Stroke::new(2.0, base().text), egui::StrokeKind::Inside);
    }
    if low && !alone { resp.on_hover_text(tr("Add a server")).clicked() } else { resp.clicked() }
}

/// That there is a newer version, or how far we are with it, at the end of `rect`.
fn newer(ui: &Ui, rect: Rect, updates: &Arc<Updates>, fill: Color32, ink: Color32) {
    let Some((text, clickable)) = updates.offer() else { return };
    let b = Block { icon: Some(icon::ARROW_CIRCLE_UP), text: &text, name: &text, fill, ink, size: 14.0 };
    let rect = rect.with_min_x((rect.right() - b.width(ui) - 36.0).max(rect.left()));
    let id = ui.scope_id().with("newer");
    if !clickable {
        b.label(ui, rect, id);
    } else if b.show(ui, rect, id).clicked() {
        updates.accept();
    }
}

const ME: &str = "me";
const ADDRESS: &str = "Server address";
const NICKNAME: &str = "Your name";
const PASSWORD: &str = "Server password";
const ACCOUNT: &str = "Account password";

/// Whether it was the password of the server that was missing or wrong.
fn wants_password(error: &str) -> bool {
    error == "server refused login: wrong password" || error.contains("ServerInvalidPassword")
}

/// Whether it was the password of our account that was missing or wrong.
fn wants_account(error: &str) -> bool {
    error.contains("this name belongs to an account") || error.contains("wrong account password")
}

/// Whether something in the dialog can put it right.
pub fn wants_form(error: &str) -> bool {
    let e = error.to_lowercase();
    wants_password(error) || wants_account(error) || ["clientnicknameinuse", "parameterinvalidsize"].iter().any(|k| e.contains(k))
}

fn field_id(label: &str) -> egui::Id {
    egui::Id::unique(("connect form", label))
}

/// Say what to do about common failures; the full error stays in the tooltip.
fn friendly(error: &str) -> String {
    // TeamSpeak reports these by name.
    let known = [
        ("ConnectFailedBanned", tr("You are banned from this server. If you just reconnected several times, wait a few minutes.")),
        ("BanFlooding", tr("Too many connection attempts. Wait a few minutes, then try again.")),
        ("ClientIsFlooding", tr("Too many connection attempts. Wait a few minutes, then try again.")),
        ("ServerMaxclientsReached", tr("This server is full.")),
        ("the server is full", tr("This server is full.")),
        ("ClientNicknameInuse", tr("This nickname is already in use. Pick another one.")),
        ("ClientTooManyClonesConnected", tr("You are already connected to this server too many times.")),
        ("ParameterInvalidSize", tr("The server did not accept this nickname. Use 3 to 30 characters.")),
    ];
    if let Some((_, text)) = known.iter().find(|(code, _)| error.contains(code)) {
        return text.to_string();
    }
    if wants_password(error) {
        return tr("Wrong server password.").into();
    }
    if error.contains("this name belongs to an account") {
        return tr("This name has an account on this server. Enter its password, or pick another nickname.").into();
    }
    if error.contains("wrong account password") {
        return tr("Wrong account password.").into();
    }
    if let Some(why) = error.strip_prefix("server refused login: ").filter(|why| why.starts_with("you are banned")) {
        let why = problem(why);
        return why.chars().take(1).flat_map(char::to_uppercase).chain(why.chars().skip(1)).collect();
    }
    let e = error.to_lowercase();
    if e.contains("not acked") || e.contains("timed out") || e.contains("timeout") {
        tr("The server did not answer. Check the address, or try again in a moment.").into()
    } else if e.contains("resolve") || e.contains("bad server address") {
        tr("No server found at this address. Check it for typos.").into()
    } else if e.contains("refused") && e.contains("os error") {
        tr("Nothing is running at this address and port.").into()
    } else {
        problem(error)
    }
}

/// Whether an error may be gone after a while, like that of a computer without network.
/// After a crash, TeamSpeak counts our old connection for about half a minute and lets no second one in.
pub fn may_pass(error: &str) -> bool {
    let e = error.to_lowercase();
    ["not acked", "timed out", "timeout", "resolve", "lookup", "refused (os", "unreachable", "os error", "toomanyclones"].iter().any(|k| e.contains(k))
}

/// Labeled (in English) text box, which says whether it is `required`, and once that was `told`, that it is empty.
/// Returns true when Enter was pressed in it.
fn field(ui: &mut Ui, label: &'static str, hint: &str, value: &mut String, password: bool, required: bool, told: bool) -> bool {
    let c = theme::skin(ui);
    let missing = required && told && value.trim().is_empty();
    // Closer to its box than to the one above.
    ui.add_space(5.0);
    ui.spacing_mut().item_spacing.y = 6.0;
    let row = std::mem::replace(&mut ui.spacing_mut().interact_size.y, 0.0);
    let l = ui
        .horizontal(|ui| {
            let l = ui.label(RichText::new(tr(label)).size(13.0).color(if missing { c.danger } else { c.subtle }));
            // Never by the color alone, and not only by what is gone once something is typed.
            if missing {
                ui.label(RichText::new(tr("Fill this in")).size(13.0).color(c.danger));
            } else if !required {
                ui.label(RichText::new(tr("Optional")).size(13.0).color(c.muted));
            }
            l
        })
        .inner;
    ui.spacing_mut().interact_size.y = row;
    let r = theme::text_box(ui, Some(field_id(label)), value, password, |edit| {
        edit.hint_text(RichText::new(hint).color(c.muted))
            .desired_width(f32::INFINITY)
            .margin(egui::vec2(16.0, 11.0))
            .background_color(c.bg)
    }).labelled_by(l.id);
    theme::field_edge(ui, r.rect, r.has_focus(), missing);
    r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter))
}

/// Whether the button to remove a server was clicked once.
fn sure_id() -> egui::Id {
    egui::Id::unique("remove a server")
}

/// True at the second click: the password is gone with the server. A press anywhere else takes the first one back.
fn remove_button(ui: &mut Ui, size: Vec2) -> bool {
    let id = sure_id();
    let sure = ui.data(|d| d.get_temp::<bool>(id)).unwrap_or_default();
    let r = if sure {
        theme::danger_button(ui, theme::with_icon(icon::TRASH, tr("Sure?"), 14.0, theme::NIGHT.text), size)
    } else {
        ui.add_sized(size, egui::Button::new(theme::with_icon(icon::TRASH, tr("Remove"), 14.0, base().danger)))
    };
    let remove = sure && r.clicked();
    // The second click begins with a press, too.
    let elsewhere = ui.input(|i| i.pointer.any_pressed()) && !r.contains_pointer();
    let now = !remove && (r.clicked() || sure && !elsewhere);
    ui.data_mut(|d| d.insert_temp(id, now));
    remove
}

#[cfg(test)]
mod tests {
    use eframe::egui::{self, Event, Pos2};

    use super::{friendly, may_pass, remove_button, wants_form};
    use crate::{invite::Invite, screens, theme, Form};

    #[test]
    fn a_server_is_removed_by_the_second_click() {
        let ctx = egui::Context::default();
        theme::apply(&ctx);
        // The mouse button goes down in one frame and up in a later one.
        let click = |pos: Pos2| {
            let button = |pressed| Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() };
            let frames = [vec![Event::PointerMoved(pos)], vec![button(true)], vec![], vec![button(false)], vec![]];
            let removed = frames.map(|events| {
                let mut removed = false;
                let mut out = ctx.run_ui(egui::RawInput { events, ..Default::default() }, |ui| removed |= remove_button(ui, egui::vec2(200.0, 44.0)));
                out.textures_delta.clear();
                removed
            });
            removed.contains(&true)
        };
        let (bin, elsewhere) = (egui::pos2(100.0, 25.0), egui::pos2(500.0, 400.0));
        assert!(!click(bin), "it asks first");
        assert!(click(bin));
        assert!(!click(bin), "it asks again for the next one");
        assert!(!click(elsewhere) && !click(bin), "a click elsewhere takes it back");
        assert!(click(bin));
    }

    #[test]
    fn what_is_left_empty_is_what_we_know() {
        let app = &mut screens::app(&Default::default());
        app.profiles[0].server = "Raiders".into();
        assert_eq!([0, 2].map(|i| app.profiles[i].title()), ["Night Raiders", "192.168.1.20:7878"]);
        app.profiles[0].name.clear();
        assert_eq!(app.profiles[0].title(), "Raiders");
        // Ours is not written into the form, so that it follows when it changes.
        app.select(0);
        assert_eq!((app.form.nickname.as_str(), app.known_as()), ("", "Raiders"));
        app.form.address = "elsewhere.example.com".into();
        assert_eq!(app.known_as(), "", "that is another server");
        app.profiles[1].nickname = "Boss".into();
        app.select(1);
        assert_eq!(app.form.nickname, "Boss");
        // What an invite calls it is no name of our own.
        app.fill_in(Invite { address: "new.example.com".into(), name: "New ones".into(), ..Default::default() });
        assert_eq!((app.form.name.as_str(), app.known_as()), ("", "New ones"));
    }

    #[test]
    fn a_server_is_changed_without_going_there() {
        let app = &mut screens::app(&Default::default());
        // No password is in here, so that nothing gets into the keychain of this computer.
        let dir = std::env::temp_dir().join(format!("duskhope-save-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::env::set_var("DUSKHOPE_CONFIG_DIR", &dir);
        let old = app.profiles[1].id();
        app.select(1);
        app.form.name = "Designers".into();
        app.save_form();
        let p = &app.profiles[1];
        assert_eq!((p.title(), p.id() == old, p.moved, app.profiles.len()), ("Designers", true, false, 3));
        // Another address is another server, of whatever kind.
        app.passwords.insert(old.clone(), String::new());
        app.panels.settings.last = Some(old.clone());
        app.select(1);
        app.form.address = " new.example.org ".into();
        app.save_form();
        let p = &app.profiles[1];
        assert_eq!((p.address.as_str(), p.nickname.as_str(), p.moved, app.profiles.len()), ("new.example.org", "Amir", true, 3));
        assert!(!app.passwords.contains_key(&old) && app.panels.settings.last == Some(p.id()));
        assert!(app.pending.is_none() && !app.busy());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn adding_a_server_that_is_there_keeps_what_was_saved() {
        let app = &mut screens::app(&Default::default());
        app.passwords.insert(app.profiles[1].id(), "saved".into());
        let mut add = |f: Form| {
            app.new_connection();
            app.form = f;
            app.recognize();
            (app.selected, app.form.password.clone(), app.form.name.clone())
        };
        let to = |address: &str| Form { address: address.into(), ..Default::default() };
        assert_eq!(add(to(" Voice.example.org ")), (Some(1), "saved".into(), "Design team".into()));
        assert_eq!(add(Form { password: "new".into(), name: "Team".into(), ..to("voice.example.org") }), (Some(1), "new".into(), "Team".into()));
        assert_eq!(add(to("other.example.org")).0, None);
        assert_eq!(add(Form { nickname: "Second".into(), ..to("voice.example.org") }).0, None, "that is another connection");
    }

    #[test]
    fn knows_what_may_pass() {
        assert!(may_pass("Connection refused (os error 111)") && may_pass("could not resolve x"));
        assert!(may_pass("Server refused connection: ClientTooManyClonesConnected"));
        assert!(!may_pass("server refused login: wrong password") && !may_pass("ServerInvalidPassword"));
    }

    #[test]
    fn asks_for_the_account_password() {
        for e in ["server refused login: this name belongs to an account", "server refused login: wrong account password"] {
            assert!(super::wants_account(e) && !may_pass(e) && friendly(e).contains("password"));
        }
        assert!(!super::wants_account("server refused login: wrong password"));
    }

    #[test]
    fn opens_the_form_only_where_it_helps() {
        for e in ["server refused login: wrong password", "Server refused connection: ServerInvalidPassword", "server refused login: wrong account password", "ClientNicknameInuse"] {
            assert!(wants_form(e) && !may_pass(e), "{e}");
        }
        assert!(!wants_form("connection timed out") && !wants_form("Connection refused (os error 111)"));
    }

    #[test]
    fn explains_common_errors() {
        assert!(friendly(r#"[Connect(TsProto(Timeout("Packet was not acked")))]"#).contains("did not answer"));
        assert!(friendly("Server refused connection: ServerInvalidPassword").contains("Wrong server password"));
        assert_eq!(friendly("server refused login: wrong password"), "Wrong server password.");
        assert_eq!(friendly("server refused login: the server is full"), "This server is full.");
        assert_eq!(friendly("server refused login: you are banned from this server for a while: spam"), "You are banned from this server for a while: spam");
    }
}
