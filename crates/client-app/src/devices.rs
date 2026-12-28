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
        let (found, ctx) = (self.found.clone(), ctx.clone());
        let speakers = settings.speakers.clone();
        std::thread::spawn(move || {
            let now = Found { inputs: devices(Side::Input), outputs: devices(Side::Output), ours: automatic(speakers.as_deref()) };
            *found.lock().unwrap() = now;
            ctx.request_repaint();
        });
    }

    pub fn ui(&mut self, ui: &mut Ui, settings: &mut AudioSettings) {
        let found = self.found.lock().unwrap().clone();
        let system = || (Some(SYSTEM.to_string()), tr("System default").to_string());
        let usual = || (None, tr("System default").to_string());
        let microphones = if AUTOMATIC {
            let ours = found.ours.as_ref().and_then(|id| found.inputs.iter().find(|d| d.id == *id));
            let name = ours.map_or_else(|| tr("Automatic").to_string(), |d| trf("Automatic: {}", &[&d.name]));
            vec![(None, name), system()]
        } else {
            vec![usual()]
        };
        self.choice(ui, Side::Input, icon::MICROPHONE, &microphones, &found.inputs, &mut settings.microphone);
        let before = settings.speakers.clone();
        self.choice(ui, Side::Output, icon::HEADPHONES, &[usual()], &found.outputs, &mut settings.speakers);
        if settings.speakers != before {
            self.look(ui.ctx(), settings); // another microphone may go with them
        }
        if AUTOMATIC && settings.microphone.is_none() {
            ui.label(RichText::new(tr("Automatic does not use the microphone of your headphones if there is another one: they would sound like a telephone.")).size(12.0).color(MUTED));
        }
    }

    fn choice(&mut self, ui: &mut Ui, side: Side, symbol: &str, first: &[(Option<String>, String)], found: &[DeviceName], chosen: &mut Option<String>) {
        let devices = found.iter().map(|d| (Some(d.id.clone()), d.name.clone()));
        let all: Vec<_> = first.iter().cloned().chain(devices).collect();
        let name = all.iter().find(|(id, _)| id == chosen).map_or(tr("Not connected"), |(_, name)| name);
        let open = self.open == Some(side);
        // A menu can't open another one, so the list unfolds in place.
        let row = |ui: &mut Ui, symbol: &str, text: &str, color| {
            let size = egui::vec2(ui.available_width(), 28.0);
            let (r, resp) = ui.allocate_exact_size(size, egui::Sense::click());
            if resp.hovered() {
                ui.painter().rect_filled(r, theme::ROUND, theme::CARD_HOVER);
            }
            let y = r.center().y;
            ui.painter().text(egui::pos2(r.left() + 4.0, y), egui::Align2::LEFT_CENTER, symbol, theme::icons(15.0), color);
            theme::paint_line(ui, egui::pos2(r.left() + 26.0, y), text, theme::regular(13.0), color, r.width() - 44.0);
            (r, resp.on_hover_text(text))
        };
        let (r, resp) = row(ui, symbol, name, TEXT);
        let caret = if open { icon::CARET_UP } else { icon::CARET_DOWN };
        ui.painter().text(egui::pos2(r.right() - 4.0, r.center().y), egui::Align2::RIGHT_CENTER, caret, theme::icons(13.0), MUTED);
        if resp.clicked() {
            self.open = (!open).then_some(side);
        }
        if !open {
            return;
        }
        ui.indent(symbol, |ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            for (id, name) in &all {
                let on = chosen == id;
                if row(ui, if on { icon::CHECK } else { "" }, name, if on { ACCENT } else { SUBTLE }).1.clicked() {
                    *chosen = id.clone();
                    self.open = None;
                }
            }
            if found.is_empty() {
                ui.label(RichText::new(tr("Looking for devices…")).size(12.0).color(MUTED));
            }
        });
    }
}
