//! Our own drawn face, the same as on the website: a body, eyes, a mouth and what else there is, each with a few to
//! choose from. A saved one is the website's code for it (`avatar-core.ts` there, and `face.tsx` for the drawings),
//! and behind that the colors that are not from its palette, which only the app has.
//!
//! DuskHope servers get it as the picture of our account, so to everybody else it is a picture like any other.

use std::{collections::HashMap, fmt::Write, str::FromStr, sync::Arc};

use eframe::egui::{self, emath::GuiRounding, mutex::Mutex, Color32, ColorImage, CornerRadius, Rect, TextureHandle, Ui};
use resvg::{tiny_skia::{Pixmap, Transform}, usvg};
use serde::{Deserialize, Serialize};

use crate::theme;

/// In the order of the code. As on the website: only ever add at the end, to this and to every list below.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Part {
    Shape,
    Body,
    Background,
    Pattern,
    Eyes,
    Mouth,
    Top,
    Accent,
    Extra,
    Pose,
}

/// The eyes of who sleeps.
pub const ASLEEP: usize = 4;

const PARTS: [Part; 10] = [Part::Shape, Part::Body, Part::Background, Part::Pattern, Part::Eyes, Part::Mouth, Part::Top, Part::Accent, Part::Extra, Part::Pose];
/// The parts that are a color.
const COLORS: [Part; 3] = [Part::Body, Part::Background, Part::Accent];

const BODY: [u32; 15] = [0xff6b4a, 0x5b7cff, 0x12a87c, 0xf0a000, 0xe64ca0, 0x22a0e8, 0x8a5cf6, 0xe03e3e, 0x0b9a92, 0x364fc7, 0xd9580f, 0x7a9a1e, 0x8b5e3c, 0x6f7482, 0x1c1c22];
const BACKGROUND: [u32; 12] = [0xffd3a8, 0xc9d4ff, 0xc0f5df, 0xfff0bd, 0xffd0ea, 0xc9efff, 0xe2d5ff, 0xffc9c2, 0xdff2b8, 0xdcdce4, 0x2b2d42, 0x111114];
const ACCENT: [u32; 8] = [0xffc21a, 0xffffff, 0x111114, 0xff5fa8, 0xff5a3c, 0x3fd0a0, 0x4fb8ff, 0xa583ff];

impl Part {
    /// Those to choose from, if it is a color.
    pub fn palette(self) -> &'static [u32] {
        match self {
            Self::Body => &BODY,
            Self::Background => &BACKGROUND,
            Self::Accent => &ACCENT,
            _ => &[],
        }
    }

    /// How many there are.
    pub fn count(self) -> usize {
        match self {
            Self::Shape => SHAPE.len(),
            Self::Pattern => PATTERN.len(),
            Self::Eyes => EYES.len(),
            Self::Mouth => MOUTH.len(),
            Self::Top => TOP.len(),
            Self::Extra => EXTRA.len(),
            Self::Pose => POSE.len(),
            color => color.palette().len(),
        }
    }
}

#[derive(Clone, PartialEq, Eq, Hash, Debug, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Avatar {
    /// Which one of every part.
    parts: [u8; PARTS.len()],
    /// Instead of those from the palettes, in the order of [`COLORS`].
    own: [Option<[u8; 3]>; COLORS.len()],
}

impl From<Avatar> for String {
    fn from(a: Avatar) -> Self {
        let mut code: String = a.parts.iter().filter_map(|n| char::from_digit(u32::from(*n), 36)).collect();
        if a.own.iter().any(Option::is_some) {
            for c in a.own {
                code.push(',');
                c.iter().flatten().for_each(|v| _ = write!(code, "{v:02x}"));
            }
        }
        code
    }
}

impl TryFrom<String> for Avatar {
    type Error = &'static str;
    fn try_from(code: String) -> Result<Self, Self::Error> {
        code.parse()
    }
}

impl FromStr for Avatar {
    type Err = &'static str;
    fn from_str(code: &str) -> Result<Self, Self::Err> {
        const NONE: &str = "not an avatar";
        let mut pieces = code.split(',');
        let digit = |c: char| c.to_digit(36).filter(|_| !c.is_ascii_uppercase()).map(|d| d as u8);
        let digits: Option<Vec<u8>> = pieces.next().unwrap_or_default().chars().map(digit).collect();
        let parts: [u8; PARTS.len()] = digits.and_then(|d| d.try_into().ok()).ok_or(NONE)?;
        if PARTS.iter().zip(parts).any(|(p, n)| usize::from(n) >= p.count()) {
            return Err(NONE);
        }
        let mut own = [None; COLORS.len()];
        let colors: Vec<&str> = pieces.collect();
        if !colors.is_empty() && colors.len() != own.len() {
            return Err(NONE);
        }
        for (to, color) in own.iter_mut().zip(colors).filter(|(_, c)| !c.is_empty()) {
            if color.len() != 6 || !color.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Err(NONE);
            }
            let [_, r, g, b] = u32::from_str_radix(color, 16).map_err(|_| NONE)?.to_be_bytes();
            *to = Some([r, g, b]);
        }
        Ok(Self { parts, own })
    }
}

/// Numbers below `n`, the same ones every time for the same text.
fn dice(text: &str) -> impl FnMut(usize) -> usize {
    let mut h = text.chars().fold(2_166_136_261u32, |h, c| (h ^ u32::from(c)).wrapping_mul(16_777_619));
    move |n| {
        h = h.wrapping_add(0x6d2b_79f5);
        let mut x = (h ^ (h >> 15)).wrapping_mul(h | 1);
        x ^= x.wrapping_add((x ^ (x >> 7)).wrapping_mul(x | 61));
        (x ^ (x >> 14)) as usize % n
    }
}

/// What the face does at this moment.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub enum Mood {
    #[default]
    Still,
    Blinking,
    /// The mouth is open, this wide: up to [`WIDE`].
    Talking(u8),
}
pub const WIDE: u8 = 3;

impl Avatar {
    /// The one that the website gives to this name.
    pub fn of(name: &str) -> Self {
        let mut d = dice(name);
        let mut parts = [0; PARTS.len()];
        let mut set = |p: Part, n: usize| parts[p as usize] = n as u8;
        set(Part::Body, d(11));
        set(Part::Background, d(7));
        set(Part::Pose, d(POSE.len()));
        set(Part::Shape, [0, 0, 0, 0, 0, 1, 1, 1, 2, 3][d(10)]);
        set(Part::Pattern, if d(8) > 0 { 0 } else { [1, 3][d(2)] });
        set(Part::Eyes, [0, 0, 0, 0, 1, 1, 2, 3, 4][d(9)]);
        set(Part::Mouth, [0, 0, 0, 0, 1, 2, 2, 5, 8][d(9)]);
        set(Part::Top, if d(6) > 0 { 0 } else { [1, 2, 3, 6][d(4)] });
        set(Part::Accent, d(ACCENT.len()));
        set(Part::Extra, if d(7) > 0 { 0 } else { [1, 5][d(2)] });
        Self { parts, own: Default::default() }
    }

    /// Anything goes.
    pub fn random() -> Self {
        let mut d = dice(&rand::random::<u64>().to_string());
        let mut parts = PARTS.map(|p| d(p.count()) as u8);
        for quiet in [Part::Pattern, Part::Extra] {
            if d(2) == 0 {
                parts[quiet as usize] = 0;
            }
        }
        Self { parts, own: Default::default() }
    }

    /// Which one of the list, or nothing for a color of our own.
    pub fn chosen(&self, part: Part) -> Option<usize> {
        let own = COLORS.iter().position(|c| *c == part).is_some_and(|i| self.own[i].is_some());
        (!own).then_some(usize::from(self.parts[part as usize]))
    }

    pub fn with(&self, part: Part, n: usize) -> Self {
        let mut a = self.clone();
        a.parts[part as usize] = n.min(part.count() - 1) as u8;
        if let Some(i) = COLORS.iter().position(|c| *c == part) {
            a.own[i] = None;
        }
        a
    }

    pub fn color(&self, part: Part) -> Color32 {
        let own = COLORS.iter().position(|c| *c == part).and_then(|i| self.own[i]);
        let [r, g, b] = own.unwrap_or_else(|| {
            let [_, r, g, b] = part.palette().get(usize::from(self.parts[part as usize])).copied().unwrap_or_default().to_be_bytes();
            [r, g, b]
        });
        Color32::from_rgb(r, g, b)
    }

    pub fn with_color(&self, part: Part, color: Color32) -> Self {
        let mut a = self.clone();
        if let Some(i) = COLORS.iter().position(|c| *c == part) {
            a.own[i] = Some([color.r(), color.g(), color.b()]);
        }
        a
    }

    fn n(&self, part: Part) -> usize {
        usize::from(self.parts[part as usize])
    }

    fn svg(&self, mood: Mood) -> String {
        let (lean, aside, down) = POSE[self.n(Part::Pose)];
        let (under, over) = TOP[self.n(Part::Top)];
        let worn = self.n(Part::Top) > 0;
        // Something on the head needs room above it: the body gets smaller, lower and straighter.
        let body = if worn {
            format!("translate({} {}) rotate({} 18 18) scale(.85)", 2.7 + aside * 0.6, 9.0 + down * 0.4, lean * 0.45)
        } else {
            format!("translate({} {}) rotate({lean} 18 18) scale(1.02)", aside * 2.0 - 0.4, 5.0 + down * 2.0)
        };
        let face = format!("translate({aside} {}) rotate({} 18 18)", if worn { 4.0 + down * 0.4 } else { down }, lean / 3.0);
        let extra = self.n(Part::Extra);
        let eyes = if extra == SUNGLASSES { "" } else { EYES[self.n(Part::Eyes)] };
        let blink = if mood == Mood::Blinking { "translate(0 13.5) scale(1 .1)" } else { "" };
        let mouth = if extra == MOUSTACHE { "translate(0 1.3)" } else { "" };
        let speech = match mood {
            Mood::Talking(open) => talking(self.n(Part::Mouth), open.min(WIDE)),
            _ => MOUTH[self.n(Part::Mouth)].to_string(),
        };
        let hex = |c: Color32| format!("#{:02x}{:02x}{:02x}", c.r(), c.g(), c.b());
        let color = self.color(Part::Body);
        // The palette has none that is too light for a white face, but one of our own may be.
        let (light, dark) = if theme::contrast(color, Color32::WHITE) < 1.8 { (INK, "#fff") } else { ("#fff", INK) };
        let drawing = format!(
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 36 36"><rect width="36" height="36" fill="{}"/><g transform="{body}"><g fill="$a">{under}</g><g fill="$b">{}</g></g><g transform="{face}" fill="$w">{}<g transform="{blink}">{eyes}</g><g transform="{mouth}">{}</g>{}</g><g transform="{body}" fill="$a">{over}</g></svg>"##,
            hex(self.color(Part::Background)),
            SHAPE[self.n(Part::Shape)],
            PATTERN[self.n(Part::Pattern)],
            speech,
            EXTRA[extra],
        );
        let line = r##"fill="none" stroke="$w" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round""##;
        drawing.replace("$line", line).replace("$a", &hex(self.color(Part::Accent))).replace("$b", &hex(color)).replace("$w", light).replace("$k", dark)
    }

    /// A square of so many pixels.
    fn draw(&self, side: u32, mood: Mood) -> Option<Pixmap> {
        let tree = usvg::Tree::from_str(&self.svg(mood), &usvg::Options::default()).inspect_err(|e| tracing::warn!("no avatar: {e}")).ok()?;
        let mut to = Pixmap::new(side, side)?;
        let zoom = side as f32 / 36.0;
        resvg::render(&tree, Transform::from_scale(zoom, zoom), &mut to.as_mut());
        Some(to)
    }

    /// What a server gets.
    pub fn png(&self) -> Option<Vec<u8>> {
        self.draw(256, Mood::Still)?.encode_png().ok()
    }

    /// Paint it, round. `rect` is a square.
    pub fn paint(&self, ui: &Ui, rect: Rect, mood: Mood) {
        self.paint_tinted(ui, rect, mood, Color32::WHITE);
    }

    pub fn paint_tinted(&self, ui: &Ui, rect: Rect, mood: Mood, tint: Color32) {
        let zoom = ui.ctx().pixels_per_point();
        let place = rect.round_to_pixels(zoom);
        let side = (place.width() * zoom).round().clamp(1.0, 2048.0) as u32;
        if let Some(texture) = texture(ui.ctx(), self, side, mood) {
            egui::Image::new(&texture).tint(tint).corner_radius(CornerRadius::same(theme::PILL)).paint_at(ui, place);
        }
    }
}

/// So many pixels of faces that are not on screen stay, for when they come back: the mouths of ten people who talk, or
/// a large one that blinks. To draw one anew takes less than a millisecond, or a few when it is very large.
const MAX_HIDDEN: u64 = 1 << 19;
/// A larger one than this is not drawn anew at every step while its size changes, as with the window.
const LARGE: u32 = 256;
/// How long its size has to stay the same, in seconds. Until then the one before is stretched.
const STILL: f64 = 0.15;

struct Kept {
    texture: TextureHandle,
    /// The last pass that it was on screen.
    seen: u64,
}

#[derive(Default)]
struct Cache {
    all: HashMap<(Avatar, u32, Mood), Kept>,
    /// The size that a large one is to get, and since when.
    next: Option<(u32, f64)>,
}

impl Cache {
    /// The same face in another size, if it was on screen just now.
    fn before(&mut self, avatar: &Avatar, mood: Mood, now: u64) -> Option<&mut Kept> {
        self.all.iter_mut().find(|((a, _, m), k)| k.seen + 1 >= now && *m == mood && a == avatar).map(|(_, k)| k)
    }

    /// Once a large one has another size, those in the sizes before are of no use.
    fn forget_other_sizes(&mut self, avatar: &Avatar, side: u32, now: u64) {
        if side > LARGE {
            self.all.retain(|(a, s, _), k| k.seen >= now || *s <= LARGE || *s == side || a != avatar);
        }
    }

    /// The ones not seen for the longest time go first.
    fn forget_some(&mut self, now: u64) {
        let mut hidden: Vec<_> = self.all.iter().filter(|(_, k)| k.seen + 1 < now).map(|(key, k)| (k.seen, key.clone())).collect();
        let mut pixels: u64 = hidden.iter().map(|(_, (_, side, _))| u64::from(*side).pow(2)).sum();
        hidden.sort_by_key(|(seen, _)| *seen);
        for (_, key) in hidden {
            if pixels <= MAX_HIDDEN {
                return;
            }
            pixels -= u64::from(key.1).pow(2);
            self.all.remove(&key);
        }
    }
}

fn texture(ctx: &egui::Context, avatar: &Avatar, side: u32, mood: Mood) -> Option<TextureHandle> {
    let cache = ctx.data_mut(|d| d.get_temp_mut_or_default::<Arc<Mutex<Cache>>>(egui::Id::unique("avatars")).clone());
    let mut cache = cache.lock();
    // Other windows count their own.
    let now = ctx.cumulative_pass_nr_for(egui::ViewportId::ROOT);
    let key = (avatar.clone(), side, mood);
    if let Some(kept) = cache.all.get_mut(&key) {
        kept.seen = now;
        return Some(kept.texture.clone());
    }
    if side > LARGE && cache.before(avatar, mood, now).is_some() {
        let time = ctx.input(|i| i.time);
        let since = cache.next.filter(|(s, _)| *s == side).map_or(time, |(_, since)| since);
        let left = since + STILL - time;
        cache.next = (left > 0.0).then_some((side, since));
        if left > 0.0 {
            ctx.request_repaint_after(std::time::Duration::from_secs_f64(left));
            let before = cache.before(avatar, mood, now)?;
            before.seen = now;
            return Some(before.texture.clone());
        }
    }
    let drawn = avatar.draw(side, mood)?;
    let image = ColorImage::from_rgba_premultiplied([side as usize; 2], drawn.data());
    let texture = ctx.load_texture("avatar", image, egui::TextureOptions::LINEAR);
    cache.forget_other_sizes(avatar, side, now);
    cache.forget_some(now);
    cache.all.insert(key, Kept { texture: texture.clone(), seen: now });
    Some(texture)
}

// ───────────────────────── on a server ─────────────────────────

/// What we last gave to a server.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub struct Given {
    pub avatar: Avatar,
    /// What the server calls the picture.
    pub picture: String,
}

/// What is to be done with our picture on a server.
#[derive(PartialEq, Debug)]
pub enum Step {
    Nothing,
    Give,
    /// We don't want it any more.
    Remove,
    /// There is a picture that we chose for this server. It stays, unless we say otherwise.
    Other,
}

/// `there` is the picture that the server has of us.
pub fn step(mine: Option<&Avatar>, given: Option<&Given>, there: Option<&str>) -> Step {
    let ours = given.is_some_and(|g| there == Some(g.picture.as_str()));
    match (mine, there) {
        (None, _) => if ours { Step::Remove } else { Step::Nothing },
        (Some(_), Some(_)) if !ours => Step::Other,
        // With the same one and nothing there, somebody took it away.
        (Some(a), _) => if given.is_some_and(|g| g.avatar == *a) { Step::Nothing } else { Step::Give },
    }
}

// ───────────────────────── the drawings ─────────────────────────

// In them, $b is the color of the body, $a that of what is on the head, $w that of the face and $k what is dark in
// it. A face is 36 wide and high.
const INK: &str = "#17171c";

/// The body. Its top edge is y 0.
const SHAPE: [&str; 7] = [
    r##"<rect width="36" height="36" rx="13"/>"##,
    r##"<circle cx="18" cy="19" r="19"/>"##,
    r##"<path d="M18-1.5C25-1.5 36 11 36 24c0 11-8 16-18 16S0 35 0 24C0 11 11-1.5 18-1.5z"/>"##,
    r##"<circle cx="7" cy="11" r="8"/><circle cx="18" cy="8" r="9"/><circle cx="29" cy="11" r="8"/><circle cx="3" cy="22" r="7"/><circle cx="33" cy="22" r="7"/><rect x="1" y="11" width="34" height="28" rx="9"/>"##,
    r##"<path d="M1 17l1.5-9 5.5 2L10 2l5 3.5L18-.5l3 6L26 2l2 8 5.5-2L35 17l2 23H-1z" stroke="$b" stroke-width="2.5" stroke-linejoin="round"/>"##,
    r##"<rect width="36" height="38" rx="5.5"/>"##,
    r##"<circle cx="18" cy="7.5" r="7.5"/><circle cx="7" cy="12" r="7.5"/><circle cx="29" cy="12" r="7.5"/><circle cx="3.5" cy="23" r="7.5"/><circle cx="32.5" cy="23" r="7.5"/><circle cx="18" cy="23" r="15"/><circle cx="8" cy="33" r="7.5"/><circle cx="28" cy="33" r="7.5"/>"##,
];

/// On the head: what grows out from behind the body, and what lies on it.
const TOP: [(&str, &str); 14] = [
    ("", ""),
    (r##"<path d="M2.5 13L3.5-4.5Q4-7 6.2-5.5L17 3zM33.5 13l-1-17.5Q32-7 29.8-5.5L19 3z" fill="$b" stroke="$b" stroke-width="1.5" stroke-linejoin="round"/><path d="M5.5 5l.6-6.5L11.5 3zM30.5 5l-.6-6.5L24.5 3z"/>"##, ""),
    (r##"<circle cx="5.5" cy="2.5" r="6.3" fill="$b"/><circle cx="30.5" cy="2.5" r="6.3" fill="$b"/><circle cx="5.5" cy="2" r="3.2"/><circle cx="30.5" cy="2" r="3.2"/>"##, ""),
    (r##"<ellipse cx="11" cy="-1" rx="4.2" ry="9" fill="$b" transform="rotate(-10 11 3)"/><ellipse cx="25" cy="-1" rx="4.2" ry="9" fill="$b" transform="rotate(10 25 3)"/><ellipse cx="11" cy="-1" rx="2" ry="6" transform="rotate(-10 11 3)"/><ellipse cx="25" cy="-1" rx="2" ry="6" transform="rotate(10 25 3)"/>"##, ""),
    (r##"<path d="M6 8C2.5 3.5 2.5-3 6-7.5 6.5-3.5 9-1 14 .5zM30 8c3.5-4.5 3.5-11 0-15.5-.5 4-3 6.5-8 8z"/>"##, ""),
    (r##"<path d="M13 4Q12-3 7.5-5M23 4q1-7 5.5-9" fill="none" stroke="$b" stroke-width="1.9" stroke-linecap="round"/><circle cx="7" cy="-5" r="2.9"/><circle cx="29" cy="-5" r="2.9"/>"##, ""),
    (r##"<path d="M18 4v-7" fill="none" stroke="$b" stroke-width="1.9" stroke-linecap="round"/><path d="M18-2.5C17-8 12-9.5 7.5-8.5 8.5-3.5 13-1 18-2.5zM18-2.5c.5-4.5 4.5-7 9-6.5-.5 4.5-4.5 7.5-9 6.5z"/>"##, ""),
    (r##"<path d="M12.5 4C10 0 11-3 9-5.5M18 3c-1-4 1-6 0-10M23.5 4c2.5-4 1.5-7 3.5-9.5" fill="none" stroke="$b" stroke-width="3" stroke-linecap="round"/>"##, ""),
    ("", r##"<ellipse cx="18" cy="-5" rx="9.5" ry="2.7" fill="none" stroke="$a" stroke-width="2"/>"##),
    ("", r##"<path d="M8.5 3.5L7-6.5l6 4L18-9l5 6.5 6-4-1.5 10Q18 1 8.5 3.5z" stroke="$a" stroke-width="1.2" stroke-linejoin="round"/><circle cx="18" cy="-1.5" r="1.3" fill="#000" opacity=".2"/><circle cx="12.5" cy="-.3" r="1" fill="#000" opacity=".2"/><circle cx="23.5" cy="-.3" r="1" fill="#000" opacity=".2"/>"##),
    ("", r##"<path d="M10 3.5L17.3-6q.7-1 1.4 0L26 3.5Q18 6.5 10 3.5z"/><path d="M13.2-.6l8.6 4.6M15.5-3.6l5.7 3" fill="none" stroke="#000" stroke-width="1.5" opacity=".18"/><circle cx="18" cy="-6.3" r="2" fill="#fff"/>"##),
    ("", r##"<path d="M1.5 17C1.5-7.5 34.5-7.5 34.5 17" fill="none" stroke="$a" stroke-width="3.2"/><rect x="-2.5" y="13" width="7" height="12" rx="3.5"/><rect x="31.5" y="13" width="7" height="12" rx="3.5"/><path d="M4 14v10M32 14v10" stroke="#000" stroke-width="1.5" stroke-linecap="round" opacity=".2"/>"##),
    ("", r##"<path d="M4 7C4-3 10-7 18-7s14 4 14 14Q18 3 4 7z"/><path d="M4 7Q18 2 32 7q7 .5 9 4Q24 5.5 4 7z" stroke="#000" stroke-opacity=".2" stroke-width=".8" stroke-linejoin="round"/><circle cx="18" cy="-7" r="1.4"/>"##),
    ("", r##"<g transform="rotate(16 26 1)"><path d="M26 1l-7.5-4.5Q17-4 17-2.5v7Q17 6 18.5 5.5zM26 1l7.5-4.5Q35-4 35-2.5v7Q35 6 33.5 5.5z"/><circle cx="26" cy="1" r="2.3"/><circle cx="26" cy="1" r="2.3" fill="#000" opacity=".2"/></g>"##),
];

/// From here on everything sits on the face: eyes on y 15, mouth on y 23.
const PATTERN: [&str; 6] = [
    "",
    r##"<g opacity=".28"><circle cx="9.5" cy="9.5" r="2"/><circle cx="26.5" cy="10.5" r="2.3"/><circle cx="23" cy="7.5" r="1.1"/><circle cx="6.5" cy="20.5" r="1.6"/><circle cx="29.5" cy="21" r="1.7"/><circle cx="10" cy="27.5" r="1.9"/><circle cx="26.5" cy="28" r="1.4"/></g>"##,
    r##"<path d="M18 6.5v4M14 7v2.5M22 7v2.5M6 17l3 .6M6 21.5l3-.3M30 17l-3 .6M30 21.5l-3-.3" fill="none" stroke="#000" stroke-width="2" stroke-linecap="round" opacity=".22"/>"##,
    r##"<ellipse cx="18" cy="24.5" rx="8.5" ry="6.5" fill="#000" opacity=".16"/>"##,
    r##"<ellipse cx="22.5" cy="14.5" rx="6" ry="6.5" fill="#000" opacity=".18" transform="rotate(-12 22.5 14.5)"/>"##,
    r##"<path d="M18 12.3c2-2.5 5-3.3 8-2.3 3 1 4 4 3 7-1 2.8-4 4-7 3-1.6-.5-3-1.5-4-1.5s-2.4 1-4 1.5c-3 1-6-.2-7-3-1-3 0-6 3-7 3-1 6-.2 8 2.3z" fill="#000" opacity=".22"/>"##,
];

const EYES: [&str; 13] = [
    r##"<rect x="12.5" y="13" width="2.4" height="4" rx="1.2"/><rect x="21" y="13" width="2.4" height="4" rx="1.2"/>"##,
    r##"<circle cx="13.7" cy="15" r="1.9"/><circle cx="22.3" cy="15" r="1.9"/>"##,
    r##"<circle cx="13.3" cy="14.8" r="3.5"/><circle cx="22.7" cy="14.8" r="3.5"/><circle cx="13.8" cy="15" r="1.8" fill="$k"/><circle cx="14.52" cy="14.28" r=".59"/><circle cx="22.2" cy="15" r="1.8" fill="$k"/><circle cx="22.92" cy="14.28" r=".59"/>"##,
    r##"<path d="M11.2 16q2.5-3.6 5 0M19.8 16q2.5-3.6 5 0" $line/>"##,
    r##"<path d="M11.2 14.8q2.5 2.5 5 0M19.8 14.8q2.5 2.5 5 0" $line/>"##,
    r##"<rect x="12.5" y="13" width="2.4" height="4" rx="1.2"/><path d="M19.8 15.6q2.5-2.8 5 0" $line/>"##,
    r##"<circle cx="18" cy="14" r="5"/><circle cx="18.2" cy="14.3" r="2.6" fill="$k"/><circle cx="19.24" cy="13.26" r=".86"/>"##,
    r##"<path d="M13.5 18.3l-3-3a1.85 1.85 0 0 1 3-2.1 1.85 1.85 0 0 1 3 2.1zM22.5 18.3l-3-3a1.85 1.85 0 0 1 3-2.1 1.85 1.85 0 0 1 3 2.1z"/>"##,
    r##"<path d="M13.5 10.8q.7 3.5 3.8 4.2-3.1.7-3.8 4.2-.7-3.5-3.8-4.2 3.1-.7 3.8-4.2zM22.5 10.8q.7 3.5 3.8 4.2-3.1.7-3.8 4.2-.7-3.5-3.8-4.2 3.1-.7 3.8-4.2z"/>"##,
    r##"<path d="M11.7 13.2l3.6 3.6M15.3 13.2l-3.6 3.6M20.7 13.2l3.6 3.6M24.3 13.2l-3.6 3.6" $line/>"##,
    r##"<circle cx="13.3" cy="14.8" r="3.5"/><circle cx="22.7" cy="14.8" r="3.5"/><circle cx="15" cy="14.6" r="1.8" fill="$k"/><circle cx="15.72" cy="13.88" r=".59"/><circle cx="24.4" cy="14.6" r="1.8" fill="$k"/><circle cx="25.12" cy="13.88" r=".59"/>"##,
    r##"<path d="M9.9 12.2l6.9 2.6a3.5 3.5 0 0 1-6.9-2.6zM26.1 12.2l-6.9 2.6a3.5 3.5 0 0 0 6.9-2.6z" stroke="$w" stroke-width=".8" stroke-linejoin="round"/><circle cx="14" cy="15.4" r="1.2" fill="$k"/><circle cx="22" cy="15.4" r="1.2" fill="$k"/>"##,
    r##"<circle cx="11.5" cy="15.5" r="2.7"/><circle cx="18" cy="12.5" r="2.7"/><circle cx="24.5" cy="15.5" r="2.7"/><circle cx="11.8" cy="15.6" r="1.4" fill="$k"/><circle cx="12.36" cy="15.04" r=".46"/><circle cx="18" cy="12.6" r="1.4" fill="$k"/><circle cx="18.56" cy="12.04" r=".46"/><circle cx="24.2" cy="15.6" r="1.4" fill="$k"/><circle cx="24.76" cy="15.04" r=".46"/>"##,
];

const MOUTH: [&str; 12] = [
    r##"<path d="M14 23q4 4 8 0" $line/>"##,
    r##"<path d="M15 23h6" $line/>"##,
    r##"<path d="M15 22a3 3 0 0 0 6 0z"/>"##,
    r##"<path d="M12.5 21.3h11a5.5 5.5 0 0 1-11 0z" stroke="$w" stroke-width=".8" stroke-linejoin="round"/><path d="M15 25.5q3-2 6 0a5.5 5.5 0 0 1-6 0z" fill="#ff7f9b"/>"##,
    r##"<path d="M13 21.2h10v1a4 4 0 0 1-4 4h-2a4 4 0 0 1-4-4z" stroke="$w" stroke-width=".8" stroke-linejoin="round"/><path d="M16.3 21.3v4.5M19.7 21.3v4.5M13.3 23.3h9.4" stroke="$k" stroke-width=".5" opacity=".4"/>"##,
    r##"<path d="M13.6 22.3q2.2 3.2 4.4 0 2.2 3.2 4.4 0" $line/>"##,
    r##"<ellipse cx="18" cy="23.5" rx="1.9" ry="2.4"/>"##,
    r##"<path d="M17.5 24h4v1.5a2 2 0 0 1-4 0z" fill="#ff7f9b"/><path d="M14 22.5q4 3.5 8 .8" $line/>"##,
    r##"<path d="M14.5 24q4.8.6 7-2.5" $line/>"##,
    r##"<path d="M13.5 22.5q4.5 2.5 9 0" $line/><path d="M14.6 23.3l1.3 2.9 1.2-2.3zM21.4 23.3l-1.3 2.9-1.2-2.3z"/>"##,
    r##"<path d="M13.2 23.3q1.2-2 2.4 0t2.4 0 2.4 0 2.4 0" $line/>"##,
    r##"<path d="M14.3 24.8q3.7-3.5 7.4 0" $line/>"##,
];

/// The same mouth while it talks. Those that are open already get higher, and a line opens.
fn talking(mouth: usize, open: u8) -> String {
    let open = f32::from(open);
    match mouth {
        2 | 3 | 4 | 6 => {
            let (top, high) = (21.3, 0.75 + 0.25 * open);
            format!(r##"<g transform="translate(0 {}) scale(1 {high})">{}</g>"##, top * (1.0 - high), MOUTH[mouth])
        }
        _ => {
            let high = 1.4 + 1.3 * open;
            let tongue = if open > 1.0 { format!(r##"<ellipse cx="18" cy="{}" rx="2.3" ry="{}" fill="#ff7f9b"/>"##, 22.0 + high * 0.78, high * 0.2) } else { String::new() };
            format!(r##"<path d="M13.8 22h8.4c0 {high}-1.9 {high}-4.2 {high}s-4.2 0-4.2-{high}z" stroke="$w" stroke-width="1" stroke-linejoin="round"/>{tongue}"##)
        }
    }
}

const EXTRA: [&str; 8] = [
    "",
    r##"<g opacity=".38"><ellipse cx="9.5" cy="19.8" rx="2.3" ry="1.6"/><ellipse cx="26.5" cy="19.8" rx="2.3" ry="1.6"/></g>"##,
    r##"<g fill="none" stroke="#17171c" stroke-width="1.4"><circle cx="13" cy="15" r="4.4"/><circle cx="23" cy="15" r="4.4"/><path d="M17.2 14.3q.8-.6 1.6 0M8.7 14l-3-1M27.3 14l3-1" stroke-linecap="round"/></g>"##,
    r##"<path d="M7.5 12h21q.6 0 .5.7c-.3 4-2.2 6.3-5.5 6.3-3 0-4.3-1.8-5-4.5h-1c-.7 2.7-2 4.5-5 4.5-3.3 0-5.2-2.3-5.5-6.3q-.1-.7.5-.7z" fill="#17171c"/><path d="M10.3 14l1.7 2.7M21.5 14l1.7 2.7" fill="none" stroke="#fff" stroke-width="1.1" stroke-linecap="round" opacity=".55"/>"##,
    r##"<path d="M18 20.2c-1.6-1.7-5-1.3-6.8 1.3 2.3 1 5.3.8 6.8-.4 1.5 1.2 4.5 1.4 6.8.4-1.8-2.6-5.2-3-6.8-1.3z" fill="#17171c"/>"##,
    r##"<g opacity=".7"><circle cx="9" cy="19" r=".6"/><circle cx="11" cy="20.3" r=".6"/><circle cx="8.3" cy="21.2" r=".6"/><circle cx="27" cy="19" r=".6"/><circle cx="25" cy="20.3" r=".6"/><circle cx="27.7" cy="21.2" r=".6"/></g>"##,
    r##"<path d="M4 9l28 7" stroke="#17171c" stroke-width="1.2"/><path d="M18.5 11.7l8.3 2c.4 3.5-1.5 5.5-4 5.3-2.8-.2-4.8-3-4.3-7.3z" fill="#17171c" stroke="#17171c" stroke-width=".8" stroke-linejoin="round"/>"##,
    r##"<g transform="rotate(-24 26 21)"><rect x="22.5" y="19.3" width="7" height="3.2" rx="1.6" fill="#ffe2c2"/><path d="M24.9 19.6v2.6M27.1 19.6v2.6" stroke="#000" stroke-width=".5" opacity=".3"/></g>"##,
];
const SUNGLASSES: usize = 3;
const MOUSTACHE: usize = 4;

/// How it leans, and how far it moves aside and down.
const POSE: [(f32, f32, f32); 7] = [(0.0, 0.0, 1.0), (10.0, 1.0, 0.0), (-10.0, -1.0, 0.0), (22.0, 1.0, 2.0), (-22.0, -1.0, 2.0), (16.0, 3.0, 3.0), (-16.0, -3.0, 3.0)];

#[cfg(test)]
mod tests {
    use super::*;

    fn all() -> impl Iterator<Item = Avatar> {
        PARTS.into_iter().flat_map(|p| (0..p.count()).map(move |n| Avatar::of("Amir").with(p, n)))
    }

    #[test]
    fn is_the_same_after_saving() {
        let own = Avatar::of("Sara").with_color(Part::Background, Color32::from_rgb(1, 0xab, 255));
        assert!(String::from(own.clone()).ends_with(",,01abff,"));
        for a in all().chain([own]).chain((0..200).map(|_| Avatar::random())) {
            assert_eq!(serde_json::from_str::<Avatar>(&serde_json::to_string(&a).unwrap()).unwrap(), a);
        }
    }

    #[test]
    fn takes_only_whole_ones() {
        let good = String::from(Avatar::of("x"));
        assert!(good.parse::<Avatar>().is_ok() && format!("{good},,,").parse::<Avatar>().is_ok());
        let bad = ["", &good[1..], &format!("{good}0"), &format!("z{}", &good[1..]), &format!("-{}", &good[1..]), &format!("{good}\""), &good.replace(|_| true, "A"), &format!("{good},ffffff"), &format!("{good},,+fffff,"), &format!("{good},,,,"), "سلام"];
        for b in bad {
            assert!(b.parse::<Avatar>().is_err(), "{b}");
        }
    }

    /// Made with the website's own code.
    #[test]
    fn a_name_has_the_face_it_has_on_the_website() {
        for (name, code) in WEBSITE {
            assert_eq!(String::from(Avatar::of(name)), code, "{name}");
        }
    }
    const WEBSITE: [(&str, &str); 9] = [
        ("Amir", "3530000403"), ("Sara", "0240000204"), ("آرش", "0620001700"), ("", "1500000502"), ("کاربر 12", "1640120753"),
        ("a very long name 🎉", "3410010303"), ("Navid", "3650150606"), ("Leila", "1a50200715"), ("Kian", "0020310004"),
    ];

    #[test]
    fn every_part_can_be_drawn() {
        for a in all() {
            for mood in [Mood::Still, Mood::Blinking, Mood::Talking(0), Mood::Talking(WIDE)] {
                let svg = a.svg(mood);
                assert!(!svg.contains('$'), "{svg}");
                let drawn = a.draw(72, mood).expect(&svg);
                assert!(drawn.pixels().iter().all(|p| p.alpha() == 255), "it is a whole square");
            }
            assert!(a.png().is_some_and(|p| p.len() < 60 << 10));
        }
        // No two of a part look the same.
        for p in PARTS {
            let plain = Avatar::of("").with(Part::Extra, 0).with(Part::Top, 9);
            let seen: std::collections::HashSet<_> = (0..p.count()).map(|n| plain.with(p, n).draw(72, Mood::Still).unwrap().data().to_vec()).collect();
            assert_eq!(seen.len(), p.count(), "{p:?}");
        }
    }

    #[test]
    fn every_mouth_moves() {
        for n in 0..MOUTH.len() {
            // Nothing in front of it.
            let a = Avatar::of("").with(Part::Extra, 0).with(Part::Mouth, n);
            let moods = [Mood::Still].into_iter().chain((0..=WIDE).map(Mood::Talking));
            let seen: Vec<_> = moods.map(|m| a.draw(72, m).unwrap().data().to_vec()).collect();
            assert!(seen.windows(2).all(|w| w[0] != w[1]), "mouth {n}");
        }
    }

    /// What all textures together take, and how many times one was drawn.
    fn shown(sizes: impl Iterator<Item = f32>, wait: f64) -> (usize, usize) {
        let ctx = egui::Context::default();
        let a = Avatar::of("Amir");
        let mut drawn = std::collections::HashSet::new();
        for (n, side) in sizes.enumerate() {
            let input = egui::RawInput { time: Some(n as f64 * wait), ..Default::default() };
            let mut out = ctx.run_ui(input, |ui| a.paint(ui, Rect::from_min_size(egui::Pos2::ZERO, egui::Vec2::splat(side)), Mood::Still));
            out.textures_delta.clear();
            drawn.extend(ctx.tex_manager().read().allocated().filter(|(_, t)| t.name == "avatar").map(|(id, _)| *id));
        }
        let manager = ctx.tex_manager();
        let bytes = manager.read().allocated().filter(|(_, t)| t.name == "avatar").map(|(_, t)| t.bytes_used()).sum();
        (bytes, drawn.len())
    }

    #[test]
    fn a_window_that_changes_its_size_leaves_nothing_behind() {
        // Only the one on screen.
        let most = 800 * 800 * 4;
        // As when it is dragged: 60 times a second, and then it stays.
        let drag = (0..200).map(|n| 500.0 + n as f32).chain(std::iter::repeat_n(800.0, 20));
        let (bytes, drawn) = shown(drag, 1.0 / 60.0);
        assert!(bytes <= most && drawn == 2, "{bytes} bytes, drawn {drawn} times");
        // Slowly, so that each is drawn.
        let (bytes, drawn) = shown((0..100).flat_map(|n| [600.0 + 2.0 * n as f32; 2]), 0.2);
        assert!(bytes <= most && drawn > 90, "{bytes} bytes, drawn {drawn} times");
    }

    #[test]
    fn a_server_takes_every_code() {
        for a in all().chain((0..50).map(|_| Avatar::random())) {
            let a = [Part::Body, Part::Background, Part::Accent].into_iter().fold(a, |a, p| a.with_color(p, Color32::from_rgb(0xab, 0xcd, 0xef)));
            assert!(String::from(a).len() <= duskhope_client_core::MAX_AVATAR_LEN);
        }
    }

    #[test]
    fn a_color_of_ones_own_goes_with_the_next_choice() {
        let a = Avatar::of("Amir").with_color(Part::Body, Color32::WHITE);
        assert_eq!((a.chosen(Part::Body), a.color(Part::Body)), (None, Color32::WHITE));
        assert!(a.svg(Mood::Still).contains(&format!("fill=\"{INK}\">")), "a white face can't be seen on that");
        let a = a.with(Part::Body, 2);
        assert_eq!((a.chosen(Part::Body), a.color(Part::Body)), (Some(2), Color32::from_rgb(0x12, 0xa8, 0x7c)));
        assert!(BODY.iter().enumerate().all(|(i, _)| theme::contrast(a.with(Part::Body, i).color(Part::Body), Color32::WHITE) >= 1.8));
    }

    #[test]
    fn a_picture_that_was_chosen_stays() {
        let (a, b) = (Avatar::of("Amir"), Avatar::of("Sara"));
        let given = Given { avatar: a.clone(), picture: "p1".into() };
        assert_eq!(step(Some(&a), None, None), Step::Give);
        assert_eq!(step(Some(&a), None, Some("photo")), Step::Other);
        assert_eq!(step(Some(&a), Some(&given), Some("p1")), Step::Nothing);
        assert_eq!(step(Some(&b), Some(&given), Some("p1")), Step::Give);
        assert_eq!(step(Some(&b), Some(&given), Some("photo")), Step::Other);
        assert_eq!(step(Some(&a), Some(&given), None), Step::Nothing, "it was taken away there");
        assert_eq!(step(Some(&b), Some(&given), None), Step::Give);
        assert_eq!(step(None, Some(&given), Some("p1")), Step::Remove);
        assert_eq!(step(None, Some(&given), Some("photo")), Step::Nothing);
        assert_eq!(step(None, None, Some("photo")), Step::Nothing);
    }
}
