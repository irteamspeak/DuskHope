//! The connect screen: saved connections on the left, the form on the right.

use eframe::egui::{self, Align2, Color32, CornerRadius, RichText, Sense, Stroke, Ui};
use egui_phosphor::regular as icon;

use crate::{
    session_ui::NARROW,
    store::Profile,
    theme::{self, ACCENT, AMBER, BG, CARD, CARD_HOVER, DANGER, MUTED, PANEL, SUBTLE, TEXT},
    App, Form,
};

enum Pick {
    Select(usize),
    Connect(usize),
    Delete(usize),
    New,
}

impl App {
    pub(crate) fn login_ui(&mut self, ui: &mut Ui) {
        let mut pick = None;
        let mut connect = false;
        // The form alone needs this much height. A phone on its side has less, and has to scroll.
        const FORM_HEIGHT: f32 = 470.0;
        let space = ui.available_size();
        let narrow = space.x < NARROW || space.y < FORM_HEIGHT;
        if narrow {
            let side = ((space.x - 480.0) * 0.5).clamp(18.0, 120.0);
            let page = egui::Frame::new().fill(BG).inner_margin(egui::Margin::symmetric(side as i8, 14));
            egui::CentralPanel::default().frame(page).show(ui, |ui| {
                egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| connect = self.phone_ui(ui, &mut pick));
            });
        } else {
            let side = egui::Frame::new().fill(PANEL).inner_margin(egui::Margin::same(14));
            egui::Panel::left("profiles").exact_size(288.0).resizable(false).frame(side).show(ui, |ui| self.profiles_ui(ui, &mut pick));
        }

        match pick {
            Some(Pick::Select(i)) => self.select(i),
            Some(Pick::Connect(i)) => {
                self.select(i);
                connect = true;
            }
            Some(Pick::Delete(i)) => self.delete_profile(i),
            Some(Pick::New) => self.new_connection(),
            None => {}
        }
        if !narrow {
            egui::CentralPanel::default().frame(egui::Frame::new().fill(BG)).show(ui, |ui| connect |= self.form_ui(ui));
        }
        if connect && self.pending.is_none() {
            self.start_connect(ui.ctx());
        }
    }

    /// Everything in one column, for a phone held upright.
    fn phone_ui(&mut self, ui: &mut Ui, pick: &mut Option<Pick>) -> bool {
        brand(ui);
        ui.add_space(14.0);
        if !self.profiles.is_empty() {
            ui.label(RichText::new("Saved connections").size(12.0).color(MUTED));
            for (i, p) in self.profiles.iter().enumerate() {
                if let Some(p) = profile_row(ui, i, p, self.selected == Some(i), true) {
                    *pick = Some(p);
                }
            }
            let text = theme::with_icon(icon::PLUS, "New connection", 14.0, TEXT);
            if self.selected.is_some() && ui.add_sized([ui.available_width(), 40.0], egui::Button::new(text)).clicked() {
                *pick = Some(Pick::New);
            }
            ui.add_space(18.0);
        }
        let connect = self.fields_ui(ui, ui.available_width());
        ui.add_space(16.0);
        connect
    }

    fn profiles_ui(&mut self, ui: &mut Ui, pick: &mut Option<Pick>) {
        brand(ui);
        ui.add_space(12.0);
        ui.label(RichText::new("Saved connections").size(12.0).color(MUTED));
        egui::Panel::bottom("new").show_separator_line(false).frame(egui::Frame::new()).show(ui, |ui| {
            let text = theme::with_icon(icon::PLUS, "New connection", 14.0, TEXT);
            if ui.add_sized([ui.available_width(), 36.0], egui::Button::new(text)).clicked() {
                *pick = Some(Pick::New);
            }
        });
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 4.0;
            if self.profiles.is_empty() {
                ui.label(RichText::new("Servers you connect to will show up here.").size(13.0).color(MUTED));
            }
            for (i, p) in self.profiles.iter().enumerate() {
                if let Some(p) = profile_row(ui, i, p, self.selected == Some(i), false) {
                    *pick = Some(p);
                }
            }
        });
    }

    /// The form in the middle of the free space. Returns true when the user wants to connect.
    fn form_ui(&mut self, ui: &mut Ui) -> bool {
        const WIDTH: f32 = 360.0;
        let area = ui.available_rect_before_wrap();
        // Center on the height the form had last frame.
        let height_id = ui.scope_id().with("form-height");
        let height = ui.data(|d| d.get_temp::<f32>(height_id)).unwrap_or(460.0);
        let top = (area.center().y - height * 0.5).max(area.top() + 16.0);
        let rect = egui::Rect::from_min_max(egui::pos2(area.center().x - WIDTH * 0.5, top), egui::pos2(area.center().x + WIDTH * 0.5, area.bottom()));
        let form = ui.scope_builder(egui::UiBuilder::new().max_rect(rect), |ui| self.fields_ui(ui, WIDTH));
        let now = form.response.rect.height();
        if (now - height).abs() > 0.5 {
            ui.data_mut(|d| d.insert_temp(height_id, now));
            ui.ctx().request_repaint();
        }
        form.inner
    }

    fn fields_ui(&mut self, ui: &mut Ui, width: f32) -> bool {
        let busy = self.pending.is_some();
        let mut connect = false;
        let title = self.selected.map_or("New connection", |i| self.profiles[i].title()).to_string();
        let title = theme::line(ui, &title, theme::semibold(24.0), TEXT, width);
        ui.label(title);
        ui.label(RichText::new("Join a TeamSpeak or DuskHope server.").color(MUTED));
        ui.add_space(8.0);
        ui.add_enabled_ui(!busy, |ui| {
            let mut enter = false;
            enter |= field(ui, ADDRESS, "example.com", &mut self.form.address, false);
            enter |= field(ui, NICKNAME, "How others see you", &mut self.form.nickname, false);
            enter |= field(ui, "Server password", "Leave empty if there is none", &mut self.form.password, true);
            enter |= field(ui, "Connection name", "Optional", &mut self.form.name, false);
            ui.checkbox(&mut self.form.save, RichText::new("Save this connection").color(SUBTLE));
            ui.add_space(6.0);
            let missing = missing(&self.form);
            let text = if busy { "Connecting…" } else { "Connect" };
            let button = theme::primary_button(ui, text, egui::vec2(width, 42.0), missing.is_none() && !busy);
            if let Some((label, hint)) = missing {
                ui.vertical_centered(|ui| ui.label(RichText::new(hint).size(12.5).color(AMBER)));
                // Pressing the gray button leads to the empty field.
                let pressed = ui.interact(button.rect, button.id.with("missing"), Sense::click()).clicked();
                if pressed || enter {
                    ui.memory_mut(|m| m.request_focus(field_id(label)));
                }
            } else {
                connect = button.clicked() || enter;
            }
        });
        if let Some(e) = &self.error {
            theme::notice(ui, icon::WARNING, &friendly(e), DANGER).on_hover_text(e);
        }
        if let Some(n) = &self.notice {
            ui.label(RichText::new(n).size(12.0).color(MUTED));
        }
        connect
    }
}

const ADDRESS: &str = "Server address";
const NICKNAME: &str = "Nickname";

/// The first field that still has to be filled in, and what to tell the user.
fn missing(form: &Form) -> Option<(&'static str, &'static str)> {
    match (form.address.trim().is_empty(), form.nickname.trim().is_empty()) {
        (true, true) => Some((ADDRESS, "Enter a server address and a nickname to connect.")),
        (true, false) => Some((ADDRESS, "Enter a server address to connect.")),
        (false, true) => Some((NICKNAME, "Enter a nickname to connect.")),
        (false, false) => None,
    }
}

fn field_id(label: &str) -> egui::Id {
    egui::Id::unique(("connect form", label))
}

fn brand(ui: &mut Ui) {
    ui.horizontal(|ui| {
        let (r, _) = ui.allocate_exact_size(egui::vec2(30.0, 30.0), Sense::hover());
        theme::paint_logo(ui, r);
        ui.label(RichText::new("DuskHope").font(theme::semibold(18.0)));
        ui.label(RichText::new(concat!("v", env!("CARGO_PKG_VERSION"))).size(12.0).color(MUTED));
    });
}

/// Say what to do about common failures; the full error stays in the tooltip.
fn friendly(error: &str) -> String {
    // TeamSpeak reports these by name.
    let known = [
        ("ConnectFailedBanned", "You are banned from this server. If you just reconnected several times, wait a few minutes."),
        ("BanFlooding", "Too many connection attempts. Wait a few minutes, then try again."),
        ("ClientIsFlooding", "Too many connection attempts. Wait a few minutes, then try again."),
        ("ServerInvalidPassword", "Wrong server password."),
        ("ServerMaxclientsReached", "This server is full."),
        ("ClientNicknameInuse", "This nickname is already in use. Pick another one."),
        ("ClientTooManyClonesConnected", "You are already connected to this server too many times."),
        ("ParameterInvalidSize", "The server did not accept this nickname. Use 3 to 30 characters."),
    ];
    if let Some((_, text)) = known.iter().find(|(code, _)| error.contains(code)) {
        return text.to_string();
    }
    let e = error.to_lowercase();
    if e.contains("not acked") || e.contains("timed out") || e.contains("timeout") {
        "The server did not answer. Check the address, or try again in a moment.".into()
    } else if e.contains("resolve") || e.contains("bad server address") {
        "No server found at this address. Check it for typos.".into()
    } else if e.contains("refused") && e.contains("os error") {
        "Nothing is running at this address and port.".into()
    } else {
        error.into()
    }
}

/// The delete button shows under the pointer, or always on a `touch` screen, which has none.
fn profile_row(ui: &mut Ui, i: usize, p: &Profile, selected: bool, touch: bool) -> Option<Pick> {
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 54.0), Sense::click());
    let del = egui::Rect::from_center_size(egui::pos2(rect.right() - 20.0, rect.center().y), egui::vec2(28.0, 28.0));
    let del_resp = ui.interact(del, ui.scope_id().with(("delete", i)), Sense::click());
    let hovered = resp.hovered() || del_resp.hovered();
    let deletable = hovered || touch;
    if selected || hovered {
        ui.painter().rect_filled(rect, CornerRadius::same(10), if selected { CARD_HOVER } else { CARD });
    }
    let avatar = egui::Rect::from_center_size(egui::pos2(rect.left() + 28.0, rect.center().y), egui::vec2(36.0, 36.0));
    theme::paint_avatar(ui, avatar, p.title(), false);
    let x = avatar.right() + 11.0;
    let w = if deletable { del.left() } else { rect.right() - 10.0 } - x;
    theme::paint_line(ui, egui::pos2(x, rect.center().y - 9.0), p.title(), theme::semibold(14.0), TEXT, w);
    let detail = if p.name.trim().is_empty() { p.nickname.clone() } else { format!("{} · {}", p.nickname, p.address) };
    theme::paint_line(ui, egui::pos2(x, rect.center().y + 10.0), &detail, theme::regular(12.0), MUTED, w);
    if deletable {
        let color = if del_resp.hovered() { DANGER } else { MUTED };
        ui.painter().text(del.center(), Align2::CENTER_CENTER, icon::TRASH, theme::icons(17.0), color);
    }
    if del_resp.on_hover_text("Remove").clicked() {
        Some(Pick::Delete(i))
    } else if resp.double_clicked() {
        Some(Pick::Connect(i))
    } else if resp.clicked() {
        Some(Pick::Select(i))
    } else {
        None
    }
}

/// Labeled text box. Returns true when Enter was pressed in it.
fn field(ui: &mut Ui, label: &str, hint: &str, value: &mut String, password: bool) -> bool {
    ui.add_space(2.0);
    ui.spacing_mut().item_spacing.y = 6.0;
    let l = ui.label(RichText::new(label).size(12.5).color(SUBTLE));
    let edit = egui::TextEdit::singleline(value)
        .id(field_id(label))
        .hint_text(RichText::new(hint).color(MUTED.gamma_multiply(0.7)))
        .password(password)
        .desired_width(f32::INFINITY)
        .margin(egui::vec2(12.0, 9.0))
        .background_color(PANEL);
    let r = ui.add(edit).labelled_by(l.id);
    let stroke = if r.has_focus() { ACCENT } else { Color32::TRANSPARENT };
    ui.painter().rect_stroke(r.rect, CornerRadius::same(8), Stroke::new(1.5, stroke), egui::StrokeKind::Inside);
    r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter))
}

#[cfg(test)]
mod tests {
    use super::{friendly, missing, Form, ADDRESS, NICKNAME};

    #[test]
    fn says_what_is_missing() {
        let form = |address: &str, nickname: &str| Form { address: address.into(), nickname: nickname.into(), ..Default::default() };
        assert_eq!(missing(&form("", " ")).unwrap().0, ADDRESS);
        assert_eq!(missing(&form(" ", "me")).unwrap().0, ADDRESS);
        let (field, hint) = missing(&form("ts.example.com", "  ")).unwrap();
        assert!(field == NICKNAME && hint.contains("nickname"));
        assert!(missing(&form("ts.example.com", "me")).is_none());
    }

    #[test]
    fn explains_common_errors() {
        assert!(friendly(r#"[Connect(TsProto(Timeout("Packet was not acked")))]"#).contains("did not answer"));
        assert!(friendly("Server refused connection: ServerInvalidPassword").contains("Wrong server password"));
        assert_eq!(friendly("server refused login: wrong password"), "server refused login: wrong password");
    }
}
