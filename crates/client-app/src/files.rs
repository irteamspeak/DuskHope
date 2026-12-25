//! Asking the user for files. On Android the answer comes later, while other things go on, so everywhere
//! it is picked up with [`take`].

use std::{path::PathBuf, sync::Mutex};

use duskhope_client_core::FileInfo;

/// What the user chose.
pub enum Chosen {
    Upload(PathBuf),
    /// Download it to there. [`Place::done`] has to follow.
    Save(FileInfo, Place),
    Sounds(Vec<PathBuf>),
}

pub struct Place {
    pub path: PathBuf,
    /// Android: the address the user chose, which only Java can write to.
    #[cfg(target_os = "android")]
    address: String,
}

impl Place {
    /// The download has ended. Takes a while on Android.
    pub fn done(self, complete: bool) {
        #[cfg(target_os = "android")]
        if complete {
            crate::android::export_file(self.path, self.address);
        }
        #[cfg(not(target_os = "android"))]
        let _ = complete;
    }
}

static CHOSEN: Mutex<Vec<Chosen>> = Mutex::new(Vec::new());

pub fn take() -> Vec<Chosen> {
    std::mem::take(&mut CHOSEN.lock().unwrap())
}

#[cfg(not(target_os = "android"))]
mod ask {
    use super::*;

    fn chose(what: Option<Chosen>) {
        CHOSEN.lock().unwrap().extend(what);
    }
    pub fn upload() {
        chose(rfd::FileDialog::new().pick_file().map(Chosen::Upload));
    }
    pub fn save(file: FileInfo) {
        chose(rfd::FileDialog::new().set_file_name(&file.name).save_file().map(|path| Chosen::Save(file, Place { path })));
    }
    pub fn sounds() {
        let dialog = rfd::FileDialog::new().add_filter("Audio", &duskhope_client_core::SOUND_EXTENSIONS);
        chose(dialog.pick_files().map(Chosen::Sounds));
    }
    /// The copy the picker made is no longer needed.
    pub fn sent(_: PathBuf) {}
    /// The connection the files were for is gone.
    pub fn forget() {
        take();
    }
}

#[cfg(target_os = "android")]
mod ask {
    use super::*;
    use crate::android;

    enum Asked {
        Upload,
        Save(FileInfo),
        Sounds,
    }

    static ASKED: Mutex<Option<Asked>> = Mutex::new(None);

    fn ask(what: Asked) -> bool {
        // The picker takes a moment to open: only one, however often the button was tapped.
        let mut asked = ASKED.lock().unwrap();
        let free = asked.is_none();
        if free {
            *asked = Some(what);
        }
        free
    }
    pub fn upload() {
        if ask(Asked::Upload) {
            android::open_files(false);
        }
    }
    pub fn save(file: FileInfo) {
        let name = file.name.clone();
        if ask(Asked::Save(file)) {
            android::create_file(name);
        }
    }
    pub fn sounds() {
        if ask(Asked::Sounds) {
            android::open_files(true);
        }
    }
    pub fn sent(copy: PathBuf) {
        let _ = std::fs::remove_file(copy);
    }
    pub fn forget() {
        // Sounds are for any connection. Without the question, an answer that still comes is ignored.
        ASKED.lock().unwrap().take_if(|a| !matches!(a, Asked::Sounds));
        CHOSEN.lock().unwrap().retain(|c| matches!(c, Chosen::Sounds(_)));
    }

    /// The user's answer; empty when they changed their mind.
    pub fn answered(what: Vec<String>) {
        let asked = ASKED.lock().unwrap().take();
        let mut what = what.into_iter();
        let chosen = match (asked, what.next()) {
            (Some(Asked::Upload), Some(path)) => Chosen::Upload(path.into()),
            (Some(Asked::Save(file)), Some(address)) => Chosen::Save(file, Place { path: what.next().unwrap_or_default().into(), address }),
            (Some(Asked::Sounds), Some(path)) => Chosen::Sounds([path].into_iter().chain(what).map(Into::into).collect()),
            _ => return,
        };
        CHOSEN.lock().unwrap().push(chosen);
    }
}

pub use ask::*;
