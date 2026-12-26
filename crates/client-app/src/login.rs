//! The connect screen: saved connections on the left, the form on the right.

use eframe::egui::{self, Align2, Color32, CornerRadius, RichText, Sense, Stroke, Ui};
use egui_phosphor::regular as icon;

use crate::{
    i18n::{problem, tr, trf, Lang},
    invite::Invite,
    session_ui::{Panels, NARROW},
    settings::{self, speak, ENGLISH, PERSIAN},
    store::Profile,
    theme::{self, ACCENT, BG, CARD, CARD_HOVER, DANGER, MUTED, PANEL, SUBTLE, TEXT},
    update, App,
};

enum Pick {
    Select(usize),
    Connect(usize),
    Delete(usize),
    New,
}

impl App {
    pub(crate) fn login_ui(&mut self, ui: &mut Ui) {
        if self.panels.page.is_some() {
            return settings::show(ui, &mut self.panels, None, self.newer.get().map(String::as_str));
        }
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

        // The user has something else in mind.
        if pick.is_some() || connect || (self.pending.is_none() && ui.input(|i| i.pointer.any_pressed() || i.events.iter().any(|e| matches!(e, egui::Event::Key { .. })))) {
            self.returning = None;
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
            self.start_connect();
        }
    }

    /// Everything in one column, for a phone held upright.
    fn phone_ui(&mut self, ui: &mut Ui, pick: &mut Option<Pick>) -> bool {
        brand(ui, &mut self.panels);
        ui.add_space(14.0);
        if !self.profiles.is_empty() {
            ui.label(RichText::new(tr("Saved connections")).size(12.0).color(MUTED));
            for (i, p) in self.profiles.iter().enumerate() {
                if let Some(p) = profile_row(ui, i, p, self.selected == Some(i), true) {
                    *pick = Some(p);
                }
            }
            let text = theme::with_icon(icon::PLUS, tr("New connection"), 14.0, TEXT);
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
        brand(ui, &mut self.panels);
        ui.add_space(12.0);
        ui.label(RichText::new(tr("Saved connections")).size(12.0).color(MUTED));
        egui::Panel::bottom("new").show_separator_line(false).frame(egui::Frame::new()).show(ui, |ui| {
            let text = theme::with_icon(icon::PLUS, tr("New connection"), 14.0, TEXT);
            if ui.add_sized([ui.available_width(), 36.0], egui::Button::new(text)).clicked() {
                *pick = Some(Pick::New);
            }
        });
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 4.0;
            if self.profiles.is_empty() {
                ui.label(RichText::new(tr("Servers you connect to will show up here.")).size(13.0).color(MUTED));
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
        let title = self.selected.map_or(tr("New connection"), |i| self.profiles[i].title()).to_string();
        let title = theme::line(ui, &title, theme::semibold(24.0), TEXT, width);
        ui.label(title);
        ui.label(RichText::new(tr("Join a TeamSpeak or DuskHope server.")).color(MUTED));
        ui.add_space(8.0);
        ui.add_enabled_ui(!busy, |ui| {
            let mut enter = false;
            enter |= field(ui, ADDRESS, "example.com", &mut self.form.address, false, self.show_missing);
            enter |= field(ui, NICKNAME, tr("How others see you"), &mut self.form.nickname, false, self.show_missing);
            enter |= field(ui, "Server password", tr("Leave empty if there is none"), &mut self.form.password, true, false);
            // Only for those who have an account there.
            if !self.form.account.is_empty() || self.error.as_deref().is_some_and(wants_account) {
                enter |= field(ui, ACCOUNT, tr("This name has an account there"), &mut self.form.account, true, self.error.as_deref().is_some_and(wants_account));
            }
            enter |= field(ui, "Connection name", tr("Optional"), &mut self.form.name, false, false);
            // A link can be pasted where the address goes.
            if let Some(invite) = Invite::parse(&self.form.address) {
                match self.profiles.iter().position(|p| invite.leads_to(&p.address)) {
                    Some(i) => {
                        self.select(i);
                        self.form.invite = Some(invite);
                    }
                    None => self.fill_in(invite),
                }
            }
            theme::checkbox(ui, &mut self.form.save, RichText::new(tr("Save this connection")).color(SUBTLE));
            ui.add_space(6.0);
            let text = if busy { tr("Connecting…") } else { tr("Connect") };
            connect = theme::primary_button(ui, text, egui::vec2(width, 42.0), !busy).clicked() || enter;
            let first_empty = [(ADDRESS, &self.form.address), (NICKNAME, &self.form.nickname)].into_iter().find(|(_, v)| v.trim().is_empty());
            if let (true, Some((label, _))) = (connect, first_empty) {
                connect = false;
                self.show_missing = true;
                ui.memory_mut(|m| m.request_focus(field_id(label)));
            }
        });
        if let Some(e) = &self.error {
            theme::notice(ui, icon::WARNING, &friendly(e), DANGER).on_hover_text(e);
            if self.returning.is_some() && !busy {
                ui.label(RichText::new(tr("Trying again in a few seconds…")).size(12.5).color(MUTED));
            }
        }
        if self.form.invite.is_some() && !busy {
            ui.label(RichText::new(tr("This is an invite. Press Connect to go there.")).size(12.5).color(MUTED));
        }
        if let Some(n) = &self.notice {
            ui.label(RichText::new(n).size(12.0).color(MUTED));
        }
        if let Some(v) = self.newer.get() {
            ui.add_space(6.0);
            let text = theme::with_icon(icon::ARROW_CIRCLE_UP, &trf("Version {} is out. Download it", &[v]), 13.0, ACCENT);
            let button = egui::Button::new(text).frame(false);
            if ui.add(button).on_hover_text(update::PAGE).on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                ui.ctx().open_url(egui::OpenUrl::new_tab(update::PAGE));
            }
        }
        connect
    }
}

const ADDRESS: &str = "Server address";
const NICKNAME: &str = "Nickname";
const ACCOUNT: &str = "Account password";

/// Whether it was the password of our account that was missing or wrong.
fn wants_account(error: &str) -> bool {
    error.contains("this name belongs to an account") || error.contains("wrong account password")
}

fn field_id(label: &str) -> egui::Id {
    egui::Id::unique(("connect form", label))
}

fn brand(ui: &mut Ui, panels: &mut Panels) {
    ui.horizontal(|ui| {
        let (r, _) = ui.allocate_exact_size(egui::vec2(34.0, 34.0), Sense::hover());
        theme::paint_logo(ui, r);
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            ui.label(RichText::new("DuskHope").font(theme::semibold(17.0)));
            ui.label(RichText::new(concat!("v", env!("CARGO_PKG_VERSION"))).size(11.5).color(MUTED));
        });
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if theme::icon_button(ui, icon::GEAR_SIX, tr("Settings"), MUTED).clicked() {
                settings::open(ui.ctx(), panels);
            }
            let (other, name) = if Lang::now() == Lang::Persian { (Lang::English, ENGLISH) } else { (Lang::Persian, PERSIAN) };
            let text = theme::with_icon(icon::GLOBE_SIMPLE, name, 13.0, SUBTLE);
            if ui.add(egui::Button::new(text).frame(false)).on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                speak(ui.ctx(), &mut panels.settings, other);
                panels.settings.save();
            }
        });
    });
}

/// Say what to do about common failures; the full error stays in the tooltip.
fn friendly(error: &str) -> String {
    // TeamSpeak reports these by name.
    let known = [
        ("ConnectFailedBanned", tr("You are banned from this server. If you just reconnected several times, wait a few minutes.")),
        ("BanFlooding", tr("Too many connection attempts. Wait a few minutes, then try again.")),
        ("ClientIsFlooding", tr("Too many connection attempts. Wait a few minutes, then try again.")),
        ("ServerInvalidPassword", tr("Wrong server password.")),
        ("ServerMaxclientsReached", tr("This server is full.")),
        ("ClientNicknameInuse", tr("This nickname is already in use. Pick another one.")),
        ("ClientTooManyClonesConnected", tr("You are already connected to this server too many times.")),
        ("ParameterInvalidSize", tr("The server did not accept this nickname. Use 3 to 30 characters.")),
    ];
    if let Some((_, text)) = known.iter().find(|(code, _)| error.contains(code)) {
        return text.to_string();
    }
    if error.contains("this name belongs to an account") {
        return tr("This name has an account on this server. Enter its password, or pick another nickname.").into();
    }
    if error.contains("wrong account password") {
        return tr("Wrong account password.").into();
    }
    if let Some(why) = error.strip_prefix("server refused login: ").filter(|why| why.starts_with("you are banned")) {
        let why = problem(why);
        return why.chars().take(1).flat_map(char::to_uppercase).chain(why.chars().skip(1)).collect();
    }
    let e = error.to_lowercase();
    if e.contains("not acked") || e.contains("timed out") || e.contains("timeout") {
        tr("The server did not answer. Check the address, or try again in a moment.").into()
    } else if e.contains("resolve") || e.contains("bad server address") {
        tr("No server found at this address. Check it for typos.").into()
    } else if e.contains("refused") && e.contains("os error") {
        tr("Nothing is running at this address and port.").into()
    } else {
        problem(error)
    }
}

/// Whether an error may be gone after a while, like that of a computer without network.
/// After a crash, TeamSpeak counts our old connection for about half a minute and lets no second one in.
pub fn may_pass(error: &str) -> bool {
    let e = error.to_lowercase();
    ["not acked", "timed out", "timeout", "resolve", "lookup", "refused (os", "unreachable", "os error", "toomanyclones"].iter().any(|k| e.contains(k))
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
    if del_resp.on_hover_text(tr("Remove")).clicked() {
        Some(Pick::Delete(i))
    } else if resp.double_clicked() {
        Some(Pick::Connect(i))
    } else if resp.clicked() {
        Some(Pick::Select(i))
    } else {
        None
    }
}

/// Labeled (in English) text box, red while it is empty but `required`. Returns true when Enter was pressed in it.
fn field(ui: &mut Ui, label: &'static str, hint: &str, value: &mut String, password: bool, required: bool) -> bool {
    let missing = required && value.trim().is_empty();
    ui.add_space(2.0);
    ui.spacing_mut().item_spacing.y = 6.0;
    let l = ui.label(RichText::new(tr(label)).size(12.5).color(if missing { DANGER } else { SUBTLE }));
    let r = theme::text_box(ui, Some(field_id(label)), value, password, |edit| {
        edit.hint_text(RichText::new(hint).color(MUTED.gamma_multiply(0.7)))
            .desired_width(f32::INFINITY)
            .margin(egui::vec2(12.0, 9.0))
            .background_color(PANEL)
    }).labelled_by(l.id);
    let stroke = if missing { DANGER } else if r.has_focus() { ACCENT } else { Color32::TRANSPARENT };
    ui.painter().rect_stroke(r.rect, CornerRadius::same(8), Stroke::new(1.5, stroke), egui::StrokeKind::Inside);
    r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter))
}

#[cfg(test)]
mod tests {
    use super::{friendly, may_pass};

    #[test]
    fn knows_what_may_pass() {
        assert!(may_pass("Connection refused (os error 111)") && may_pass("could not resolve x"));
        assert!(may_pass("Server refused connection: ClientTooManyClonesConnected"));
        assert!(!may_pass("server refused login: wrong password") && !may_pass("ServerInvalidPassword"));
    }

    #[test]
    fn asks_for_the_account_password() {
        for e in ["server refused login: this name belongs to an account", "server refused login: wrong account password"] {
            assert!(super::wants_account(e) && !may_pass(e) && friendly(e).contains("password"));
        }
        assert!(!super::wants_account("server refused login: wrong password"));
    }

    #[test]
    fn explains_common_errors() {
        assert!(friendly(r#"[Connect(TsProto(Timeout("Packet was not acked")))]"#).contains("did not answer"));
        assert!(friendly("Server refused connection: ServerInvalidPassword").contains("Wrong server password"));
        assert_eq!(friendly("server refused login: wrong password"), "server refused login: wrong password");
        assert_eq!(friendly("server refused login: you are banned from this server for a while: spam"), "You are banned from this server for a while: spam");
    }
}
