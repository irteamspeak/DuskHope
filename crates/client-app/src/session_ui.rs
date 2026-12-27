//! The screen shown while connected. Only what is visible is laid out, and nothing here asks for
//! repaints unless something on screen is moving, so an idle window costs nothing.

use std::{
    collections::HashMap,
    sync::Arc,
    time::{Duration, Instant},
};

use duskhope_client_core::{ChannelId, FileInfo, Manage, MicMode, Muted, ServerKind, TlsTrust, UserId, UserInfo};
use eframe::egui::{self, Align2, Color32, CornerRadius, Frame, Margin, Pos2, Rect, RichText, Sense, Ui};
use egui_phosphor::regular as icon;

use crate::{
    chat_ui,
    faces::Faces,
    human,
    i18n::{problem, tr, trf},
    manage, search_ui,
    music::{is_bot, Here, Music},
    files::{self, Chosen},
    pictures::Source,
    devices::Devices,
    settings::{self, Section},
    session::{channel_look, Align, ChannelLook, Question, Session, SAVED},
    signs,
    sounds::{Ask, Sounds},
    store::Settings,
    theme::{self, ACCENT, BG, CARD, CARD_HOVER, DANGER, GREEN, HEADER, INK, MUTED, PANEL, SUBTLE, TEXT},
    server_info,
    update::Updates,
    video_ui,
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
    /// Settings were changed, but not saved yet.
    pub unsaved: bool,
    /// The user wants the saved chats deleted.
    pub forget_chats: bool,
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
        if self.page.take().is_some() || s.viewing.take().is_some() || s.reply.take().is_some() || s.ask.take().is_some() || self.dock.take().is_some() {
            return true;
        }
        if s.search.open {
            s.search.close();
            return true;
        }
        if self.chat && s.talk.is_none() && s.video.back() {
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
                files::sounds(ui.ctx());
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
pub fn show(ui: &mut Ui, s: &mut Session, panels: &mut Panels, updates: &Arc<Updates>) -> bool {
    let ctx = ui.ctx().clone();
    s.faces.poll(&ctx, &s.client, s.users.get(&s.me).map_or(&[], |u| &u.groups));
    if panels.page.is_none() && search_ui::keys(&ctx, s) {
        // Where there is no room for both, the chat comes to the front.
        panels.chat = true;
        panels.dock = panels.dock.filter(|_| ui.available_width() >= DOCK_BESIDE_CHAT + 264.0);
    }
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
    drop_files(&ctx, s, panels);
    // Push-to-talk: hold ` (backtick) while no text box has focus.
    let ptt = ctx.input(|i| i.key_down(egui::Key::Backtick)) && !ctx.egui_wants_keyboard_input();
    s.client.set_ptt(ptt);
    if panels.page.is_some() {
        settings::show(ui, panels, Some(&s.client), updates);
        return false;
    }
    if video_ui::begin(ui, s) {
        return false;
    }

    // The music bot belongs to TeamSpeak servers.
    let open = panels.dock.filter(|d| *d != Dock::Music || s.client.kind == ServerKind::TeamSpeak);
    // On a phone held upright there is no room beside the channels: the panel takes the screen.
    if let Some(d) = open.filter(|_| ui.available_width() < NARROW) {
        egui::CentralPanel::default().frame(Frame::new().fill(PANEL)).show(ui, |ui| dock(ui, s, panels, d));
        return false;
    }

    let mut leave = false;
    let mut to_chat = false;
    let mut to_settings = false;
    let mut to_update = false;
    let narrow = ui.available_width() < NARROW;
    let side = |ui: &mut Ui| {
        ui.spacing_mut().item_spacing = egui::Vec2::ZERO;
        leave = server_header(ui, s);
        let foot = Frame::new().inner_margin(Margin::same(8));
        egui::Panel::bottom("me").resizable(false).show_separator_line(false).frame(foot).show(ui, |ui| {
            if video_ui::sharing(s) {
                video_ui::mine(ui, s);
                ui.add_space(6.0);
            }
            if signs::silent(s) {
                signs::cant_speak(ui, s);
                ui.add_space(6.0);
            }
            // Not done right here, as it may interrupt the call: the page says so.
            if let Some((text, true)) = updates.offer() {
                let text = theme::with_icon(icon::ARROW_CIRCLE_UP, &text, 12.5, ACCENT);
                to_update = ui.add(egui::Button::new(text).frame(false).truncate()).on_hover_cursor(egui::CursorIcon::PointingHand).clicked();
                ui.add_space(6.0);
            }
            to_settings = voice_card(ui, s);
        });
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
        if to_update {
            panels.last_page = Section::About;
        }
        if to_settings || to_update {
            settings::open(&ctx, panels);
        }
        if to_chat {
            panels.chat = true;
            ctx.request_repaint();
        }
        return leave;
    }
    if to_update {
        panels.last_page = Section::About;
    }
    if to_settings || to_update {
        settings::open(&ctx, panels);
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
    search_ui::bar(ui, s);
    if s.talk.is_none() {
        video_ui::above_chat(ui, s);
    }
    chat_ui::composer(ui, s);
    if narrow && video_ui::sharing(s) {
        let frame = Frame::new().fill(BG).inner_margin(Margin::symmetric(16, 4));
        egui::Panel::bottom("sharing").resizable(false).show_separator_line(false).frame(frame).show(ui, |ui| video_ui::mine(ui, s));
    }
    // The voice controls are out of sight.
    if narrow && signs::silent(s) {
        let frame = Frame::new().fill(BG).inner_margin(Margin::symmetric(16, 4));
        egui::Panel::bottom("cant-speak").resizable(false).show_separator_line(false).frame(frame).show(ui, |ui| signs::cant_speak(ui, s));
    }
    if !s.transfers.is_empty() {
        let frame = Frame::new().fill(BG).inner_margin(Margin::symmetric(16, 4));
        egui::Panel::bottom("transfers").resizable(false).show_separator_line(false).frame(frame).show(ui, |ui| transfers(ui, s));
    }
    egui::CentralPanel::default().frame(Frame::new().fill(BG)).show(ui, |ui| {
        if !search_ui::results(ui, s) {
            chat_ui::chat(ui, s);
        }
    });
    leave
}

/// Files dragged into the window are shared in our channel. The soundboard takes them itself when it is open.
fn drop_files(ctx: &egui::Context, s: &mut Session, panels: &Panels) {
    if s.talk.is_some() || panels.page.is_some() || panels.dock == Some(Dock::Sounds) {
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
        paint.rect_filled(all, CornerRadius::ZERO, BG.gamma_multiply(0.9));
        paint.text(all.center() - egui::vec2(0.0, 22.0), Align2::CENTER_CENTER, icon::PAPERCLIP, theme::icons(40.0), ACCENT);
        paint.text(all.center() + egui::vec2(0.0, 22.0), Align2::CENTER_CENTER, tr("Share a file in this channel"), theme::semibold(16.0), TEXT);
    }
}

// ───────────────────────── sidebar ─────────────────────────

fn server_header(ui: &mut Ui, s: &mut Session) -> bool {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), HEADER), Sense::hover());
    let (trust, color) = match &s.client.tls_trust {
        TlsTrust::CaVerified => (tr("Verified"), GREEN),
        TlsTrust::Pinned(_) => (tr("Secure"), GREEN),
        TlsTrust::NewlyPinned(_) => (tr("New server"), GREEN),
        TlsTrust::Unknown if s.client.kind == ServerKind::TeamSpeak => ("TeamSpeak", GREEN),
        TlsTrust::Unknown => (tr("Not verified"), MUTED),
    };
    let mut status = trust.to_string();
    let mut color = color;
    if !s.client.voice_connected() {
        status = tr("Connecting voice…").into();
        color = theme::AMBER; // amber while voice is not through yet
    } else if let Some(ms) = s.rtt_ms {
        status += &format!(" · {ms:.0} ms");
    }
    let about = ui.interact(rect.with_max_x(rect.right() - 82.0).shrink2(egui::vec2(6.0, 5.0)), ui.scope_id().with("server"), Sense::click());
    about.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, format!("{}: {}", tr("About this server"), s.title)));
    if about.hovered() || about.has_focus() {
        ui.painter().rect_filled(about.rect, CornerRadius::same(9), CARD_HOVER);
    }
    let x = rect.left() + 16.0;
    let w = rect.width() - 104.0;
    let end = theme::paint_line(ui, Pos2::new(x, rect.center().y - 9.0), &s.title, theme::semibold(15.0), TEXT, w);
    s.faces.behind(ui, s.client.looks().icon, end + 6.0, x + w, rect.center().y - 9.0);
    ui.painter().circle_filled(Pos2::new(x + 3.5, rect.center().y + 10.5), 3.5, color);
    let end = theme::paint_line(ui, Pos2::new(x + 13.0, rect.center().y + 10.0), &status, theme::regular(12.0), MUTED, w - 32.0);
    ui.painter().text(Pos2::new(end + 5.0, rect.center().y + 10.0), Align2::LEFT_CENTER, icon::INFO, theme::icons(13.0), MUTED);
    if about.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(tr("About this server")).clicked() {
        s.client.ask_facts();
        s.ask(Question::Server);
    }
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
    let mut watch = None;
    let mut manage = Vec::new();
    let rights = s.client.rights();
    let my_role = s.my_role();
    let speaking = s.client.speaking();
    let transmitting = s.client.transmitting() && !signs::silent(s);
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
            if s.faces.large(ui.ctx(), t.uid.as_deref()).is_some() {
                s.faces.avatar(ui, Rect::from_center_size(Pos2::new(resp.rect.left() + 18.0, y), egui::Vec2::splat(22.0)), t.uid.as_deref(), &t.name, false);
            } else {
                ui.painter().text(Pos2::new(resp.rect.left() + 10.0, y), Align2::LEFT_CENTER, icon::CHAT_CIRCLE, theme::icons(16.0), if unread { ACCENT } else { MUTED });
            }
            let (font, color) = if unread { (theme::semibold(14.0), TEXT) } else { (theme::regular(14.0), SUBTLE) };
            theme::paint_line(ui, Pos2::new(resp.rect.left() + 34.0, y), &t.name, font, color, resp.rect.width() - 90.0);
            if unread {
                let badge = Rect::from_center_size(Pos2::new(x.left() - 10.0, y), egui::vec2(22.0, 17.0));
                ui.painter().rect_filled(badge, CornerRadius::same(8), ACCENT);
                ui.painter().text(badge.center(), Align2::CENTER_CENTER, t.unread.min(99), theme::semibold(11.0), INK);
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
                    if here {
                        // One surface behind our channel and all who are in it.
                        let height = CHANNEL_ROW + users.as_ref().map_or(0, |u| u.len()) as f32 * USER_ROW;
                        let all = Rect::from_min_size(ui.cursor().min, egui::vec2(w, height)).shrink2(egui::vec2(8.0, 0.0));
                        ui.painter().rect_filled(all, CornerRadius::same(10), CARD);
                        ui.painter().rect_filled(Rect::from_min_size(all.min + egui::vec2(0.0, 8.0), egui::vec2(3.0, CHANNEL_ROW - 16.0)), CornerRadius::same(2), ACCENT);
                    }
                    if let Some(r) = row(ui, CHANNEL_ROW) {
                        let resp = ui.interact(r.shrink2(egui::vec2(8.0, 1.0)), ui.scope_id().with(("ch", ch.id)), Sense::click());
                        resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, here, &ch.name));
                        if resp.hovered() {
                            ui.painter().rect_filled(resp.rect, CornerRadius::same(8), if here { CARD_HOVER } else { CARD });
                        }
                        let count = users.as_ref().map_or(0, |u| u.len());
                        let strong = here || count > 0;
                        let x = resp.rect.left() + 10.0 + indent;
                        let y = r.center().y;
                        ui.painter().text(Pos2::new(x, y), Align2::LEFT_CENTER, icon::SPEAKER_SIMPLE_HIGH, theme::icons(16.0), if here { ACCENT } else { MUTED });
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
                        let end = theme::paint_line(ui, Pos2::new(x + 24.0, y), &ch.name, font, color, right - x - 32.0);
                        s.faces.behind(ui, ch.icon, end + 6.0, right - 4.0, y);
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
                // Our own at once, and also where the server does not pass it on.
                let muted = if u.id == s.me { Muted { microphone: s.client.muted(), speakers: s.client.deafened() } } else { u.muted };
                let off = signs::words(u, muted);
                let hit = r.shrink2(egui::vec2(8.0, 1.0));
                if talking {
                    // Not only the thin ring: who talks is what one looks for here.
                    ui.painter().rect_filled(hit.shrink2(egui::vec2(4.0, 0.0)), CornerRadius::same(8), GREEN.gamma_multiply(0.14));
                }
                if u.id == s.me {
                    if !off.is_empty() {
                        let resp = ui.interact(hit, ui.scope_id().with(("user", u.id)), Sense::hover());
                        resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, format!("{} · {off}", u.name)));
                        resp.on_hover_text(off);
                    }
                } else {
                    let resp = ui.interact(hit, ui.scope_id().with(("user", u.id)), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
                    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, if off.is_empty() { u.name.clone() } else { format!("{} · {off}", u.name) }));
                    if resp.hovered() {
                        ui.painter().rect_filled(hit, CornerRadius::same(8), CARD_HOVER);
                    }
                    let resp = if off.is_empty() { resp } else { resp.on_hover_text(off) };
                    let menu = egui::Popup::menu(&resp).close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside).width(230.0);
                    menu.frame(theme::menu_frame()).show(|ui| {
                        let person = person_menu(ui, u, loud, s.client.supports_private(), &s.faces);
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
                let x = r.left() + 40.0 + indent;
                let mut right = r.right() - 18.0;
                for info in s.video.of(u.id) {
                    let (end, clicked) = video_ui::sign(ui, Pos2::new(right, r.center().y), info, u.id == s.me);
                    right = end;
                    if clicked {
                        watch = Some(info.clone());
                    }
                }
                right = signs::paint(ui, Pos2::new(right, r.center().y), right - x - 35.0, u, muted, loud);
                if let Some(symbol) = manage::role_icon(u.role) {
                    ui.painter().text(Pos2::new(right, r.center().y), Align2::RIGHT_CENTER, symbol, theme::icons(14.0), ACCENT);
                    right -= 20.0;
                }
                let avatar = Rect::from_center_size(Pos2::new(x + 11.0, r.center().y), egui::Vec2::splat(22.0));
                s.faces.avatar(ui, avatar, u.uid.as_deref(), &u.name, talking);
                let font = if u.id == s.me { theme::semibold(13.5) } else { theme::regular(13.5) };
                let color = if talking { TEXT } else if u.away.is_some() { MUTED } else { SUBTLE };
                let end = theme::paint_line(ui, Pos2::new(x + 31.0, r.center().y), &u.name, font, color, right - x - 35.0);
                s.faces.badges(ui, u, end + 6.0, right - 4.0, r.center().y);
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
    if open || watch.is_some() {
        s.talk = None;
    }
    if let Some(info) = watch {
        s.video.watch(ui.ctx(), &s.client, info);
        open = true;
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
        Some((.., Person::Picture(p))) => s.view(p),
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
    /// See it large.
    Picture(Source),
}

fn person_menu(ui: &mut Ui, u: &UserInfo, volume: f32, private: bool, faces: &Faces) -> Option<Person> {
    let mut out = None;
    ui.set_width(202.0);
    ui.spacing_mut().item_spacing.y = 6.0;
    out = faces.card(ui, u, 202.0).map(Person::Picture).or(out);
    if let Some(why) = &u.away {
        ui.horizontal_top(|ui| {
            ui.label(RichText::new(icon::MOON).font(theme::icons(15.0)).color(theme::AMBER));
            let why = if why.is_empty() { tr("Away").to_string() } else { trf("Away: {}", &[why]) };
            ui.add(egui::Label::new(RichText::new(why).size(12.5).color(SUBTLE)).wrap());
        });
    }
    signs::details(ui, u);
    ui.horizontal(|ui| {
        ui.label(RichText::new(icon::SPEAKER_HIGH).font(theme::icons(15.0)).color(MUTED));
        let mut percent = volume * 100.0;
        ui.spacing_mut().slider_width = 126.0;
        let r = theme::slider(ui, &mut percent, 0.0..=200.0, 5.0).on_hover_text(tr("How loud you hear them. Double-click for normal."));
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
    if matches!(ask.what, Question::Server) {
        s.ask = server_info::dialog(ctx, s).then_some(ask);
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
        let line = theme::line(ui, &title, theme::semibold(15.0), TEXT, 280.0);
        ui.label(line);
        let r = Frame::new().fill(BG).corner_radius(CornerRadius::same(9)).inner_margin(Margin::symmetric(10, 9)).show(ui, |ui| {
            theme::text_box(ui, Some(egui::Id::unique("question text")), &mut ask.input, password, |edit| {
                edit.hint_text(RichText::new(hint).color(MUTED)).desired_width(f32::INFINITY).margin(egui::Vec2::ZERO).align(Align2::LEFT_CENTER).frame(Frame::NONE)
            })
        });
        theme::field_edge(ui, r.response.rect, 9, r.inner.has_focus(), false);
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
/// Returns true when the settings are to be opened.
fn voice_card(ui: &mut Ui, s: &mut Session) -> bool {
    let mut settings = false;
    let mut away = None;
    let silent = signs::silent(s);
    let mut view = None;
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
        let on = c.transmitting() && !silent;
        ui.painter().rect_filled(r, CornerRadius::same(9), if on { GREEN.gamma_multiply(0.25) } else if resp.hovered() { CARD_HOVER } else { CARD });
        ui.painter().text(r.center(), Align2::CENTER_CENTER, if cfg!(target_os = "android") { tr("Hold to talk") } else { tr("Hold to talk, or hold the ` key") }, theme::regular(12.5), if on { GREEN } else { SUBTLE });
        ui.add_space(6.0);
    }
    Frame::new().fill(BG).corner_radius(CornerRadius::same(11)).inner_margin(Margin::symmetric(8, 7)).show(ui, |ui| {
        ui.horizontal(|ui| {
            let (muted, deaf, talking) = (c.muted(), c.deafened(), c.transmitting() && !silent);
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
                    .show(|ui| {
                        if let Some(me) = s.users.get(&s.me).filter(|me| me.uid.is_some()) {
                            view = s.faces.card(ui, me, 202.0);
                            if view.is_some() {
                                ui.close();
                            }
                        }
                        away = away_menu(ui, s.away().is_some(), &mut away_text);
                    });
            }
            let me = s.users.get(&s.me).and_then(|me| me.uid.as_deref());
            s.faces.avatar(ui, Rect::from_center_size(Pos2::new(r.left() + 17.0, r.center().y), egui::Vec2::splat(32.0)), me, &name, talking);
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
            let gear = theme::icon_button(ui, icon::GEAR_SIX, tr("Settings"), SUBTLE);
            settings = gear.clicked();
        });
    });
    s.away_text = away_text;
    if let Some(picture) = view {
        s.view(picture);
    }
    match away {
        Some(true) => s.go_away(),
        Some(false) => s.come_back(),
        None => {}
    }
    settings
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
        theme::field_edge(ui, r.response.rect, 9, r.inner.has_focus(), false);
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

// ───────────────────────── chat side ─────────────────────────

fn talk_header(ui: &mut Ui, s: &mut Session, i: usize, panels: &mut Panels, narrow: bool) {
    egui::Panel::top("channel").exact_size(HEADER).show_separator_line(false).frame(Frame::new().fill(BG).inner_margin(Margin::symmetric(16, 0))).show(ui, |ui| {
        let r = ui.max_rect();
        theme::hline(ui, r.x_range().expand(16.0), r.bottom() - 0.5);
        ui.horizontal_centered(|ui| {
            if theme::icon_button(ui, icon::ARROW_LEFT, if narrow { tr("Channels") } else { tr("Back to the channel") }, TEXT).clicked() {
                (panels.chat, s.talk) = (false, None);
            }
            let (r, _) = ui.allocate_exact_size(egui::Vec2::splat(28.0), Sense::hover());
            s.faces.avatar(ui, r, s.talks[i].uid.as_deref(), &s.talks[i].name, false);
            let title = theme::line(ui, &s.talks[i].name, theme::semibold(16.0), TEXT, ui.available_width() - 130.0);
            ui.label(title);
            ui.label(RichText::new(tr("Private")).size(12.0).color(MUTED));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| search_ui::button(ui, s));
        });
    });
}

fn channel_header(ui: &mut Ui, s: &mut Session, my_ch: ChannelId, panels: &mut Panels, narrow: bool) {
    let (mut download, mut drop_file) = (None, None);
    let mut show_people = false;
    egui::Panel::top("channel").exact_size(HEADER).show_separator_line(false).frame(Frame::new().fill(BG).inner_margin(Margin::symmetric(16, 0))).show(ui, |ui| {
        let r = ui.max_rect();
        theme::hline(ui, r.x_range().expand(16.0), r.bottom() - 0.5);
        ui.horizontal_centered(|ui| {
            let people = s.users.values().filter(|u| u.channel == my_ch).count();
            if !narrow {
                ui.label(RichText::new(icon::SPEAKER_SIMPLE_HIGH).font(theme::icons(19.0)).color(MUTED));
            } else if theme::icon_button(ui, icon::ARROW_LEFT, tr("Channels"), TEXT).clicked() {
                panels.chat = false;
            }
            let dock = &mut panels.dock;
            // The buttons come first; the name gets what they leave.
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let mut toggle = |ui: &mut Ui, i: &str, tip: &str, d: Dock| {
                    let on = *dock == Some(d);
                    if theme::icon_button(ui, i, tip, if on { ACCENT } else { SUBTLE }).clicked() {
                        *dock = (!on).then_some(d);
                    }
                };
                ui.spacing_mut().item_spacing.x = 4.0;
                search_ui::button(ui, s);
                video_ui::buttons(ui, s);
                toggle(ui, icon::CONFETTI, tr("Soundboard"), Dock::Sounds);
                if s.client.kind == ServerKind::TeamSpeak {
                    toggle(ui, icon::MUSIC_NOTES, tr("Music bot"), Dock::Music);
                    show_people = crate::key::button(ui, &s.client, &mut s.key, narrow);
                } else if let Some(me) = s.users.get(&s.me).filter(|_| s.client.supports_accounts()) {
                    show_people = manage::account_button(ui, &s.client, me, &mut s.account, &mut s.key, narrow);
                }
                let files: Vec<&FileInfo> = s.files.iter().filter(|f| f.channel == my_ch).collect();
                // TeamSpeak doesn't tell of new ones, so there it is also for looking.
                let look = s.client.kind == ServerKind::TeamSpeak;
                if look || !files.is_empty() {
                    let count = if files.is_empty() { String::new() } else { files.len().to_string() };
                    let b = ui.button(theme::with_icon(icon::FILE, &count, 13.0, TEXT)).on_hover_text(tr("Files shared here"));
                    if look && b.clicked() {
                        s.client.look_for_files();
                    }
                    egui::Popup::menu(&b).align(egui::RectAlign::BOTTOM_END).width(320.0).show(|ui| {
                        if files.is_empty() {
                            let text = s.no_files.as_deref().map_or_else(|| tr("No files yet").to_string(), problem);
                            ui.label(RichText::new(text).color(MUTED));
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
                                    if may_drop && theme::icon_button(ui, icon::TRASH, tr("Delete the file"), MUTED).clicked() {
                                        drop_file = Some((*f).clone());
                                        ui.close();
                                    }
                                });
                            }
                        });
                    });
                }
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    let name = s.channels.iter().find(|c| c.id == my_ch).map_or("", |c| c.name.as_str());
                    let title = theme::line(ui, name, theme::semibold(16.0), TEXT, (ui.available_width() - 48.0).max(0.0));
                    ui.label(title);
                    ui.label(theme::with_icon(icon::USERS, &people.to_string(), 13.0, MUTED)).on_hover_text(tr("People in this channel"));
                });
            });
        });
    });
    if show_people {
        manage::start(s, Question::People);
    }
    if let Some(file) = drop_file {
        s.ask(Question::DropFile { file });
    }
    if let Some(f) = download {
        files::save(ui.ctx(), f);
    }
}

pub fn file_row(ui: &mut Ui, f: &FileInfo, from: &str, width: f32, color: Color32) -> egui::Response {
    let (r, resp) = ui.allocate_exact_size(egui::vec2(width, 46.0), Sense::click());
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &f.name));
    ui.painter().rect_filled(r, CornerRadius::same(8), if resp.hovered() { CARD_HOVER } else { color });
    // Not every message says how large it is.
    let about = [if f.size > 0 { human(f.size) } else { String::new() }, from.to_string()];
    let about = about.into_iter().filter(|t| !t.is_empty()).collect::<Vec<_>>().join(" · ");
    ui.painter().text(Pos2::new(r.left() + 20.0, r.center().y), Align2::CENTER_CENTER, icon::FILE, theme::icons(20.0), MUTED);
    theme::paint_line(ui, Pos2::new(r.left() + 40.0, r.center().y - 9.0), &f.name, theme::regular(13.5), TEXT, r.width() - 80.0);
    theme::paint_line(ui, Pos2::new(r.left() + 40.0, r.center().y + 9.0), &about, theme::regular(12.0), MUTED, r.width() - 80.0);
    ui.painter().text(Pos2::new(r.right() - 20.0, r.center().y), Align2::CENTER_CENTER, icon::DOWNLOAD_SIMPLE, theme::icons(18.0), if resp.hovered() { TEXT } else { MUTED });
    resp.on_hover_text(tr("Download"))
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
            if t.finished {
                ui.label(theme::with_icon(icon::CHECK, &trf("Saved {}", &[&t.name]), 12.5, GREEN));
                ui.ctx().request_repaint_after(SAVED);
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
