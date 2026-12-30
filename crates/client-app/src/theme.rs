//! Colors, fonts and the small set of widgets every screen is built from.

use std::{cell::Cell, sync::Arc};

use crate::{bidi, i18n, mirror};
use egui_phosphor::regular as ph;
use serde::{Deserialize, Serialize};
use eframe::egui::{
    self, text::LayoutJob, Align2, Color32, CornerRadius, FontData, FontFamily, FontId, Galley, Rect, Response, Sense, Shape, Stroke,
    Ui, Vec2, WidgetInfo, Role,
};

// One rule: orange is where we are, grey is everywhere else. What is chosen, or is the main thing to do, has the
// color of the text; green, yellow and red only ever tell a state, and never without a sign or a word. Text has a
// contrast of at least 4.5 on every surface (a test looks after that).

/// On [`CORAL`] and white.
pub const INK: Color32 = hex(0x1d1210);
/// Behind the light text of [`NIGHT`], whatever the look.
const DANGER_DEEP: Color32 = hex(0x9c2436);

/// Of the corners of most things. Whatever is not much higher than a button is round at its ends with that.
pub const ROUND: u8 = 18;
/// Of the large surfaces that a screen is made of.
pub const SURFACE: u8 = 28;
/// Round ends, however high it is.
pub const PILL: u8 = 255;

/// Height of the bar at the top of a docked panel.
pub const HEADER: f32 = 54.0;

/// The colors of a surface and of what lies on it. A part of the screen puts one on with [`Skin::wear`], and
/// the widgets in it ask for it with [`skin`]. Everything else, with all menus and dialogs, has [`base`].
#[derive(Debug)]
pub struct Skin {
    pub bg: Color32,
    pub panel: Color32,
    pub card: Color32,
    pub hover: Color32,
    pub pressed: Color32,
    pub line: Color32,
    pub outline: Color32,
    /// What is chosen or can be done.
    pub accent: Color32,
    /// Behind text that is marked.
    pub marked: Color32,
    pub green: Color32,
    pub amber: Color32,
    pub danger: Color32,
    pub text: Color32,
    pub subtle: Color32,
    pub muted: Color32,
}

const fn hex(c: u32) -> Color32 {
    Color32::from_rgb((c >> 16) as u8, (c >> 8) as u8, c as u8)
}

/// Behind everything, in the dark.
pub static NIGHT: Skin = Skin {
    bg: hex(0x1b1b1d),
    panel: hex(0x28282b),
    card: hex(0x333337),
    hover: hex(0x3f3f44),
    pressed: hex(0x242427),
    line: hex(0x3a3a3f),
    outline: hex(0x8c8c92),
    // The orange of `CORAL`, light enough to be read on grey.
    accent: hex(0xff8a6b),
    marked: hex(0x7a2e1a),
    green: hex(0x7fd6a6),
    amber: hex(0xf2c265),
    danger: hex(0xff96a4),
    text: hex(0xf2f2f3),
    subtle: hex(0xd4d4d8),
    muted: hex(0xb3b3b8),
};

/// The same in the light: white surfaces on grey.
pub static DAY: Skin = Skin {
    bg: hex(0xe9e9ed),
    panel: hex(0xffffff),
    card: hex(0xe7e7eb),
    hover: hex(0xdadadf),
    pressed: hex(0xd0d0d6),
    line: hex(0xdcdce1),
    outline: hex(0x75757c),
    accent: hex(0x9c2f0e),
    marked: hex(0xffcdbb),
    green: hex(0x0b6238),
    amber: hex(0x704600),
    danger: hex(0xa81230),
    text: hex(0x1b1b1d),
    subtle: hex(0x39393e),
    muted: hex(0x535359),
};

/// A surface on the usual one, like that of the chat: what is in it looks sunk in, not raised.
static NIGHT_SLATE: Skin = Skin { bg: NIGHT.panel, panel: NIGHT.bg, ..NIGHT };
static DAY_SLATE: Skin = Skin { bg: DAY.panel, panel: DAY.bg, ..DAY };

/// What the sheet of a phone has on: in the light what lies on the usual one would hardly be seen.
pub fn sheet() -> &'static Skin {
    if LIGHT.get() { &DAY_SLATE } else { &NIGHT }
}

/// What the user chose.
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Look {
    #[default]
    Dark,
    Light,
    /// As the computer or phone.
    System,
}

thread_local! {
    /// Only one thread draws.
    static LIGHT: Cell<bool> = const { Cell::new(false) };
}

/// The usual one.
pub fn base() -> &'static Skin {
    if LIGHT.get() { &DAY } else { &NIGHT }
}

pub fn slate() -> &'static Skin {
    if LIGHT.get() { &DAY_SLATE } else { &NIGHT_SLATE }
}

/// The orange of what is filled with it, like a switch that is on. [`Skin::accent`] is for text and signs.
pub fn lit() -> Color32 {
    if LIGHT.get() { CORAL.bg } else { NIGHT.accent }
}

/// To be called before every frame: the user may choose another look, and the system may change its own.
pub fn follow(ctx: &egui::Context, look: Look) {
    let (wanted, light) = match look {
        Look::Dark => (egui::ThemePreference::Dark, false),
        Look::Light => (egui::ThemePreference::Light, true),
        Look::System => (egui::ThemePreference::System, ctx.system_theme() == Some(egui::Theme::Light)),
    };
    // The frame of the window goes along.
    if ctx.options(|o| o.theme_preference) != wanted {
        ctx.set_theme(wanted);
        ctx.request_repaint();
    }
    if LIGHT.replace(light) != light {
        dress(ctx);
        ctx.request_repaint();
    }
}

/// The colors of what is drawn from now on. egui has a set for the dark and one for the light: both are ours.
fn dress(ctx: &egui::Context) {
    let v = visuals(base());
    ctx.all_styles_mut(|s| s.visuals = v.clone());
}

/// Where we are: our channel, and on the first screen ourselves. All that lies on it is dark.
pub static CORAL: Skin = Skin {
    bg: hex(0xff6a45),
    panel: hex(0xe45f3f),
    card: hex(0xe45f3e),
    hover: hex(0xdb5b3c),
    pressed: hex(0xd8593b),
    line: hex(0xe45f3f),
    outline: hex(0x4a2118),
    accent: INK,
    marked: hex(0xffd9cc),
    green: INK,
    amber: INK,
    danger: INK,
    text: INK,
    subtle: INK,
    muted: INK,
};

impl Skin {
    /// Everything that is drawn in `ui` from now on lies on this.
    pub fn wear(&self, ui: &mut Ui) {
        *ui.visuals_mut() = visuals(self);
    }
}

/// What a part of the screen has on.
pub fn skin(ui: &Ui) -> &'static Skin {
    let fill = ui.visuals().panel_fill;
    [slate(), &CORAL].into_iter().find(|s| s.panel == fill).unwrap_or(base())
}

fn semibold_family() -> FontFamily {
    FontFamily::Name("semibold".into())
}
pub fn semibold(size: f32) -> FontId {
    FontId::new(size, semibold_family())
}

fn display_family() -> FontFamily {
    FontFamily::Name("display".into())
}

/// For the few large words of a screen.
pub fn display(size: f32) -> FontId {
    FontId::new(size, display_family())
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

/// Inter and Vazirmatn (for Persian and Arabic) are one variable font file each, used at three weights.
/// Icons come from Phosphor; other scripts (CJK, …) come from the system's own fonts.
fn fonts() -> egui::FontDefinitions {
    static INTER: &[u8] = include_bytes!("../assets/InterVariable.ttf");
    static VAZIRMATN: &[u8] = include_bytes!("../assets/Vazirmatn.ttf");
    let tweaked = |font: &'static [u8], coords| Arc::new(FontData::from_static(font).tweak(egui::FontTweak { coords, ..Default::default() }));
    let weight = |font: &'static [u8], w: f32| tweaked(font, egui::epaint::text::VariationCoords::new([(b"wght", w)]));
    let mut f = egui::FontDefinitions::default();
    f.font_data.insert("inter".into(), weight(INTER, 430.0));
    f.font_data.insert("inter-semibold".into(), weight(INTER, 620.0));
    f.font_data.insert("vazirmatn".into(), weight(VAZIRMATN, 430.0));
    f.font_data.insert("vazirmatn-semibold".into(), weight(VAZIRMATN, 620.0));
    f.families.entry(FontFamily::Proportional).or_default().splice(0..0, ["inter".into(), "vazirmatn".into()]);
    let mut bold = f.families[&FontFamily::Proportional].clone();
    bold[0] = "inter-semibold".into();
    bold[1] = "vazirmatn-semibold".into();
    f.families.insert(semibold_family(), bold.clone());
    // Inter has other letters for large sizes.
    f.font_data.insert("inter-display".into(), tweaked(INTER, egui::epaint::text::VariationCoords::new([(b"wght", 720.0), (b"opsz", 32.0)])));
    f.font_data.insert("vazirmatn-display".into(), weight(VAZIRMATN, 720.0));
    bold[0] = "inter-display".into();
    bold[1] = "vazirmatn-display".into();
    f.families.insert(display_family(), bold);
    f.families.entry(FontFamily::Monospace).or_default().insert(1, "vazirmatn".into());
    // A family of their own: Inter has unrelated glyphs at some of the icons' code points.
    f.font_data.insert("icons".into(), Arc::new(FontData::from_static(egui_phosphor::Variant::Regular.font_bytes())));
    f.families.insert(FontFamily::Name("icons".into()), vec!["icons".into()]);
    f
}

fn visuals(c: &Skin) -> egui::Visuals {
    let mut v = if LIGHT.get() { egui::Visuals::light() } else { egui::Visuals::dark() };
    v.panel_fill = c.panel;
    v.window_fill = c.panel;
    v.window_stroke = Stroke::new(1.0, c.line);
    v.window_corner_radius = CornerRadius::same(ROUND);
    v.menu_corner_radius = CornerRadius::same(ROUND);
    v.extreme_bg_color = c.bg;
    v.faint_bg_color = c.card;
    v.override_text_color = Some(c.text);
    v.selection.bg_fill = c.marked;
    v.selection.stroke = Stroke::new(1.0, c.text);
    v.handle_shape = egui::style::HandleShape::Circle;
    v.slider_trailing_fill = true;
    v.text_cursor.stroke = Stroke::new(2.0, c.text);
    // Round at the ends up to the height of a large button.
    let r = CornerRadius::same(22);
    for w in [&mut v.widgets.noninteractive, &mut v.widgets.inactive, &mut v.widgets.hovered, &mut v.widgets.active, &mut v.widgets.open] {
        w.corner_radius = r;
        w.expansion = 0.0;
    }
    v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, c.line);
    for (w, fill) in [(&mut v.widgets.inactive, c.card), (&mut v.widgets.hovered, c.hover), (&mut v.widgets.active, c.pressed), (&mut v.widgets.open, c.hover)] {
        w.bg_fill = fill;
        w.weak_bg_fill = fill;
        w.bg_stroke = Stroke::NONE;
    }
    v
}

pub fn apply(ctx: &egui::Context) {
    ctx.set_fonts(fonts());
    ctx.set_theme(egui::Theme::Dark);
    dress(ctx);
    ctx.all_styles_mut(|s| {
        s.spacing.item_spacing = egui::vec2(8.0, 8.0);
        s.spacing.button_padding = egui::vec2(12.0, 6.0);
        s.spacing.interact_size.y = 32.0;
        s.spacing.slider_rail_height = 4.0;
        s.spacing.menu_margin = egui::Margin::same(6);
        // The bar shows while the pointer is over what it scrolls.
        s.spacing.scroll = egui::style::ScrollStyle { dormant_background_opacity: 0.0, dormant_handle_opacity: 0.0, active_background_opacity: 0.0, ..egui::style::ScrollStyle::thin() };
        s.text_styles.insert(egui::TextStyle::Body, regular(14.0));
        s.text_styles.insert(egui::TextStyle::Button, regular(14.0));
        s.text_styles.insert(egui::TextStyle::Small, regular(12.0));
        // Text reacts to the pointer only where it is worth copying (chat turns this on).
        s.interaction.selectable_labels = false;
    });
}

fn light(c: Color32) -> f32 {
    let [r, g, b] = [c.r(), c.g(), c.b()].map(|v| f32::from(v) / 255.0).map(|v| if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) });
    0.2126 * r + 0.7152 * g + 0.0722 * b
}

pub fn contrast(a: Color32, b: Color32) -> f32 {
    let (a, b) = (light(a) + 0.05, light(b) + 0.05);
    a.max(b) / a.min(b)
}

/// The same color, as far from that of the surface as it takes to read it there.
pub fn readable(color: Color32, on: &Skin) -> Color32 {
    let steps = (0..=10).map(|i| color.lerp_to_gamma(on.text, i as f32 / 10.0));
    steps.into_iter().find(|c| contrast(*c, on.bg) >= 4.5).unwrap_or(on.text)
}

pub fn hash(name: &str) -> u32 {
    name.bytes().fold(5381u32, |h, b| h.wrapping_mul(33) ^ b as u32)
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

/// How somebody's face looks.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Voice {
    /// Nothing can come from them now: the eyes are shut.
    Off,
    Quiet,
    /// The mouth is open, and moves.
    Talking,
}

/// The parts of a face, on one that is 58 wide. Everybody has a slightly different one.
struct Features {
    /// Half of what is between the eyes, how high they are, and half the width of the mouth.
    apart: f32,
    eyes: f32,
    mouth: f32,
}

impl Features {
    fn of(name: &str) -> Self {
        let h = hash(name).wrapping_mul(0x9E37_79B1);
        Self { apart: 8.0 + (h >> 28 & 3) as f32, eyes: 22.0 + (h >> 24 & 3) as f32, mouth: 5.0 + (h >> 20 & 3) as f32 }
    }
}

/// The face of somebody without a picture. `rect` is a square.
pub fn paint_face(ui: &Ui, rect: Rect, name: &str, voice: Voice) {
    let on = skin(ui);
    let orange = std::ptr::eq(on, &CORAL);
    let (fill, ink) = match voice {
        Voice::Off if orange => (hex(0xff9579), INK),
        Voice::Off => (hex(0x808087), INK),
        Voice::Quiet if orange => (Color32::WHITE, INK),
        Voice::Quiet => (if LIGHT.get() { hex(0xc6c6cd) } else { hex(0xdcdcdf) }, INK),
        Voice::Talking if orange => (INK, Color32::WHITE),
        Voice::Talking => (CORAL.bg, INK),
    };
    let p = ui.painter();
    let s = rect.width() / 58.0;
    let at = |x: f32, y: f32| rect.min + egui::vec2(x, y) * s;
    p.circle_filled(rect.center(), rect.width() * 0.5, fill);
    // A line with round ends, from side to side or up and down.
    let dash = |x: f32, y: f32, w: f32, h: f32| p.rect_filled(Rect::from_center_size(at(x, y), egui::vec2(w, h) * s), CornerRadius::same(PILL), ink);
    let f = Features::of(name);
    if voice == Voice::Off {
        dash(20.0, 26.0, 11.0, 5.0);
        dash(38.0, 26.0, 11.0, 5.0);
        dash(29.0, 39.0, 11.0, 3.0);
        return;
    }
    dash(29.0 - f.apart, f.eyes + 1.5, 5.0, 8.0);
    dash(29.0 + f.apart, f.eyes + 1.5, 5.0, 8.0);
    if voice == Voice::Quiet {
        smile(p, at(29.0, 37.0), f.mouth * s, 3.0 * s, ink);
        return;
    }
    let open = 0.4 + 0.6 * mouth(ui, name);
    let edge = (0..=12).map(|i| std::f32::consts::PI * i as f32 / 12.0).map(|a| at(29.0 + 8.5 * a.cos(), 34.0 + 9.5 * open * a.sin()));
    p.add(Shape::convex_polygon(edge.collect(), ink, Stroke::NONE));
}

/// How far the mouth of somebody who talks is open now, from 0 to 1.
pub fn mouth(ui: &Ui, name: &str) -> f32 {
    moving(ui).map_or(1.0, |t| 0.5 + 0.5 * (t * 11.0 + f64::from(hash(name) % 7)).sin() as f32)
}

/// From its left end over its middle to the right one, `half` as wide.
fn smile(p: &egui::Painter, top: egui::Pos2, half: f32, wide: f32, ink: Color32) {
    let ends = [top - egui::vec2(half, 0.0), top + egui::vec2(half, 0.0)];
    let points = [ends[0], top + egui::vec2(0.0, half), ends[1]];
    p.add(egui::epaint::QuadraticBezierShape::from_points_stroke(points, false, Color32::TRANSPARENT, Stroke::new(wide, ink)));
    ends.into_iter().for_each(|e| _ = p.circle_filled(e, wide * 0.5, ink));
}

/// The orange top of a phone's screen: `rect`, what is above it behind the status bar, and what the round corners of
/// the sheet below leave free.
pub fn paint_top(ui: &Ui, rect: Rect) {
    let window = ui.ctx().viewport_rect();
    let whole = Rect::from_min_max(egui::pos2(window.left(), window.top().min(rect.top())), egui::pos2(window.right(), rect.bottom() + f32::from(SURFACE)));
    ui.painter().with_clip_rect(whole).rect_filled(whole, 0, CORAL.bg);
}

/// Our own face, large, on the first screen. It blinks now and then.
pub fn paint_large_face(ui: &Ui, rect: Rect) {
    let p = ui.painter();
    let s = rect.width() / 58.0;
    let at = |x: f32, y: f32| rect.min + egui::vec2(x, y) * s;
    p.circle_filled(rect.center(), rect.width() * 0.5, Color32::WHITE);
    let shut = blinks(ui);
    for x in [21.0, 37.0] {
        p.rect_filled(Rect::from_center_size(at(x, 20.7), egui::vec2(4.4, if shut { 1.6 } else { 7.9 }) * s), CornerRadius::same(PILL), INK);
    }
    smile(p, at(29.0, 30.0), 6.0 * s, 2.6 * s, INK);
}

/// Whether the eyes are shut now. Two frames every few seconds, and none in a window that is not in use.
pub fn blinks(ui: &Ui) -> bool {
    const EVERY: f64 = 6.0;
    const SHUT: f64 = 0.14;
    let (focused, time) = ui.input(|i| (i.focused, i.time));
    if !focused {
        return false;
    }
    let left = EVERY - time % EVERY;
    let shut = left <= SHUT;
    ui.ctx().request_repaint_after(std::time::Duration::from_secs_f64(if shut { left } else { left - SHUT } + 0.005));
    shut
}

/// The time for something that moves on the screen, a dozen times a second: enough for a mouth. In a window that
/// is not in use, like behind a game, everything stands still and costs nothing.
fn moving(ui: &Ui) -> Option<f64> {
    let (focused, time) = ui.input(|i| (i.focused, i.time));
    focused.then(|| ui.ctx().request_repaint_after(std::time::Duration::from_millis(80)))?;
    Some(time)
}

/// A flat button with a word on it, and maybe an icon in front of or above that.
pub struct Block<'a> {
    pub icon: Option<&'a str>,
    /// Empty: only the icon.
    pub text: &'a str,
    /// For screen readers, and shown under the pointer when there is only an icon.
    pub name: &'a str,
    pub fill: Color32,
    pub ink: Color32,
    pub size: f32,
}

impl Block<'_> {
    const GAP: f32 = 8.0;
    const ICON: f32 = 20.0;

    /// How wide it is without the space on both sides.
    pub fn width(&self, ui: &Ui) -> f32 {
        let text = if self.text.is_empty() { 0.0 } else { line(ui, self.text, semibold(self.size), self.ink, f32::INFINITY).size().x };
        let icon = if self.icon.is_some() { Self::ICON } else { 0.0 };
        text + icon + if text > 0.0 && icon > 0.0 { Self::GAP } else { 0.0 }
    }

    pub fn show(&self, ui: &Ui, rect: Rect, id: egui::Id) -> Response {
        let resp = ui.interact(rect, id, Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
        resp.widget_info(|| WidgetInfo::labeled(Role::Button, true, self.name));
        let over = if resp.is_pointer_button_down_on() { 0.2 } else if resp.hovered() { 0.1 } else { 0.0 };
        self.paint(ui, rect, over);
        if self.name == self.text { resp } else { resp.on_hover_text(self.name) }
    }

    /// The same, but there is nothing to click.
    pub fn label(&self, ui: &Ui, rect: Rect, id: egui::Id) {
        ui.interact(rect, id, Sense::hover()).widget_info(|| WidgetInfo::labeled(Role::Label, true, self.name));
        self.paint(ui, rect, 0.0);
    }

    fn paint(&self, ui: &Ui, rect: Rect, over: f32) {
        ui.painter().rect_filled(rect, CornerRadius::same(PILL), self.fill.lerp_to_gamma(self.ink, over));
        self.inside(ui, rect);
    }

    /// With an arrow at its end, `wide` of `rect`, that is a button of its own called `more`. Returns both.
    pub fn split(&self, ui: &Ui, rect: Rect, wide: f32, more: &str, id: egui::Id) -> (Response, Response) {
        let (main, arrow) = rect.split_left_right_at_x(rect.right() - wide);
        let round = CornerRadius::same(PILL);
        ui.painter().rect_filled(rect, round, self.fill);
        let part = |r: Rect, id, name: &str| {
            let resp = ui.interact(r, id, Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
            resp.widget_info(|| WidgetInfo::labeled(Role::Button, true, name));
            let over = if resp.is_pointer_button_down_on() { 0.2 } else if resp.hovered() { 0.1 } else { 0.0 };
            if over > 0.0 {
                // So much of the whole shape, since a narrow part alone can't be as round.
                ui.painter().with_clip_rect(r.intersect(ui.clip_rect())).rect_filled(rect, round, self.fill.lerp_to_gamma(self.ink, over));
            }
            resp
        };
        let first = part(main, id, self.name);
        let second = part(arrow, id.with("more"), more);
        ui.painter().vline(arrow.left(), arrow.shrink2(egui::vec2(0.0, rect.height() * 0.28)).y_range(), Stroke::new(1.0, self.ink.gamma_multiply(0.3)));
        paint_icon(ui, arrow.center() - egui::vec2(wide * 0.06, 0.0), ph::CARET_DOWN, 15.0, self.ink);
        self.inside(ui, main);
        (if self.name == self.text { first } else { first.on_hover_text(self.name) }, second.on_hover_text(more))
    }

    fn inside(&self, ui: &Ui, rect: Rect) {
        let p = ui.painter();
        let icon = |center| _ = self.icon.map(|i| paint_icon(ui, center, i, Self::ICON, self.ink));
        let c = rect.center();
        if self.text.is_empty() {
            icon(c);
        } else {
            let before = if self.icon.is_some() { Self::ICON + Self::GAP } else { 0.0 };
            let g = line(ui, self.text, semibold(self.size), self.ink, rect.width() - before - 8.0);
            let left = c.x - (before + g.size().x) * 0.5;
            icon(egui::pos2(left + Self::ICON * 0.5, c.y));
            p.galley(egui::pos2(left + before, c.y - g.size().y * 0.5), g, self.ink);
        }
    }
}

/// These icons point somewhere: forward, back or out.
const POINTS: [&str; 5] = [ph::ARROW_LEFT, ph::ARROW_RIGHT, ph::PAPER_PLANE_RIGHT, ph::SIGN_OUT, ph::CARET_RIGHT];

/// The app mark: VoiceTeam's five voice bars in the shape of a V (`BrandMark` on the website).
pub fn paint_logo(ui: &mut Ui, rect: Rect) {
    mirror::island(ui, true, |ui| draw_logo(ui, rect), |()| rect);
}

fn draw_logo(ui: &Ui, rect: Rect) {
    let p = ui.painter();
    let s = rect.width() / 32.0;
    let ink = skin(ui).text;
    for (x, top, bottom) in [(6.0, 9.0, 14.0), (11.0, 12.0, 19.0), (16.0, 16.0, 24.0), (21.0, 11.0, 19.0), (26.0, 7.0, 14.0)] {
        let [a, b] = [top, bottom].map(|y| rect.min + egui::vec2(x, y) * s);
        p.line_segment([a, b], Stroke::new(3.6 * s, ink));
        p.circle_filled(a, 1.8 * s, ink);
        p.circle_filled(b, 1.8 * s, ink);
    }
}

/// A checkbox with its text, which can be pressed too.
pub fn checkbox(ui: &mut Ui, on: &mut bool, text: impl Into<egui::WidgetText>) -> Response {
    const GAP: f32 = 10.0;
    let text = text.into().into_galley(ui, None, (ui.available_width() - TICK - GAP).max(20.0), egui::TextStyle::Button);
    let size = egui::vec2(TICK + GAP + text.size().x, text.size().y.max(ui.spacing().interact_size.y));
    let (r, mut resp) = ui.allocate_exact_size(size, Sense::click());
    ticked(&mut resp, on, text.text());
    tick(ui, egui::pos2(r.left() + TICK * 0.5, r.center().y), *on, &resp);
    ui.painter().galley(egui::pos2(r.left() + TICK + GAP, r.center().y - text.size().y * 0.5), text, skin(ui).text);
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// The same as wide as there is room, with what it does below. For one among boxes to type in.
pub fn checkbox_row(ui: &mut Ui, on: &mut bool, text: &str, about: &str) -> Response {
    const SIDE: f32 = 16.0;
    let c = skin(ui);
    let width = ui.available_width();
    let x = SIDE + TICK + 12.0;
    let galley = |text: &str, font, color| ui.painter().layout(bidi::apart(text).into_owned(), font, color, width - x - SIDE);
    let (name, about) = (galley(text, regular(14.0), c.text), galley(about, regular(12.5), c.muted));
    let high = name.size().y + 3.0 + about.size().y;
    let (r, mut resp) = ui.allocate_exact_size(egui::vec2(width, high + 22.0), Sense::click());
    ticked(&mut resp, on, text);
    let over = if resp.is_pointer_button_down_on() { c.pressed } else if resp.hovered() { c.card } else { c.bg };
    ui.painter().rect_filled(r, CornerRadius::same(ROUND), over);
    tick(ui, egui::pos2(r.left() + SIDE + TICK * 0.5, r.center().y), *on, &resp);
    let below = r.top() + 11.0 + name.size().y + 3.0;
    ui.painter().galley(egui::pos2(r.left() + x, r.top() + 11.0), name, c.text);
    ui.painter().galley(egui::pos2(r.left() + x, below), about, c.muted);
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

fn ticked(resp: &mut Response, on: &mut bool, name: &str) {
    if resp.clicked() {
        *on = !*on;
        resp.mark_changed();
    }
    resp.widget_info(|| WidgetInfo::selected(Role::CheckBox, resp.enabled(), *on, name));
}

/// The side of the box of a checkbox.
const TICK: f32 = 22.0;

/// The box: with an outline while it is empty, as it is as dark as what is behind it then, and filled when it is on.
fn tick(ui: &Ui, center: egui::Pos2, on: bool, resp: &Response) {
    let c = skin(ui);
    let p = ui.painter();
    let t = ui.ctx().animate_bool_responsive(resp.id.with("tick"), on);
    let square = Rect::from_center_size(center, Vec2::splat(TICK));
    let edge = if resp.hovered() { c.text } else { c.muted };
    p.rect_stroke(square, CornerRadius::same(7), Stroke::new(1.5, edge), egui::StrokeKind::Inside);
    if t <= 0.0 {
        return;
    }
    // It grows out of the middle, and then the mark is drawn from its short end.
    p.rect_filled(Rect::from_center_size(center, Vec2::splat(TICK * (0.5 + 0.5 * t))), CornerRadius::same(7), c.text.gamma_multiply(t));
    if t > 0.4 {
        let [from, turn, to] = [(-5.0, 0.2), (-1.5, 3.7), (5.0, -3.5)].map(|(x, y)| center + egui::vec2(x, y));
        // Of three points: `mirror` knows it by that.
        p.add(Shape::line(vec![from, turn, turn.lerp(to, (t - 0.4) / 0.6)], Stroke::new(2.4, c.bg)));
    }
}

/// Around what the keyboard is on, whatever it is. The pointer never puts it there, and a box to type in has an
/// edge of its own. To be called once, after everything else.
pub fn focus_ring(ctx: &egui::Context) {
    let Some(resp) = ctx.memory(|m| m.focused()).filter(|_| !ctx.text_edit_focused()).and_then(|id| ctx.read_response(id)) else { return };
    let paint = ctx.layer_painter(resp.layer_id);
    // In two colors: one of them can be seen, whatever is behind it.
    let rect = resp.rect.intersect(resp.interact_rect);
    let round = CornerRadius::same(24);
    paint.rect_stroke(rect, round, Stroke::new(4.0, NIGHT.bg), egui::StrokeKind::Inside);
    paint.rect_stroke(rect, round, Stroke::new(2.0, Color32::WHITE), egui::StrokeKind::Inside);
}

/// The edge of a box to type in: only for the one that has the cursor, or where something is wrong.
pub fn field_edge(ui: &Ui, rect: Rect, focus: bool, wrong: bool) {
    let c = skin(ui);
    let stroke = if wrong { Stroke::new(1.5, c.danger) } else if focus { Stroke::new(2.0, c.text) } else { return };
    ui.painter().rect_stroke(rect, CornerRadius::same(ROUND), stroke, egui::StrokeKind::Inside);
}

/// A slider that can be seen on any surface.
pub fn slider(ui: &mut Ui, value: &mut f32, range: std::ops::RangeInclusive<f32>, step: f64) -> Response {
    let c = skin(ui);
    ui.scope(|ui| {
        let v = ui.visuals_mut();
        v.widgets.inactive.bg_fill = c.outline;
        // On orange that is dark.
        let filled = if std::ptr::eq(c, &CORAL) { c.accent } else { lit() };
        v.selection.bg_fill = filled;
        // Or its colored part goes further than the handle, by as much as this.
        v.widgets.inactive.corner_radius = CornerRadius::same(2);
        ui.spacing_mut().interact_size.y = 24.0;
        let (from, to) = (*range.start(), *range.end());
        // egui calls it a change when it brings a value to a step by itself. So that `changed()` means somebody
        // moved it, that happens before.
        if step > 0.0 {
            let step = step as f32;
            *value = (from + ((*value - from) / step).round() * step).clamp(from, to);
        }
        let r = ui.add(egui::Slider::new(&mut *value, range).step_by(step).show_value(false));
        // Its handle has the color of the rail. Ours lies on top, in the same place.
        let round = r.rect.height() / 2.5;
        let x = egui::lerp(r.rect.x_range().shrink(round), ((*value - from) / (to - from)).clamp(0.0, 1.0));
        let edge = if r.hovered() || r.dragged() { Stroke::new(3.0, filled) } else { Stroke::NONE };
        ui.painter().circle(egui::pos2(x, r.rect.center().y), round, c.text, edge);
        r
    })
    .inner
}

/// An icon, which turns around with the screen if it points somewhere.
pub fn paint_icon(ui: &Ui, center: egui::Pos2, icon: &str, size: f32, color: Color32) {
    let g = ui.painter().layout_no_wrap(icon.to_owned(), icons(size), color);
    let mut shape = egui::epaint::TextShape::new(Align2::CENTER_CENTER.anchor_size(center, g.size()).min, g, color);
    if POINTS.contains(&icon) {
        shape.underline = mirror::TURNED;
    }
    ui.painter().add(shape);
}

/// Frameless icon button. `tip` is also its name for screen readers.
pub fn icon_button(ui: &mut Ui, icon: &str, tip: &str, color: Color32) -> Response {
    let c = skin(ui);
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(32.0), Sense::click());
    resp.widget_info(|| WidgetInfo::labeled(Role::Button, true, tip));
    if resp.hovered() || resp.has_focus() {
        ui.painter().rect_filled(rect, CornerRadius::same(ROUND), if resp.is_pointer_button_down_on() { c.pressed } else { c.hover });
    }
    // Leaving looks like what it is before it is clicked.
    let color = if icon == ph::SIGN_OUT && resp.hovered() { c.danger } else { color };
    paint_icon(ui, rect.center(), icon, 19.0, color);
    resp.on_hover_text(tip)
}

pub fn primary_button(ui: &mut Ui, text: &str, size: Vec2, enabled: bool) -> Response {
    let c = skin(ui);
    let (rect, resp) = ui.allocate_exact_size(size, if enabled { Sense::click() } else { Sense::hover() });
    resp.widget_info(|| WidgetInfo::labeled(Role::Button, enabled, text));
    let (fill, color) = if enabled { (c.text, c.bg) } else { (c.card, c.muted) };
    // As on a `Block`.
    let over = if !enabled { 0.0 } else if resp.is_pointer_button_down_on() { 0.2 } else if resp.hovered() { 0.1 } else { 0.0 };
    ui.painter().rect_filled(rect, CornerRadius::same(PILL), fill.lerp_to_gamma(color, over));
    let g = line(ui, text, semibold(15.0), color, rect.width() - 12.0);
    ui.painter().galley(Align2::CENTER_CENTER.anchor_size(rect.center(), g.size()).min, g, color);
    resp
}

/// The main thing to do, where it can't be taken back.
pub fn danger_button(ui: &mut Ui, text: impl Into<egui::WidgetText>, size: Vec2) -> Response {
    ui.scope(|ui| {
        ui.visuals_mut().override_text_color = Some(NIGHT.text);
        ui.add_sized(size, egui::Button::new(text).fill(DANGER_DEEP).stroke(Stroke::NONE))
    })
    .inner
}

/// For a popup that is a form and not a menu: its buttons look like buttons.
pub fn form(_: &mut egui::Style) {}

/// Pick one of a few options, filling the available width.
pub fn segmented<T: PartialEq + Copy>(ui: &mut Ui, value: &mut T, options: &[(T, &str)]) {
    let (rect, all) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 34.0), Sense::hover());
    let c = skin(ui);
    ui.painter().rect_filled(rect, CornerRadius::same(ROUND), c.bg);
    let w = (rect.width() - 6.0) / options.len() as f32;
    for (i, (v, text)) in options.iter().enumerate() {
        let seg = Rect::from_min_size(rect.min + egui::vec2(3.0 + w * i as f32, 3.0), egui::vec2(w, rect.height() - 6.0));
        let resp = ui.interact(seg, all.id.with(i), Sense::click());
        let on = *value == *v;
        resp.widget_info(|| WidgetInfo::selected(Role::RadioButton, true, on, *text));
        if on {
            ui.painter().rect_filled(seg, CornerRadius::same(ROUND - 1), c.text);
        }
        let color = if on { c.bg } else if resp.hovered() { c.text } else { c.muted };
        ui.painter().text(seg.center(), Align2::CENTER_CENTER, *text, if on { semibold(13.0) } else { regular(13.0) }, color);
        if resp.clicked() {
            *value = *v;
        }
    }
}

/// Large icon with a title and a hint, for places with nothing to show yet.
pub fn empty_state(ui: &mut Ui, icon: &str, title: &str, hint: &str) {
    let s = skin(ui);
    let all = ui.available_rect_before_wrap();
    let c = all.center();
    let p = ui.painter();
    p.circle_filled(c - egui::vec2(0.0, 44.0), 32.0, s.panel);
    p.text(c - egui::vec2(0.0, 44.0), Align2::CENTER_CENTER, icon, icons(30.0), s.muted);
    p.text(c + egui::vec2(0.0, 10.0), Align2::CENTER_CENTER, title, semibold(16.0), s.text);
    if all.width() >= 420.0 {
        p.text(c + egui::vec2(0.0, 34.0), Align2::CENTER_CENTER, hint, regular(13.5), s.muted);
        return;
    }
    // In a narrow column it takes more than one line.
    let mut job = LayoutJob::simple(bidi::apart(hint).into_owned(), regular(13.5), s.muted, all.width() - 48.0);
    job.halign = egui::Align::Center;
    p.galley(c + egui::vec2(0.0, 26.0), p.layout_job(job), s.muted);
}

/// Colored strip with an icon, for problems and notices.
pub fn notice(ui: &mut Ui, icon: &str, text: &str, color: Color32) -> Response {
    egui::Frame::new()
        .fill(color.gamma_multiply(0.12))
        .corner_radius(CornerRadius::same(ROUND))
        .inner_margin(egui::Margin::symmetric(10, 8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_top(|ui| {
                ui.label(egui::RichText::new(icon).font(icons(16.0)).color(color));
                ui.add_space(6.0);
                ui.add(egui::Label::new(egui::RichText::new(text).size(12.5).color(skin(ui).subtle)).wrap());
            });
        })
        .response
}

pub fn hline(ui: &Ui, x: egui::Rangef, y: f32) {
    ui.painter().add(Shape::hline(x, y, Stroke::new(1.0, skin(ui).line)));
}

/// Rounded text field with an icon in front.
pub fn icon_field(ui: &mut Ui, icon: &str, text: &mut String, hint: &str, password: bool) -> Response {
    const TALL: f32 = 32.0;
    let c = skin(ui);
    let field = egui::Frame::new()
        .fill(c.panel)
        .corner_radius(CornerRadius::same(ROUND))
        .inner_margin(egui::Margin::symmetric(10, 2))
        .show(ui, |ui| {
            // The icon comes first, also in a row that is filled from its end.
            ui.allocate_ui_with_layout(egui::vec2(ui.available_width(), TALL), egui::Layout::left_to_right(egui::Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 0.0;
                let (r, _) = ui.allocate_exact_size(egui::vec2(16.0, TALL), Sense::hover());
                ui.painter().text(r.center(), Align2::CENTER_CENTER, icon, icons(16.0), c.muted);
                ui.add_space(6.0);
                text_box(ui, None, text, password, |edit| {
                    edit.hint_text(egui::RichText::new(hint).color(c.muted))
                        .password(password)
                        .desired_width(f32::INFINITY)
                        .margin(egui::vec2(2.0, 0.0))
                        .min_size(egui::vec2(0.0, TALL))
                        .align(Align2::LEFT_CENTER)
                        .frame(egui::Frame::NONE)
                })
            })
            .inner
        });
    field_edge(ui, field.response.rect, field.inner.has_focus(), false);
    field.inner
}

/// A box of one line with round ends, as large as `rect`. `wrong`: it has to be filled in.
pub fn pill_field(ui: &mut Ui, rect: Rect, id: egui::Id, text: &mut String, hint: &str, fill: Color32, wrong: bool) -> Response {
    let c = skin(ui);
    let round = CornerRadius::same(PILL);
    ui.painter().rect_filled(rect, round, fill);
    let inner = rect.shrink2(egui::vec2(rect.height() * 0.38, 0.0));
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(inner).layout(egui::Layout::left_to_right(egui::Align::Center)));
    let hint_color = if std::ptr::eq(c, &CORAL) { c.outline } else { c.muted };
    let r = text_box(&mut child, Some(id), text, false, |edit| {
        edit.hint_text(egui::RichText::new(hint).size(15.5).color(hint_color))
            .font(regular(15.5))
            .desired_width(inner.width())
            .margin(egui::vec2(2.0, 0.0))
            .min_size(egui::vec2(0.0, rect.height()))
            .align(Align2::LEFT_CENTER)
            .frame(egui::Frame::NONE)
    });
    let stroke = if r.has_focus() { Stroke::new(2.0, c.text) } else if wrong { Stroke::new(2.0, c.danger) } else { return r };
    ui.painter().rect_stroke(rect, round, stroke, egui::StrokeKind::Inside);
    r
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
    egui::Frame::new().fill(base().panel).stroke(Stroke::new(1.0, base().hover)).corner_radius(CornerRadius::same(24)).shadow(egui::Shadow { offset: [0, 8], blur: 28, spread: 0, color: Color32::from_black_alpha(if LIGHT.get() { 50 } else { 110 }) }).inner_margin(16.0)
}

/// Small heading above a group of things.
pub fn section(ui: &mut Ui, text: &str) {
    ui.add_space(4.0);
    ui.label(egui::RichText::new(text).font(semibold(12.5)).color(skin(ui).muted));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_slider_changes_only_when_somebody_changes_it() {
        let ctx = egui::Context::default();
        apply(&ctx);
        let mut out = ctx.run_ui(Default::default(), |ui| {
            for (whole, step) in [(200.0, 5.0), (100.0, 0.0), (200.0, 0.0), (257.0, 1.0)] {
                // Volumes are kept as a part of one, which is not always exact.
                for i in 0..=400 {
                    let mut value = (whole * i as f32 / 400.0) / 100.0 * 100.0;
                    let before = value;
                    ui.push_id((i, whole as u32, step as u32), |ui| {
                        assert!(!slider(ui, &mut value, 0.0..=whole, step).changed(), "{before} became {value} in steps of {step}");
                    });
                }
            }
        });
        out.textures_delta.clear();
    }

    /// egui follows the system by itself, and has colors of its own for both.
    #[test]
    fn looks_as_the_user_chose() {
        use egui::Theme::{Dark, Light};
        let ctx = egui::Context::default();
        apply(&ctx);
        let on = |system| egui::RawInput { system_theme: system, ..Default::default() };
        for (look, system, light) in [
            (Look::Dark, Some(Light), false),
            (Look::Light, Some(Dark), true),
            (Look::System, Some(Light), true),
            (Look::System, Some(Dark), false),
            (Look::System, None, false),
            (Look::Light, None, true),
            (Look::Dark, None, false),
        ] {
            // What the system has is known once a frame has begun.
            ctx.run_ui(on(system), |_| {}).textures_delta.clear();
            follow(&ctx, look);
            let mut seen = false;
            let mut out = ctx.run_ui(on(system), |ui| {
                let (v, c) = (ui.visuals(), if light { &DAY } else { &NIGHT });
                assert_eq!(v.dark_mode, !light, "{look:?} on {system:?}");
                assert_eq!((v.override_text_color, v.panel_fill, v.widgets.inactive.weak_bg_fill), (Some(c.text), c.panel, c.card), "{look:?} on {system:?}");
                assert!(std::ptr::eq(skin(ui), c));
                seen = true;
            });
            out.textures_delta.clear();
            assert!(seen);
        }
    }

    #[test]
    fn everything_can_be_read() {
        for s in [&NIGHT, &NIGHT_SLATE, &DAY, &DAY_SLATE, &CORAL] {
            for on in [s.bg, s.panel, s.card, s.hover, s.pressed] {
                for text in [s.text, s.subtle, s.muted, s.accent, s.green, s.amber, s.danger] {
                    assert!(contrast(text, on) >= 4.5, "{text:?} on {on:?}: {}", contrast(text, on));
                }
            }
            assert!(contrast(s.text, s.marked) >= 4.5);
            assert!([s.bg, s.panel].iter().all(|on| contrast(s.outline, *on) >= 3.0));
        }
        assert!(contrast(NIGHT.text, DANGER_DEEP) >= 4.5);
        assert!([CORAL.bg, Color32::WHITE].iter().all(|on| contrast(INK, *on) >= 4.5));
    }

    #[test]
    fn colors_of_messages_can_be_read() {
        for s in [&NIGHT, &NIGHT_SLATE, &DAY, &DAY_SLATE] {
            for c in [Color32::BLACK, Color32::WHITE, Color32::YELLOW, Color32::BLUE, Color32::GRAY] {
                assert!(contrast(readable(c, s), s.bg) >= 4.5, "{c:?} on {:?}", s.bg);
            }
        }
    }

    #[test]
    fn a_part_of_the_screen_knows_what_it_has_on() {
        let ctx = egui::Context::default();
        apply(&ctx);
        for look in [Look::Dark, Look::Light] {
            follow(&ctx, look);
            let mut out = ctx.run_ui(Default::default(), |ui| {
                assert!(std::ptr::eq(skin(ui), base()));
                for s in [base(), slate(), &CORAL] {
                    ui.scope(|ui| {
                        s.wear(ui);
                        ui.horizontal(|ui| assert!(std::ptr::eq(skin(ui), s)));
                    });
                }
                assert!(std::ptr::eq(skin(ui), base()));
            });
            out.textures_delta.clear();
        }
    }

    /// Whatever the name, the eyes are apart and in the face, and the mouth is not wider than them.
    #[test]
    fn every_face_is_one() {
        for name in ["Amir", "Sara", "سارا", "", "x", "a very long name"] {
            let f = Features::of(name);
            assert!((8.0..=11.0).contains(&f.apart) && (22.0..=25.0).contains(&f.eyes) && f.mouth <= f.apart, "{name}");
        }
    }
}
