//! Asking the user for files. On Android the answer comes later, while other things go on, so everywhere
//! it is picked up with [`take`].

use std::{path::PathBuf, sync::Mutex};

use duskhope_client_core::{clean_name, FileInfo, Look};
use eframe::egui;

/// What the user chose.
pub enum Chosen {
    Upload(PathBuf),
    /// Download it to there. [`Place::done`] has to follow.
    Save(FileInfo, Place),
    Sounds(Vec<PathBuf>),
    /// To be the one of somebody or something on this server.
    Picture(Look, PathBuf),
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
    use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

    /// Changes with every connection: what is chosen for one is not for the next.
    static CONNECTION: AtomicU32 = AtomicU32::new(0);
    static OPEN: AtomicBool = AtomicBool::new(false);

    /// The dialog stays open for as long as the user likes, and everything has to go on meanwhile.
    fn ask(ctx: &egui::Context, dialog: impl FnOnce() -> Vec<Chosen> + Send + 'static) {
        if OPEN.swap(true, Ordering::Relaxed) {
            return;
        }
        let (ctx, connection) = (ctx.clone(), CONNECTION.load(Ordering::Relaxed));
        let answer = move || {
            let mut chosen = dialog();
            OPEN.store(false, Ordering::Relaxed);
            if connection != CONNECTION.load(Ordering::Relaxed) {
                chosen.retain(|c| matches!(c, Chosen::Sounds(_)));
            }
            CHOSEN.lock().unwrap().extend(chosen);
            crate::wake_app(&ctx);
        };
        // macOS has dialogs on the main thread only, and keeps the window going itself.
        if cfg!(target_os = "macos") {
            answer();
        } else {
            std::thread::spawn(answer);
        }
    }
    pub fn upload(ctx: &egui::Context) {
        ask(ctx, || rfd::FileDialog::new().pick_files().into_iter().flatten().map(Chosen::Upload).collect());
    }
    pub fn save(ctx: &egui::Context, file: FileInfo) {
        ask(ctx, move || {
            let path = rfd::FileDialog::new().set_file_name(clean_name(&file.name)).save_file();
            path.map(|path| Chosen::Save(file, Place { path })).into_iter().collect()
        });
    }
    pub fn sounds(ctx: &egui::Context) {
        ask(ctx, || {
            let dialog = rfd::FileDialog::new().add_filter("Audio", &duskhope_client_core::SOUND_EXTENSIONS);
            dialog.pick_files().map(Chosen::Sounds).into_iter().collect()
        });
    }
    pub fn picture(ctx: &egui::Context, what: Look) {
        ask(ctx, move || {
            let dialog = rfd::FileDialog::new().add_filter("PNG, JPEG, WebP, GIF", &["png", "jpg", "jpeg", "webp", "gif"]);
            dialog.pick_file().map(|path| Chosen::Picture(what, path)).into_iter().collect()
        });
    }
    /// The copy the picker made is no longer needed.
    pub fn sent(_: PathBuf) {}
    /// The connection the files were for is gone.
    pub fn forget() {
        CONNECTION.fetch_add(1, Ordering::Relaxed);
        CHOSEN.lock().unwrap().retain(|c| matches!(c, Chosen::Sounds(_)));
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
        Picture(Look),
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
    pub fn upload(_: &egui::Context) {
        if ask(Asked::Upload) {
            android::open_files(false);
        }
    }
    pub fn save(_: &egui::Context, file: FileInfo) {
        let name = clean_name(&file.name);
        if ask(Asked::Save(file)) {
            android::create_file(name);
        }
    }
    pub fn sounds(_: &egui::Context) {
        if ask(Asked::Sounds) {
            android::open_files(true);
        }
    }
    pub fn picture(_: &egui::Context, what: Look) {
        if ask(Asked::Picture(what)) {
            android::open_files(false);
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
            (Some(Asked::Picture(look)), Some(path)) => {
                what.for_each(|more| sent(more.into()));
                Chosen::Picture(look, path.into())
            }
            _ => return,
        };
        CHOSEN.lock().unwrap().push(chosen);
    }
}

pub use ask::*;
