//! The last messages of every channel, for those who come in later. Kept in a file too, so that they
//! outlive a restart: one frame per message, oldest first.

use std::{
    collections::{HashMap, VecDeque},
    fs::File,
    io::Write,
    path::PathBuf,
};

use duskhope_protocol::{decode_body, encode_frame, ChannelId, ChannelInfo, OldLine};
use parking_lot::Mutex;

/// What one channel may hold. It is sent in one frame.
const MAX_BYTES: usize = 256 << 10;
/// Rewrite the file, without what is no longer kept, once it has grown by this much.
const REWRITE_AT: u64 = 16 << 20;

/// A message in the file. By the channel's name: ids are only places in the list.
type Saved = (String, OldLine);

pub struct History {
    /// Messages per channel; 0 keeps none.
    keep: usize,
    path: PathBuf,
    inner: Mutex<Inner>,
}

#[derive(Default)]
struct Inner {
    names: HashMap<ChannelId, String>,
    channels: HashMap<ChannelId, VecDeque<OldLine>>,
    file: Option<File>,
    written: u64,
}

fn size(line: &OldLine) -> usize {
    line.from.len() + line.text.len() + line.file.as_ref().map_or(0, |f| f.name.len()) + 64
}

impl Inner {
    fn add(&mut self, channel: ChannelId, line: OldLine, keep: usize) {
        let lines = self.channels.entry(channel).or_default();
        lines.push_back(line);
        let mut bytes: usize = lines.iter().map(size).sum();
        while lines.len() > keep || bytes > MAX_BYTES {
            bytes -= lines.pop_front().map_or(0, |l| size(&l));
        }
    }
}

impl History {
    pub fn load(path: PathBuf, keep: usize, channels: &[ChannelInfo]) -> Self {
        let history = Self { keep, path, inner: Mutex::default() };
        history.inner.lock().names = channels.iter().map(|c| (c.id, c.name.clone())).collect();
        if keep == 0 {
            // Turned off: neither should the old ones stay around.
            let _ = std::fs::remove_file(&history.path);
            return history;
        }
        let saved = std::fs::read(&history.path).unwrap_or_default();
        let mut inner = history.inner.lock();
        let mut rest = &saved[..];
        // A crash can leave half a message at the end.
        while let Some((len, more)) = rest.split_first_chunk::<4>() {
            let len = u32::from_le_bytes(*len) as usize;
            let Some((name, line)) = more.get(..len).and_then(|body| decode_body::<Saved>(body).ok()) else { break };
            rest = &more[len..];
            if let Some(channel) = channels.iter().find(|c| c.name == name) {
                inner.add(channel.id, line, keep);
            }
        }
        history.rewrite(&mut inner);
        drop(inner);
        history
    }

    pub fn add(&self, channel: ChannelId, line: OldLine) {
        if self.keep == 0 {
            return;
        }
        let mut inner = self.inner.lock();
        // Files are forgotten at a restart, so there is no use in keeping track of them.
        if line.file.is_none() {
            let frame = inner.names.get(&channel).and_then(|name| encode_frame(&(name, &line)).ok());
            if let (Some(frame), Some(file)) = (frame, &mut inner.file) {
                if let Err(e) = file.write_all(&frame) {
                    tracing::warn!("chat history not saved: {e}");
                }
                inner.written += frame.len() as u64;
            }
        }
        inner.add(channel, line, self.keep);
        if inner.written > REWRITE_AT {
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

    pub fn of(&self, channel: ChannelId) -> Vec<OldLine> {
        self.inner.lock().channels.get(&channel).into_iter().flatten().cloned().collect()
    }

    fn rewrite(&self, inner: &mut Inner) {
        let new = self.path.with_extension("new");
        let write = || -> anyhow::Result<File> {
            let mut frames = Vec::new();
            for (channel, lines) in &inner.channels {
                let Some(name) = inner.names.get(channel) else { continue };
                for line in lines.iter().filter(|l| l.file.is_none()) {
                    frames.extend(encode_frame(&(name, line))?);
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

#[cfg(test)]
mod tests {
    use super::*;

    fn line(text: &str) -> OldLine {
        OldLine { from: "ali".into(), text: text.into(), ts_ms: 1, file: None }
    }

    fn texts(h: &History, channel: ChannelId) -> Vec<String> {
        h.of(channel).into_iter().map(|l| l.text).collect()
    }

    #[test]
    fn outlives_a_restart_and_follows_the_channels_name() {
        let dir = std::env::temp_dir().join(format!("duskhope-history-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("chat-history");
        let channels = |names: &[&str]| crate::state::channels(&names.iter().map(|s| s.to_string()).collect::<Vec<_>>());
        let h = History::load(path.clone(), 3, &channels(&["Lobby", "Games"]));
        for i in 0..5 {
            h.add(0, line(&i.to_string()));
        }
        h.add(1, line("in games"));
        assert_eq!(texts(&h, 0), ["2", "3", "4"]);

        // A crash in the middle of a message.
        File::options().append(true).open(&path).unwrap().write_all(&[200, 0, 0, 0, 1]).unwrap();
        let h = History::load(path.clone(), 3, &channels(&["Games", "Lobby"]));
        assert_eq!((texts(&h, 0), texts(&h, 1)), (vec!["in games".to_string()], ["2", "3", "4"].map(String::from).to_vec()));
        h.add(0, line("after"));
        let h = History::load(path.clone(), 3, &channels(&["Games"]));
        assert_eq!(texts(&h, 0), ["in games", "after"]);

        h.follow(&[ChannelInfo { id: 0, name: "Playground".into() }]);
        let h = History::load(path.clone(), 3, &channels(&["Lobby", "Playground"]));
        assert_eq!((texts(&h, 0).len(), texts(&h, 1)), (0, ["in games", "after"].map(String::from).to_vec()), "renamed");

        History::load(path.clone(), 0, &channels(&["Games"])).add(0, line("x"));
        assert!(!path.exists(), "turned off, but still kept");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_channels_history_fits_in_one_frame() {
        let h = History { keep: 1000, path: PathBuf::new(), inner: Mutex::default() };
        for _ in 0..1000 {
            h.add(0, line(&"x".repeat(duskhope_protocol::MAX_CHAT_LEN)));
        }
        let lines = h.of(0);
        assert!(lines.len() > 50, "{}", lines.len());
        encode_frame(&duskhope_protocol::ServerMsg::History { channel: 0, lines }).unwrap();
    }
}
