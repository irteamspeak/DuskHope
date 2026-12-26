//! What a chat message is made of. A reply is plain text, so that every TeamSpeak client can show it:
//! the first line quotes the message it answers.
//!
//! ```text
//! > Ali: are you coming?
//! in five minutes
//! ```

use duskhope_client_core::ServerKind;

use crate::format;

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
        format!("> {}: {}\n{text}", self.from, self.text)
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

/// A message without its formatting.
pub fn plain(text: &str) -> String {
    format::parse(text).text
}

/// What a message says besides the one it answers, without its formatting.
pub fn said(text: &str) -> String {
    plain(split(text).1)
}

/// What to send for a text as it was typed.
pub fn outgoing(kind: ServerKind, reply: Option<&Quote>, text: &str) -> String {
    // Bots get their commands as they are.
    let text = match kind {
        ServerKind::TeamSpeak if !text.starts_with('!') => format::bbcode(text),
        _ => text.to_string(),
    };
    reply.map_or(text.clone(), |q| q.reply(&text))
}

/// The first web address in a text.
pub fn link(text: &str) -> Option<&str> {
    let start = ["https://", "http://"].iter().filter_map(|s| text.find(s)).min()?;
    address(&text[start..])
}

/// The web address a text starts with.
pub fn address(text: &str) -> Option<&str> {
    let link = text.split(ends_address).next()?;
    let mut link = link.trim_end_matches(['.', ',', ';', ':', '!', '?', '\'', '،', '؛', '؟']);
    // The bracket of "(see https://example.com)", but not one that belongs to the address.
    let mut extra = link.matches(')').count().saturating_sub(link.matches('(').count());
    while extra > 0 && link.ends_with(')') {
        link = &link[..link.len() - 1];
        extra -= 1;
    }
    is_address(link).then_some(link)
}

/// Only these can be opened.
pub fn is_address(link: &str) -> bool {
    let host = link.strip_prefix("https://").or_else(|| link.strip_prefix("http://"));
    host.is_some_and(|h| h.starts_with(|c: char| c.is_alphanumeric() || c == '[')) && !link.contains(ends_address)
}

/// Also the signs that change the direction of the text around them, which could make an address look like
/// another.
pub fn ends_address(c: char) -> bool {
    c.is_whitespace() || c.is_control() || "<>\"«»".contains(c) || matches!(c, '\u{061C}' | '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')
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
        assert_eq!(Quote::new("a", &"س".repeat(500)).text.chars().count(), MAX_QUOTE + 1);
        for other in ["hello", "> hello", "> a: b", "> a: b\n ", ">a: b\nc", "", "> : x\ny"] {
            assert_eq!(split(other), (None, other), "{other}");
        }
    }

    #[test]
    fn removes_teamspeaks_marks_but_never_hides_where_a_link_goes() {
        assert_eq!(plain("ببین [URL]https://a.com/x[/URL] خوبه"), "ببین https://a.com/x خوبه");
        assert_eq!(plain("[url=https://evil.com]https://good.com[/url]"), "https://good.com (https://evil.com)");
        for same in ["[URL]https://a.com", "[URL", "[urls]x[/url]", "سلام"] {
            assert_eq!(plain(same), same);
        }
    }

    #[test]
    fn sends_what_the_others_can_read() {
        let quote = Quote::new("a_b", "hi");
        let text = "**سلام** https://a.com";
        assert_eq!(outgoing(ServerKind::Dusk, None, text), text);
        assert_eq!(outgoing(ServerKind::Dusk, Some(&quote), text), format!("> a_b: hi\n{text}"));
        let sent = outgoing(ServerKind::TeamSpeak, Some(&quote), text);
        assert_eq!(sent, "> a_b: hi\n[b]سلام[/b] [URL]https://a.com[/URL]");
        assert_eq!(said(&sent), "سلام https://a.com");
        assert_eq!(split(&sent).0, Some(quote));
        for command in ["!play https://a.com/_x_", "!p *a*"] {
            assert_eq!(outgoing(ServerKind::TeamSpeak, None, command), command);
        }
    }

    #[test]
    fn finds_links() {
        assert_eq!(link("ببین https://a.com/x?y=1، خوبه"), Some("https://a.com/x?y=1"));
        assert_eq!(link("(see http://a.com/b_(c)) ok"), Some("http://a.com/b_(c)"));
        assert_eq!(link("https://a.com."), Some("https://a.com"));
        for none in ["", "a.com", "https://", "http:// x", "file:///etc/passwd", "javascript:alert(1)", "https://\u{202E}moc.a"] {
            assert_eq!(link(none), None, "{none}");
        }
    }
}
