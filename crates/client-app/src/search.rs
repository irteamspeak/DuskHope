//! Searching in the open chat: what counts as the same text, which lines have it, and getting there.

use std::{
    collections::HashMap,
    ops::Range,
    time::{Duration, Instant},
};

pub use duskhope_client_core::text::{fold, Query};
use duskhope_client_core::{
    text::{letters, unseen},
    Change, ChannelId, LineId,
};

use crate::{bidi, session::ChatLine};

/// How long a line that was gone to stays lit, and how long that takes to fade, in seconds.
const LIT: (f32, f32) = (1.2, 0.8);
/// Letters of a message in a result, and at most how many of them in front of what was found.
const SNIPPET: (usize, usize) = (160, 24);

/// How long after the last letter the server is asked.
const TYPED: Duration = Duration::from_millis(400);
/// The server looks for no more letters than this.
const LETTERS: usize = 100;

/// How a found message is shown.
pub trait Marks {
    fn marks(&self, text: &str) -> Vec<Range<usize>>;
    fn snippet(&self, text: &str) -> (String, Vec<Range<usize>>);
}

impl Marks for Query {
    /// The words of a text that have what is looked for. Whole ones: a Persian word can't be drawn in pieces.
    fn marks(&self, text: &str) -> Vec<Range<usize>> {
        let mut folded = String::new();
        // For every byte of `folded`, the letter it comes from.
        let mut from = Vec::new();
        for (at, c) in text.char_indices() {
            for l in letters(c) {
                folded.push(l);
                from.resize(folded.len(), at);
            }
        }
        let inside = |c: char| c.is_alphanumeric() || bidi::joins_word(c) || unseen(c);
        let mut found: Vec<Range<usize>> = Vec::new();
        for way in self.words.iter().flatten() {
            for (at, _) in folded.match_indices(way.as_str()) {
                let (first, last) = (from[at], from[at + way.len() - 1]);
                let start = text[..first].char_indices().rev().take_while(|(_, c)| inside(*c)).last().map_or(first, |(i, _)| i);
                let rest = text[last..].char_indices().skip(1);
                let end = rest.clone().find(|(_, c)| !inside(*c)).map_or(text.len(), |(i, _)| last + i);
                found.push(start..end);
            }
        }
        found.sort_by_key(|r| r.start);
        found.dedup_by(|next, last| {
            let touch = next.start <= last.end;
            if touch {
                last.end = last.end.max(next.end);
            }
            touch
        });
        found
    }

    /// The part of a message to show as a result, on one line, and what to mark in it.
    fn snippet(&self, text: &str) -> (String, Vec<Range<usize>>) {
        let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
        let first = self.marks(&line).first().map_or(0, |r| r.start);
        let start = match line[..first].char_indices().rev().nth(SNIPPET.1) {
            Some((far, _)) => line[far..first].find(' ').map_or(first, |i| far + i + 1),
            None => 0,
        };
        // In the direction of the whole message, not of the first word here.
        let mut out = String::from(if bidi::starts_right(&line) == Some(true) { '\u{200F}' } else { '\u{200E}' });
        out.extend((start > 0).then_some('…'));
        out.extend(line[start..].chars().take(SNIPPET.0));
        out.extend((line[start..].chars().nth(SNIPPET.0).is_some()).then_some('…'));
        let marks = self.marks(&out);
        (out, marks)
    }
}

/// Which chat: a private one, or else the channel's.
pub type Place = (Option<usize>, ChannelId);

struct Entry {
    line: u64,
    /// Empty for what is not searched.
    text: String,
}

/// The search in the open chat.
#[derive(Default)]
pub struct Search {
    pub open: bool,
    pub text: String,
    /// Put the cursor in the box.
    pub focus: bool,
    /// The results are in front of the chat.
    pub list: bool,
    /// The results are new: show the first.
    pub fresh: bool,
    pub query: Query,
    /// Places in the chat, newest first.
    pub hits: Vec<usize>,
    /// The line that was gone to last.
    pub at: Option<u64>,
    pub jump: Option<Jump>,
    place: Place,
    searched: String,
    index: Vec<Entry>,
    /// What the server found that is not in the chat here, the newest first.
    pub older: Vec<ChatLine>,
    /// It has not looked at everything yet.
    pub more: bool,
    /// We wait for it.
    pub asked: bool,
    typed: Option<Instant>,
}

impl Search {
    pub fn start(&mut self, place: Place) {
        if !self.open {
            *self = Self { open: true, place, jump: self.jump.take(), ..Default::default() };
        }
        (self.focus, self.list) = (true, true);
    }

    pub fn close(&mut self) {
        *self = Self { jump: self.jump.take(), ..Default::default() };
    }

    /// Take in what was typed and what came into the chat since the last time.
    pub fn update(&mut self, place: Place, lines: &[ChatLine]) {
        if self.place != place {
            return self.close();
        }
        let ends = |len, first: Option<u64>, last: Option<u64>| (len, first, last);
        let was = ends(self.index.len(), self.index.first().map(|e| e.line), self.index.last().map(|e| e.line));
        let new_lines = was != ends(lines.len(), lines.first().map(|l| l.id), lines.last().map(|l| l.id));
        if new_lines {
            let mut old: HashMap<u64, Entry> = std::mem::take(&mut self.index).into_iter().map(|e| (e.line, e)).collect();
            self.index = lines.iter().map(|l| old.remove(&l.id).unwrap_or_else(|| entry(l, place.0.is_some()))).collect();
        }
        let typed = self.searched != self.text;
        if typed {
            self.searched.clone_from(&self.text);
            self.query = Query::new(&self.text);
            (self.fresh, self.at) = (true, None);
            (self.older, self.more, self.asked, self.typed) = (Vec::new(), false, false, Some(Instant::now()));
        }
        if typed || new_lines {
            let found = self.index.iter().enumerate().rev().filter(|(_, e)| self.query.finds(&e.text) && !e.text.is_empty());
            self.hits = if self.query.is_empty() { Vec::new() } else { found.map(|(i, _)| i).collect() };
        }
    }

    /// How long to wait until the server is to be asked. `None` if it was.
    pub fn due(&self) -> Option<Duration> {
        self.typed.filter(|_| !self.query.is_empty()).map(|at| TYPED.saturating_sub(at.elapsed()))
    }

    /// What to ask the server for: what is older than the chat here, or than what it found so far.
    pub fn ask(&mut self, lines: &[ChatLine]) -> (String, Option<LineId>) {
        (self.typed, self.asked) = (None, true);
        let id = |l: &ChatLine| l.kept.as_ref().map(|k| k.id);
        let before = self.older.last().and_then(id).or_else(|| lines.iter().find_map(id));
        (self.text.chars().take(LETTERS).collect(), before)
    }

    /// The server's answer.
    pub fn found(&mut self, text: &str, lines: Vec<ChatLine>, more: bool) {
        if self.asked && self.text.chars().take(LETTERS).eq(text.chars()) {
            self.asked = false;
            self.more = more && !lines.is_empty();
            self.older.extend(lines);
        }
    }

    /// The server did not want to search now. It can be asked again.
    pub fn refused(&mut self) {
        self.more |= std::mem::take(&mut self.asked);
    }

    /// Look at all lines again.
    pub fn forget(&mut self) {
        self.index.clear();
    }

    pub fn changed(&mut self, id: LineId, change: &Change) {
        self.forget();
        if *change == Change::Gone {
            self.older.retain(|l| l.kept.as_ref().is_none_or(|k| k.id != id));
        }
    }

    /// Whether the results are to be shown instead of the chat.
    pub fn covers(&self) -> bool {
        self.open && self.list && !self.query.is_empty()
    }

    /// Show the chat at this result.
    pub fn go(&mut self, line: u64) {
        (self.at, self.list) = (Some(line), false);
        self.jump = Some(Jump::new(line));
    }

    /// Which of the results was gone to last.
    pub fn current(&self) -> Option<usize> {
        let at = self.at?;
        self.hits.iter().position(|&i| self.index.get(i).is_some_and(|e| e.line == at))
    }

    /// Go to the next older result.
    pub fn next(&mut self) {
        let next = self.current().map_or(0, |i| i + 1);
        if let Some(&i) = self.hits.get(next).or(self.hits.first()) {
            if let Some(line) = self.index.get(i).map(|e| e.line) {
                self.go(line);
            }
        }
    }
}

/// Who wrote it, what, and the names of the files. Of what the app itself says only pokes and files: in
/// private chats there is nothing else, and in channels it would be everybody who came and went.
fn entry(l: &ChatLine, private: bool) -> Entry {
    let searched = !l.system || private || l.file.is_some();
    let files = l.file.iter().chain(&l.more).filter(|_| !l.system).map(|f| &f.name);
    let text = if searched { [&l.from, &l.text].into_iter().chain(files).map(|t| fold(t)).collect::<Vec<_>>().join("\n") } else { String::new() };
    Entry { line: l.id, text }
}

/// On the way to a line. Lines that were never on screen have only a guessed height, so the way there is
/// measured again with every frame until it no longer changes.
pub struct Jump {
    pub line: u64,
    /// How far to scroll.
    to: Option<f32>,
    frames: u8,
    landed: Option<Instant>,
}

impl Jump {
    pub fn new(line: u64) -> Self {
        Self { line, to: None, frames: 0, landed: None }
    }

    /// Where the chat has to be scrolled to in this frame.
    pub fn offset(&self) -> Option<f32> {
        self.to.filter(|_| self.landed.is_none())
    }

    /// After a frame: how far down the line is in the chat, and how much of the chat can be seen.
    pub fn drawn(&mut self, top: f32, visible: f32) {
        if self.landed.is_some() {
            return;
        }
        let want = (top - visible * 0.3).max(0.0);
        self.frames += 1;
        if self.to.is_some_and(|to| (to - want).abs() < 0.5) || self.frames > 30 {
            self.landed = Some(Instant::now());
        }
        self.to = Some(want);
    }

    /// How brightly to light the line, from 0 to 1. `None` once that is over.
    pub fn light(&self) -> Option<f32> {
        let since = self.landed.map_or(0.0, |at| at.elapsed().as_secs_f32());
        Some(((LIT.0 + LIT.1 - since) / LIT.1).min(1.0)).filter(|l| *l > 0.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui;

    fn finds(query: &str, text: &str) -> bool {
        Query::new(query).finds(&fold(text))
    }

    #[test]
    fn finds_what_others_typed_differently() {
        for (query, text) in [
            ("HELLO", "well, Hello there"),
            ("كتاب علي", "کتاب علی"),
            ("کتاب علی", "كتاب علي"),
            ("می‌شود", "نمیشود"),
            ("می‌شود", "نمی شود"),
            ("می شود", "می‌شود"),
            ("میشود", "می‌شود"),
            ("محمد", "مُحَمَّد"),
            ("سلام", "ســلام"),
            ("آب", "اب"),
            ("مسئول", "مسيول"),
            ("خانه ی", "خانهٔ ی"),
            ("ساعت 21", "ساعت ۲۱"),
            ("۲۱", "at 21:00"),
            ("٣", "قسمت ۳"),
            ("ali 21", "21 people know Ali"),
        ] {
            assert!(finds(query, text), "{query} in {text}");
        }
        for (query, text) in [("کتاب", "کتیبه"), ("ali x", "ali"), ("12", "۲۱")] {
            assert!(!finds(query, text), "{query} in {text}");
        }
        for nothing in ["", "  ", "\u{200C}", "\u{064E} "] {
            assert!(Query::new(nothing).is_empty());
        }
    }

    #[test]
    fn marks_whole_words() {
        let marked = |query: &str, text: &str| -> Vec<String> { Query::new(query).marks(text).into_iter().map(|r| text[r].to_string()).collect() };
        assert_eq!(marked("تاب", "یک كتابِ خوب، کتاب‌ها"), ["كتابِ", "کتاب‌ها"]);
        assert_eq!(marked("he ll", "Hello, the shelf"), ["Hello", "the", "shelf"]);
        assert_eq!(marked("21", "ساعت ۲۱."), ["۲۱"]);
        assert_eq!(marked("می شود", "می‌شود"), ["می‌شود"]);
        assert_eq!(marked("x", ""), [""; 0]);

        let long = format!("{}پیتزا {}", "کلمه ".repeat(40), "بعد ".repeat(80));
        let (text, marks) = Query::new("پيتزا").snippet(&long);
        assert!(text.starts_with("\u{200F}…کلمه") && text.ends_with('…') && text.chars().count() < 170, "{text}");
        assert_eq!(marks.iter().map(|r| &text[r.clone()]).collect::<Vec<_>>(), ["پیتزا"]);
        assert_eq!(Query::new("b").snippet("a\n\nb  c").0, "\u{200E}a b c");
    }

    fn line(id: u64, from: &str, text: &str, system: bool) -> ChatLine {
        ChatLine { id, ..ChatLine::new(from.into(), text, 0, system) }
    }

    #[test]
    fn searches_what_was_said_and_not_its_marks() {
        let mut lines = vec![
            line(1, "Ali", "**پی**تزا [b]mush[/b]room", false),
            line(2, "", "Ali connected", true),
            line(3, "Sara", "> Ali: pizza\n[url=https://a.com/secret]here[/url]", false),
            line(4, "Ali", "", false),
        ];
        lines[3].file = Some(duskhope_client_core::FileInfo { id: 1, name: "گزارش۲.pdf".into(), size: 1, from: 1, channel: 1 });
        let place = (None, 5);
        let mut s = Search::default();
        s.start(place);
        let hits = |s: &mut Search, text: &str, lines: &[ChatLine]| {
            s.text = text.into();
            s.update(place, lines);
            s.hits.iter().map(|&i| lines[i].id).collect::<Vec<_>>()
        };
        assert_eq!(hits(&mut s, "پیتزا mushroom", &lines), [1]);
        assert_eq!(hits(&mut s, "ali", &lines), [4, 1], "newest first, without who came and went");
        assert_eq!(hits(&mut s, "گزارش2", &lines), [4]);
        assert_eq!(hits(&mut s, "[b]", &lines), [0; 0]);
        assert_eq!(hits(&mut s, "", &lines), [0; 0]);

        // New lines are found too, and old ones go.
        assert_eq!(hits(&mut s, "ali", &lines), [4, 1]);
        s.next();
        assert_eq!((s.at, s.covers()), (Some(4), false));
        lines.remove(0);
        lines.push(line(9, "ALI", "again", false));
        assert_eq!(hits(&mut s, "ali", &lines), [9, 4]);
        assert_eq!(s.current(), Some(1));
        s.next();
        assert_eq!(s.at, Some(9), "around");

        s.update((Some(0), 5), &lines);
        assert!(!s.open, "another chat");
    }

    /// A chat like the real one, whose lines only have their true height once they were drawn.
    #[test]
    fn lands_on_the_right_line() {
        use egui::{vec2, Pos2, RawInput, Rect, ScrollArea};
        let ctx = egui::Context::default();
        let screen = Rect::from_min_size(Pos2::ZERO, vec2(400.0, 500.0));
        let real = |i: usize| [30.0, 24.0, 140.0, 61.0, 700.0, 12.0][i * i % 6];
        let mut known: Vec<Option<f32>> = vec![None; 3000];
        for target in [2999, 1500, 0, 7, 2990, 1503, 40] {
            let mut jump = Jump::new(target as u64);
            let mut seen = None;
            for _ in 0..60 {
                let mut out = ctx.run_ui(RawInput { screen_rect: Some(screen), ..Default::default() }, |ui| {
                    let mut area = ScrollArea::vertical().stick_to_bottom(true).auto_shrink([false, false]);
                    if let Some(to) = jump.offset() {
                        area = area.vertical_scroll_offset(to).stick_to_bottom(false);
                    }
                    let mut top = None;
                    let out = area.show(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = 0.0;
                        let start = ui.cursor().top();
                        let clip = ui.clip_rect().expand(100.0);
                        for (i, known) in known.iter_mut().enumerate() {
                            let at = ui.cursor().top();
                            if i == target {
                                (top, seen) = (Some(at - start), Some(at));
                            }
                            let h = known.unwrap_or(24.0);
                            let shown = at + h >= clip.top() && at <= clip.bottom();
                            if shown {
                                *known = Some(real(i));
                            }
                            ui.allocate_space(vec2(1.0, known.unwrap_or(24.0)));
                        }
                    });
                    jump.drawn(top.unwrap(), out.inner_rect.height());
                });
                out.textures_delta.clear();
            }
            assert!(jump.landed.is_some() && jump.frames < 15, "{target}: {}", jump.frames);
            let at = seen.unwrap();
            assert!((0.0..500.0).contains(&at), "{target} is at {at}");
            if (40..2900).contains(&target) {
                assert!((at - 150.0).abs() < 12.0, "{target} is at {at}");
            }
        }
    }
}
