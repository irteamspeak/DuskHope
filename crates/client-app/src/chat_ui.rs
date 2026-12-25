//! The messages of a channel or private talk, and the box to write one.

use duskhope_client_core::{Client, FileInfo};
use eframe::egui::{self, Align2, Color32, CornerRadius, Frame, Margin, Pos2, Rect, RichText, Sense, Ui, Vec2};
use egui_phosphor::regular as icon;

use crate::{
    bidi, emoji, files, human,
    i18n::{tr, trf},
    message::Quote,
    mirror,
    pictures::{is_picture, Look, Pictures, Source},
    session::{ChatLine, Session},
    theme::{self, ACCENT, BG, CARD, DANGER, MUTED, SUBTLE, TEXT},
};

/// Messages by the same person within this time share one header.
const GROUP_MS: u64 = 5 * 60 * 1000;
/// Where the text of messages starts, right of the avatar.
const TEXT_X: f32 = 64.0;
const PICTURE: Vec2 = Vec2::new(320.0, 240.0);

/// What the user wants with a message.
enum Act {
    Reply(Quote),
    View(Source, Option<FileInfo>),
    Load(Source),
}

pub fn composer(ui: &mut Ui, s: &mut Session) {
    let mut send = false;
    let mut attach = false;
    let frame = Frame::new().fill(BG).inner_margin(Margin { left: 16, right: 16, top: 8, bottom: 14 });
    let max = s.client.max_chat_len();
    let talk = s.talk;
    let to = talk.map(|i| s.talks[i].user);
    let files = s.client.supports_files() && talk.is_none();
    let (input, hint) = match talk.map(|i| &mut s.talks[i]) {
        Some(t) => (&mut t.input, trf("Message {}", &[&t.name])),
        None => (&mut s.input, tr("Message this channel").to_string()),
    };
    let reply = &mut s.reply;
    egui::Panel::bottom("composer").resizable(false).show_separator_line(false).frame(frame).show(ui, |ui| {
        if to == Some(None) {
            ui.label(RichText::new(tr("They are no longer connected.")).color(MUTED));
            return;
        }
        let len = input.len() + reply.as_ref().map_or(0, Quote::len);
        if len > max {
            let over = (len * 100).div_ceil(max) - 100;
            theme::notice(ui, icon::WARNING, &trf("This message is {}% too long. Shorten it, or send it in parts.", &[&over.to_string()]), DANGER);
            ui.add_space(6.0);
        }
        if let Some(q) = reply {
            let (r, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 32.0), Sense::hover());
            let mut child = ui.new_child(egui::UiBuilder::new().max_rect(Rect::from_min_max(Pos2::new(r.right() - 32.0, r.top()), r.max)));
            let close = theme::icon_button(&mut child, icon::X, tr("Don't reply"), MUTED).clicked();
            quote(ui, r.with_max_x(r.right() - 36.0), q);
            if close || (!egui::Popup::is_any_open(ui.ctx()) && ui.input(|i| i.key_pressed(egui::Key::Escape))) {
                *reply = None;
            }
            ui.add_space(4.0);
        }
        Frame::new().fill(CARD).corner_radius(CornerRadius::same(11)).inner_margin(Margin::symmetric(6, 5)).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 2.0;
                if files {
                    attach = theme::icon_button(ui, icon::PAPERCLIP, tr("Share a file in this channel"), MUTED).clicked();
                }
                let width = ui.available_width() - 68.0;
                let id = egui::Id::unique(("composer", talk));
                let r = bidi::edit(ui, Some(id), input, |edit| {
                    edit.hint_text(RichText::new(hint).color(MUTED))
                        .desired_width(width)
                        .min_size(egui::vec2(0.0, 32.0))
                        .align(Align2::LEFT_CENTER)
                        .frame(Frame::new().inner_margin(Margin::symmetric(8, 0)))
                });
                if std::mem::take(&mut s.focus_composer) {
                    r.request_focus();
                }
                let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                let faces = theme::icon_button(ui, icon::SMILEY, tr("Emoji"), MUTED);
                egui::Popup::menu(&faces)
                    .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                    .align(egui::RectAlign::TOP_END)
                    .gap(10.0)
                    .frame(theme::menu_frame())
                    .show(|ui| {
                        if let Some(e) = emoji::picker(ui) {
                            emoji::insert(ui.ctx(), id, input, e);
                        }
                    });
                let ready = !input.trim().is_empty() && input.len() + reply.as_ref().map_or(0, Quote::len) <= max;
                let clicked = theme::icon_button(ui, icon::PAPER_PLANE_RIGHT, tr("Send"), if ready { ACCENT } else { MUTED }).clicked();
                send = ready && (clicked || enter);
                if clicked || enter {
                    r.request_focus();
                }
            });
        });
    });
    if send {
        let text = std::mem::take(input);
        let text = s.reply.take().map_or(text.clone(), |q| q.reply(&text));
        match to.flatten() {
            Some(user) => s.client.send_private(user, text),
            None => s.client.send_chat(text),
        }
    }
    if attach {
        files::upload();
    }
}

/// The message list. Lines that are off screen only take up their known (or guessed) height, so
/// the cost of a frame does not grow with the length of the history.
pub fn chat(ui: &mut Ui, s: &mut Session) {
    let my_channel = s.my_channel();
    let (lines, title, hint) = match s.talk.and_then(|i| s.talks.get_mut(i)) {
        Some(t) => (&mut t.lines, tr("No messages yet"), tr("Only the two of you can read what you write here.")),
        None => (s.chat.entry(my_channel).or_default(), tr("It's quiet in here"), tr("Say something, or send the first message.")),
    };
    if lines.is_empty() {
        theme::empty_state(ui, icon::CHATS_CIRCLE, title, hint);
        return;
    }
    let (pictures, client) = (&mut s.pictures, &s.client);
    pictures.poll(ui.ctx());
    let mut act = None;
    // Every chat has its own place to scroll to.
    let place = (s.talk, my_channel);
    egui::ScrollArea::vertical().id_salt(place).stick_to_bottom(true).auto_shrink([false, false]).show(ui, |ui| {
        ui.spacing_mut().item_spacing = egui::vec2(8.0, 0.0);
        ui.style_mut().interaction.selectable_labels = true;
        let clip = ui.clip_rect().expand(100.0);
        ui.add_space(10.0);
        for i in 0..lines.len() {
            let first = match i.checked_sub(1).map(|p| &lines[p]) {
                Some(p) => p.system || p.from != lines[i].from || lines[i].ts_ms.saturating_sub(p.ts_ms) > GROUP_MS || lines[i].quote.is_some(),
                None => true,
            };
            let l = &mut lines[i];
            let h = l.height.unwrap_or(if first && !l.system { 52.0 } else { 24.0 });
            let top = ui.cursor().top();
            if top + h < clip.top() || top > clip.bottom() {
                ui.allocate_space(egui::vec2(1.0, h));
                continue;
            }
            let r = ui.push_id(l.id, |ui| {
                // Around the text too, or it is hard to hit with a finger. Below what the message has in it.
                if !l.system {
                    let whole = Rect::from_min_size(ui.cursor().min, egui::vec2(ui.available_width(), h));
                    ui.interact(whole, ui.scope_id().with("whole"), Sense::click()).context_menu(|ui| menu(ui, l, &mut act));
                }
                message(ui, l, first, pictures, client, &mut act);
            });
            let r = r.response.rect;
            l.height = Some(r.height());
            if !l.system && ui.rect_contains_pointer(r) {
                let button = Rect::from_min_size(Pos2::new(ui.clip_rect().right() - 46.0, r.bottom() - 28.0), Vec2::splat(28.0));
                let resp = ui.interact(button, ui.scope_id().with(("reply", l.id)), Sense::click());
                resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, tr("Reply")));
                ui.painter().rect_filled(button, CornerRadius::same(8), CARD);
                ui.painter().text(button.center(), Align2::CENTER_CENTER, icon::ARROW_BEND_UP_LEFT, theme::icons(15.0), if resp.hovered() { TEXT } else { MUTED });
                if resp.on_hover_text(tr("Reply")).clicked() {
                    act = Some(Act::Reply(answer_to(l)));
                }
            }
        }
        ui.add_space(6.0);
    });
    match act {
        Some(Act::Reply(q)) => {
            s.reply = Some(q);
            s.focus_composer = true;
        }
        Some(Act::View(source, file)) => s.viewing = Some((source, file)),
        Some(Act::Load(source)) => s.pictures.ask(source),
        None => {}
    }
}

fn answer_to(l: &ChatLine) -> Quote {
    Quote::new(&l.from, l.file.as_ref().map_or(&l.text, |f| &f.name))
}

/// Who said what, on one line with a bar in front.
fn quote(ui: &Ui, r: Rect, q: &Quote) {
    let bar = Rect::from_min_size(Pos2::new(r.left(), r.top() + 3.0), egui::vec2(3.0, r.height() - 6.0));
    ui.painter().rect_filled(bar, CornerRadius::same(2), theme::color_for(&q.from));
    let x = theme::paint_line(ui, Pos2::new(r.left() + 11.0, r.center().y), &q.from, theme::semibold(12.5), theme::color_for(&q.from), r.width() * 0.4);
    theme::paint_line(ui, Pos2::new(x + 7.0, r.center().y), &q.text, theme::regular(12.5), SUBTLE, r.right() - x - 7.0);
}

fn menu(ui: &mut Ui, l: &ChatLine, act: &mut Option<Act>) {
    let button = |ui: &mut Ui, symbol, text| ui.button(theme::with_icon(symbol, text, 13.5, TEXT)).clicked();
    if !l.system && button(ui, icon::ARROW_BEND_UP_LEFT, tr("Reply")) {
        *act = Some(Act::Reply(answer_to(l)));
        ui.close();
    }
    if !l.text.is_empty() && button(ui, icon::COPY, tr("Copy message")) {
        ui.ctx().copy_text(l.text.clone());
        ui.close();
    }
}

fn message(ui: &mut Ui, l: &ChatLine, first: bool, pictures: &mut Pictures, client: &Client, act: &mut Option<Act>) {
    let (left, width) = (ui.cursor().left(), ui.available_width());
    let text_width = width - TEXT_X - 20.0;
    let mut body = |ui: &mut Ui, top: f32, size: f32, color: Color32| {
        ui.add_space(top);
        let label = egui::Label::new(RichText::new(bidi::apart(&l.text)).size(size).color(color)).wrap();
        ui.horizontal_top(|ui| {
            ui.add_space(TEXT_X);
            ui.allocate_ui(egui::vec2(text_width, 0.0), |ui| {
                let r = if !bidi::has_rtl(&l.text) {
                    mirror::island(ui, true, |ui| ui.add(label), |r| r.rect)
                } else {
                    // Its words are not where egui thinks they are, so it can't be selected.
                    ui.add(label.selectable(false).sense(Sense::click()))
                };
                r.context_menu(|ui| menu(ui, l, act));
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
        let x = theme::paint_line(ui, Pos2::new(left + TEXT_X, r.center().y), &l.from, theme::semibold(14.0), theme::color_for(&l.from), text_width - 120.0);
        theme::paint_line(ui, Pos2::new(x + 8.0, r.center().y + 0.5), &clock(l.ts_ms), theme::regular(11.5), MUTED, 120.0);
    }
    if let Some(q) = &l.quote {
        ui.add_space(3.0);
        let (r, _) = ui.allocate_exact_size(egui::vec2(width, 20.0), Sense::hover());
        quote(ui, Rect::from_min_max(Pos2::new(left + TEXT_X, r.top()), Pos2::new(left + TEXT_X + text_width, r.bottom())), q);
    }
    if let Some(file) = &l.file {
        ui.add_space(5.0);
        picture(ui, l, Source::File(file.id), Some(file), pictures, client, act);
        return;
    }
    body(ui, 3.0, 14.0, TEXT);
    if let Some(link) = &l.link {
        ui.horizontal(|ui| {
            ui.add_space(TEXT_X);
            let text = theme::with_icon(icon::LINK, tr("Open link"), 12.5, ACCENT);
            let open = ui.add(egui::Button::new(text).frame(false)).on_hover_text(link).on_hover_cursor(egui::CursorIcon::PointingHand);
            if open.clicked() {
                ui.ctx().open_url(egui::OpenUrl::new_tab(link));
            }
        });
        if link.starts_with("https://") && is_picture(link) {
            picture(ui, l, Source::Link(link.clone()), None, pictures, client, act);
        }
    }
}

fn picture(ui: &mut Ui, l: &ChatLine, source: Source, file: Option<&FileInfo>, pictures: &mut Pictures, client: &Client, act: &mut Option<Act>) {
    let ctx = ui.ctx().clone();
    let look = pictures.look(&ctx, client, &source, file);
    ui.horizontal_top(|ui| {
        ui.add_space(TEXT_X);
        let button = |ui: &mut Ui, symbol, text: &str, color| ui.add(egui::Button::new(theme::with_icon(symbol, text, 12.5, color)));
        let name = file.map(|f| format!("{} · {}", f.name, human(f.size))).unwrap_or_default();
        match look {
            Look::Offer => {
                let hint = if file.is_some() { name } else { tr("The site it is on will see your internet address.").into() };
                if button(ui, icon::IMAGE, tr("Show the picture"), TEXT).on_hover_text(hint).clicked() {
                    *act = Some(Act::Load(source));
                }
            }
            Look::Failed => {
                if button(ui, icon::WARNING, tr("The picture could not be loaded"), SUBTLE).on_hover_text(name).clicked() {
                    *act = Some(Act::Load(source));
                }
            }
            Look::Loading => {
                let (r, _) = ui.allocate_exact_size(egui::vec2(200.0, 120.0), Sense::hover());
                ui.painter().rect_filled(r, CornerRadius::same(10), CARD);
                ui.painter().text(r.center(), Align2::CENTER_CENTER, icon::IMAGE, theme::icons(28.0), MUTED);
            }
            Look::Ready(texture) => {
                let size = fit(texture.resolution_vec2(), PICTURE.min(egui::vec2(ui.available_width() - 20.0, PICTURE.y)));
                let (r, resp) = ui.allocate_exact_size(size, Sense::click());
                egui::Image::new(texture).corner_radius(CornerRadius::same(10)).paint_at(ui, r);
                resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, tr("Show the picture")));
                resp.context_menu(|ui| menu(ui, l, act));
                if resp.on_hover_text(name).on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                    *act = Some(Act::View(source, file.cloned()));
                }
            }
        }
    });
    ui.add_space(5.0);
}

/// The size of a picture in a box, never larger than it is.
fn fit(size: Vec2, into: Vec2) -> Vec2 {
    size * (into.x / size.x).min(into.y / size.y).min(1.0)
}

/// A picture that was clicked, as large as the window allows.
pub fn viewer(ctx: &egui::Context, s: &mut Session) {
    let Some((source, file)) = s.viewing.clone() else { return };
    let room = ctx.content_rect().size() - egui::vec2(60.0, 130.0);
    let mut close = false;
    let modal = egui::Modal::new(egui::Id::unique("picture")).frame(theme::menu_frame()).show(ctx, |ui| {
        match s.pictures.look(ctx, &s.client, &source, file.as_ref()) {
            Look::Ready(texture) => {
                let (r, _) = ui.allocate_exact_size(fit(texture.resolution_vec2(), room), Sense::hover());
                egui::Image::new(texture).corner_radius(CornerRadius::same(8)).paint_at(ui, r);
            }
            _ => {
                ui.label(tr("Loading…"));
            }
        }
        ui.horizontal(|ui| {
            if let Some(f) = &file {
                if ui.button(theme::with_icon(icon::DOWNLOAD_SIMPLE, tr("Download"), 13.5, TEXT)).clicked() {
                    files::save(f.clone());
                    close = true;
                }
            }
            close |= ui.button(tr("Close")).clicked();
        });
    });
    if close || modal.should_close() {
        s.viewing = None;
    }
}

/// Local time of day, with the date if that is not today.
fn clock(ts_ms: u64) -> String {
    use chrono::{Local, TimeZone};
    let Some(t) = Local.timestamp_millis_opt(ts_ms as i64).single() else { return String::new() };
    let format = if t.date_naive() == Local::now().date_naive() { "%H:%M" } else { "%Y-%m-%d %H:%M" };
    t.format(format).to_string()
}
