//! Right-to-left text. egui shapes each Persian, Arabic or Hebrew word correctly but places the
//! words left to right, so sentences come out backwards. Until it does this itself, we hand it
//! text whose words are already in the order they should appear on screen.
//!
//! Only for drawing: the result must not be copied, searched or sent.

use std::borrow::Cow;

use eframe::egui::{Color32, FontId, Ui};
use unicode_bidi::{bidi_class, BidiClass, BidiInfo};

pub fn has_rtl(text: &str) -> bool {
    text.chars().any(|c| matches!(bidi_class(c), BidiClass::R | BidiClass::AL))
}

fn is_digit(c: char) -> bool {
    matches!(c, '\u{0660}'..='\u{0669}' | '\u{06F0}'..='\u{06F9}')
}

/// Drawn from the same fallback font as the letters around it, so egui shapes it with them.
fn joins_word(c: char) -> bool {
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

/// One line of text in visual order.
pub fn visual(line: &str) -> Cow<'_, str> {
    if !has_rtl(line) {
        return Cow::Borrowed(line);
    }
    let info = BidiInfo::new(line, None);
    let mut out = String::with_capacity(line.len() + 8);
    let mut push = |part: &str| {
        // Digits touching a word would be shaped as part of it, and flip. Keep them apart.
        if let (Some(a), Some(b)) = (out.chars().last(), part.chars().next()) {
            if (is_digit(a) && joins_word(b)) || (joins_word(a) && is_digit(b)) {
                out.push('\u{200A}');
            }
        }
        out.push_str(part);
    };
    for para in &info.paragraphs {
        let (levels, runs) = info.visual_runs(para, para.range.clone());
        for run in runs {
            let text = &line[run.clone()];
            if !levels[run.start].is_rtl() {
                push(text);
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
                let part = &text[start..end];
                let mut chars = part.chars();
                match (chars.next(), chars.next()) {
                    (Some(c), None) => push(mirrored(c).encode_utf8(&mut [0; 4])),
                    _ => push(part),
                }
                end = start;
            }
        }
    }
    Cow::Owned(out)
}

/// Text of any length, broken into lines of at most `width` and each line in visual order.
pub fn visual_wrapped<'a>(ui: &Ui, text: &'a str, font: FontId, width: f32) -> Cow<'a, str> {
    if !has_rtl(text) {
        return Cow::Borrowed(text);
    }
    // Lines have to be broken in reading order, before the words change places.
    let galley = ui.painter().layout(text.to_owned(), font, Color32::WHITE, width);
    let mut chars = text.chars();
    let lines: Vec<String> = galley
        .rows
        .iter()
        .map(|row| {
            let line: String = chars.by_ref().take(row.char_count_including_newline().into()).collect();
            visual(line.trim_end_matches('\n')).into_owned()
        })
        .collect();
    Cow::Owned(lines.join("\n"))
}

#[cfg(test)]
mod tests {
    use super::visual;

    #[test]
    fn orders_words_for_drawing() {
        assert_eq!(visual("hello there"), "hello there");
        assert_eq!(visual("علی رضایی"), "رضایی علی");
        // The comma belongs to its word; egui moves it to the correct side.
        assert_eq!(visual("سلام، من آنلاینم"), "آنلاینم من سلام،");
        // Punctuation from another font has to be placed, and brackets mirrored.
        assert_eq!(visual("سلام!"), "!سلام");
        assert_eq!(visual("آهنگ (زنده)"), "(زنده) آهنگ");
        // Numbers and Latin keep their own direction.
        assert_eq!(visual("ساعت 21 بیا"), "بیا 21 ساعت");
        assert_eq!(visual("Lyric - آهنگ قشنگ"), "Lyric - قشنگ آهنگ");
        assert_eq!(visual("قسمت۲"), "۲\u{200A}قسمت");
        // A half-space keeps both parts in one word.
        assert_eq!(visual("بچه‌ها سلام"), "سلام بچه‌ها");
    }
}
