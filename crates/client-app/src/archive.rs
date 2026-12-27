//! Chats on TeamSpeak servers, kept on this device: those servers don't keep any. One file per server, one
//! message per line, oldest first and as they were sent.

use std::{
    collections::{HashMap, VecDeque},
    fs::{self, File},
    io::Write,
    path::PathBuf,
};

use duskhope_client_core::ChannelId;
use serde::{Deserialize, Serialize};

/// Messages of each channel and person.
const KEEP: usize = 1000;

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Place {
    Channel(ChannelId),
    /// By their TeamSpeak identity: anybody can take a name.
    Person(String),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Line {
    pub place: Place,
    pub from: String,
    pub text: String,
    pub ts_ms: u64,
    /// The TeamSpeak identity of who wrote it. Older lines don't have it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub uid: Option<String>,
}

pub struct Archive {
    path: PathBuf,
    file: Option<File>,
    lines: HashMap<Place, VecDeque<Line>>,
    /// Whether new messages are kept.
    pub saving: bool,
}

fn folder() -> PathBuf {
    let config = duskhope_client_core::config_dir();
    // Android copies the app's other files to the user's Google account.
    #[cfg(target_os = "android")]
    if let Some(app) = config.ancestors().find(|p| p.ends_with("files")).and_then(|p| p.parent()) {
        return app.join("no_backup").join("chats");
    }
    config.join("chats")
}

/// Those of every server. A running connection has to [`Archive::forget`] first.
pub fn delete_all() {
    match fs::remove_dir_all(folder()) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => tracing::warn!("saved chats not deleted: {e}"),
        _ => {}
    }
}

impl Archive {
    /// `server`: what tells it from all others, fit for a file name.
    pub fn open(server: &str, saving: bool) -> Self {
        Self::load(folder().join(format!("{server}.jsonl")), saving)
    }

    fn load(path: PathBuf, saving: bool) -> Self {
        let saved = fs::read(&path).unwrap_or_default();
        let mut lines: HashMap<Place, VecDeque<Line>> = HashMap::new();
        // A crash can leave half a message at the end.
        let mut tidy = saved.is_empty() || saved.ends_with(b"\n");
        for text in saved.split(|b| *b == b'\n').filter(|l| !l.is_empty()) {
            match serde_json::from_slice::<Line>(text) {
                Ok(line) => tidy &= !add(&mut lines, line),
                Err(_) => tidy = false,
            }
        }
        drop(saved);
        let mut archive = Self { path, file: None, lines, saving };
        if !tidy {
            if let Err(e) = archive.rewrite() {
                tracing::warn!("saved chats not tidied up: {e}");
            }
        }
        archive
    }

    pub fn add(&mut self, line: Line) {
        if !self.saving {
            return;
        }
        if let Err(e) = self.append(&line) {
            tracing::warn!("chat not saved: {e}");
        }
        add(&mut self.lines, line);
    }

    pub fn of(&self, place: &Place) -> impl Iterator<Item = &Line> {
        self.lines.get(place).into_iter().flatten()
    }

    pub fn channels(&self) -> impl Iterator<Item = (ChannelId, &VecDeque<Line>)> {
        self.lines.iter().filter_map(|(place, lines)| match place {
            Place::Channel(id) => Some((*id, lines)),
            Place::Person(_) => None,
        })
    }

    pub fn forget(&mut self) {
        // Windows does not delete open files.
        self.file = None;
        self.lines.clear();
        let _ = fs::remove_file(&self.path);
    }

    fn append(&mut self, line: &Line) -> std::io::Result<()> {
        let mut text = serde_json::to_vec(line)?;
        text.push(b'\n');
        if self.file.is_none() {
            self.file = Some(self.create(&self.path, File::options().append(true))?);
        }
        self.file.as_mut().map_or(Ok(()), |f| f.write_all(&text))
    }

    fn rewrite(&mut self) -> std::io::Result<()> {
        let mut all: Vec<&Line> = self.lines.values().flatten().collect();
        all.sort_by_key(|l| l.ts_ms);
        let mut text = Vec::new();
        for line in all {
            serde_json::to_writer(&mut text, line)?;
            text.push(b'\n');
        }
        let new = self.path.with_extension("new");
        self.create(&new, File::options().write(true).truncate(true))?.write_all(&text)?;
        fs::rename(&new, &self.path)
    }

    /// For the user's eyes only, where the system knows such a thing.
    fn create(&self, path: &PathBuf, options: &mut fs::OpenOptions) -> std::io::Result<File> {
        if let Some(folder) = path.parent() {
            fs::create_dir_all(folder)?;
        }
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(options, 0o600);
        options.create(true).open(path)
    }
}

/// True if an old one had to go for it.
fn add(lines: &mut HashMap<Place, VecDeque<Line>>, line: Line) -> bool {
    let lines = lines.entry(line.place.clone()).or_default();
    lines.push_back(line);
    lines.len() > KEEP && lines.pop_front().is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(place: Place, n: usize) -> Line {
        Line { place, from: "علی".into(), text: format!("خط\n**{n}**"), ts_ms: n as u64, uid: n.is_multiple_of(2).then(|| "ab12".into()) }
    }

    #[test]
    fn older_lines_can_be_read() {
        let old = r#"{"place":{"Channel":5},"from":"علی","text":"خط\n**1**","ts_ms":1}"#;
        assert_eq!(serde_json::from_str::<Line>(old).unwrap(), line(Place::Channel(5), 1));
        assert_eq!(serde_json::to_string(&line(Place::Channel(5), 1)).unwrap(), old);
    }

    #[test]
    fn chats_are_there_again() {
        let path = std::env::temp_dir().join(format!("duskhope-archive-{}/chats/a.jsonl", std::process::id()));
        let (here, sara) = (Place::Channel(5), Place::Person("ab12".into()));
        let mut a = Archive::load(path.clone(), true);
        a.add(line(sara.clone(), 1));
        (2..=KEEP + 2).for_each(|n| a.add(line(here.clone(), n)));
        assert_eq!(a.of(&here).count(), KEEP);
        a.saving = false;
        a.add(line(here.clone(), 9999));
        drop(a);
        fs::OpenOptions::new().append(true).open(&path).unwrap().write_all(b"{\"place\":{\"Chan").unwrap();

        for _ in 0..2 {
            let a = Archive::load(path.clone(), false);
            assert_eq!(a.of(&sara).cloned().collect::<Vec<_>>(), [line(sara.clone(), 1)]);
            let got: Vec<u64> = a.of(&here).map(|l| l.ts_ms).collect();
            assert_eq!(got, (3..=KEEP as u64 + 2).collect::<Vec<_>>());
            assert_eq!(a.channels().map(|(id, l)| (id, l.len())).collect::<Vec<_>>(), [(5, KEEP)]);
        }
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.ends_with('\n') && text.lines().count() == KEEP + 1, "not tidied up");
        #[cfg(unix)]
        assert_eq!(std::os::unix::fs::PermissionsExt::mode(&fs::metadata(&path).unwrap().permissions()) & 0o777, 0o600);

        let mut a = Archive::load(path.clone(), true);
        a.add(line(here.clone(), 5000));
        a.forget();
        assert!(!path.exists() && a.of(&here).next().is_none());
        a.add(line(here.clone(), 1));
        drop(a);
        assert_eq!(Archive::load(path.clone(), true).of(&here).count(), 1);
        fs::remove_dir_all(path.ancestors().nth(2).unwrap()).unwrap();
    }
}
