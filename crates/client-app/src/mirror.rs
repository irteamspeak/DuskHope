//! What happens to every frame between egui and the screen.
//!
//! egui knows only left to right. It shapes Persian, Arabic and Hebrew words correctly but puts them in
//! the wrong order, and it has no layout that starts on the right. So the app is laid out from left to
//! right as usual, and then:
//!
//! - [`after`] puts the words of right-to-left texts in order, and when the app's language is written
//!   from right to left, it mirrors the whole frame (but not the letters and icons themselves);
//! - [`before`] mirrors the pointer, so that egui finds it over what the user sees there.
//!
//! What must not be mirrored inside, like a text box with its cursor, is an [`island`].

use std::{
    collections::HashMap,
    ops::Range,
    sync::{Arc, Mutex},
};

use eframe::{
    egui::{self, layers::ShapeIdx, Color32, Context, Event, Galley, LayerId, Pos2, Rect, Shape, Stroke, Ui},
    epaint::{
        text::{Glyph, PlacedRow},
        TextShape,
    },
};

use crate::{bidi, i18n};

#[derive(Clone, Copy)]
struct Island {
    rect: Rect,
    layer: LayerId,
}

#[derive(Default)]
struct State {
    /// Of the last frame, and of the one being made.
    islands: Vec<Island>,
    next: Vec<Island>,
    /// While a button is down: where it went down, if that was in an island.
    held: Option<Option<Rect>>,
    /// Texts with their words in order (`None`: nothing to do), by the address of the original, which is
    /// kept so that nothing else gets that address. Those not seen in a frame are dropped.
    texts: HashMap<usize, Text>,
}

struct Text {
    _original: Arc<Galley>,
    arranged: Option<Arc<Galley>>,
    seen: bool,
}

fn state(ctx: &Context) -> Arc<Mutex<State>> {
    ctx.data_mut(|d| d.get_temp_mut_or_default::<Arc<Mutex<State>>>(egui::Id::NULL).clone())
}

/// On a text that is already as it should be. It has no width, so nothing is drawn.
const DONE: Stroke = Stroke { width: 0.0, color: Color32::from_rgb(1, 2, 3) };

/// On an icon that points to the left or right, which has to turn around with the screen.
pub const TURNED: Stroke = Stroke { width: 0.0, color: Color32::from_rgb(1, 2, 4) };

fn turn(galley: &mut Galley) {
    for row in &mut galley.rows {
        let row = Arc::make_mut(&mut row.row);
        let ink = row.visuals.mesh_bounds;
        row.visuals.mesh.vertices.iter_mut().for_each(|v| flip_x(&mut v.pos.x, ink.left() + ink.right()));
    }
}

fn flip_x(x: &mut f32, sum: f32) {
    *x = sum - *x;
}

fn flip_rect(r: &mut Rect, sum: f32) {
    (r.min.x, r.max.x) = (sum - r.max.x, sum - r.min.x);
}

/// Mirror a shape. `sum` is the left plus the right end of what it is mirrored in.
fn flip(shape: &mut Shape, sum: f32) {
    let point = |p: &mut Pos2| flip_x(&mut p.x, sum);
    match shape {
        Shape::Noop => {}
        Shape::Vec(all) => all.iter_mut().for_each(|s| flip(s, sum)),
        Shape::Circle(c) => point(&mut c.center),
        Shape::Ellipse(e) => {
            point(&mut e.center);
            e.angle = -e.angle;
        }
        Shape::LineSegment { points, .. } => points.iter_mut().for_each(point),
        // The mark in a checkbox stays the right way round.
        Shape::Path(p) if !p.closed && p.points.len() == 3 => {
            let (left, right) = p.points.iter().fold((f32::MAX, f32::MIN), |(l, r), p| (l.min(p.x), r.max(p.x)));
            p.points.iter_mut().for_each(|p| p.x += sum - right - left);
        }
        Shape::Path(p) => p.points.iter_mut().for_each(point),
        Shape::Band(_) => {} // we have none
        Shape::Rect(r) => {
            flip_rect(&mut r.rect, sum);
            let c = &mut r.corner_radius;
            std::mem::swap(&mut c.nw, &mut c.ne);
            std::mem::swap(&mut c.sw, &mut c.se);
            r.angle = -r.angle;
        }
        // Only its place: the letters stay as they are.
        Shape::Text(t) => t.pos.x = sum - t.pos.x - t.galley.rect.left() - t.galley.rect.right(),
        Shape::Mesh(m) => Arc::make_mut(m).vertices.iter_mut().for_each(|v| flip_x(&mut v.pos.x, sum)),
        Shape::QuadraticBezier(b) => b.points.iter_mut().for_each(point),
        Shape::CubicBezier(b) => b.points.iter_mut().for_each(point),
        Shape::Callback(c) => flip_rect(&mut c.rect, sum),
        Shape::Clear(r) => flip_rect(r, sum),
    }
}

fn each_text(shape: &mut Shape, job: &mut impl FnMut(&mut TextShape)) {
    match shape {
        Shape::Vec(all) => all.iter_mut().for_each(|s| each_text(s, job)),
        Shape::Text(t) => job(t),
        _ => {}
    }
}

/// Draw something that keeps its own left and right on a mirrored screen, and takes clicks accordingly.
/// `rect` tells where it is. With `done`, its texts are left as they are too.
pub fn island<R>(ui: &mut Ui, done: bool, add: impl FnOnce(&mut Ui) -> R, rect: impl FnOnce(&R) -> Rect) -> R {
    let (ctx, layer) = (ui.ctx().clone(), ui.layer_id());
    let next = || ctx.graphics_mut(|g| g.entry(layer).next_idx().0);
    let ime = ctx.output(|o| o.ime);
    let start = next();
    let r = add(ui);
    let end = next();
    let rect = rect(&r);
    let sum = rect.left() + rect.right();
    let mirrored = i18n::rtl();
    ctx.graphics_mut(|g| {
        let list = g.entry(layer);
        for i in start..end {
            list.mutate_shape(ShapeIdx(i), |s| {
                if done {
                    each_text(&mut s.shape, &mut |t| t.underline = DONE);
                }
                // Mirrored here and once more with the whole frame, it is only moved.
                if mirrored {
                    flip(&mut s.shape, sum);
                    flip_rect(&mut s.clip_rect, sum);
                }
            });
        }
    });
    if mirrored {
        ctx.output_mut(|o| {
            if o.ime != ime {
                flip_ime(o, sum);
            }
        });
        state(&ctx).lock().unwrap().next.push(Island { rect, layer });
    }
    r
}

fn flip_ime(out: &mut egui::PlatformOutput, sum: f32) {
    if let Some(ime) = &mut out.ime {
        flip_rect(&mut ime.rect, sum);
        flip_rect(&mut ime.cursor_rect, sum);
    }
}

fn screen(ctx: &Context) -> f32 {
    let r = ctx.viewport_rect();
    r.left() + r.right()
}

/// Mirror the input of a frame.
pub fn before(ctx: &Context, raw: &mut egui::RawInput) {
    let state = state(ctx);
    let mut state = state.lock().unwrap();
    state.islands = std::mem::take(&mut state.next);
    if !i18n::rtl() {
        state.held = None;
        return;
    }
    let sum = raw.screen_rect.map_or_else(|| screen(ctx), |r| r.left() + r.right());
    if let Some(gaps) = &mut raw.safe_area_insets {
        std::mem::swap(&mut gaps.0.left, &mut gaps.0.right);
    }
    for e in &mut raw.events {
        match e {
            Event::PointerMoved(pos) | Event::Touch { pos, .. } | Event::MiddleClickPaste { pos, .. } => *pos = state.find(ctx, *pos, sum),
            Event::PointerButton { pos, pressed, .. } => {
                let flat = Pos2::new(sum - pos.x, pos.y);
                if *pressed && state.held.is_none() {
                    state.held = Some(state.at(ctx, flat));
                }
                *pos = state.find(ctx, *pos, sum);
                if !*pressed {
                    state.held = None;
                }
            }
            Event::MouseMoved(by) => by.x = -by.x,
            Event::MouseWheel { delta, .. } => delta.x = -delta.x,
            _ => {}
        }
    }
}

impl State {
    /// The island at a place, unless something else is in front.
    fn at(&self, ctx: &Context, flat: Pos2) -> Option<Rect> {
        let over = self.islands.iter().find(|i| i.rect.contains(flat))?;
        (ctx.layer_id_at(flat) == Some(over.layer)).then_some(over.rect)
    }

    /// Where the layout has what the user sees at `pos`.
    fn find(&self, ctx: &Context, pos: Pos2, sum: f32) -> Pos2 {
        let flat = Pos2::new(sum - pos.x, pos.y);
        // What was dragged out of a text box still belongs to it.
        match self.held.unwrap_or_else(|| self.at(ctx, flat)) {
            Some(r) => Pos2::new(r.left() + r.right() - flat.x, pos.y),
            None => flat,
        }
    }

    /// The text with its words in order, if that takes any change.
    fn arranged(&mut self, galley: &Arc<Galley>, mirrored: bool) -> Option<Arc<Galley>> {
        let words = galley.job.text.chars().any(bidi::is_digit) || bidi::has_rtl(&galley.job.text) || (mirrored && galley.job.text.chars().next().is_some_and(is_icon));
        if !words && !(mirrored && galley.rows.len() > 1) {
            return None;
        }
        let text = self.texts.entry(Arc::as_ptr(galley) as usize).or_insert_with(|| Text {
            _original: galley.clone(),
            arranged: Some(Arc::new(arrange(galley, mirrored))),
            seen: true,
        });
        text.seen = true;
        text.arranged.clone()
    }
}

/// A text with its words in order, for a window that [`after`] does not see.
#[cfg_attr(target_os = "android", allow(dead_code))]
pub fn in_order(galley: &Arc<Galley>) -> Arc<Galley> {
    Arc::new(arrange(galley, false))
}

/// Finish the output of a frame.
pub fn after(ctx: &Context, out: &mut egui::FullOutput) {
    let mirrored = i18n::rtl();
    let sum = screen(ctx);
    let state = state(ctx);
    let mut state = state.lock().unwrap();
    for s in &mut out.shapes {
        each_text(&mut s.shape, &mut |t| {
            if t.underline == DONE {
                t.underline = Stroke::NONE;
            } else if t.underline == TURNED {
                t.underline = Stroke::NONE;
                if mirrored {
                    turn(Arc::make_mut(&mut t.galley));
                }
            } else if let Some(g) = state.arranged(&t.galley, mirrored) {
                t.galley = g;
            }
        });
        if mirrored {
            flip(&mut s.shape, sum);
            flip_rect(&mut s.clip_rect, sum);
        }
    }
    state.texts.retain(|_, t| std::mem::take(&mut t.seen));
    if mirrored {
        flip_ime(&mut out.platform_output, sum);
        // Where a screen reader says things are.
        for (_, node) in out.platform_output.accesskit_update.iter_mut().flat_map(|u| &mut u.nodes) {
            if let Some(mut b) = node.bounds() {
                (b.x0, b.x1) = (f64::from(sum) - b.x1, f64::from(sum) - b.x0);
                node.set_bounds(b);
            }
        }
    }
}

/// The language was switched: what was arranged for the other one is of no use.
pub fn reset(ctx: &Context) {
    *state(ctx).lock().unwrap() = State::default();
    ctx.request_repaint();
}

/// The letters of the icon font.
fn is_icon(c: char) -> bool {
    matches!(c, '\u{E000}'..='\u{F8FF}')
}

/// The same text with the words of every line in the order they are read. On a `mirrored` screen lines
/// start on the right, and an icon in front of the text goes there too.
fn arrange(galley: &Galley, mirrored: bool) -> Galley {
    let mut out = galley.clone();
    let ends = galley.rect.left() + galley.rect.right();
    let text: Vec<char> = galley.job.text.chars().collect();
    // Lost when egui does something unexpected; the rest then stays as it is.
    let mut at = Some(0);
    let mut paragraph = None;
    for row in &mut out.rows {
        if let Some(start) = at {
            let right = *paragraph.get_or_insert_with(|| {
                let line: String = text[start..].iter().take_while(|c| **c != '\n').collect();
                bidi::starts_right(&line).unwrap_or(mirrored)
            });
            at = match_letters(&text[start..], &row.glyphs).map(|runs| {
                let end = start + runs.last().map_or(0, |r| r.letters.end);
                let line: String = text[start..end].iter().collect();
                order(row, &line, &runs, right, mirrored, galley.pixels_per_point);
                end
            });
            if row.ends_with_newline {
                at = at.map(|end| (end + 1).min(text.len()));
                paragraph = None;
            }
        }
        if mirrored {
            row.pos.x = ends - row.pos.x - row.size.x;
        }
    }
    out
}

/// Letters that egui shaped together, and the glyphs it made of them.
struct Run {
    letters: Range<usize>,
    glyphs: Range<usize>,
    /// The glyphs are in the opposite order of the letters.
    back: bool,
}

/// Which glyphs of a row are for which letters. Left to right there is one for each. Of a word from right
/// to left, egui has the shapes from left to right, so the last letter comes first, and then an empty
/// glyph for every letter but the first.
fn match_letters(text: &[char], glyphs: &[Glyph]) -> Option<Vec<Run>> {
    let empty = |g: &Glyph| g.advance_width == 0.0 && g.uv_rect.is_nothing();
    let backwards = |letters: &[char], glyphs: &[Glyph]| {
        let n = letters.len();
        // The first letter may have marks, which get glyphs of their own.
        (1..=n.min(4)).find_map(|first| {
            (1..=(2 * n).min(glyphs.len())).find(|&shapes| {
                let rest = glyphs.get(shapes..shapes + n - first);
                glyphs[shapes - 1].chr == letters[0] && rest.is_some_and(|r| r.iter().zip(&letters[first..]).all(|(g, c)| empty(g) && g.chr == *c))
            })
            .map(|shapes| shapes + n - first)
        })
    };
    let mut runs: Vec<Run> = Vec::new();
    let (mut c, mut g) = (0, 0);
    while g < glyphs.len() {
        let kind = |c: char| (bidi::joins_word(c), bidi::is_digit(c));
        let same = |i: &usize| kind(text[*i]) == kind(text[c]);
        // After an emoji, a joiner belongs to that.
        if c < text.len() && kind(text[c]) != (false, false) && !matches!(text[c], '\u{200C}' | '\u{200D}') {
            let end = (c..text.len()).take_while(same).count() + c;
            // Shorter when some of the letters come from another font.
            let (to, taken) = (c + 1..=end).rev().find_map(|to| Some((to, backwards(&text[c..to], &glyphs[g..])?)))?;
            runs.push(Run { letters: c..to, glyphs: g..g + taken, back: true });
            (c, g) = (to, g + taken);
        } else {
            // Cut-off text ends with an ellipsis that is not in it.
            text.get(c).filter(|c| **c != '\n')?;
            match runs.last_mut().filter(|r| !r.back) {
                Some(r) => (r.letters.end, r.glyphs.end) = (c + 1, g + 1),
                None => runs.push(Run { letters: c..c + 1, glyphs: g..g + 1, back: false }),
            }
            (c, g) = (c + 1, g + 1);
        }
    }
    Some(runs)
}

/// The glyphs of some letters, in the order they are drawn.
fn glyphs_of(letters: Range<usize>, runs: &[Run]) -> Vec<Range<usize>> {
    let mut out: Vec<Range<usize>> = Vec::new();
    for r in runs {
        let (from, to) = (letters.start.max(r.letters.start), letters.end.min(r.letters.end));
        if from >= to {
            continue;
        }
        if !r.back {
            let first = r.glyphs.start + from - r.letters.start;
            out.push(first..first + to - from);
        } else if to - from == r.letters.len() {
            out.insert(0, r.glyphs.clone());
        } else {
            // One digit of a number.
            let first = r.glyphs.start + r.letters.end - to;
            out.push(first..first + to - from);
        }
    }
    out
}

fn order(row: &mut PlacedRow, line: &str, runs: &[Run], right: bool, mirrored: bool, ppp: f32) {
    let icon = line.chars().next().filter(|c| is_icon(*c));
    if !bidi::has_rtl(line) && !line.chars().any(bidi::is_digit) && !(mirrored && icon.is_some()) {
        return;
    }
    let row = Arc::make_mut(&mut row.row);
    // From where to where some glyphs are.
    let extent = |glyphs: &Range<usize>| {
        let wide = row.glyphs[glyphs.clone()].iter().filter(|g| g.advance_width > 0.0);
        wide.fold(None, |e: Option<(f32, f32)>, g| {
            let (from, to) = e.unwrap_or((f32::MAX, f32::MIN));
            Some((from.min(g.pos.x), to.max(g.max_x())))
        })
    };
    let pinned = usize::from(icon.is_some());
    let text = &line[icon.map_or(0, char::len_utf8)..];
    let count = text.chars().count();
    // Where the text after the icon starts.
    let first = extent(&(pinned.min(row.glyphs.len())..row.glyphs.len())).map_or(0.0, |(from, _)| from);
    let icon_goes_right = mirrored && pinned == 1 && count > 0;
    let mut moves = Vec::new();
    let mut x = if icon_goes_right { 0.0 } else { first };
    for (part, turned) in bidi::order(text, right) {
        for glyphs in glyphs_of(part.start + pinned..part.end + pinned, runs) {
            let Some((from, to)) = extent(&glyphs) else { continue };
            moves.push((glyphs, x - from, turned.then_some(from + to)));
            x += to - from;
        }
    }
    if icon_goes_right {
        if let Some((from, to)) = extent(&(0..1)) {
            // With the same gap as on the other side.
            moves.push((0..1, x + first - to - from, None));
            x += first - from;
        }
    }
    // Widths don't add up exactly. Lines that start on the right have to be even there.
    let slack = if right || icon_goes_right { row.size.x - x } else { 0.0 };
    for (glyphs, by, turned) in moves {
        let by = ((by + slack) * ppp).round() / ppp;
        let start = row.glyphs[glyphs.start].first_vertex as usize;
        let end = row.glyphs.get(glyphs.end).map_or(row.visuals.glyph_vertex_range.end, |g| g.first_vertex as usize);
        for v in row.visuals.mesh.vertices.get_mut(start..end).into_iter().flatten() {
            if let Some(sum) = turned {
                flip_x(&mut v.pos.x, sum);
            }
            v.pos.x += by;
        }
        row.glyphs[glyphs].iter_mut().for_each(|g| g.pos.x += by);
    }
    row.visuals.mesh_bounds = row.visuals.mesh.calc_bounds();
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{epaint::text::LayoutJob, FontId, Rangef};

    /// What is where on a line, from left to right: every word, or letter that is no part of one.
    fn drawn(text: &str, mirrored: bool) -> Vec<String> {
        let mut words = Vec::new();
        with_fonts(|ui| {
            let text = bidi::apart(text);
            let job = LayoutJob::simple_singleline(text.to_string(), FontId::proportional(14.0), Color32::WHITE);
            let g = ui.painter().layout_job(job);
            let a = arrange(&g, mirrored);
            assert!((a.rows[0].size.x - g.rows[0].size.x).abs() < 0.01);
            // By where the ink is.
            let row = &a.rows[0];
            let letters: Vec<char> = text.chars().collect();
            let runs = match_letters(&letters, &g.rows[0].glyphs).expect("egui's letters");
            assert_eq!(runs.last().map(|r| (r.letters.end, r.glyphs.end)), Some((letters.len(), row.glyphs.len())));
            let mut at = 0;
            let mut parts: Vec<(f32, String)> = Vec::new();
            for word in letters.split_inclusive(|c| *c == ' ') {
                let range = at..at + word.len();
                at = range.end;
                let mut ink = Rangef::NOTHING;
                for r in glyphs_of(range, &runs) {
                    let start = row.glyphs[r.start].first_vertex as usize;
                    let end = row.glyphs.get(r.end).map_or(row.visuals.glyph_vertex_range.end, |g| g.first_vertex as usize);
                    row.visuals.mesh.vertices[start..end].iter().for_each(|v| ink = Rangef::new(ink.min.min(v.pos.x), ink.max.max(v.pos.x)));
                }
                assert!(ink.min > -2.0 && ink.max < row.size.x + 2.0, "{word:?} at {ink:?} of {}", row.size.x);
                parts.push((ink.min, word.iter().collect::<String>().trim().to_string()));
            }
            parts.sort_by(|a, b| a.0.total_cmp(&b.0));
            words = parts.into_iter().map(|(_, w)| w).collect();
        });
        words
    }

    fn with_fonts(mut job: impl FnMut(&mut Ui)) {
        let ctx = Context::default();
        crate::theme::apply(&ctx);
        for _ in 0..2 {
            let mut out = ctx.run_ui(Default::default(), |ui| job(ui));
            out.textures_delta.clear();
        }
    }

    #[test]
    fn words_are_in_reading_order() {
        assert_eq!(drawn("یک دو سه", false), ["سه", "دو", "یک"]);
        assert_eq!(drawn("hello there you", true), ["hello", "there", "you"]);
        // Numbers and English in a Persian line, and the other way round.
        assert_eq!(drawn("ساعت 21 بیا", false), ["بیا", "21", "ساعت"]);
        assert_eq!(drawn("با new server وصل", true), ["وصل", "new", "server", "با"]);
        assert_eq!(drawn("Lyric - آهنگ قشنگ", true), ["Lyric", "-", "قشنگ", "آهنگ"]);
        // The name does not decide where the line starts.
        assert_eq!(drawn("\u{200F}\u{2068}Ali Reza\u{2069} وصل شد", true), ["شد", "وصل", "\u{200F}\u{2068}Ali", "Reza\u{2069}"]);
    }

    #[test]
    fn icons_stay_in_front() {
        assert_eq!(drawn("\u{E000} یک دو", false), ["\u{E000}", "دو", "یک"]);
        assert_eq!(drawn("\u{E000} یک دو", true), ["دو", "یک", "\u{E000}"]);
        assert_eq!(drawn("\u{E000} 3", true), ["3", "\u{E000}"]);
        assert_eq!(drawn("\u{E000} 3", false), ["\u{E000}", "3"]);
    }

    /// The letters that can be seen, from left to right.
    fn seen(g: &Galley) -> String {
        let mut v: Vec<_> = g.rows[0].glyphs.iter().filter(|g| !g.uv_rect.is_nothing()).map(|g| (g.pos.x, g.chr)).collect();
        v.sort_by(|a, b| a.0.total_cmp(&b.0));
        v.into_iter().map(|(_, c)| c).collect()
    }

    #[test]
    fn persian_numbers_are_not_turned_around() {
        with_fonts(|ui| {
            let layout = |t: &str| {
                let job = LayoutJob::simple_singleline(bidi::apart(t).to_string(), FontId::proportional(14.0), Color32::WHITE);
                arrange(&ui.painter().layout_job(job), true)
            };
            assert_eq!(seen(&ui.painter().layout_no_wrap("۱۲".into(), FontId::proportional(14.0), Color32::WHITE)), "۲۱", "egui got better");
            assert_eq!(seen(&layout("۱۲۲۵")), "۱۲۲۵");
            assert_eq!(seen(&layout("۱۲:۳۰")), "۱۲:۳۰");
            // In a sentence they come before (left of) the word.
            assert!(seen(&layout("قسمت۱۲۲۵")).starts_with("۱۲۲۵"));
            assert!(seen(&layout("قسمت ۱۲۲۵ بود")).contains("۱۲۲۵"));
        });
    }

    #[test]
    fn lines_start_at_the_same_place() {
        with_fonts(|ui| {
            let g = ui.painter().layout(["دو"; 20].join(" "), FontId::proportional(14.0), Color32::WHITE, 100.0);
            let a = arrange(&g, true);
            let starts: Vec<f32> = a.rows.iter().map(|r| r.pos.x + r.visuals.mesh.calc_bounds().right()).collect();
            assert!(starts.len() > 3 && starts.iter().all(|s| (s - starts[0]).abs() <= 1.0), "{starts:?}");
        });
    }

    #[test]
    fn finds_the_letters_of_hard_words() {
        with_fonts(|ui| {
            for text in ["لا", "بچه\u{200C}ها", "مُحَمَّد علی", "آره!", "می\u{200C}خواهم، نه؟", "a لا b", "😀 سلام 👨\u{200D}👩\u{200D}👧", "ثبت‌نام ۲۰ نفر", "ﷲ", "کتابِ من"] {
                let text = bidi::apart(text);
                let g = ui.painter().layout_job(LayoutJob::simple_singleline(text.to_string(), FontId::proportional(14.0), Color32::WHITE));
                let letters: Vec<char> = text.chars().collect();
                let runs = match_letters(&letters, &g.rows[0].glyphs);
                assert_eq!(runs.and_then(|r| r.last().map(|r| r.letters.end)), Some(letters.len()), "{text}");
            }
        });
    }

    /// Every line of a long message has the words that belong there.
    #[test]
    fn long_messages_keep_their_words() {
        with_fonts(|ui| {
            let words = ["سلام", "بچه\u{200C}ها", "امشب", "ساعت", "۲۱", "بازی", "می\u{200C}کنیم", "server", "جدید", "را", "امتحان", "کنید", "ههههههههههههههههههههههههههههههههههههههههههههههههههه"];
            let text = bidi::apart(&words.join(" ")).to_string();
            let g = ui.painter().layout(text.clone(), FontId::proportional(14.0), Color32::WHITE, 200.0);
            assert!(g.rows.len() > 3);
            let letters: Vec<char> = text.chars().collect();
            let mut at = 0;
            for row in &g.rows {
                at += match_letters(&letters[at..], &row.glyphs).expect("egui's letters").last().map_or(0, |r| r.letters.end);
            }
            assert_eq!(at, letters.len());
        });
    }

    #[test]
    fn lines_of_a_paragraph_start_on_the_right() {
        with_fonts(|ui| {
            let g = ui.painter().layout("یک دو سه چهار پنج شش هفت هشت".into(), FontId::proportional(14.0), Color32::WHITE, 90.0);
            assert!(g.rows.len() > 1);
            let a = arrange(&g, true);
            for (before, now) in g.rows.iter().zip(&a.rows) {
                assert!((now.pos.x + now.size.x - (g.rect.right() - before.pos.x + g.rect.left())).abs() < 0.01);
            }
        });
    }

    #[test]
    fn mirroring_twice_changes_nothing() {
        let rect = Rect::from_min_max(Pos2::new(10.0, 0.0), Pos2::new(30.0, 5.0));
        let mut s = Shape::Vec(vec![
            Shape::rect_filled(rect, egui::CornerRadius { nw: 1, ne: 2, sw: 3, se: 4 }, Color32::WHITE),
            Shape::line(vec![Pos2::new(1.0, 1.0), Pos2::new(2.0, 3.0), Pos2::new(7.0, 0.0)], Stroke::new(1.0, Color32::WHITE)),
        ]);
        let before = s.clone();
        flip(&mut s, 100.0);
        let Shape::Vec(all) = &s else { unreachable!() };
        let Shape::Rect(r) = &all[0] else { unreachable!() };
        assert_eq!((r.rect.left(), r.rect.right(), r.corner_radius.nw), (70.0, 90.0, 2));
        let Shape::Path(p) = &all[1] else { unreachable!() };
        assert_eq!(p.points.iter().map(|p| p.x).collect::<Vec<_>>(), [93.0, 94.0, 99.0], "moved, not mirrored");
        flip(&mut s, 100.0);
        assert_eq!(s, before);
    }
}
