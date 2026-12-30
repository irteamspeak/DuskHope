//! Where our own face is made, in the settings. Every choice is shown on the face itself.

use eframe::egui::{self, color_picker, Color32, Rect, Sense, Stroke, Ui, Vec2, WidgetInfo};
use egui_phosphor::regular as icon;

use crate::{
    avatar::{Avatar, Mood, Part},
    i18n::{tr, trf},
    settings::{card, hint},
    store::Settings,
    theme::{self, base},
};

/// Whether others see it where we are now.
#[derive(Clone, Copy, PartialEq, Default, Debug)]
pub enum Place {
    /// On no server.
    #[default]
    Alone,
    /// They do, or will in a moment.
    Shown,
    /// Only accounts have pictures there.
    Guest,
    TeamSpeak,
    /// The server is from before there were pictures.
    Old,
    /// We chose another picture for this server.
    Other,
}

#[derive(Clone, Copy, PartialEq, Default)]
enum Tab {
    #[default]
    Body,
    Face,
    Head,
    Scene,
}

impl Tab {
    fn parts(self) -> &'static [Part] {
        match self {
            Self::Body => &[Part::Shape, Part::Body, Part::Pattern],
            Self::Face => &[Part::Eyes, Part::Mouth, Part::Extra],
            Self::Head => &[Part::Top, Part::Accent],
            Self::Scene => &[Part::Pose, Part::Background],
        }
    }
}

/// What a part is called, and with shapes every one of them, in the order of the drawings.
fn names(part: Part) -> (&'static str, Vec<&'static str>) {
    match part {
        Part::Shape => (tr("Shape"), vec![tr("Soft"), tr("Round"), tr("Egg"), tr("Cloud"), tr("Furry"), tr("Boxy"), tr("Flower")]),
        Part::Body => (tr("Color"), vec![]),
        Part::Background => (tr("Background color"), vec![]),
        Part::Pattern => (tr("Pattern"), vec![tr("Plain"), tr("Spots"), tr("Stripes"), tr("Muzzle"), tr("Eye patch of fur"), tr("Mask")]),
        Part::Eyes => (tr("Eyes"), vec![
            tr("Simple"), tr("Dots"), tr("Big"), tr("Happy"), tr("Sleepy"), tr("Wink"), tr("One eye"), tr("Hearts"), tr("Sparkling"), tr("Crosses"), tr("Looking aside"), tr("Grumpy"), tr("Three eyes"),
        ]),
        Part::Mouth => (tr("Mouth"), vec![
            tr("Smile"), tr("Straight"), tr("Open mouth"), tr("Laughing"), tr("Grin"), tr("Cat"), tr("Surprised"), tr("Tongue out"), tr("Smirk"), tr("Fangs"), tr("Wavy"), tr("Sad"),
        ]),
        Part::Top => (tr("On the head"), vec![
            tr("Nothing"), tr("Cat ears"), tr("Bear ears"), tr("Bunny ears"), tr("Horns"), tr("Antennae"), tr("Sprout"), tr("Tuft"), tr("Halo"), tr("Crown"), tr("Party hat"), tr("Headset"), tr("Cap"), tr("Bow"),
        ]),
        Part::Accent => (tr("Its color"), vec![]),
        Part::Extra => (tr("Details"), vec![tr("Nothing"), tr("Cheeks"), tr("Round glasses"), tr("Sunglasses"), tr("Moustache"), tr("Freckles"), tr("Eyepatch"), tr("Plaster")]),
        Part::Pose => (tr("Pose"), vec![tr("Upright"), tr("A little to the right"), tr("A little to the left"), tr("Leaning right"), tr("Leaning left"), tr("Peeking from the right"), tr("Peeking from the left")]),
    }
}

/// Whether the one that is being made is another than the one we have.
pub fn changed(settings: &Settings, draft: &Option<Option<Avatar>>) -> bool {
    draft.as_ref().is_some_and(|d| *d != settings.avatar)
}

/// To save what was changed, or not. `leaving`: the settings were about to be closed.
pub fn bar(ui: &mut Ui, leaving: bool) -> Option<bool> {
    let mut save = None;
    let wide = if ui.available_width() < 460.0 { 84.0 } else { 116.0 };
    let (r, _) = ui.allocate_exact_size(Vec2::new(ui.available_width().min(crate::settings::WIDTH), 38.0), Sense::hover());
    let text = if leaving { tr("Save your new avatar?") } else { tr("Avatar not saved yet") };
    let buttons = r.with_min_x(r.right() - 2.0 * wide - 8.0);
    theme::paint_line(ui, r.left_center(), text, theme::semibold(14.0), base().text, buttons.left() - r.left() - 10.0);
    ui.scope_builder(egui::UiBuilder::new().max_rect(buttons).layout(egui::Layout::right_to_left(egui::Align::Center)), |ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        if theme::primary_button(ui, tr("Save"), Vec2::new(wide, 38.0), true).clicked() {
            save = Some(true);
        }
        if ui.add_sized([wide, 38.0], egui::Button::new(if leaving { tr("Don't save") } else { tr("Cancel") }).corner_radius(theme::PILL)).clicked() {
            save = Some(false);
        }
    });
    save
}

/// What is chosen goes to the `draft`, until it is saved. Returns true when ours is to replace the other picture that
/// we have here.
pub fn show(ui: &mut Ui, settings: &Settings, draft: &mut Option<Option<Avatar>>, place: Place) -> bool {
    let mut replace = false;
    let mut avatar = draft.clone().unwrap_or_else(|| settings.avatar.clone());
    let before = avatar.clone();
    // What the first choice is made on.
    let shown = avatar.clone().unwrap_or_else(|| Avatar::of(&settings.name));
    card(ui, |ui| {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 18.0;
            let side = if ui.available_width() < 420.0 { 96.0 } else { 128.0 };
            let (r, _) = ui.allocate_exact_size(Vec2::splat(side), Sense::hover());
            match &avatar {
                Some(a) => a.paint(ui, r, if theme::blinks(ui) { Mood::Blinking } else { Mood::Still }),
                None => theme::paint_large_face(ui, r),
            }
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing = Vec2::splat(8.0);
                ui.horizontal_wrapped(|ui| {
                    if ui.button(theme::with_icon(icon::DICE_FIVE, tr("Surprise me"), 14.0, base().text)).clicked() {
                        avatar = Some(Avatar::random());
                    }
                    if avatar.is_some() && ui.button(tr("Back to the plain face")).clicked() {
                        avatar = None;
                    }
                });
                hint(ui, match place {
                    Place::Alone | Place::Shown => tr("Others see it on DuskHope servers once you save it. Older servers only show it if you have an account there."),
                    Place::Guest => tr("This server is older. Make an account here, and the others see it too."),
                    Place::TeamSpeak => tr("Others don't see it on TeamSpeak servers."),
                    Place::Old => tr("This server is too old to show it to others."),
                    Place::Other => tr("You have another picture on this server, so it stays."),
                });
                if place == Place::Other && settings.avatar.is_some() && before == settings.avatar {
                    replace = ui.button(tr("Use this one here too")).clicked();
                }
            });
        });
    });
    card(ui, |ui| {
        if let Some(picked) = parts(ui, &shown, before.is_some()) {
            avatar = Some(picked);
        }
    });
    if avatar != before {
        *draft = Some(avatar);
    }
    replace
}

/// The face that we give a server. Without one it has its own, which `own` draws, and the first choice is made on
/// `shown`.
pub fn of_server(ui: &mut Ui, avatar: &mut Option<Avatar>, shown: &Avatar, own: impl FnOnce(&mut Ui, Rect)) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 14.0;
        let (r, _) = ui.allocate_exact_size(Vec2::splat(88.0), Sense::hover());
        match avatar {
            Some(a) => a.paint(ui, r, if theme::blinks(ui) { Mood::Blinking } else { Mood::Still }),
            None => own(ui, r),
        }
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing = Vec2::splat(8.0);
            if ui.button(theme::with_icon(icon::DICE_FIVE, tr("Surprise me"), 14.0, base().text)).clicked() {
                *avatar = Some(Avatar::random());
            }
            if avatar.is_some() && ui.button(tr("Back to its own face")).clicked() {
                *avatar = None;
            }
            hint(ui, tr("Only you see the face you make here."));
        });
    });
    let now = avatar.clone();
    if let Some(picked) = parts(ui, now.as_ref().unwrap_or(shown), now.is_some()) {
        *avatar = Some(picked);
    }
}

/// Everything there is to choose. `ours`: `shown` is one that somebody made, and not what is there without.
fn parts(ui: &mut Ui, shown: &Avatar, ours: bool) -> Option<Avatar> {
    let mut avatar = None;
    let id = ui.scope_id().with("part of the face");
    let mut tab: Tab = ui.data(|d| d.get_temp(id)).unwrap_or_default();
    theme::segmented(ui, &mut tab, &[(Tab::Body, tr("Body")), (Tab::Face, tr("Face")), (Tab::Head, tr("Head")), (Tab::Scene, tr("Scene"))]);
    ui.data_mut(|d| d.insert_temp(id, tab));
    // There is nothing to give this color to.
    let bare = shown.chosen(Part::Top) == Some(0);
    for part in tab.parts().iter().filter(|p| **p != Part::Accent || !bare) {
        theme::section(ui, names(*part).0);
        let picked = ui.push_id(part, |ui| if part.palette().is_empty() { shapes(ui, shown, *part, ours) } else { colors(ui, shown, *part, ours) }).inner;
        if picked.is_some() {
            avatar = picked;
        }
    }
    avatar
}

/// A round place to choose something, with a ring around the one that is chosen.
fn choice(ui: &mut Ui, side: f32, name: &str, on: bool) -> (Rect, egui::Response) {
    let (r, resp) = ui.allocate_exact_size(Vec2::splat(side), Sense::click());
    resp.widget_info(|| WidgetInfo::selected(egui::Role::RadioButton, true, on, name));
    if on {
        ui.painter().circle_stroke(r.center(), side * 0.5 - 1.5, Stroke::new(3.0, base().text));
    } else if resp.hovered() || resp.has_focus() {
        ui.painter().circle_filled(r.center(), side * 0.5, base().hover);
    }
    (r.shrink(5.0), resp.on_hover_cursor(egui::CursorIcon::PointingHand))
}

fn shapes(ui: &mut Ui, now: &Avatar, part: Part, ours: bool) -> Option<Avatar> {
    let mut picked = None;
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = Vec2::splat(4.0);
        for (i, name) in names(part).1.into_iter().enumerate() {
            let (r, resp) = choice(ui, 66.0, name, ours && now.chosen(part) == Some(i));
            let new = now.with(part, i);
            // Or glasses would hide what there is to choose.
            let sample = if part == Part::Eyes { new.with(Part::Extra, 0) } else { new.clone() };
            if ui.is_rect_visible(r) {
                sample.paint(ui, r, Mood::Still);
            }
            if resp.on_hover_text(name).clicked() {
                picked = Some(new);
            }
        }
    });
    picked
}

fn colors(ui: &mut Ui, now: &Avatar, part: Part, ours: bool) -> Option<Avatar> {
    let mut picked = None;
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = Vec2::splat(4.0);
        for i in 0..part.count() {
            let new = now.with(part, i);
            let (r, resp) = choice(ui, 44.0, &trf("Color {}", &[&(i + 1).to_string()]), ours && now.chosen(part) == Some(i));
            swatch(ui, r, new.color(part));
            if resp.clicked() {
                picked = Some(new);
            }
        }
        // Any other.
        let own = ours && now.chosen(part).is_none();
        let name = tr("Any color");
        let (r, resp) = choice(ui, 44.0, name, own);
        let mut color = now.color(part);
        if own { swatch(ui, r, color) } else { wheel(ui, r) }
        let ink = if !own || theme::contrast(color, Color32::WHITE) < 3.0 { theme::INK } else { Color32::WHITE };
        theme::paint_icon(ui, r.center(), icon::EYEDROPPER, 17.0, ink);
        let popup = egui::Popup::menu(&resp).close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside).frame(theme::menu_frame());
        popup.show(|ui| {
            ui.spacing_mut().slider_width = 220.0;
            if color_picker::color_picker_color32(ui, &mut color, color_picker::Alpha::Opaque) {
                picked = Some(now.with_color(part, color));
            }
        });
        resp.on_hover_text(name);
    });
    picked
}

fn swatch(ui: &Ui, r: Rect, color: Color32) {
    ui.painter().circle_filled(r.center(), r.width() * 0.5, color);
    // The dark ones are as dark as what is behind them.
    if theme::contrast(color, base().card) < 1.6 {
        ui.painter().circle_stroke(r.center(), r.width() * 0.5 - 0.5, Stroke::new(1.0, base().outline));
    }
}

/// All colors in a circle.
fn wheel(ui: &Ui, r: Rect) {
    const STEPS: u32 = 36;
    let mut mesh = egui::Mesh::default();
    mesh.colored_vertex(r.center(), Color32::from_gray(250));
    for i in 0..=STEPS {
        let part = i as f32 / STEPS as f32;
        let at = Vec2::angled(part * std::f32::consts::TAU) * r.width() * 0.5;
        mesh.colored_vertex(r.center() + at, egui::epaint::Hsva::new(part % 1.0, 0.6, 1.0, 1.0).into());
        if i > 0 {
            mesh.add_triangle(0, i, i + 1);
        }
    }
    ui.painter().add(mesh);
    // Its edge is rough by itself.
    ui.painter().circle_stroke(r.center(), r.width() * 0.5, Stroke::new(1.5, base().muted));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_drawing_has_a_name() {
        for part in [Tab::Body, Tab::Face, Tab::Head, Tab::Scene].into_iter().flat_map(|t| t.parts()) {
            let names = names(*part).1;
            assert_eq!(names.len(), if part.palette().is_empty() { part.count() } else { 0 }, "{part:?}");
            assert_eq!(names.iter().collect::<std::collections::HashSet<_>>().len(), names.len(), "{part:?}");
        }
    }
}
