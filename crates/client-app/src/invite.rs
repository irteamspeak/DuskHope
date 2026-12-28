//! Links that lead into a server, and maybe to a channel there:
//! `duskhope://join?address=example.com&channel=5&name=My%20server`. TeamSpeak's own
//! `ts3server://example.com?port=9987&cid=5` are understood too.
//!
//! What we give out is a web address with the same in it, because most chat apps make only those
//! clickable. That page opens the app, or offers it for download. The part after the `#` stays in the
//! browser: the website never learns who was invited where.

use std::sync::Mutex;

use duskhope_client_core::ChannelId;

pub const SCHEME: &str = "duskhope";
const PAGE: &str = "voiceteam.ir/open";

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Invite {
    pub address: String,
    pub channel: Option<ChannelId>,
    /// What to call the server.
    pub name: String,
    /// Some TeamSpeak links have one. Ours never do: links are passed around.
    pub password: String,
}

/// The links the system gave us, since they were last taken.
static OPENED: Mutex<Vec<Invite>> = Mutex::new(Vec::new());

pub fn opened(link: &str) {
    match Invite::parse(link) {
        Some(invite) => OPENED.lock().unwrap().push(invite),
        None => tracing::warn!("not an invite link"),
    }
}

/// The last one is what the user wants now.
pub fn take() -> Option<Invite> {
    OPENED.lock().unwrap().drain(..).next_back()
}

/// Text from a link is written by somebody else.
pub fn clean(text: &str, max: usize) -> String {
    text.chars().filter(|c| !c.is_control()).take(max).collect::<String>().trim().to_string()
}

fn decode(text: &str) -> String {
    let mut out = Vec::new();
    let mut rest = text.as_bytes();
    while let [first, more @ ..] = rest {
        let hex = more.get(..2).filter(|_| *first == b'%').and_then(|h| std::str::from_utf8(h).ok()).and_then(|h| u8::from_str_radix(h, 16).ok());
        out.push(hex.unwrap_or(*first));
        rest = if hex.is_some() { &more[2..] } else { more };
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn encode(text: &str) -> String {
    text.bytes()
        .map(|b| if b.is_ascii_alphanumeric() || b"-._~:[]".contains(&b) { char::from(b).to_string() } else { format!("%{b:02X}") })
        .collect()
}

/// Whether both are the same, as somebody may have typed them.
pub fn same_address(a: &str, b: &str) -> bool {
    let plain = |a: &str| {
        let a = a.trim().to_lowercase();
        // TeamSpeak's usual port, which links have and people leave out.
        a.strip_suffix(":9987").map(str::to_string).unwrap_or(a)
    };
    plain(a) == plain(b)
}

impl Invite {
    pub fn parse(link: &str) -> Option<Self> {
        let (scheme, rest) = link.trim().split_once("://")?;
        let teamspeak = scheme.eq_ignore_ascii_case("ts3server");
        let page = rest.strip_prefix("www.").unwrap_or(rest).strip_prefix(PAGE).filter(|_| scheme.eq_ignore_ascii_case("https"));
        if !teamspeak && page.is_none() && !scheme.eq_ignore_ascii_case(SCHEME) {
            return None;
        }
        let (host, query) = match page {
            Some(rest) => ("", rest.trim_start_matches('/').strip_prefix('#')?),
            None => rest.split_once('?').unwrap_or((rest, "")),
        };
        let value = |key: &str| {
            let found = query.split('&').filter_map(|p| p.split_once('=')).find(|(k, _)| k.eq_ignore_ascii_case(key));
            found.map(|(_, v)| decode(v)).unwrap_or_default()
        };
        let address = if teamspeak {
            let host = decode(host.trim_end_matches('/'));
            match value("port").parse::<u16>() {
                Ok(port) if !host.is_empty() => format!("{host}:{port}"),
                _ => host,
            }
        } else {
            value("address")
        };
        let address = clean(&address, 255);
        if address.is_empty() || address.contains(char::is_whitespace) {
            return None;
        }
        let (channel, name) = if teamspeak { ("cid", "addbookmark") } else { ("channel", "name") };
        Some(Self { address, channel: value(channel).parse().ok(), name: clean(&value(name), 60), password: clean(&value("password"), 255) })
    }

    /// Whether that is the address of a server, as somebody may have typed it.
    pub fn leads_to(&self, address: &str) -> bool {
        same_address(&self.address, address)
    }

    pub fn link(&self) -> String {
        let mut link = format!("https://{PAGE}#address={}", encode(&self.address));
        if let Some(channel) = self.channel {
            link += &format!("&channel={channel}");
        }
        if !self.name.is_empty() && self.name != self.address {
            link += &format!("&name={}", encode(&self.name));
        }
        link
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_link_says_what_was_put_in() {
        for (address, channel, name) in [("example.com", Some(5), "سرور ما & co"), ("[::1]:7878", None, ""), ("nickname", Some(0), "100% + ?")] {
            let invite = Invite { address: address.into(), channel, name: name.into(), password: String::new() };
            let link = invite.link();
            assert!(link.is_ascii() && !link.contains(' '), "{link}");
            assert_eq!(Invite::parse(&link), Some(invite), "{link}");
        }
        let link = Invite { address: "example.com".into(), channel: Some(5), name: "My server".into(), ..Default::default() }.link();
        assert_eq!(link, "https://voiceteam.ir/open#address=example.com&channel=5&name=My%20server");
        assert_eq!(Invite::parse("https://www.voiceteam.ir/open/#address=a").unwrap().address, "a");
        assert_eq!(Invite::parse("duskhope://join?address=a&channel=5").unwrap().channel, Some(5));
        let secret = Invite { address: "a".into(), password: "secret".into(), ..Default::default() };
        assert!(!secret.link().contains("secret"));
    }

    #[test]
    fn understands_teamspeaks_links() {
        let got = Invite::parse("ts3server://ts.example.com/?port=9002&nickname=x&password=a%20b&cid=12").unwrap();
        assert_eq!(got, Invite { address: "ts.example.com:9002".into(), channel: Some(12), name: String::new(), password: "a b".into() });
        assert_eq!(Invite::parse(" TS3SERVER://example.com ").unwrap().address, "example.com");
    }

    #[test]
    fn finds_the_server_it_leads_to() {
        let to = |a: &str| Invite { address: a.into(), ..Default::default() };
        assert!(to("TS.example.com:9987").leads_to(" ts.example.com ") && to("a").leads_to("a:9987"));
        assert!(!to("a:7878").leads_to("a") && !to("a").leads_to("b"));
    }

    #[test]
    fn refuses_what_is_no_invite() {
        for link in ["", "example.com", "https://example.com", "https://voiceteam.ir/open", "https://voiceteam.ir/opening#address=a", "http://voiceteam.ir/open#address=a", "https://evil.com/voiceteam.ir/open#address=a", "duskhope://join", "duskhope://join?address=", "duskhope://join?address=a%20b", "ts3server://"] {
            assert_eq!(Invite::parse(link), None, "{link}");
        }
        // Broken or hostile, but harmless.
        let odd = Invite::parse("duskhope://join?address=a%0Ab%&channel=-1&name=%FF%E2").unwrap();
        assert_eq!((odd.address.as_str(), odd.channel), ("ab%", None));
        assert!(Invite::parse(&format!("duskhope://join?address={}", "a".repeat(9999))).unwrap().address.len() <= 255);
    }
}
