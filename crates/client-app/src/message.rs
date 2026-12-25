//! What a chat message is made of. A reply is plain text, so that every TeamSpeak client can show it:
//! the first line quotes the message it answers.
//!
//! ```text
//! > Ali: are you coming?
//! in five minutes
//! ```

/// Letters of the quoted message that go into a reply.
const MAX_QUOTE: usize = 100;

#[derive(Debug, Clone, PartialEq)]
pub struct Quote {
    pub from: String,
    pub text: String,
}

impl Quote {
    pub fn new(from: &str, text: &str) -> Self {
        let one_line = text.split_whitespace().collect::<Vec<_>>().join(" ");
        let text = match one_line.char_indices().nth(MAX_QUOTE) {
            Some((end, _)) => format!("{}…", &one_line[..end]),
            None => one_line,
        };
        Self { from: from.split_whitespace().collect::<Vec<_>>().join(" "), text }
    }

    /// The message to send.
    pub fn reply(&self, text: &str) -> String {
        format!("{}{text}", self.head())
    }

    /// Its length, which the message has less room for.
    pub fn len(&self) -> usize {
        self.head().len()
    }

    fn head(&self) -> String {
        format!("> {}: {}\n", self.from, self.text)
    }
}

/// The quote of a reply, and the message itself.
pub fn split(text: &str) -> (Option<Quote>, &str) {
    let parts = || {
        let (head, body) = text.strip_prefix("> ")?.split_once('\n')?;
        let (from, quoted) = head.split_once(": ")?;
        let body = body.trim();
        (!from.is_empty() && !body.is_empty()).then(|| (Some(Quote { from: from.into(), text: quoted.trim().into() }), body))
    };
    parts().unwrap_or((None, text))
}

/// Without the marks that TeamSpeak's own client puts around links.
pub fn plain(text: &str) -> String {
    let lower = text.to_ascii_lowercase(); // keeps every byte in its place
    let mut out = String::new();
    let mut at = 0;
    while let Some(start) = lower[at..].find("[url").map(|i| at + i) {
        let parts = || {
            let head = start + 4 + lower[start + 4..].find(']')?;
            let end = head + 1 + lower[head + 1..].find("[/url]")?;
            Some((&text[start + 4..head], &text[head + 1..end], end + 6))
        };
        let Some((to, shown, end)) = parts().filter(|(to, ..)| to.is_empty() || to.starts_with('=')) else {
            out += &text[at..start + 4];
            at = start + 4;
            continue;
        };
        out += &text[at..start];
        out += shown;
        // Nobody should be led somewhere else than they think.
        match to.strip_prefix('=').map(|t| t.trim_matches('"')) {
            Some(to) if to != shown => out += &format!(" ({to})"),
            _ => {}
        }
        at = end;
    }
    out + &text[at..]
}

/// The first web address in a text.
pub fn link(text: &str) -> Option<&str> {
    let start = ["https://", "http://"].iter().filter_map(|s| text.find(s)).min()?;
    let link = text[start..].split(|c: char| c.is_whitespace() || c.is_control() || "<>\"«»".contains(c)).next()?;
    let mut link = link.trim_end_matches(['.', ',', ';', ':', '!', '?', '\'', '،', '؛', '؟']);
    // The bracket of "(see https://example.com)", but not one that belongs to the address.
    while link.ends_with(')') && link.matches(')').count() > link.matches('(').count() {
        link = &link[..link.len() - 1];
    }
    let host = link.split_once("://")?.1;
    host.starts_with(|c: char| c.is_alphanumeric() || c == '[').then_some(link)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reply_comes_out_as_it_went_in() {
        let quote = Quote::new("علی", "چند خط\nو  فاصله");
        assert_eq!(quote.text, "چند خط و فاصله");
        let text = quote.reply("باشه");
        assert_eq!(split(&text), (Some(quote.clone()), "باشه"));
        assert_eq!(quote.len() + "باشه".len(), text.len());
        assert_eq!(Quote::new("a", &"س".repeat(500)).text.chars().count(), MAX_QUOTE + 1);
        for other in ["hello", "> hello", "> a: b", "> a: b\n ", ">a: b\nc", "", "> : x\ny"] {
            assert_eq!(split(other), (None, other), "{other}");
        }
    }

    #[test]
    fn removes_teamspeaks_marks_but_never_hides_where_a_link_goes() {
        assert_eq!(plain("ببین [URL]https://a.com/x[/URL] خوبه"), "ببین https://a.com/x خوبه");
        assert_eq!(plain("[url=https://evil.com]https://good.com[/url]"), "https://good.com (https://evil.com)");
        for same in ["[URL]https://a.com", "[URL", "[urls]x[/url]", "[b]x[/b]", "سلام"] {
            assert_eq!(plain(same), same);
        }
    }

    #[test]
    fn finds_links() {
        assert_eq!(link("ببین https://a.com/x?y=1، خوبه"), Some("https://a.com/x?y=1"));
        assert_eq!(link("(see http://a.com/b_(c)) ok"), Some("http://a.com/b_(c)"));
        assert_eq!(link("https://a.com."), Some("https://a.com"));
        for none in ["", "a.com", "https://", "http:// x", "file:///etc/passwd", "javascript:alert(1)"] {
            assert_eq!(link(none), None, "{none}");
        }
    }
}
