//! What was said in every channel. Those who come in get the last of it, and can search the rest. Kept in a
//! file too, so that it outlives a restart: one frame for everything that happened, oldest first.

use std::{
    collections::{HashMap, VecDeque},
    fs::File,
    io::Write,
    path::{Path, PathBuf},
    sync::Arc,
};

use duskhope_protocol::{
    decode_body, encode_frame,
    text::{fold, same_name, Query},
    Change, ChannelId, ChannelInfo, FileId, FileInfo, Line, LineId, OldLine, Reaction,
};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};

use crate::files::Owner;

/// What is sent in one frame.
const MAX_BYTES: usize = 256 << 10;
/// What one channel may hold in memory.
const MAX_KEPT: usize = 4 << 20;
/// Rewrite the file, without what is no longer kept, once it has grown by this much.
const REWRITE_AT: u64 = 16 << 20;
/// Messages found at a time, and on each side of one that was asked for.
const FOUND: usize = 50;
const AROUND: usize = 50;
const MAX_REACTIONS: usize = 20;
const MAX_REACTING: usize = 100;

#[derive(Clone, Serialize, Deserialize)]
pub struct Stored {
    line: Line,
    owner: Owner,
}

impl Stored {
    fn size(&self) -> usize {
        let l = &self.line;
        let reactions: usize = l.reactions.iter().map(|r| r.emoji.len() + r.by.iter().map(|b| b.len() + 24).sum::<usize>() + 48).sum();
        l.from.len() + l.text.len() + l.file.as_ref().map_or(0, |f| f.name.len()) + reactions + 96
    }

    fn seen_by(&self, who: &Owner) -> Line {
        Line { ours: self.owner.is(who), ..self.line.clone() }
    }
}

/// In the file. Channels go by their name: ids are only places in the list.
#[derive(Serialize, Deserialize)]
enum Record {
    Said(String, Stored),
    Changed(LineId, Change),
}

pub struct History {
    /// Messages of a channel for those who come in; 0 keeps none at all.
    shown: usize,
    /// Messages of a channel that can be searched.
    keep: usize,
    path: PathBuf,
    inner: Mutex<Inner>,
}

#[derive(Default)]
struct Chat {
    /// By id.
    lines: VecDeque<Arc<Stored>>,
    bytes: usize,
}

impl Chat {
    fn add(&mut self, line: Stored, keep: usize) {
        self.bytes += line.size();
        self.lines.push_back(Arc::new(line));
        while self.lines.len() > keep || self.bytes > MAX_KEPT {
            self.bytes -= self.lines.pop_front().map_or(self.bytes, |l| l.size());
        }
    }

    fn place(&self, id: LineId) -> Option<usize> {
        self.lines.binary_search_by_key(&id, |l| l.line.id).ok()
    }

    fn change(&mut self, id: LineId, change: &Change) -> bool {
        let Some(at) = self.place(id) else { return false };
        self.bytes -= self.lines[at].size();
        match change {
            Change::Gone => {
                self.lines.remove(at);
                return true;
            }
            Change::Text(text) => {
                let l = &mut Arc::make_mut(&mut self.lines[at]).line;
                (l.text, l.edited) = (text.clone(), true);
            }
            Change::Reactions(all) => Arc::make_mut(&mut self.lines[at]).line.reactions.clone_from(all),
        }
        self.bytes += self.lines[at].size();
        true
    }
}

#[derive(Default)]
struct Inner {
    names: HashMap<ChannelId, String>,
    channels: HashMap<ChannelId, Chat>,
    last: LineId,
    file: Option<File>,
    written: u64,
}

impl Inner {
    /// Higher than all before, whatever the clock says.
    fn next_id(&mut self, ts_ms: u64) -> LineId {
        self.last = (self.last + 1).max(ts_ms * 1000);
        self.last
    }

    fn save(&mut self, record: &Record) {
        if let (Ok(frame), Some(file)) = (encode_frame(record), &mut self.file) {
            if let Err(e) = file.write_all(&frame) {
                tracing::warn!("chat history not saved: {e}");
            }
            self.written += frame.len() as u64;
        }
    }
}

fn frames<T: serde::de::DeserializeOwned>(path: &Path) -> Vec<T> {
    let saved = std::fs::read(path).unwrap_or_default();
    let (mut rest, mut out) = (&saved[..], Vec::new());
    // A crash can leave half a message at the end.
    while let Some((len, more)) = rest.split_first_chunk::<4>() {
        let len = u32::from_le_bytes(*len) as usize;
        let Some(item) = more.get(..len).and_then(|body| decode_body(body).ok()) else { break };
        rest = &more[len..];
        out.push(item);
    }
    out
}

impl History {
    /// `has` tells whether a file is still there.
    pub fn load(dir: &Path, shown: usize, keep: usize, channels: &[ChannelInfo], has: impl Fn(FileId) -> bool) -> Self {
        let path = dir.join("chat-log");
        // From before version 0.4.0, which has neither ids nor changes.
        let old = dir.join("chat-history");
        let history = Self { shown, keep: if shown == 0 { 0 } else { keep.max(shown) }, path, inner: Mutex::default() };
        let mut inner = history.inner.lock();
        inner.names = channels.iter().map(|c| (c.id, c.name.clone())).collect();
        if shown == 0 {
            // Turned off: neither should the old ones stay around.
            let _ = std::fs::remove_file(&history.path);
            let _ = std::fs::remove_file(old);
            drop(inner);
            return history;
        }
        let channel = |name: &str| channels.iter().find(|c| c.name == name).map(|c| c.id);
        if !history.path.exists() {
            for (name, l) in frames::<(String, OldLine)>(&old) {
                let id = inner.next_id(l.ts_ms);
                let line = Line { id, from: l.from, text: l.text, ts_ms: l.ts_ms, file: None, ours: false, edited: false, reactions: Vec::new() };
                if let Some(c) = channel(&name) {
                    inner.channels.entry(c).or_default().add(Stored { line, owner: Owner::default() }, history.keep);
                }
            }
        }
        for record in frames::<Record>(&history.path) {
            match record {
                Record::Said(name, mut l) => {
                    inner.last = inner.last.max(l.line.id);
                    let Some(c) = channel(&name) else { continue };
                    if let Some(f) = &mut l.line.file {
                        if !has(f.id) {
                            continue;
                        }
                        (f.channel, f.from) = (c, 0);
                    }
                    inner.channels.entry(c).or_default().add(l, history.keep);
                }
                Record::Changed(id, change) => {
                    let _ = inner.channels.values_mut().any(|c| c.change(id, &change));
                }
            }
        }
        history.rewrite(&mut inner);
        if inner.file.is_some() {
            let _ = std::fs::remove_file(old);
        }
        drop(inner);
        history
    }

    /// Whether anything is kept, so that it can be changed later.
    pub fn on(&self) -> bool {
        self.keep > 0
    }

    pub fn add(&self, channel: ChannelId, from: &str, owner: Owner, text: String, ts_ms: u64, file: Option<FileInfo>) -> Line {
        let mut inner = self.inner.lock();
        let id = inner.next_id(ts_ms);
        let line = Line { id, from: from.into(), text, ts_ms, file, ours: false, edited: false, reactions: Vec::new() };
        if self.keep == 0 {
            return line;
        }
        let stored = Stored { line: line.clone(), owner };
        if let Some(name) = inner.names.get(&channel).cloned() {
            inner.save(&Record::Said(name, stored.clone()));
        }
        inner.channels.entry(channel).or_default().add(stored, self.keep);
        self.tidy(&mut inner);
        line
    }

    /// Change a message, if `allow` says so once it has seen it and whose it is.
    pub fn change(&self, channel: ChannelId, id: LineId, allow: impl FnOnce(&Line, &Owner) -> Result<Change, &'static str>) -> Result<(Change, Line), &'static str> {
        let mut inner = self.inner.lock();
        let chat = inner.channels.entry(channel).or_default();
        let before = chat.place(id).map(|i| chat.lines[i].clone()).ok_or("this message is not there any more")?;
        let change = allow(&before.line, &before.owner)?;
        chat.change(id, &change);
        inner.save(&Record::Changed(id, change.clone()));
        self.tidy(&mut inner);
        Ok((change, before.line.clone()))
    }

    /// A message as it is.
    pub fn line(&self, channel: ChannelId, id: LineId) -> Option<Line> {
        let inner = self.inner.lock();
        let chat = inner.channels.get(&channel)?;
        chat.place(id).map(|at| chat.lines[at].line.clone())
    }

    /// Delete all that an account wrote, and its reactions. Returns what happened, by channel, the oldest first.
    pub fn erase(&self, account: &str) -> Vec<(ChannelId, Vec<(LineId, Change)>)> {
        let mut inner = self.inner.lock();
        let name = same_name(account);
        let change = |l: &Arc<Stored>| {
            if l.owner.account.as_deref() == Some(account) {
                return Some((l.line.id, Change::Gone));
            }
            let theirs = |by: &String| same_name(by) == name;
            if !l.line.reactions.iter().any(|r| r.by.iter().any(theirs)) {
                return None;
            }
            let mut left = l.line.reactions.clone();
            left.iter_mut().for_each(|r| r.by.retain(|by| !theirs(by)));
            left.retain(|r| !r.by.is_empty());
            Some((l.line.id, Change::Reactions(left)))
        };
        let mut done = Vec::new();
        for (channel, chat) in &mut inner.channels {
            let changes: Vec<_> = chat.lines.iter().filter_map(change).collect();
            for (id, change) in &changes {
                chat.change(*id, change);
            }
            if !changes.is_empty() {
                done.push((*channel, changes));
            }
        }
        if !done.is_empty() {
            self.rewrite(&mut inner);
        }
        done
    }

    /// The message with this file.
    pub fn of_file(&self, channel: ChannelId, file: FileId) -> Option<LineId> {
        let inner = self.inner.lock();
        let found = inner.channels.get(&channel)?.lines.iter().rev().find(|l| l.line.file.as_ref().is_some_and(|f| f.id == file));
        found.map(|l| l.line.id)
    }

    /// Whoever takes this name next did not write what is there.
    pub fn disown(&self, account: &str) {
        let mut inner = self.inner.lock();
        let mut changed = false;
        for l in inner.channels.values_mut().flat_map(|c| &mut c.lines).filter(|l| l.owner.account.as_deref() == Some(account)) {
            Arc::make_mut(l).owner.account = None;
            changed = true;
        }
        if changed {
            self.rewrite(&mut inner);
        }
    }

    /// The channels are these now. Those that were renamed keep their history, those that are gone lose it.
    pub fn follow(&self, channels: &[ChannelInfo]) {
        if self.keep == 0 {
            return;
        }
        let mut inner = self.inner.lock();
        inner.names = channels.iter().map(|c| (c.id, c.name.clone())).collect();
        inner.channels.retain(|id, _| channels.iter().any(|c| c.id == *id));
        self.rewrite(&mut inner);
    }

    /// The last of a channel, or nothing if none is kept.
    pub fn of(&self, channel: ChannelId, who: &Owner) -> Option<Vec<Line>> {
        let inner = self.inner.lock();
        self.on().then(|| {
            let Some(chat) = inner.channels.get(&channel) else { return Vec::new() };
            let mut lines = fitting(chat.lines.iter().rev().take(self.shown), who);
            lines.reverse();
            lines
        })
    }

    /// A message with those before and after it.
    pub fn around(&self, channel: ChannelId, id: LineId, who: &Owner) -> Vec<Line> {
        let inner = self.inner.lock();
        let Some((chat, at)) = inner.channels.get(&channel).and_then(|c| Some((c, c.place(id)?))) else { return Vec::new() };
        let mut lines = fitting(chat.lines.range(..=at).rev().take(AROUND + 1), who);
        lines.reverse();
        lines.extend(fitting(chat.lines.range(at + 1..).take(AROUND), who));
        lines
    }

    /// All of a channel, to search in it without holding up anybody.
    pub fn all(&self, channel: ChannelId) -> Vec<Arc<Stored>> {
        self.inner.lock().channels.get(&channel).map_or_else(Vec::new, |c| c.lines.iter().cloned().collect())
    }

    fn tidy(&self, inner: &mut Inner) {
        if inner.written > REWRITE_AT {
            self.rewrite(inner);
        }
    }

    fn rewrite(&self, inner: &mut Inner) {
        let new = self.path.with_extension("new");
        let write = || -> anyhow::Result<File> {
            let mut frames = Vec::new();
            for (channel, chat) in &inner.channels {
                let Some(name) = inner.names.get(channel) else { continue };
                for line in &chat.lines {
                    frames.extend(encode_frame(&Record::Said(name.clone(), (**line).clone()))?);
                }
            }
            let mut options = File::options();
            options.create(true).write(true).truncate(true);
            #[cfg(unix)]
            std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
            let mut file = options.open(&new)?;
            file.write_all(&frames)?;
            std::fs::rename(&new, &self.path)?;
            Ok(file)
        };
        inner.written = 0;
        inner.file = write().map_err(|e| tracing::warn!("cannot save the chat history in {}: {e}", self.path.display())).ok();
    }
}

/// As many as go into one frame.
fn fitting<'a>(lines: impl Iterator<Item = &'a Arc<Stored>>, who: &Owner) -> Vec<Line> {
    let mut bytes = 0;
    let fits = lines.take_while(|l| {
        bytes += l.size();
        bytes <= MAX_BYTES
    });
    fits.map(|l| l.seen_by(who)).collect()
}

/// The newest messages that have what is looked for, and whether there are more. Slow.
pub fn search(all: &[Arc<Stored>], text: &str, before: Option<LineId>, who: &Owner) -> (Vec<Line>, bool) {
    let query = Query::new(text);
    if query.is_empty() {
        return (Vec::new(), false);
    }
    let finds = |l: &&Arc<Stored>| {
        let l = &l.line;
        let file = l.file.as_ref().map_or("", |f| &f.name);
        before.is_none_or(|b| l.id < b) && query.finds(&[&l.from, &l.text, file].map(fold).join("\n"))
    };
    let found: Vec<&Arc<Stored>> = all.iter().rev().filter(finds).take(FOUND + 1).collect();
    let lines = fitting(found.iter().take(FOUND).copied(), who);
    let more = found.len() > lines.len();
    (lines, more)
}

/// The reactions once somebody has added theirs, or taken it back.
pub fn react(mut all: Vec<Reaction>, name: &str, emoji: &str, on: bool) -> Result<Vec<Reaction>, &'static str> {
    if let Some(r) = all.iter_mut().find(|r| r.emoji == emoji) {
        r.by.retain(|n| n != name);
        if on && r.by.len() < MAX_REACTING {
            r.by.push(name.into());
        }
    } else if on {
        if all.len() >= MAX_REACTIONS {
            return Err("this message has too many reactions");
        }
        all.push(Reaction { emoji: emoji.into(), by: vec![name.into()] });
    }
    all.retain(|r| !r.by.is_empty());
    Ok(all)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn me() -> Owner {
        Owner { account: Some("ali".into()), user: 7 }
    }

    fn say(h: &History, channel: ChannelId, text: &str) -> LineId {
        h.add(channel, "ali", me(), text.into(), 1, None).id
    }

    fn texts(h: &History, channel: ChannelId) -> Vec<String> {
        h.of(channel, &me()).unwrap_or_default().into_iter().map(|l| l.text).collect()
    }

    fn channels(names: &[&str]) -> Vec<ChannelInfo> {
        crate::state::channels(&names.iter().map(|s| s.to_string()).collect::<Vec<_>>())
    }

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("duskhope-history-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn outlives_a_restart_and_follows_the_channels_name() {
        let dir = temp("restart");
        let load = |names: &[&str], shown| History::load(&dir, shown, 3, &channels(names), |_| true);
        let h = load(&["Lobby", "Games"], 3);
        for i in 0..5 {
            say(&h, 0, &i.to_string());
        }
        say(&h, 1, "in games");
        assert_eq!(texts(&h, 0), ["2", "3", "4"]);

        // A crash in the middle of a message.
        let path = dir.join("chat-log");
        File::options().append(true).open(&path).unwrap().write_all(&[200, 0, 0, 0, 1]).unwrap();
        let h = load(&["Games", "Lobby"], 3);
        assert_eq!((texts(&h, 0), texts(&h, 1)), (vec!["in games".to_string()], ["2", "3", "4"].map(String::from).to_vec()));
        say(&h, 0, "after");
        let h = load(&["Games"], 3);
        assert_eq!(texts(&h, 0), ["in games", "after"]);

        h.follow(&[ChannelInfo { id: 0, name: "Playground".into() }]);
        let h = load(&["Lobby", "Playground"], 3);
        assert_eq!((texts(&h, 0).len(), texts(&h, 1)), (0, ["in games", "after"].map(String::from).to_vec()), "renamed");

        say(&load(&["Games"], 0), 0, "x");
        assert!(!path.exists(), "turned off, but still kept");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn takes_over_what_older_versions_saved() {
        let dir = temp("old");
        let old = |text: &str, ts_ms| encode_frame(&("Lobby", OldLine { from: "ali".into(), text: text.into(), ts_ms, file: None })).unwrap();
        std::fs::write(dir.join("chat-history"), [old("one", 5), old("two", 5)].concat()).unwrap();
        for _ in 0..2 {
            let h = History::load(&dir, 10, 10, &channels(&["Lobby"]), |_| true);
            assert_eq!(texts(&h, 0), ["one", "two"]);
            assert!(h.of(0, &me()).unwrap().iter().all(|l| !l.ours), "nobody knows who that was");
            assert!(!dir.join("chat-history").exists());
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn changes_outlive_a_restart_too() {
        let dir = temp("changes");
        let load = || History::load(&dir, 10, 10, &channels(&["Lobby"]), |id| id == 1);
        let h = load();
        let ids = ["a", "b", "c"].map(|t| say(&h, 0, t));
        let file = |id| FileInfo { id, name: "x.png".into(), size: 1, from: 7, channel: 0 };
        h.add(0, "ali", me(), String::new(), 1, Some(file(1)));
        h.add(0, "ali", me(), String::new(), 1, Some(file(2)));
        h.change(0, ids[0], |_, _| Ok(Change::Text("A".into()))).unwrap();
        h.change(0, ids[1], |_, _| Ok(Change::Gone)).unwrap();
        h.change(0, ids[2], |l, _| react(l.reactions.clone(), "sara", "👍", true).map(Change::Reactions)).unwrap();
        assert!(h.change(0, ids[1], |_, _| Ok(Change::Gone)).is_err());
        assert!(h.change(0, ids[0], |_, _| Err("no")).is_err());
        for h in [h, load(), load()] {
            let lines = h.of(0, &me()).unwrap();
            assert_eq!((lines[0].text.as_str(), lines[0].edited, lines[0].ours), ("A", true, true));
            assert_eq!((lines[1].text.as_str(), lines[1].reactions[0].by.as_slice()), ("c", &["sara".to_string()][..]));
            assert_eq!(lines[2].file.as_ref().map(|f| f.id), Some(1));
        }
        let h = load();
        assert_eq!(h.of(0, &me()).unwrap().len(), 3, "a message whose file is gone goes too");
        assert!(say(&h, 0, "later") > ids[2]);
        // After a restart an id says nothing any more, only the account does.
        assert!(!h.of(0, &Owner { account: None, user: 7 }).unwrap()[0].ours);
        h.disown("ali");
        assert!(!load().of(0, &me()).unwrap()[0].ours, "somebody else has the name now");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_channels_history_fits_in_one_frame() {
        let h = History { shown: 1000, keep: 5000, path: PathBuf::new(), inner: Mutex::default() };
        let ids: Vec<LineId> = (0..2000).map(|_| say(&h, 0, &"x".repeat(duskhope_protocol::MAX_CHAT_LEN))).collect();
        assert!(h.all(0).len() < 1100, "not more memory than that");
        let lines = h.of(0, &me()).unwrap();
        assert!(lines.len() > 50, "{}", lines.len());
        assert_eq!(lines.last().unwrap().id, ids[1999]);
        encode_frame(&duskhope_protocol::ServerMsg::Lines { channel: 0, lines }).unwrap();
        let lines = h.around(0, ids[1500], &me());
        assert!(lines.iter().any(|l| l.id == ids[1500]) && lines.is_sorted_by_key(|l| l.id));
        encode_frame(&duskhope_protocol::ServerMsg::Around { id: 0, lines }).unwrap();
    }

    #[test]
    fn finds_what_is_older_than_what_is_shown() {
        let h = History { shown: 2, keep: 1000, path: PathBuf::new(), inner: Mutex::default() };
        for i in 0..200 {
            say(&h, 0, &if i % 2 == 0 { format!("كتاب {i}") } else { "x".into() });
        }
        assert_eq!(texts(&h, 0).len(), 2);
        let (first, more) = search(&h.all(0), "کتاب", None, &me());
        assert!(first.len() == FOUND && more && first[0].text == "كتاب 198");
        let (rest, more) = search(&h.all(0), "کتاب ali", first.last().map(|l| l.id), &me());
        assert!(rest.len() == FOUND && !more && rest.last().unwrap().text == "كتاب 0");
        assert!(search(&h.all(0), " ", None, &me()).0.is_empty());
        let near = h.around(0, rest[49].id, &me());
        assert_eq!((near.len(), near[0].id), (AROUND + 1, rest[49].id));
    }

    #[test]
    fn everybody_reacts_once_with_each_emoji() {
        let mut all = Vec::new();
        for (name, emoji, on) in [("a", "👍", true), ("b", "👍", true), ("a", "👍", true), ("b", "🎉", true), ("b", "🎉", false), ("c", "🔥", false)] {
            all = react(all, name, emoji, on).unwrap();
        }
        assert_eq!(all, [Reaction { emoji: "👍".into(), by: vec!["b".into(), "a".into()] }]);
        for i in 1..MAX_REACTIONS {
            all = react(all, "a", &i.to_string(), true).unwrap();
        }
        assert!(react(all, "a", "x", true).is_err());
    }
}
