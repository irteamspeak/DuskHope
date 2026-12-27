//! What others share is shown above the chat, or in the whole window. And sharing something ourselves.
//! Neither ever starts by itself.

use std::time::{Duration, Instant};

use duskhope_client_core::{cameras, Client, Event, Frame as Picture, Share, ShareInfo, ShareStatus, Source, SourceKind, UserId, VideoKind, Watch, WatchStatus};
use eframe::egui::{self, Align2, Color32, ColorImage, CornerRadius, Frame, Margin, Pos2, Rect, RichText, Sense, TextureHandle, TextureOptions, Ui};
use egui_phosphor::regular as icon;

use crate::{
    i18n::{problem, tr, trf},
    session::Session,
    theme::{self, ACCENT, BG, CARD, DANGER, MUTED, SUBTLE, TEXT},
    wake_app,
};

/// How long the last picture stays: who shares may only have lost the connection for a moment.
const STAYS: Duration = Duration::from_secs(5);
/// How long the buttons over a picture in the whole window stay after the pointer moved.
const BUTTONS: Duration = Duration::from_secs(3);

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

struct Picker {
    kind: VideoKind,
    sources: crossbeam_channel::Receiver<Result<Vec<Source>, String>>,
    found: Option<Result<Vec<Source>, String>>,
    /// The computer's sound too.
    sound: bool,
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

fn says(s: &Session, info: &ShareInfo) -> String {
    if info.user == s.me {
        return tr("What the others see").into();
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

/// Above the chat: what is watched, and what could be.
pub fn above_chat(ui: &mut Ui, s: &mut Session) {
    let watched = s.video.watching.as_ref().map(|w| w.info.id);
    let others: Vec<ShareInfo> = s.video.shares.iter().filter(|i| i.user != s.me && Some(i.id) != watched).cloned().collect();
    let note = s.video.problem.clone();
    if !others.is_empty() || note.is_some() {
        let frame = Frame::new().fill(BG).inner_margin(Margin { left: 16, right: 16, top: 8, bottom: 0 });
        egui::Panel::top("shares").resizable(false).show_separator_line(false).frame(frame).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 6.0;
            if let Some(why) = note {
                let r = theme::notice(ui, icon::WARNING, &problem(&why), DANGER).interact(Sense::click());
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
    let height = (ui.available_width() * size.y / size.x).min(ui.available_height() * 0.62).max(90.0);
    egui::Panel::top("video").exact_size(height).resizable(false).show_separator_line(false).frame(Frame::new().fill(Color32::BLACK)).show(ui, |ui| {
        let all = ui.max_rect();
        screen(ui, s, all);
    });
}

/// A line with a button to watch. True when that was clicked.
fn offer(ui: &mut Ui, s: &Session, info: &ShareInfo) -> bool {
    let (r, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 42.0), Sense::hover());
    ui.painter().rect_filled(r, CornerRadius::same(9), CARD);
    let y = r.center().y;
    ui.painter().text(Pos2::new(r.left() + 12.0, y), Align2::LEFT_CENTER, symbol(info.kind), theme::icons(18.0), ACCENT);
    theme::paint_line(ui, Pos2::new(r.left() + 40.0, y), &says(s, info), theme::regular(13.5), TEXT, r.width() - 140.0);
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
        // Not mirrored: only its place is.
        let tint = if waits { Color32::from_gray(90) } else { Color32::WHITE };
        egui::Image::new(p).tint(tint).paint_at(ui, r);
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
        ui.painter().rect_filled(place, CornerRadius::same(8), dark);
        ui.painter().galley(place.center() - g.size() * 0.5, g, Color32::WHITE);
        let buttons = Rect::from_min_max(Pos2::new(bar.right() - width, bar.top() + 6.0), Pos2::new(bar.right() - 8.0, bar.top() + 38.0));
        ui.painter().rect_filled(buttons, CornerRadius::same(8), dark);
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
    let r = Rect::from_center_size(right - egui::vec2(9.0, 0.0), egui::vec2(28.0, 26.0));
    let mut clicked = false;
    let mut color = ACCENT;
    if !me {
        let resp = ui.interact(r, ui.scope_id().with(("share", info.id)), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
        resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, tr("Watch")));
        if resp.hovered() {
            color = theme::ACCENT_HOVER;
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
    let (mut stop, mut look) = (None, None);
    let watched = s.video.watching.as_ref().filter(|w| w.info.user == s.me && w.ended.is_none()).map(|w| w.info.kind);
    ui.spacing_mut().item_spacing.y = 6.0;
    for m in &s.video.mine {
        let kind = m.share.kind;
        Frame::new().fill(DANGER.gamma_multiply(0.16)).corner_radius(CornerRadius::same(9)).inner_margin(Margin::symmetric(10, 8)).show(ui, |ui| {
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
                ui.label(RichText::new(symbol(kind)).font(theme::icons(18.0)).color(DANGER));
                ui.add_space(8.0);
                let width = ui.available_width();
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 2.0;
                    let title = if kind == VideoKind::Camera { tr("Your camera is on") } else { tr("You are sharing") };
                    let lines = [theme::line(ui, title, theme::semibold(13.0), TEXT, width), theme::line(ui, &m.what, theme::regular(12.0), SUBTLE, width)];
                    lines.into_iter().for_each(|l| _ = ui.label(l));
                    ui.label(RichText::new(status).size(12.0).color(MUTED));
                });
            });
            if let Some(why) = m.share.silent() {
                ui.add(egui::Label::new(RichText::new(problem(&why)).size(12.0).color(theme::AMBER)).wrap());
            }
            if kind == VideoKind::Camera && ours == 0 {
                if let Some(info) = s.video.of(s.me).find(|i| i.kind == kind) {
                    let text = theme::with_icon(icon::EYE, tr("See what the others see"), 13.0, TEXT);
                    if ui.add_sized([ui.available_width(), 30.0], egui::Button::new(text)).clicked() {
                        look = Some(info.clone());
                    }
                }
            }
            let text = if kind == VideoKind::Camera { tr("Turn the camera off") } else { tr("Stop sharing") };
            let text = theme::with_icon(icon::STOP, text, 13.0, TEXT);
            if ui.add_sized([ui.available_width(), 30.0], egui::Button::new(text).fill(DANGER.gamma_multiply(0.55))).clicked() {
                stop = Some(kind);
            }
        });
    }
    if let Some(kind) = stop {
        s.video.mine.retain(|m| m.share.kind != kind);
    }
    if let Some(info) = look {
        s.talk = None; // it is above the channel's chat
        s.video.watch(ui.ctx(), &s.client, info);
    }
}

/// For the screen and for the camera: each opens the choice of what to share, or stops sharing.
pub fn buttons(ui: &mut Ui, s: &mut Session) {
    let kinds = [VideoKind::Screen, VideoKind::Camera];
    for kind in &kinds[..if duskhope_client_core::CAMERAS { 2 } else { 1 }] {
        button(ui, s, *kind);
    }
}

fn button(ui: &mut Ui, s: &mut Session, kind: VideoKind) {
    let on = s.video.mine.iter().any(|m| m.share.kind == kind);
    if !s.client.supports_video() && !on {
        return;
    }
    let (symbol, start, stop) = match kind {
        VideoKind::Screen => (icon::MONITOR_ARROW_UP, tr("Share your screen"), tr("Stop sharing")),
        VideoKind::Camera => (icon::VIDEO_CAMERA, tr("Turn your camera on"), tr("Turn the camera off")),
    };
    let (tip, color) = if on { (stop, DANGER) } else { (start, SUBTLE) };
    if !theme::icon_button(ui, symbol, tip, color).clicked() {
        return;
    }
    if on {
        s.video.mine.retain(|m| m.share.kind != kind);
        return;
    }
    if cfg!(target_os = "android") {
        // The system asks the user, and nothing else is to be chosen.
        let ctx = ui.ctx().clone();
        return share(&ctx, s, Source { kind: SourceKind::Asks, name: String::new(), id: 0 }, false);
    }
    let (tx, sources) = crossbeam_channel::bounded(1);
    let ctx = ui.ctx().clone();
    // Some systems take a while.
    std::thread::spawn(move || {
        let _ = tx.send(if kind == VideoKind::Camera { Ok(cameras()) } else { duskhope_client_core::sources() });
        wake_app(&ctx);
    });
    s.video.picker = Some(Picker { kind, sources, found: None, sound: false });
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
    if let Ok(found) = p.sources.try_recv() {
        p.found = Some(found);
    }
    let mut picked = None;
    let mut close = false;
    let modal = egui::Modal::new(egui::Id::unique("share")).frame(theme::menu_frame()).show(ctx, |ui| {
        ui.set_width(340.0);
        ui.spacing_mut().item_spacing.y = 4.0;
        let camera = p.kind == VideoKind::Camera;
        let title = if camera { tr("Turn your camera on?") } else { tr("What do you want to share?") };
        let title = theme::line(ui, title, theme::semibold(15.0), TEXT, 340.0);
        ui.label(title);
        let who = if s.client.shares_directly() {
            tr("Everyone in this channel who uses DuskHope can watch. They connect straight to you, so they can find out your IP address.")
        } else {
            tr("Everyone in this channel can watch.")
        };
        ui.label(RichText::new(who).size(12.5).color(MUTED));
        ui.add_space(4.0);
        match &p.found {
            None => {
                ui.label(tr("Loading…"));
            }
            Some(Err(why)) => {
                theme::notice(ui, icon::WARNING, &problem(why), DANGER);
            }
            Some(Ok(all)) if all.is_empty() && camera => {
                ui.label(RichText::new(tr("No camera was found.")).size(12.5).color(MUTED));
            }
            Some(Ok(all)) if all.iter().any(|s| s.kind == SourceKind::Asks) => {
                ui.label(RichText::new(tr("Your desktop asks you for the screen or window.")).size(12.5).color(MUTED));
                if theme::primary_button(ui, tr("Choose…"), egui::vec2(340.0, 34.0), true).clicked() {
                    picked = all.first().cloned();
                }
            }
            Some(Ok(all)) => {
                egui::ScrollArea::vertical().max_height((ctx.content_rect().height() - 220.0).clamp(120.0, 420.0)).show(ui, |ui| {
                    for (kind, title) in [(SourceKind::Screen, tr("Screens")), (SourceKind::Window, tr("Windows")), (SourceKind::Camera, tr("Cameras"))] {
                        let some: Vec<&Source> = all.iter().filter(|s| s.kind == kind).collect();
                        if some.is_empty() {
                            continue;
                        }
                        theme::section(ui, title);
                        for source in some {
                            if row(ui, source) {
                                picked = Some(source.clone());
                            }
                        }
                    }
                });
            }
        }
        ui.add_space(6.0);
        if !camera && s.client.supports_shared_sound() {
            ui.visuals_mut().widgets.inactive.bg_fill = BG;
            theme::checkbox(ui, &mut p.sound, tr("Share what the computer plays too"));
            ui.add_space(6.0);
        }
        close = ui.add_sized([340.0, 34.0], egui::Button::new(tr("Cancel"))).clicked();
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

fn row(ui: &mut Ui, source: &Source) -> bool {
    let (r, resp) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 36.0), Sense::click());
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &source.name));
    if resp.hovered() || resp.has_focus() {
        ui.painter().rect_filled(r, CornerRadius::same(8), theme::CARD_HOVER);
    }
    let symbol = match source.kind {
        SourceKind::Screen => icon::MONITOR,
        SourceKind::Camera => icon::VIDEO_CAMERA,
        _ => icon::APP_WINDOW,
    };
    ui.painter().text(Pos2::new(r.left() + 10.0, r.center().y), Align2::LEFT_CENTER, symbol, theme::icons(17.0), SUBTLE);
    theme::paint_line(ui, Pos2::new(r.left() + 36.0, r.center().y), &source.name, theme::regular(13.5), TEXT, r.width() - 46.0);
    resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked()
}

#[cfg(test)]
impl Video {
    /// The question which camera to turn on. For pictures.
    pub fn pretend_picker(&mut self) {
        let camera = |name: &str| Source { kind: SourceKind::Camera, name: name.into(), id: 0 };
        self.picker = Some(Picker { kind: VideoKind::Camera, sources: crossbeam_channel::never(), found: Some(Ok(vec![camera("MacBook Air Camera"), camera("Logitech C920")])), sound: false });
    }

    pub fn pretend_no_picker(&mut self) {
        self.picker = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_picture_is_never_larger_than_the_graphics_allow() {
        let p = Picture { width: 5, height: 4, rgba: (0..80).collect() };
        assert_eq!(image(&p, 8).resolution(), [5, 4]);
        let small = image(&p, 4);
        assert_eq!(small.resolution(), [2, 2]);
        assert_eq!(small.pixels()[3], Color32::from_rgb(48, 49, 50));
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
