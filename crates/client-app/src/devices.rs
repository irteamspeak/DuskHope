//! The microphones and speakers to choose from. Looking for them can take a while.

use std::sync::{Arc, Mutex};

use duskhope_client_core::{automatic, devices, AudioSettings, DeviceName, Side, AUTOMATIC, SYSTEM};
use eframe::egui::{self, RichText, Ui};
use egui_phosphor::regular as icon;

use crate::i18n::{tr, trf};
use crate::theme::{self, ACCENT, MUTED, SUBTLE, TEXT};

#[derive(Default, Clone)]
struct Found {
    inputs: Vec<DeviceName>,
    outputs: Vec<DeviceName>,
    /// The microphone that we would take, if it is not the system's.
    ours: Option<String>,
}

#[derive(Default)]
pub struct Devices {
    found: Arc<Mutex<Found>>,
    /// The list that is open.
    open: Option<Side>,
}

impl Devices {
    pub fn look(&mut self, ctx: &egui::Context, settings: &AudioSettings) {
        self.open = None;
        if cfg!(test) {
            return; // pictures don't show what this computer has
        }
        let (found, ctx) = (self.found.clone(), ctx.clone());
        let speakers = settings.speakers.clone();
        std::thread::spawn(move || {
            let now = Found { inputs: devices(Side::Input), outputs: devices(Side::Output), ours: automatic(speakers.as_deref()) };
            *found.lock().unwrap() = now;
            ctx.request_repaint();
        });
    }

    /// The choices for one side, with those that are not a device first.
    fn all(found: &Found, side: Side) -> Vec<(Option<String>, String)> {
        let system = tr("System default").to_string();
        let (first, found) = match side {
            Side::Input if AUTOMATIC => {
                let ours = found.ours.as_ref().and_then(|id| found.inputs.iter().find(|d| d.id == *id));
                let name = ours.map_or_else(|| tr("Automatic").to_string(), |d| trf("Automatic: {}", &[&d.name]));
                (vec![(None, name), (Some(SYSTEM.to_string()), system)], &found.inputs)
            }
            Side::Input => (vec![(None, system)], &found.inputs),
            Side::Output => (vec![(None, system)], &found.outputs),
        };
        first.into_iter().chain(found.iter().map(|d| (Some(d.id.clone()), d.name.clone()))).collect()
    }

    /// For the settings: what is chosen, and the rest after a click on it.
    pub fn ui(&mut self, ui: &mut Ui, settings: &mut AudioSettings) {
        let found = self.found.lock().unwrap().clone();
        self.choice(ui, Side::Input, icon::MICROPHONE, &found, &mut settings.microphone);
        let before = settings.speakers.clone();
        self.choice(ui, Side::Output, icon::HEADPHONES, &found, &mut settings.speakers);
        if settings.speakers != before {
            self.look(ui.ctx(), settings); // another microphone may go with them
        }
        if AUTOMATIC && settings.microphone.is_none() {
            ui.label(RichText::new(tr("Automatic does not use the microphone of your headphones if there is another one: they would sound like a telephone.")).size(12.0).color(MUTED));
        }
    }

    /// For the arrows in the buttons of our voice: all of one side.
    pub fn menu(&mut self, ui: &mut Ui, side: Side, settings: &mut AudioSettings) {
        let found = self.found.lock().unwrap().clone();
        let before = settings.speakers.clone();
        let (title, chosen) = match side {
            Side::Input => (tr("Microphone"), &mut settings.microphone),
            Side::Output => (tr("Speakers"), &mut settings.speakers),
        };
        theme::section(ui, title);
        // It fits beside the button, however many there are.
        let most = (ui.ctx().content_rect().height() * 0.5).clamp(120.0, 360.0);
        egui::ScrollArea::vertical().max_height(most).show(ui, |ui| Self::list(ui, &found, side, chosen));
        if settings.speakers != before {
            self.look(ui.ctx(), settings);
        }
    }

    /// Whether one was picked.
    fn list(ui: &mut Ui, found: &Found, side: Side, chosen: &mut Option<String>) -> bool {
        ui.spacing_mut().item_spacing.y = 2.0;
        let (mut all, mut picked) = (Self::all(found, side), false);
        let looking = all.iter().all(|(id, _)| id.as_deref().is_none_or(|id| id == SYSTEM));
        // It was unplugged, and is used again once it is back.
        if !looking && !all.iter().any(|(id, _)| id == chosen) {
            all.push((chosen.clone(), tr("Not connected").to_string()));
        }
        for (id, name) in all {
            let on = *chosen == id;
            let resp = row(ui, if on { icon::CHECK } else { "" }, &name, if on { ACCENT } else { SUBTLE }).1;
            resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::RadioButton, true, on, &name));
            if resp.clicked() {
                *chosen = id;
                picked = true;
            }
        }
        if looking {
            ui.label(RichText::new(tr("Looking for devices…")).size(12.0).color(MUTED));
        }
        picked
    }

    fn choice(&mut self, ui: &mut Ui, side: Side, symbol: &str, found: &Found, chosen: &mut Option<String>) {
        let all = Self::all(found, side);
        let name = all.iter().find(|(id, _)| id == chosen).map_or(tr("Not connected"), |(_, name)| name);
        let open = self.open == Some(side);
        // A menu can't open another one, so the list unfolds in place.
        let (r, resp) = row(ui, symbol, name, TEXT);
        let caret = if open { icon::CARET_UP } else { icon::CARET_DOWN };
        ui.painter().text(egui::pos2(r.right() - 4.0, r.center().y), egui::Align2::RIGHT_CENTER, caret, theme::icons(13.0), MUTED);
        if resp.clicked() {
            self.open = (!open).then_some(side);
        }
        if open && ui.indent(symbol, |ui| Self::list(ui, found, side, chosen)).inner {
            self.open = None;
        }
    }
}

fn row(ui: &mut Ui, symbol: &str, text: &str, color: egui::Color32) -> (egui::Rect, egui::Response) {
    let (r, resp) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 28.0), egui::Sense::click());
    if resp.hovered() || resp.has_focus() {
        ui.painter().rect_filled(r, theme::ROUND, theme::CARD_HOVER);
    }
    let y = r.center().y;
    ui.painter().text(egui::pos2(r.left() + 4.0, y), egui::Align2::LEFT_CENTER, symbol, theme::icons(15.0), color);
    theme::paint_line(ui, egui::pos2(r.left() + 26.0, y), text, theme::regular(13.0), color, r.width() - 44.0);
    (r, resp.on_hover_text(text))
}

#[cfg(test)]
impl Devices {
    /// As if these were plugged in. For pictures.
    pub fn pretend(&mut self) {
        let device = |id: &str, name: &str| DeviceName { id: id.into(), name: name.into() };
        let inputs = vec![device("a", "MacBook Pro Microphone"), device("b", "Blue Yeti"), device("c", "AirPods Pro")];
        let outputs = vec![device("d", "MacBook Pro Speakers"), device("c", "AirPods Pro"), device("e", "A monitor with a name that is much too long to fit here")];
        *self.found.lock().unwrap() = Found { inputs, outputs, ours: Some("a".into()) };
    }
}
