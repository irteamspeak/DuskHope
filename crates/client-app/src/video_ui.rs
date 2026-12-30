//! What others share is shown above the channels, or in the whole window. And sharing something ourselves.
//! Neither ever starts by itself.

use std::time::{Duration, Instant};

use duskhope_client_core::{cameras, previews, Client, Event, Frame as Picture, Share, ShareInfo, ShareStatus, Source, SourceKind, UserId, VideoKind, Watch, WatchStatus};
use eframe::egui::{self, Align2, Color32, ColorImage, CornerRadius, Frame, Margin, Pos2, Rect, RichText, Sense, TextureHandle, TextureOptions, Ui};
use egui_phosphor::regular as icon;

use crate::{
    i18n::{problem, tr, trf},
    session::Session,
    theme::{self, base},
    wake_app,
};

/// How long the last picture stays: who shares may only have lost the connection for a moment.
const STAYS: Duration = Duration::from_secs(5);
/// How long the buttons over a picture in the whole window stay after the pointer moved.
const BUTTONS: Duration = Duration::from_secs(3);
/// Between two rounds of previews.
const AGAIN: Duration = Duration::from_secs(2);

#[derive(Default)]
pub struct Video {
    /// What is shared in our channel, by us too.
    shares: Vec<ShareInfo>,
    watching: Option<Watching>,
    /// Why something ended, until that is dismissed.
    problem: Option<String>,
    /// The screen and the camera can be shared at the same time.
    mine: Vec<Mine>,
    picker: Option<Picker>,
}

struct Watching {
    info: ShareInfo,
    watch: Watch,
    picture: Option<TextureHandle>,
    /// In the whole window.
    full: bool,
    /// Without its sound.
    quiet: bool,
    ended: Option<Instant>,
}

struct Mine {
    share: Share,
    what: String,
}

/// What the picker is told while it is open.
enum Found {
    Sources(Result<Vec<Source>, String>),
    /// How one of them looks now, or that there is nothing to see.
    Looks(usize, Option<Picture>),
}

struct Picker {
    kind: VideoKind,
    news: crossbeam_channel::Receiver<Found>,
    found: Option<Result<Vec<Source>, String>>,
    /// For each of them, once we know.
    looks: Vec<Option<Look>>,
    chosen: Option<usize>,
    /// The computer's sound too.
    sound: bool,
}

enum Look {
    Nothing,
    Like(TextureHandle),
}

impl Picker {
    fn new(kind: VideoKind, news: crossbeam_channel::Receiver<Found>) -> Self {
        Self { kind, news, found: None, looks: Vec::new(), chosen: None, sound: false }
    }

    fn told(&mut self, ctx: &egui::Context, news: Found) {
        match news {
            Found::Sources(found) => {
                self.looks = found.iter().flatten().map(|_| None).collect();
                self.found = Some(found);
            }
            Found::Looks(i, picture) => {
                let Some(look) = self.looks.get_mut(i) else { return };
                let mut texture = if let Some(Look::Like(t)) = look.take() { Some(t) } else { None };
                if let Some(p) = picture {
                    show_in(ctx, &mut texture, &p);
                }
                // What is minimized now goes on to be shown as it was.
                *look = Some(texture.map_or(Look::Nothing, Look::Like));
            }
        }
    }
}

/// Looks for what can be shared, and at it, until nobody listens any more.
fn look_around(kind: VideoKind, tell: &dyn Fn(Found) -> bool) {
    if kind == VideoKind::Camera {
        // They would have to be turned on for a preview.
        tell(Found::Sources(Ok(cameras())));
        return;
    }
    let found = duskhope_client_core::sources();
    let sources = found.clone().unwrap_or_default();
    let mut on = tell(Found::Sources(found)) && sources.iter().any(|s| s.kind != SourceKind::Asks);
    while on {
        previews(&sources, |i, picture| {
            on = tell(Found::Looks(i, picture));
            on
        });
        std::thread::sleep(AGAIN);
    }
}

impl Video {
    pub fn started(&mut self, info: ShareInfo) {
        self.shares.retain(|s| s.id != info.id);
        self.shares.push(info);
    }

    pub fn ended(&mut self, id: u32) {
        self.shares.retain(|s| s.id != id);
        if let Some(w) = self.watching.as_mut().filter(|w| w.info.id == id) {
            w.ended.get_or_insert_with(Instant::now);
        }
    }

    /// We are in another channel.
    pub fn moved(&mut self) {
        self.shares.clear();
        self.watching = None;
    }

    /// The connection is new, and the server tells again what is shared.
    pub fn reconnected(&mut self) {
        self.shares.clear();
    }

    /// What somebody shares.
    pub fn of(&self, user: UserId) -> impl Iterator<Item = &ShareInfo> {
        self.shares.iter().filter(move |s| s.user == user)
    }

    pub fn watch(&mut self, ctx: &egui::Context, client: &Client, info: ShareInfo) {
        if self.watching.as_ref().is_some_and(|w| w.info.id == info.id && w.ended.is_none()) {
            return;
        }
        // The same again goes on where it was.
        let before = self.watching.take().filter(|w| w.info.user == info.user && w.info.kind == info.kind);
        let (picture, full, quiet) = before.map_or((None, false, false), |w| (w.picture, w.full, w.quiet));
        let wake = ctx.clone();
        self.problem = None;
        self.watching = client.watch(info.id, move || wake_app(&wake)).map(|watch| {
            watch.set_volume(if quiet { 0.0 } else { 1.0 });
            Watching { info, watch, picture, full, quiet, ended: None }
        });
    }

    /// Go back one step: out of the whole window, then to not watching.
    pub fn back(&mut self) -> bool {
        match &mut self.watching {
            Some(w) if w.full => w.full = false,
            Some(_) => self.watching = None,
            None => return false,
        }
        true
    }

    pub fn full(&self) -> bool {
        self.watching.as_ref().is_some_and(|w| w.full)
    }

    fn poll(&mut self, ctx: &egui::Context, client: &Client) {
        if let Some(w) = &mut self.watching {
            if let Some(p) = w.watch.take() {
                show_in(ctx, &mut w.picture, &p);
            }
            if let WatchStatus::Over(why) = w.watch.status() {
                if w.ended.is_none() && self.shares.iter().any(|s| s.id == w.info.id) {
                    // Not because it ended, so it is worth telling.
                    self.problem = Some(why);
                    self.watching = None;
                } else {
                    w.ended.get_or_insert_with(Instant::now);
                }
            }
        }
        if let Some((at, info)) = self.watching.as_ref().and_then(|w| Some((w.ended?, w.info.clone()))) {
            if let Some(again) = self.shares.iter().find(|s| s.user == info.user && s.kind == info.kind && s.id != info.id).cloned() {
                self.watch(ctx, client, again);
            } else if at.elapsed() >= STAYS {
                self.watching = None;
            } else {
                ctx.request_repaint_after(STAYS - at.elapsed());
            }
        }
        self.mine.retain(|m| {
            let ShareStatus::Over(why) = m.share.status() else { return true };
            self.problem = why.or(self.problem.take());
            false
        });
    }
}

/// Take in what the server said.
pub fn news(video: &mut Video, ev: &Event) {
    match ev {
        Event::ShareStarted(info) => video.started(info.clone()),
        Event::ShareEnded(id) => video.ended(*id),
        _ => {}
    }
}

fn image(p: &Picture, most: usize) -> ColorImage {
    // Graphics chips have a largest size; only old phones have one below that of our pictures.
    let step = p.width.max(p.height).div_ceil(most.max(1)).max(1);
    if step == 1 {
        return ColorImage::from_rgba_premultiplied([p.width, p.height], &p.rgba);
    }
    let size = [p.width / step, p.height / step];
    let rows = (0..size[1]).flat_map(|y| (0..size[0]).map(move |x| (y * step * p.width + x * step) * 4));
    ColorImage::new(size, rows.map(|i| Color32::from_rgb(p.rgba[i], p.rgba[i + 1], p.rgba[i + 2])).collect())
}

fn show_in(ctx: &egui::Context, picture: &mut Option<TextureHandle>, p: &Picture) {
    let image = image(p, ctx.input(|i| i.max_texture_side));
    match picture {
        // Cheaper than a new one every time.
        Some(t) if t.resolution() == image.resolution() => t.set_partial([0, 0], image, TextureOptions::LINEAR),
        _ => *picture = Some(ctx.load_texture("video", image, TextureOptions::LINEAR)),
    }
}

/// We see ourselves as in a mirror, as everywhere. The others don't: what we hold up has to be readable for them.
fn own_camera(me: UserId, info: &ShareInfo) -> bool {
    info.user == me && info.kind == VideoKind::Camera
}

/// Which part of the picture goes where.
fn part(mirrored: bool) -> Rect {
    let (left, right) = if mirrored { (1.0, 0.0) } else { (0.0, 1.0) };
    Rect::from_min_max(Pos2::new(left, 0.0), Pos2::new(right, 1.0))
}

fn says(s: &Session, info: &ShareInfo) -> String {
    if info.user == s.me {
        return if own_camera(s.me, info) { tr("Your camera, mirrored only for you") } else { tr("What the others see") }.into();
    }
    let name = s.name(info.user);
    match info.kind {
        VideoKind::Screen => trf("{} shares their screen", &[&name]),
        VideoKind::Camera => trf("{} has their camera on", &[&name]),
    }
}

pub fn symbol(kind: VideoKind) -> &'static str {
    match kind {
        VideoKind::Screen => icon::MONITOR,
        VideoKind::Camera => icon::VIDEO_CAMERA,
    }
}

/// Once in every frame, before anything is drawn. True when the video has the whole window.
pub fn begin(ui: &mut Ui, s: &mut Session) -> bool {
    let ctx = ui.ctx().clone();
    s.video.poll(&ctx, &s.client);
    picker(&ctx, s);
    if !s.video.full() {
        return false;
    }
    if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
        s.video.back();
        ctx.request_repaint();
    }
    egui::CentralPanel::default().frame(Frame::new().fill(Color32::BLACK)).show(ui, |ui| {
        let all = ui.max_rect();
        screen(ui, s, all);
    });
    true
}

/// Above the channels, or on a narrow screen above the chat too: what is watched, and what could be.
pub fn above(ui: &mut Ui, s: &mut Session, margin: Margin) {
    let skin = theme::skin(ui);
    let watched = s.video.watching.as_ref().map(|w| w.info.id);
    let others: Vec<ShareInfo> = s.video.shares.iter().filter(|i| i.user != s.me && Some(i.id) != watched).cloned().collect();
    let note = s.video.problem.clone();
    if !others.is_empty() || note.is_some() {
        let frame = Frame::new().inner_margin(margin);
        egui::Panel::top("shares").resizable(false).show_separator_line(false).frame(frame).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 6.0;
            if let Some(why) = note {
                let r = theme::notice(ui, icon::WARNING, &problem(&why), skin.danger).interact(Sense::click());
                if r.on_hover_text(tr("Close")).clicked() {
                    s.video.problem = None;
                }
            }
            for info in others {
                if offer(ui, s, &info) {
                    let ctx = ui.ctx().clone();
                    s.video.watch(&ctx, &s.client, info);
                }
            }
        });
    }
    let Some(w) = &s.video.watching else { return };
    let size = w.picture.as_ref().map_or(egui::vec2(16.0, 9.0), TextureHandle::resolution_vec2);
    let wide = ui.available_width() - margin.sum().x;
    let height = (wide * size.y / size.x).min(ui.available_height() * 0.62).max(90.0);
    let frame = Frame::new().fill(Color32::BLACK).corner_radius(CornerRadius::same(theme::ROUND)).outer_margin(margin);
    egui::Panel::top("video").exact_size(height + margin.sum().y).resizable(false).show_separator_line(false).frame(frame).show(ui, |ui| {
        let all = ui.max_rect();
        screen(ui, s, all);
    });
}

/// A line with a button to watch. True when that was clicked.
fn offer(ui: &mut Ui, s: &Session, info: &ShareInfo) -> bool {
    let skin = theme::skin(ui);
    let (r, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 42.0), Sense::hover());
    ui.painter().rect_filled(r, CornerRadius::same(theme::PILL), skin.panel);
    let y = r.center().y;
    ui.painter().text(Pos2::new(r.left() + 14.0, y), Align2::LEFT_CENTER, symbol(info.kind), theme::icons(18.0), skin.accent);
    theme::paint_line(ui, Pos2::new(r.left() + 42.0, y), &says(s, info), theme::regular(13.5), skin.text, r.width() - 140.0);
    let button = Rect::from_center_size(Pos2::new(r.right() - 48.0, y), egui::vec2(82.0, 30.0));
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(button).id_salt(("watch", info.id)));
    theme::primary_button(&mut child, tr("Watch"), button.size(), true).clicked()
}

/// The picture with its buttons.
fn screen(ui: &mut Ui, s: &mut Session, all: Rect) {
    let Some(w) = &s.video.watching else { return };
    let text = says(s, &w.info);
    let waits = w.ended.is_some() || w.watch.status() == WatchStatus::Waiting;
    let whole = ui.interact(all, ui.scope_id().with("video"), Sense::click());
    if let Some(p) = &w.picture {
        let size = p.resolution_vec2();
        let r = Rect::from_center_size(all.center(), size * (all.width() / size.x).min(all.height() / size.y));
        // The language does not mirror it: only its place is.
        let tint = if waits { Color32::from_gray(90) } else { Color32::WHITE };
        egui::Image::new(p).uv(part(own_camera(s.me, &w.info))).tint(tint).paint_at(ui, r);
    }
    if waits {
        let text = if w.ended.is_some() { tr("It ended") } else { tr("Connecting…") };
        ui.painter().text(all.center(), Align2::CENTER_CENTER, text, theme::semibold(15.0), Color32::WHITE);
    }
    let full = w.full;
    let (quiet, sound) = (w.quiet, w.watch.has_sound());
    let mut switch = false;
    let mut act = whole.double_clicked().then_some(false);
    let idle = Duration::from_secs_f32(ui.input(|i| i.pointer.time_since_last_movement()).clamp(0.0, 1e6));
    if !full || idle < BUTTONS {
        if full {
            ui.ctx().request_repaint_after(BUTTONS - idle);
        }
        let bar = Rect::from_min_size(all.min, egui::vec2(all.width(), 44.0));
        let dark = Color32::from_black_alpha(190);
        let width = if sound { 116.0 } else { 80.0 };
        let g = theme::line(ui, &text, theme::regular(13.0), Color32::WHITE, (all.width() - width - 50.0).max(0.0));
        let place = Rect::from_min_size(all.min + egui::vec2(8.0, 8.0), g.size() + egui::vec2(20.0, 12.0));
        ui.painter().rect_filled(place, CornerRadius::same(theme::ROUND), dark);
        ui.painter().galley(place.center() - g.size() * 0.5, g, Color32::WHITE);
        let buttons = Rect::from_min_max(Pos2::new(bar.right() - width, bar.top() + 6.0), Pos2::new(bar.right() - 8.0, bar.top() + 38.0));
        ui.painter().rect_filled(buttons, CornerRadius::same(theme::ROUND), dark);
        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(buttons.shrink2(egui::vec2(2.0, 0.0))).layout(egui::Layout::right_to_left(egui::Align::Center)));
        child.spacing_mut().item_spacing.x = 4.0;
        if theme::icon_button(&mut child, icon::X, tr("Stop watching"), Color32::WHITE).clicked() {
            act = Some(true);
        }
        let (symbol, tip) = if full { (icon::CORNERS_IN, tr("Smaller")) } else { (icon::CORNERS_OUT, tr("Whole window")) };
        if theme::icon_button(&mut child, symbol, tip, Color32::WHITE).clicked() {
            act = Some(false);
        }
        if sound {
            let (symbol, tip) = if quiet { (icon::SPEAKER_SLASH, tr("Turn its sound on")) } else { (icon::SPEAKER_HIGH, tr("Turn its sound off")) };
            switch = theme::icon_button(&mut child, symbol, tip, Color32::WHITE).clicked();
        }
    }
    if let Some(w) = s.video.watching.as_mut().filter(|_| switch) {
        w.quiet = !w.quiet;
        w.watch.set_volume(if w.quiet { 0.0 } else { 1.0 });
        ui.ctx().request_repaint();
    }
    match (act, &mut s.video.watching) {
        (Some(true), watching) => *watching = None,
        (Some(false), Some(w)) => w.full = !w.full,
        _ => return,
    }
    ui.ctx().request_repaint();
}

/// The sign that somebody shares, in the list. Returns where it ends, and whether it was clicked.
pub fn sign(ui: &Ui, right: Pos2, info: &ShareInfo, me: bool) -> (f32, bool) {
    let skin = theme::skin(ui);
    let r = Rect::from_center_size(right - egui::vec2(9.0, 0.0), egui::vec2(28.0, 26.0));
    let mut clicked = false;
    let mut color = skin.accent;
    if !me {
        let resp = ui.interact(r, ui.scope_id().with(("share", info.id)), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
        resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, tr("Watch")));
        if resp.hovered() {
            color = skin.text;
        }
        clicked = resp.on_hover_text(tr("Watch")).clicked();
    }
    ui.painter().text(right, Align2::RIGHT_CENTER, symbol(info.kind), theme::icons(17.0), color);
    (right.x - 24.0, clicked)
}

/// Whether we share something now.
pub fn sharing(s: &Session) -> bool {
    !s.video.mine.is_empty()
}

/// While we share: what, who sees it, and the button to stop.
pub fn mine(ui: &mut Ui, s: &mut Session) {
    let skin = theme::skin(ui);
    let (mut stop, mut look) = (None, None);
    let watched = s.video.watching.as_ref().filter(|w| w.info.user == s.me && w.ended.is_none()).map(|w| w.info.kind);
    ui.spacing_mut().item_spacing.y = 6.0;
    for m in &s.video.mine {
        let kind = m.share.kind;
        Frame::new().fill(skin.danger.gamma_multiply(0.16)).corner_radius(CornerRadius::same(theme::ROUND)).inner_margin(Margin::symmetric(10, 8)).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 7.0;
            let ours = u32::from(watched == Some(kind));
            let status = match m.share.status() {
                ShareStatus::Starting => tr("Connecting…").to_string(),
                ShareStatus::Lost => problem("connection lost, reconnecting…"),
                ShareStatus::On { viewers } if viewers <= ours => tr("Nobody is watching").to_string(),
                ShareStatus::On { viewers } => trf("Watching: {}", &[&(viewers - ours).to_string()]),
                ShareStatus::Over(_) => String::new(),
            };
            ui.horizontal(|ui| {
                ui.label(RichText::new(symbol(kind)).font(theme::icons(18.0)).color(skin.danger));
                ui.add_space(8.0);
                let width = ui.available_width();
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 2.0;
                    let title = if kind == VideoKind::Camera { tr("Your camera is on") } else { tr("You are sharing") };
                    let lines = [theme::line(ui, title, theme::semibold(13.0), skin.text, width), theme::line(ui, &m.what, theme::regular(12.0), skin.subtle, width)];
                    lines.into_iter().for_each(|l| _ = ui.label(l));
                    ui.label(RichText::new(status).size(12.0).color(skin.muted));
                });
            });
            if let Some(why) = m.share.silent() {
                ui.add(egui::Label::new(RichText::new(problem(&why)).size(12.0).color(skin.amber)).wrap());
            }
            if kind == VideoKind::Camera && ours == 0 {
                if let Some(info) = s.video.of(s.me).find(|i| i.kind == kind) {
                    let text = theme::with_icon(icon::EYE, tr("See yourself"), 13.0, skin.text);
                    if ui.add_sized([ui.available_width(), 30.0], egui::Button::new(text)).clicked() {
                        look = Some(info.clone());
                    }
                }
            }
            let text = if kind == VideoKind::Camera { tr("Turn the camera off") } else { tr("Stop sharing") };
            let text = theme::with_icon(icon::X, text, 13.0, theme::NIGHT.text);
            if theme::danger_button(ui, text, egui::vec2(ui.available_width(), 32.0)).clicked() {
                stop = Some(kind);
            }
        });
    }
    if let Some(kind) = stop {
        s.video.mine.retain(|m| m.share.kind != kind);
    }
    if let Some(info) = look {
        s.video.watch(ui.ctx(), &s.client, info);
    }
}

/// What can be shared here, or is.
pub fn kinds(s: &Session) -> Vec<VideoKind> {
    let kinds = [VideoKind::Screen, VideoKind::Camera];
    let some = &kinds[..if duskhope_client_core::CAMERAS { 2 } else { 1 }];
    some.iter().copied().filter(|k| s.client.supports_video() || shares(s, *k)).collect()
}

/// Whether we share this now.
pub fn shares(s: &Session, kind: VideoKind) -> bool {
    s.video.mine.iter().any(|m| m.share.kind == kind)
}

/// Open the choice of what to share, or stop sharing.
pub fn switch(ctx: &egui::Context, s: &mut Session, kind: VideoKind) {
    let on = shares(s, kind);
    if on {
        s.video.mine.retain(|m| m.share.kind != kind);
        return;
    }
    if cfg!(target_os = "android") {
        // The system asks the user, and nothing else is to be chosen.
        return share(ctx, s, Source { kind: SourceKind::Asks, name: String::new(), id: 0 }, false);
    }
    // It waits while the window is not drawn, so that nothing piles up.
    let (tx, news) = crossbeam_channel::bounded(2);
    let ctx = ctx.clone();
    std::thread::spawn(move || {
        look_around(kind, &|found| {
            let heard = tx.send(found).is_ok();
            wake_app(&ctx);
            heard
        });
    });
    s.video.picker = Some(Picker::new(kind, news));
}

fn share(ctx: &egui::Context, s: &mut Session, source: Source, sound: bool) {
    let what = match source.kind {
        SourceKind::Asks if cfg!(target_os = "android") => tr("Your screen").to_string(),
        SourceKind::Asks => tr("What you chose").to_string(),
        _ => source.name.clone(),
    };
    let wake = ctx.clone();
    s.video.problem = None;
    s.video.mine.extend(s.client.share(source, sound, move || wake_app(&wake)).map(|share| Mine { share, what }));
}

fn picker(ctx: &egui::Context, s: &mut Session) {
    let Some(p) = &mut s.video.picker else { return };
    while let Ok(news) = p.news.try_recv() {
        p.told(ctx, news);
    }
    let mut picked = None;
    let mut close = false;
    let camera = p.kind == VideoKind::Camera;
    let screen = ctx.content_rect().size();
    // Room for previews, if there are to be any.
    let width = if camera || p.found.as_ref().is_some_and(|f| f.as_ref().map_or(true, |all| all.iter().any(|s| s.kind == SourceKind::Asks))) { 340.0 } else { (screen.x - 80.0).clamp(280.0, 720.0) };
    let modal = egui::Modal::new(egui::Id::unique("share")).frame(theme::menu_frame()).show(ctx, |ui| {
        ui.set_width(width);
        ui.spacing_mut().item_spacing.y = 4.0;
        let title = if camera { tr("Turn your camera on?") } else { tr("What do you want to share?") };
        let title = theme::line(ui, title, theme::semibold(18.0), base().text, width);
        ui.label(title);
        let who = if s.client.shares_directly() {
            tr("Everyone in this channel who uses DuskHope can watch. They connect straight to you, so they can find out your IP address.")
        } else {
            tr("Everyone in this channel can watch.")
        };
        ui.label(RichText::new(who).size(12.5).color(base().muted));
        ui.add_space(4.0);
        let height = (screen.y - 260.0).clamp(120.0, 520.0);
        let mut choice = false;
        match &p.found {
            None => {
                ui.label(tr("Loading…"));
            }
            Some(Err(why)) => {
                theme::notice(ui, icon::WARNING, &problem(why), base().danger);
            }
            Some(Ok(all)) if all.is_empty() && camera => {
                ui.label(RichText::new(tr("No camera was found.")).size(12.5).color(base().muted));
            }
            Some(Ok(all)) if all.iter().any(|s| s.kind == SourceKind::Asks) => {
                ui.label(RichText::new(tr("Your desktop asks you for the screen or window.")).size(12.5).color(base().muted));
                if theme::primary_button(ui, tr("Choose…"), egui::vec2(width, 40.0), true).clicked() {
                    picked = all.first().cloned();
                }
            }
            Some(Ok(all)) if camera => {
                egui::ScrollArea::vertical().max_height(height).show(ui, |ui| {
                    theme::section(ui, tr("Cameras"));
                    for source in all {
                        if row(ui, source) {
                            picked = Some(source.clone());
                        }
                    }
                });
            }
            Some(Ok(all)) => {
                choice = true;
                egui::ScrollArea::vertical().max_height(height).show(ui, |ui| {
                    ui.set_width(width);
                    for (kind, title) in [(SourceKind::Screen, tr("Screens")), (SourceKind::Window, tr("Windows"))] {
                        let some: Vec<usize> = (0..all.len()).filter(|i| all[*i].kind == kind).collect();
                        if some.is_empty() {
                            continue;
                        }
                        theme::section(ui, title);
                        match cards(ui, all, &some, &p.looks, p.chosen) {
                            Some((i, true)) => picked = Some(all[i].clone()),
                            Some((i, false)) => p.chosen = Some(i),
                            None => {}
                        }
                        ui.add_space(6.0);
                    }
                });
            }
        }
        ui.add_space(6.0);
        if !camera && s.client.supports_shared_sound() {
            theme::checkbox(ui, &mut p.sound, tr("Share what the computer plays too"));
            ui.add_space(6.0);
        }
        if !choice {
            close = ui.add_sized([width, 40.0], egui::Button::new(tr("Cancel"))).clicked();
            return;
        }
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            let half = egui::vec2((width - 8.0) * 0.5, 40.0);
            let chosen = p.chosen.and_then(|i| p.found.as_ref()?.as_ref().ok()?.get(i));
            if theme::primary_button(ui, tr("Share"), half, chosen.is_some()).clicked() {
                picked = chosen.cloned();
            }
            close = ui.add_sized(half, egui::Button::new(tr("Cancel"))).clicked();
        });
    });
    if let Some(source) = picked {
        let sound = p.sound;
        share(ctx, s, source, sound);
        close = true;
    }
    if close || modal.should_close() {
        s.video.picker = None;
    }
}

/// Screens or windows next to each other, as they look now. Returns the one that was clicked, and whether twice.
fn cards(ui: &mut Ui, all: &[Source], some: &[usize], looks: &[Option<Look>], chosen: Option<usize>) -> Option<(usize, bool)> {
    const GAP: f32 = 10.0;
    const NAME: f32 = 30.0;
    const EDGE: f32 = 6.0;
    let skin = theme::skin(ui);
    // The bar to scroll with is to the right.
    let room = ui.available_width() - 12.0;
    let columns = ((room + GAP) / (190.0 + GAP)).floor().max(1.0) as usize;
    let wide = (room - GAP * (columns - 1) as f32) / columns as f32;
    let tall = (wide - 2.0 * EDGE) * 9.0 / 16.0;
    let mut clicked = None;
    for line in some.chunks(columns) {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = GAP;
            for &i in line {
                let (source, on) = (&all[i], chosen == Some(i));
                let (r, resp) = ui.allocate_exact_size(egui::vec2(wide, EDGE + tall + NAME), Sense::click());
                resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::RadioButton, true, on, &source.name));
                if !ui.is_rect_visible(r) {
                    continue;
                }
                let round = CornerRadius::same(theme::ROUND);
                let fill = if on || resp.hovered() { skin.hover } else { skin.card };
                ui.painter().rect_filled(r, round, fill);
                let picture = Rect::from_min_size(r.min + egui::Vec2::splat(EDGE), egui::vec2(wide - 2.0 * EDGE, tall));
                ui.painter().rect_filled(picture, CornerRadius::same(theme::ROUND - 4), skin.bg);
                let symbol = if source.kind == SourceKind::Screen { icon::MONITOR } else { icon::APP_WINDOW };
                match looks.get(i).and_then(Option::as_ref) {
                    Some(Look::Like(t)) => {
                        let size = t.resolution_vec2();
                        let size = size * (picture.width() / size.x).min(picture.height() / size.y);
                        egui::Image::new((t.id(), size)).corner_radius(CornerRadius::same(theme::ROUND - 4)).paint_at(ui, Rect::from_center_size(picture.center(), size));
                    }
                    look => {
                        let up = if look.is_some() { 10.0 } else { 0.0 };
                        ui.painter().text(picture.center() - egui::vec2(0.0, up), Align2::CENTER_CENTER, symbol, theme::icons(28.0), skin.muted);
                        if look.is_some() {
                            let g = theme::line(ui, tr("No preview"), theme::regular(12.0), skin.muted, picture.width() - 8.0);
                            ui.painter().galley(picture.center() + egui::vec2(-g.size().x * 0.5, 12.0), g, skin.muted);
                        }
                    }
                }
                let y = r.bottom() - NAME * 0.5;
                theme::paint_icon(ui, Pos2::new(r.left() + 17.0, y), symbol, 15.0, if on { skin.text } else { skin.subtle });
                theme::paint_line(ui, Pos2::new(r.left() + 30.0, y), &source.name, theme::regular(13.0), skin.text, r.width() - 38.0);
                if on {
                    ui.painter().rect_stroke(r, round, egui::Stroke::new(2.0, skin.text), egui::StrokeKind::Inside);
                    let at = picture.right_top() + egui::vec2(-13.0, 13.0);
                    ui.painter().circle_filled(at, 10.0, skin.text);
                    theme::paint_icon(ui, at, icon::CHECK, 13.0, skin.bg);
                }
                let resp = resp.on_hover_text(&source.name).on_hover_cursor(egui::CursorIcon::PointingHand);
                if resp.clicked() {
                    clicked = Some((i, false));
                }
                if resp.double_clicked() {
                    clicked = Some((i, true));
                }
            }
        });
        ui.add_space(GAP - 4.0);
    }
    clicked
}

/// A camera.
fn row(ui: &mut Ui, source: &Source) -> bool {
    let skin = theme::skin(ui);
    let (r, resp) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 36.0), Sense::click());
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &source.name));
    if resp.hovered() || resp.has_focus() {
        ui.painter().rect_filled(r, CornerRadius::same(theme::ROUND), skin.hover);
    }
    ui.painter().text(Pos2::new(r.left() + 10.0, r.center().y), Align2::LEFT_CENTER, icon::VIDEO_CAMERA, theme::icons(17.0), skin.subtle);
    theme::paint_line(ui, Pos2::new(r.left() + 36.0, r.center().y), &source.name, theme::regular(13.5), skin.text, r.width() - 46.0);
    resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked()
}

#[cfg(test)]
impl Video {
    /// The question which camera to turn on. For pictures.
    pub fn pretend_picker(&mut self) {
        let camera = |name: &str| Source { kind: SourceKind::Camera, name: name.into(), id: 0 };
        let mut p = Picker::new(VideoKind::Camera, crossbeam_channel::never());
        p.found = Some(Ok(vec![camera("MacBook Air Camera"), camera("Logitech C920")]));
        self.picker = Some(p);
    }

    /// The question which screen or window to share. For pictures.
    pub fn pretend_screens(&mut self, ctx: &egui::Context) {
        let some = [(SourceKind::Screen, "DP-4 2560×1440"), (SourceKind::Screen, "HDMI-0 1080×1920"), (SourceKind::Window, "Night Raiders - the plan for tonight.pdf"), (SourceKind::Window, "Browser"), (SourceKind::Window, "Terminal"), (SourceKind::Window, "آهنگ‌ها")];
        let mut p = Picker::new(VideoKind::Screen, crossbeam_channel::never());
        p.told(ctx, Found::Sources(Ok(some.iter().enumerate().map(|(i, (kind, name))| Source { kind: *kind, name: (*name).into(), id: i as u64 }).collect())));
        for (i, size) in [(0, Some((480, 270))), (1, Some((151, 270))), (2, Some((300, 270))), (3, Some((480, 200))), (4, None)] {
            let picture = size.map(|(width, height)| Picture { width, height, rgba: (0..width * height).flat_map(|n| [(n % width / 3) as u8, 90, (n / width / 2) as u8 + 60, 255]).collect() });
            p.told(ctx, Found::Looks(i, picture));
        }
        p.chosen = Some(0);
        self.picker = Some(p);
    }

    pub fn stop_all(&mut self) {
        self.mine.clear();
    }

    pub fn pretend_no_picker(&mut self) {
        self.picker = None;
    }
}

#[cfg(test)]
impl Session {
    /// We share a screen of this computer, if there is one. Nobody watches, so nothing of it is sent.
    pub fn pretend_share(&mut self) {
        let Some(source) = duskhope_client_core::sources().ok().and_then(|all| all.into_iter().find(|s| s.kind == SourceKind::Screen)) else { return };
        self.video.mine.extend(self.client.share(source, false, || {}).map(|share| Mine { share, what: "DP-4 2560×1440".into() }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_preview_belongs_to_what_it_shows() {
        let ctx = egui::Context::default();
        let mut p = Picker::new(VideoKind::Screen, crossbeam_channel::never());
        let picture = || Some(Picture { width: 2, height: 1, rgba: vec![9; 8] });
        p.told(&ctx, Found::Looks(0, picture()));
        assert!(p.looks.is_empty(), "of nothing that we know");
        let source = |id: u64| Source { kind: SourceKind::Window, name: id.to_string(), id };
        p.told(&ctx, Found::Sources(Ok(vec![source(1), source(2)])));
        assert!(p.looks.iter().all(Option::is_none) && p.chosen.is_none());
        p.told(&ctx, Found::Looks(1, picture()));
        p.told(&ctx, Found::Looks(0, None));
        assert!(matches!(p.looks[..], [Some(Look::Nothing), Some(Look::Like(_))]));
        p.told(&ctx, Found::Looks(1, None));
        assert!(matches!(p.looks[1], Some(Look::Like(_))), "minimized since");
        p.told(&ctx, Found::Sources(Err("no".into())));
        assert!(p.looks.is_empty());
    }

    #[test]
    fn a_picture_is_never_larger_than_the_graphics_allow() {
        let p = Picture { width: 5, height: 4, rgba: (0..80).collect() };
        assert_eq!(image(&p, 8).resolution(), [5, 4]);
        let small = image(&p, 4);
        assert_eq!(small.resolution(), [2, 2]);
        assert_eq!(small.pixels()[3], Color32::from_rgb(48, 49, 50));
    }

    #[test]
    fn only_our_own_camera_is_a_mirror() {
        let share = |user, kind| ShareInfo { id: 1, user, channel: 1, kind };
        assert!(own_camera(7, &share(7, VideoKind::Camera)));
        assert!(!own_camera(7, &share(8, VideoKind::Camera)) && !own_camera(7, &share(7, VideoKind::Screen)));
        // What is drawn, with its left and right.
        let ctx = egui::Context::default();
        let texture = ctx.load_texture("two", ColorImage::new([2, 1], vec![Color32::RED, Color32::BLUE]), TextureOptions::LINEAR);
        for mirrored in [false, true] {
            let place = Rect::from_min_size(Pos2::ZERO, egui::vec2(20.0, 10.0));
            let mut out = ctx.run_ui(Default::default(), |ui| egui::Image::new(&texture).uv(part(mirrored)).paint_at(ui, place));
            out.textures_delta.clear();
            let drawn = ctx.tessellate(out.shapes, 1.0);
            let left = drawn.iter().find_map(|p| match &p.primitive {
                egui::epaint::Primitive::Mesh(m) if m.texture_id == texture.id() => m.vertices.iter().min_by(|a, b| a.pos.x.total_cmp(&b.pos.x)).map(|v| v.uv.x),
                _ => None,
            });
            assert_eq!(left.map(|x| x > 0.5), Some(mirrored));
        }
    }

    #[test]
    fn knows_what_is_shared() {
        let share = |id, user| ShareInfo { id, user, channel: 1, kind: VideoKind::Screen };
        let mut v = Video::default();
        v.started(share(1, 7));
        v.started(share(2, 8));
        v.started(ShareInfo { kind: VideoKind::Camera, ..share(3, 8) });
        assert_eq!(v.of(8).map(|s| s.id).collect::<Vec<_>>(), [2, 3]);
        v.ended(1);
        assert!(v.of(7).next().is_none());
        v.moved();
        assert!(v.of(8).next().is_none() && !v.back());
    }
}
