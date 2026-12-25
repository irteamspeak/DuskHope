//! The screen shown while connected. Only what is visible is laid out, and nothing here asks for
//! repaints unless something on screen is moving, so an idle window costs nothing.

use std::{
    collections::HashMap,
    time::{Duration, Instant},
};

use duskhope_client_core::{ChannelId, FileInfo, Manage, MicMode, ServerKind, TlsTrust, UserId, UserInfo};
use eframe::egui::{self, Align2, Color32, CornerRadius, Frame, Margin, Pos2, Rect, RichText, Sense, Ui};
use egui_phosphor::regular as icon;

use crate::{
    chat_ui, human,
    i18n::{problem, tr, trf, Lang},
    manage, mirror,
    music::{is_bot, Here, Music},
    files::{self, Chosen},
    devices::Devices,
    session::{channel_look, Align, ChannelLook, Question, Session},
    sounds::{Ask, Sounds},
    store::Settings,
    theme::{self, ACCENT, BG, CARD, CARD_HOVER, DANGER, GREEN, HEADER, MUTED, PANEL, SUBTLE, TEXT},
    wake_app,
};

const CHANNEL_ROW: f32 = 32.0;
const DIVIDER_ROW: f32 = 17.0;
const USER_ROW: f32 = 30.0;
/// How long the button says that the invite link was copied.
const COPIED: Duration = Duration::from_secs(2);

/// Narrower than this, an open dock takes the place of the chat.
const DOCK_BESIDE_CHAT: f32 = 700.0;
/// Below this the window can't hold the channel list and a docked panel.
pub const NARROW: f32 = 600.0;

#[derive(PartialEq, Clone, Copy)]
pub enum Dock {
    Sounds,
    Music,
}

/// Panels that outlive a connection.
pub struct Panels {
    pub dock: Option<Dock>,
    /// On a narrow screen: show the chat, not the channels.
    pub chat: bool,
    pub sounds: Sounds,
    pub music: Music,
    pub settings: Settings,
    pub devices: Devices,
}

impl Panels {
    /// Go back one step on a narrow screen. False when already at the channels.
    #[cfg_attr(not(target_os = "android"), allow(dead_code))]
    pub fn back(&mut self, s: &mut Session) -> bool {
        if s.viewing.take().is_some() || s.reply.take().is_some() || s.ask.take().is_some() || self.dock.take().is_some() {
            return true;
        }
        // Both: a private chat is open and in front.
        let talk = s.talk.take().is_some();
        std::mem::take(&mut self.chat) || talk
    }
}

/// Title row of a docked panel. `buttons` go on the right, starting from the edge.
pub fn dock_header(ui: &mut Ui, title: &str, buttons: impl FnOnce(&mut Ui)) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), HEADER), Sense::hover());
    theme::paint_line(ui, Pos2::new(rect.left() + 14.0, rect.center().y), title, theme::semibold(15.0), TEXT, rect.width() - 130.0);
    theme::hline(ui, rect.x_range(), rect.bottom() - 0.5);
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(rect.shrink2(egui::vec2(10.0, 0.0))).layout(egui::Layout::right_to_left(egui::Align::Center)));
    child.spacing_mut().item_spacing.x = 2.0;
    buttons(&mut child);
    ui.add_space(2.0);
}

fn dock(ui: &mut Ui, s: &Session, panels: &mut Panels, dock: Dock) {
    let close = match dock {
        Dock::Sounds => match panels.sounds.ui(ui, &s.client) {
            Some(Ask::Pick) => {
                files::sounds();
                false
            }
            Some(Ask::Close) => true,
            None => false,
        },
        Dock::Music => {
            let names = |id| s.channels.iter().find(|c| c.id == id).map_or_else(String::new, |c| c.name.clone());
            let channel = s.my_channel();
            let bot_here = s.users.values().any(|u| u.channel == channel && is_bot(&u.name));
            let here = Here { client: &s.client, address: &s.address, channel, channel_name: &names(channel), names: &names, bot_here };
            panels.music.ui(ui, &here)
        }
    };
    if close {
        panels.dock = None;
    }
}

/// Draw the session. Returns true when the user wants to leave.
pub fn show(ui: &mut Ui, s: &mut Session, panels: &mut Panels) -> bool {
    let ctx = ui.ctx().clone();
    question(&ctx, s);
    chat_ui::viewer(&ctx, s);
    for c in files::take() {
        let ctx = ctx.clone();
        let wake = move || wake_app(&ctx);
        match c {
            Chosen::Upload(path) => s.upload(path, wake),
            Chosen::Save(file, to) => s.download(file, to, wake),
            Chosen::Sounds(paths) => panels.sounds.add(paths),
        }
    }
    // Push-to-talk: hold ` (backtick) while no text box has focus.
    let ptt = ctx.input(|i| i.key_down(egui::Key::Backtick)) && !ctx.egui_wants_keyboard_input();
    s.client.set_ptt(ptt);

    // The music bot belongs to TeamSpeak servers.
    let open = panels.dock.filter(|d| *d != Dock::Music || s.client.kind == ServerKind::TeamSpeak);
    // On a phone held upright there is no room beside the channels: the panel takes the screen.
    if let Some(d) = open.filter(|_| ui.available_width() < NARROW) {
        egui::CentralPanel::default().frame(Frame::new().fill(PANEL)).show(ui, |ui| dock(ui, s, panels, d));
        return false;
    }

    let mut leave = false;
    let mut to_chat = false;
    let narrow = ui.available_width() < NARROW;
    let side = |ui: &mut Ui| {
        ui.spacing_mut().item_spacing = egui::Vec2::ZERO;
        leave = server_header(ui, s);
        let foot = Frame::new().inner_margin(Margin::same(8));
        egui::Panel::bottom("me").resizable(false).show_separator_line(false).frame(foot).show(ui, |ui| voice_card(ui, s, &mut panels.settings, &mut panels.devices));
        if narrow {
            let foot = Frame::new().inner_margin(Margin { left: 8, right: 8, top: 8, bottom: 0 });
            egui::Panel::bottom("to-chat").resizable(false).show_separator_line(false).frame(foot).show(ui, |ui| {
                let text = theme::with_icon(icon::CHATS_CIRCLE, tr("Chat and sounds"), 14.0, TEXT);
                to_chat = ui.add_sized([ui.available_width(), 42.0], egui::Button::new(text)).clicked();
            });
        }
        to_chat |= channel_tree(ui, s, &mut panels.settings) && narrow;
    };
    let frame = Frame::new().fill(PANEL);
    // A narrow screen has room for the channels or the chat, not both.
    if !narrow {
        egui::Panel::left("side").exact_size(264.0).resizable(false).frame(frame).show(ui, side);
    } else if !panels.chat {
        egui::CentralPanel::default().frame(frame).show(ui, side);
        if to_chat {
            panels.chat = true;
            ctx.request_repaint();
        }
        return leave;
    }

    let my_ch = s.my_channel();
    if let Some(d) = open {
        let frame = Frame::new().fill(PANEL);
        if ui.available_width() < DOCK_BESIDE_CHAT {
            egui::CentralPanel::default().frame(frame).show(ui, |ui| dock(ui, s, panels, d));
            return leave;
        }
        egui::Panel::right("dock").exact_size(340.0).resizable(false).frame(frame).show(ui, |ui| dock(ui, s, panels, d));
    }
    match s.talk {
        Some(i) => talk_header(ui, s, i, panels, narrow),
        None => channel_header(ui, s, my_ch, panels, narrow),
    }
    chat_ui::composer(ui, s);
    if !s.transfers.is_empty() {
        let frame = Frame::new().fill(BG).inner_margin(Margin::symmetric(16, 4));
        egui::Panel::bottom("transfers").resizable(false).show_separator_line(false).frame(frame).show(ui, |ui| transfers(ui, s));
    }
    egui::CentralPanel::default().frame(Frame::new().fill(BG)).show(ui, |ui| chat_ui::chat(ui, s));
    leave
}

// ───────────────────────── sidebar ─────────────────────────

fn server_header(ui: &mut Ui, s: &mut Session) -> bool {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), HEADER), Sense::hover());
    let (trust, color, tip) = match &s.client.tls_trust {
        TlsTrust::CaVerified => (tr("Verified"), GREEN, tr("Certificate verified by a public CA").to_string()),
        TlsTrust::Pinned(fp) => (tr("Secure"), GREEN, trf("Matches the certificate pinned on first use\nSHA-256 {}", &[fp])),
        TlsTrust::NewlyPinned(fp) => (tr("Secure, new server"), GREEN, trf("Self-signed certificate pinned on first use. Compare with the fingerprint your server printed.\nSHA-256 {}", &[fp])),
        TlsTrust::Unknown if s.client.kind == ServerKind::TeamSpeak => ("TeamSpeak", GREEN, tr("Connected with the TeamSpeak 3 protocol, encrypted").to_string()),
        TlsTrust::Unknown => (tr("Not verified"), MUTED, String::new()),
    };
    let mut status = trust.to_string();
    let mut color = color;
    if !s.client.voice_connected() {
        status = tr("Connecting voice…").into();
        color = theme::AMBER; // amber while voice is not through yet
    } else if let Some(ms) = s.rtt_ms {
        status += &format!(" · {ms:.0} ms");
    }
    let x = rect.left() + 16.0;
    let w = rect.width() - 98.0;
    theme::paint_line(ui, Pos2::new(x, rect.center().y - 9.0), &s.title, theme::semibold(15.0), TEXT, w);
    ui.painter().circle_filled(Pos2::new(x + 3.5, rect.center().y + 10.5), 3.5, color);
    theme::paint_line(ui, Pos2::new(x + 13.0, rect.center().y + 10.0), &status, theme::regular(12.0), MUTED, w - 13.0);
    ui.interact(rect.with_max_x(rect.right() - 82.0), ui.scope_id().with("server"), Sense::hover()).on_hover_text(tip);
    theme::hline(ui, rect.x_range(), rect.bottom() - 0.5);
    let button = Rect::from_center_size(Pos2::new(rect.right() - 26.0, rect.center().y), egui::Vec2::splat(32.0));
    // A child does not move our cursor, which must stay at the bottom of the header.
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(button.translate(egui::vec2(-34.0, 0.0))));
    let copied = s.invited.is_some_and(|t| t.elapsed() < COPIED);
    let (symbol, tip, color) = if copied { (icon::CHECK, tr("Invite link copied"), GREEN) } else { (icon::USER_PLUS, tr("Copy an invite link to this channel"), MUTED) };
    if theme::icon_button(&mut child, symbol, tip, color).clicked() {
        ui.ctx().copy_text(s.invite().link());
        ui.ctx().request_repaint_after(COPIED);
        s.invited = Some(Instant::now());
    }
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(button));
    theme::icon_button(&mut child, icon::SIGN_OUT, tr("Disconnect"), MUTED).clicked()
}

/// Returns true when a chat was picked: the one of our channel, or a private one.
fn channel_tree(ui: &mut Ui, s: &mut Session, settings: &mut Settings) -> bool {
    let mut talk = None;
    let mut close = None;
    let mut to = None;
    let mut volume = None;
    let mut ask = None;
    let mut manage = Vec::new();
    let rights = s.client.rights();
    let my_role = s.my_role();
    let speaking = s.client.speaking();
    let transmitting = s.client.transmitting();
    let my_ch = s.my_channel();
    let mut members: HashMap<ChannelId, Vec<&UserInfo>> = HashMap::new();
    for u in s.users.values() {
        members.entry(u.channel).or_default().push(u);
    }
    let talks = |id: UserId| if id == s.me { transmitting } else { speaking.contains(&id) };

    let mut join = None;
    let mut open = false;
    egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
        let clip = ui.clip_rect();
        let w = ui.available_width();
        ui.allocate_space(egui::vec2(w, 8.0));
        // Rows have known heights: off-screen ones only take up space.
        let row = |ui: &mut Ui, h: f32| -> Option<Rect> {
            let top = ui.cursor().top();
            let rect = ui.allocate_space(egui::vec2(w, h)).1;
            (top + h >= clip.top() && top <= clip.bottom()).then_some(rect)
        };
        for (i, t) in s.talks.iter().enumerate() {
            let Some(r) = row(ui, CHANNEL_ROW) else { continue };
            let resp = ui.interact(r.shrink2(egui::vec2(8.0, 1.0)), ui.scope_id().with(("talk", i)), Sense::click());
            let x = egui::Rect::from_center_size(Pos2::new(resp.rect.right() - 16.0, r.center().y), egui::Vec2::splat(26.0));
            let close_resp = ui.interact(x, ui.scope_id().with(("close talk", i)), Sense::click());
            let open = s.talk == Some(i);
            if open || resp.hovered() {
                ui.painter().rect_filled(resp.rect, CornerRadius::same(8), if open { CARD_HOVER } else { CARD });
            }
            let y = r.center().y;
            let unread = t.unread > 0;
            ui.painter().text(Pos2::new(resp.rect.left() + 10.0, y), Align2::LEFT_CENTER, icon::CHAT_CIRCLE, theme::icons(16.0), if unread { ACCENT } else { MUTED });
            let (font, color) = if unread { (theme::semibold(14.0), TEXT) } else { (theme::regular(14.0), SUBTLE) };
            theme::paint_line(ui, Pos2::new(resp.rect.left() + 34.0, y), &t.name, font, color, resp.rect.width() - 90.0);
            if unread {
                let badge = Rect::from_center_size(Pos2::new(x.left() - 10.0, y), egui::vec2(22.0, 17.0));
                ui.painter().rect_filled(badge, CornerRadius::same(8), ACCENT);
                ui.painter().text(badge.center(), Align2::CENTER_CENTER, t.unread.min(99), theme::semibold(11.0), Color32::WHITE);
            }
            ui.painter().text(x.center(), Align2::CENTER_CENTER, icon::X, theme::icons(13.0), if close_resp.hovered() { TEXT } else { MUTED });
            if close_resp.on_hover_text(tr("Close")).clicked() {
                close = Some(i);
            } else if resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                talk = Some(i);
            }
        }
        if !s.talks.is_empty() {
            if let Some(r) = row(ui, DIVIDER_ROW) {
                theme::hline(ui, r.x_range().shrink(16.0), r.center().y);
            }
        }
        for ch in &s.channels {
            let here = ch.id == my_ch;
            let users = members.get_mut(&ch.id);
            let indent = ch.depth as f32 * 14.0;
            match channel_look(ch) {
                ChannelLook::Divider => {
                    if let Some(r) = row(ui, DIVIDER_ROW) {
                        theme::hline(ui, r.x_range().shrink(16.0), r.center().y);
                    }
                }
                ChannelLook::Heading(align, text) => {
                    if let Some(r) = row(ui, CHANNEL_ROW) {
                        let r = r.shrink2(egui::vec2(16.0, 0.0));
                        let g = theme::line(ui, text, theme::semibold(12.5), MUTED, r.width());
                        let anchor = match align {
                            Align::Left => Align2::LEFT_CENTER,
                            Align::Center => Align2::CENTER_CENTER,
                            Align::Right => Align2::RIGHT_CENTER,
                        };
                        ui.painter().galley(anchor.align_size_within_rect(g.size(), r).min, g, MUTED);
                    }
                }
                ChannelLook::Normal => {
                    if let Some(r) = row(ui, CHANNEL_ROW) {
                        let resp = ui.interact(r.shrink2(egui::vec2(8.0, 1.0)), ui.scope_id().with(("ch", ch.id)), Sense::click());
                        resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, here, &ch.name));
                        if here || resp.hovered() {
                            ui.painter().rect_filled(resp.rect, CornerRadius::same(8), if here { CARD_HOVER } else { CARD });
                        }
                        let count = users.as_ref().map_or(0, |u| u.len());
                        let strong = here || count > 0;
                        let x = resp.rect.left() + 10.0 + indent;
                        let y = r.center().y;
                        ui.painter().text(Pos2::new(x, y), Align2::LEFT_CENTER, icon::SPEAKER_SIMPLE_HIGH, theme::icons(16.0), if here { TEXT } else { MUTED });
                        let mut right = resp.rect.right() - 10.0;
                        if manage::has_channel_menu(s, ch, &rights) {
                            // Under the pointer, or always for our channel: a finger does not hover.
                            let dots = Rect::from_center_size(Pos2::new(right - 6.0, y), egui::Vec2::splat(26.0));
                            let more = ui.interact(dots, ui.scope_id().with(("channel menu", ch.id)), Sense::click());
                            more.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, tr("Change this channel")));
                            let shown = here || resp.hovered() || more.hovered();
                            if shown {
                                ui.painter().text(dots.center(), Align2::CENTER_CENTER, icon::DOTS_THREE, theme::icons(18.0), if more.hovered() { TEXT } else { MUTED });
                                right -= 24.0;
                            }
                            let menu = |popup: egui::Popup<'_>| {
                                popup.width(230.0).frame(theme::menu_frame()).show(|ui| manage::channel_menu(ui, s, ch, &rights)).and_then(|r| r.inner)
                            };
                            ask = menu(egui::Popup::menu(&more)).or_else(|| menu(egui::Popup::context_menu(&resp))).or(ask.take());
                        }
                        if ch.locked {
                            ui.painter().text(Pos2::new(right, y), Align2::RIGHT_CENTER, icon::LOCK_SIMPLE, theme::icons(13.0), MUTED);
                            right -= 20.0;
                        }
                        if count > 0 {
                            let g = theme::line(ui, &count.to_string(), theme::regular(12.0), MUTED, 40.0);
                            right -= g.size().x;
                            ui.painter().galley(Pos2::new(right, y - g.size().y * 0.5), g, MUTED);
                        }
                        let font = if here { theme::semibold(14.0) } else { theme::regular(14.0) };
                        let color = if !ch.open { MUTED } else if strong { TEXT } else { SUBTLE };
                        theme::paint_line(ui, Pos2::new(x + 24.0, y), &ch.name, font, color, right - x - 32.0);
                        if here {
                            open |= resp.clicked();
                        } else if resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                            join = Some(ch.id);
                        }
                    }
                }
            }
            let Some(users) = users else { continue };
            users.sort_by_cached_key(|u| (u.name.to_lowercase(), u.id));
            for u in users.iter() {
                let Some(r) = row(ui, USER_ROW) else { continue };
                let talking = talks(u.id);
                let loud = s.volume(&u.name);
                if u.id != s.me {
                    let hit = r.shrink2(egui::vec2(8.0, 1.0));
                    let resp = ui.interact(hit, ui.scope_id().with(("user", u.id)), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
                    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &u.name));
                    if resp.hovered() {
                        ui.painter().rect_filled(hit, CornerRadius::same(8), CARD);
                    }
                    let menu = egui::Popup::menu(&resp).close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside).width(230.0);
                    menu.frame(theme::menu_frame()).show(|ui| {
                        let person = person_menu(ui, u, loud, s.client.supports_private());
                        let powers = manage::Powers::over(s.client.kind, &rights, my_role, u);
                        if manage::person(ui, u, &powers, &rights, &mut manage, &mut ask) {
                            ui.close();
                        }
                        match person {
                        Some(Person::Volume(v, done)) => volume = Some((u.name.clone(), v, done)),
                        Some(p) => {
                            to = Some((u.id, u.name.clone(), p));
                            ui.close();
                        }
                        None => {}
                        }
                    });
                }
                let mut right = r.right() - 18.0;
                if loud != 1.0 {
                    let symbol = if loud == 0.0 { icon::SPEAKER_SLASH } else if loud < 1.0 { icon::SPEAKER_LOW } else { icon::SPEAKER_HIGH };
                    ui.painter().text(Pos2::new(right, r.center().y), Align2::RIGHT_CENTER, symbol, theme::icons(13.0), if loud == 0.0 { DANGER } else { MUTED });
                    right -= 19.0;
                }
                if u.away.is_some() {
                    ui.painter().text(Pos2::new(right, r.center().y), Align2::RIGHT_CENTER, icon::MOON, theme::icons(13.0), theme::AMBER);
                    right -= 19.0;
                }
                if let Some(symbol) = manage::role_icon(u.role) {
                    ui.painter().text(Pos2::new(right, r.center().y), Align2::RIGHT_CENTER, symbol, theme::icons(14.0), ACCENT);
                    right -= 20.0;
                }
                let x = r.left() + 40.0 + indent;
                let avatar = Rect::from_center_size(Pos2::new(x + 11.0, r.center().y), egui::Vec2::splat(22.0));
                theme::paint_avatar(ui, avatar, &u.name, talking);
                let font = if u.id == s.me { theme::semibold(13.5) } else { theme::regular(13.5) };
                let color = if talking { TEXT } else if u.away.is_some() { MUTED } else { SUBTLE };
                theme::paint_line(ui, Pos2::new(x + 31.0, r.center().y), &u.name, font, color, right - x - 35.0);
            }
        }
        if rights.add_channels {
            let text = theme::with_icon(icon::PLUS, tr("Add a channel"), 13.0, MUTED);
            ui.horizontal(|ui| {
                ui.add_space(8.0);
                if ui.add_sized([w - 16.0, 32.0], egui::Button::new(text).frame(false)).on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                    ask = Some(Question::Channel(manage::ChannelForm::new(None)));
                }
            });
        }
        ui.add_space(8.0);
    });
    manage.into_iter().for_each(|m: Manage| s.client.manage(m));
    if let Some(what) = ask {
        manage::start(s, what);
    }
    if let Some(c) = join {
        s.join(c);
    }
    if open {
        s.talk = None;
    }
    if let Some((name, v, done)) = volume {
        s.set_volume(&name, v);
        if done {
            settings.volumes.insert(s.address.clone(), s.volumes.clone());
            settings.volumes.retain(|_, v| !v.is_empty());
            settings.save();
        }
    }
    match to {
        Some((id, name, Person::Write)) => talk = Some(s.talk_with(id, &name)),
        Some((user, _, Person::Poke)) => s.ask(Question::Poke { user }),
        _ => {}
    }
    if let Some(i) = talk {
        s.open_talk(i);
    }
    if let Some(i) = close {
        s.close_talk(i);
    }
    open || talk.is_some()
}

/// What to do with somebody in the list.
enum Person {
    /// The new volume, and whether it stays that way (the slider was let go).
    Volume(f32, bool),
    Write,
    Poke,
}

fn person_menu(ui: &mut Ui, u: &UserInfo, volume: f32, private: bool) -> Option<Person> {
    let mut out = None;
    ui.set_width(202.0);
    ui.spacing_mut().item_spacing.y = 6.0;
    let (r, _) = ui.allocate_exact_size(egui::vec2(202.0, 20.0), Sense::hover());
    theme::paint_line(ui, Pos2::new(r.left(), r.center().y), &u.name, theme::semibold(14.0), TEXT, r.width());
    if let Some(why) = &u.away {
        ui.horizontal_top(|ui| {
            ui.label(RichText::new(icon::MOON).font(theme::icons(15.0)).color(theme::AMBER));
            let why = if why.is_empty() { tr("Away").to_string() } else { trf("Away: {}", &[why]) };
            ui.add(egui::Label::new(RichText::new(why).size(12.5).color(SUBTLE)).wrap());
        });
    }
    ui.horizontal(|ui| {
        ui.label(RichText::new(icon::SPEAKER_HIGH).font(theme::icons(15.0)).color(MUTED));
        let mut percent = volume * 100.0;
        ui.spacing_mut().slider_width = 126.0;
        let slider = egui::Slider::new(&mut percent, 0.0..=200.0).step_by(5.0).show_value(false);
        let r = ui.add(slider).on_hover_text(tr("How loud you hear them. Double-click for normal."));
        if r.double_clicked() {
            out = Some(Person::Volume(1.0, true));
        } else if r.changed() || r.drag_stopped() {
            out = Some(Person::Volume(percent / 100.0, !r.dragged()));
        }
        ui.label(RichText::new(format!("{percent:.0}%")).size(12.5).color(SUBTLE));
    });
    if private {
        let mut button = |symbol, text, person| {
            let text = theme::with_icon(symbol, text, 13.5, TEXT);
            if ui.add_sized([202.0, 32.0], egui::Button::new(text)).clicked() {
                out = Some(person);
            }
        };
        button(icon::CHAT_CIRCLE, tr("Private message"), Person::Write);
        button(icon::HAND_POINTING, tr("Poke"), Person::Poke);
    }
    out
}

/// The dialog for something that has to be typed first.
/// An invite to another server was opened. Returns the answer, once there is one.
pub fn ask_to_switch(ctx: &egui::Context, from: &str, to: &str) -> Option<bool> {
    let mut answer = None;
    let modal = egui::Modal::new(egui::Id::unique("switch")).frame(theme::menu_frame()).show(ctx, |ui| {
        ui.set_width(280.0);
        ui.spacing_mut().item_spacing.y = 10.0;
        ui.add(egui::Label::new(RichText::new(trf("Leave {} and go to {}?", &[from, to])).font(theme::semibold(15.0)).color(TEXT)).wrap());
        ui.horizontal(|ui| {
            if theme::primary_button(ui, tr("Switch"), egui::vec2(136.0, 36.0), true).clicked() {
                answer = Some(true);
            }
            if ui.add_sized([136.0, 36.0], egui::Button::new(tr("Stay"))).clicked() {
                answer = Some(false);
            }
        });
    });
    answer.or(modal.should_close().then_some(false))
}

fn question(ctx: &egui::Context, s: &mut Session) {
    let Some(mut ask) = s.ask.take() else { return };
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
        let line = theme::line(ui, &title, theme::semibold(15.0), TEXT, 280.0);
        ui.label(line);
        let r = Frame::new().fill(BG).corner_radius(CornerRadius::same(9)).inner_margin(Margin::symmetric(10, 9)).show(ui, |ui| {
            theme::text_box(ui, Some(egui::Id::unique("question text")), &mut ask.input, password, |edit| {
                edit.hint_text(RichText::new(hint).color(MUTED)).desired_width(f32::INFINITY).margin(egui::Vec2::ZERO).align(Align2::LEFT_CENTER).frame(Frame::NONE)
            })
        });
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
            ui.label(RichText::new(note).size(12.5).color(DANGER));
        }
        done = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        ui.horizontal(|ui| {
            done |= theme::primary_button(ui, button, egui::vec2(136.0, 36.0), true).clicked();
            cancel = ui.add_sized([136.0, 36.0], egui::Button::new(tr("Cancel"))).clicked();
        });
    });
    done &= !(password && ask.input.is_empty());
    if done {
        s.answer(ask);
    } else if !cancel && !modal.should_close() {
        s.ask = Some(ask);
    }
}

/// Who we are, and the controls for our own voice.
fn voice_card(ui: &mut Ui, s: &mut Session, settings: &mut Settings, devices: &mut Devices) {
    let mut away = None;
    let mut away_text = std::mem::take(&mut s.away_text);
    let c = &s.client;
    let errors = c.audio_errors();
    if !errors.is_empty() {
        let broken = |device: &str| errors.iter().any(|e| e.starts_with(device));
        let text = match (broken("microphone"), broken("speakers")) {
            (true, true) => tr("No microphone or speakers"),
            (true, false) => tr("Microphone not available"),
            _ => tr("Speakers not available"),
        };
        theme::notice(ui, icon::WARNING, text, DANGER).on_hover_text(errors.iter().map(|e| problem(e)).collect::<Vec<_>>().join("\n"));
        ui.add_space(6.0);
    }
    if c.mode() == MicMode::Ptt {
        let (r, resp) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 34.0), Sense::click_and_drag());
        let down = resp.is_pointer_button_down_on();
        if down {
            c.set_ptt(true);
        }
        let on = c.transmitting();
        ui.painter().rect_filled(r, CornerRadius::same(9), if on { GREEN.gamma_multiply(0.25) } else if resp.hovered() { CARD_HOVER } else { CARD });
        ui.painter().text(r.center(), Align2::CENTER_CENTER, if cfg!(target_os = "android") { tr("Hold to talk") } else { tr("Hold to talk, or hold the ` key") }, theme::regular(12.5), if on { GREEN } else { SUBTLE });
        ui.add_space(6.0);
    }
    Frame::new().fill(BG).corner_radius(CornerRadius::same(11)).inner_margin(Margin::symmetric(8, 7)).show(ui, |ui| {
        ui.horizontal(|ui| {
            let (muted, deaf, talking) = (c.muted(), c.deafened(), c.transmitting());
            let name = s.name(s.me);
            let w = ui.available_width() - 3.0 * 32.0;
            let (r, resp) = ui.allocate_exact_size(egui::vec2(w, 36.0), if c.supports_away() { Sense::click() } else { Sense::hover() });
            if c.supports_away() {
                resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &name));
                if resp.hovered() {
                    ui.painter().rect_filled(r.expand(3.0), CornerRadius::same(8), CARD);
                }
                let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
                egui::Popup::menu(&resp)
                    .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                    .align(egui::RectAlign::TOP_START)
                    .gap(12.0)
                    .width(230.0)
                    .frame(theme::menu_frame())
                    .show(|ui| away = away_menu(ui, s.away().is_some(), &mut away_text));
            }
            theme::paint_avatar(ui, Rect::from_center_size(Pos2::new(r.left() + 17.0, r.center().y), egui::Vec2::splat(32.0)), &name, talking);
            let (status, color) = match (deaf, muted, talking) {
                _ if s.away().is_some() => (tr("Away"), theme::AMBER),
                (true, ..) => (tr("Deafened"), DANGER),
                (_, _, true) => (tr("Speaking"), GREEN),
                (_, true, _) => (tr("Muted"), DANGER),
                _ => (mode_name(c.mode()), MUTED),
            };
            let x = r.left() + 42.0;
            theme::paint_line(ui, Pos2::new(x, r.center().y - 8.0), &name, theme::semibold(13.5), TEXT, r.right() - x);
            theme::paint_line(ui, Pos2::new(x, r.center().y + 9.0), status, theme::regular(11.5), color, r.right() - x);

            let (i, tip, col) = if muted { (icon::MICROPHONE_SLASH, tr("Unmute"), DANGER) } else { (icon::MICROPHONE, tr("Mute"), SUBTLE) };
            if theme::icon_button(ui, i, tip, col).clicked() {
                c.set_muted(!muted);
            }
            let (i, tip, col) = if deaf { (icon::SPEAKER_SLASH, tr("Undeafen"), DANGER) } else { (icon::HEADPHONES, tr("Deafen"), SUBTLE) };
            if theme::icon_button(ui, i, tip, col).clicked() {
                c.set_deafened(!deaf);
            }
            let gear = theme::icon_button(ui, icon::GEAR_SIX, tr("Voice settings"), SUBTLE);
            if gear.clicked() && CHOOSE_DEVICES {
                devices.look(ui.ctx());
            }
            let room = ui.ctx().content_rect().height() - 150.0;
            egui::Popup::menu(&gear)
                .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                .align(egui::RectAlign::TOP_END)
                .gap(12.0)
                .width(272.0)
                .layout(egui::Layout::top_down(egui::Align::Min))
                .frame(theme::menu_frame())
                .show(|ui| {
                    egui::ScrollArea::vertical().max_height(room.max(200.0)).min_scrolled_height(room.max(200.0)).show(ui, |ui| {
                        ui.visuals_mut().widgets.inactive.bg_fill = BG; // or an empty check box can't be seen
                        voice_settings(ui, s, settings, devices);
                        general_settings(ui, settings);
                    });
                });
        });
    });
    s.away_text = away_text;
    match away {
        Some(true) => s.go_away(),
        Some(false) => s.come_back(),
        None => {}
    }
}

/// Returns whether to go away (or come back), once that is decided.
fn away_menu(ui: &mut Ui, away: bool, text: &mut String) -> Option<bool> {
    ui.set_width(202.0);
    ui.spacing_mut().item_spacing.y = 8.0;
    let mut decided = false;
    if !away {
        let r = Frame::new().fill(BG).corner_radius(CornerRadius::same(9)).inner_margin(Margin::symmetric(10, 8)).show(ui, |ui| {
            theme::text_box(ui, Some(egui::Id::unique("away text")), text, false, |edit| {
                edit.hint_text(RichText::new(tr("Why (optional)")).color(MUTED)).desired_width(f32::INFINITY).margin(egui::Vec2::ZERO).align(Align2::LEFT_CENTER).frame(Frame::NONE)
            })
        });
        if let Some((end, _)) = text.char_indices().nth(duskhope_client_core::MAX_AWAY_LEN) {
            text.truncate(end);
        }
        decided = r.inner.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
    }
    let (symbol, label) = if away { (icon::HAND_WAVING, tr("I'm back")) } else { (icon::MOON, tr("Set as away")) };
    decided |= ui.add_sized([202.0, 34.0], egui::Button::new(theme::with_icon(symbol, label, 13.5, TEXT))).clicked();
    if !away {
        ui.label(RichText::new(tr("Also mutes your microphone.")).size(12.0).color(MUTED));
    }
    if decided {
        ui.close();
    }
    decided.then_some(!away)
}

fn mode_name(m: MicMode) -> &'static str {
    match m {
        MicMode::Open => tr("Always on"),
        MicMode::Vad => tr("Voice activated"),
        MicMode::Ptt => tr("Push to talk"),
    }
}

/// Android moves the sound to a headset by itself, and cpal crashes when asked for its devices.
const CHOOSE_DEVICES: bool = cfg!(not(target_os = "android"));

fn voice_settings(ui: &mut Ui, s: &Session, settings: &mut Settings, devices: &mut Devices) {
    ui.spacing_mut().item_spacing.y = 8.0;
    ui.set_width(244.0);
    let c = &s.client;
    ui.label(RichText::new(tr("Send my voice")).font(theme::semibold(13.5)));
    let mut mode = c.mode();
    theme::segmented(ui, &mut mode, &[(MicMode::Vad, tr("Voice")), (MicMode::Ptt, tr("Push to talk")), (MicMode::Open, tr("Always"))]);
    if mode != c.mode() {
        c.set_mode(mode);
    }
    let hint = match mode {
        MicMode::Vad => tr("Sends when you are louder than the marker. Drag it just above your background noise."),
        MicMode::Ptt => tr("Sends only while you hold the ` key or the button."),
        MicMode::Open => tr("Sends all the time."),
    };
    ui.add_space(4.0);
    ui.label(RichText::new(tr("Microphone")).font(theme::semibold(13.5)));
    level_meter(ui, s, mode == MicMode::Vad);
    ui.label(RichText::new(hint).size(12.0).color(MUTED));
    let before = settings.audio.clone();
    ui.checkbox(&mut settings.audio.noise, tr("Reduce background noise")).on_hover_text(tr("Turn it off to send music through your microphone."));
    ui.checkbox(&mut settings.audio.echo, tr("Cancel echo")).on_hover_text(tr("Keeps what your speakers play out of your microphone."));
    if CHOOSE_DEVICES {
        ui.add_space(4.0);
        ui.label(RichText::new(tr("Devices")).font(theme::semibold(13.5)));
        devices.ui(ui, &mut settings.audio);
    }
    ui.checkbox(&mut settings.directions, tr("Hear people from different sides")).on_hover_text(tr("Needs headphones. Everyone in the channel gets their own place."));
    if settings.directions != s.directions {
        settings.save();
        ui.ctx().request_repaint();
    }
    if settings.audio != before {
        settings.save();
        s.client.set_audio(settings.audio.clone());
    }
    ui.ctx().request_repaint_after(Duration::from_millis(33)); // the meter is live
}

/// Settings of the app itself, also offered on the connect screen.
pub fn general_settings(ui: &mut Ui, settings: &mut Settings) {
    let before = settings.clone();
    ui.visuals_mut().widgets.inactive.bg_fill = BG;
    ui.spacing_mut().item_spacing.y = 2.0;
    ui.add_space(6.0);
    ui.label(RichText::new(tr("When the app opens or closes")).font(theme::semibold(13.5)));
    ui.checkbox(&mut settings.reconnect, tr("Reconnect to the last server"));
    #[cfg(not(target_os = "android"))]
    {
        ui.checkbox(&mut settings.autostart, tr("Start with the computer"));
        ui.checkbox(&mut settings.tray, tr("Closing the window keeps it running")).on_hover_text(tr("It stays in the system tray, and in the call. Quit from the icon there."));
    }
    #[cfg(not(target_os = "android"))]
    if crate::overlay::possible() {
        ui.add_space(8.0);
        ui.label(RichText::new(tr("In games")).font(theme::semibold(13.5)));
        ui.checkbox(&mut settings.overlay, tr("Show who is talking over other windows")).on_hover_text(tr("In the corner of the screen. Set the game to “borderless window” if you can't see it."));
        if settings.overlay && !crate::see_through() {
            ui.label(RichText::new(tr("Open DuskHope again to see it.")).size(12.0).color(theme::AMBER));
        }
    }
    ui.add_space(8.0);
    ui.label(RichText::new(tr("Notifications")).font(theme::semibold(13.5)));
    ui.checkbox(&mut settings.notify_messages, tr("New messages"));
    ui.checkbox(&mut settings.notify_joins, tr("Somebody joins my channel"));
    ui.label(RichText::new(tr("Only while you are in another app.")).size(12.0).color(MUTED));
    ui.add_space(8.0);
    ui.label(RichText::new(tr("Language")).font(theme::semibold(13.5)));
    let mut language = Lang::now();
    theme::segmented(ui, &mut language, &[(Lang::English, ENGLISH), (Lang::Persian, PERSIAN)]);
    if language != Lang::now() {
        speak(ui.ctx(), settings, language);
    }
    #[cfg(not(target_os = "android"))]
    if settings.autostart != before.autostart {
        if let Err(e) = crate::desktop::start_with_system(settings.autostart) {
            tracing::warn!("could not change whether the app starts with the computer: {e}");
            settings.autostart = before.autostart;
        }
    }
    if *settings != before {
        settings.save();
    }
}

/// Every language in itself, for those who can't read the other one.
pub const ENGLISH: &str = "English";
pub const PERSIAN: &str = "فارسی";

/// Switch the language. The caller saves the settings.
pub fn speak(ctx: &egui::Context, settings: &mut Settings, language: Lang) {
    settings.language = Some(language);
    language.set();
    mirror::reset(ctx);
}

/// Microphone level, and the voice activation threshold as a marker on the same scale.
fn level_meter(ui: &mut Ui, s: &Session, threshold: bool) {
    const MIN: f32 = 0.002;
    const RANGE: f32 = 100.0; // 40 dB
    let pos = |rms: f32| ((rms.max(1e-6) / MIN).ln() / RANGE.ln()).clamp(0.0, 1.0);
    let sense = if threshold { Sense::click_and_drag() } else { Sense::hover() };
    let (r, resp) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 22.0), sense);
    let bar = Rect::from_center_size(r.center(), egui::vec2(r.width(), 8.0));
    let round = CornerRadius::same(4);
    let level = s.client.input_level();
    let open = !threshold || level > s.client.vad_threshold();
    ui.painter().rect_filled(bar, round, BG);
    let mut fill = bar;
    fill.set_width(bar.width() * pos(level));
    ui.painter().rect_filled(fill, round, if open { GREEN } else { MUTED });
    if threshold {
        if let Some(p) = resp.interact_pointer_pos() {
            let t = ((p.x - bar.left()) / bar.width()).clamp(0.0, 1.0);
            s.client.set_vad_threshold(MIN * RANGE.powf(t));
        }
        let x = bar.left() + bar.width() * pos(s.client.vad_threshold());
        let knob = Rect::from_center_size(Pos2::new(x.clamp(bar.left() + 3.0, bar.right() - 3.0), r.center().y), egui::vec2(6.0, 20.0));
        ui.painter().rect_filled(knob, CornerRadius::same(3), if resp.hovered() || resp.dragged() { Color32::WHITE } else { SUBTLE });
        resp.on_hover_cursor(egui::CursorIcon::ResizeHorizontal);
    }
}

// ───────────────────────── chat side ─────────────────────────

fn talk_header(ui: &mut Ui, s: &mut Session, i: usize, panels: &mut Panels, narrow: bool) {
    egui::Panel::top("channel").exact_size(HEADER).show_separator_line(false).frame(Frame::new().fill(BG).inner_margin(Margin::symmetric(16, 0))).show(ui, |ui| {
        let r = ui.max_rect();
        theme::hline(ui, r.x_range().expand(16.0), r.bottom() - 0.5);
        ui.horizontal_centered(|ui| {
            if theme::icon_button(ui, icon::ARROW_LEFT, if narrow { tr("Channels") } else { tr("Back to the channel") }, TEXT).clicked() {
                (panels.chat, s.talk) = (false, None);
            }
            let title = theme::line(ui, &s.talks[i].name, theme::semibold(16.0), TEXT, ui.available_width() - 130.0);
            ui.label(title);
            ui.label(RichText::new(tr("Private")).size(12.0).color(MUTED));
        });
    });
}

fn channel_header(ui: &mut Ui, s: &mut Session, my_ch: ChannelId, panels: &mut Panels, narrow: bool) {
    let mut download = None;
    let mut show_people = false;
    egui::Panel::top("channel").exact_size(HEADER).show_separator_line(false).frame(Frame::new().fill(BG).inner_margin(Margin::symmetric(16, 0))).show(ui, |ui| {
        let r = ui.max_rect();
        theme::hline(ui, r.x_range().expand(16.0), r.bottom() - 0.5);
        ui.horizontal_centered(|ui| {
            let name = s.channels.iter().find(|c| c.id == my_ch).map_or("", |c| c.name.as_str());
            let people = s.users.values().filter(|u| u.channel == my_ch).count();
            if !narrow {
                ui.label(RichText::new(icon::SPEAKER_SIMPLE_HIGH).font(theme::icons(19.0)).color(MUTED));
            } else if theme::icon_button(ui, icon::ARROW_LEFT, tr("Channels"), TEXT).clicked() {
                panels.chat = false;
            }
            let dock = &mut panels.dock;
            let title = theme::line(ui, name, theme::semibold(16.0), TEXT, ui.available_width() - if narrow { 220.0 } else { 300.0 });
            ui.label(title);
            ui.label(theme::with_icon(icon::USERS, &people.to_string(), 13.0, MUTED)).on_hover_text(tr("People in this channel"));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let mut toggle = |ui: &mut Ui, i: &str, tip: &str, d: Dock| {
                    let on = *dock == Some(d);
                    if theme::icon_button(ui, i, tip, if on { ACCENT } else { SUBTLE }).clicked() {
                        *dock = (!on).then_some(d);
                    }
                };
                ui.spacing_mut().item_spacing.x = 4.0;
                toggle(ui, icon::CONFETTI, tr("Soundboard"), Dock::Sounds);
                if s.client.kind == ServerKind::TeamSpeak {
                    toggle(ui, icon::MUSIC_NOTES, tr("Music bot"), Dock::Music);
                    crate::key::button(ui, &s.client, &mut s.key, narrow);
                } else if let Some(me) = s.users.get(&s.me).filter(|_| s.client.supports_accounts()) {
                    show_people = manage::account_button(ui, &s.client, me, &mut s.account, &mut s.key, narrow);
                }
                let files: Vec<&FileInfo> = s.files.iter().filter(|f| f.channel == my_ch).collect();
                if files.is_empty() {
                    return;
                }
                let b = ui.button(theme::with_icon(icon::FILE, &files.len().to_string(), 13.0, TEXT)).on_hover_text(tr("Files shared here"));
                egui::Popup::menu(&b).align(egui::RectAlign::BOTTOM_END).width(320.0).show(|ui| {
                    egui::ScrollArea::vertical().max_height(320.0).show(ui, |ui| {
                        for f in files.iter().rev() {
                            if file_row(ui, f, &s.name(f.from)) {
                                download = Some((*f).clone());
                                ui.close();
                            }
                        }
                    });
                });
            });
        });
    });
    if show_people {
        manage::start(s, Question::People);
    }
    if let Some(f) = download {
        files::save(f);
    }
}

fn file_row(ui: &mut Ui, f: &FileInfo, from: &str) -> bool {
    let (r, resp) = ui.allocate_exact_size(egui::vec2(308.0, 46.0), Sense::click());
    if resp.hovered() {
        ui.painter().rect_filled(r, CornerRadius::same(8), CARD_HOVER);
    }
    ui.painter().text(Pos2::new(r.left() + 20.0, r.center().y), Align2::CENTER_CENTER, icon::FILE, theme::icons(20.0), MUTED);
    theme::paint_line(ui, Pos2::new(r.left() + 40.0, r.center().y - 9.0), &f.name, theme::regular(13.5), TEXT, r.width() - 80.0);
    theme::paint_line(ui, Pos2::new(r.left() + 40.0, r.center().y + 9.0), &format!("{} · {from}", human(f.size)), theme::regular(12.0), MUTED, r.width() - 80.0);
    ui.painter().text(Pos2::new(r.right() - 20.0, r.center().y), Align2::CENTER_CENTER, icon::DOWNLOAD_SIMPLE, theme::icons(18.0), if resp.hovered() { TEXT } else { MUTED });
    resp.on_hover_text(tr("Download")).clicked()
}

fn transfers(ui: &mut Ui, s: &mut Session) {
    let mut dismiss = None;
    for (i, t) in s.transfers.iter().map(|m| &m.now).enumerate() {
        ui.horizontal(|ui| {
            if let Some(e) = &t.error {
                if theme::icon_button(ui, icon::X, tr("Dismiss"), MUTED).clicked() {
                    dismiss = Some(i);
                }
                ui.label(RichText::new(trf("{} failed: {}", &[&t.name, &problem(e)])).size(12.5).color(DANGER));
                return;
            }
            let text = if t.upload { trf("Uploading {}", &[&t.name]) } else { trf("Downloading {}", &[&t.name]) };
            ui.label(RichText::new(text).size(12.5).color(SUBTLE));
            let part = if t.total > 0 { t.done as f32 / t.total as f32 } else { 0.0 };
            let (r, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 6.0), Sense::hover());
            ui.painter().rect_filled(r, CornerRadius::same(3), CARD);
            ui.painter().rect_filled(r.with_max_x(r.left() + r.width() * part), CornerRadius::same(3), ACCENT);
        });
    }
    if let Some(i) = dismiss {
        s.transfers.remove(i);
    }
}
