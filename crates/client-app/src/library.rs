//! The sounds published on voiceteam.ir/soundboard: their list, and a cache of the files on disk.
//! Everything here blocks, so call it from a thread.
//!
//! The server is not trusted with more than it has to be: file names are built from a checked id
//! and a fixed set of types, sizes are capped, and a download has to match its listed hash.

use std::{
    collections::HashSet,
    fs,
    path::PathBuf,
    sync::atomic::{AtomicU64, Ordering},
};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::site::{Error, Site};

/// The site takes uploads up to this size.
pub const MAX_SOUND_BYTES: u64 = 3 * 1024 * 1024;
/// Beyond this, the oldest downloads make room.
const MAX_CACHE_BYTES: u64 = 100 * 1024 * 1024;
const MAX_SOUNDS: usize = 2000;
const INDEX: &str = "index.json";

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Published {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub category: String,
    pub mime: String,
    pub size: u64,
    pub sha256: String,
}

impl Published {
    /// The name in the cache, or `None` for an entry we won't touch.
    fn file(&self) -> Option<String> {
        let hex = |s: &str, len: usize| s.len() == len && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
        let extension = match self.mime.as_str() {
            "audio/mpeg" => "mp3",
            "audio/ogg" => "ogg",
            "audio/wav" => "wav",
            _ => return None,
        };
        let fine = hex(&self.id, 24) && hex(&self.sha256, 64) && (1..=MAX_SOUND_BYTES).contains(&self.size);
        fine.then(|| format!("{}.{extension}", self.id))
    }

    fn matches(&self, data: &[u8]) -> bool {
        data.len() as u64 == self.size && Sha256::digest(data).iter().map(|b| format!("{b:02x}")).collect::<String>() == self.sha256
    }
}

/// Only entries we can use, with text fit to show.
fn checked(list: Vec<Published>) -> Vec<Published> {
    let clean = |s: &str| s.chars().filter(|c| !c.is_control()).take(80).collect::<String>().trim().to_string();
    let mut seen = HashSet::new();
    list.into_iter()
        .filter(|s| s.file().is_some() && seen.insert(s.id.clone()))
        .take(MAX_SOUNDS)
        .map(|s| Published { title: clean(&s.title), category: clean(&s.category), ..s })
        .collect()
}

#[derive(Clone)]
pub struct Library {
    site: Site,
    dir: PathBuf,
}

impl Library {
    pub fn new(site: Site, dir: PathBuf) -> Self {
        Self { site, dir }
    }

    /// The list as it was last seen, for showing at once and when offline.
    pub fn saved(&self) -> Vec<Published> {
        let read = fs::read_to_string(self.dir.join(INDEX)).ok().and_then(|t| serde_json::from_str(&t).ok());
        checked(read.unwrap_or_default())
    }

    /// Ask the site. Downloads of sounds that are no longer published are deleted.
    pub fn refresh(&self) -> Result<Vec<Published>, Error> {
        let list = checked(self.site.sounds()?);
        if let Err(e) = self.keep(&list) {
            tracing::warn!("sound cache: {e}");
        }
        Ok(list)
    }

    fn keep(&self, list: &[Published]) -> std::io::Result<()> {
        self.write(INDEX, &serde_json::to_vec(list)?)?;
        let wanted: HashSet<String> = list.iter().filter_map(Published::file).collect();
        for f in fs::read_dir(&self.dir)?.flatten() {
            let name = f.file_name().to_string_lossy().into_owned();
            if name != INDEX && !name.ends_with(".part") && !wanted.contains(&name) {
                let _ = fs::remove_file(f.path());
            }
        }
        Ok(())
    }

    /// Whether this one plays without the network. Cheap: the content is checked when it is used.
    pub fn has(&self, s: &Published) -> bool {
        s.file().is_some_and(|f| fs::metadata(self.dir.join(f)).is_ok_and(|m| m.len() == s.size))
    }

    /// The file on disk, downloading it first if needed.
    pub fn fetch(&self, s: &Published) -> Result<PathBuf, Error> {
        let name = s.file().ok_or_else(|| Error::Code("invalid".into()))?;
        let path = self.dir.join(&name);
        if fs::read(&path).is_ok_and(|d| s.matches(&d)) {
            return Ok(path);
        }
        let data = self.site.sound_audio(&s.id, &s.mime, MAX_SOUND_BYTES)?;
        if !s.matches(&data) {
            return Err(Error::Code("damaged".into()));
        }
        self.write(&name, &data).map_err(|e| {
            tracing::warn!("sound cache: {e}");
            Error::Code("disk".into())
        })?;
        self.trim(&name, MAX_CACHE_BYTES);
        Ok(path)
    }

    /// All at once, so a crash or a second window never leaves half a file under a real name.
    fn write(&self, name: &str, data: &[u8]) -> std::io::Result<()> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        fs::create_dir_all(&self.dir)?;
        let part = self.dir.join(format!("{}-{}.part", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
        let done = fs::write(&part, data).and_then(|()| fs::rename(&part, self.dir.join(name)));
        if done.is_err() {
            let _ = fs::remove_file(&part);
        }
        done
    }

    /// Delete the oldest downloads, but not `keep`, until the cache is at most `limit` bytes.
    fn trim(&self, keep: &str, limit: u64) {
        let Ok(entries) = fs::read_dir(&self.dir) else { return };
        let mut files: Vec<_> = entries
            .flatten()
            .filter_map(|f| {
                let m = f.metadata().ok()?;
                Some((m.modified().ok()?, m.len(), f.path(), f.file_name()))
            })
            .collect();
        files.sort_by_key(|f| f.0);
        let mut total: u64 = files.iter().map(|f| f.1).sum();
        for (_, len, path, name) in files {
            if total <= limit {
                break;
            }
            if name != keep && name != INDEX && fs::remove_file(path).is_ok() {
                total -= len;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{
        io::{Read, Write},
        net::TcpListener,
        thread,
    };

    use super::*;

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("duskhope-library-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    fn sound(data: &[u8]) -> Published {
        let sha256 = Sha256::digest(data).iter().map(|b| format!("{b:02x}")).collect();
        Published { id: "0123456789abcdef01234567".into(), title: "بوق".into(), category: String::new(), mime: "audio/wav".into(), size: data.len() as u64, sha256 }
    }

    /// A one-thread site answering each request with the next of `answers`: (status, type, body).
    fn site(answers: Vec<(u16, &'static str, Vec<u8>)>) -> Site {
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", server.local_addr().unwrap());
        thread::spawn(move || {
            for (status, mime, body) in answers {
                let (mut s, _) = server.accept().unwrap();
                let _ = s.read(&mut [0; 4096]);
                let head = format!("HTTP/1.1 {status} x\r\ncontent-type: {mime}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n", body.len());
                let _ = s.write_all(head.as_bytes()).and_then(|()| s.write_all(&body));
            }
        });
        Site::at(base)
    }

    #[test]
    fn refuses_entries_that_could_leave_the_cache() {
        let good = sound(b"abc");
        let bad = [
            Published { id: "../../../../etc/passwd00".into(), ..good.clone() },
            Published { id: "0123456789ABCDEF01234567".into(), ..good.clone() },
            Published { mime: "text/html".into(), ..good.clone() },
            Published { size: MAX_SOUND_BYTES + 1, ..good.clone() },
            Published { size: 0, ..good.clone() },
            Published { sha256: "x".into(), ..good.clone() },
        ];
        assert!(checked(bad.to_vec()).is_empty());
        assert_eq!(checked(vec![good.clone(), good.clone()]), std::slice::from_ref(&good));
        assert_eq!(good.file().unwrap(), "0123456789abcdef01234567.wav");
        let noisy = Published { title: format!(" a\n{} ", "b".repeat(200)), ..good };
        assert_eq!(checked(vec![noisy])[0].title.chars().count(), 79);
    }

    #[test]
    fn downloads_once_and_keeps_working_offline() {
        let s = sound(b"sound bytes");
        let dir = temp("cache");
        let list = serde_json::to_vec(&serde_json::json!({ "sounds": [s] })).unwrap();
        let library = Library::new(site(vec![(200, "application/json", list), (200, "audio/wav", b"sound bytes".to_vec())]), dir.clone());
        assert_eq!(library.refresh().unwrap(), std::slice::from_ref(&s));
        assert!(!library.has(&s));
        let path = library.fetch(&s).unwrap();
        // The fake site has nothing more to say: from here on we are offline.
        assert!(matches!(library.refresh(), Err(Error::Network)));
        assert_eq!(library.saved(), std::slice::from_ref(&s));
        assert!(library.has(&s));
        assert_eq!(library.fetch(&s).unwrap(), path);
        // A damaged copy is not played.
        fs::write(&path, b"sound bytez").unwrap();
        assert!(library.fetch(&s).is_err());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn rejects_bad_downloads() {
        let s = sound(b"sound bytes");
        let dir = temp("bad");
        let answers = vec![
            (200, "text/html", b"sound bytes".to_vec()),
            (200, "audio/wav", b"other bytes".to_vec()),
            (200, "audio/wav", vec![0; MAX_SOUND_BYTES as usize + 1]),
            (404, "audio/wav", Vec::new()),
            (302, "audio/wav", Vec::new()),
        ];
        let count = answers.len();
        let library = Library::new(site(answers), dir.clone());
        for _ in 0..count {
            assert!(library.fetch(&s).is_err());
        }
        assert!(!library.has(&s) && fs::read_dir(&dir).map_or(true, |mut d| d.next().is_none()));
    }

    #[test]
    fn drops_unpublished_downloads_and_the_oldest_when_full() {
        let dir = temp("trim");
        let library = Library::new(site(Vec::new()), dir.clone());
        library.write("old.wav", &[0; 10]).unwrap();
        thread::sleep(std::time::Duration::from_millis(20));
        library.write("new.wav", &[0; 10]).unwrap();
        library.trim("new.wav", 15);
        assert!(!dir.join("old.wav").exists() && dir.join("new.wav").exists());
        library.keep(&[]).unwrap();
        assert!(!dir.join("new.wav").exists() && dir.join(INDEX).exists());
        let _ = fs::remove_dir_all(dir);
    }

    /// Against a running site with at least one published sound:
    /// `DUSKHOPE_SITE=http://127.0.0.1:3000 cargo test -p duskhope-client-app -- --ignored`
    #[test]
    #[ignore = "needs a running site"]
    fn fetches_every_sound_of_a_real_site() {
        let dir = temp("site");
        let library = Library::new(Site::new(), dir.clone());
        let list = library.refresh().expect("the list");
        assert!(!list.is_empty(), "no published sounds");
        for s in &list {
            let path = library.fetch(s).unwrap_or_else(|e| panic!("{}: {e:?}", s.id));
            let clip = duskhope_client_core::Clip::load(&path).unwrap_or_else(|e| panic!("{}: {e:#}", s.id));
            println!("{} | {} | {} | {} bytes | {:.2} s", s.id, s.title, s.mime, s.size, clip.seconds());
        }
        let _ = fs::remove_dir_all(dir);
    }
}
