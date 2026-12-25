//! How TeamSpeak's own clients point at a file of a channel: dropped into a chat, it becomes
//!
//! ```text
//! [URL=ts3file://example.com?port=9987&serverUID=xwBg…c0o=&channel=1&path=/&filename=a.jpg&isDir=0&size=91319&fileDateTime=1716445847]a.jpg[/URL]
//! ```
//!
//! Anybody can write such a message. Only the channel, the path and the server's id are used, and
//! never the address.

use std::{collections::HashMap, sync::LazyLock};

use duskhope_protocol::{ChannelId, FileId, FileInfo};
use parking_lot::Mutex;
use sha2::{Digest, Sha256};

/// Files in one message. More of them stay text.
const MAX_FILES: usize = 10;
/// Ids of files on DuskHope servers never have this bit.
const TEAMSPEAK: FileId = 1 << 63;

/// Where a file is.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Spot {
    /// The unique id of the server. Links may leave it out.
    pub server: Option<String>,
    pub channel: ChannelId,
    pub path: String,
}

/// The app knows files by number.
static SPOTS: LazyLock<Mutex<HashMap<FileId, Spot>>> = LazyLock::new(Mutex::default);

impl Spot {
    pub fn id(self) -> FileId {
        let hash = Sha256::digest(format!("{}\n{}\n{}", self.server.as_deref().unwrap_or_default(), self.channel, self.path));
        let id = u64::from_le_bytes(hash[..8].try_into().expect("8 bytes")) | TEAMSPEAK;
        SPOTS.lock().entry(id).or_insert(self);
        id
    }

    pub fn of(id: FileId) -> Option<Self> {
        SPOTS.lock().get(&id).cloned()
    }
}

/// The unique id of a server, written like the app does it.
pub fn uid_hex(uid: &str) -> String {
    base64(uid).map(|b| crate::tls::hex(&b)).unwrap_or_default()
}

fn base64(text: &str) -> Option<Vec<u8>> {
    let (mut out, mut bits, mut have) = (Vec::new(), 0u32, 0);
    for c in text.trim_end_matches('=').bytes() {
        let value = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/".iter().position(|d| *d == c)?;
        (bits, have) = (bits << 6 | value as u32, have + 6);
        if have >= 8 {
            have -= 8;
            out.push((bits >> have) as u8);
        }
    }
    Some(out)
}

/// A name without folders, and without what makes it look like another one.
pub fn clean_name(name: &str) -> String {
    let last = name.rsplit(['/', '\\']).next().unwrap_or_default();
    let odd = |c: char| c.is_control() || matches!(c, '\u{200E}' | '\u{200F}' | '\u{061C}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}');
    let clean: String = last.chars().filter(|c| !odd(*c)).map(|c| if "<>:\"|?*".contains(c) { '_' } else { c }).collect();
    let clean = clean.trim().trim_end_matches('.');
    if clean.is_empty() { "file".into() } else { clean.into() }
}

/// Like TeamSpeak does it: letters stay as they are, and only what would end the value or the tag is
/// written in another way.
fn encode(value: &str) -> String {
    let mut out = String::new();
    for c in value.chars() {
        if c.is_ascii_control() || " %&#=+[]\"<>\\^`{|}".contains(c) {
            out += &format!("%{:02X}", c as u32);
        } else {
            out.push(c);
        }
    }
    out
}

fn decode(value: &str) -> String {
    let (bytes, mut out, mut i) = (value.as_bytes(), Vec::new(), 0);
    while i < bytes.len() {
        let hex = bytes.get(i + 1..i + 3).filter(|_| bytes[i] == b'%').and_then(|h| std::str::from_utf8(h).ok());
        match hex.filter(|h| !h.starts_with('+')).and_then(|h| u8::from_str_radix(h, 16).ok()) {
            Some(b) => {
                out.push(b);
                i += 3;
            }
            None => {
                out.push(bytes[i]);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// The message about a file that was just put on the server. `path` is the whole one.
pub fn message(host: &str, port: u16, server: &str, channel: ChannelId, path: &str, size: u64, unix_secs: u64) -> String {
    let (folder, name) = path.rsplit_once('/').unwrap_or(("", path));
    let folder = if folder.is_empty() { "/" } else { folder };
    let shown = name.replace('[', "(").replace(']', ")");
    format!(
        "[URL=ts3file://{}?port={port}&serverUID={server}&channel={channel}&path={}&filename={}&isDir=0&size={size}&fileDateTime={unix_secs}]{shown}[/URL]",
        encode(host),
        encode(folder),
        encode(name),
    )
}

fn parse(link: &str) -> Option<FileInfo> {
    let query = link.get("ts3file://".len()..)?.split_once('?')?.1;
    let value = |key: &str| query.split('&').find_map(|p| p.split_once('=').filter(|(k, _)| k.eq_ignore_ascii_case(key))).map(|(_, v)| decode(v));
    if value("isDir").is_some_and(|d| d != "0") {
        return None;
    }
    let channel = value("channel")?.parse().ok().filter(|c| *c != 0)?;
    let (folder, name) = (value("path").unwrap_or_default(), value("filename")?);
    let bad = |part: &str| part == "." || part == ".." || part.contains('\\') || part.chars().any(char::is_control);
    if name.is_empty() || name.contains('/') || name.len() + folder.len() > 1024 || bad(&name) || folder.split('/').any(bad) {
        return None;
    }
    let path: String = folder.split('/').filter(|p| !p.is_empty()).chain([name.as_str()]).map(|p| format!("/{p}")).collect();
    let id = Spot { server: value("serverUID").filter(|s| !s.is_empty()), channel, path }.id();
    Some(FileInfo { id, name: clean_name(&name), size: value("size").and_then(|s| s.parse().ok()).unwrap_or(0), from: 0, channel })
}

/// The files a TeamSpeak message points at, and what else it says, which may be nothing.
pub fn shared_files(text: &str) -> (String, Vec<FileInfo>) {
    const SCHEME: &str = "ts3file://";
    let lower = text.to_ascii_lowercase(); // keeps every byte in its place
    let (mut files, mut named, mut rest, mut at) = (Vec::new(), String::new(), String::new(), 0);
    while let Some(start) = lower[at..].find(SCHEME).map(|i| at + i).filter(|_| files.len() < MAX_FILES) {
        let find = |what: &str| lower[start..].find(what).map(|i| start + i);
        // Where all of it starts, the link ends, and all of it ends.
        let place = match ["[url=\"", "[url=", "[url]"].iter().find(|t| lower[at..start].ends_with(**t)) {
            Some(tag) => find("[/url]").and_then(|end| {
                let link = if *tag == "[url]" { end } else { find("]").filter(|i| *i < end)? };
                Some((start - tag.len(), link, end + "[/url]".len()))
            }),
            None => {
                let end = text[start..].find(char::is_whitespace).map_or(text.len(), |i| start + i);
                Some((start, end, end))
            }
        };
        let file = place.and_then(|(from, link, end)| Some((from, end, parse(text[start..link].trim_matches(['"', ' ']))?)));
        let Some((from, end, file)) = file else {
            let past = start + SCHEME.len();
            named += &text[at..past];
            rest += &text[at..past];
            at = past;
            continue;
        };
        named += &text[at..from];
        rest += &text[at..from];
        named += &file.name;
        files.push(file);
        at = end;
    }
    rest += &text[at..];
    if !files.is_empty() && rest.trim().is_empty() {
        return (String::new(), files);
    }
    (named + &text[at..], files)
}

#[cfg(test)]
mod tests {
    use super::*;

    const UID: &str = "xwBgkKOmijLSIK7o4ULBbGx4c0o=";

    #[test]
    fn a_file_comes_out_as_it_went_in() {
        for (path, name) in [("/a.jpg", "a.jpg"), ("/عکس من (2).png", "عکس من (2).png"), ("/imgs/50% [x] & y=z+1#.zip", "50% [x] & y=z+1#.zip")] {
            let text = message("example.com", 9987, UID, 5, path, 91319, 1716445847);
            let (rest, files) = shared_files(&text);
            assert_eq!((rest.as_str(), files.len()), ("", 1), "{text}");
            let f = &files[0];
            assert_eq!((f.name.as_str(), f.size, f.channel, f.id & TEAMSPEAK != 0), (name, 91319, 5, true));
            assert_eq!(Spot::of(f.id), Some(Spot { server: Some(UID.into()), channel: 5, path: path.into() }));
        }
    }

    /// The example of TeamSpeak's own staff: community.teamspeak.com/t/39553/7
    #[test]
    fn writes_it_like_teamspeak() {
        let text = message("example.com", 9987, UID, 1, "/222168253108.jpg", 91319, 1716445847);
        let link = "ts3file://example.com?port=9987&serverUID=xwBgkKOmijLSIK7o4ULBbGx4c0o=&channel=1&path=/&filename=222168253108.jpg&isDir=0&size=91319&fileDateTime=1716445847";
        assert_eq!(text, format!("[URL={link}]222168253108.jpg[/URL]"));
    }

    #[test]
    fn finds_files_among_words() {
        let link = "ts3file://h?channel=1&path=%2Fa%2F&filename=b%20c.txt&size=3";
        for (text, rest) in [
            (format!("ببین [url={link}]other.exe[/url] خوبه"), "ببین b c.txt خوبه"),
            (format!("[URL]{link}[/URL]"), ""),
            (format!("[URL=\"{link}\"]x[/URL] "), ""),
            (format!("bare {link} link"), "bare b c.txt link"),
            (format!("[url={link}]x[/url]\n[url={link}]x[/url]"), ""),
        ] {
            let (got, files) = shared_files(&text);
            assert_eq!(got, rest, "{text}");
            assert!(files.iter().all(|f| f.name == "b c.txt" && Spot::of(f.id).unwrap().path == "/a/b c.txt"), "{files:?}");
            assert_eq!(files.len(), text.matches("ts3file").count());
        }
        let many = format!("[url={link}]x[/url]").repeat(50);
        assert_eq!(shared_files(&many).1.len(), MAX_FILES);
    }

    #[test]
    fn leaves_the_rest_alone() {
        for text in [
            "",
            "سلام [URL]https://a.com[/URL]",
            "ts3file://",
            "ts3file://h?channel=1",
            "ts3file://h?channel=0&filename=a",
            "ts3file://h?channel=x&filename=a",
            "ts3file://h?channel=1&filename=..",
            "ts3file://h?channel=1&path=/../../etc&filename=passwd",
            "ts3file://h?channel=1&filename=..%2F..%2Fpasswd",
            "ts3file://h?channel=1&filename=..%5Cpasswd",
            "ts3file://h?channel=1&filename=a%0Ab",
            "ts3file://h?channel=1&path=/&filename=folder&isDir=1",
            "[URL=ts3file://h?channel=1&filename=a",
            "[URL=ts3file://h?channel=1&filename=a]a",
        ] {
            let (rest, files) = shared_files(text);
            assert_eq!((rest.as_str(), files.len()), (text, 0));
        }
    }

    #[test]
    fn names_are_safe_to_save() {
        assert_eq!(clean_name("../../etc/passwd"), "passwd");
        assert_eq!(clean_name("C:\\x\\a?.txt"), "a_.txt");
        assert_eq!(clean_name("photo\u{202E}gnp.exe"), "photognp.exe");
        assert_eq!(["", "..", " . "].map(clean_name), ["file", "file", "file"].map(String::from));
        assert_eq!(clean_name("عکس من.png"), "عکس من.png");
    }
}
