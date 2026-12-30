//! Managing a server: its channels, the people on it, and our own account. What we may not do is left
//! out; on TeamSpeak we don't always know, and the server refuses.

use duskhope_client_core::{
    Access, AccountInfo, BanInfo, ChannelId, ChannelNode, ChannelWish, Client, Look, Manage, Quality, ReportInfo, Rights, Role, ServerKind, UserInfo, MAX_DEPTH, MAX_NAME_LEN,
    MAX_REASON_LEN, MAX_SERVER_NAME_LEN, MAX_WHY_LEN, MIN_SECRET_LEN,
};
use eframe::egui::{self, Align2, CornerRadius, Frame, Margin, RichText, Sense, Ui};
use egui_phosphor::regular as icon;

use crate::{
    i18n::{tr, trf},
    key::{self, KeyForm},
    session::{channel_look, Ask, ChannelLook, Question, Session},
    theme::{self, base},
};

pub const WIDTH: f32 = 320.0;

pub fn role_name(role: Role) -> &'static str {
    match role {
        Role::Guest => tr("Guest"),
        Role::Member => tr("Member"),
        Role::Moderator => tr("Moderator"),
        Role::Admin => tr("Admin"),
    }
}

/// The mark of those who look after the server.
pub fn role_icon(role: Role) -> Option<&'static str> {
    match role {
        Role::Admin => Some(icon::CROWN_SIMPLE),
        Role::Moderator => Some(icon::SHIELD_CHECK),
        _ => None,
    }
}

/// The mark of somebody: what they look after, or that they play the music.
pub fn mark(u: &UserInfo) -> Option<&'static str> {
    role_icon(u.role).or(u.dj.then_some(icon::VINYL_RECORD))
}

/// Lets an account control the music, or no longer.
fn dj_box(ui: &mut Ui, account: &str, dj: bool, out: &mut Vec<Manage>) {
    let mut on = dj;
    if theme::checkbox(ui, &mut on, tr("DJ")).on_hover_text(tr("Controls the music bot")).changed() {
        out.push(Manage::SetDj { account: account.into(), on });
    }
}

// ───────────────────────── somebody in the list ─────────────────────────

/// What we may do to one person.
#[derive(Default, PartialEq, Debug)]
pub struct Powers {
    /// Move and kick.
    people: bool,
    ban: bool,
    role: bool,
    /// Make them a DJ.
    dj: bool,
    /// Take their picture away.
    pub picture: bool,
}

impl Powers {
    pub fn over(kind: ServerKind, rights: &Rights, mine: Role, user: &UserInfo, music: bool) -> Self {
        let below = kind == ServerKind::TeamSpeak || mine.over(user.role);
        let role = rights.roles && user.role != Role::Guest;
        Self { people: rights.people && below, ban: rights.ban && below, role, dj: role && music, picture: rights.drop_pictures && below }
    }
}

/// The part of a person's menu for those who manage. Returns true when the menu is done.
pub fn person(ui: &mut Ui, u: &UserInfo, powers: &Powers, rights: &Rights, out: &mut Vec<Manage>, ask: &mut Option<Question>) -> bool {
    let mut done = false;
    if rights.let_speak && (u.status.silent || u.status.granted) {
        let speak = u.status.silent;
        let (symbol, text) = if speak { (icon::MICROPHONE, tr("Let them speak")) } else { (icon::MICROPHONE_SLASH, tr("Stop letting them speak")) };
        if ui.add_sized([202.0, 32.0], egui::Button::new(theme::with_icon(symbol, text, 13.5, base().text))).clicked() {
            out.push(Manage::LetSpeak { user: u.id, speak });
            done = true;
        }
    }
    let mut button = |ui: &mut Ui, symbol, text, color, what| {
        if ui.add_sized([202.0, 32.0], egui::Button::new(theme::with_icon(symbol, text, 13.5, color))).clicked() {
            *ask = Some(what);
            done = true;
        }
    };
    if powers.people {
        button(ui, icon::ARROWS_LEFT_RIGHT, tr("Move to a channel"), base().text, Question::Move { user: u.id });
        button(ui, icon::USER_MINUS, tr("Kick"), base().danger, Question::Kick { user: u.id });
    }
    if powers.ban {
        button(ui, icon::PROHIBIT, tr("Ban"), base().danger, Question::Ban { user: u.id, minutes: Some(60) });
    }
    if powers.picture && ui.add_sized([202.0, 32.0], egui::Button::new(theme::with_icon(icon::IMAGE_BROKEN, tr("Remove their picture"), 13.5, base().danger))).clicked() {
        out.push(Manage::DropLook(Look::Person(u.name.clone())));
        done = true;
    }
    if powers.role {
        theme::section(ui, tr("Role"));
        let mut role = u.role;
        roles(ui, &mut role);
        if role != u.role {
            out.push(Manage::SetRole { account: u.name.clone(), role });
        }
    }
    if powers.dj {
        ui.add_space(4.0);
        dj_box(ui, &u.name, u.dj, out);
    }
    if !rights.groups.is_empty() {
        theme::section(ui, tr("Groups"));
        ui.visuals_mut().widgets.inactive.bg_fill = base().bg;
        egui::ScrollArea::vertical().max_height(140.0).show(ui, |ui| {
            for g in &rights.groups {
                let mut member = u.groups.contains(&g.id);
                if theme::checkbox(ui, &mut member, &g.name).changed() {
                    out.push(Manage::Group { user: u.id, group: g.id, member });
                }
            }
        });
    }
    done
}

fn roles(ui: &mut Ui, role: &mut Role) {
    theme::segmented(ui, role, &[Role::Member, Role::Moderator, Role::Admin].map(|r| (r, role_name(r))));
}

// ───────────────────────── a channel ─────────────────────────

/// What a channel is to become, while it is being typed.
pub struct ChannelForm {
    /// `None`: a new one.
    id: Option<ChannelId>,
    parent: Option<ChannelId>,
    access: Access,
    /// The accounts that were picked, kept while another choice is looked at.
    names: Vec<String>,
    /// It has a password now (TeamSpeak).
    locked: bool,
    /// The password is to change.
    change: bool,
    password: String,
    /// Everyone starts here, so it has to stay open.
    start: bool,
    quality: Quality,
    /// Whoever does nothing for so many minutes is moved here.
    idle: Option<u16>,
}

impl ChannelForm {
    pub fn new(parent: Option<ChannelId>) -> Self {
        Self { id: None, parent, access: Access::Everyone, names: Vec::new(), locked: false, change: true, password: String::new(), start: false, quality: Quality::Normal, idle: None }
    }

    pub fn of(c: &ChannelNode, all: &[ChannelNode], start: bool) -> Self {
        let access = c.access.clone().unwrap_or_default();
        let names = if let Access::Only(names) = &access { names.clone() } else { Vec::new() };
        Self { id: Some(c.id), parent: parent_of(all, c.id), access, names, locked: c.locked, change: false, start, quality: c.quality, idle: c.idle, ..Self::new(None) }
    }

    fn wish(self, name: &str) -> Manage {
        let access = if let Access::Only(_) = self.access { Access::Only(self.names) } else { self.access };
        // For a new channel, no password is no password to set.
        let password = Some(self.password).filter(|p| self.change && (self.id.is_some() || !p.is_empty()));
        let wish = ChannelWish { name: name.trim().to_string(), access, password, parent: self.parent, quality: self.quality, idle: self.idle.filter(|_| !self.start) };
        match self.id {
            Some(id) => Manage::EditChannel(id, wish),
            None => Manage::AddChannel(wish),
        }
    }
}

/// Whether channels can be inside others here.
fn nests(s: &Session) -> bool {
    s.client.kind == ServerKind::TeamSpeak || s.client.supports_changes()
}

/// Which channel one is in. They come in the order they are shown.
fn parent_of(all: &[ChannelNode], id: ChannelId) -> Option<ChannelId> {
    let at = all.iter().position(|c| c.id == id)?;
    all[..at].iter().rev().find(|c| c.depth < all[at].depth).map(|c| c.id)
}

/// Where a channel can go: not into itself, and not too deep with what is inside it.
fn places(all: &[ChannelNode], id: Option<ChannelId>) -> Vec<&ChannelNode> {
    let at = all.iter().position(|c| Some(c.id) == id);
    let inside = at.map_or(0..0, |at| at..at + 1 + all[at + 1..].iter().take_while(|c| c.depth > all[at].depth).count());
    let below = at.map_or(0, |at| all[inside.clone()].iter().map(|c| c.depth - all[at].depth).max().unwrap_or(0));
    all.iter().enumerate().filter(|(i, c)| !inside.contains(i) && usize::from(c.depth + 1 + below) <= MAX_DEPTH).map(|(_, c)| c).collect()
}

fn parent(ui: &mut Ui, form: &mut ChannelForm, all: &[ChannelNode]) {
    theme::section(ui, tr("Inside of"));
    let name = |c: &ChannelNode| format!("{}{}", "    ".repeat(c.depth.into()), c.name);
    let chosen = all.iter().find(|c| Some(c.id) == form.parent).map_or(tr("No other channel"), |c| &c.name);
    egui::ComboBox::from_id_salt("parent").width(WIDTH).selected_text(chosen).show_ui(ui, |ui| {
        ui.selectable_value(&mut form.parent, None, tr("No other channel"));
        for c in places(all, form.id) {
            ui.selectable_value(&mut form.parent, Some(c.id), name(c));
        }
    });
}

/// How a channel sounds, and whether it is where those go who do nothing.
fn set_up(ui: &mut Ui, form: &mut ChannelForm) {
    theme::section(ui, tr("Sound quality"));
    theme::segmented(ui, &mut form.quality, &[(Quality::Low, tr("Low")), (Quality::Normal, tr("Normal")), (Quality::High, tr("High"))]);
    let hint = match form.quality {
        Quality::Low => tr("Voices take half the data. For slow connections."),
        Quality::Normal => tr("Clear voices, right for most channels."),
        Quality::High => tr("The best voices, also for singing and instruments. They take more than twice the data."),
    };
    ui.add(egui::Label::new(RichText::new(hint).size(12.5).color(base().muted)).wrap());
    if form.start {
        return;
    }
    theme::section(ui, tr("Idle people"));
    let mut on = form.idle.is_some();
    ui.scope(|ui| {
        ui.visuals_mut().widgets.inactive.bg_fill = base().bg;
        if theme::checkbox(ui, &mut on, tr("Move them to this channel")).changed() {
            form.idle = on.then_some(15);
        }
    });
    if let Some(minutes) = &mut form.idle {
        let texts = [5, 15, 30, 60].map(|m: u16| (m, trf("{} min", &[&m.to_string()])));
        theme::segmented(ui, minutes, &texts.each_ref().map(|(m, text)| (*m, text.as_str())));
        let hint = tr("Whoever does not talk, write, share or watch for so long. Only one channel can do this.");
        ui.add(egui::Label::new(RichText::new(hint).size(12.5).color(base().muted)).wrap());
    }
}

/// The menu of a channel.
pub fn channel_menu(ui: &mut Ui, s: &Session, c: &ChannelNode, rights: &Rights) -> Option<Question> {
    let mut out = None;
    ui.set_width(202.0);
    ui.spacing_mut().item_spacing.y = 6.0;
    let (r, _) = ui.allocate_exact_size(egui::vec2(202.0, 20.0), Sense::hover());
    theme::paint_line(ui, r.left_center(), &c.name, theme::semibold(14.0), base().text, r.width());
    let mut button = |symbol, text, color, what: Question| {
        if ui.add_sized([202.0, 32.0], egui::Button::new(theme::with_icon(symbol, text, 13.5, color))).clicked() {
            out = Some(what);
        }
    };
    let start = s.is_start(c.id);
    if rights.edit_channels {
        button(icon::PENCIL_SIMPLE, tr("Edit channel"), base().text, Question::Channel(ChannelForm::of(c, &s.channels, start)));
    }
    if rights.add_channels && nests(s) && (s.client.kind == ServerKind::TeamSpeak || usize::from(c.depth) < MAX_DEPTH) {
        button(icon::PLUS, tr("Add a channel inside"), base().text, Question::Channel(ChannelForm::new(Some(c.id))));
    }
    if rights.drop_channels && !start {
        button(icon::TRASH, tr("Delete channel"), base().danger, Question::DropChannel { channel: c.id });
    }
    if out.is_some() {
        ui.close();
    }
    out
}

/// Whether [`channel_menu`] has anything to offer.
pub fn has_channel_menu(s: &Session, c: &ChannelNode, rights: &Rights) -> bool {
    rights.edit_channels || (rights.drop_channels && !s.is_start(c.id)) || (rights.add_channels && nests(s))
}

// ───────────────────────── dialogs ─────────────────────────

pub fn title(ui: &mut Ui, text: &str) {
    let line = theme::line(ui, text, theme::semibold(18.0), base().text, WIDTH);
    ui.label(line);
}

/// A box to type in. Returns true when Enter was pressed there.
pub fn field(ui: &mut Ui, id: &str, text: &mut String, hint: &str, password: bool, focus: &mut bool) -> bool {
    let r = Frame::new().fill(base().bg).corner_radius(CornerRadius::same(theme::ROUND)).inner_margin(Margin::symmetric(10, 9)).show(ui, |ui| {
        theme::text_box(ui, Some(egui::Id::unique(("manage", id))), text, password, |edit| {
            edit.hint_text(RichText::new(hint).color(base().muted)).desired_width(f32::INFINITY).margin(egui::Vec2::ZERO).align(Align2::LEFT_CENTER).frame(Frame::NONE)
        })
    });
    theme::field_edge(ui, r.response.rect, r.inner.has_focus(), false);
    // A dialog's first frame only measures it.
    if *focus && !ui.is_sizing_pass() {
        r.inner.request_focus();
        *focus = false;
    }
    r.inner.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter))
}

fn shorten(text: &mut String, max: usize) {
    if let Some((end, _)) = text.char_indices().nth(max) {
        text.truncate(end);
    }
}

fn accessible(ui: &mut Ui, form: &mut ChannelForm, accounts: &[AccountInfo]) {
    theme::section(ui, tr("Who may enter"));
    if form.start {
        ui.label(RichText::new(tr("Everyone starts here, so it stays open to all.")).size(12.5).color(base().muted));
        return;
    }
    let mut kind = match form.access {
        Access::Everyone => 0,
        Access::Members => 1,
        Access::Moderators => 2,
        Access::Only(_) => 3,
    };
    theme::segmented(ui, &mut kind, &[(0, tr("Everyone")), (1, tr("Members")), (2, tr("Staff")), (3, tr("Chosen"))]);
    form.access = match kind {
        0 => Access::Everyone,
        1 => Access::Members,
        2 => Access::Moderators,
        _ => Access::Only(Vec::new()),
    };
    let hint = match kind {
        0 => tr("Everyone on the server."),
        1 => tr("Everyone with an account."),
        2 => tr("Moderators and admins."),
        _ => tr("The people you pick here, and admins."),
    };
    ui.label(RichText::new(hint).size(12.5).color(base().muted));
    if kind < 3 {
        return;
    }
    egui::ScrollArea::vertical().max_height(150.0).show(ui, |ui| {
        ui.visuals_mut().widgets.inactive.bg_fill = base().bg;
        // Admins get in anyway.
        for a in accounts.iter().filter(|a| a.role != Role::Admin) {
            let mut picked = form.names.contains(&a.name);
            if theme::checkbox(ui, &mut picked, &a.name).changed() {
                form.names.retain(|n| *n != a.name);
                form.names.extend(picked.then(|| a.name.clone()));
            }
        }
        if accounts.iter().all(|a| a.role == Role::Admin) {
            ui.label(RichText::new(tr("Nobody else has an account yet.")).size(12.5).color(base().muted));
        }
    });
}

/// Draw the dialog for a question about managing. Returns the question again unless it is over.
pub fn dialog(ctx: &egui::Context, s: &mut Session, mut ask: Ask) -> Option<Ask> {
    let (mut done, mut cancel) = (false, false);
    let mut out = Vec::new();
    let modal = egui::Modal::new(egui::Id::unique("manage")).frame(theme::menu_frame()).show(ctx, |ui| {
        ui.set_width(WIDTH);
        ui.spacing_mut().item_spacing.y = 10.0;
        let (button, color) = match &mut ask.what {
            Question::Move { user } => {
                title(ui, &trf("Move {} to", &[&s.name(*user)]));
                let from = s.users.get(user).map(|u| u.channel);
                egui::ScrollArea::vertical().max_height(320.0).show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 2.0;
                    for c in s.channels.iter().filter(|c| Some(c.id) != from && channel_look(c) == ChannelLook::Normal) {
                        let (r, resp) = ui.allocate_exact_size(egui::vec2(WIDTH, 32.0), Sense::click());
                        resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &c.name));
                        if resp.hovered() {
                            ui.painter().rect_filled(r, CornerRadius::same(theme::ROUND), base().hover);
                        }
                        let x = r.left() + 10.0 + f32::from(c.depth) * 14.0;
                        ui.painter().text(egui::pos2(x, r.center().y), Align2::LEFT_CENTER, icon::SPEAKER_SIMPLE_HIGH, theme::icons(16.0), base().muted);
                        theme::paint_line(ui, egui::pos2(x + 24.0, r.center().y), &c.name, theme::regular(14.0), base().text, r.right() - x - 32.0);
                        if resp.clicked() {
                            out.push(Manage::Move { user: *user, channel: c.id });
                        }
                    }
                });
                (None, base().text)
            }
            Question::Kick { user } => {
                title(ui, &trf("Kick {}", &[&s.name(*user)]));
                ui.label(RichText::new(tr("They can come back.")).size(12.5).color(base().muted));
                done |= field(ui, "reason", &mut ask.input, tr("Why (optional)"), false, &mut ask.focus);
                shorten(&mut ask.input, MAX_REASON_LEN);
                (Some(tr("Kick")), base().danger)
            }
            Question::Ban { user, minutes } => {
                title(ui, &trf("Ban {}", &[&s.name(*user)]));
                theme::segmented(ui, minutes, &[(Some(60), tr("1 hour")), (Some(24 * 60), tr("1 day")), (None, tr("Forever"))]);
                done |= field(ui, "reason", &mut ask.input, tr("Why (optional)"), false, &mut ask.focus);
                shorten(&mut ask.input, MAX_REASON_LEN);
                let note = match s.client.kind {
                    ServerKind::Dusk => tr("Also keeps out others on the same internet connection."),
                    ServerKind::TeamSpeak if s.client.rights().bans => tr("You can lift it again under “Admin key”."),
                    ServerKind::TeamSpeak => "",
                };
                if !note.is_empty() {
                    ui.label(RichText::new(note).size(12.5).color(base().muted));
                }
                (Some(tr("Ban")), base().danger)
            }
            Question::Channel(form) => {
                title(ui, if form.id.is_some() { tr("Edit channel") } else { tr("Add a channel") });
                done |= field(ui, "channel", &mut ask.input, tr("Channel name"), false, &mut ask.focus);
                shorten(&mut ask.input, MAX_NAME_LEN);
                if s.client.kind == ServerKind::Dusk {
                    let accounts = s.people.as_ref().map_or(&[][..], |(a, _)| a);
                    let room = (ctx.content_rect().height() - 230.0).max(120.0);
                    egui::ScrollArea::vertical().id_salt("channel").max_height(room).show(ui, |ui| {
                        accessible(ui, form, accounts);
                        if s.client.supports_changes() && !form.start {
                            parent(ui, form, &s.channels);
                        }
                        if s.client.supports_looks() {
                            set_up(ui, form);
                        }
                    });
                } else {
                    if form.id.is_some() {
                        ui.visuals_mut().widgets.inactive.bg_fill = base().bg;
                        theme::checkbox(ui, &mut form.change, tr("Change the password"));
                    }
                    if form.change {
                        let hint = if form.locked { tr("Empty: no password any more") } else { tr("Password (optional)") };
                        done |= field(ui, "password", &mut form.password, hint, true, &mut false);
                    }
                }
                (Some(if form.id.is_some() { tr("Save") } else { tr("Add") }), base().text)
            }
            Question::DropChannel { channel } => {
                let name = s.channels.iter().find(|c| c.id == *channel).map_or(String::new(), |c| c.name.clone());
                title(ui, &trf("Delete {}?", &[&name]));
                let what = match s.client.kind {
                    ServerKind::Dusk => tr("Its messages and files are deleted too. Whoever is in it goes back to the first channel."),
                    ServerKind::TeamSpeak => tr("The channels inside it are deleted too."),
                };
                ui.add(egui::Label::new(RichText::new(what).size(12.5).color(base().muted)).wrap());
                if s.client.kind == ServerKind::Dusk && s.channels.iter().any(|c| parent_of(&s.channels, c.id) == Some(*channel)) {
                    ui.add(egui::Label::new(RichText::new(tr("The channels inside it are deleted too.")).size(12.5).color(base().danger)).wrap());
                }
                (Some(tr("Delete channel")), base().danger)
            }
            Question::DropLine { file, .. } => {
                title(ui, tr("Delete this message?"));
                let what = if *file { tr("Its file is deleted too, for everyone.") } else { tr("It is gone for everyone.") };
                ui.add(egui::Label::new(RichText::new(what).size(12.5).color(base().muted)).wrap());
                (Some(tr("Delete")), base().danger)
            }
            Question::DropFile { file } => {
                title(ui, &trf("Delete {}?", &[&file.name]));
                ui.add(egui::Label::new(RichText::new(tr("It is gone for everyone.")).size(12.5).color(base().muted)).wrap());
                (Some(tr("Delete")), base().danger)
            }
            Question::Report { about, line, said, .. } => {
                title(ui, &trf("Report {}", &[about]));
                let to = match s.client.kind {
                    ServerKind::Dusk => tr("The moderators of this server get this, with your name. They decide what to do."),
                    ServerKind::TeamSpeak => tr("Those who run this server get this as a complaint, with your name."),
                };
                ui.add(egui::Label::new(RichText::new(to).size(12.5).color(base().muted)).wrap());
                if !said.is_empty() {
                    let cut: String = said.chars().take(160).collect();
                    ui.add(egui::Label::new(RichText::new(crate::bidi::apart(&format!("“{cut}”"))).size(13.0).color(base().text)).wrap());
                    if line.is_none() {
                        ui.add(egui::Label::new(RichText::new(tr("What they wrote is sent along.")).size(12.5).color(base().muted)).wrap());
                    }
                }
                done |= field(ui, "report", &mut ask.input, tr("What is wrong?"), false, &mut ask.focus);
                shorten(&mut ask.input, MAX_WHY_LEN);
                (Some(tr("Report")), base().danger)
            }
            Question::Told(text) => {
                ui.add(egui::Label::new(RichText::new(text.as_str()).size(14.0).color(base().text)).wrap());
                (None, base().text)
            }
            Question::Rename => {
                title(ui, tr("Rename the server"));
                ui.add(egui::Label::new(RichText::new(tr("Everyone here sees this name, unless they gave the server one of their own.")).size(12.5).color(base().muted)).wrap());
                done |= field(ui, "server", &mut ask.input, tr("Server name"), false, &mut ask.focus);
                shorten(&mut ask.input, MAX_SERVER_NAME_LEN);
                (Some(tr("Save")), base().text)
            }
            Question::People => {
                match s.client.kind {
                    ServerKind::Dusk => people(ui, s, &mut out),
                    ServerKind::TeamSpeak => crate::bans::show(ui, &mut s.bans, &mut out),
                }
                (None, base().text)
            }
            Question::ChannelPassword { .. } | Question::Poke { .. } | Question::Server => (None, base().text),
        };
        ui.horizontal(|ui| match button {
            Some(text) => {
                let half = egui::vec2((WIDTH - 8.0) * 0.5, 40.0);
                done |= if color == base().danger {
                    let text = RichText::new(text).font(theme::semibold(14.0)).color(theme::NIGHT.text);
                    theme::danger_button(ui, text, half).clicked()
                } else {
                    theme::primary_button(ui, text, half, true).clicked()
                };
                cancel = ui.add_sized(half, egui::Button::new(tr("Cancel"))).clicked();
            }
            None => cancel = ui.add_sized([WIDTH, 40.0], egui::Button::new(tr("Close"))).clicked(),
        });
    });
    let moved = out.iter().any(|m| matches!(m, Manage::Move { .. }));
    out.into_iter().for_each(|m| s.client.manage(m));
    if cancel || moved || modal.should_close() {
        return None;
    }
    if !done || (matches!(ask.what, Question::Channel(_) | Question::Rename | Question::Report { .. }) && ask.input.trim().is_empty()) {
        return Some(ask);
    }
    let reason = ask.input.trim().to_string();
    match ask.what {
        Question::Kick { user } => s.client.manage(Manage::Kick { user, reason }),
        Question::Ban { user, minutes } => s.client.manage(Manage::Ban { user, reason, minutes }),
        Question::Channel(form) => s.client.manage(form.wish(&ask.input)),
        Question::Rename => s.client.manage(Manage::Rename(reason)),
        Question::Report { about, user, line, said } => s.client.manage(Manage::Report { about, user, line, said, why: reason }),
        Question::DropChannel { channel } => s.client.manage(Manage::DropChannel(channel)),
        Question::DropLine { id, .. } => s.client.drop_line(id),
        Question::DropFile { file } => s.client.drop_file(file.id),
        _ => {}
    }
    None
}

/// Accounts and bans of a DuskHope server.
fn people(ui: &mut Ui, s: &Session, out: &mut Vec<Manage>) {
    title(ui, tr("Members and bans"));
    let Some((accounts, bans)) = &s.people else {
        ui.label(RichText::new(tr("Loading…")).color(base().muted));
        return;
    };
    let me = s.users.get(&s.me).map_or("", |u| &u.name);
    egui::ScrollArea::vertical().max_height(400.0).show(ui, |ui| {
        ui.set_width(WIDTH - 10.0);
        if !s.reports.is_empty() {
            theme::section(ui, tr("Reports"));
            s.reports.iter().for_each(|r| report(ui, r, out));
            ui.add_space(8.0);
        }
        for a in accounts {
            let mine = crate::session::same_name(&a.name, me);
            let dj = s.player.djs.contains(&a.name);
            ui.horizontal(|ui| {
                let line = theme::line(ui, &a.name, theme::semibold(13.5), base().text, 170.0);
                ui.label(line);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if mine {
                        ui.label(RichText::new(role_name(a.role)).size(12.5).color(base().muted));
                        if s.player.there() {
                            dj_box(ui, &a.name, dj, out);
                        }
                        return;
                    }
                    // The first click only asks.
                    let id = egui::Id::unique(("drop account", &a.name));
                    if ui.data(|d| d.get_temp(id).unwrap_or(false)) {
                        if ui.button(RichText::new(tr("Really delete?")).size(12.5).color(base().danger)).clicked() {
                            out.push(Manage::DropAccount(a.name.clone()));
                            ui.data_mut(|d| d.remove::<bool>(id));
                        }
                    } else if theme::icon_button(ui, icon::TRASH, tr("Delete the account"), base().muted).clicked() {
                        ui.data_mut(|d| d.insert_temp(id, true));
                    }
                    if s.player.there() {
                        dj_box(ui, &a.name, dj, out);
                    }
                });
            });
            if !mine {
                let mut role = a.role;
                ui.push_id(("role", &a.name), |ui| roles(ui, &mut role));
                if role != a.role {
                    out.push(Manage::SetRole { account: a.name.clone(), role });
                }
            }
            ui.add_space(4.0);
        }
        theme::section(ui, tr("Banned"));
        if bans.is_empty() {
            ui.label(RichText::new(tr("Nobody is banned.")).size(12.5).color(base().muted));
        }
        for b in bans {
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 2.0;
                    let line = theme::line(ui, &b.name, theme::semibold(13.5), base().text, 200.0);
                    ui.label(line);
                    let line = theme::line(ui, &about(b), theme::regular(12.0), base().muted, 200.0);
                    ui.label(line).on_hover_text(about(b));
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button(RichText::new(tr("Lift the ban")).size(12.5)).clicked() {
                        out.push(Manage::Unban(b.id));
                    }
                });
            });
        }
    });
}

fn report(ui: &mut Ui, r: &ReportInfo, out: &mut Vec<Manage>) {
    let wrapped = |ui: &mut Ui, text: &str, size, color| drop(ui.add(egui::Label::new(RichText::new(crate::bidi::apart(text)).size(size).color(color)).wrap()));
    ui.push_id(("report", r.id), |ui| {
        ui.spacing_mut().item_spacing.y = 3.0;
        ui.horizontal(|ui| {
            let line = theme::line(ui, &r.about, theme::semibold(13.5), base().text, 200.0);
            ui.label(line);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.button(RichText::new(tr("Dealt with")).size(12.5)).clicked() {
                    out.push(Manage::CloseReport(r.id));
                }
            });
        });
        wrapped(ui, &r.why, 13.0, base().text);
        if !r.said.is_empty() {
            wrapped(ui, &format!("“{}”", r.said), 12.5, base().muted);
            if !r.sure {
                wrapped(ui, tr("That is what the one who reported it says. The server does not have the message."), 12.0, base().muted);
            }
        }
        let when = chrono::DateTime::from_timestamp_millis(r.ts_ms as i64).map_or(String::new(), |t| t.with_timezone(&chrono::Local).format("%Y-%m-%d %H:%M").to_string());
        wrapped(ui, &trf("{}, by {}", &[&when, &r.by]), 12.0, base().muted);
        ui.add_space(6.0);
    });
}

fn about(b: &BanInfo) -> String {
    let until = b.until_ms.and_then(|ms| chrono::DateTime::from_timestamp_millis(ms as i64));
    let mut text = match until {
        Some(t) => trf("until {}, by {}", &[&t.with_timezone(&chrono::Local).format("%Y-%m-%d %H:%M").to_string(), &b.by]),
        None => trf("forever, by {}", &[&b.by]),
    };
    if !b.reason.is_empty() {
        text += &format!(" · {}", b.reason);
    }
    text
}

// ───────────────────────── our account ─────────────────────────

/// Making an account, or changing its password.
#[derive(Default)]
pub struct AccountForm {
    input: String,
    show: bool,
    focus: bool,
    waiting: bool,
    pub answer: Option<Result<(), String>>,
    /// Sent, but the server has not agreed yet.
    pub sent: Option<String>,
    /// The password is not theirs, but one that came with the admin key.
    pub made: bool,
    /// This connection is not saved, and neither is the password.
    pub unsaved: bool,
    /// They want to delete it, and are asked once more.
    pub dropping: bool,
}

impl AccountForm {
    /// The password to keep, if the server took it.
    pub fn answer(&mut self, r: Result<(), String>) -> Option<String> {
        self.waiting = false;
        let sent = self.sent.take().filter(|_| r.is_ok());
        if self.made {
            // The key says how it went.
            self.made = r.is_ok();
        } else {
            self.answer = Some(r);
        }
        sent
    }

    /// Our own password is on its way, for whoever only has the admin key.
    pub fn make(&mut self, secret: String) {
        (self.sent, self.made, self.waiting, self.answer) = (Some(secret), true, true, None);
    }
}

/// The button above the chat of a DuskHope server, and its popup. Returns true to show who has an account.
pub fn account_button(ui: &mut Ui, b: &egui::Response, client: &Client, me: &UserInfo, form: &mut AccountForm, key: &mut KeyForm) -> bool {
    if b.clicked() {
        form.answer = None;
        form.focus = me.role == Role::Guest;
        key.opened(false);
    }
    let mut people = false;
    let open = egui::Popup::menu(b)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .align(egui::RectAlign::TOP_START)
        .width(WIDTH)
        .layout(egui::Layout::top_down(egui::Align::Min))
        .frame(theme::menu_frame())
        .style(theme::form)
        .show(|ui| people = account(ui, client, me, form, key));
    if open.is_none() {
        forget(ui, form, key);
    }
    people
}

/// What is about us was opened from a menu.
pub fn opened(s: &mut Session) {
    let teamspeak = s.client.kind == ServerKind::TeamSpeak;
    s.account.answer = None;
    s.account.focus = !teamspeak && s.users.get(&s.me).is_some_and(|me| me.role == Role::Guest);
    s.key.opened(teamspeak);
}

/// It was closed: drop what was typed.
pub fn forget(ui: &Ui, form: &mut AccountForm, key: &mut KeyForm) {
    key.forget(ui);
    form.dropping = false;
    if !form.input.is_empty() {
        form.input.clear();
        ui.data_mut(|d| d.remove::<egui::text_edit::TextEditState>(egui::Id::unique(("manage", "secret"))));
    }
}

pub fn account(ui: &mut Ui, client: &Client, me: &UserInfo, form: &mut AccountForm, key: &mut KeyForm) -> bool {
    ui.set_width(292.0);
    ui.spacing_mut().item_spacing.y = 8.0;
    let guest = me.role == Role::Guest;
    let heading = theme::line(ui, &me.name, theme::semibold(18.0), base().text, 292.0);
    ui.label(heading);
    let what = if guest { tr("With an account, nobody else can use your name here.") } else { role_name(me.role) };
    ui.add(egui::Label::new(RichText::new(what).size(12.5).color(base().muted)).wrap());
    let mut enter = false;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        ui.allocate_ui(egui::vec2(256.0, 38.0), |ui| {
            enter = field(ui, "secret", &mut form.input, if guest { tr("Choose a password") } else { tr("New password") }, !form.show, &mut form.focus);
        });
        let (symbol, tip) = if form.show { (icon::EYE_SLASH, tr("Hide the password")) } else { (icon::EYE, tr("Show the password")) };
        if theme::icon_button(ui, symbol, tip, base().muted).clicked() {
            form.show = !form.show;
        }
    });
    let long_enough = form.input.chars().count() >= MIN_SECRET_LEN;
    if !form.input.is_empty() && !long_enough {
        ui.label(RichText::new(trf("At least {} characters", &[&MIN_SECRET_LEN.to_string()])).size(12.5).color(base().muted));
    }
    let ready = long_enough && !form.waiting;
    let text = match (form.waiting, guest) {
        (true, _) => tr("Waiting for the server…"),
        (_, true) => tr("Make an account"),
        _ => tr("Change the password"),
    };
    let clicked = theme::primary_button(ui, text, egui::vec2(292.0, 40.0), ready).clicked();
    if ready && (clicked || enter) {
        let secret = std::mem::take(&mut form.input);
        client.set_secret(secret.clone());
        (form.sent, form.made, form.waiting, form.answer) = (Some(secret), false, true, None);
    }
    match &form.answer {
        Some(Ok(())) => ui.label(RichText::new(tr("Saved. You will need this password with your name.")).color(base().green)),
        Some(Err(e)) => ui.add(egui::Label::new(RichText::new(e).color(base().danger)).wrap()),
        None => ui.response(),
    };
    if me.role != Role::Admin {
        ui.add_space(4.0);
        ui.label(RichText::new(tr("Admin key")).font(theme::semibold(13.5)));
        if guest {
            ui.add(egui::Label::new(RichText::new(tr("Is this your server? Paste its key, and you are its admin. You need no password for that.")).size(12.5).color(base().muted)).wrap());
        }
        key::entry(ui, client, key);
    } else if key.accepted() {
        ui.label(RichText::new(tr("Key accepted.")).color(base().green));
    }
    if form.made && !guest {
        let (text, color) = if form.unsaved {
            (tr("This connection is not saved. Choose a password above, or you can't come back as admin."), base().danger)
        } else {
            (tr("This device keeps the password of your new account. Choose your own above to use it on others, too."), base().muted)
        };
        ui.add(egui::Label::new(RichText::new(text).size(12.5).color(color)).wrap());
    }
    let mut people = false;
    if me.role >= Role::Moderator {
        ui.add_space(4.0);
        let text = theme::with_icon(icon::USERS_THREE, tr("Members and bans"), 13.5, base().text);
        people = ui.add_sized([292.0, 34.0], egui::Button::new(text)).clicked();
        if people {
            ui.close();
        }
    }
    if !guest && client.may_drop_account() {
        ui.add_space(4.0);
        drop_account(ui, client, me, form);
    }
    people
}

/// Our own, once we have been asked again.
fn drop_account(ui: &mut Ui, client: &Client, me: &UserInfo, form: &mut AccountForm) {
    if !form.dropping {
        let text = theme::with_icon(icon::TRASH, tr("Delete my account"), 13.5, base().danger);
        form.dropping = ui.add_sized([292.0, 34.0], egui::Button::new(text)).clicked();
        return;
    }
    let what = tr("This deletes your account on this server, your picture, and the messages and files that you sent with it. It can't be undone.");
    ui.add(egui::Label::new(RichText::new(what).size(12.5).color(base().text)).wrap());
    if me.role == Role::Admin {
        ui.add(egui::Label::new(RichText::new(tr("If you are the only admin, nobody can manage the server until somebody uses its admin key.")).size(12.5).color(base().danger)).wrap());
    }
    ui.horizontal(|ui| {
        let half = egui::vec2((292.0 - 8.0) * 0.5, 38.0);
        ui.spacing_mut().item_spacing.x = 8.0;
        if theme::danger_button(ui, RichText::new(tr("Delete")).font(theme::semibold(14.0)).color(theme::NIGHT.text), half).clicked() {
            client.manage(Manage::DropMe);
            form.dropping = false;
            ui.close();
        }
        if ui.add_sized(half, egui::Button::new(tr("Cancel"))).clicked() {
            form.dropping = false;
        }
    });
}

/// Ask before going on, with everything the question needs.
pub fn start(s: &mut Session, what: Question) {
    let accounts = matches!(what, Question::People | Question::Channel(_)) && s.client.kind == ServerKind::Dusk;
    if accounts {
        s.people = None;
        s.client.manage(Manage::People);
    } else if matches!(what, Question::People) {
        s.bans = Default::default();
        s.client.manage(Manage::People);
    }
    let name = match &what {
        Question::Channel(ChannelForm { id: Some(id), .. }) => s.channels.iter().find(|c| c.id == *id).map(|c| c.name.clone()),
        Question::Rename => Some(crate::invite::clean(&s.server_name, MAX_SERVER_NAME_LEN)),
        _ => None,
    };
    s.ask(what);
    if let (Some(ask), Some(name)) = (&mut s.ask, name) {
        ask.input = name;
    }
}

/// Whether [`dialog`] is the one to draw it.
pub fn is_ours(what: &Question) -> bool {
    !matches!(what, Question::ChannelPassword { .. } | Question::Poke { .. } | Question::Server)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn channels_go_only_where_there_is_room() {
        let all: Vec<ChannelNode> = [(1, 0), (2, 0), (3, 1), (4, 2), (5, 0)].map(|(id, depth)| ChannelNode { id, depth, ..Default::default() }).into();
        assert_eq!([1, 3, 4, 5].map(|id| parent_of(&all, id)), [None, Some(2), Some(3), None]);
        let ids = |id| places(&all, id).iter().map(|c| c.id).collect::<Vec<_>>();
        assert_eq!((ids(None), ids(Some(3)), ids(Some(2))), (vec![1, 2, 3, 4, 5], vec![1, 2, 5], vec![1, 5]));
        let deep: Vec<ChannelNode> = (0..=MAX_DEPTH as u8).map(|d| ChannelNode { id: d.into(), depth: d, ..Default::default() }).collect();
        assert_eq!(places(&deep, None).len(), MAX_DEPTH);
    }

    #[test]
    fn offers_only_what_is_allowed() {
        let user = |role| UserInfo { role, ..Default::default() };
        let staff = Rights { people: true, ban: true, ..Default::default() };
        let over = |rights: &Rights, mine, theirs| Powers::over(ServerKind::Dusk, rights, mine, &user(theirs), true);
        assert_eq!(over(&staff, Role::Moderator, Role::Member), Powers { people: true, ban: true, role: false, ..Default::default() });
        assert_eq!(over(&staff, Role::Moderator, Role::Moderator), Powers::default());
        assert_eq!(over(&Rights::default(), Role::Member, Role::Guest), Powers::default());
        let admin = Rights { roles: true, ..staff.clone() };
        assert_eq!(over(&admin, Role::Admin, Role::Admin), Powers { people: false, ban: false, role: true, dj: true, picture: false });
        let pictures = Rights { drop_pictures: true, ..staff.clone() };
        assert!(over(&pictures, Role::Moderator, Role::Member).picture && !over(&pictures, Role::Moderator, Role::Admin).picture);
        assert!(!over(&admin, Role::Admin, Role::Guest).role, "without an account there is no role");
        // TeamSpeak has no such roles; its server decides.
        assert!(Powers::over(ServerKind::TeamSpeak, &staff, Role::Guest, &user(Role::Guest), false).ban);
    }

    #[test]
    fn a_channel_changes_as_it_was_typed() {
        let edit = |form: ChannelForm| match form.wish(" Games ") {
            Manage::EditChannel(5, w) | Manage::AddChannel(w) => w,
            other => panic!("{other:?}"),
        };
        let old = ChannelNode { id: 5, locked: true, access: Some(Access::Only(vec!["ali".into()])), ..Default::default() };
        let same = edit(ChannelForm::of(&old, &[], false));
        assert_eq!((same.name.as_str(), &same.password, &same.access), ("Games", &None, old.access.as_ref().unwrap()));
        assert_eq!(edit(ChannelForm { change: true, ..ChannelForm::of(&old, &[], false) }).password.as_deref(), Some(""), "takes the password away");
        let new = edit(ChannelForm::new(Some(3)));
        assert_eq!((new.password, new.parent, new.access), (None, Some(3), Access::Everyone));
        let afk = ChannelNode { id: 5, quality: Quality::High, idle: Some(30), ..Default::default() };
        let ways = [false, true].map(|start| edit(ChannelForm::of(&afk, &[], start))).map(|w| (w.quality, w.idle));
        assert_eq!(ways, [(Quality::High, Some(30)), (Quality::High, None)]);
        assert_eq!(edit(ChannelForm { password: "x".into(), ..ChannelForm::new(None) }).password.as_deref(), Some("x"));
    }
}
