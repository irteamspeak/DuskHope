//! Redeeming an admin key ("privilege key" on TeamSpeak). The key is a secret: it only lives in the text box
//! and until the server has answered, and is never logged or stored.
//!
//! On our own servers the role belongs to an account. Whoever has none gets one with the key, with a password that
//! nobody has to think of.

use duskhope_client_core::{Client, NO_ACCOUNT};
use eframe::egui::{self, RichText, Ui};
use egui_phosphor::regular as icon;

use crate::i18n::{problem, tr, trf};
use crate::theme::{self, base};

#[derive(Default)]
pub struct KeyForm {
    input: String,
    waiting: bool,
    answer: Option<Result<(), String>>,
    /// Sent, and not answered for good yet.
    sent: Option<String>,
    /// Put the cursor in the box, so that pasting works at once.
    focus: bool,
    /// The identity that gets the group is not on disk. Looked up when the popup opens.
    unsaved: bool,
}

impl KeyForm {
    /// What the server says about the key. Returns the password of the account to make, if it wants one first.
    pub fn answer(&mut self, r: Result<(), String>) -> Option<String> {
        if self.sent.is_some() && r.as_ref().is_err_and(|e| e == NO_ACCOUNT) {
            return Some(format!("{:032x}", rand::random::<u128>()));
        }
        self.done(r.map_err(|e| problem(&e)));
        None
    }

    fn done(&mut self, r: Result<(), String>) {
        (self.waiting, self.sent, self.answer) = (false, None, Some(r));
    }

    /// That account is there, or not. Returns the key to try again.
    pub fn account(&mut self, r: Result<(), String>) -> Option<String> {
        let key = self.sent.clone();
        if let Err(e) = r {
            self.done(Err(e));
            return None;
        }
        key
    }

    pub fn accepted(&self) -> bool {
        self.answer == Some(Ok(()))
    }

    /// The popup with the box opens.
    pub fn opened(&mut self, focus: bool) {
        self.answer = None;
        self.focus = focus;
        self.unsaved = duskhope_client_core::saved_identity().is_none();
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

/// The popup of its button `b`. Returns true to show the bans.
pub fn button(ui: &mut Ui, b: &egui::Response, client: &Client, form: &mut KeyForm) -> bool {
    if b.clicked() {
        form.opened(true);
    }
    let open = egui::Popup::menu(b)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .align(egui::RectAlign::TOP_START)
        .width(320.0)
        .layout(egui::Layout::top_down(egui::Align::Min))
        .frame(theme::menu_frame())
        .style(theme::form)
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
    let clicked = theme::primary_button(ui, if form.waiting { tr("Waiting for the server…") } else { tr("Use key") }, egui::vec2(ui.available_width(), 40.0), ready).clicked();
    if ready && (clicked || enter) {
        let key = key.to_string();
        client.use_privilege_key(key.clone());
        form.sent = Some(key);
        form.forget(ui);
        form.answer = None;
        form.waiting = true;
    }
    match &form.answer {
        Some(Ok(())) => ui.label(RichText::new(tr("Key accepted.")).color(base().green)),
        Some(Err(e)) => ui.label(RichText::new(e).color(base().danger)),
        None => ui.response(),
    };
}

pub fn popup(ui: &mut Ui, client: &Client, form: &mut KeyForm) -> bool {
    ui.set_width(292.0);
    ui.spacing_mut().item_spacing.y = 8.0;
    ui.label(RichText::new(tr("Admin key")).font(theme::semibold(18.0)));
    entry(ui, client, form);
    let groups = client.server_groups();
    if !groups.is_empty() {
        ui.label(RichText::new(trf("Your groups: {}", &[&groups.join(", ")])).size(12.0).color(base().muted));
    }
    if form.unsaved {
        ui.label(RichText::new(tr("Not saved on this device: the group is lost when you close DuskHope.")).size(12.0).color(base().danger));
    }
    let bans = client.rights().bans && ui.add_sized([292.0, 34.0], egui::Button::new(theme::with_icon(icon::PROHIBIT, tr("Bans"), 13.5, base().text))).clicked();
    if bans {
        ui.close();
    }
    bans
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn makes_an_account_only_for_whoever_needs_one() {
        let sent = || KeyForm { sent: Some("key".into()), waiting: true, ..Default::default() };
        let mut f = sent();
        assert_eq!(f.answer(Err("wrong".into())), None);
        assert!(!f.waiting && f.sent.is_none() && f.answer.is_some());
        let mut f = sent();
        let secret = f.answer(Err(NO_ACCOUNT.into())).unwrap();
        assert!(secret.len() == 32 && f.waiting && f.answer.is_none(), "goes on by itself");
        assert_eq!(f.account(Ok(())).as_deref(), Some("key"));
        f.answer(Ok(()));
        assert!(f.accepted() && f.sent.is_none() && !f.waiting);
        // Somebody else has the name.
        let mut f = sent();
        assert!(f.answer(Err(NO_ACCOUNT.into())).is_some() && f.account(Err("taken".into())).is_none());
        assert!(!f.waiting && f.sent.is_none() && !f.accepted());
    }
}
