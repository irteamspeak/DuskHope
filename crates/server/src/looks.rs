//! The pictures of accounts and of the server, in a folder beside the accounts. They are named after what is in
//! them; which one belongs to whom is in the [`crate::roster`].

use std::path::PathBuf;

use duskhope_protocol::Look;
use parking_lot::Mutex;
use sha2::{Digest, Sha256};

use crate::tls::write_private;

/// Of all accounts together, in bytes. Anybody can make one, so there has to be an end to it.
const MAX_ALL: u64 = 64 << 20;

pub struct Album {
    /// Empty for tests that need none.
    dir: PathBuf,
    /// Held while something is changed.
    pub change: Mutex<()>,
}

/// Apps look at it with care themselves. This only keeps out what is no picture at all.
fn is_picture(bytes: &[u8]) -> bool {
    bytes.starts_with(b"\x89PNG\r\n\x1a\n") || bytes.starts_with(&[0xFF, 0xD8, 0xFF]) || (bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP"))
}

impl Album {
    pub fn new(dir: PathBuf) -> Self {
        Self { dir, change: Mutex::default() }
    }

    fn used(&self) -> u64 {
        std::fs::read_dir(&self.dir).into_iter().flatten().flatten().filter_map(|f| f.metadata().ok()).map(|m| m.len()).sum()
    }

    /// Keep a picture. Returns its name.
    pub fn add(&self, what: &Look, bytes: &[u8]) -> Result<String, &'static str> {
        if !is_picture(bytes) {
            return Err("this is not a picture");
        }
        // There are only two of the server, so they always have room.
        if matches!(what, Look::Person(_)) && self.used() + bytes.len() as u64 > MAX_ALL {
            return Err("this server has no room for more pictures");
        }
        let name: String = Sha256::digest(bytes)[..12].iter().map(|b| format!("{b:02x}")).collect();
        let path = self.dir.join(&name);
        let new = self.dir.join("new");
        let kept = std::fs::create_dir_all(&self.dir).and_then(|()| write_private(&new, bytes)).and_then(|()| std::fs::rename(&new, &path));
        if let Err(e) = kept {
            tracing::error!("cannot save {}: {e}", path.display());
            return Err("the picture could not be saved");
        }
        Ok(name)
    }

    pub fn get(&self, name: &str) -> Option<Vec<u8>> {
        std::fs::read(self.dir.join(name)).ok()
    }

    pub fn remove(&self, name: &str) {
        let path = self.dir.join(name);
        if let Err(e) = std::fs::remove_file(&path) {
            tracing::warn!("cannot delete {}: {e}", path.display());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn takes_nothing_but_pictures() {
        assert!(is_picture(b"\x89PNG\r\n\x1a\n...") && is_picture(&[0xFF, 0xD8, 0xFF, 0xE0]) && is_picture(b"RIFF\0\0\0\0WEBPVP8 "));
        assert!(!is_picture(b"") && !is_picture(b"<svg/>") && !is_picture(b"RIFF\0\0\0\0WAVEfmt ") && !is_picture(b"RIFF"));
    }
}
