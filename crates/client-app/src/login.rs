//! The first screen: who we are, the servers we know, and a box for the address of another one. Everything else
//! about a connection is in a dialog, which opens when it is needed.

use std::sync::Arc;

use eframe::egui::{self, Color32, CornerRadius, Rect, RichText, Sense, Ui, UiBuilder, Vec2};
use egui_phosphor::regular as icon;

use crate::{
    bidi,
    i18n::{problem, tr, trf},
    invite::Invite,
    session_ui::NARROW,
    settings,
    store::{account_key, Profile},
    theme::{self, Block, ACCENT, BG, CARD_HOVER, CORAL, DANGER, INK, MUTED, PANEL, PILL, SURFACE, TEXT},
    update::Updates,
    App,
};

/// Between the parts of the screen, and around them.
const GAP: f32 = 12.0;

#[derive(Default)]
pub struct Home {
    /// What we are called, except where a saved connection says otherwise.
    pub me: String,
    /// While it is being changed.
    naming: Option<String>,
    /// Where to go, as typed or pasted.
    to: String,
    /// The dialog with everything about the selected connection.
    pub form: bool,
    /// We are on our way, and wait only for the saved passwords.
    go: bool,
}

impl Home {
    pub fn of(me: &str) -> Self {
        Self { me: me.trim().to_string(), ..Default::default() }
    }

    /// We are on the server: nothing that was typed is needed any more.
    pub fn arrived(&mut self) {
        *self = Self::of(&self.me);
    }
}

enum Pick {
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

impl App {
    pub(crate) fn login_ui(&mut self, ui: &mut Ui) {
        if self.panels.page.is_some() {
            return settings::show(ui, &mut self.panels, None, &self.updates);
        }
        let (mut pick, mut go) = (None, false);
        egui::CentralPanel::default().frame(egui::Frame::new().fill(BG)).show(ui, |ui| {
            // With a keyboard on a small phone there is less room than this needs.
            egui::ScrollArea::vertical().id_salt("home").auto_shrink([false, false]).show(ui, |ui| {
                let space = egui::vec2(ui.available_width(), ui.available_height().max(330.0));
                let (rect, _) = ui.allocate_exact_size(space, Sense::hover());
                if space.x < NARROW { self.small_home(ui, rect, &mut pick, &mut go) } else { self.large_home(ui, rect, &mut pick, &mut go) }
            });
        });
        // The user has something else in mind.
        if pick.is_some() || go || (self.pending.is_none() && ui.input(|i| i.pointer.any_pressed() || i.events.iter().any(|e| matches!(e, egui::Event::Key { .. })))) {
            self.returning = None;
        }
        match pick.filter(|_| !self.busy()) {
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
        if go && !self.busy() {
            self.go_to_typed(ui.ctx());
        }
        if self.home.form && self.dialog(ui.ctx()) {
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

    /// Set off for what is in the box for the address.
    fn go_to_typed(&mut self, ctx: &egui::Context) {
        self.finish_naming();
        if self.home.naming.as_ref().is_some_and(|n| !n.trim().is_empty()) {
            return;
        }
        let to = self.home.to.trim().to_string();
        let empty = if self.home.me.is_empty() { Some(ME) } else if to.is_empty() { Some(TO) } else { None };
        if let Some(what) = empty {
            self.show_missing = true;
            return ctx.memory_mut(|m| m.request_focus(field_id(what)));
        }
        let invite = Invite::parse(&to);
        let known = self.profiles.iter().position(|p| invite.as_ref().map_or_else(|| p.address.trim().eq_ignore_ascii_case(&to), |v| v.leads_to(&p.address)));
        match (known, invite) {
            (Some(i), invite) => {
                self.select(i);
                self.form.invite = invite.map(|v| Invite { address: self.form.address.clone(), ..v });
            }
            (None, Some(invite)) => self.fill_in(invite),
            (None, None) => {
                self.new_connection();
                self.form.address = to;
            }
        }
        self.home.go = true;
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
        let old = std::mem::replace(&mut self.home.me, name.clone());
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
        self.form.nickname = self.selected.map_or(name, |i| self.profiles[i].nickname.clone());
    }

    fn notes(&self) -> Vec<Note> {
        let mut out = Vec::new();
        // The dialog tells it where it can be put right.
        if let Some(e) = self.error.as_ref().filter(|_| !self.home.form) {
            let mut text = friendly(e);
            if self.returning.is_some() && !self.busy() {
                text = format!("{text} {}", tr("Trying again in a few seconds…"));
            }
            out.push(Note { icon: icon::WARNING, text, color: DANGER, more: e.clone() });
        }
        out.extend(self.notice.iter().map(|n| Note { icon: icon::INFO, text: n.clone(), color: MUTED, more: n.clone() }));
        out
    }

    fn large_home(&mut self, ui: &mut Ui, rect: Rect, pick: &mut Option<Pick>, go: &mut bool) {
        let area = rect.shrink(GAP);
        let notes = self.notes();
        let told: f32 = notes.iter().map(|n| n.height(ui, area.width()) + GAP).sum();
        let low = rect.height() < 620.0;
        let box_h = if low { 64.0 } else { 80.0 };
        let columns = if area.width() < 840.0 { 2 } else { 3 };
        let card = egui::vec2((area.width() - GAP * (columns as f32 - 1.0)) / columns as f32, if low { 92.0 } else { 148.0 });
        let rows = self.profiles.len().div_ceil(columns);
        let all = rows as f32 * (card.y + GAP);
        let free = area.height() - box_h - GAP - told;
        // Those that don't fit are scrolled.
        let list = all.min((free - (free * 0.42).max(130.0)).max(card.y + GAP));
        let mut y = area.top() + free - list;
        self.hero(ui, Rect::from_min_max(area.min, egui::pos2(area.right(), y)), false);
        y += GAP;
        for n in &notes {
            y += n.show(ui, egui::pos2(area.left(), y), area.width()) + GAP;
        }
        if rows > 0 {
            let place = Rect::from_min_size(egui::pos2(area.left(), y), egui::vec2(area.width(), list - GAP));
            y += list;
            ui.scope_builder(UiBuilder::new().max_rect(place), |ui| {
                egui::ScrollArea::vertical().id_salt("servers").auto_shrink([false, false]).show(ui, |ui| {
                    let (r, _) = ui.allocate_exact_size(egui::vec2(place.width(), all - GAP), Sense::hover());
                    for i in 0..self.profiles.len() {
                        let at = r.min + egui::vec2((i % columns) as f32 * (card.x + GAP), (i / columns) as f32 * (card.y + GAP));
                        *pick = self.server(ui, Rect::from_min_size(at, card), i, false).or(pick.take());
                    }
                });
            });
        }
        let pill = Rect::from_min_size(egui::pos2(area.left(), y), egui::vec2(area.width(), box_h));
        ui.painter().rect_filled(pill, CornerRadius::same(PILL), PANEL);
        *go |= self.address(ui, pill.shrink(if low { 8.0 } else { 12.0 }), BG, tr("Server address or invite link"));
    }

    fn small_home(&mut self, ui: &mut Ui, rect: Rect, pick: &mut Option<Pick>, go: &mut bool) {
        const SIDE: f32 = 16.0;
        let hero = rect.with_max_y(rect.top() + (rect.height() * 0.36).clamp(150.0, 300.0));
        self.hero(ui, hero, true);
        let sheet = rect.with_min_y(hero.bottom());
        ui.painter().rect_filled(sheet, CornerRadius { nw: SURFACE, ne: SURFACE, sw: 0, se: 0 }, BG);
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
                    for (text, size, color) in [(tr("Join a TeamSpeak or DuskHope server."), 17.0, TEXT), (tr("Servers you connect to will show up here."), 14.0, MUTED)] {
                        ui.add(egui::Label::new(RichText::new(text).size(size).color(color)).wrap());
                    }
                }
                if self.updates.offer().is_some() {
                    let (r, _) = ui.allocate_exact_size(egui::vec2(list.width(), 48.0), Sense::hover());
                    newer(ui, r, &self.updates, PANEL, TEXT);
                }
            });
        });
        *go |= self.address(ui, foot, PANEL, tr("Address or invite link"));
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
            let wide = if small { (rect.height() * 0.66).min(188.0) } else { (rect.height() * 0.84).min(440.0) };
            let end = area.right() - if small { 0.0 } else { (area.width() - wide - 420.0).clamp(0.0, 72.0) };
            let face = Rect::from_min_size(egui::pos2(end - wide, rect.bottom() - wide * if small { 0.84 } else { 0.68 }), Vec2::splat(wide));
            let room = if naming && small { area.width() } else { face.left() - 16.0 - area.left() };
            if !(naming && small) && room > 90.0 {
                theme::paint_large_face(ui, face);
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

            let foot = Rect::from_min_max(egui::pos2(area.left(), area.bottom() - 44.0), area.max);
            let size = if small { 44.0 } else { 76.0_f32 }.min((foot.top() - if low { area.top() } else { gear.bottom() }) * if small { 0.42 } else { 0.5 }).max(22.0);
            let above = foot.top() - size * 0.3;
            if naming {
                let size = size.min(if small { 30.0 } else { 52.0 });
                let g = theme::line(ui, tr("What's your name?"), theme::display(size), INK, room);
                ui.painter().galley(egui::pos2(area.left(), above - g.size().y), g, INK);
                self.naming(ui, foot.with_max_x(foot.left() + room.min(400.0)));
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
            if soft(Some(icon::SLIDERS_HORIZONTAL), "", tr("Settings")).show(ui, gear, ui.scope_id().with("settings")).clicked() {
                settings::open(ui.ctx(), &mut self.panels);
            }
        });
    }

    /// The box for our own name.
    fn naming(&mut self, ui: &mut Ui, rect: Rect) {
        let save = Block { icon: None, text: tr("Save"), name: tr("Save"), fill: INK, ink: Color32::WHITE, size: 15.0 };
        let button = rect.with_min_x(rect.right() - save.width(ui) - 40.0);
        let mut name = self.home.naming.take().unwrap_or_default();
        let missing = self.show_missing && name.trim().is_empty();
        let r = theme::pill_field(ui, rect.with_max_x(button.left() - 8.0), field_id(ME), &mut name, tr("How others see you"), Color32::WHITE, missing);
        let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        let given_up = ui.input(|i| i.key_pressed(egui::Key::Escape)) && !self.home.me.is_empty();
        self.home.naming = (!given_up).then_some(name);
        if save.show(ui, button, ui.scope_id().with("save name")).clicked() || enter {
            self.finish_naming();
        }
    }

    /// The box for the address of another server. True to go there.
    fn address(&mut self, ui: &mut Ui, rect: Rect, fill: Color32, hint: &str) -> bool {
        let busy = self.busy();
        // One of the saved ones tells that itself.
        let text = if busy && self.selected.is_none() { tr("Connecting…") } else { tr("Join") };
        let join = Block { icon: None, text, name: text, fill: if busy { CARD_HOVER } else { TEXT }, ink: if busy { TEXT } else { INK }, size: 16.0 };
        let button = rect.with_min_x(rect.right() - join.width(ui) - rect.height() * 1.2);
        let missing = self.show_missing && !self.home.form && self.home.to.trim().is_empty() && !self.home.me.is_empty();
        let r = theme::pill_field(ui, rect.with_max_x(button.left() - 10.0), field_id(TO), &mut self.home.to, hint, fill, missing);
        if r.changed() {
            self.error = None;
        }
        join.show(ui, button, ui.scope_id().with("join")).clicked() || (r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)))
    }

    /// A saved connection. The button for all about it shows under the pointer, or always on a `small` screen, where
    /// there is none.
    fn server(&self, ui: &mut Ui, rect: Rect, i: usize, small: bool) -> Option<Pick> {
        let p = &self.profiles[i];
        let going = self.busy() && self.selected == Some(i);
        let resp = ui.interact(rect, ui.scope_id().with(("server", i)), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
        resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, trf("Join {}", &[p.title()])));
        let side = if small { 44.0 } else { 40.0 };
        let center = if small { egui::pos2(rect.right() - 30.0, rect.center().y) } else { egui::pos2(rect.right() - 32.0, rect.top() + 32.0) };
        let more = Rect::from_center_size(center, Vec2::splat(side));
        let more_resp = ui.interact(more, ui.scope_id().with(("edit", i)), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
        more_resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, trf("Edit {}", &[p.title()])));

        let over = resp.hovered() || more_resp.hovered();
        let (fill, text, dim) = if going { (TEXT, INK, INK) } else if over { (CARD_HOVER, TEXT, theme::SUBTLE) } else { (PANEL, TEXT, MUTED) };
        let paint = ui.painter();
        paint.rect_filled(rect, CornerRadius::same(24), fill);
        let detail = if going {
            tr("Connecting…").to_string()
        } else if p.nickname.trim() != self.home.me.trim() {
            format!("{} · {}", p.nickname, p.address)
        } else if p.name.trim().is_empty() {
            String::new()
        } else {
            p.address.clone()
        };
        let left = rect.left() + if small { 20.0 } else { 24.0 };
        let (name, below) = if small { (19.0, 14.5) } else if rect.height() < 120.0 { (18.0, 14.0) } else { (22.0, 15.0) };
        let low = if small { rect.center().y + if detail.is_empty() { 12.0 } else { 23.0 } } else { rect.bottom() - 20.0 };
        let room = rect.right() - left - if small { 60.0 } else { 56.0 };
        let mut y = low;
        if !detail.is_empty() {
            theme::paint_line(ui, egui::pos2(left, y - below * 0.65), &detail, theme::regular(below), dim, room);
            y -= below * 1.5;
        }
        theme::paint_line(ui, egui::pos2(left, y - name * 0.62), p.title(), theme::semibold(name), text, room);
        if !small {
            theme::paint_icon(ui, egui::pos2(rect.right() - 34.0, rect.bottom() - 32.0), icon::ARROW_RIGHT, 22.0, text);
        }
        if !going && (small || over || resp.has_focus() || more_resp.has_focus()) {
            if more_resp.hovered() {
                ui.painter().circle_filled(center, side * 0.5, theme::OUTLINE.gamma_multiply(0.45));
            }
            theme::paint_icon(ui, center, icon::DOTS_THREE_VERTICAL, 22.0, dim);
        }
        if more_resp.on_hover_text(tr("Edit")).clicked() {
            Some(Pick::Edit(i))
        } else {
            resp.clicked().then_some(Pick::Join(i))
        }
    }

    /// Everything about one connection. True to go there.
    fn dialog(&mut self, ctx: &egui::Context) -> bool {
        const WIDTH: f32 = 340.0;
        let (mut join, mut close, mut remove) = (false, false, false);
        let modal = egui::Modal::new(egui::Id::unique("connection")).frame(theme::menu_frame()).show(ctx, |ui| {
            ui.set_width(WIDTH);
            let title = match self.selected {
                Some(i) => self.profiles[i].title(),
                None if self.form.address.trim().is_empty() => tr("New connection"),
                None => self.form.address.trim(),
            };
            let title = theme::line(ui, title, theme::semibold(22.0), TEXT, WIDTH);
            ui.label(title);
            let height = (ctx.content_rect().height() - 220.0).max(120.0);
            egui::ScrollArea::vertical().max_height(height).show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 8.0;
                join = self.fields_ui(ui);
            });
            ui.add_space(4.0);
            ui.spacing_mut().item_spacing.y = 8.0;
            let busy = self.busy();
            join |= theme::primary_button(ui, if busy { tr("Connecting…") } else { tr("Join") }, egui::vec2(WIDTH, 48.0), !busy).clicked();
            ui.horizontal(|ui| {
                let saved = self.selected.filter(|_| !busy);
                let half = if saved.is_some() { (WIDTH - 8.0) * 0.5 } else { WIDTH };
                if saved.is_some() {
                    // It takes a second click, because the password is gone with it.
                    let id = ui.scope_id().with("sure");
                    let sure = ui.data(|d| d.get_temp::<bool>(id)).unwrap_or_default();
                    let text = if sure { theme::with_icon(icon::TRASH, tr("Sure? Click again"), 14.0, TEXT) } else { theme::with_icon(icon::TRASH, tr("Remove"), 14.0, DANGER) };
                    let r = if sure { theme::danger_button(ui, text, egui::vec2(half, 44.0)) } else { ui.add_sized([half, 44.0], egui::Button::new(text)) };
                    remove = sure && r.clicked();
                    let now = !remove && if r.clicked() { true } else { sure && !ui.input(|i| i.pointer.any_pressed()) };
                    ui.data_mut(|d| d.insert_temp(id, now));
                }
                close = ui.add_sized([half, 44.0], egui::Button::new(tr("Cancel"))).clicked();
            });
            if remove || close {
                ui.data_mut(|d| d.remove::<bool>(ui.scope_id().with("sure")));
            }
        });
        if let Some(i) = self.selected.filter(|_| remove) {
            self.delete_profile(i);
        }
        if remove || close || modal.should_close() {
            self.home.form = false;
            self.show_missing = false;
            self.error = None;
            return false;
        }
        let first_empty = [(ADDRESS, &self.form.address), (NICKNAME, &self.form.nickname)].into_iter().find(|(_, v)| v.trim().is_empty());
        if let (true, Some((label, _))) = (join, first_empty) {
            join = false;
            self.show_missing = true;
            ctx.memory_mut(|m| m.request_focus(field_id(label)));
        }
        join && !self.busy()
    }

    fn fields_ui(&mut self, ui: &mut Ui) -> bool {
        let busy = self.busy();
        let mut enter = false;
        if let Some(e) = &self.error {
            theme::notice(ui, icon::WARNING, &friendly(e), DANGER).on_hover_text(e);
        } else if self.form.invite.is_some() && !busy {
            theme::notice(ui, icon::LINK, tr("This is an invite. Press Join to go there."), ACCENT);
        }
        ui.add_enabled_ui(!busy, |ui| {
            enter |= field(ui, ADDRESS, "example.com", &mut self.form.address, false, self.show_missing);
            enter |= field(ui, NICKNAME, tr("How others see you"), &mut self.form.nickname, false, self.show_missing);
            enter |= field(ui, "Server password", tr("Leave empty if there is none"), &mut self.form.password, true, false);
            // Only for those who have an account there.
            let wanted = self.error.as_deref().is_some_and(wants_account);
            if !self.form.account.is_empty() || wanted {
                enter |= field(ui, ACCOUNT, tr("This name has an account there"), &mut self.form.account, true, wanted);
            }
            enter |= field(ui, "Connection name", tr("Shown in your list"), &mut self.form.name, false, false);
            if self.selected.is_none() {
                ui.add_space(2.0);
                theme::checkbox(ui, &mut self.form.save, tr("Save this connection"));
            }
        });
        enter && !busy
    }
}

impl Note {
    const TEXT_X: f32 = 46.0;

    fn text(&self, ui: &Ui, width: f32) -> std::sync::Arc<egui::Galley> {
        ui.painter().layout(bidi::apart(&self.text).into_owned(), theme::regular(14.5), TEXT, width - Self::TEXT_X - 20.0)
    }

    fn height(&self, ui: &Ui, width: f32) -> f32 {
        self.text(ui, width).size().y + 26.0
    }

    /// Returns how high it is.
    fn show(&self, ui: &mut Ui, at: egui::Pos2, width: f32) -> f32 {
        let text = self.text(ui, width);
        let rect = Rect::from_min_size(at, egui::vec2(width, text.size().y + 26.0));
        ui.painter().rect_filled(rect, CornerRadius::same(24), PANEL);
        theme::paint_icon(ui, egui::pos2(rect.left() + 27.0, rect.center().y), self.icon, 20.0, self.color);
        ui.painter().galley(rect.min + egui::vec2(Self::TEXT_X, 13.0), text, TEXT);
        let r = ui.interact(rect, ui.scope_id().with(&self.text), Sense::hover());
        r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, &self.text));
        r.on_hover_text(&self.more);
        rect.height()
    }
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
const TO: &str = "to";
const ADDRESS: &str = "Server address";
const NICKNAME: &str = "Nickname";
const ACCOUNT: &str = "Account password";
const OPTIONAL: [&str; 2] = ["Server password", "Connection name"];

/// Whether it was the password of our account that was missing or wrong.
fn wants_account(error: &str) -> bool {
    error.contains("this name belongs to an account") || error.contains("wrong account password")
}

/// Whether something in the dialog can put it right.
pub fn wants_form(error: &str) -> bool {
    let e = error.to_lowercase();
    wants_account(error) || ["wrong password", "serverinvalidpassword", "clientnicknameinuse", "parameterinvalidsize"].iter().any(|k| e.contains(k))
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
        ("ServerInvalidPassword", tr("Wrong server password.")),
        ("ServerMaxclientsReached", tr("This server is full.")),
        ("ClientNicknameInuse", tr("This nickname is already in use. Pick another one.")),
        ("ClientTooManyClonesConnected", tr("You are already connected to this server too many times.")),
        ("ParameterInvalidSize", tr("The server did not accept this nickname. Use 3 to 30 characters.")),
    ];
    if let Some((_, text)) = known.iter().find(|(code, _)| error.contains(code)) {
        return text.to_string();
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

/// Labeled (in English) text box, which says so while it is empty but `required`. Returns true when Enter was pressed in it.
fn field(ui: &mut Ui, label: &'static str, hint: &str, value: &mut String, password: bool, required: bool) -> bool {
    let c = theme::skin(ui);
    let missing = required && value.trim().is_empty();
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
            } else if OPTIONAL.contains(&label) {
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

#[cfg(test)]
mod tests {
    use super::{friendly, may_pass, wants_form};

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
        assert_eq!(friendly("server refused login: wrong password"), "server refused login: wrong password");
        assert_eq!(friendly("server refused login: you are banned from this server for a while: spam"), "You are banned from this server for a while: spam");
    }
}
