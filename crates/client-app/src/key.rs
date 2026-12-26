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
    /// The identity that gets the group is not on disk. Looked up when the popup opens.
    unsaved: bool,
}

impl KeyForm {
    pub fn answer(&mut self, r: Result<(), String>) {
        self.waiting = false;
        self.answer = Some(r);
    }

    /// The popup with the box opens.
    pub fn opened(&mut self, focus: bool) {
        self.answer = None;
        self.focus = focus;
    }

    /// Drop the typed key, including the text box's undo history.
    pub fn forget(&mut self, ui: &Ui) {
        if !self.input.is_empty() {
            self.input.clear();
            ui.data_mut(|d| d.remove::<egui::text_edit::TextEditState>(field()));
        }
    }
}

fn field() -> egui::Id {
    egui::Id::unique("privilege-key")
}

/// The header button and its popup. `narrow` leaves only the icon. Returns true to show the bans.
pub fn button(ui: &mut Ui, client: &Client, form: &mut KeyForm, narrow: bool) -> bool {
    let b = if narrow {
        theme::icon_button(ui, icon::KEY, tr("Admin key"), SUBTLE)
    } else {
        ui.button(theme::with_icon(icon::KEY, tr("Admin key"), 13.0, TEXT)).on_hover_text(tr("Enter a privilege key for this server"))
    };
    if b.clicked() {
        form.opened(true);
        form.unsaved = duskhope_client_core::saved_identity().is_none();
    }
    let open = egui::Popup::menu(&b)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .align(egui::RectAlign::BOTTOM_END)
        .width(320.0)
        .layout(egui::Layout::top_down(egui::Align::Min))
        .frame(Frame::new().fill(CARD).stroke(Stroke::new(1.0, CARD_HOVER)).corner_radius(12).inner_margin(14.0))
        .show(|ui| popup(ui, client, form));
    if open.is_none() {
        form.forget(ui);
    }
    open.is_some_and(|r| r.inner)
}

/// The box for the key, its button and what the server said.
pub fn entry(ui: &mut Ui, client: &Client, form: &mut KeyForm) {
    let r = theme::text_box(ui, Some(field()), &mut form.input, true, |edit| {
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
        form.forget(ui);
        form.answer = None;
        form.waiting = true;
    }
    match &form.answer {
        Some(Ok(())) => ui.label(RichText::new(tr("Key accepted.")).color(GREEN)),
        Some(Err(e)) => ui.label(RichText::new(e).color(DANGER)),
        None => ui.response(),
    };
}

fn popup(ui: &mut Ui, client: &Client, form: &mut KeyForm) -> bool {
    ui.set_width(292.0);
    ui.spacing_mut().item_spacing.y = 8.0;
    ui.label(RichText::new(tr("Admin key")).font(theme::semibold(13.5)));
    entry(ui, client, form);
    let groups = client.server_groups();
    if !groups.is_empty() {
        ui.label(RichText::new(trf("Your groups: {}", &[&groups.join(", ")])).size(12.0).color(MUTED));
    }
    if form.unsaved {
        ui.label(RichText::new(tr("Not saved on this device: the group is lost when you close DuskHope.")).size(12.0).color(DANGER));
    }
    let bans = client.rights().bans && ui.add_sized([292.0, 34.0], egui::Button::new(theme::with_icon(icon::PROHIBIT, tr("Bans"), 13.5, TEXT))).clicked();
    if bans {
        ui.close();
    }
    bans
}
