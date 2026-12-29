//! The bar for searching in the open chat, and what it found.

use std::{ops::Range, sync::Arc};

use eframe::egui::{self, text::LayoutJob, Align2, Color32, CornerRadius, Frame, Galley, Margin, Pos2, Rect, RichText, Sense, TextFormat, Ui};
use egui_phosphor::regular as icon;

use crate::{
    bidi, chat_ui,
    faces::Faces,
    i18n::tr,
    search::{Marks, Search},
    session::{ChatLine, Session},
    theme::{self},
};

const ROW: f32 = 54.0;
const TEXT_X: f32 = 60.0;

fn place(s: &Session) -> crate::search::Place {
    (s.talk, s.my_channel())
}

/// Ctrl+F opens the search, which this returns true for, and Esc closes it. To be called before anything
/// else is drawn: dialogs and menus come first with Esc.
pub fn keys(ctx: &egui::Context, s: &mut Session) -> bool {
    if s.ask.is_some() || s.viewing.is_some() {
        return false;
    }
    if s.search.open && !egui::Popup::is_any_open(ctx) && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
        s.search.close();
    }
    let find = ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::F));
    if find {
        s.search.start(place(s));
    }
    find
}

/// For the bar above the chat.
pub fn button(ui: &mut Ui, s: &mut Session) {
    let skin = theme::skin(ui);
    let color = if s.search.open { skin.accent } else { skin.subtle };
    if theme::icon_button(ui, icon::MAGNIFYING_GLASS, tr("Search in this chat"), color).clicked() {
        if s.search.open {
            s.search.close();
        } else {
            s.search.start(place(s));
        }
    }
}

/// The lines of the open chat.
fn lines(s: &Session) -> &[ChatLine] {
    match s.talk.and_then(|i| s.talks.get(i)) {
        Some(t) => &t.lines,
        None => s.chat.get(&s.my_channel()).map_or(&[], |l| l),
    }
}

/// Where to type, below the bar above the chat.
pub fn bar(ui: &mut Ui, s: &mut Session) {
    let skin = theme::skin(ui);
    if !s.search.open {
        return;
    }
    let mut search = std::mem::take(&mut s.search);
    let frame = Frame::new().inner_margin(Margin { left: 16, right: 16, top: 4, bottom: 6 });
    egui::Panel::top("search").resizable(false).show_separator_line(false).frame(frame).show(ui, |ui| {
        Frame::new().fill(skin.panel).corner_radius(CornerRadius::same(theme::PILL)).inner_margin(Margin { left: 16, right: 6, top: 4, bottom: 4 }).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                ui.label(RichText::new(icon::MAGNIFYING_GLASS).font(theme::icons(16.0)).color(skin.muted));
                let width = ui.available_width() - 100.0;
                let r = bidi::edit(ui, Some(egui::Id::unique("search")), &mut search.text, |edit| {
                    edit.hint_text(RichText::new(tr("Search in this chat")).color(skin.muted))
                        .desired_width(width)
                        .margin(egui::vec2(2.0, 0.0))
                        .min_size(egui::vec2(0.0, 32.0))
                        .align(Align2::LEFT_CENTER)
                        .frame(Frame::NONE)
                });
                if std::mem::take(&mut search.focus) {
                    r.request_focus();
                }
                search.list |= r.changed() || r.clicked();
                search.update(place(s), lines(s));
                if r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                    search.next();
                    r.request_focus();
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if theme::icon_button(ui, icon::X, tr("Close"), skin.muted).clicked() {
                        search.close();
                    }
                    if !search.query.is_empty() {
                        let more = if search.more || search.asked { "+" } else { "" };
                        let all = format!("{}{more}", search.hits.len() + search.older.len());
                        let count = search.current().map_or(all.clone(), |i| format!("{} / {all}", i + 1));
                        ui.label(RichText::new(count).size(12.5).color(skin.muted));
                    }
                });
            });
        });
    });
    // The server has more than what is here.
    if s.talk.is_none() && s.client.supports_changes() {
        match search.due() {
            Some(wait) if wait.is_zero() => ask(s, &mut search),
            Some(wait) => ui.ctx().request_repaint_after(wait),
            None => {}
        }
    }
    let gone_to = search.jump.as_ref().map(|j| j.line);
    if s.past.as_ref().is_some_and(|p| gone_to.is_some_and(|to| p.lines.iter().all(|l| l.id != to))) {
        s.past = None;
    }
    s.search = search;
}

fn ask(s: &Session, search: &mut Search) {
    let (text, before) = search.ask(lines(s));
    s.client.search(text, before);
}

/// What was found, in place of the chat. False if the chat is to be shown.
pub fn results(ui: &mut Ui, s: &mut Session) -> bool {
    let skin = theme::skin(ui);
    if !s.search.covers() {
        return false;
    }
    let (here, older) = (s.search.hits.len(), s.search.older.len());
    if here + older == 0 && !s.search.more {
        if s.search.asked || s.search.due().is_some_and(|_| s.talk.is_none() && s.client.supports_changes()) {
            theme::empty_state(ui, icon::MAGNIFYING_GLASS, tr("Searching…"), "");
            return true;
        }
        theme::empty_state(ui, icon::MAGNIFYING_GLASS, tr("Nothing found"), tr("Only the open chat is searched."));
        return true;
    }
    let (mut go, mut look, mut further) = (None, None, false);
    let mut area = egui::ScrollArea::vertical().id_salt("results").auto_shrink([false, false]);
    if std::mem::take(&mut s.search.fresh) {
        area = area.vertical_scroll_offset(0.0);
    }
    ui.spacing_mut().item_spacing.y = 0.0;
    let hidden = |l: &ChatLine| !l.system && !s.wrote(l) && s.blocked.has(l.uid.as_deref(), &l.from);
    let last = usize::from(s.search.more || s.search.asked);
    area.show_rows(ui, ROW, here + older + last, |ui, rows| {
        for i in rows {
            if i < here {
                let Some(l) = lines(s).get(s.search.hits[i]) else { continue };
                if row(ui, l, &s.search, &s.faces, hidden(l)) {
                    go = Some(l.id);
                }
            } else if let Some(l) = s.search.older.get(i - here) {
                if row(ui, l, &s.search, &s.faces, hidden(l)) {
                    look = l.kept.as_ref().map(|k| k.id);
                }
            } else {
                ui.allocate_ui(egui::vec2(ui.available_width(), ROW), |ui| {
                    ui.centered_and_justified(|ui| {
                        if s.search.asked {
                            ui.label(RichText::new(tr("Searching…")).color(skin.muted));
                        } else {
                            further = ui.add(egui::Button::new(RichText::new(tr("Search in older messages")).color(skin.accent)).frame(false)).clicked();
                        }
                    });
                });
            }
        }
    });
    if further {
        let mut search = std::mem::take(&mut s.search);
        ask(s, &mut search);
        s.search = search;
    }
    if let Some(id) = look {
        s.look_at(id);
    }
    if let Some(line) = go {
        s.past = None;
        s.search.go(line);
        ui.ctx().request_repaint();
    }
    true
}

fn row(ui: &mut Ui, l: &ChatLine, search: &Search, faces: &Faces, blocked: bool) -> bool {
    let skin = theme::skin(ui);
    let (r, resp) = ui.allocate_exact_size(egui::vec2(ui.available_width(), ROW), Sense::click());
    if blocked {
        theme::paint_line(ui, Pos2::new(r.left() + TEXT_X, r.center().y), tr("A message from somebody you blocked"), theme::regular(13.0), skin.muted, r.width() - TEXT_X - 20.0);
        return false;
    }
    let text = if l.text.is_empty() { l.file.as_ref().map_or("", |f| &f.name) } else { &l.text };
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, format!("{}: {text}", l.from)));
    if resp.hovered() || search.at == Some(l.id) {
        ui.painter().rect_filled(r.shrink2(egui::vec2(8.0, 1.0)), CornerRadius::same(theme::ROUND), skin.card);
    }
    let (left, right) = (r.left() + TEXT_X, r.right() - 20.0);
    let (top, below) = (r.top() + 17.0, r.top() + 37.0);
    if l.system {
        let symbol = if l.file.is_some() { icon::FILE } else { icon::HAND_POINTING };
        ui.painter().text(Pos2::new(r.left() + 34.0, r.center().y), Align2::CENTER_CENTER, symbol, theme::icons(19.0), skin.muted);
    } else {
        faces.avatar(ui, Rect::from_center_size(Pos2::new(r.left() + 34.0, r.center().y), egui::Vec2::splat(32.0)), l.uid.as_deref(), &l.from, theme::Voice::Quiet);
    }
    let mut x = left;
    if !l.from.is_empty() {
        x = 8.0 + theme::paint_line(ui, Pos2::new(left, top), &l.from, theme::semibold(13.5), skin.text, right - left - 120.0);
    }
    theme::paint_line(ui, Pos2::new(x, top + 0.5), &chat_ui::clock(l.ts_ms), theme::regular(11.5), skin.muted, 120.0);
    let (text, marks) = search.query.snippet(text);
    let g = snippet(ui, &text, &marks, right - left);
    ui.painter().galley(Align2::LEFT_CENTER.anchor_size(Pos2::new(left, below), g.size()).min, g, skin.subtle);
    resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked()
}

/// One line with some parts marked. What is too long is cut off by letters: egui would cut a word from
/// right to left at its start.
fn snippet(ui: &Ui, text: &str, marks: &[Range<usize>], width: f32) -> Arc<Galley> {
    let skin = theme::skin(ui);
    let ends: Vec<usize> = text.char_indices().map(|(i, _)| i).chain([text.len()]).collect();
    let layout = |letters: usize| {
        let end = ends[letters];
        let mut job = LayoutJob::default();
        let format = |color, background| TextFormat { font_id: theme::regular(13.0), color, background, ..Default::default() };
        let mut add = |part: Range<usize>, marked| {
            let part = &text[part.start.min(end)..part.end.min(end)];
            if !part.is_empty() {
                job.append(&bidi::apart(part), 0.0, if marked { format(skin.text, skin.marked) } else { format(skin.subtle, Color32::TRANSPARENT) });
            }
        };
        let mut at = 0;
        for m in marks {
            add(at..m.start, false);
            add(m.clone(), true);
            at = m.end;
        }
        add(at..text.len(), false);
        if end < text.len() {
            job.append("…", 0.0, format(skin.subtle, Color32::TRANSPARENT));
        }
        job.wrap.max_width = f32::INFINITY;
        ui.painter().layout_job(job)
    };
    let all = ends.len() - 1;
    let whole = layout(all);
    if whole.size().x <= width {
        return whole;
    }
    // More letters are never narrower.
    let (mut fits, mut too_many) = (0, all);
    while fits + 1 < too_many {
        let half = (fits + too_many) / 2;
        if layout(half).size().x <= width { fits = half } else { too_many = half }
    }
    layout(fits)
}
