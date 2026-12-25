//! The microphones and speakers to choose from. Looking for them can take a while.

use std::sync::{Arc, Mutex};

use duskhope_client_core::{devices, AudioSettings, DeviceName, Side};
use eframe::egui::{self, RichText, Ui};
use egui_phosphor::regular as icon;

use crate::i18n::tr;
use crate::theme::{self, ACCENT, MUTED, SUBTLE, TEXT};

#[derive(Default)]
pub struct Devices {
    found: Arc<Mutex<[Vec<DeviceName>; 2]>>,
    /// The list that is open.
    open: Option<Side>,
}

impl Devices {
    pub fn look(&mut self, ctx: &egui::Context) {
        self.open = None;
        let (found, ctx) = (self.found.clone(), ctx.clone());
        std::thread::spawn(move || {
            let now = [devices(Side::Input), devices(Side::Output)];
            *found.lock().unwrap() = now;
            ctx.request_repaint();
        });
    }

    pub fn ui(&mut self, ui: &mut Ui, settings: &mut AudioSettings) {
        let found = self.found.lock().unwrap().clone();
        let [inputs, outputs] = &found;
        self.choice(ui, Side::Input, icon::MICROPHONE, inputs, &mut settings.microphone);
        self.choice(ui, Side::Output, icon::HEADPHONES, outputs, &mut settings.speakers);
    }

    fn choice(&mut self, ui: &mut Ui, side: Side, symbol: &str, found: &[DeviceName], chosen: &mut Option<String>) {
        const SYSTEM: &str = "System default";
        let name = match chosen {
            None => tr(SYSTEM),
            Some(id) => found.iter().find(|d| d.id == *id).map_or(tr("Not connected"), |d| &d.name),
        };
        let open = self.open == Some(side);
        // A menu can't open another one, so the list unfolds in place.
        let row = |ui: &mut Ui, symbol: &str, text: &str, color| {
            let size = egui::vec2(ui.available_width(), 28.0);
            let (r, resp) = ui.allocate_exact_size(size, egui::Sense::click());
            if resp.hovered() {
                ui.painter().rect_filled(r, 7, theme::CARD_HOVER);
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
            let all = [(None, tr(SYSTEM))].into_iter().chain(found.iter().map(|d| (Some(&d.id), d.name.as_str())));
            for (id, name) in all {
                let on = chosen.as_ref() == id;
                if row(ui, if on { icon::CHECK } else { "" }, name, if on { ACCENT } else { SUBTLE }).1.clicked() {
                    *chosen = id.cloned();
                    self.open = None;
                }
            }
            if found.is_empty() {
                ui.label(RichText::new(tr("Looking for devices…")).size(12.0).color(MUTED));
            }
        });
    }
}
