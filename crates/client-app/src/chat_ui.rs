//! The messages of a channel or private talk, and the box to write one.

use std::collections::HashMap;

use duskhope_client_core::{Client, FileInfo, LineId, Reaction, ServerKind, UserId, UserInfo};
use eframe::egui::{
    self,
    text::{LayoutJob, TextFormat},
    Align2, Color32, CornerRadius, Frame, Margin, Pos2, Rect, RichText, Sense, Ui, Vec2,
};
use egui_phosphor::regular as icon;

use crate::{
    bidi, emoji,
    faces::Faces,
    files,
    format::Look as Style,
    human,
    i18n::{tr, trf},
    manage,
    message::{self, Quote},
    mirror,
    pictures::{is_picture, shown, Look, Pictures, Source},
    session::{ChatLine, Question, Session},
    session_ui::file_row,
    theme::{self, base},
};

/// Messages by the same person within this time share one header.
const GROUP_MS: u64 = 5 * 60 * 1000;
/// The face of who wrote something.
const FACE: f32 = 38.0;
/// Longer lines are hard to follow back to the start of the next.
const TEXT_WIDTH: f32 = 760.0;
const PICTURE: Vec2 = Vec2::new(320.0, 240.0);

/// What the user wants with a message.
enum Act {
    Reply(Quote),
    View(Source, Option<FileInfo>),
    Load(Source),
    Save(FileInfo),
    Edit(LineId, String),
    Drop(LineId, bool),
    React(LineId, String, bool),
    /// By who they are and what they are called.
    Block(Option<String>, String),
    Report(Question),
}

/// Those that are one click away.
const QUICK: [&str; 6] = ["👍", "❤", "😂", "😮", "😢", "🎉"];

/// What the messages need to know to be drawn.
struct See<'a> {
    client: &'a Client,
    faces: &'a Faces,
    me: String,
    moderates: bool,
    /// In a private talk, who it is with.
    with: Option<Option<UserId>>,
    users: &'a HashMap<UserId, UserInfo>,
    /// Where messages start.
    text_x: f32,
}

/// Beside the faces.
fn margin(width: f32) -> f32 {
    if width < 520.0 { 16.0 } else { 28.0 }
}

/// The box for messages, in the channel or in a private talk.
pub fn field(talk: Option<usize>) -> egui::Id {
    egui::Id::unique(("composer", talk))
}

pub fn composer(ui: &mut Ui, s: &mut Session) {
    let skin = theme::skin(ui);
    let mut send = false;
    let mut attach = false;
    let frame = Frame::new().inner_margin(Margin { left: 16, right: 16, top: 8, bottom: 16 });
    let max = s.client.max_chat_len();
    let talk = s.talk;
    let to = talk.map(|i| s.talks[i].user);
    let files = talk.is_none();
    let field_id = field(talk);
    // Nobody else is typing, so it is for the message.
    if s.editing.is_none() && ui.memory(|m| m.focused().is_none_or(|f| f == field_id)) {
        s.pasted.take_in(ui.ctx(), files);
    }
    let (input, hint) = match talk.map(|i| &mut s.talks[i]) {
        Some(t) => (&mut t.input, trf("Message {}", &[&t.name])),
        None => {
            let ours = s.users.get(&s.me).map_or(0, |u| u.channel);
            let name = s.channels.iter().find(|c| c.id == ours).map_or("", |c| c.name.as_str());
            (&mut s.input, trf("Message {}", &[name]))
        }
    };
    let mut editing = s.editing.is_some() && talk.is_none();
    let mut stop = false;
    let reply = &mut s.reply;
    let pasted = &mut s.pasted;
    let kind = s.client.kind;
    egui::Panel::bottom("composer").resizable(false).show_separator_line(false).frame(frame).show(ui, |ui| {
        if to == Some(None) {
            ui.label(RichText::new(tr("They are no longer connected.")).color(skin.muted));
            return;
        }
        let len = message::outgoing(kind, reply.as_ref(), input).len();
        if len > max {
            let over = (len * 100).div_ceil(max) - 100;
            theme::notice(ui, icon::WARNING, &trf("This message is {}% too long. Shorten it, or send it in parts.", &[&over.to_string()]), skin.danger);
            ui.add_space(6.0);
        }
        if editing {
            let (r, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 32.0), Sense::hover());
            let mut child = ui.new_child(egui::UiBuilder::new().max_rect(Rect::from_min_max(Pos2::new(r.right() - 32.0, r.top()), r.max)));
            stop = theme::icon_button(&mut child, icon::X, tr("Don't change it"), skin.muted).clicked();
            stop |= !egui::Popup::is_any_open(ui.ctx()) && ui.input(|i| i.key_pressed(egui::Key::Escape));
            ui.painter().text(Pos2::new(r.left() + 4.0, r.center().y), Align2::LEFT_CENTER, icon::PENCIL_SIMPLE, theme::icons(15.0), skin.accent);
            theme::paint_line(ui, Pos2::new(r.left() + 26.0, r.center().y), tr("Change your message"), theme::semibold(12.5), skin.subtle, r.width() - 70.0);
            ui.add_space(4.0);
        }
        if let Some(q) = reply {
            let (r, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 32.0), Sense::hover());
            let mut child = ui.new_child(egui::UiBuilder::new().max_rect(Rect::from_min_max(Pos2::new(r.right() - 32.0, r.top()), r.max)));
            let close = theme::icon_button(&mut child, icon::X, tr("Don't reply"), skin.muted).clicked();
            quote(ui, r.with_max_x(r.right() - 36.0), q);
            if close || (!egui::Popup::is_any_open(ui.ctx()) && ui.input(|i| i.key_pressed(egui::Key::Escape))) {
                *reply = None;
            }
            ui.add_space(4.0);
        }
        if !editing {
            pasted.show(ui);
        }
        let with = files && !editing && !pasted.is_empty();
        const TALL: f32 = 52.0;
        let (row, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), TALL), Sense::hover());
        let field = row.with_max_x(row.right() - TALL - 8.0);
        ui.painter().rect_filled(field, CornerRadius::same(theme::PILL), skin.panel);
        let mut inside = ui.new_child(egui::UiBuilder::new().id_salt("field").max_rect(field.shrink2(egui::vec2(10.0, 0.0))).layout(egui::Layout::left_to_right(egui::Align::Center)));
        {
            let ui = &mut inside;
            {
                ui.spacing_mut().item_spacing.x = 2.0;
                if files && !editing {
                    attach = theme::icon_button(ui, icon::PAPERCLIP, tr("Share a file in this channel"), skin.muted).clicked();
                }
                let width = ui.available_width() - 34.0;
                let id = field_id;
                for (key, mark) in [(egui::Key::B, "**"), (egui::Key::I, "*")] {
                    if ui.memory(|m| m.has_focus(id)) && ui.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, key)) {
                        surround(ui.ctx(), id, input, mark);
                    }
                }
                let r = bidi::edit(ui, Some(id), input, |edit| {
                    edit.hint_text(RichText::new(hint).size(15.0).color(skin.muted))
                        .font(theme::regular(15.0))
                        .desired_width(width)
                        .min_size(egui::vec2(0.0, 40.0))
                        .align(Align2::LEFT_CENTER)
                        .frame(Frame::new().inner_margin(Margin::symmetric(8, 0)))
                });
                if std::mem::take(&mut s.focus_composer) {
                    r.request_focus();
                    if editing {
                        // Behind the text, to go on with it.
                        let mut state = egui::TextEdit::load_state(ui.ctx(), id).unwrap_or_default();
                        let end = egui::text::CCursor::new(input.chars().count());
                        state.cursor.set_char_range(Some(egui::text::CCursorRange::one(end)));
                        state.store(ui.ctx(), id);
                    }
                }
                if r.has_focus() {
                    ui.painter().rect_stroke(field, CornerRadius::same(theme::PILL), egui::Stroke::new(2.0, skin.text), egui::StrokeKind::Inside);
                }
                let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                let faces = theme::icon_button(ui, icon::SMILEY, tr("Emoji"), skin.muted);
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
                let ready = (!input.trim().is_empty() || with) && (!with || pasted.ready()) && message::outgoing(kind, reply.as_ref(), input).len() <= max;
                let (fill, ink) = if ready { (skin.text, skin.bg) } else { (skin.card, skin.muted) };
                let button = theme::Block { icon: Some(icon::ARROW_UP), text: "", name: tr("Send"), fill, ink, size: 15.0 };
                let place = row.with_min_x(row.right() - TALL);
                // It is not in the field.
                let mut outside = ui.new_child(egui::UiBuilder::new().id_salt("send").max_rect(place));
                outside.set_clip_rect(row.expand(4.0));
                let clicked = button.show(&outside, place, outside.scope_id().with("send")).clicked();
                send = ready && (clicked || enter);
                if clicked || enter {
                    r.request_focus();
                }
            }
        }
    });
    editing &= !stop;
    if stop {
        s.stop_editing();
    } else if send && editing {
        let text = std::mem::take(input);
        s.save_edit(text);
    } else if send {
        s.past = None;
        let typed = std::mem::take(input);
        if !typed.trim().is_empty() {
            let text = message::outgoing(kind, s.reply.take().as_ref(), &typed);
            match to.flatten() {
                Some(user) => s.client.send_private(user, text),
                None => s.client.send_chat(text),
            }
        }
        if files {
            for path in s.pasted.send() {
                let ctx = ui.ctx().clone();
                s.upload(path, move || crate::wake_app(&ctx));
            }
        }
    }
    if attach {
        files::upload(ui.ctx());
    }
}

/// Put a mark on both sides of what is selected in a text box, which stays selected.
fn surround(ctx: &egui::Context, field: egui::Id, text: &mut String, mark: &str) {
    use egui::text::{CCursor, CCursorRange};
    let mut state = egui::TextEdit::load_state(ctx, field).unwrap_or_default();
    let letters = text.chars().count();
    let range = state.cursor.char_range().map_or([letters; 2], |r| [r.primary, r.secondary].map(|c| c.index.0.min(letters)));
    let (from, to) = (range[0].min(range[1]), range[0].max(range[1]));
    for at in [to, from] {
        text.insert_str(text.char_indices().nth(at).map_or(text.len(), |(i, _)| i), mark);
    }
    state.cursor.set_char_range(Some(CCursorRange::two(CCursor::new(from + mark.len()), CCursor::new(to + mark.len()))));
    state.store(ctx, field);
}

/// The message list. Lines that are off screen only take up their known (or guessed) height, so
/// the cost of a frame does not grow with the length of the history.
pub fn chat(ui: &mut Ui, s: &mut Session) {
    let skin = theme::skin(ui);
    let my_channel = s.my_channel();
    let past = s.talk.is_none() && s.past.as_ref().is_some_and(|p| p.channel == my_channel);
    if past {
        let frame = Frame::new().inner_margin(Margin::symmetric(16, 4));
        let text = theme::with_icon(icon::ARROW_DOWN, tr("Back to the newest messages"), 13.0, skin.accent);
        let bar = egui::Panel::bottom("past").resizable(false).show_separator_line(false).frame(frame);
        if bar.show(ui, |ui| ui.add_sized([ui.available_width(), 32.0], egui::Button::new(text)).clicked()).inner {
            s.past = None;
            ui.ctx().request_repaint();
            return;
        }
    }
    let see = See { client: &s.client, faces: &s.faces, me: s.name(s.me), moderates: s.moderates(), with: s.talk.map(|i| s.talks[i].user), users: &s.users, text_x: margin(ui.available_width()) + FACE + 12.0 };
    let (lines, title, hint) = match s.talk.and_then(|i| s.talks.get_mut(i)) {
        None if past => (s.past.as_mut().map(|p| &mut p.lines).unwrap(), "", ""),
        Some(t) => (&mut t.lines, tr("No messages yet"), tr("Only the two of you can read what you write here.")),
        None => (s.chat.entry(my_channel).or_default(), tr("It's quiet in here"), tr("Say something, or send the first message.")),
    };
    if lines.is_empty() {
        theme::empty_state(ui, icon::CHATS_CIRCLE, title, hint);
        return;
    }
    let blocked: Vec<bool> = lines.iter().map(|l| !l.system && l.from != see.me && s.blocked.has(l.uid.as_deref(), &l.from)).collect();
    let pictures = &mut s.pictures;
    pictures.poll(ui.ctx());
    let mut act = None;
    // Every chat has its own place to scroll to.
    let place = (s.talk, my_channel, past);
    let jump = &mut s.search.jump;
    let mut area = egui::ScrollArea::vertical().id_salt(place).stick_to_bottom(!past).auto_shrink([false, false]);
    if let Some(to) = jump.as_ref().and_then(|j| j.offset()) {
        area = area.vertical_scroll_offset(to).stick_to_bottom(false);
    }
    let mut found = None;
    let area = area.show(ui, |ui| {
        let start = ui.cursor().top();
        ui.spacing_mut().item_spacing = egui::vec2(8.0, 0.0);
        ui.style_mut().interaction.selectable_labels = true;
        let clip = ui.clip_rect().expand(100.0);
        ui.add_space(10.0);
        // A few messages are at the bottom, where the next one comes.
        let first = |i: usize, lines: &[ChatLine]| match i.checked_sub(1).map(|p| &lines[p]) {
            Some(p) => p.system || p.from != lines[i].from || p.uid != lines[i].uid || lines[i].ts_ms.saturating_sub(p.ts_ms) > GROUP_MS || lines[i].quote.is_some(),
            None => true,
        };
        let height = |l: &ChatLine, first: bool| l.height.unwrap_or(if first && !l.system { 58.0 } else { 26.0 });
        let view = ui.clip_rect().height();
        let mut all = 16.0;
        for (i, l) in lines.iter().enumerate().filter(|(i, _)| !blocked[*i]) {
            all += height(l, first(i, lines));
            if all >= view {
                break;
            }
        }
        ui.add_space((view - all).max(0.0));
        for i in (0..lines.len()).filter(|i| !blocked[*i]) {
            let first = first(i, lines);
            let l = &mut lines[i];
            let h = height(l, first);
            let top = ui.cursor().top();
            let light = jump.as_ref().filter(|j| j.line == l.id).and_then(|j| j.light());
            if light.is_some() {
                found = Some(top - start);
            }
            if top + h < clip.top() || top > clip.bottom() {
                ui.allocate_space(egui::vec2(1.0, h));
                continue;
            }
            let behind = ui.painter().add(egui::Shape::Noop);
            let r = ui.push_id(l.id, |ui| {
                // Around the text too, or it is hard to hit with a finger. Below what the message has in it.
                if !l.system {
                    let whole = Rect::from_min_size(ui.cursor().min, egui::vec2(ui.available_width(), h));
                    ui.interact(whole, ui.scope_id().with("whole"), Sense::click()).context_menu(|ui| menu(ui, l, &see, &mut act));
                }
                message(ui, l, first, pictures, &see, &mut act);
            });
            let r = r.response.rect;
            l.height = Some(r.height());
            if let Some(light) = light {
                let lit = Rect::from_x_y_ranges(ui.clip_rect().x_range().shrink(6.0), r.top() + 1.0..=r.bottom() + 3.0);
                ui.painter().set(behind, egui::Shape::rect_filled(lit, CornerRadius::same(theme::ROUND), skin.accent.gamma_multiply(0.3 * light)));
            }
            if !l.system && ui.rect_contains_pointer(r) {
                let button = Rect::from_min_size(Pos2::new(ui.clip_rect().right() - 52.0, r.bottom() - 30.0), Vec2::splat(32.0));
                let resp = ui.interact(button, ui.scope_id().with(("reply", l.id)), Sense::click());
                resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, tr("Reply")));
                ui.painter().rect_filled(button, CornerRadius::same(theme::ROUND), if resp.hovered() { skin.hover } else { skin.card });
                ui.painter().text(button.center(), Align2::CENTER_CENTER, icon::ARROW_BEND_UP_LEFT, theme::icons(15.0), if resp.hovered() { skin.text } else { skin.muted });
                if resp.on_hover_text(tr("Reply")).clicked() {
                    act = Some(Act::Reply(answer_to(l)));
                }
            }
        }
        ui.add_space(6.0);
    });
    if let Some(j) = jump {
        match found {
            Some(top) => j.drawn(top, area.inner_rect.height()),
            None => *jump = None,
        }
        ui.ctx().request_repaint();
    }
    match act {
        Some(Act::Reply(q)) => {
            s.stop_editing();
            s.reply = Some(q);
            s.focus_composer = true;
        }
        Some(Act::View(source, file)) => s.viewing = Some((source, file)),
        Some(Act::Load(source)) => s.pictures.ask(source),
        Some(Act::Save(file)) => files::save(ui.ctx(), file),
        Some(Act::Edit(id, raw)) => s.edit(id, raw),
        Some(Act::Drop(id, file)) => s.ask(Question::DropLine { id, file }),
        Some(Act::Block(uid, name)) => {
            s.block(uid.as_deref(), &name, true);
            ui.ctx().request_repaint();
        }
        Some(Act::Report(what)) => manage::start(s, what),
        Some(Act::React(id, emoji, on)) => s.client.react(id, emoji, on),
        None => {}
    }
}

fn answer_to(l: &ChatLine) -> Quote {
    Quote::new(&l.from, l.file.as_ref().map_or(&l.text, |f| &f.name))
}

/// Who said what, on one line with a bar in front.
fn quote(ui: &Ui, r: Rect, q: &Quote) {
    let skin = theme::skin(ui);
    let bar = Rect::from_min_size(Pos2::new(r.left(), r.top() + 3.0), egui::vec2(3.0, r.height() - 6.0));
    ui.painter().rect_filled(bar, CornerRadius::same(2), skin.outline);
    let x = theme::paint_line(ui, Pos2::new(r.left() + 11.0, r.center().y), &q.from, theme::semibold(13.0), skin.subtle, r.width() * 0.4);
    theme::paint_line(ui, Pos2::new(x + 7.0, r.center().y), &q.text, theme::regular(13.0), skin.muted, r.right() - x - 7.0);
}

fn menu(ui: &mut Ui, l: &ChatLine, see: &See, act: &mut Option<Act>) {
    let skin = theme::skin(ui);
    let kept = l.kept.as_ref();
    if let Some(k) = kept {
        let mut picked = None;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            for e in QUICK {
                let b = ui.add_sized([30.0, 30.0], egui::Button::new(RichText::new(e).size(17.0)).frame(false));
                b.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, e));
                picked = picked.or(b.clicked().then_some(e));
            }
        });
        ui.menu_button(theme::with_icon(icon::SMILEY, tr("Other emoji"), 13.5, skin.text), |ui| picked = picked.or(emoji::picker(ui)));
        if let Some(e) = picked {
            *act = Some(Act::React(k.id, e.into(), !reacted(&k.reactions, e, &see.me)));
            ui.close();
        }
        ui.separator();
    }
    let button = |ui: &mut Ui, symbol, text| ui.button(theme::with_icon(symbol, text, 13.5, skin.text)).clicked();
    if !l.system && button(ui, icon::ARROW_BEND_UP_LEFT, tr("Reply")) {
        *act = Some(Act::Reply(answer_to(l)));
        ui.close();
    }
    if !l.text.is_empty() && button(ui, icon::COPY, tr("Copy message")) {
        ui.ctx().copy_text(l.text.clone());
        ui.close();
    }
    if let Some(file) = l.file.as_ref().filter(|_| button(ui, icon::DOWNLOAD_SIMPLE, tr("Download"))) {
        *act = Some(Act::Save(file.clone()));
        ui.close();
    }
    let theirs = !l.system && l.from != see.me && kept.is_none_or(|k| !k.ours);
    if theirs {
        // TeamSpeak only takes a report about somebody who is here.
        let user = see.with.flatten().or_else(|| see.users.values().find(|u| u.uid.is_some() && u.uid == l.uid).map(|u| u.id));
        let possible = see.client.supports_reports() && (see.client.kind == ServerKind::Dusk || user.is_some());
        if possible && button(ui, icon::FLAG, tr("Report")) {
            let said = l.file.as_ref().map_or(&l.text, |f| &f.name).clone();
            *act = Some(Act::Report(Question::Report { about: l.from.clone(), user, line: kept.map(|k| k.id), said }));
            ui.close();
        }
        if button(ui, icon::HAND_PALM, tr("Block")) {
            *act = Some(Act::Block(l.uid.clone(), l.from.clone()));
            ui.close();
        }
    }
    let Some(k) = kept else { return };
    if k.ours && l.file.is_none() && button(ui, icon::PENCIL_SIMPLE, tr("Change")) {
        *act = Some(Act::Edit(k.id, k.raw.clone()));
        ui.close();
    }
    if (k.ours || see.moderates) && ui.button(theme::with_icon(icon::TRASH, tr("Delete"), 13.5, skin.danger)).clicked() {
        *act = Some(Act::Drop(k.id, l.file.is_some()));
        ui.close();
    }
}

fn reacted(all: &[Reaction], emoji: &str, name: &str) -> bool {
    all.iter().any(|r| r.emoji == emoji && r.by.iter().any(|b| b == name))
}

/// Below a message: whether it was changed, and what people think of it.
fn foot(ui: &mut Ui, l: &ChatLine, width: f32, see: &See, act: &mut Option<Act>) {
    let skin = theme::skin(ui);
    let Some(k) = l.kept.as_ref().filter(|k| k.edited || !k.reactions.is_empty()) else { return };
    ui.add_space(3.0);
    ui.horizontal_top(|ui| {
        ui.add_space(see.text_x);
        ui.allocate_ui(egui::vec2(width, 0.0), |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = egui::vec2(5.0, 4.0);
                if k.edited {
                    ui.label(RichText::new(tr("changed")).size(11.5).color(skin.muted));
                }
                for r in &k.reactions {
                    let mine = reacted(std::slice::from_ref(r), &r.emoji, &see.me);
                    let text = RichText::new(format!("{} {}", r.emoji, r.by.len())).size(13.0).color(if mine { skin.text } else { skin.subtle });
                    let fill = if mine { skin.marked } else { skin.card };
                    let chip = ui.add(egui::Button::new(text).fill(fill).corner_radius(CornerRadius::same(theme::ROUND)));
                    if chip.on_hover_text(r.by.join(", ")).clicked() {
                        *act = Some(Act::React(k.id, r.emoji.clone(), !mine));
                    }
                }
            });
        });
    });
}

fn message(ui: &mut Ui, l: &ChatLine, first: bool, pictures: &mut Pictures, see: &See, act: &mut Option<Act>) {
    let skin = theme::skin(ui);
    let (left, width) = (ui.cursor().left(), ui.available_width());
    let text_width = (width - see.text_x - margin(width)).min(TEXT_WIDTH);
    let mut body = |ui: &mut Ui, top: f32, size: f32, color: Color32| {
        ui.add_space(top);
        // Otherwise egui has everything in the right place already.
        let ordered = bidi::has_rtl(&l.text) || l.text.chars().any(bidi::is_digit);
        ui.horizontal_top(|ui| {
            ui.add_space(see.text_x);
            ui.allocate_ui(egui::vec2(text_width, 0.0), |ui| {
                let r = if !ordered {
                    mirror::island(ui, true, |ui| formatted(ui, l, size, color, text_width, false), |r| r.rect)
                } else {
                    formatted(ui, l, size, color, text_width, true)
                };
                r.context_menu(|ui| menu(ui, l, see, act));
            });
        });
    };
    if l.system {
        body(ui, 6.0, 13.0, skin.muted);
        ui.add_space(3.0);
        return;
    }
    if first {
        ui.add_space(14.0);
        let (r, _) = ui.allocate_exact_size(egui::vec2(width, 20.0), Sense::hover());
        let x = left + see.text_x;
        see.faces.avatar(ui, Rect::from_min_size(Pos2::new(x - FACE - 12.0, r.top() + 1.0), Vec2::splat(FACE)), l.uid.as_deref(), &l.from, theme::Voice::Quiet);
        let x = theme::paint_line(ui, Pos2::new(x, r.center().y), &l.from, theme::semibold(15.0), skin.text, text_width - 110.0);
        theme::paint_line(ui, Pos2::new(x + 8.0, r.center().y + 0.5), &clock(l.ts_ms), theme::regular(12.5), skin.muted, 120.0);
    }
    if let Some(q) = &l.quote {
        ui.add_space(3.0);
        let (r, _) = ui.allocate_exact_size(egui::vec2(width, 20.0), Sense::hover());
        quote(ui, Rect::from_min_max(Pos2::new(left + see.text_x, r.top()), Pos2::new(left + see.text_x + text_width, r.bottom())), q);
    }
    if l.file.is_some() {
        if !l.text.is_empty() {
            body(ui, 2.0, 15.0, skin.text);
        }
        for file in l.file.iter().chain(&l.more) {
            ui.add_space(5.0);
            if shown(file) {
                picture(ui, l, Source::File(file.id), Some(file), pictures, see, act);
                continue;
            }
            ui.horizontal(|ui| {
                ui.add_space(see.text_x);
                let card = file_row(ui, file, "", text_width.min(300.0), skin.card);
                card.context_menu(|ui| menu(ui, l, see, act));
                if card.clicked() {
                    *act = Some(Act::Save(file.clone()));
                }
            });
        }
        return foot(ui, l, text_width, see, act);
    }
    body(ui, 2.0, 15.0, skin.text);
    if let Some(link) = &l.link {
        ui.horizontal(|ui| {
            ui.add_space(see.text_x);
            let text = theme::with_icon(icon::LINK, tr("Open link"), 12.5, skin.accent);
            let open = ui.add(egui::Button::new(text).frame(false)).on_hover_text(link).on_hover_cursor(egui::CursorIcon::PointingHand);
            if open.clicked() {
                ui.ctx().open_url(egui::OpenUrl::new_tab(link));
            }
        });
        if link.starts_with("https://") && is_picture(link) {
            picture(ui, l, Source::Link(link.clone()), None, pictures, see, act);
        }
    }
    foot(ui, l, text_width, see, act);
}

/// The text of a message as its marks say, with links that can be clicked. `ordered`: [`mirror`] will move
/// its words, so they are not where egui thinks they are.
fn formatted(ui: &mut Ui, l: &ChatLine, size: f32, color: Color32, width: f32, ordered: bool) -> egui::Response {
    let skin = theme::skin(ui);
    let mut job = LayoutJob::default();
    job.wrap.max_width = width;
    // Which span a section of the job belongs to.
    let mut spans = Vec::new();
    for (i, s) in l.spans.iter().enumerate() {
        let (text, look) = (&l.text[s.at.clone()], s.look);
        // No span of a quote goes on over the end of its line.
        if look.quote && (s.at.start == 0 || l.text[..s.at.start].ends_with('\n')) {
            job.append("▎\u{2009}", 0.0, TextFormat { color: skin.muted, font_id: theme::mono(size), ..Default::default() });
            spans.push(i);
        }
        // Slanted letters lean over what is on their right: the next text, or the one before.
        let lean = !ordered && i > 0 && l.spans[i - 1].look.italic && !look.italic;
        let gap = if ordered && look.italic && bidi::has_rtl(text) { "\u{2009}" } else { "" };
        job.append(&(gap.to_string() + &bidi::apart(text)), if lean { 2.0 } else { 0.0 }, style(look, size, color, skin));
        spans.push(i);
    }
    let galley = ui.painter().layout_job(job);
    let behind = ui.painter().add(egui::Shape::Noop);
    let label = egui::Label::new(galley.clone());
    // Its words are not where egui thinks they are, so it can't be selected.
    let r = ui.add(if ordered { label.selectable(false).sense(Sense::click()) } else { label });

    let blocks = blocks(&galley, |i| l.spans[spans[i]].look.block);
    if !blocks.is_empty() {
        let shapes = blocks.into_iter().map(|y| {
            let rect = Rect::from_x_y_ranges(r.rect.x_range(), (r.rect.top() + y.min)..=(r.rect.top() + y.max));
            egui::Shape::rect_filled(rect.expand2(egui::vec2(6.0, 2.0)), CornerRadius::same(theme::ROUND), skin.card)
        });
        ui.painter().set(behind, egui::Shape::Vec(shapes.collect()));
    }
    let over = r.hover_pos().filter(|_| l.spans.iter().any(|s| s.look.link));
    let span = over.and_then(|p| mirror::section_at(&galley, !ordered, p - r.rect.min)).map(|i| &l.spans[spans[i]]);
    if let Some(link) = span.filter(|s| s.look.link).map(|s| &l.text[s.at.clone()]) {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        if r.clicked() {
            ui.ctx().open_url(egui::OpenUrl::new_tab(link));
        }
    }
    r
}

/// From where to where there are lines of certain sections.
fn blocks(galley: &egui::Galley, which: impl Fn(usize) -> bool) -> Vec<egui::Rangef> {
    let mut out: Vec<egui::Rangef> = Vec::new();
    if !(0..galley.job.sections.len()).any(&which) {
        return out;
    }
    for (row, _) in galley.rows.iter().zip(mirror::row_sections(galley)).filter(|(_, section)| which(*section)) {
        let y = row.rect().y_range();
        match out.last_mut() {
            Some(last) if last.max + 1.0 >= y.min => last.max = y.max,
            _ => out.push(y),
        }
    }
    out
}

fn style(look: Style, size: f32, color: Color32, skin: &theme::Skin) -> TextFormat {
    let size = size + [0.0, 5.0, 3.0, 1.5][usize::from(look.heading.min(3))];
    let color = match look {
        Style { link: true, .. } => skin.accent,
        Style { color: Some(c), .. } => theme::readable(c, skin),
        Style { quote: true, .. } => skin.subtle,
        _ => color,
    };
    let line = |on: bool| if on { egui::Stroke::new(1.0, color) } else { egui::Stroke::NONE };
    TextFormat {
        font_id: match look {
            Style { code: true, .. } => theme::mono(size - 1.0),
            Style { bold: true, .. } | Style { heading: 1.., .. } => theme::semibold(size),
            _ => theme::regular(size),
        },
        color,
        background: if look.code && !look.block { skin.card } else { Color32::TRANSPARENT },
        italics: look.italic,
        underline: line(look.under),
        strikethrough: line(look.strike),
        ..Default::default()
    }
}

fn picture(ui: &mut Ui, l: &ChatLine, source: Source, file: Option<&FileInfo>, pictures: &mut Pictures, see: &See, act: &mut Option<Act>) {
    let skin = theme::skin(ui);
    let ctx = ui.ctx().clone();
    let look = pictures.look(&ctx, see.client, &source, file);
    ui.horizontal_top(|ui| {
        ui.add_space(see.text_x);
        let button = |ui: &mut Ui, symbol, text: &str, color| ui.add(egui::Button::new(theme::with_icon(symbol, text, 12.5, color)));
        let name = file.map(|f| format!("{} · {}", f.name, human(f.size))).unwrap_or_default();
        match look {
            Look::Offer => {
                let hint = if file.is_some() { name } else { tr("The site it is on will see your internet address.").into() };
                if button(ui, icon::IMAGE, tr("Show the picture"), skin.text).on_hover_text(hint).clicked() {
                    *act = Some(Act::Load(source));
                }
            }
            Look::Failed => {
                if button(ui, icon::WARNING, tr("The picture could not be loaded"), skin.subtle).on_hover_text(name).clicked() {
                    *act = Some(Act::Load(source));
                }
            }
            Look::Loading => {
                let (r, _) = ui.allocate_exact_size(egui::vec2(200.0, 120.0), Sense::hover());
                ui.painter().rect_filled(r, CornerRadius::same(theme::ROUND), skin.card);
                ui.painter().text(r.center(), Align2::CENTER_CENTER, icon::IMAGE, theme::icons(28.0), skin.muted);
            }
            Look::Ready(texture) => {
                let size = fit(texture.resolution_vec2(), PICTURE.min(egui::vec2(ui.available_width() - 20.0, PICTURE.y)));
                let (r, resp) = ui.allocate_exact_size(size, Sense::click());
                egui::Image::new(texture).corner_radius(CornerRadius::same(theme::ROUND)).paint_at(ui, r);
                resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, tr("Show the picture")));
                resp.context_menu(|ui| menu(ui, l, see, act));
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
    s.pictures.poll(ctx);
    let modal = egui::Modal::new(egui::Id::unique("picture")).frame(theme::menu_frame()).show(ctx, |ui| {
        match s.pictures.look(ctx, &s.client, &source, file.as_ref()) {
            Look::Ready(texture) => {
                let (r, _) = ui.allocate_exact_size(fit(texture.resolution_vec2(), room), Sense::hover());
                egui::Image::new(texture).corner_radius(CornerRadius::same(theme::ROUND)).paint_at(ui, r);
            }
            _ => {
                ui.label(tr("Loading…"));
            }
        }
        ui.horizontal(|ui| {
            if let Some(f) = &file {
                if ui.button(theme::with_icon(icon::DOWNLOAD_SIMPLE, tr("Download"), 13.5, base().text)).clicked() {
                    files::save(ctx, f.clone());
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
pub fn clock(ts_ms: u64) -> String {
    use chrono::{Local, TimeZone};
    let Some(t) = Local.timestamp_millis_opt(ts_ms as i64).single() else { return String::new() };
    let format = if t.date_naive() == Local::now().date_naive() { "%H:%M" } else { "%Y-%m-%d %H:%M" };
    t.format(format).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marks_go_around_the_selection() {
        use egui::text::{CCursor, CCursorRange};
        let ctx = egui::Context::default();
        let id = egui::Id::unique("box");
        let mut text = "سلام خوبی".to_string();
        let mut state = egui::TextEdit::load_state(&ctx, id).unwrap_or_default();
        state.cursor.set_char_range(Some(CCursorRange::two(CCursor::new(4), CCursor::new(0))));
        state.store(&ctx, id);
        surround(&ctx, id, &mut text, "**");
        surround(&ctx, id, &mut text, "*");
        assert_eq!(text, "***سلام*** خوبی");
        let mut empty = String::new();
        surround(&ctx, id, &mut empty, "**");
        assert_eq!(empty, "****");
    }
}
