//! Redeeming a TeamSpeak privilege ("admin") key. The key is a secret: it only lives in the text
//! box until it is sent, and is never logged or stored.

use duskhope_client_core::Client;
use eframe::egui::{self, Frame, RichText, Stroke, Ui};
use egui_phosphor::regular as icon;

use crate::i18n::{tr, trf};
use crate::theme::{self, CARD, CARD_HOVER, DANGER, GREEN, MUTED, SUBTLE, TEXT};

#[derive(Default)]
pub struct KeyForm {
    input: String,
    waiting: bool,
    answer: Option<Result<(), String>>,
    /// Put the cursor in the box, so that pasting works at once.
    focus: bool,
    /// Looked up when the popup opens.
    identity: Option<String>,
}

impl KeyForm {
    pub fn answer(&mut self, r: Result<(), String>) {
        self.waiting = false;
        self.answer = Some(r);
    }
}

/// The header button and its popup. `narrow` leaves only the icon.
pub fn button(ui: &mut Ui, client: &Client, form: &mut KeyForm, narrow: bool) {
    let b = if narrow {
        theme::icon_button(ui, icon::KEY, tr("Admin key"), SUBTLE)
    } else {
        ui.button(theme::with_icon(icon::KEY, tr("Admin key"), 13.0, TEXT)).on_hover_text(tr("Enter a privilege key for this server"))
    };
    let field = egui::Id::unique("privilege-key");
    if b.clicked() {
        form.answer = None;
        form.identity = duskhope_client_core::saved_identity().map(|p| p.display().to_string());
        form.focus = true;
    }
    let open = egui::Popup::menu(&b)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .align(egui::RectAlign::BOTTOM_END)
        .width(320.0)
        .layout(egui::Layout::top_down(egui::Align::Min))
        .frame(Frame::new().fill(CARD).stroke(Stroke::new(1.0, CARD_HOVER)).corner_radius(12).inner_margin(14.0))
        .show(|ui| popup(ui, client, form, field));
    if open.is_none() {
        forget(ui, form, field);
    }
}

/// Drop the typed key, including the text box's undo history.
fn forget(ui: &Ui, form: &mut KeyForm, field: egui::Id) {
    form.input.clear();
    ui.data_mut(|d| d.remove::<egui::text_edit::TextEditState>(field));
}

fn popup(ui: &mut Ui, client: &Client, form: &mut KeyForm, field: egui::Id) {
    ui.set_width(292.0);
    ui.spacing_mut().item_spacing.y = 8.0;
    ui.label(RichText::new(tr("Admin (privilege) key")).font(theme::semibold(13.5)));
    let r = theme::text_box(ui, Some(field), &mut form.input, true, |edit| {
        edit.hint_text(tr("Paste the key here")).margin(egui::vec2(8.0, 8.0)).desired_width(f32::INFINITY)
    });
    // A popup's first frame only measures it and cannot take focus.
    if form.focus && !ui.is_sizing_pass() {
        r.request_focus();
        form.focus = false;
    }
    let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
    // The server log prints it as "token=…".
    let key = form.input.trim();
    let key = key.strip_prefix("token=").unwrap_or(key);
    let ready = !key.is_empty() && !form.waiting;
    let clicked = ui.add_enabled(ready, egui::Button::new(if form.waiting { tr("Waiting for the server…") } else { tr("Use key") })).clicked();
    if ready && (clicked || enter) {
        client.use_privilege_key(key.to_string());
        forget(ui, form, field);
        form.answer = None;
        form.waiting = true;
    }
    match &form.answer {
        Some(Ok(())) => ui.label(RichText::new(tr("Key accepted.")).color(GREEN)),
        Some(Err(e)) => ui.label(RichText::new(e).color(DANGER)),
        None => ui.response(),
    };
    let groups = client.server_groups();
    if !groups.is_empty() {
        ui.label(RichText::new(trf("Your server groups: {}", &[&groups.join(", ")])).size(12.0).color(TEXT));
    }
    match &form.identity {
        Some(path) => ui.label(
            RichText::new(trf("The group belongs to this device's TeamSpeak identity. Keep this file, or you will need a new key:\n{}", &[path]))
                .size(12.0)
                .color(MUTED),
        ),
        None => ui.label(RichText::new(tr("Your TeamSpeak identity could not be saved: the group will be lost when you close DuskHope.")).size(12.0).color(DANGER)),
    };
}
