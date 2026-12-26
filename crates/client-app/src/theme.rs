//! Colors, fonts and the small set of widgets every screen is built from.

use std::sync::Arc;

use crate::{bidi, i18n, mirror};
use egui_phosphor::regular as ph;
use eframe::egui::{
    self, text::LayoutJob, Align2, Color32, CornerRadius, FontData, FontFamily, FontId, Galley, Rect, Response, Sense, Shape, Stroke,
    Ui, Vec2, WidgetInfo, Role,
};

pub const BG: Color32 = Color32::from_rgb(17, 18, 24);
pub const PANEL: Color32 = Color32::from_rgb(23, 24, 32);
pub const CARD: Color32 = Color32::from_rgb(32, 34, 45);
pub const CARD_HOVER: Color32 = Color32::from_rgb(43, 46, 61);
pub const LINE: Color32 = Color32::from_rgb(36, 38, 50);
pub const ACCENT: Color32 = Color32::from_rgb(116, 98, 238);
pub const ACCENT_HOVER: Color32 = Color32::from_rgb(134, 118, 248);
pub const GREEN: Color32 = Color32::from_rgb(67, 209, 130);
pub const AMBER: Color32 = Color32::from_rgb(240, 180, 80);
pub const TEXT: Color32 = Color32::from_rgb(232, 233, 240);
pub const SUBTLE: Color32 = Color32::from_rgb(178, 182, 199);
pub const MUTED: Color32 = Color32::from_rgb(133, 138, 158);
pub const DANGER: Color32 = Color32::from_rgb(242, 96, 108);

/// Height of the bars at the top of the sidebar and the chat, which line up.
pub const HEADER: f32 = 54.0;

fn semibold_family() -> FontFamily {
    FontFamily::Name("semibold".into())
}
pub fn semibold(size: f32) -> FontId {
    FontId::new(size, semibold_family())
}
pub fn regular(size: f32) -> FontId {
    FontId::proportional(size)
}

/// For code.
pub fn mono(size: f32) -> FontId {
    FontId::monospace(size)
}

pub fn icons(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("icons".into()))
}

/// An icon followed by text, e.g. for buttons.
pub fn with_icon(icon: &str, text: &str, size: f32, color: Color32) -> LayoutJob {
    let mut job = LayoutJob::default();
    let format = |font| egui::TextFormat { font_id: font, color, valign: egui::Align::Center, ..Default::default() };
    job.append(icon, 0.0, format(icons(size + 2.0)));
    job.append(&bidi::apart(text), 7.0, format(regular(size)));
    job
}

/// Inter and Vazirmatn (for Persian and Arabic) are one variable font file each, used at two weights.
/// Icons come from Phosphor; other scripts (CJK, …) come from the system's own fonts.
fn fonts() -> egui::FontDefinitions {
    static INTER: &[u8] = include_bytes!("../assets/InterVariable.ttf");
    static VAZIRMATN: &[u8] = include_bytes!("../assets/Vazirmatn.ttf");
    let weight = |font: &'static [u8], w: f32| {
        Arc::new(FontData::from_static(font).tweak(egui::FontTweak {
            coords: egui::epaint::text::VariationCoords::new([(b"wght", w)]),
            ..Default::default()
        }))
    };
    let mut f = egui::FontDefinitions::default();
    f.font_data.insert("inter".into(), weight(INTER, 430.0));
    f.font_data.insert("inter-semibold".into(), weight(INTER, 620.0));
    f.font_data.insert("vazirmatn".into(), weight(VAZIRMATN, 430.0));
    f.font_data.insert("vazirmatn-semibold".into(), weight(VAZIRMATN, 620.0));
    f.families.entry(FontFamily::Proportional).or_default().splice(0..0, ["inter".into(), "vazirmatn".into()]);
    let mut bold = f.families[&FontFamily::Proportional].clone();
    bold[0] = "inter-semibold".into();
    bold[1] = "vazirmatn-semibold".into();
    f.families.insert(semibold_family(), bold);
    f.families.entry(FontFamily::Monospace).or_default().insert(1, "vazirmatn".into());
    // A family of their own: Inter has unrelated glyphs at some of the icons' code points.
    f.font_data.insert("icons".into(), Arc::new(FontData::from_static(egui_phosphor::Variant::Regular.font_bytes())));
    f.families.insert(FontFamily::Name("icons".into()), vec!["icons".into()]);
    f
}

pub fn apply(ctx: &egui::Context) {
    ctx.set_fonts(fonts());
    let mut v = egui::Visuals::dark();
    v.panel_fill = PANEL;
    v.window_fill = CARD;
    v.window_stroke = Stroke::new(1.0, CARD_HOVER);
    v.window_corner_radius = CornerRadius::same(12);
    v.menu_corner_radius = CornerRadius::same(10);
    v.extreme_bg_color = BG;
    v.faint_bg_color = CARD;
    v.override_text_color = Some(TEXT);
    v.selection.bg_fill = ACCENT.gamma_multiply(0.55);
    v.selection.stroke = Stroke::new(1.0, Color32::WHITE);
    v.slider_trailing_fill = true;
    let r = CornerRadius::same(8);
    for w in [&mut v.widgets.noninteractive, &mut v.widgets.inactive, &mut v.widgets.hovered, &mut v.widgets.active, &mut v.widgets.open] {
        w.corner_radius = r;
        w.expansion = 0.0;
    }
    v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, LINE);
    for (w, fill) in [
        (&mut v.widgets.inactive, CARD),
        (&mut v.widgets.hovered, CARD_HOVER),
        (&mut v.widgets.active, CARD_HOVER),
        (&mut v.widgets.open, CARD_HOVER),
    ] {
        w.bg_fill = fill;
        w.weak_bg_fill = fill;
        w.bg_stroke = Stroke::NONE;
    }
    ctx.set_visuals(v);
    ctx.global_style_mut(|s| {
        s.spacing.item_spacing = egui::vec2(8.0, 8.0);
        s.spacing.button_padding = egui::vec2(12.0, 6.0);
        s.spacing.interact_size.y = 32.0;
        s.spacing.slider_rail_height = 4.0;
        s.spacing.menu_margin = egui::Margin::same(6);
        s.spacing.scroll = egui::style::ScrollStyle::thin();
        s.text_styles.insert(egui::TextStyle::Body, regular(14.0));
        s.text_styles.insert(egui::TextStyle::Button, regular(14.0));
        s.text_styles.insert(egui::TextStyle::Small, regular(12.0));
        // Text reacts to the pointer only where it is worth copying (chat turns this on).
        s.interaction.selectable_labels = false;
    });
}

/// The same color, as light as it takes to read it on the background.
pub fn readable(color: Color32) -> Color32 {
    let light = |c: Color32| {
        let [r, g, b] = [c.r(), c.g(), c.b()].map(|v| (f32::from(v) / 255.0).powf(2.2));
        0.2126 * r + 0.7152 * g + 0.0722 * b
    };
    let steps = (0..=10).map(|i| color.lerp_to_gamma(Color32::WHITE, i as f32 / 10.0));
    steps.into_iter().find(|c| (light(*c) + 0.05) / (light(BG) + 0.05) >= 4.5).unwrap_or(Color32::WHITE)
}

const PALETTE: [Color32; 8] = [
    Color32::from_rgb(134, 118, 248),
    Color32::from_rgb(88, 156, 250),
    Color32::from_rgb(62, 186, 150),
    Color32::from_rgb(232, 158, 72),
    Color32::from_rgb(232, 104, 146),
    Color32::from_rgb(182, 118, 236),
    Color32::from_rgb(72, 180, 208),
    Color32::from_rgb(196, 178, 72),
];

pub fn color_for(name: &str) -> Color32 {
    let h = name.bytes().fold(5381u32, |h, b| h.wrapping_mul(33) ^ b as u32);
    PALETTE[h as usize % PALETTE.len()]
}

/// One line of text, cut with an ellipsis when wider than `width`. egui caches the result.
pub fn line(ui: &Ui, text: &str, font: FontId, color: Color32, width: f32) -> Arc<Galley> {
    let layout = |text: &str| {
        let mut job = LayoutJob::simple_singleline(bidi::apart(text).into_owned(), font.clone(), color);
        job.wrap = egui::text::TextWrapping { max_width: width.max(1.0), max_rows: 1, break_anywhere: true, ..Default::default() };
        ui.painter().layout_job(job)
    };
    let g = layout(text);
    if !g.elided || !bidi::has_rtl(text) {
        return g;
    }
    // egui would cut off the start of a word from right to left, not its end.
    let ends: Vec<usize> = text.char_indices().map(|(i, _)| i).collect();
    let cut = |n: usize| layout(&format!("{}…", text[..ends[n]].trim_end()));
    let fits = ends.partition_point(|&i| !cut(text[..i].chars().count()).elided);
    cut(fits.saturating_sub(1))
}

/// Text on up to `rows` lines, the last one cut with an ellipsis. Right-to-left text gets one line.
pub fn lines(ui: &Ui, text: &str, font: FontId, color: Color32, width: f32, rows: usize) -> Arc<Galley> {
    if bidi::has_rtl(text) {
        return line(ui, text, font, color, width);
    }
    let mut job = LayoutJob::simple(text.to_owned(), font, color, width.max(1.0));
    job.wrap.max_rows = rows;
    ui.painter().layout_job(job)
}

/// Paint one line of text, vertically centered on `left_center`. Returns its right edge.
pub fn paint_line(ui: &Ui, left_center: egui::Pos2, text: &str, font: FontId, color: Color32, width: f32) -> f32 {
    let g = line(ui, text, font, color, width);
    let rect = Align2::LEFT_CENTER.anchor_size(left_center, g.size());
    ui.painter().galley(rect.min, g, color);
    rect.right()
}

/// Round avatar with the initial, and a green ring while `speaking`.
pub fn paint_avatar(ui: &Ui, rect: Rect, name: &str, speaking: bool) {
    let p = ui.painter();
    let (c, r) = (rect.center(), rect.width() * 0.5);
    let color = color_for(name);
    p.circle_filled(c, if speaking { r - 2.5 } else { r }, color.gamma_multiply(0.9));
    if speaking {
        p.circle_stroke(c, r - 0.5, Stroke::new(2.0, GREEN));
    }
    let initial = name.chars().find(|c| c.is_alphanumeric()).map_or_else(|| "?".into(), |c| c.to_uppercase().to_string());
    p.text(c, Align2::CENTER_CENTER, initial, semibold(r * 0.95), Color32::WHITE);
}

/// The app mark: VoiceTeam's five voice bars in the shape of a V (`BrandMark` on the website).
/// Dark on white, as there on dark pages; the app icon is the other way round.
pub fn paint_logo(ui: &mut Ui, rect: Rect) {
    mirror::island(ui, true, |ui| draw_logo(ui, rect), |()| rect);
}

fn draw_logo(ui: &Ui, rect: Rect) {
    let p = ui.painter();
    let s = rect.width() / 32.0;
    let ink = Color32::from_rgb(29, 29, 31);
    p.rect_filled(rect, CornerRadius::same((9.0 * s) as u8), Color32::WHITE);
    for (x, top, bottom) in [(6.0, 9.0, 14.0), (11.0, 12.0, 19.0), (16.0, 16.0, 24.0), (21.0, 11.0, 19.0), (26.0, 7.0, 14.0)] {
        let [a, b] = [top, bottom].map(|y| rect.min + egui::vec2(x, y) * s);
        p.line_segment([a, b], Stroke::new(3.6 * s, ink));
        p.circle_filled(a, 1.8 * s, ink);
        p.circle_filled(b, 1.8 * s, ink);
    }
}

/// A checkbox with an outline: an empty one is as dark as what is behind it.
pub fn checkbox(ui: &mut Ui, on: &mut bool, text: impl Into<egui::WidgetText>) -> egui::Response {
    ui.scope(|ui| {
        let w = &mut ui.visuals_mut().widgets;
        for w in [&mut w.inactive, &mut w.hovered, &mut w.active] {
            w.bg_stroke = Stroke::new(1.0, MUTED);
        }
        ui.checkbox(on, text.into())
    })
    .inner
}

/// Square, frameless icon button. `tip` is also its name for screen readers.
pub fn icon_button(ui: &mut Ui, icon: &str, tip: &str, color: Color32) -> Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(32.0), Sense::click());
    resp.widget_info(|| WidgetInfo::labeled(Role::Button, true, tip));
    if resp.hovered() || resp.has_focus() {
        ui.painter().rect_filled(rect, CornerRadius::same(8), CARD_HOVER);
    }
    let g = ui.painter().layout_no_wrap(icon.to_owned(), icons(19.0), color);
    let mut text = egui::epaint::TextShape::new(Align2::CENTER_CENTER.anchor_size(rect.center(), g.size()).min, g, color);
    // These point somewhere: forward, back or out.
    if [ph::ARROW_LEFT, ph::PAPER_PLANE_RIGHT, ph::SIGN_OUT].contains(&icon) {
        text.underline = mirror::TURNED;
    }
    ui.painter().add(text);
    resp.on_hover_text(tip)
}

pub fn primary_button(ui: &mut Ui, text: &str, size: Vec2, enabled: bool) -> Response {
    let (rect, resp) = ui.allocate_exact_size(size, if enabled { Sense::click() } else { Sense::hover() });
    resp.widget_info(|| WidgetInfo::labeled(Role::Button, enabled, text));
    let (fill, color) = match (enabled, resp.hovered() || resp.has_focus()) {
        (false, _) => (CARD, MUTED),
        (true, false) => (ACCENT, Color32::WHITE),
        (true, true) => (ACCENT_HOVER, Color32::WHITE),
    };
    ui.painter().rect_filled(rect, CornerRadius::same(9), fill);
    ui.painter().text(rect.center(), Align2::CENTER_CENTER, text, semibold(14.5), color);
    resp
}

/// Pick one of a few options, filling the available width.
pub fn segmented<T: PartialEq + Copy>(ui: &mut Ui, value: &mut T, options: &[(T, &str)]) {
    let (rect, all) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 34.0), Sense::hover());
    ui.painter().rect_filled(rect, CornerRadius::same(9), BG);
    let w = (rect.width() - 6.0) / options.len() as f32;
    for (i, (v, text)) in options.iter().enumerate() {
        let seg = Rect::from_min_size(rect.min + egui::vec2(3.0 + w * i as f32, 3.0), egui::vec2(w, rect.height() - 6.0));
        let resp = ui.interact(seg, all.id.with(i), Sense::click());
        let on = *value == *v;
        resp.widget_info(|| WidgetInfo::selected(Role::RadioButton, true, on, *text));
        if on {
            ui.painter().rect_filled(seg, CornerRadius::same(7), CARD_HOVER);
        }
        let color = if on || resp.hovered() { TEXT } else { MUTED };
        ui.painter().text(seg.center(), Align2::CENTER_CENTER, *text, if on { semibold(13.0) } else { regular(13.0) }, color);
        if resp.clicked() {
            *value = *v;
        }
    }
}

/// Large icon with a title and a hint, for places with nothing to show yet.
pub fn empty_state(ui: &mut Ui, icon: &str, title: &str, hint: &str) {
    let c = ui.available_rect_before_wrap().center();
    let p = ui.painter();
    p.circle_filled(c - egui::vec2(0.0, 44.0), 32.0, PANEL);
    p.text(c - egui::vec2(0.0, 44.0), Align2::CENTER_CENTER, icon, icons(30.0), MUTED);
    p.text(c + egui::vec2(0.0, 10.0), Align2::CENTER_CENTER, title, semibold(16.0), TEXT);
    p.text(c + egui::vec2(0.0, 34.0), Align2::CENTER_CENTER, hint, regular(13.5), MUTED);
}

/// Colored strip with an icon, for problems and notices.
pub fn notice(ui: &mut Ui, icon: &str, text: &str, color: Color32) -> Response {
    egui::Frame::new()
        .fill(color.gamma_multiply(0.12))
        .corner_radius(CornerRadius::same(9))
        .inner_margin(egui::Margin::symmetric(10, 8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_top(|ui| {
                ui.label(egui::RichText::new(icon).font(icons(16.0)).color(color));
                ui.add_space(6.0);
                ui.add(egui::Label::new(egui::RichText::new(text).size(12.5).color(SUBTLE)).wrap());
            });
        })
        .response
}

pub fn hline(ui: &Ui, x: egui::Rangef, y: f32) {
    ui.painter().add(Shape::hline(x, y, Stroke::new(1.0, LINE)));
}

/// Rounded text field with an icon in front.
pub fn icon_field(ui: &mut Ui, icon: &str, text: &mut String, hint: &str, password: bool) -> Response {
    egui::Frame::new()
        .fill(ui.visuals().widgets.inactive.bg_fill)
        .corner_radius(CornerRadius::same(9))
        .inner_margin(egui::Margin::symmetric(10, 2))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new(icon).font(icons(16.0)).color(MUTED));
                text_box(ui, None, text, password, |edit| {
                    edit.hint_text(egui::RichText::new(hint).color(MUTED))
                        .password(password)
                        .desired_width(f32::INFINITY)
                        .margin(egui::vec2(2.0, 0.0))
                        .min_size(egui::vec2(0.0, 30.0))
                        .align(Align2::LEFT_CENTER)
                        .frame(egui::Frame::NONE)
                })
            })
            .inner
        })
        .inner
}

/// A text box of one line. A `password` shows dots, which have no direction.
pub fn text_box(
    ui: &mut Ui,
    id: Option<egui::Id>,
    text: &mut String,
    password: bool,
    build: impl FnOnce(egui::TextEdit<'_>) -> egui::TextEdit<'_>,
) -> Response {
    if !password {
        return bidi::edit(ui, id, text, build);
    }
    let empty = text.is_empty();
    let mut edit = build(egui::TextEdit::singleline(text)).password(true);
    if let Some(id) = id {
        edit = edit.id(id);
    }
    if i18n::rtl() {
        edit = edit.align(Align2::RIGHT_CENTER);
    }
    mirror::island(ui, !empty, |ui| ui.add(edit), |r| r.rect)
}

/// Around menus and dialogs.
pub fn menu_frame() -> egui::Frame {
    egui::Frame::new().fill(CARD).stroke(Stroke::new(1.0, CARD_HOVER)).corner_radius(CornerRadius::same(12)).inner_margin(14.0)
}

/// Small heading above a group of things.
pub fn section(ui: &mut Ui, text: &str) {
    ui.add_space(4.0);
    ui.label(egui::RichText::new(text).font(semibold(12.0)).color(MUTED));
}
