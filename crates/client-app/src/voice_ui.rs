//! The buttons for our own voice, whatever is wrong with it, and what we share.

use duskhope_client_core::{MicMode, Side, VideoKind};
use eframe::egui::{self, Color32, CornerRadius, Frame, Margin, Pos2, Rect, Sense, Ui};
use egui_phosphor::regular as icon;

use crate::{
    access,
    i18n::{problem, tr},
    session::Session,
    session_ui::Panels,
    settings::CHOOSE_DEVICES,
    signs,
    theme::{self, base, Block, CORAL, INK},
    video_ui,
};

/// How wide each of the cards is, where there is room for more than one.
const CARD: f32 = 320.0;

/// What needs to be known or stopped, at the top of `ui`. Takes no room when there is nothing.
pub fn cards(ui: &mut Ui, s: &mut Session, margin: Margin) {
    let errors = s.client.audio_errors();
    let (silent, sharing) = (signs::silent(s), video_ui::sharing(s));
    let blocked = access::microphone_blocked(ui.ctx());
    if errors.is_empty() && !silent && !sharing && !blocked {
        return;
    }
    egui::Panel::top("cards").resizable(false).show_separator_line(false).frame(Frame::new().inner_margin(margin)).show(ui, |ui| {
        ui.spacing_mut().item_spacing = egui::Vec2::splat(8.0);
        let narrow = ui.available_width() < CARD * 2.0;
        let wide = if narrow { ui.available_width() } else { CARD };
        let mut all = |ui: &mut Ui| {
            let mut card = |add: &mut dyn FnMut(&mut Ui)| {
                ui.allocate_ui_with_layout(egui::vec2(wide, 0.0), egui::Layout::top_down(egui::Align::Min), |ui| {
                    ui.set_width(wide);
                    add(ui);
                });
            };
            if !errors.is_empty() {
                let broken = |device: &str| errors.iter().any(|e| e.starts_with(device));
                let text = match (broken("microphone"), broken("speakers")) {
                    (true, true) => tr("No microphone or speakers"),
                    (true, false) => tr("Microphone not available"),
                    _ => tr("Speakers not available"),
                };
                card(&mut |ui| _ = theme::notice(ui, icon::WARNING, text, base().danger).on_hover_text(errors.iter().map(|e| problem(e)).collect::<Vec<_>>().join("\n")));
            }
            if blocked {
                card(&mut access::warning);
            }
            if silent {
                card(&mut |ui| signs::cant_speak(ui, s));
            }
            if sharing {
                card(&mut |ui| video_ui::mine(ui, s));
            }
        };
        if narrow { ui.vertical(&mut all) } else { ui.horizontal_top(&mut all) }
    });
}

/// Whether there has to be a button to hold.
pub fn holds(s: &Session) -> bool {
    s.client.mode() == MicMode::Ptt
}

pub fn push_to_talk(ui: &Ui, s: &Session, r: Rect) {
    let c = &s.client;
    let orange = std::ptr::eq(theme::skin(ui), &CORAL);
    let resp = ui.interact(r, ui.scope_id().with("hold to talk"), Sense::click_and_drag());
    let text = if cfg!(target_os = "android") || r.width() < 260.0 { tr("Hold to talk") } else { tr("Hold to talk, or hold the ` key") };
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, text));
    if resp.is_pointer_button_down_on() {
        c.set_ptt(true);
    }
    let on = c.transmitting() && !signs::silent(s);
    let (fill, ink) = match (on, orange) {
        (true, true) => (INK, Color32::WHITE),
        (true, false) => (CORAL.bg, INK),
        (false, true) => (if resp.hovered() { CORAL.hover } else { CORAL.panel }, INK),
        (false, false) => (if resp.hovered() { base().hover } else { base().panel }, base().text),
    };
    ui.painter().rect_filled(r, CornerRadius::same(theme::PILL), fill);
    let g = theme::line(ui, text, theme::semibold(15.0), ink, r.width() - 24.0);
    ui.painter().galley(r.center() - g.size() * 0.5, g, ink);
}

#[derive(Clone, Copy, PartialEq)]
pub enum Do {
    Mute,
    Deafen,
    Share(VideoKind),
    Leave,
}

impl Do {
    /// How it looks on what `ui` has on. Something that is on is white.
    fn block(self, ui: &Ui, s: &Session, words: bool) -> Block<'static> {
        let orange = std::ptr::eq(theme::skin(ui), &CORAL);
        let on = if orange { (Color32::WHITE, INK) } else { (base().text, base().bg) };
        let off = if orange { (CORAL.panel, INK) } else { (base().panel, base().text) };
        let (icon, text, name, (fill, ink)) = match self {
            Self::Mute if s.client.muted() => (icon::MICROPHONE_SLASH, tr("Unmute"), tr("Unmute"), on),
            Self::Mute => (icon::MICROPHONE, tr("Mute"), tr("Mute"), if orange { (INK, Color32::WHITE) } else { (base().hover, base().text) }),
            Self::Deafen if s.client.deafened() => (icon::SPEAKER_SLASH, "", tr("Hear others again"), on),
            Self::Deafen => (icon::HEADPHONES, "", tr("Stop hearing others"), off),
            Self::Share(VideoKind::Screen) if video_ui::shares(s, VideoKind::Screen) => (icon::MONITOR, tr("Stop"), tr("Stop sharing"), on),
            Self::Share(VideoKind::Screen) => (icon::MONITOR_ARROW_UP, "", tr("Share your screen"), off),
            Self::Share(VideoKind::Camera) if video_ui::shares(s, VideoKind::Camera) => (icon::VIDEO_CAMERA_SLASH, "", tr("Turn the camera off"), on),
            Self::Share(VideoKind::Camera) => (icon::VIDEO_CAMERA, "", tr("Turn your camera on"), off),
            Self::Leave => (icon::SIGN_OUT, tr("Leave"), tr("Leave this server"), off),
        };
        let word = words && !text.is_empty();
        Block { icon: (!word || self != Self::Leave).then_some(icon), text: if word { text } else { "" }, name, fill, ink, size: 15.5 }
    }

    fn width(self, ui: &Ui, s: &Session, tall: f32, words: bool) -> f32 {
        let arrow = if self.devices().is_some() { arrow(tall) } else { 0.0 };
        let b = self.block(ui, s, words);
        if b.text.is_empty() {
            return tall + arrow;
        }
        // The same for both of its words, so that nothing moves.
        let other = if self == Self::Mute { [tr("Mute"), tr("Unmute")].map(|text| Block { text, ..self.block(ui, s, words) }.width(ui)).into_iter().fold(0.0, f32::max) } else { 0.0 };
        b.width(ui).max(other) + tall * 0.86 + arrow
    }

    /// What its arrow lists, and what that is called.
    fn devices(self) -> Option<(Side, &'static str)> {
        match self {
            Self::Mute if CHOOSE_DEVICES => Some((Side::Input, tr("Choose a microphone"))),
            Self::Deafen if CHOOSE_DEVICES => Some((Side::Output, tr("Choose speakers"))),
            _ => None,
        }
    }

    /// True to leave the server.
    pub fn show(self, ui: &Ui, s: &mut Session, panels: &mut Panels, r: Rect) -> bool {
        let devices = self.devices();
        // Without its word where there is no room for it.
        let words = r.width() - if devices.is_some() { arrow(r.height()) } else { 0.0 } > r.height() * 1.5;
        let id = match self {
            Self::Mute => "mute",
            Self::Deafen => "deafen",
            Self::Share(VideoKind::Screen) => "screen",
            Self::Share(VideoKind::Camera) => "camera",
            Self::Leave => "leave",
        };
        let (block, id) = (self.block(ui, s, words), ui.scope_id().with(id));
        let button = if let Some((side, name)) = devices {
            let (button, arrow) = block.split(ui, r, arrow(r.height()), name, id);
            choose(ui, s, panels, side, &arrow);
            button
        } else {
            block.show(ui, r, id)
        };
        if !button.clicked() {
            return false;
        }
        match self {
            Self::Mute => s.client.set_muted(!s.client.muted()),
            Self::Deafen => s.client.set_deafened(!s.client.deafened()),
            Self::Share(kind) => video_ui::switch(ui.ctx(), s, kind),
            Self::Leave => return true,
        }
        ui.ctx().request_repaint();
        false
    }
}

/// How wide the arrow in a button is that is so `tall`, if there is one.
pub fn arrow(tall: f32) -> f32 {
    if CHOOSE_DEVICES { (tall * 0.64).round() } else { 0.0 }
}

fn choose(ui: &Ui, s: &Session, panels: &mut Panels, side: Side, button: &egui::Response) {
    if button.clicked() {
        // Something may have been plugged in since.
        panels.devices.look(ui.ctx(), &panels.settings.audio);
    }
    let before = panels.settings.clone();
    egui::Popup::menu(button).close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside).align(egui::RectAlign::BOTTOM_END).width(300.0).frame(theme::menu_frame()).show(|ui| {
        base().wear(ui);
        ui.set_width(300.0);
        panels.devices.menu(ui, side, &mut panels.settings.audio);
    });
    if panels.settings != before {
        panels.settings.apply(&s.client, &before);
        panels.settings.save();
        ui.ctx().request_repaint();
    }
}

/// All of the buttons in a row.
pub struct Tools {
    all: Vec<(Do, f32)>,
    tall: f32,
}

impl Tools {
    const GAP: f32 = 8.0;

    /// With so many of their words that it is not wider than `room`. That on the microphone goes last.
    pub fn new(ui: &Ui, s: &Session, tall: f32, room: f32) -> Self {
        let mut all = vec![Do::Mute, Do::Deafen];
        all.extend(video_ui::kinds(s).into_iter().map(Do::Share));
        all.push(Do::Leave);
        let with = |words: &dyn Fn(Do) -> bool| Self { all: all.iter().map(|d| (*d, d.width(ui, s, tall, words(*d)))).collect(), tall };
        let some: [&dyn Fn(Do) -> bool; 2] = [&|_| true, &|d| d == Do::Mute];
        some.into_iter().map(with).find(|t| t.width() <= room).unwrap_or_else(|| with(&|_| false))
    }

    pub fn width(&self) -> f32 {
        self.all.iter().map(|(_, w)| w + Self::GAP).sum::<f32>() - Self::GAP
    }

    /// True to leave the server.
    pub fn show(&self, ui: &Ui, s: &mut Session, panels: &mut Panels, mut at: Pos2) -> bool {
        let mut leave = false;
        for (what, w) in &self.all {
            leave |= what.show(ui, s, panels, Rect::from_min_size(at, egui::vec2(*w, self.tall)));
            at.x += w + Self::GAP;
        }
        leave
    }
}
