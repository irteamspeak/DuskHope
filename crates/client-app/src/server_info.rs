//! What there is to know about the server we are on.

use std::time::Duration;

use duskhope_client_core::{Look, Manage, ServerKind, TlsTrust, MAX_SERVER_NAME_LEN};
use eframe::egui::{self, Rect, RichText, Ui, Vec2};
use egui_phosphor::regular as icon;

use crate::{
    files, format,
    i18n::{tr, trf},
    invite,
    pictures::{self, Source},
    server_faces::ServerFaces,
    session::Session,
    theme::{self, base},
};

/// On a phone it is as wide as there is room.
const WIDTH: f32 = 380.0;
const LABEL: f32 = 120.0;

/// The two largest parts.
fn how_long(up: Duration) -> String {
    let minutes = up.as_secs() / 60;
    let (days, hours) = (minutes / (24 * 60), minutes / 60 % 24);
    let n = |n: u64| n.to_string();
    match (days, hours) {
        (0, 0) => trf("{} min", &[&n(minutes)]),
        (0, _) => trf("{} h {} min", &[&n(hours), &n(minutes % 60)]),
        _ => trf("{} d {} h", &[&n(days), &n(hours)]),
    }
}

/// Whether people can show each other anything here, and if not, why.
fn video(kind: ServerKind, kbps: u32) -> String {
    match kind {
        ServerKind::Dusk if kbps > 0 => trf("Yes, with up to {} Mbit/s", &[format!("{:.1}", f64::from(kbps) / 1000.0).trim_end_matches(".0")]),
        ServerKind::Dusk => tr("Turned off on this server").into(),
        ServerKind::TeamSpeak if kbps > 0 => tr("Yes. Only DuskHope can show what you share for now").into(),
        ServerKind::TeamSpeak => tr("No, TeamSpeak 3 has none").into(),
    }
}

fn width(ctx: &egui::Context) -> f32 {
    WIDTH.min(ctx.content_rect().width() - 56.0)
}

fn row(ui: &mut Ui, label: &str, value: &str, copy: bool) {
    let wide = width(ui.ctx());
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        let (r, _) = ui.allocate_exact_size(egui::vec2(LABEL, 16.0), egui::Sense::hover());
        theme::paint_line(ui, r.left_center(), label, theme::regular(13.0), base().muted, LABEL);
        ui.scope(|ui| {
            ui.set_max_width(wide - LABEL - 8.0 - if copy { 36.0 } else { 0.0 });
            ui.add(egui::Label::new(RichText::new(value).size(13.0).color(base().text)).wrap().selectable(true));
        });
        if copy {
            let id = egui::Id::unique(("copied", label));
            let now = ui.input(|i| i.time);
            let done = ui.data(|d| d.get_temp::<f64>(id)).is_some_and(|at| now - at < 2.0);
            let (symbol, tip, color) = if done { (icon::CHECK, tr("Copied"), base().green) } else { (icon::COPY, tr("Copy"), base().subtle) };
            let (r, _) = ui.allocate_exact_size(egui::vec2(28.0, 15.0), egui::Sense::hover());
            let mut child = ui.new_child(egui::UiBuilder::new().max_rect(egui::Rect::from_center_size(r.center(), egui::Vec2::splat(28.0))));
            if theme::icon_button(&mut child, symbol, tip, color).clicked() {
                ui.copy_text(value.to_string());
                ui.data_mut(|d| d.insert_temp(id, now));
                ui.request_repaint_after(Duration::from_secs(2));
            }
        }
    });
}

/// The part of a picture that fills a place.
fn part(picture: Vec2, place: Vec2) -> Rect {
    let by = (place.x / picture.x.max(1.0)).max(place.y / picture.y.max(1.0));
    Rect::from_center_size(egui::pos2(0.5, 0.5), place / (picture * by))
}

/// The server's picture, once it is here. Returns whether it was clicked.
pub fn banner(ui: &mut Ui, s: &mut Session, r: Rect) -> bool {
    let Some(source) = s.banner.clone().map(Source::Banner) else { return false };
    let round = egui::CornerRadius::same(theme::ROUND);
    ui.painter().rect_filled(r, round, theme::skin(ui).panel);
    s.pictures.poll(ui.ctx());
    let pictures::Look::Ready(texture) = s.pictures.look(ui.ctx(), &s.client, &source, None) else { return false };
    egui::Image::new(texture).uv(part(texture.resolution_vec2(), r.size())).corner_radius(round).paint_at(ui, r);
    let resp = ui.interact(r, ui.scope_id().with("banner"), egui::Sense::click());
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, tr("The server's picture")));
    resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked()
}

/// What to do next.
#[derive(PartialEq, Debug)]
pub enum Then {
    Stay,
    Close,
    Rename,
}

pub fn dialog(ctx: &egui::Context, s: &mut Session, faces: &ServerFaces) -> Then {
    let (mut close, mut rename) = (false, false);
    let wide = width(ctx);
    let modal = egui::Modal::new(egui::Id::unique("server")).frame(theme::menu_frame()).show(ctx, |ui| {
        ui.set_width(wide);
        ui.spacing_mut().item_spacing.y = 10.0;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 10.0;
            let mut room = wide;
            if let Some(Some(name)) = &s.picture {
                let r = Rect::from_min_size(ui.cursor().min, Vec2::splat(44.0));
                if faces.paint(ui, r, name, egui::Color32::WHITE) {
                    ui.allocate_exact_size(r.size(), egui::Sense::hover());
                    room -= 54.0;
                }
            }
            let title = theme::line(ui, &s.title, theme::semibold(18.0), base().text, room);
            ui.label(title);
        });
        let rights = s.client.rights();
        let mut taken = 220.0;
        if s.banner.is_some() {
            let (r, _) = ui.allocate_exact_size(egui::vec2(wide, (wide / 3.0).round()), egui::Sense::hover());
            banner(ui, s, r);
            taken += r.height() + 10.0;
        }
        taken += [rights.banner, rights.picture].into_iter().filter(|r| *r).count() as f32 * 50.0;
        taken += if matches!(s.picture, Some(Some(_))) { 26.0 } else { 0.0 };
        let s = &*s;
        let height = (ctx.content_rect().height() - taken).max(120.0);
        egui::ScrollArea::vertical().max_height(height).show(ui, |ui| {
            let facts = s.facts.as_ref();
            let own = invite::clean(&s.server_name, MAX_SERVER_NAME_LEN);
            if !own.is_empty() && own != s.title {
                // It has another name in our list.
                row(ui, tr("Name"), &own, false);
            }
            row(ui, tr("Address"), &s.address, true);
            let name = if s.client.kind == ServerKind::TeamSpeak { "TeamSpeak" } else { "DuskHope" };
            let mut software = name.to_string();
            if let Some(f) = facts {
                software = format!("{name} {}", f.version);
                if !f.platform.is_empty() {
                    software += &format!(" · {}", f.platform);
                }
            }
            row(ui, tr("Software"), &software, false);
            if let Some((up, heard)) = facts.and_then(|f| f.up) {
                row(ui, tr("Running for"), &how_long(up + heard.elapsed()), false);
            }
            let people = s.users.len().to_string();
            let people = facts.and_then(|f| f.room).map_or_else(|| people.clone(), |room| trf("{} of {}", &[&people, &room.to_string()]));
            row(ui, tr("People online"), &people, false);
            row(ui, tr("Channels"), &s.channels.len().to_string(), false);
            if let Some(ms) = s.rtt_ms {
                row(ui, tr("Ping"), &format!("{ms:.0} ms"), false);
            }
            row(ui, tr("Screens, cameras"), &video(s.client.kind, s.client.video_kbps()), false);
            let (trust, print) = match &s.client.tls_trust {
                TlsTrust::CaVerified => (tr("Certificate verified by a public CA"), None),
                TlsTrust::Pinned(p) => (tr("The same certificate as the first time"), Some(p)),
                TlsTrust::NewlyPinned(p) => (tr("New here. Compare the fingerprint with the one your server printed."), Some(p)),
                TlsTrust::Unknown if s.client.kind == ServerKind::TeamSpeak => (tr("Connected with the TeamSpeak 3 protocol, encrypted"), None),
                TlsTrust::Unknown => (tr("Not verified"), None),
            };
            row(ui, tr("Security"), trust, false);
            if let Some(p) = print {
                row(ui, tr("Fingerprint"), p, true);
            }
            let welcome = facts.map(|f| format::parse(&f.welcome).text).unwrap_or_default();
            if !welcome.trim().is_empty() {
                row(ui, tr("Welcome message"), welcome.trim(), false);
            }
        });
        let ours = [
            (rights.picture, Look::Server, matches!(s.picture, Some(Some(_))), tr("Choose a picture"), tr("Remove the picture")),
            (rights.banner, Look::Banner, s.banner.is_some(), tr("Choose a banner"), tr("Remove the banner")),
        ];
        for (_, what, there, choose, remove) in ours.into_iter().filter(|o| o.0) {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                let size = [if there { (wide - 8.0) * 0.5 } else { wide }, 40.0];
                let mut button = |symbol, text| {
                    // Side by side on a phone there is only room for the words.
                    let text: egui::WidgetText = if there && wide < WIDTH { RichText::new(text).color(base().text).into() } else { theme::with_icon(symbol, text, 14.0, base().text).into() };
                    ui.add_sized(size, egui::Button::new(text)).clicked()
                };
                if button(icon::IMAGE, choose) {
                    files::picture(ctx, what.clone());
                }
                if there && button(icon::TRASH, remove) {
                    s.client.manage(Manage::DropLook(what));
                }
            });
        }
        if rights.rename {
            let text = theme::with_icon(icon::PENCIL_SIMPLE, tr("Rename the server"), 14.0, base().text);
            rename = ui.add_sized([wide, 40.0], egui::Button::new(text)).clicked();
        }
        close = ui.add_sized([wide, 40.0], egui::Button::new(tr("Close"))).clicked();
    });
    match (rename, close || modal.should_close()) {
        (true, _) => Then::Rename,
        (_, true) => Then::Close,
        _ => Then::Stay,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_banner_fills_its_place() {
        let of = |w, h| part(egui::vec2(w, h), egui::vec2(300.0, 100.0));
        for (picture, seen) in [((960.0, 320.0), (1.0, 1.0)), ((100.0, 100.0), (1.0, 1.0 / 3.0)), ((600.0, 100.0), (0.5, 1.0))] {
            let r = of(picture.0, picture.1);
            assert!((r.size() - egui::vec2(seen.0, seen.1)).length() < 1e-4 && (r.center() - egui::pos2(0.5, 0.5)).length() < 1e-4, "{r:?}");
        }
    }

    #[test]
    fn says_how_long_and_why_not() {
        for (secs, text) in [(59, "0 min"), (3600 + 120, "1 h 2 min"), (405_526, "4 d 16 h")] {
            assert_eq!(how_long(Duration::from_secs(secs)), text);
        }
        assert_eq!(video(ServerKind::TeamSpeak, 0), "No, TeamSpeak 3 has none");
        assert!(video(ServerKind::TeamSpeak, 4000).starts_with("Yes."));
        assert_eq!(video(ServerKind::Dusk, 4000), "Yes, with up to 4 Mbit/s");
        assert_eq!(video(ServerKind::Dusk, 0), "Turned off on this server");
    }
}
