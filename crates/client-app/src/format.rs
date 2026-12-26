//! Formatted messages: the Markdown that people type here and in TeamSpeak 6, and the BBCode that
//! TeamSpeak 3 sends, also mixed. Anybody can send us anything, so every step has a limit, and marks that
//! make no sense stay in the text.
//!
//! One pass over the text finds the marks ([`marks`]); [`parse`] turns them into pieces to draw, and
//! [`bbcode`] into what every TeamSpeak client understands.

use std::ops::Range;

use eframe::egui::Color32;

use crate::{message, theme};

/// How a piece of text looks.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Look {
    pub bold: bool,
    pub italic: bool,
    pub under: bool,
    pub strike: bool,
    pub code: bool,
    /// Code with lines of its own.
    pub block: bool,
    pub quote: bool,
    /// 1 to 3, the largest first. 0: no heading.
    pub heading: u8,
    pub color: Option<Color32>,
    /// The text is a web address.
    pub link: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Span {
    /// Bytes of the text.
    pub at: Range<usize>,
    pub look: Look,
}

/// What a message says, without its marks.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Text {
    pub text: String,
    /// All of it, in order.
    pub spans: Vec<Span>,
}

impl Text {
    pub fn plain(text: &str) -> Self {
        let mut out = Self::default();
        out.push(text, Look::default());
        out
    }

    fn push(&mut self, text: &str, look: Look) {
        if text.is_empty() {
            return;
        }
        let start = self.text.len();
        self.text.push_str(text);
        match self.spans.last_mut() {
            // Two addresses in a row are still two.
            Some(s) if s.look == look && !look.link => s.at.end = self.text.len(),
            _ => self.spans.push(Span { at: start..self.text.len(), look }),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
enum Kind {
    Bold,
    Italic,
    BoldItalic,
    Under,
    Strike,
    Color(Option<Color32>),
    /// Known, but nothing changes: sizes and the like.
    Nothing,
    /// A link to the address at these bytes.
    To(Range<usize>),
    Heading(u8),
    Quote,
}

#[derive(Debug, Clone, PartialEq)]
enum What {
    /// No mark after all.
    Text,
    Open(Kind),
    Close,
    /// A web address.
    Address,
    /// Shows only the bytes inside, as they are.
    Code { inside: Range<usize>, block: bool },
    Verbatim(Range<usize>),
    Bullet,
    /// A backslash.
    Hidden,
}

#[derive(Debug)]
struct Mark {
    at: Range<usize>,
    what: What,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Opener {
    /// Markdown: which sign, how often.
    Sign(u8, usize),
    /// BBCode.
    Tag(&'static str),
    /// Ends at a known place, see [`Scan::ends`].
    Part,
}

struct Open {
    by: Opener,
    kind: Kind,
    /// Its place in the list of marks.
    mark: usize,
    /// How many words there were before it.
    words: usize,
}

struct End {
    mark: usize,
    /// What closes it.
    at: Range<usize>,
}

/// Marks that can be open at the same time.
const MAX_OPEN: usize = 32;
/// Bytes of an address or another value.
const MAX_VALUE: usize = 2048;
const TAGS: [&str; 13] = ["b", "i", "u", "s", "color", "size", "center", "left", "right", "url", "img", "code", "noparse"];

struct Scan<'a> {
    src: &'a str,
    lower: String,
    marks: Vec<Mark>,
    open: Vec<Open>,
    /// Of headings, quotes and names of links, the innermost last.
    ends: Vec<End>,
    /// Letters and the like so far: signs around nothing but signs are no marks.
    words: usize,
    /// Ends that were looked for and are nowhere in the rest of the text.
    missing: Vec<&'static str>,
    /// Where the last escaped sign ended.
    escaped: usize,
    /// The backslash of these was hidden, so it is again.
    hidden: Vec<u8>,
    /// The line above is part of a list.
    list: bool,
}

fn marks(src: &str) -> Vec<Mark> {
    let mut scan = Scan {
        src,
        lower: src.to_ascii_lowercase(), // keeps every byte in its place
        marks: Vec::new(),
        open: Vec::new(),
        ends: Vec::new(),
        words: 0,
        missing: Vec::new(),
        escaped: usize::MAX,
        hidden: Vec::new(),
        list: false,
    };
    let mut at = 0;
    while at < src.len() {
        at = scan.step(at);
    }
    while !scan.ends.is_empty() {
        scan.end_part();
    }
    scan.marks
}

impl Scan<'_> {
    /// Read whatever starts at `at`, and return where it ends.
    fn step(&mut self, at: usize) -> usize {
        if self.ends.last().is_some_and(|e| e.at.start <= at) {
            return self.end_part().max(at);
        }
        let bytes = self.src.as_bytes();
        if at == 0 || bytes[at - 1] == b'\n' {
            if let Some(next) = self.line(at) {
                return next;
            }
        }
        let next = match bytes[at] {
            b'*' | b'_' | b'~' | b'+' => Some(self.signs(at)),
            b'`' => self.code(at),
            b'\\' => self.escape(at),
            b'!' if bytes.get(at + 1) == Some(&b'[') => self.named_link(at, at + 1),
            b'[' => self.named_link(at, at).or_else(|| self.tag(at)),
            b'h' => self.address(at),
            _ => None,
        };
        next.unwrap_or_else(|| {
            let c = self.src[at..].chars().next().unwrap_or(' ');
            self.words += usize::from(c.is_alphanumeric() || !(c.is_ascii() || c.is_whitespace()));
            at + c.len_utf8()
        })
    }

    fn mark(&mut self, at: Range<usize>, what: What) -> usize {
        self.marks.push(Mark { at, what });
        self.marks.len() - 1
    }

    fn before(&self, at: usize) -> Option<char> {
        self.src[..at].chars().next_back()
    }

    fn after(&self, at: usize) -> Option<char> {
        self.src[at..].chars().next()
    }

    /// Where the part we are in ends.
    fn limit(&self) -> usize {
        self.ends.last().map_or(self.src.len(), |e| e.at.start)
    }

    fn find(&mut self, end: &'static str, from: usize) -> Option<usize> {
        if self.missing.contains(&end) {
            return None;
        }
        let found = self.lower[from..].find(end).map(|i| from + i);
        if found.is_none() {
            self.missing.push(end);
        }
        found.filter(|i| i + end.len() <= self.limit())
    }

    /// It becomes a mark once its end is found.
    fn open(&mut self, at: Range<usize>, by: Opener, kind: Kind) -> usize {
        if self.open.len() == MAX_OPEN {
            self.open.remove(0);
        }
        let mark = self.mark(at, What::Text);
        self.open.push(Open { by, kind, mark, words: self.words });
        mark
    }

    /// The innermost open one. Nothing reaches out of a heading or the name of a link.
    fn opened(&self, which: impl Fn(&Open) -> bool) -> Option<usize> {
        let inside = self.open.iter().rposition(|o| o.by == Opener::Part).map_or(0, |i| i + 1);
        self.open[inside..].iter().rposition(which).map(|i| inside + i)
    }

    fn close(&mut self, open: usize, at: Range<usize>) {
        // What is still open inside has no end in there, so it is no mark.
        self.open.truncate(open + 1);
        let Some(o) = self.open.pop() else { return };
        self.marks[o.mark].what = What::Open(o.kind);
        self.mark(at, What::Close);
    }

    fn part(&mut self, at: Range<usize>, kind: Kind, end: Range<usize>) {
        let mark = self.open(at, Opener::Part, kind);
        self.ends.push(End { mark, at: end });
    }

    fn end_part(&mut self) -> usize {
        let Some(End { mark, at }) = self.ends.pop() else { return 0 };
        match self.open.iter().rposition(|o| o.mark == mark) {
            Some(open) => {
                self.close(open, at.clone());
                at.end
            }
            None => at.start,
        }
    }

    /// What only means something at the start of a line.
    fn line(&mut self, at: usize) -> Option<usize> {
        let (src, list) = (self.src, std::mem::take(&mut self.list));
        let end = |from: usize| src[from..].find('\n').map_or(src.len(), |i| from + i);
        let stop = end(at);
        let line = &src[at..stop];
        if line.trim().is_empty() {
            // A new paragraph.
            self.open.retain(|o| !matches!(o.by, Opener::Sign(..)));
            return None;
        }
        if line.starts_with("```") && !line[3..].contains('`') && stop < src.len() {
            let close = self.find("\n```", stop)?;
            let after = close + 4;
            let inside = stop + 1..close;
            if inside.start >= inside.end || !src[after..].split('\n').next().is_some_and(|l| l.trim().is_empty()) {
                return None;
            }
            self.words += 1;
            self.mark(at..after, What::Code { inside, block: true });
            return Some(after);
        }
        let head = line.bytes().take_while(|b| *b == b'#').count();
        if (1..=6).contains(&head) && line[head..].starts_with(' ') && !line[head..].trim().is_empty() {
            self.part(at..at + head + 1, Kind::Heading(head.min(3) as u8), stop..stop);
            return Some(at + head + 1);
        }
        if line.starts_with("> ") && !line[1..].trim().is_empty() {
            self.part(at..at + 2, Kind::Quote, stop..stop);
            return Some(at + 2);
        }
        // One line alone may as well be "- 5 degrees".
        if let Some(sign) = bullet(line) {
            self.list = list || (stop < src.len() && bullet(&src[stop + 1..end(stop + 1)]).is_some());
            if self.list {
                self.mark(at + sign..at + sign + 1, What::Bullet);
                return Some(at + sign + 1);
            }
        }
        None
    }

    /// `*`, `_`, `~~` and `++`. Stricter than Markdown: `2*3*4`, `*.txt`, `snake_case` and `^_^` are common
    /// in chats and are not meant that way.
    fn signs(&mut self, at: usize) -> usize {
        let sign = self.src.as_bytes()[at];
        let count = self.src[at..].bytes().take_while(|b| *b == sign).count();
        let end = at + count;
        let (before, after) = (self.before(at), self.after(end));
        let known = if matches!(sign, b'*' | b'_') { count <= 3 } else { count == 2 };
        let face = count == 1 && before == after && before.is_some_and(|c| !c.is_whitespace());
        if !known || face {
            return end;
        }
        // Persian or Chinese endings may follow directly, but not on an underscore: #two_words.
        let word = |c: char| if sign == b'_' { c.is_alphanumeric() } else { c.is_ascii_alphanumeric() };
        // __init__.py
        let file = sign == b'_' && after == Some('.') && self.after(end + 1).is_some_and(char::is_alphanumeric);
        let closes = before.is_some_and(|c| !c.is_whitespace() && !"/\\([{".contains(c)) && !after.is_some_and(word) && !file;
        let opens = !before.is_some_and(|c| word(c) || ":;=/".contains(c)) && after.is_some_and(|c| !c.is_whitespace() && !"/\\.,;:)]}^-".contains(c));
        let mut left = at;
        while closes && left < end {
            let size = end - left;
            let which = |fits: fn(usize, usize) -> bool| {
                let words = self.words;
                self.opened(|o| matches!(o.by, Opener::Sign(s, n) if s == sign && fits(n, size)) && o.words < words)
            };
            // `**a *b***` ends two at once.
            let Some(open) = which(|n, size| n == size).or_else(|| which(|n, size| size == 3 && n < 3)) else { break };
            let Opener::Sign(_, n) = self.open[open].by else { break };
            self.close(open, left..left + n);
            left += n;
        }
        if left == at && opens {
            let kind = match (sign, count) {
                (b'~', _) => Kind::Strike,
                (b'+', _) => Kind::Under,
                (_, 1) => Kind::Italic,
                (_, 2) => Kind::Bold,
                _ => Kind::BoldItalic,
            };
            self.open(at..end, Opener::Sign(sign, count), kind);
        }
        end
    }

    fn code(&mut self, at: usize) -> Option<usize> {
        let count = self.src[at..].bytes().take_while(|b| *b == b'`').count();
        let from = at + count;
        let fence = ["`", "``", "```"].get(count - 1);
        if fence.is_none() || self.before(at).is_some_and(|c| c.is_ascii_alphanumeric()) {
            return Some(from);
        }
        let mut close = from;
        loop {
            // One that is too long is no end.
            close = match self.find(fence?, close) {
                Some(i) => i,
                None => return Some(from),
            };
            let n = self.src[close..].bytes().take_while(|b| *b == b'`').count();
            if n == count {
                break;
            }
            close += n;
        }
        let src = self.src;
        let inside = &src[from..close];
        if inside.trim().is_empty() {
            return Some(from);
        }
        // "`` `x` ``" shows `x`.
        let pad = usize::from(inside.starts_with(' ') && inside.ends_with(' '));
        self.words += 1;
        self.mark(at..close + count, What::Code { inside: from + pad..close - pad, block: false });
        Some(close + count)
    }

    /// `\*` is no mark. The backslash is hidden only where it can't belong to a path or a `¯\_(ツ)_/¯`.
    fn escape(&mut self, at: usize) -> Option<usize> {
        let sign = *self.src.as_bytes().get(at + 1).filter(|b| b"*_~+`[".contains(b))?;
        let end = at + 1 + if sign == b'[' { 1 } else { self.src[at + 1..].bytes().take_while(|b| *b == sign).count() };
        if self.escaped == at || self.hidden.contains(&sign) || self.before(at).is_none_or(char::is_whitespace) {
            if !self.hidden.contains(&sign) {
                self.hidden.push(sign);
            }
            self.mark(at..at + 1, What::Hidden);
        }
        self.escaped = end;
        Some(end)
    }

    /// `[name](https://…)`, also of a picture (`![name](https://…)`).
    fn named_link(&mut self, at: usize, bracket: usize) -> Option<usize> {
        let src = self.src;
        let bytes = &src.as_bytes()[..self.limit()];
        let name = bracket + 1;
        let close = name + bytes.get(name..)?.iter().take(MAX_VALUE).position(|b| b"[]\n".contains(b))?;
        if close == name || !bytes[close..].starts_with(b"](") {
            return None;
        }
        let to = close + 2;
        let mut depth = 0;
        let end = to + bytes[to..].iter().take(MAX_VALUE).take_while(|b| !b.is_ascii_whitespace()).position(|b| {
            match b {
                b'(' => depth += 1,
                b')' => depth -= 1,
                _ => {}
            }
            depth < 0
        })?;
        if !message::is_address(&src[to..end]) {
            return None;
        }
        self.part(at..name, Kind::To(to..end), close..end + 1);
        Some(name)
    }

    fn tag(&mut self, at: usize) -> Option<usize> {
        let src = self.src;
        let bytes = &src.as_bytes()[..self.limit()];
        let ends = bytes.get(at + 1) == Some(&b'/');
        let name = at + 1 + usize::from(ends);
        let after = name + bytes[name..].iter().take(8).take_while(|b| b.is_ascii_alphabetic()).count();
        let tag = *TAGS.iter().find(|t| **t == &self.lower[name..after])?;
        if ends {
            let open = (bytes.get(after) == Some(&b']')).then(|| self.opened(|o| o.by == Opener::Tag(tag)))??;
            self.close(open, at..after + 1);
            return Some(after + 1);
        }
        let (value, end) = match bytes.get(after)? {
            b']' => (None, after + 1),
            b'=' => {
                let from = after + 1;
                let to = from + bytes[from..].iter().take(MAX_VALUE).position(|b| b"]\n".contains(b))?;
                if bytes[to] != b']' {
                    return None;
                }
                let quotes = usize::from(to - from > 2 && bytes[from] == b'"' && bytes[to - 1] == b'"');
                (Some(from + quotes..to - quotes), to + 1)
            }
            _ => return None,
        };
        let kind = match (tag, value) {
            ("code" | "noparse", None) => {
                let close = self.find(if tag == "code" { "[/code]" } else { "[/noparse]" }, end)?;
                let inside = end..close;
                let block = src[inside.clone()].contains('\n');
                self.words += 1;
                self.mark(at..close + tag.len() + 3, if tag == "code" { What::Code { inside, block } } else { What::Verbatim(inside) });
                return Some(close + tag.len() + 3);
            }
            ("b", None) => Kind::Bold,
            ("i", None) => Kind::Italic,
            ("u", None) => Kind::Under,
            ("s", None) => Kind::Strike,
            ("color", Some(v)) => Kind::Color(color(&self.lower[v])),
            ("url", Some(v)) if !v.is_empty() => Kind::To(v),
            ("size", Some(_)) | ("url" | "img" | "center" | "left" | "right", None) => Kind::Nothing,
            _ => return None,
        };
        self.open(at..end, Opener::Tag(tag), kind);
        Some(end)
    }

    fn address(&mut self, at: usize) -> Option<usize> {
        let src = self.src;
        let rest = &src[at..self.limit()];
        let host = rest.strip_prefix("http").map(|r| r.strip_prefix('s').unwrap_or(r))?.strip_prefix("://")?;
        if !host.starts_with(|c: char| c.is_alphanumeric() || c == '[') || self.before(at).is_some_and(|c| c.is_ascii_alphanumeric()) {
            return None;
        }
        // `**https://a.com**` and `[b]https://a.com[/b]`: these marks don't belong to it.
        let end = rest.char_indices().find(|(i, c)| message::ends_address(*c) || *c == '`' || rest[*i..].starts_with("[/"));
        let link = message::address(end.map_or(rest, |(i, _)| &rest[..i]))?;
        let link = link.trim_end_matches(|c: char| c == '*' || (matches!(c, '_' | '~' | '+') && self.opened(|o| matches!(o.by, Opener::Sign(s, _) if s == c as u8)).is_some()));
        let end = at + message::address(link)?.len();
        self.words += 1;
        self.mark(at..end, What::Address);
        Some(end)
    }
}

/// Where the sign of a list item is.
fn bullet(line: &str) -> Option<usize> {
    let sign = line.bytes().take(7).take_while(|b| *b == b' ').count();
    let rest = &line[sign..];
    ((rest.starts_with("- ") || rest.starts_with("* ")) && !rest[1..].trim().is_empty()).then_some(sign)
}

fn color(name: &str) -> Option<Color32> {
    let rgb = |n: u32| Color32::from_rgb((n >> 16) as u8, (n >> 8) as u8, n as u8);
    let named = |name| {
        Some(rgb(match name {
            "red" => 0xff0000,
            "darkred" => 0x8b0000,
            "orange" => 0xffa500,
            "yellow" => 0xffff00,
            "gold" => 0xffd700,
            "green" => 0x008000,
            "lime" => 0x00ff00,
            "darkgreen" => 0x006400,
            "olive" => 0x808000,
            "cyan" | "aqua" => 0x00ffff,
            "teal" => 0x008080,
            "blue" => 0x0000ff,
            "darkblue" => 0x00008b,
            "navy" => 0x000080,
            "purple" => 0x800080,
            "violet" => 0xee82ee,
            "magenta" | "fuchsia" => 0xff00ff,
            "pink" => 0xffc0cb,
            "brown" => 0xa52a2a,
            "maroon" => 0x800000,
            "white" => 0xffffff,
            "silver" => 0xc0c0c0,
            "gray" | "grey" => 0x808080,
            "black" => 0x000000,
            _ => return None,
        }))
    };
    let hex = |h: &str| {
        let n = u32::from_str_radix(h, 16).ok().filter(|_| h.bytes().all(|b| b.is_ascii_hexdigit()))?;
        match h.len() {
            3 => Some(rgb((n >> 8 & 15) * 0x110000 + (n >> 4 & 15) * 0x1100 + (n & 15) * 0x11)),
            6 => Some(rgb(n)),
            _ => None,
        }
    };
    let name = name.trim();
    name.strip_prefix('#').map_or_else(|| named(name), hex).map(theme::readable)
}

/// What to draw.
pub fn parse(src: &str) -> Text {
    let mut out = Text::default();
    // How it looked before each open one, and what that one is, starting where.
    let mut open: Vec<(Look, Kind, usize)> = Vec::new();
    let mut look = Look::default();
    let mut at = 0;
    for Mark { at: mark, what } in marks(src) {
        if what == What::Text {
            continue;
        }
        out.push(&src[at..mark.start], look);
        at = mark.end;
        match what {
            What::Text | What::Hidden => {}
            What::Address => out.push(&src[mark], Look { link: true, ..look }),
            What::Code { inside, block } => out.push(&src[inside], Look { code: true, block, ..look }),
            What::Verbatim(inside) => out.push(&src[inside], look),
            What::Bullet => out.push("•", look),
            What::Open(kind) => {
                let outside = look;
                match &kind {
                    Kind::Bold => look.bold = true,
                    Kind::Italic => look.italic = true,
                    Kind::BoldItalic => (look.bold, look.italic) = (true, true),
                    Kind::Under => look.under = true,
                    Kind::Strike => look.strike = true,
                    Kind::Color(c) => look.color = c.or(look.color),
                    Kind::Heading(n) => look.heading = *n,
                    Kind::Quote => look.quote = true,
                    Kind::Nothing | Kind::To(_) => {}
                }
                open.push((outside, kind, at));
            }
            What::Close => {
                let Some((outside, kind, name)) = open.pop() else { continue };
                // Nobody should be led somewhere else than they think.
                if let Kind::To(to) = kind {
                    let (to, name) = (&src[to], src[name..mark.start].trim());
                    if to != name {
                        let (from, end) = if name.is_empty() { ("", "") } else { (" (", ")") };
                        out.push(from, look);
                        out.push(to, Look { link: message::is_address(to), ..look });
                        out.push(end, look);
                    }
                }
                look = outside;
            }
        }
    }
    out.push(&src[at..], look);
    // Never nothing at all.
    if out.text.trim().is_empty() { Text::plain(src) } else { out }
}

/// For TeamSpeak: version 3 knows only BBCode, 6 knows both. What has no BBCode stays as it was typed.
pub fn bbcode(src: &str) -> String {
    let mut out = String::new();
    // What ends the open ones, if not what is in the text, and whether they are about an address.
    let mut open: Vec<(Option<String>, bool)> = Vec::new();
    let mut at = 0;
    for Mark { at: mark, what } in marks(src) {
        out.push_str(&src[at..mark.start]);
        at = mark.end;
        let text = &src[mark];
        match what {
            // Like TeamSpeak 3 does: it opens only what is marked as a link.
            What::Address if !open.iter().any(|o| o.1) => {
                out.push_str(&format!("[URL]{text}[/URL]"));
            }
            What::Open(kind) => {
                let typed = text.len() > 2 && text.starts_with('['); // BBCode already
                let (from, to) = match &kind {
                    Kind::Bold => ("[b]", "[/b]"),
                    Kind::Italic => ("[i]", "[/i]"),
                    Kind::BoldItalic => ("[b][i]", "[/i][/b]"),
                    Kind::Under => ("[u]", "[/u]"),
                    Kind::Strike => ("[s]", "[/s]"),
                    _ => (text, ""),
                };
                let mut end = (!typed && !to.is_empty()).then(|| to.to_string());
                match &kind {
                    Kind::To(to) if !typed => {
                        let to = src[to.clone()].replace('[', "%5B").replace(']', "%5D");
                        let name = src[at..].split(']').next().unwrap_or_default();
                        if name == to {
                            out.push_str("[URL]");
                            end = Some("[/URL]".into());
                        } else if name.contains("://") || name.contains("www.") {
                            // A name that looks like another address.
                            end = Some(format!(" ([URL]{to}[/URL])"));
                        } else {
                            out.push_str(&format!("[URL={to}]"));
                            end = Some("[/URL]".into());
                        }
                    }
                    _ => out.push_str(if typed { text } else { from }),
                }
                let link = matches!(kind, Kind::To(_)) || ["[url]", "[img]"].iter().any(|t| text.eq_ignore_ascii_case(t));
                open.push((end, link));
            }
            What::Close => out.push_str(open.pop().and_then(|o| o.0).as_deref().unwrap_or(text)),
            _ => out.push_str(text),
        }
    }
    out + &src[at..]
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The pieces with a letter for each thing that is special about them.
    fn seen(src: &str) -> String {
        let t = parse(src);
        assert_eq!(t.spans.iter().map(|s| &t.text[s.at.clone()]).collect::<String>(), t.text);
        let name = |l: Look| {
            let on = [(l.bold, "b"), (l.italic, "i"), (l.under, "u"), (l.strike, "s"), (l.block, "C"), (l.code && !l.block, "c"), (l.quote, "q"), (l.heading > 0, "h"), (l.color.is_some(), "k"), (l.link, "L")];
            on.iter().filter(|(on, _)| *on).map(|(_, n)| *n).collect::<String>()
        };
        t.spans
            .iter()
            .map(|s| match name(s.look) {
                n if n.is_empty() => t.text[s.at.clone()].to_string(),
                n => format!("{n}<{}>", &t.text[s.at.clone()]),
            })
            .collect()
    }

    #[test]
    fn markdown() {
        for (src, want) in [
            ("**a** *b* _c_ __d__ ~~e~~ ++f++ `g`", "b<a> i<b> i<c> b<d> s<e> u<f> c<g>"),
            ("***a*** **b *c*** *d **e***", "bi<a> b<b >bi<c> i<d >bi<e>"),
            ("(**a**), \"*b*\"!", "(b<a>), \"i<b>\"!"),
            ("*a **b** c*", "i<a >bi<b>i< c>"),
            ("**a\nb**", "b<a\nb>"),
            ("`` a`b `` ```x```", "c<a`b> c<x>"),
            ("`**a**` **`b`**", "c<**a**> bc<b>"),
            ("# A **b**\nc", "h<A >bh<b>\nc"),
            ("> a *b*\nc", "q<a >iq<b>\nc"),
            ("- a\n- *b*\n\n1. c", "• a\n• i<b>\n\n1. c"),
            ("a\n```rust\nlet *x* = 1;\n\n  y\n```\nb", "a\nC<let *x* = 1;\n\n  y>\nb"),
            (r"\*a\* \[b]x", "*a* [b]x"),
        ] {
            assert_eq!(seen(src), want, "{src}");
        }
    }

    #[test]
    fn persian() {
        for (src, want) in [
            ("**سلام** *خوبی*؟", "b<سلام> i<خوبی>؟"),
            // An ending written onto a marked word.
            ("**کتاب**ها و **بچه**\u{200C}ها", "b<کتاب>ها و b<بچه>\u{200C}ها"),
            ("این `cargo run` را بزن، **new server** بیا", "این c<cargo run> را بزن، b<new server> بیا"),
            ("#سلام_خوبی_شما", "#سلام_خوبی_شما"),
            ("«**مهم**»", "«b<مهم>»"),
            ("这是**重要**的", "这是b<重要>的"),
        ] {
            assert_eq!(seen(src), want, "{src}");
        }
    }

    #[test]
    fn bbcode_of_teamspeak() {
        for (src, want) in [
            ("[b]a[/b] [I]b[/I] [u]c[/u] [s]d[/s]", "b<a> i<b> u<c> s<d>"),
            ("[b][i]a[/i] b[/b]", "bi<a>b< b>"),
            ("[color=#ff0000]a[color=blue]b[/color]c[/color]", "k<a>k<b>k<c>"),
            ("[color=nonsense]a[/color] [size=+2]b[/size][center]c[/center]", "a bc"),
            ("[URL]https://a.com/_x_[/URL] [img]https://a.com/b.png[/img]", "L<https://a.com/_x_> L<https://a.com/b.png>"),
            ("[b]**a**[/b] *[u]b[/u]*", "b<a> iu<b>"),
            ("[noparse][b]*a*[/b][/noparse] [code]*x*[/code]", "[b]*a*[/b] c<*x*>"),
        ] {
            assert_eq!(seen(src), want, "{src}");
        }
    }

    #[test]
    fn a_link_always_shows_where_it_goes() {
        for (src, want) in [
            ("[url=https://evil.com]https://good.com[/url]", "L<https://good.com> (L<https://evil.com>)"),
            ("[https://good.com](https://evil.com)", "L<https://good.com> (L<https://evil.com>)"),
            ("[here **now**](https://a.com/b_(c)).", "here b<now> (L<https://a.com/b_(c)>)."),
            ("![cat](https://a.com/cat.png)", "cat (L<https://a.com/cat.png>)"),
            ("[url=\"https://a.com\"]https://a.com[/url]", "L<https://a.com>"),
            ("[url=https://a.com][/url]", "L<https://a.com>"),
            // Shown, but not for clicking.
            ("[url=client://1/x]Ali[/url]", "Ali (client://1/x)"),
            ("[a](javascript:alert(1)) [b](file:///etc) [c](//x.y)", "[a](javascript:alert(1)) [b](file:///etc) [c](//x.y)"),
            ("**https://a.com/x_y_z**, https://a.com.", "bL<https://a.com/x_y_z>, L<https://a.com>."),
            ("https://a.com/_x_ _https://b.com_", "L<https://a.com/_x_> iL<https://b.com>"),
        ] {
            assert_eq!(seen(src), want, "{src}");
        }
        for t in ["[url=https://evil.com]good[/url]", "[good](https://evil.com)", "[b][url=https://evil.com]*good*[/url][/b]"] {
            assert!(parse(t).text.contains("https://evil.com"));
        }
    }

    #[test]
    fn what_is_no_mark_stays() {
        for same in [
            "snake_case_name and other_name_", "2*3*4", "2 * 3 * 4 * 5", "a ** b", ":) :* ;* :*", "^_^ ^_^ -_- *_* T_T @_@", "¯\\_(ツ)_/¯",
            "C:\\*.txt D:\\*.log", "C:\\my_files\\_new_\\x", "~/a ~/b ~10 ~~", "**/*.rs **/*.toml", "*.txt, *.log", "/usr/lib/__init__.py", "__init__.py _x_.y", "C++ and C++, i++ + ++j",
            "f**k this s**t", "****", "**", "*", "_ _", "`", "``", "it`s, that`s", "**a", "a**", "*a", "~~a", "[b]a", "a[/b]", "[b", "[/", "[", "[x]a[/x]", "[b=1]a[/b]", "[url=\n]a[/url]", "[color=red\na[/color]",
            "[]() [a]() [a](b)", "[url=]x[/url]", "- a", "#a", "# ", "> ", "-5\n-6", "a\n> ", "[1] [2]", "!important!", "**!!**", "***", "```\nabc", "```\n```", "\\", "\\*", "[b][/b]", "",
            "سلام * خوبی * من", "۲*۳", "\u{202E}*",
        ] {
            let same = if same == "\\*" { "a\\*" } else { same };
            assert_eq!(seen(same), same);
        }
        // The outer one has no end inside the heading.
        assert_eq!(seen("[b]a\n# b[/b]"), "[b]a\nh<b[/b]>");
        assert_eq!(seen("*a [b]c* d[/b]"), "i<a [b]c> d[/b]");
    }

    #[test]
    fn teamspeak_gets_bbcode() {
        for (src, want) in [
            ("**a** *b* ~~c~~ ++d++ ***e***", "[b]a[/b] [i]b[/i] [s]c[/s] [u]d[/u] [b][i]e[/i][/b]"),
            ("**سلام** خوبی", "[b]سلام[/b] خوبی"),
            // What only version 6 knows can be read in version 3 as it is.
            ("`a*b*` # x", "`a*b*` # x"),
            ("# **a**\n> b\n- c\n- d", "# [b]a[/b]\n> b\n- c\n- d"),
            ("see https://a.com/x_y_, ok", "see [URL]https://a.com/x_y_[/URL], ok"),
            ("[docs](https://a.com/[1])", "[URL=https://a.com/%5B1%5D]docs[/URL]"),
            ("[https://a.com](https://a.com)", "[URL]https://a.com[/URL]"),
            ("[https://good.com](https://evil.com)", "https://good.com ([URL]https://evil.com[/URL])"),
            ("[b]a[/b] [url]https://a.com[/url] [url=https://a.com]https://a.com[/url]", "[b]a[/b] [url]https://a.com[/url] [url=https://a.com]https://a.com[/url]"),
            ("[img]https://a.com/b.png[/img]", "[img]https://a.com/b.png[/img]"),
        ] {
            assert_eq!(bbcode(src), want, "{src}");
            if !src.contains("[1]") {
                assert_eq!(seen(&bbcode(src)), seen(src), "{src}");
            }
        }
        for same in ["snake_case 2*3*4 :*", "\\*a\\*", "**a", "سلام", ""] {
            assert_eq!(bbcode(same), same);
        }
    }

    #[test]
    fn colors_can_be_read() {
        for name in ["black", "#111218", "navy", "#000"] {
            let c = color(name).unwrap();
            assert!(c.r() > 90, "{name}: {c:?}");
        }
        assert_eq!(color("#ffa500"), Some(Color32::from_rgb(255, 165, 0)));
        for none in ["", "#", "#12", "#ggg", "#+12", "no"] {
            assert_eq!(color(none), None);
        }
    }

    /// Whatever comes in, nothing is lost, nothing crashes, and it does not take long.
    #[test]
    fn hostile() {
        let parts = [
            "*", "**", "_", "__", "~~", "++", "`", "``", "```", "\n", "\n```", "[b]", "[/b]", "[url=", "[url=https://a.com]", "[/url]", "](", "](https://a", "[", "]", ")", "(", "[code]", "[/code]",
            "[color=#f00]", "[/color]", "https://a.com", "http://", "# ", "> ", "- ", "\\", "a", "س", "\u{200C}", "👨\u{200D}👩", " ", "ي\u{064E}", "\u{202E}", "\"", "[noparse]", "!",
        ];
        for a in parts {
            for b in parts {
                let long = [a, b].concat().repeat(8000 / (a.len() + b.len()));
                let start = std::time::Instant::now();
                assert!(!parse(&long).text.is_empty());
                // A few milliseconds even without optimizations.
                assert!(start.elapsed().as_millis() < 500, "{a:?} {b:?}");
            }
        }
        // Everything mixed.
        let mut n: u64 = 7;
        for _ in 0..20_000 {
            let mut text = String::new();
            for _ in 0..12 {
                n = n.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                text += parts[(n >> 33) as usize % parts.len()];
            }
            seen(&text);
            let sent = bbcode(&text);
            assert_eq!(parse(&sent).text.matches("https://a.com").count() >= 1, parse(&text).text.contains("https://a.com"), "{text:?} {sent:?}");
        }
    }
}
