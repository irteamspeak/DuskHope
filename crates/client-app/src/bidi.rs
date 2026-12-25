//! Right-to-left text. egui shapes each Persian, Arabic or Hebrew word correctly but places the
//! words left to right, so sentences come out backwards. Until it does this itself, `mirror.rs` moves the
//! words of finished texts to where [`order`] says. In a text box the cursor has to follow too, so
//! [`edit`] places the words itself.

use std::{borrow::Cow, ops::Range, sync::Arc};

use eframe::{
    egui::{
        self,
        text::{CCursor, CCursorRange, LayoutJob},
        Align2, Color32, FontId, Galley, Key, Response, TextBuffer, TextEdit, Ui,
    },
    epaint::text::Glyph,
};
use crate::{i18n, mirror};
use unicode_bidi::{bidi_class, BidiClass, BidiInfo, Level};

pub fn has_rtl(text: &str) -> bool {
    text.chars().any(|c| matches!(bidi_class(c), BidiClass::R | BidiClass::AL))
}

pub fn is_digit(c: char) -> bool {
    matches!(c, '\u{0660}'..='\u{0669}' | '\u{06F0}'..='\u{06F9}')
}

/// Drawn from the same fallback font as the letters around it, so egui shapes it with them.
pub fn joins_word(c: char) -> bool {
    let block = matches!(c, '\u{0590}'..='\u{08FF}' | '\u{FB1D}'..='\u{FDFF}' | '\u{FE70}'..='\u{FEFF}' | '\u{200C}' | '\u{200D}');
    (block && !is_digit(c)) || bidi_class(c) == BidiClass::NSM
}

fn mirrored(c: char) -> char {
    match c {
        '(' => ')',
        ')' => '(',
        '[' => ']',
        ']' => '[',
        '{' => '}',
        '}' => '{',
        '<' => '>',
        '>' => '<',
        '«' => '»',
        '»' => '«',
        c => c,
    }
}

/// A piece of a line that egui draws correctly by itself.
struct Part {
    /// Bytes of the line.
    range: Range<usize>,
    rtl: bool,
}

/// The pieces of a line, from left to right. Without `right`, its first word decides where it starts.
fn parts(line: &str, right: Option<bool>) -> Vec<Part> {
    let info = BidiInfo::new(line, right.map(|r| if r { Level::rtl() } else { Level::ltr() }));
    let mut out = Vec::new();
    for para in &info.paragraphs {
        let (levels, runs) = info.visual_runs(para, para.range.clone());
        for run in runs {
            let text = &line[run.clone()];
            if !levels[run.start].is_rtl() {
                // egui turns Persian numbers around like words, so they go digit by digit.
                let mut start = run.start;
                for (i, c) in text.char_indices().filter(|(_, c)| is_digit(*c)) {
                    let (digit, end) = (run.start + i, run.start + i + c.len_utf8());
                    out.extend([start..digit, digit..end].into_iter().filter(|r| !r.is_empty()).map(|range| Part { range, rtl: false }));
                    start = end;
                }
                if start < run.end {
                    out.push(Part { range: start..run.end, rtl: false });
                }
                continue;
            }
            // Whole words stay as they are (egui flips those), their order is reversed.
            let mut end = text.len();
            while end > 0 {
                let mut start = end;
                for (i, c) in text[..end].char_indices().rev() {
                    if !joins_word(c) && start < end {
                        break;
                    }
                    start = i;
                    if !joins_word(c) {
                        break;
                    }
                }
                out.push(Part { range: run.start + start..run.start + end, rtl: true });
                end = start;
            }
        }
    }
    out
}

/// The text of a part as it is drawn.
fn drawn(line: &str, part: &Part) -> String {
    let text = &line[part.range.clone()];
    let mut chars = text.chars();
    match (chars.next(), chars.next()) {
        (Some(c), None) if part.rtl => mirrored(c).to_string(),
        _ => text.to_string(),
    }
}

/// The pieces of a line that egui draws correctly by themselves, from left to right: which letters (not
/// bytes), and whether they are a bracket that has to be turned around. `right`: the line starts there.
pub fn order(line: &str, right: bool) -> Vec<(Range<usize>, bool)> {
    let letter = |byte: usize| line[..byte].chars().count();
    parts(line, Some(right))
        .into_iter()
        .map(|p| {
            let turned = p.rtl && drawn(line, &p) != line[p.range.clone()];
            (letter(p.range.start)..letter(p.range.end), turned)
        })
        .collect()
}

/// Whether a text starts on the right: its first word decides. `None` when there are only numbers and signs.
pub fn starts_right(text: &str) -> Option<bool> {
    // Icons are letters to Unicode, but say nothing.
    text.chars().filter(|c| !matches!(c, '\u{E000}'..='\u{F8FF}')).find_map(|c| match bidi_class(c) {
        BidiClass::R | BidiClass::AL => Some(true),
        BidiClass::L => Some(false),
        _ => None,
    })
}

/// Text the way egui can handle it, with hair spaces in two places: between a digit and a word, or it
/// would be shaped as part of the word, and in endless words, so that there is a place to break the line.
pub fn apart(text: &str) -> Cow<'_, str> {
    const LONGEST: usize = 20;
    let touch = |a: char, b: char| (is_digit(a) && joins_word(b)) || (joins_word(a) && is_digit(b));
    let mut out = String::new();
    let (mut last, mut letters, mut copied) = (' ', 0, 0);
    for (i, c) in text.char_indices() {
        letters = if joins_word(c) && c != '\u{200C}' { letters + 1 } else { 0 };
        if touch(last, c) || letters > LONGEST {
            out.push_str(&text[copied..i]);
            out.push('\u{200A}');
            (copied, letters) = (i, 1);
        }
        last = c;
    }
    if copied == 0 {
        return Cow::Borrowed(text);
    }
    out.push_str(&text[copied..]);
    Cow::Owned(out)
}

/// Lay out one line for a text box: every word in its place, and for every letter of `line` the place
/// of the cursor in front of it, which egui then finds as usual.
fn galley(ui: &Ui, line: &str, font: &FontId, color: Color32) -> Arc<Galley> {
    let layout = |text: String| {
        let mut job = LayoutJob::simple_singleline(text, font.clone(), color);
        job.keep_trailing_whitespace = true;
        ui.painter().layout_job(job)
    };
    let whole = layout(line.to_owned());
    if !has_rtl(line) {
        return whole;
    }
    let ppp = ui.ctx().pixels_per_point();
    let mut width = 0.0;
    // Where each part starts on screen.
    let mut placed: Vec<(Part, Arc<Galley>, f32)> = Vec::new();
    for part in parts(line, None) {
        let g = layout(drawn(line, &part));
        let x = width;
        width = ((x + g.size().x) * ppp).round() / ppp;
        placed.push((part, g, x));
    }
    placed.sort_by_key(|(part, ..)| part.range.start);

    let mut out = Galley::clone(&whole);
    out.rows.truncate(1);
    let row = Arc::make_mut(&mut out.rows[0].row);
    row.glyphs.clear();
    row.visuals.mesh.clear();
    let mut end = 0.0;
    for (part, g, x) in &placed {
        let Some(from) = g.rows.first() else { continue };
        let first_vertex = row.visuals.mesh.vertices.len() as u32;
        let mut mesh = from.visuals.mesh.clone();
        mesh.translate(egui::vec2(*x, 0.0));
        row.visuals.mesh.append(mesh);
        let Some(like) = from.glyphs.first() else { continue };
        let text = &line[part.range.clone()];
        let edges = if part.rtl {
            word_edges(text, &from.glyphs, g.size().x)
        } else {
            from.glyphs.iter().map(|g| (g.pos.x, g.max_x())).collect()
        };
        for (i, (chr, (start, stop))) in text.chars().zip(edges).enumerate() {
            let mut glyph = *from.glyphs.get(i).unwrap_or(like);
            glyph.chr = chr;
            glyph.pos.x = x + start;
            glyph.advance_width = stop - start;
            glyph.first_vertex = first_vertex + if part.rtl { 0 } else { glyph.first_vertex };
            end = x + stop;
            row.glyphs.push(glyph);
        }
    }
    // egui puts the cursor at the end of the text there.
    row.size.x = end;
    row.visuals.glyph_index_start = 0;
    row.visuals.glyph_vertex_range = 0..row.visuals.mesh.vertices.len();
    row.visuals.mesh_bounds = row.visuals.mesh.calc_bounds();
    (out.mesh_bounds, out.num_vertices, out.num_indices) =
        (row.visuals.mesh_bounds, row.visuals.mesh.vertices.len(), row.visuals.mesh.indices.len());
    out.rect.max.x = out.rect.min.x + width;
    out.elided = false;
    Arc::new(out)
}

/// Where the letters of a right-to-left word start (on the right) and stop.
fn word_edges(word: &str, glyphs: &[Glyph], width: f32) -> Vec<(f32, f32)> {
    let wide = |c: char| bidi_class(c) != BidiClass::NSM && !matches!(c, '\u{200C}' | '\u{200D}');
    let letters = word.chars().filter(|c| wide(*c)).count();
    // egui has them from left to right, followed by empty ones.
    let mut drawn: Vec<(f32, f32)> = glyphs.iter().filter(|g| g.advance_width > 0.0).map(|g| (g.max_x(), g.pos.x)).collect();
    drawn.reverse();
    if drawn.len() != letters {
        // Some share a shape, like لا.
        let step = width / letters.max(1) as f32;
        drawn = (0..letters).map(|i| (width - step * i as f32, width - step * (i + 1) as f32)).collect();
    }
    let mut drawn = drawn.into_iter();
    let mut last = width;
    word.chars()
        .map(|c| {
            let edges = if wide(c) { drawn.next() } else { None }.unwrap_or((last, last));
            last = edges.1;
            edges
        })
        .collect()
}

/// The place in the text nearest to `x`.
fn cursor_at(galley: &Galley, x: f32) -> usize {
    let Some(row) = galley.rows.first() else { return 0 };
    let places = row.glyphs.iter().map(|g| g.pos.x).chain([row.size.x]);
    let near = places.enumerate().min_by(|(_, a), (_, b)| (a - x).abs().total_cmp(&(b - x).abs()));
    near.map_or(0, |(i, _)| i)
}

/// The word around a place in the text.
fn word_at(text: &str, at: usize) -> Range<usize> {
    let chars: Vec<char> = text.chars().collect();
    let inside = |c: &char| c.is_alphanumeric() || joins_word(*c);
    let start = chars[..at].iter().rposition(|c| !inside(c)).map_or(0, |i| i + 1);
    let end = chars[at..].iter().position(|c| !inside(c)).map_or(chars.len(), |i| at + i);
    start..end
}

/// A text box of one line that can also hold right-to-left text. `build` sets it up.
pub fn edit(ui: &mut Ui, id: Option<egui::Id>, text: &mut String, build: impl FnOnce(TextEdit<'_>) -> TextEdit<'_>) -> Response {
    let empty = text.is_empty(); // then it shows a hint, which is like any other text
    mirror::island(ui, !empty, |ui| edit_text(ui, id, text, build), |r| r.rect)
}

fn edit_text(ui: &mut Ui, id: Option<egui::Id>, text: &mut String, build: impl FnOnce(TextEdit<'_>) -> TextEdit<'_>) -> Response {
    let id = id.unwrap_or_else(|| ui.make_persistent_id(ui.next_auto_id()));
    if !has_rtl(text) {
        let hint = text.is_empty() && i18n::rtl();
        let edit = build(TextEdit::singleline(text)).id(id);
        return ui.add(if hint { edit.align(Align2::RIGHT_CENTER) } else { edit });
    }
    let right = starts_right(text).unwrap_or_default();
    if right && ui.memory(|m| m.has_focus(id)) {
        // The next letter is on the left.
        ui.input_mut(|i| {
            for e in &mut i.events {
                if let egui::Event::Key { key, .. } = e {
                    *key = match *key {
                        Key::ArrowLeft => Key::ArrowRight,
                        Key::ArrowRight => Key::ArrowLeft,
                        k => k,
                    };
                }
            }
        });
    }
    let font = egui::TextStyle::Body.resolve(ui.style());
    let color = ui.visuals().override_text_color.unwrap_or_else(|| ui.visuals().widgets.inactive.text_color());
    let mut layouter = |ui: &Ui, text: &dyn TextBuffer, _: f32| galley(ui, text.as_str(), &font, color);
    let mut edit = build(TextEdit::singleline(text)).id(id).layouter(&mut layouter);
    if right {
        edit = edit.align(Align2::RIGHT_CENTER);
    }
    let mut out = edit.show(ui);

    // egui looks for the letter under the pointer from left to right.
    let r = &out.response.response;
    if let Some(pos) = r.interact_pointer_pos() {
        let at = cursor_at(&out.galley, pos.x - out.galley_pos.x);
        let anchor = id.with("anchor");
        let range = if r.double_clicked() {
            let word = word_at(text, at.min(text.chars().count()));
            Some(CCursorRange::two(CCursor::new(word.start), CCursor::new(word.end)))
        } else if ui.input(|i| i.pointer.primary_pressed()) {
            ui.data_mut(|d| d.insert_temp(anchor, at));
            Some(CCursorRange::one(CCursor::new(at)))
        } else if r.dragged() {
            let from = ui.data(|d| d.get_temp(anchor)).unwrap_or(at);
            Some(CCursorRange::two(CCursor::new(from), CCursor::new(at)))
        } else {
            None
        };
        if range.is_some() {
            out.state.cursor.set_char_range(range);
            out.state.store(ui.ctx(), id);
            ui.ctx().request_repaint();
        }
    }
    out.response.response
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Where the cursor goes in front of each letter, and at the end.
    fn places(line: &str) -> (Vec<f32>, f32) {
        let ctx = egui::Context::default();
        let mut got = None;
        let mut out = ctx.run_ui(Default::default(), |ui| {
            let g = galley(ui, line, &FontId::proportional(14.0), Color32::WHITE);
            let row = &g.rows[0];
            assert_eq!(row.glyphs.iter().map(|g| g.chr).collect::<String>(), line);
            assert!(row.glyphs.iter().all(|g| g.first_vertex as usize <= row.visuals.mesh.vertices.len()));
            let places: Vec<f32> = row.glyphs.iter().map(|g| g.pos.x).chain([row.size.x]).collect();
            for x in &places {
                assert_eq!(places[cursor_at(&g, *x)], *x);
            }
            got = Some((places, g.size().x));
        });
        out.textures_delta.clear();
        got.unwrap()
    }

    #[test]
    fn the_cursor_follows_the_text() {
        let falls = |p: &[f32]| p.windows(2).all(|w| w[1] < w[0]);
        let rises = |p: &[f32]| p.windows(2).all(|w| w[1] > w[0]);

        let (p, width) = places("سلام خوبی");
        assert_eq!((p[0], p[9]), (width, 0.0));
        assert!(falls(&p), "{p:?}");
        // A new letter, or a space, goes to the left.
        let (p, width) = places("سلام ");
        assert_eq!((p[0], p[5]), (width, 0.0));

        let (p, _) = places("hello");
        assert!(rises(&p), "{p:?}");

        // English in a Persian line: the line starts on the right, the word on its left.
        let (p, width) = places("سلام ok خوبی");
        assert_eq!((p[0], p[12]), (width, 0.0));
        assert!(falls(&p[..5]) && rises(&p[5..7]) && falls(&p[7..]), "{p:?}");
        assert!(p[5] < p[4]);

        // Letters without a width of their own.
        let (p, _) = places("بچه\u{200C}ها");
        assert_eq!(p[3], p[4]);
    }

    #[test]
    fn finds_words() {
        assert_eq!(word_at("سلام خوبی", 2), 0..4);
        assert_eq!(word_at("سلام خوبی", 9), 5..9);
        assert_eq!(word_at("a  b", 2), 2..2);
    }

    /// Types and clicks like a user.
    #[test]
    fn typing_and_clicking() {
        use egui::{pos2, vec2, Event, Pos2, RawInput, Rect};
        let ctx = egui::Context::default();
        let mut text = String::new();
        let mut rect = Rect::NOTHING;
        let mut time = 0.0;
        let mut frame = |events: Vec<Event>, text: &mut String| {
            time += 1.0;
            let input = RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(400.0, 100.0))), events, time: Some(time), ..Default::default() };
            let mut out = ctx.run_ui(input, |ui| {
                let r = edit(ui, None, text, |e| e.desired_width(300.0));
                if time < 2.0 {
                    r.request_focus();
                }
                rect = r.rect;
            });
            out.textures_delta.clear();
            rect
        };
        let typed = |s: &str| vec![Event::Text(s.into())];
        let press = |key| vec![Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers: Default::default() }];
        frame(vec![], &mut text);
        for s in ["س", "ل", "ا", "م", " ", "ع", "ل", "ی"] {
            frame(typed(s), &mut text);
        }
        assert_eq!(text, "سلام علی");
        frame(press(Key::Backspace), &mut text);
        assert_eq!(text, "سلام عل");
        // Left goes on, so it does nothing at the end; right goes back.
        frame(press(Key::ArrowLeft), &mut text);
        frame(press(Key::ArrowRight), &mut text);
        frame(typed("X"), &mut text);
        assert_eq!(text, "سلام عXل");
        frame(press(Key::Backspace), &mut text);
        // The line starts at the right end of the box.
        let r = frame(vec![], &mut text);
        for (x, want) in [(r.right() - 1.0, "1سلام عل"), (r.left() + 5.0, "سلام عل1")] {
            let button = |pressed| Event::PointerButton { pos: pos2(x, r.center().y), button: egui::PointerButton::Primary, pressed, modifiers: Default::default() };
            frame(vec![Event::PointerMoved(pos2(x, r.center().y))], &mut text);
            frame(vec![button(true)], &mut text);
            frame(vec![button(false)], &mut text);
            frame(typed("1"), &mut text);
            assert_eq!(text, want);
            frame(press(Key::Backspace), &mut text);
        }
    }

    #[test]
    fn orders_words_for_drawing() {
        let visual = |line: &str| -> String {
            let letters: Vec<char> = line.chars().collect();
            let turn = |(r, turned): (Range<usize>, bool)| letters[r].iter().map(|c| if turned { mirrored(*c) } else { *c }).collect::<String>();
            order(line, starts_right(line).unwrap_or_default()).into_iter().map(turn).collect()
        };
        assert_eq!(visual("hello there"), "hello there");
        assert_eq!(visual("علی رضایی"), "رضایی علی");
        // The comma belongs to its word; egui moves it to the correct side.
        assert_eq!(visual("سلام، من آنلاینم"), "آنلاینم من سلام،");
        // Punctuation from another font has to be placed, and brackets turned around.
        assert_eq!(visual("سلام!"), "!سلام");
        assert_eq!(visual("آهنگ (زنده)"), "(زنده) آهنگ");
        // Numbers and Latin keep their own direction.
        assert_eq!(visual("ساعت 21 بیا"), "بیا 21 ساعت");
        assert_eq!(visual("Lyric - آهنگ قشنگ"), "Lyric - قشنگ آهنگ");
        assert_eq!(visual("قسمت۲"), "۲قسمت");
        // A half-space keeps both parts in one word.
        assert_eq!(visual("بچه‌ها سلام"), "سلام بچه‌ها");
    }

    #[test]
    fn keeps_digits_apart_from_words() {
        assert_eq!(apart("قسمت۲"), "قسمت\u{200A}۲");
        assert_eq!(apart("۲ بار"), "۲ بار");
        assert_eq!(apart("part2"), "part2");
        let laugh = "ه".repeat(45);
        assert_eq!(apart(&laugh).split('\u{200A}').map(|p| p.chars().count()).collect::<Vec<_>>(), [20, 20, 5]);
    }
}
