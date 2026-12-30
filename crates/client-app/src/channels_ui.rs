//! The channels, and who is in them. The list has a row for each, which goes there with one click; everybody in
//! our own has a large face.

use std::collections::{HashMap, HashSet};

use duskhope_client_core::{ChannelId, ChannelNode, Look, Manage, Muted, Rights, Role, ServerKind, ShareInfo, UserId, UserInfo};
use eframe::egui::{self, Align2, Color32, CornerRadius, Frame, Margin, Pos2, Rect, Response, RichText, Sense, Ui, Vec2};
use egui_phosphor::regular as icon;

use crate::{
    faces::Faces,
    files,
    i18n::{tr, trf},
    manage,
    pictures::Source,
    search::{fold, Query},
    session::{channel_look, Align, ChannelLook, Question, Session},
    signs,
    store::Settings,
    theme::{self, base, CORAL, INK, Voice},
    video_ui,
};

const DIVIDER: f32 = 17.0;
const HEADING: f32 = 38.0;
/// How much further to the right a channel in another one is.
const INDENT: f32 = 18.0;
/// Around the text of a row.
const PAD: f32 = 16.0;
/// The menus.
const MENU: f32 = 202.0;

/// What the list shows, and what it says.
#[derive(Default)]
pub struct View {
    /// Looked for in the names of channels and people.
    pub find: String,
    /// The box for that is there.
    pub finding: bool,
    /// Channels whose inner ones are hidden.
    folded: HashSet<ChannelId>,
    /// Where we were in the last frame.
    was: Option<ChannelId>,
    /// Bring our channel into view.
    show_ours: bool,
}

impl View {
    /// Show the box to look for something, or put it away.
    pub fn search(&mut self, on: bool) {
        self.finding = on;
        self.find.clear();
    }

    /// Hide what is inside of a channel, or show it again.
    pub fn fold(&mut self, channel: ChannelId) {
        if !self.folded.remove(&channel) {
            self.folded.insert(channel);
        }
    }

    /// When we are in another channel than before, by ourselves or not, bring it into view.
    fn follow(&mut self, ours: ChannelId, channels: &[ChannelNode]) {
        if self.was == Some(ours) {
            return;
        }
        // On TeamSpeak it may not be one of them until the server has told us where we are.
        let Some(at) = channels.iter().position(|c| c.id == ours) else { return };
        // It must not be hidden in another one.
        let mut depth = channels[at].depth;
        for c in channels[..at].iter().rev() {
            if c.depth < depth {
                depth = c.depth;
                self.folded.remove(&c.id);
            }
        }
        self.show_ours |= self.was.replace(ours).is_some();
    }
}

// ───────────────────────── what to show ─────────────────────────

/// A channel that is shown.
#[derive(Debug, PartialEq)]
struct Row {
    /// Its place among the channels.
    at: usize,
    /// There are others inside of it.
    parent: bool,
    folded: bool,
    /// People in the ones inside, if those are hidden.
    hidden: usize,
}

/// What is known of a channel, or of all those inside of one.
#[derive(Default, Clone, Copy)]
struct Has {
    channels: bool,
    people: usize,
    ours: bool,
    found: bool,
}

impl Has {
    fn and(self, o: Self) -> Self {
        Self { channels: self.channels || o.channels, people: self.people + o.people, ours: self.ours || o.ours, found: self.found || o.found }
    }
}

/// The channels to show. `about`: how many are in one, and whether it or somebody there is looked for (`None`:
/// nothing is).
fn rows(channels: &[ChannelNode], ours: ChannelId, folded: &HashSet<ChannelId>, hide_empty: bool, about: impl Fn(&ChannelNode) -> (usize, Option<bool>)) -> Vec<Row> {
    // From the last to the first: then all that is inside of one is known when it comes.
    let mut open: Vec<Has> = Vec::new();
    let mut all: Vec<(Has, Has, bool)> = Vec::with_capacity(channels.len());
    for c in channels.iter().rev() {
        let depth = usize::from(c.depth);
        let inside = open.drain((depth + 1).min(open.len())..).fold(Has::default(), Has::and);
        let (people, found) = about(c);
        let own = Has { channels: true, people, ours: c.id == ours, found: found == Some(true) };
        open.resize(depth + 1, Has::default());
        open[depth] = open[depth].and(own).and(inside);
        all.push((own, inside, found.is_some()));
    }
    let mut out = Vec::new();
    let mut hidden_below = None;
    for (at, (c, (own, inside, searching))) in channels.iter().zip(all.into_iter().rev()).enumerate() {
        if hidden_below.is_some_and(|depth| c.depth <= depth) {
            hidden_below = None;
        }
        let show = if searching {
            own.found || inside.found
        } else {
            own.ours || (hidden_below.is_none() && !(hide_empty && own.people + inside.people == 0 && !inside.ours))
        };
        let folded = inside.channels && !searching && folded.contains(&c.id);
        if folded && hidden_below.is_none() {
            hidden_below = Some(c.depth);
        }
        if show {
            out.push(Row { at, parent: inside.channels && !searching, folded, hidden: if folded { inside.people } else { 0 } });
        }
    }
    out
}

fn people(n: usize) -> String {
    match n {
        0 => tr("Empty").into(),
        1 => tr("1 person").into(),
        n => trf("{} people", &[&n.to_string()]),
    }
}

// ───────────────────────── drawing ─────────────────────────

/// What the rows and faces need to know.
struct See<'a> {
    s: &'a Session,
    rights: &'a Rights,
    role: Role,
    speaking: HashSet<UserId>,
    query: Query,
    ours: ChannelId,
}

/// What the user wants.
#[derive(Default)]
struct Acts {
    join: Option<ChannelId>,
    fold: Option<ChannelId>,
    ask: Option<Question>,
    volume: Option<(String, f32, bool)>,
    person: Option<(UserId, String, Person)>,
    watch: Option<ShareInfo>,
    manage: Vec<Manage>,
    away: Option<bool>,
    hide_empty: Option<bool>,
    /// Look for nothing any more.
    clear: bool,
}

/// What to do with somebody.
enum Person {
    /// The new volume, and whether it stays that way (the slider was let go).
    Volume(f32, bool),
    Write,
    Poke,
    /// Hear and read nothing of them, or everything again.
    Block(bool),
    Report,
    /// See it large.
    Picture(Source),
}

impl See<'_> {
    fn finds(&self, name: &str) -> bool {
        !self.query.is_empty() && self.query.finds(&fold(name))
    }

    /// Our own at once, and also where the server does not pass it on.
    fn muted(&self, u: &UserInfo) -> Muted {
        let c = &self.s.client;
        if u.id == self.s.me { Muted { microphone: c.muted(), speakers: c.deafened() } } else { u.muted }
    }

    /// Whoever only hears nobody can still be heard, so that has a sign of its own.
    fn voice(&self, u: &UserInfo) -> Voice {
        if self.muted(u).microphone { Voice::Off } else if self.speaking.contains(&u.id) { Voice::Talking } else { Voice::Quiet }
    }

    fn face(&self, ui: &Ui, r: Rect, u: &UserInfo) {
        if self.s.player.bot() != Some(u.id) {
            return self.s.faces.avatar(ui, r, u.uid.as_deref(), &u.name, self.voice(u));
        }
        // The music bot has none.
        let ink = if self.speaking.contains(&u.id) { theme::NIGHT.accent } else { Color32::WHITE };
        ui.painter().circle_filled(r.center(), r.width() * 0.5, INK);
        theme::paint_icon(ui, r.center(), icon::MUSIC_NOTES, r.width() * 0.46, ink);
    }

    /// Somebody in words.
    fn said(&self, u: &UserInfo) -> String {
        let mut said = u.name.clone();
        for more in [if u.id == self.s.me { tr("You") } else { "" }, &signs::words(u, self.muted(u)), if self.speaking.contains(&u.id) { tr("Speaking") } else { "" }] {
            if !more.is_empty() {
                said = format!("{said} · {more}");
            }
        }
        said
    }
}

/// Those who talk in our channel, by name.
pub fn talkers(s: &Session) -> Vec<&str> {
    let ours = s.my_channel();
    let mut ids = s.client.speaking();
    // Music is not talk.
    ids.retain(|id| *id != s.me && Some(*id) != s.player.bot());
    if s.client.transmitting() && !signs::silent(s) {
        ids.push(s.me);
    }
    let mut names: Vec<&str> = ids.iter().filter_map(|id| s.users.get(id)).filter(|u| u.channel == ours).map(|u| u.name.as_str()).collect();
    names.sort_unstable();
    names
}

/// Draw with everything there is to know, then do what the user wants. Returns true when a private chat was opened.
fn draw(ui: &mut Ui, s: &mut Session, settings: &mut Settings, add: impl FnOnce(&mut Ui, &See, &mut String, &mut Acts)) -> bool {
    let rights = s.client.rights();
    let mut speaking: HashSet<UserId> = s.client.speaking().into_iter().filter(|id| *id != s.me).collect();
    if s.client.transmitting() && !signs::silent(s) {
        speaking.insert(s.me);
    }
    let mut acts = Acts::default();
    let mut away_text = std::mem::take(&mut s.away_text);
    add(ui, &See { s, rights: &rights, role: s.my_role(), speaking, query: Query::new(&s.view.find), ours: s.my_channel() }, &mut away_text, &mut acts);
    s.away_text = away_text;
    act(ui.ctx(), s, settings, acts)
}

/// How loud we hear somebody. `done`: it is to be kept.
pub fn set_volume(s: &mut Session, settings: &mut Settings, name: &str, volume: f32, done: bool) {
    s.set_volume(name, volume);
    if done {
        settings.volumes.insert(s.address.clone(), s.volumes.clone());
        settings.volumes.retain(|_, v| !v.is_empty());
        settings.save();
    }
}

fn act(ctx: &egui::Context, s: &mut Session, settings: &mut Settings, acts: Acts) -> bool {
    acts.manage.into_iter().for_each(|m| s.client.manage(m));
    if let Some(what) = acts.ask {
        manage::start(s, what);
    }
    if let Some(c) = acts.fold {
        s.view.fold(c);
        ctx.request_repaint();
    }
    if acts.clear {
        s.view.find.clear();
        ctx.request_repaint();
    }
    if let Some(hide) = acts.hide_empty {
        settings.hide_empty = hide;
        settings.save();
        ctx.request_repaint();
    }
    if let Some(c) = acts.join {
        if c == s.my_channel() {
            // Back from a private chat to that of the channel.
            s.talk = None;
        } else {
            s.join(c);
        }
        ctx.request_repaint();
    }
    if let Some(info) = acts.watch {
        s.video.watch(ctx, &s.client, info);
    }
    if let Some((name, v, done)) = acts.volume {
        set_volume(s, settings, &name, v, done);
    }
    match acts.away {
        Some(true) => s.go_away(),
        Some(false) => s.come_back(),
        None => {}
    }
    match acts.person {
        Some((id, name, Person::Write)) => {
            let i = s.talk_with(id, &name);
            s.open_talk(i);
            return true;
        }
        Some((user, _, Person::Poke)) => s.ask(Question::Poke { user }),
        Some((user, name, Person::Block(on))) => {
            let uid = s.users.get(&user).and_then(|u| u.uid.clone());
            s.block(uid.as_deref(), &name, on);
            ctx.request_repaint();
        }
        Some((user, about, Person::Report)) => manage::start(s, Question::Report { about, user: Some(user), line: None, said: String::new() }),
        Some((.., Person::Picture(p))) => s.view(p),
        _ => {}
    }
    false
}

// ───────────────────────── the list ─────────────────────────

/// All channels. On a `phone` without ours, which is above. Returns true when a private chat was opened.
pub fn list(ui: &mut Ui, s: &mut Session, settings: &mut Settings, phone: bool) -> bool {
    s.view.follow(s.my_channel(), &s.channels);
    let scroll = std::mem::take(&mut s.view.show_ours);
    let hide_empty = settings.hide_empty;
    draw(ui, s, settings, |ui, see, _, acts| {
        egui::ScrollArea::vertical().id_salt("channels").auto_shrink([false, false]).show(ui, |ui| all_rows(ui, see, hide_empty, scroll, phone, acts));
    })
}

fn all_rows(ui: &mut Ui, see: &See, hide_empty: bool, scroll: bool, phone: bool, acts: &mut Acts) {
    let s = see.s;
    let searching = !see.query.is_empty();
    let mut members: HashMap<ChannelId, Vec<&UserInfo>> = HashMap::new();
    for u in s.users.values() {
        members.entry(u.channel).or_default().push(u);
    }
    let found = |c: &ChannelNode| see.finds(&c.name) || members.get(&c.id).is_some_and(|m| m.iter().any(|u| see.finds(&u.name)));
    let about = |c: &ChannelNode| (members.get(&c.id).map_or(0, Vec::len), searching.then(|| found(c)));
    let rows = rows(&s.channels, see.ours, &s.view.folded, hide_empty, about);
    let empty = s.channels.iter().filter(|c| c.id != see.ours && !members.contains_key(&c.id) && channel_look(c) == ChannelLook::Normal).count();

    ui.spacing_mut().item_spacing = Vec2::ZERO;
    let clip = ui.clip_rect();
    let w = ui.available_width();
    let mut any = false;
    for row in rows {
        let ch = &s.channels[row.at];
        // Rows have known heights: off-screen ones only take up space.
        let place = |ui: &mut Ui, h: f32| {
            let r = ui.allocate_space(egui::vec2(w, h)).1;
            (r, r.bottom() >= clip.top() && r.top() <= clip.bottom())
        };
        match channel_look(ch) {
            ChannelLook::Divider if searching || hide_empty => continue,
            ChannelLook::Divider => {
                let (r, seen) = place(ui, DIVIDER);
                if seen {
                    theme::hline(ui, r.x_range().shrink(PAD), r.center().y);
                }
                continue;
            }
            ChannelLook::Heading(..) if searching => continue,
            ChannelLook::Heading(align, text) => {
                let (r, seen) = place(ui, HEADING);
                if seen {
                    let r = r.shrink2(egui::vec2(PAD, 0.0));
                    let g = theme::line(ui, text, theme::semibold(13.5), base().muted, r.width());
                    let anchor = match align {
                        Align::Left => Align2::LEFT_CENTER,
                        Align::Center => Align2::CENTER_CENTER,
                        Align::Right => Align2::RIGHT_CENTER,
                    };
                    ui.painter().galley(anchor.align_size_within_rect(g.size(), r).min, g, base().muted);
                }
                continue;
            }
            ChannelLook::Normal => any = true,
        }
        let ours = ch.id == see.ours;
        // Those inside of it are only to be reached by it.
        if ours && phone && !row.parent {
            continue;
        }
        let mut who = members.remove(&ch.id).unwrap_or_default();
        let (r, seen) = place(ui, if phone { 52.0 } else if who.is_empty() && row.hidden == 0 { 46.0 } else { 60.0 });
        if ours && scroll {
            ui.scroll_to_rect(r.expand2(egui::vec2(0.0, 8.0)), None);
        }
        if !seen {
            continue;
        }
        who.sort_by_cached_key(|u| (!see.finds(&u.name), ours && u.id != s.me, u.name.to_lowercase(), u.id));
        if ours {
            ui.scope(|ui| {
                CORAL.wear(ui);
                channel(ui, see, ch, &row, &who, r, phone, acts);
            });
        } else {
            channel(ui, see, ch, &row, &who, r, phone, acts);
        }
    }
    if searching && !any {
        ui.add_space(12.0);
        let text = trf("No channel or person matches “{}”", &[s.view.find.trim()]);
        ui.horizontal_top(|ui| {
            ui.add_space(PAD);
            ui.add(egui::Label::new(RichText::new(crate::bidi::apart(&text)).size(14.5).color(base().subtle)).wrap());
        });
        ui.add_space(6.0);
        acts.clear = quiet(ui, icon::X, tr("Clear search")).clicked();
    } else if !searching {
        ui.add_space(6.0);
        if hide_empty && quiet(ui, icon::EYE, tr("Show empty channels")).clicked() {
            acts.hide_empty = Some(false);
        } else if !hide_empty && empty > 0 && quiet(ui, icon::EYE_SLASH, tr("Hide empty channels")).clicked() {
            acts.hide_empty = Some(true);
        }
        if see.rights.add_channels && quiet(ui, icon::PLUS, tr("Add a channel")).clicked() {
            acts.ask = Some(Question::Channel(manage::ChannelForm::new(None)));
        }
    }
    ui.add_space(12.0);
}

/// Something to do below the list.
fn quiet(ui: &mut Ui, symbol: &str, text: &str) -> Response {
    let (r, resp) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 42.0), Sense::click());
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, text));
    if resp.hovered() {
        ui.painter().rect_filled(r, CornerRadius::same(20), base().panel);
    }
    let color = if resp.hovered() { base().text } else { base().muted };
    theme::paint_icon(ui, Pos2::new(r.left() + PAD + 9.0, r.center().y), symbol, 17.0, color);
    theme::paint_line(ui, Pos2::new(r.left() + PAD + 28.0, r.center().y), text, theme::regular(14.5), color, r.width() - PAD * 2.0 - 28.0);
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// Under what was looked for.
fn mark(ui: &Ui, left: f32, right: f32, y: f32) {
    let c = theme::skin(ui).text;
    ui.painter().line_segment([Pos2::new(left, y), Pos2::new(right, y)], egui::Stroke::new(1.5, c));
}

/// One of the channels. A click anywhere on it goes there.
#[allow(clippy::too_many_arguments)]
fn channel(ui: &mut Ui, see: &See, ch: &ChannelNode, row: &Row, who: &[&UserInfo], r: Rect, phone: bool, acts: &mut Acts) {
    let c = theme::skin(ui);
    let s = see.s;
    let ours = ch.id == see.ours;
    let resp = ui.interact(r, ui.scope_id().with(("channel", ch.id)), if ch.open || ours { Sense::click() } else { Sense::hover() });
    // On TeamSpeak a lock is a password. On our own servers it is about who may enter, and we may.
    let password = ch.locked && s.client.kind == ServerKind::TeamSpeak && !s.knows_password(ch.id);
    let count = people(who.len());
    let said = if ours {
        format!("{} · {}", ch.name, trf("You are here, {}", &[&count]))
    } else if !ch.open {
        format!("{} · {count} · {}", ch.name, tr("No access"))
    } else {
        format!("{} · {count}", if password { trf("Unlock {}", &[&ch.name]) } else { trf("Join {}", &[&ch.name]) })
    };
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, ch.open || ours, ours, &said));

    let y = r.center().y;
    let mut right = r.right() - if phone { 6.0 } else { 8.0 };
    let place = |right: &mut f32, wide: f32| {
        let at = Rect::from_center_size(Pos2::new(*right - wide * 0.5, y), egui::vec2(wide, 40.0));
        *right -= wide;
        at
    };
    let fold = row.parent.then(|| place(&mut right, 32.0));
    // Ours has that at its large name.
    let more = (!ours && (!who.is_empty() || manage::has_channel_menu(s, ch, see.rights))).then(|| {
        let at = place(&mut right, 32.0);
        let more = ui.interact(at, ui.scope_id().with(("channel menu", ch.id)), Sense::click());
        more.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, trf("Who is in {}, and more", &[&ch.name])));
        let popup = egui::Popup::default_response_id(&more);
        if resp.secondary_clicked() {
            forget_chosen(ui);
            egui::Popup::open_id(ui.ctx(), popup);
        }
        (at, more)
    });
    let over = resp.hovered() || more.as_ref().is_some_and(|(_, m)| m.hovered());
    if ours {
        ui.painter().rect_filled(r, CornerRadius::same(20), c.bg);
    } else if over && ch.open {
        ui.painter().rect_filled(r, CornerRadius::same(20), if resp.is_pointer_button_down_on() { c.pressed } else { c.panel });
    }
    if let Some(at) = fold {
        chevron(ui, ch, row, at, acts);
    }
    if let Some((at, m)) = &more {
        channel_popup(ui, see, ch, who, m, acts);
        if m.hovered() {
            ui.painter().circle_filled(at.center(), 16.0, c.hover);
        }
        // Where there is no pointer to go there, it is always there.
        if phone || over || resp.has_focus() || m.has_focus() || egui::Popup::is_id_open(ui.ctx(), egui::Popup::default_response_id(m)) {
            theme::paint_icon(ui, at.center(), icon::DOTS_THREE_VERTICAL, 19.0, if m.hovered() { c.text } else { c.muted });
        } else if !ch.locked {
            // Nothing is there, so the names may have it.
            right += 32.0;
        }
    }
    if ch.locked {
        theme::paint_icon(ui, place(&mut right, 32.0).center(), icon::LOCK_SIMPLE, 17.0, c.muted);
    }

    let left = r.left() + PAD + f32::from(ch.depth) * INDENT;
    let ink = if ch.open || ours { c.text } else { c.muted };
    let mut names = Vec::new();
    if row.hidden > 0 {
        names.push((trf("{} more inside", &[&row.hidden.to_string()]), c.muted));
    }
    let split = who.iter().take_while(|u| see.finds(&u.name)).count();
    let join = |who: &[&UserInfo]| who.iter().map(|u| crate::bidi::apart(&u.name).into_owned()).collect::<Vec<_>>().join(", ");
    for (part, color) in [(&who[split..], c.muted), (&who[..split], c.text)] {
        if !part.is_empty() {
            names.push((join(part), color));
        }
    }
    let font = theme::semibold(if phone { 17.0 } else { 15.5 });
    let line = if phone || names.is_empty() { y } else { y - 10.0 };
    let room = (right - left - 4.0) * if phone && !names.is_empty() { 0.62 } else { 1.0 };
    let end = theme::paint_line(ui, Pos2::new(left, line), &ch.name, font, ink, room);
    if see.finds(&ch.name) {
        mark(ui, left, end, line + 11.0);
    }
    if phone {
        // From the right end.
        let mut x = right - 4.0;
        for (text, color) in &names {
            let g = theme::line(ui, text, theme::regular(15.0), *color, x - end - 16.0);
            if x - end < 40.0 {
                break;
            }
            x -= g.size().x;
            ui.painter().galley(Pos2::new(x, y - g.size().y * 0.5), g, *color);
            x -= 8.0;
        }
    } else {
        s.faces.behind(ui, ch.icon, end + 6.0, right, line);
        let mut x = left;
        for (text, color) in names.iter().rev() {
            if right - x > 24.0 {
                x = 8.0 + theme::paint_line(ui, Pos2::new(x, y + 11.0), text, theme::regular(13.5), *color, right - x - 4.0);
            }
        }
    }
    if ch.open || ours {
        if resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
            acts.join = Some(ch.id);
        }
    } else {
        resp.on_hover_text(tr("No access"));
    }
}

/// The button to show or hide the channels inside of one.
fn chevron(ui: &Ui, ch: &ChannelNode, row: &Row, r: Rect, acts: &mut Acts) {
    let c = theme::skin(ui);
    let resp = ui.interact(r, ui.scope_id().with(("fold", ch.id)), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
    let name = if row.folded { trf("Show the channels inside {}", &[&ch.name]) } else { trf("Hide the channels inside {}", &[&ch.name]) };
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, !row.folded, &name));
    if resp.hovered() {
        ui.painter().circle_filled(r.center(), 16.0, c.hover);
    }
    theme::paint_icon(ui, r.center(), if row.folded { icon::CARET_RIGHT } else { icon::CARET_DOWN }, 16.0, if resp.hovered() { c.text } else { c.muted });
    if resp.on_hover_text(name).clicked() {
        acts.fold = Some(ch.id);
    }
}

// ───────────────────────── our channel ─────────────────────────

/// How the faces in our channel stand: how many in a row, how much each has, and how high all are.
pub struct Crowd {
    columns: usize,
    step: Vec2,
    side: f32,
    pub height: f32,
}

impl Crowd {
    pub fn of(n: usize, width: f32, side: f32, phone: bool) -> Self {
        let usual = side + 28.0;
        let fit = ((width + 20.0) / usual).floor().max(1.0) as usize;
        let (columns, step) = match n {
            _ if phone => (4, width / 4.0),
            // Closer together, if that leaves nobody out of the only row.
            n if n > fit && n as f32 * (side + 12.0) <= width => (n, width / n as f32),
            _ => (fit, usual),
        };
        let step = egui::vec2(step, side + 26.0 + 14.0);
        Self { columns, step, side, height: n.max(1).div_ceil(columns) as f32 * step.y - 14.0 }
    }

    /// How high to show them with `most` room: all, or whole rows and the top of the next, which tells that there
    /// are more.
    pub fn within(&self, most: f32) -> f32 {
        let peek = self.side * 0.5;
        if self.height <= most.max(self.step.y) {
            return self.height;
        }
        let rows = ((most - peek) / self.step.y).floor();
        rows.max(1.0) * self.step.y + if rows < 1.0 { peek * 0.6 } else { peek }
    }
}

/// How many are in our channel.
pub fn here(s: &Session) -> usize {
    let ours = s.my_channel();
    s.users.values().filter(|u| u.channel == ours).count()
}

/// Everybody in our channel. Returns true when a private chat was opened.
pub fn faces(ui: &mut Ui, s: &mut Session, settings: &mut Settings, rect: Rect, crowd: &Crowd) -> bool {
    draw(ui, s, settings, |ui, see, away_text, acts| {
        let mut who: Vec<&UserInfo> = see.s.users.values().filter(|u| u.channel == see.ours).collect();
        who.sort_by_cached_key(|u| (u.id != see.s.me, u.name.to_lowercase(), u.id));
        // With some room for what is around a face.
        const EDGE: f32 = 6.0;
        ui.scope_builder(egui::UiBuilder::new().max_rect(rect.expand(EDGE)), |ui| {
            egui::ScrollArea::vertical().id_salt("faces").auto_shrink([false, false]).show(ui, |ui| {
                let (all, _) = ui.allocate_exact_size(egui::vec2(rect.width() + EDGE * 2.0, crowd.height + EDGE * 2.0), Sense::hover());
                let clip = ui.clip_rect();
                for (i, u) in who.into_iter().enumerate() {
                    let min = all.min + Vec2::splat(EDGE) + egui::vec2((i % crowd.columns) as f32, (i / crowd.columns) as f32) * crowd.step;
                    let cell = Rect::from_min_size(min, egui::vec2(crowd.step.x, crowd.step.y - 14.0));
                    if cell.intersects(clip) {
                        face(ui, see, u, cell, crowd.side, away_text, acts);
                    }
                }
            });
        });
    })
}

/// Somebody in our channel. A click tells more, and what can be done.
fn face(ui: &mut Ui, see: &See, u: &UserInfo, cell: Rect, side: f32, away_text: &mut String, acts: &mut Acts) {
    let s = see.s;
    let c = theme::skin(ui);
    let me = u.id == s.me;
    let loud = s.volume(&u.name);
    let muted = see.muted(u);
    // The first ones start where the name of the channel does.
    let at = Rect::from_min_size(cell.min, Vec2::splat(side));
    let said = see.said(u);
    let menu = !me || s.client.supports_away() || s.client.supports_looks() || u.uid.is_some();
    let resp = ui.interact(cell.with_max_x(at.right()), ui.scope_id().with(("user", u.id)), if menu { Sense::click() } else { Sense::hover() });
    resp.widget_info(|| egui::WidgetInfo::labeled(if menu { egui::Role::Button } else { egui::Role::Label }, true, &said));
    if menu {
        let popup = egui::Popup::menu(&resp).close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside).width(230.0);
        popup.frame(theme::menu_frame()).show(|ui| if me { my_menu(ui, see, u, away_text, acts) } else { their_menu(ui, see, u, loud, acts) });
        if resp.hovered() {
            ui.painter().circle_stroke(at.center(), side * 0.5 + 3.0, egui::Stroke::new(2.0, c.text));
        }
    }
    see.face(ui, at, u);
    // What the face can't say.
    let pictured = s.faces.dressed(ui.ctx(), u.uid.as_deref(), &u.name);
    let spot = side * 0.5 * 0.74;
    if let Some(symbol) = signs::badge(u, muted, loud, pictured) {
        let at = at.center() + Vec2::splat(spot);
        let radius = (side * 0.16).max(11.0);
        ui.painter().circle(at, radius, INK, egui::Stroke::new(2.5, c.bg));
        theme::paint_icon(ui, at, symbol, radius * 1.2, Color32::WHITE);
    }
    for (i, info) in s.video.of(u.id).enumerate() {
        let at = at.center() + egui::vec2(spot, -spot + i as f32 * 28.0);
        ui.painter().circle(at, 14.0, Color32::WHITE, egui::Stroke::new(2.5, c.bg));
        if video_ui::sign(ui, at + egui::vec2(9.0, 0.0), info, me).1 {
            acts.watch = Some(info.clone());
        }
    }
    let y = cell.bottom() - 9.0;
    let role = manage::mark(u);
    let room = cell.width() - 8.0 - if role.is_some() { 18.0 } else { 0.0 };
    let g = theme::line(ui, &u.name, theme::semibold(if side < 70.0 { 13.5 } else { 15.0 }), c.text, room);
    // Below the middle of the face, unless that is too far to the left.
    let wide = g.size().x + if role.is_some() { 18.0 } else { 0.0 };
    let mut x = (at.center().x - wide * 0.5).max(cell.left() - 2.0);
    if let Some(symbol) = role {
        theme::paint_icon(ui, Pos2::new(x + 7.0, y), symbol, 14.0, c.text);
        x += 18.0;
    }
    let end = x + g.size().x;
    ui.painter().galley(Pos2::new(x, y - g.size().y * 0.5), g, c.text);
    s.faces.badges(ui, u, end + 4.0, cell.right() - 2.0, y);
    if menu {
        resp.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(said);
    }
}

/// The button to change our channel, for those who may. Returns whether it is there.
pub fn our_menu(ui: &mut Ui, s: &mut Session, settings: &mut Settings, r: Rect) -> bool {
    let mut there = false;
    draw(ui, s, settings, |ui, see, _, acts| {
        let Some(ch) = see.s.channels.iter().find(|c| c.id == see.ours).filter(|c| manage::has_channel_menu(see.s, c, see.rights)) else { return };
        there = true;
        let b = theme::Block { icon: Some(icon::DOTS_THREE_VERTICAL), text: "", name: tr("Change this channel"), fill: CORAL.bg, ink: CORAL.text, size: 15.0 };
        let b = b.show(ui, r, ui.scope_id().with("our menu"));
        let menu = egui::Popup::menu(&b).width(230.0).frame(theme::menu_frame());
        if let Some(what) = menu.show(|ui| manage::channel_menu(ui, see.s, ch, see.rights)).and_then(|r| r.inner) {
            acts.ask = Some(what);
        }
    });
    there
}

// ───────────────────────── menus ─────────────────────────

/// Whose menu is open in the one of a channel.
fn chosen() -> egui::Id {
    egui::Id::unique("chosen in a channel")
}

fn forget_chosen(ui: &Ui) {
    ui.data_mut(|d| d.remove::<UserId>(chosen()));
}

/// Who is in another channel, with the menu of each, and how to change it.
fn channel_popup(ui: &mut Ui, see: &See, ch: &ChannelNode, who: &[&UserInfo], button: &Response, acts: &mut Acts) {
    if button.clicked() {
        forget_chosen(ui);
    }
    let popup = egui::Popup::menu(button).close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside).width(230.0).frame(theme::menu_frame());
    popup.show(|ui| {
        let person = ui.data(|d| d.get_temp::<UserId>(chosen()));
        if let Some(u) = person.and_then(|id| who.iter().find(|u| u.id == id)) {
            if ui.add(egui::Button::new(theme::with_icon(icon::ARROW_LEFT, &ch.name, 13.5, base().subtle)).frame(false)).clicked() {
                forget_chosen(ui);
            }
            return their_menu(ui, see, u, see.s.volume(&u.name), acts);
        }
        ui.set_width(MENU);
        ui.spacing_mut().item_spacing.y = 2.0;
        let change = manage::has_channel_menu(see.s, ch, see.rights);
        if !change {
            let title = theme::line(ui, &ch.name, theme::semibold(14.0), base().text, MENU);
            ui.label(title);
        }
        if !who.is_empty() {
            egui::ScrollArea::vertical().max_height(260.0).show(ui, |ui| {
                for u in who {
                    let (r, resp) = ui.allocate_exact_size(egui::vec2(MENU, 38.0), Sense::click());
                    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, see.said(u)));
                    if resp.hovered() || resp.has_focus() {
                        ui.painter().rect_filled(r, CornerRadius::same(theme::ROUND), base().card);
                    }
                    let y = r.center().y;
                    see.face(ui, Rect::from_center_size(Pos2::new(r.left() + 19.0, y), Vec2::splat(26.0)), u);
                    let x = r.left() + 40.0;
                    let mut right = signs::paint(ui, Pos2::new(r.right() - 10.0, y), r.right() - 10.0 - x, u, see.muted(u), see.s.volume(&u.name));
                    if let Some(symbol) = manage::mark(u) {
                        theme::paint_icon(ui, Pos2::new(right - 7.0, y), symbol, 14.0, base().muted);
                        right -= 20.0;
                    }
                    theme::paint_line(ui, Pos2::new(x, y), &u.name, theme::regular(14.5), base().text, right - x);
                    if resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                        ui.data_mut(|d| d.insert_temp(chosen(), u.id));
                        ui.ctx().request_repaint();
                    }
                }
            });
        }
        if change {
            if !who.is_empty() {
                ui.add_space(6.0);
            }
            if let Some(what) = manage::channel_menu(ui, see.s, ch, see.rights) {
                acts.ask = Some(what);
            }
        }
    });
}

fn their_menu(ui: &mut Ui, see: &See, u: &UserInfo, loud: f32, acts: &mut Acts) {
    let s = see.s;
    // DJs tell it where to go in the panel, and nobody else does.
    let bot = s.player.bot() == Some(u.id);
    let can = Can { write: s.client.supports_private() && !bot, block: !bot, report: s.client.supports_reports() && !bot, blocked: s.blocks(u.id) };
    let person = person_menu(ui, u, loud, &can, &s.faces);
    let mut powers = if bot { manage::Powers::default() } else { manage::Powers::over(s.client.kind, see.rights, see.role, u, s.player.there()) };
    powers.picture &= s.faces.has(u.uid.as_deref());
    if manage::person(ui, u, &powers, see.rights, &mut acts.manage, &mut acts.ask) {
        ui.close();
    }
    match person {
        Some(Person::Volume(v, done)) => acts.volume = Some((u.name.clone(), v, done)),
        Some(p) => {
            acts.person = Some((u.id, u.name.clone(), p));
            ui.close();
        }
        None => {}
    }
}

fn my_menu(ui: &mut Ui, see: &See, u: &UserInfo, away_text: &mut String, acts: &mut Acts) {
    ui.set_width(202.0);
    if u.uid.is_some() {
        if let Some(picture) = see.s.faces.card(ui, u, 202.0) {
            acts.person = Some((u.id, u.name.clone(), Person::Picture(picture)));
            ui.close();
        }
    }
    if see.s.client.supports_looks() {
        my_picture(ui, see, u, acts);
    }
    if see.s.client.supports_away() {
        acts.away = away_menu(ui, u.away.is_some(), away_text);
    }
}

/// Ours on a DuskHope server, which only accounts have.
fn my_picture(ui: &mut Ui, see: &See, u: &UserInfo, acts: &mut Acts) {
    ui.spacing_mut().item_spacing.y = 6.0;
    if u.role == Role::Guest {
        ui.add(egui::Label::new(RichText::new(tr("Make an account to have a picture.")).size(12.5).color(base().muted)).wrap());
        return;
    }
    let button = |ui: &mut Ui, symbol, text| ui.add_sized([202.0, 32.0], egui::Button::new(theme::with_icon(symbol, text, 13.5, base().text))).clicked();
    let what = Look::Person(u.name.clone());
    if button(ui, icon::IMAGE, tr("Choose a picture")) {
        files::picture(ui.ctx(), what);
        ui.close();
    } else if see.s.faces.has(u.uid.as_deref()) && button(ui, icon::TRASH, tr("Remove the picture")) {
        acts.manage.push(Manage::DropLook(what));
        ui.close();
    }
}

/// What everybody may do with somebody.
struct Can {
    write: bool,
    block: bool,
    report: bool,
    /// We block them now.
    blocked: bool,
}

fn person_menu(ui: &mut Ui, u: &UserInfo, volume: f32, can: &Can, faces: &Faces) -> Option<Person> {
    let mut out = None;
    ui.set_width(202.0);
    ui.spacing_mut().item_spacing.y = 6.0;
    out = faces.card(ui, u, 202.0).map(Person::Picture).or(out);
    if let Some(why) = &u.away {
        ui.horizontal_top(|ui| {
            ui.label(RichText::new(icon::MOON).font(theme::icons(15.0)).color(base().amber));
            let why = if why.is_empty() { tr("Away").to_string() } else { trf("Away: {}", &[why]) };
            ui.add(egui::Label::new(RichText::new(why).size(12.5).color(base().subtle)).wrap());
        });
    }
    signs::details(ui, u);
    if can.blocked {
        ui.add(egui::Label::new(RichText::new(tr("You blocked them: you don't hear them, and don't see what they write.")).size(12.5).color(base().muted)).wrap());
    }
    let volume_row = |ui: &mut Ui| {
        ui.label(RichText::new(icon::SPEAKER_HIGH).font(theme::icons(15.0)).color(base().muted));
        let mut percent = volume * 100.0;
        ui.spacing_mut().slider_width = 126.0;
        let r = theme::slider(ui, &mut percent, 0.0..=200.0, 5.0).on_hover_text(tr("How loud you hear them. Double-click for normal."));
        if r.double_clicked() {
            out = Some(Person::Volume(1.0, true));
        } else if r.changed() || r.drag_stopped() {
            out = Some(Person::Volume(percent / 100.0, !r.dragged()));
        }
        ui.label(RichText::new(format!("{percent:.0}%")).size(12.5).color(base().subtle));
    };
    if !can.blocked {
        ui.horizontal(volume_row);
    }
    let mut button = |symbol, text, person| {
        let text = theme::with_icon(symbol, text, 13.5, base().text);
        if ui.add_sized([202.0, 32.0], egui::Button::new(text)).clicked() {
            out = Some(person);
        }
    };
    if can.write && !can.blocked {
        button(icon::CHAT_CIRCLE, tr("Private message"), Person::Write);
        button(icon::HAND_POINTING, tr("Poke"), Person::Poke);
    }
    if can.block {
        button(icon::HAND_PALM, if can.blocked { tr("Unblock") } else { tr("Block") }, Person::Block(!can.blocked));
    }
    if can.report {
        button(icon::FLAG, tr("Report"), Person::Report);
    }
    out
}

/// Returns whether to go away (or come back), once that is decided.
fn away_menu(ui: &mut Ui, away: bool, text: &mut String) -> Option<bool> {
    ui.spacing_mut().item_spacing.y = 8.0;
    let mut decided = false;
    if !away {
        let r = Frame::new().fill(base().bg).corner_radius(CornerRadius::same(theme::ROUND)).inner_margin(Margin::symmetric(10, 8)).show(ui, |ui| {
            theme::text_box(ui, Some(egui::Id::unique("away text")), text, false, |edit| {
                edit.hint_text(RichText::new(tr("Why (optional)")).color(base().muted)).desired_width(f32::INFINITY).margin(egui::Vec2::ZERO).align(Align2::LEFT_CENTER).frame(Frame::NONE)
            })
        });
        theme::field_edge(ui, r.response.rect, r.inner.has_focus(), false);
        if let Some((end, _)) = text.char_indices().nth(duskhope_client_core::MAX_AWAY_LEN) {
            text.truncate(end);
        }
        decided = r.inner.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
    }
    let (symbol, label) = if away { (icon::HAND_WAVING, tr("I'm back")) } else { (icon::MOON, tr("Set as away")) };
    decided |= ui.add_sized([202.0, 34.0], egui::Button::new(theme::with_icon(symbol, label, 13.5, base().text))).clicked();
    if !away {
        ui.label(RichText::new(tr("Also mutes your microphone.")).size(12.0).color(base().muted));
    }
    if decided {
        ui.close();
    }
    decided.then_some(!away)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn channels(list: &[(ChannelId, u8)]) -> Vec<ChannelNode> {
        list.iter().map(|&(id, depth)| ChannelNode { id, name: format!("c{id}"), depth, open: true, ..Default::default() }).collect()
    }

    /// Lobby, a plan with two squads (one of them with a room inside), and an empty one.
    fn some() -> Vec<ChannelNode> {
        channels(&[(1, 0), (2, 0), (3, 1), (4, 2), (5, 1), (6, 0)])
    }

    fn ids(all: &[ChannelNode], rows: &[Row]) -> Vec<ChannelId> {
        rows.iter().map(|r| all[r.at].id).collect()
    }

    #[test]
    fn a_crowd_shows_that_there_are_more() {
        let of = |n| Crowd::of(n, 420.0, 56.0, false);
        assert_eq!((of(3).columns, of(5).columns), (5, 5));
        assert_eq!(of(6).columns, 6, "closer together, so that the sixth is not left out");
        assert_eq!(of(7).columns, 5);
        let many = of(30);
        assert_eq!(of(5).within(0.0), of(5).height, "one row is always whole");
        for most in [0.0, 100.0, 200.0, 260.0] {
            let h = many.within(most);
            assert!(h > many.step.y && h < many.height, "{most}: {h}");
            assert!(h <= most || most < many.step.y + many.side * 0.5, "{most}: {h}");
        }
        assert_eq!(many.within(10_000.0), many.height);
    }

    #[test]
    fn folds_what_is_inside() {
        let all = some();
        let people = |c: &ChannelNode| (if c.id == 4 { 3 } else { 1 }, None);
        let open = rows(&all, 1, &HashSet::new(), false, people);
        assert_eq!(ids(&all, &open), [1, 2, 3, 4, 5, 6]);
        assert_eq!(open.iter().map(|r| r.parent).collect::<Vec<_>>(), [false, true, true, false, false, false]);
        assert!(open.iter().all(|r| r.hidden == 0));

        let folded = rows(&all, 1, &[2, 3].into(), false, people);
        assert_eq!(ids(&all, &folded), [1, 2, 6], "also those deeper inside");
        assert_eq!((folded[1].folded, folded[1].hidden), (true, 5));
        assert_eq!(ids(&all, &rows(&all, 4, &[2].into(), false, people)), [1, 2, 4, 6], "never ours");
    }

    #[test]
    fn hides_empty_ones() {
        let all = some();
        let only = |id| move |c: &ChannelNode| (usize::from(c.id == id), None);
        assert_eq!(ids(&all, &rows(&all, 1, &HashSet::new(), true, only(4))), [1, 2, 3, 4], "what somebody is in stays around them");
        assert_eq!(ids(&all, &rows(&all, 5, &HashSet::new(), true, only(9))), [2, 5]);
    }

    #[test]
    fn finds_also_in_what_is_folded() {
        let all = some();
        let found = |c: &ChannelNode| (0, Some(c.id == 4));
        let shown = rows(&all, 1, &[2].into(), true, found);
        assert_eq!(ids(&all, &shown), [2, 3, 4]);
        assert!(shown.iter().all(|r| !r.parent && !r.folded));
        assert!(rows(&all, 1, &HashSet::new(), false, |_| (1, Some(false))).is_empty());
    }

    #[test]
    fn shows_our_channel_after_a_move() {
        let all = some();
        let mut v = View::default();
        v.follow(77, &all);
        v.follow(1, &all);
        assert!(!v.show_ours, "coming to the server is no move");
        v.folded = [2, 3, 6].into();
        v.follow(4, &all);
        assert!(std::mem::take(&mut v.show_ours) && v.folded == [6].into(), "it is not hidden in another one");
        v.follow(4, &all);
        assert!(!v.show_ours, "once");
    }

    /// Our own servers count from 0.
    #[test]
    fn the_first_channel_is_one_like_the_others() {
        let all = channels(&[(0, 0), (1, 0)]);
        let mut v = View::default();
        v.follow(0, &all);
        assert!(!v.show_ours);
        v.follow(1, &all);
        assert!(std::mem::take(&mut v.show_ours));
        v.follow(0, &all);
        assert!(v.show_ours);
    }
}
