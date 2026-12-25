//! The screen shown while connected. Only what is visible is laid out, and nothing here asks for
//! repaints unless something on screen is moving, so an idle window costs nothing.

use std::{collections::HashMap, time::Duration};

use duskhope_client_core::{ChannelId, FileInfo, MicMode, ServerKind, TlsTrust, Transfer, UserId, UserInfo};
use eframe::egui::{self, Align2, Color32, CornerRadius, Frame, Margin, Pos2, Rect, RichText, Sense, Stroke, Ui};
use egui_phosphor::regular as icon;

use crate::{
    bidi, human,
    music::{Here, Music},
    pick_file, pick_sounds, save_file,
    session::{channel_look, Align, ChannelLook, ChatLine, Session},
    sounds::{Ask, Sounds},
    store::Settings,
    theme::{self, ACCENT, BG, CARD, CARD_HOVER, DANGER, GREEN, HEADER, MUTED, PANEL, SUBTLE, TEXT},
    CAN_PICK_FILES,
};

const CHANNEL_ROW: f32 = 32.0;
const DIVIDER_ROW: f32 = 17.0;
const USER_ROW: f32 = 30.0;
/// Messages by the same person within this time share one header.
const GROUP_MS: u64 = 5 * 60 * 1000;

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
}

impl Panels {
    /// Go back one step on a narrow screen. False when already at the channels.
    #[cfg_attr(not(target_os = "android"), allow(dead_code))]
    pub fn back(&mut self) -> bool {
        self.dock.take().is_some() || std::mem::take(&mut self.chat)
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
                if let Some(paths) = pick_sounds() {
                    panels.sounds.add(paths);
                }
                false
            }
            Some(Ask::Close) => true,
            None => false,
        },
        Dock::Music => {
            let names = |id| s.channels.iter().find(|c| c.id == id).map_or_else(String::new, |c| c.name.clone());
            let channel = s.my_channel();
            let here = Here { client: &s.client, address: &s.address, channel, channel_name: &names(channel), names: &names };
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
        egui::Panel::bottom("me").resizable(false).show_separator_line(false).frame(foot).show(ui, |ui| voice_card(ui, s, &mut panels.settings));
        if narrow {
            let foot = Frame::new().inner_margin(Margin { left: 8, right: 8, top: 8, bottom: 0 });
            egui::Panel::bottom("to-chat").resizable(false).show_separator_line(false).frame(foot).show(ui, |ui| {
                let text = theme::with_icon(icon::CHATS_CIRCLE, "Chat and sounds", 14.0, TEXT);
                to_chat = ui.add_sized([ui.available_width(), 42.0], egui::Button::new(text)).clicked();
            });
        }
        to_chat |= channel_tree(ui, s) && narrow;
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
    channel_header(ui, s, my_ch, panels, narrow);
    composer(ui, s);
    if !s.transfers.is_empty() {
        let frame = Frame::new().fill(BG).inner_margin(Margin::symmetric(16, 4));
        egui::Panel::bottom("transfers").resizable(false).show_separator_line(false).frame(frame).show(ui, |ui| transfers(ui, s));
    }
    egui::CentralPanel::default().frame(Frame::new().fill(BG)).show(ui, |ui| {
        let lines = s.chat.entry(my_ch).or_default();
        if lines.is_empty() {
            theme::empty_state(ui, icon::CHATS_CIRCLE, "It's quiet in here", "Say something, or send the first message.");
        } else {
            chat(ui, lines);
        }
    });
    leave
}

// ───────────────────────── sidebar ─────────────────────────

fn server_header(ui: &mut Ui, s: &Session) -> bool {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), HEADER), Sense::hover());
    let (trust, color, tip) = match &s.client.tls_trust {
        TlsTrust::CaVerified => ("Verified", GREEN, "Certificate verified by a public CA".to_string()),
        TlsTrust::Pinned(fp) => ("Secure", GREEN, format!("Matches the certificate pinned on first use\nSHA-256 {fp}")),
        TlsTrust::NewlyPinned(fp) => ("Secure, new server", GREEN, format!("Self-signed certificate pinned on first use. Compare with the fingerprint your server printed.\nSHA-256 {fp}")),
        TlsTrust::Unknown if s.client.kind == ServerKind::TeamSpeak => ("TeamSpeak", GREEN, "Connected with the TeamSpeak 3 protocol, encrypted".to_string()),
        TlsTrust::Unknown => ("Not verified", MUTED, String::new()),
    };
    let mut status = trust.to_string();
    let mut color = color;
    if !s.client.voice_connected() {
        status = "Connecting voice…".into();
        color = theme::AMBER; // amber while voice is not through yet
    } else if let Some(ms) = s.rtt_ms {
        status += &format!(" · {ms:.0} ms");
    }
    let x = rect.left() + 16.0;
    let w = rect.width() - 64.0;
    theme::paint_line(ui, Pos2::new(x, rect.center().y - 9.0), &s.title, theme::semibold(15.0), TEXT, w);
    ui.painter().circle_filled(Pos2::new(x + 3.5, rect.center().y + 10.5), 3.5, color);
    theme::paint_line(ui, Pos2::new(x + 13.0, rect.center().y + 10.0), &status, theme::regular(12.0), MUTED, w - 13.0);
    ui.interact(rect.with_max_x(rect.right() - 48.0), ui.scope_id().with("server"), Sense::hover()).on_hover_text(tip);
    theme::hline(ui, rect.x_range(), rect.bottom() - 0.5);
    let button = Rect::from_center_size(Pos2::new(rect.right() - 26.0, rect.center().y), egui::Vec2::splat(32.0));
    // A child does not move our cursor, which must stay at the bottom of the header.
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(button));
    theme::icon_button(&mut child, icon::SIGN_OUT, "Disconnect", MUTED).clicked()
}

/// Returns true when the channel we are in was clicked.
fn channel_tree(ui: &mut Ui, s: &Session) -> bool {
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
                        if count > 0 {
                            let g = theme::line(ui, &count.to_string(), theme::regular(12.0), MUTED, 40.0);
                            right -= g.size().x;
                            ui.painter().galley(Pos2::new(right, y - g.size().y * 0.5), g, MUTED);
                        }
                        let font = if here { theme::semibold(14.0) } else { theme::regular(14.0) };
                        theme::paint_line(ui, Pos2::new(x + 24.0, y), &ch.name, font, if strong { TEXT } else { SUBTLE }, right - x - 32.0);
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
                let x = r.left() + 40.0 + indent;
                let avatar = Rect::from_center_size(Pos2::new(x + 11.0, r.center().y), egui::Vec2::splat(22.0));
                theme::paint_avatar(ui, avatar, &u.name, talking);
                let font = if u.id == s.me { theme::semibold(13.5) } else { theme::regular(13.5) };
                let color = if talking { TEXT } else { SUBTLE };
                theme::paint_line(ui, Pos2::new(x + 31.0, r.center().y), &u.name, font, color, r.right() - x - 43.0);
            }
        }
        ui.add_space(8.0);
    });
    if let Some(c) = join {
        s.client.join_channel(c);
    }
    open
}

/// Who we are, and the controls for our own voice.
fn voice_card(ui: &mut Ui, s: &Session, settings: &mut Settings) {
    let c = &s.client;
    let errors = c.audio_errors();
    if !errors.is_empty() {
        let broken = |device: &str| errors.iter().any(|e| e.starts_with(device));
        let text = match (broken("microphone"), broken("speakers")) {
            (true, true) => "No microphone or speakers",
            (true, false) => "Microphone not available",
            _ => "Speakers not available",
        };
        theme::notice(ui, icon::WARNING, text, DANGER).on_hover_text(errors.join("\n"));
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
        ui.painter().text(r.center(), Align2::CENTER_CENTER, if cfg!(target_os = "android") { "Hold to talk" } else { "Hold to talk, or hold the ` key" }, theme::regular(12.5), if on { GREEN } else { SUBTLE });
        ui.add_space(6.0);
    }
    Frame::new().fill(BG).corner_radius(CornerRadius::same(11)).inner_margin(Margin::symmetric(8, 7)).show(ui, |ui| {
        ui.horizontal(|ui| {
            let (muted, deaf, talking) = (c.muted(), c.deafened(), c.transmitting());
            let name = s.name(s.me);
            let w = ui.available_width() - 3.0 * 32.0;
            let (r, _) = ui.allocate_exact_size(egui::vec2(w, 36.0), Sense::hover());
            theme::paint_avatar(ui, Rect::from_center_size(Pos2::new(r.left() + 17.0, r.center().y), egui::Vec2::splat(32.0)), &name, talking);
            let (status, color) = match (deaf, muted, talking) {
                (true, ..) => ("Deafened", DANGER),
                (_, _, true) => ("Speaking", GREEN),
                (_, true, _) => ("Muted", DANGER),
                _ => (mode_name(c.mode()), MUTED),
            };
            let x = r.left() + 42.0;
            theme::paint_line(ui, Pos2::new(x, r.center().y - 8.0), &name, theme::semibold(13.5), TEXT, r.right() - x);
            theme::paint_line(ui, Pos2::new(x, r.center().y + 9.0), status, theme::regular(11.5), color, r.right() - x);

            let (i, tip, col) = if muted { (icon::MICROPHONE_SLASH, "Unmute", DANGER) } else { (icon::MICROPHONE, "Mute", SUBTLE) };
            if theme::icon_button(ui, i, tip, col).clicked() {
                c.set_muted(!muted);
            }
            let (i, tip, col) = if deaf { (icon::SPEAKER_SLASH, "Undeafen", DANGER) } else { (icon::HEADPHONES, "Deafen", SUBTLE) };
            if theme::icon_button(ui, i, tip, col).clicked() {
                c.set_deafened(!deaf);
            }
            let gear = theme::icon_button(ui, icon::GEAR_SIX, "Voice settings", SUBTLE);
            egui::Popup::menu(&gear)
                .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                .align(egui::RectAlign::TOP_END)
                .gap(12.0)
                .width(272.0)
                .layout(egui::Layout::top_down(egui::Align::Min))
                .frame(Frame::new().fill(CARD).stroke(Stroke::new(1.0, CARD_HOVER)).corner_radius(CornerRadius::same(12)).inner_margin(14.0))
                .show(|ui| {
                    voice_settings(ui, s);
                    notification_settings(ui, settings);
                });
        });
    });
}

fn mode_name(m: MicMode) -> &'static str {
    match m {
        MicMode::Open => "Always on",
        MicMode::Vad => "Voice activated",
        MicMode::Ptt => "Push to talk",
    }
}

fn voice_settings(ui: &mut Ui, s: &Session) {
    ui.spacing_mut().item_spacing.y = 8.0;
    ui.set_width(244.0);
    let c = &s.client;
    ui.label(RichText::new("Send my voice").font(theme::semibold(13.5)));
    let mut mode = c.mode();
    theme::segmented(ui, &mut mode, &[(MicMode::Vad, "Voice"), (MicMode::Ptt, "Push to talk"), (MicMode::Open, "Always")]);
    if mode != c.mode() {
        c.set_mode(mode);
    }
    let hint = match mode {
        MicMode::Vad => "Sends when you are louder than the marker. Drag it just above your background noise.",
        MicMode::Ptt => "Sends only while you hold the ` key or the button.",
        MicMode::Open => "Sends all the time.",
    };
    ui.add_space(4.0);
    ui.label(RichText::new("Microphone").font(theme::semibold(13.5)));
    level_meter(ui, s, mode == MicMode::Vad);
    ui.label(RichText::new(hint).size(12.0).color(MUTED));
    ui.ctx().request_repaint_after(Duration::from_millis(33)); // the meter is live
}

fn notification_settings(ui: &mut Ui, settings: &mut Settings) {
    let before = settings.clone();
    ui.add_space(4.0);
    ui.label(RichText::new("Notifications").font(theme::semibold(13.5)));
    ui.checkbox(&mut settings.notify_messages, "New messages");
    ui.checkbox(&mut settings.notify_joins, "Somebody joins my channel");
    ui.label(RichText::new("Only while you are in another app.").size(12.0).color(MUTED));
    if *settings != before {
        settings.save();
    }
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

fn channel_header(ui: &mut Ui, s: &mut Session, my_ch: ChannelId, panels: &mut Panels, narrow: bool) {
    let mut download = None;
    egui::Panel::top("channel").exact_size(HEADER).show_separator_line(false).frame(Frame::new().fill(BG).inner_margin(Margin::symmetric(16, 0))).show(ui, |ui| {
        let r = ui.max_rect();
        theme::hline(ui, r.x_range().expand(16.0), r.bottom() - 0.5);
        ui.horizontal_centered(|ui| {
            let name = s.channels.iter().find(|c| c.id == my_ch).map_or("", |c| c.name.as_str());
            let people = s.users.values().filter(|u| u.channel == my_ch).count();
            if !narrow {
                ui.label(RichText::new(icon::SPEAKER_SIMPLE_HIGH).font(theme::icons(19.0)).color(MUTED));
            } else if theme::icon_button(ui, icon::ARROW_LEFT, "Channels", TEXT).clicked() {
                panels.chat = false;
            }
            let dock = &mut panels.dock;
            let title = theme::line(ui, name, theme::semibold(16.0), TEXT, ui.available_width() - if narrow { 220.0 } else { 300.0 });
            ui.label(title);
            ui.label(theme::with_icon(icon::USERS, &people.to_string(), 13.0, MUTED)).on_hover_text("People in this channel");
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let mut toggle = |ui: &mut Ui, i: &str, tip: &str, d: Dock| {
                    let on = *dock == Some(d);
                    if theme::icon_button(ui, i, tip, if on { ACCENT } else { SUBTLE }).clicked() {
                        *dock = (!on).then_some(d);
                    }
                };
                ui.spacing_mut().item_spacing.x = 4.0;
                toggle(ui, icon::CONFETTI, "Soundboard", Dock::Sounds);
                if s.client.kind == ServerKind::TeamSpeak {
                    toggle(ui, icon::MUSIC_NOTES, "Music bot", Dock::Music);
                    crate::key::button(ui, &s.client, &mut s.key, narrow);
                }
                let files: Vec<&FileInfo> = s.files.iter().filter(|f| f.channel == my_ch).collect();
                if files.is_empty() {
                    return;
                }
                let b = ui.button(theme::with_icon(icon::FILE, &files.len().to_string(), 13.0, TEXT)).on_hover_text("Files shared here");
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
    if let Some(f) = download {
        if let Some(dest) = save_file(&f.name) {
            let ctx = ui.ctx().clone();
            let t = Transfer { name: f.name.clone(), upload: false, done: 0, total: f.size, finished: false, error: None };
            s.transfers.push((s.client.download_file(f, dest, move || ctx.request_repaint()), t));
        }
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
    resp.on_hover_text("Download").clicked()
}

fn transfers(ui: &mut Ui, s: &mut Session) {
    let mut dismiss = None;
    for (i, (_, t)) in s.transfers.iter().enumerate() {
        ui.horizontal(|ui| {
            if let Some(e) = &t.error {
                if theme::icon_button(ui, icon::X, "Dismiss", MUTED).clicked() {
                    dismiss = Some(i);
                }
                ui.label(RichText::new(format!("{} failed: {e}", t.name)).size(12.5).color(DANGER));
                return;
            }
            let verb = if t.upload { "Uploading" } else { "Downloading" };
            ui.label(RichText::new(format!("{verb} {}", t.name)).size(12.5).color(SUBTLE));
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

fn composer(ui: &mut Ui, s: &mut Session) {
    let mut send = false;
    let mut attach = false;
    let frame = Frame::new().fill(BG).inner_margin(Margin { left: 16, right: 16, top: 8, bottom: 14 });
    let max = s.client.max_chat_len();
    egui::Panel::bottom("composer").resizable(false).show_separator_line(false).frame(frame).show(ui, |ui| {
        if s.input.len() > max {
            let over = (s.input.len() * 100).div_ceil(max) - 100;
            theme::notice(ui, icon::WARNING, &format!("This message is {over}% too long. Shorten it, or send it in parts."), DANGER);
            ui.add_space(6.0);
        }
        Frame::new().fill(CARD).corner_radius(CornerRadius::same(11)).inner_margin(Margin::symmetric(6, 5)).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 2.0;
                if s.client.supports_files() && CAN_PICK_FILES {
                    attach = theme::icon_button(ui, icon::PAPERCLIP, "Share a file in this channel", MUTED).clicked();
                }
                let edit = egui::TextEdit::singleline(&mut s.input)
                    .hint_text(RichText::new("Message this channel").color(MUTED))
                    .desired_width(ui.available_width() - 34.0)
                    .margin(egui::vec2(8.0, 0.0))
                    .min_size(egui::vec2(0.0, 32.0))
                    .align(Align2::LEFT_CENTER)
                    .frame(Frame::NONE);
                let r = ui.add(edit);
                let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                let ready = !s.input.trim().is_empty() && s.input.len() <= max;
                let clicked = theme::icon_button(ui, icon::PAPER_PLANE_RIGHT, "Send", if ready { ACCENT } else { MUTED }).clicked();
                send = ready && (clicked || enter);
                if clicked || enter {
                    r.request_focus();
                }
            });
        });
    });
    if send {
        s.client.send_chat(std::mem::take(&mut s.input));
    }
    if attach {
        if let Some(path) = pick_file() {
            let ctx = ui.ctx().clone();
            let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            let t = Transfer { name, upload: true, done: 0, total: 0, finished: false, error: None };
            s.transfers.push((s.client.upload_file(path, move || ctx.request_repaint()), t));
        }
    }
}

/// The message list. Lines that are off screen only take up their known (or guessed) height, so
/// the cost of a frame does not grow with the length of the history.
fn chat(ui: &mut Ui, lines: &mut [ChatLine]) {
    egui::ScrollArea::vertical().stick_to_bottom(true).auto_shrink([false, false]).show(ui, |ui| {
        ui.spacing_mut().item_spacing = egui::vec2(8.0, 0.0);
        ui.style_mut().interaction.selectable_labels = true;
        let clip = ui.clip_rect().expand(100.0);
        ui.add_space(10.0);
        for i in 0..lines.len() {
            let first = match i.checked_sub(1).map(|p| &lines[p]) {
                Some(p) => p.system || p.from != lines[i].from || lines[i].ts_ms.saturating_sub(p.ts_ms) > GROUP_MS,
                None => true,
            };
            let l = &mut lines[i];
            let h = l.height.unwrap_or(if first && !l.system { 52.0 } else { 24.0 });
            let top = ui.cursor().top();
            if top + h < clip.top() || top > clip.bottom() {
                ui.allocate_space(egui::vec2(1.0, h));
                continue;
            }
            let r = ui.push_id(l.id, |ui| message(ui, l, first)).response.rect;
            l.height = Some(r.height());
        }
        ui.add_space(6.0);
    });
}

fn message(ui: &mut Ui, l: &ChatLine, first: bool) {
    const TEXT_X: f32 = 64.0;
    let (left, width) = (ui.cursor().left(), ui.available_width());
    let text_width = width - TEXT_X - 20.0;
    let body = |ui: &mut Ui, top: f32, size: f32, color: Color32| {
        ui.add_space(top);
        let shown = bidi::visual_wrapped(ui, &l.text, theme::regular(size), text_width);
        let reordered = matches!(shown, std::borrow::Cow::Owned(_));
        let text = RichText::new(shown).size(size).color(color);
        ui.horizontal_top(|ui| {
            ui.add_space(TEXT_X);
            ui.allocate_ui(egui::vec2(text_width, 0.0), |ui| {
                let r = ui.add(egui::Label::new(text).wrap());
                // Selecting would copy the words in drawing order.
                if reordered {
                    r.context_menu(|ui| {
                        if ui.button(theme::with_icon(icon::COPY, "Copy message", 13.5, TEXT)).clicked() {
                            ui.ctx().copy_text(l.text.clone());
                            ui.close();
                        }
                    });
                }
            });
        });
    };
    if l.system {
        body(ui, 5.0, 12.5, MUTED);
        ui.add_space(3.0);
        return;
    }
    if first {
        ui.add_space(12.0);
        let (r, _) = ui.allocate_exact_size(egui::vec2(width, 20.0), Sense::hover());
        theme::paint_avatar(ui, Rect::from_min_size(Pos2::new(left + 16.0, r.top() + 1.0), egui::Vec2::splat(36.0)), &l.from, false);
        let x = theme::paint_line(ui, Pos2::new(left + TEXT_X, r.center().y), &l.from, theme::semibold(14.0), theme::color_for(&l.from), text_width - 60.0);
        theme::paint_line(ui, Pos2::new(x + 8.0, r.center().y + 0.5), &clock(l.ts_ms), theme::regular(11.5), MUTED, 60.0);
    }
    body(ui, 3.0, 14.0, TEXT);
}

/// Local time of day.
fn clock(ts_ms: u64) -> String {
    use chrono::{Local, TimeZone};
    Local.timestamp_millis_opt(ts_ms as i64).single().map(|t| t.format("%H:%M").to_string()).unwrap_or_default()
}
