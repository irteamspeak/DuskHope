//! The small pictures that DuskHope servers have of themselves, for the list of servers. A server gives its picture
//! only to those who are there, so it is kept for the next time, in a file named after what the server calls it.

use std::{cell::RefCell, collections::HashMap, fs, path::PathBuf};

use crossbeam_channel::Receiver;
use duskhope_client_core::{Client, Look, Transfer};
use eframe::egui::{self, emath::GuiRounding, Color32, CornerRadius, Rect, Ui};
use sha2::{Digest, Sha256};

use crate::{
    faces::{self, Picture},
    pictures, wake_app,
};

#[derive(Default)]
pub struct ServerFaces {
    /// By what the server calls it. `None`: it is not here, or no picture.
    here: RefCell<HashMap<String, Option<Picture>>>,
    loading: Option<(String, Receiver<Transfer>)>,
    /// Not again on this connection.
    failed: Option<String>,
}

fn folder() -> PathBuf {
    duskhope_client_core::config_dir().join("servers")
}

/// What a server says does not become the name of a file as it is.
fn file(name: &str) -> String {
    Sha256::digest(name)[..12].iter().map(|b| format!("{b:02x}")).collect()
}

impl ServerFaces {
    /// A connection begins.
    pub fn connected(&mut self) {
        (self.loading, self.failed) = (None, None);
    }

    /// Get the picture with this name from the server we are on. True once it is here.
    pub fn fetch(&mut self, ctx: &egui::Context, client: &Client, name: &str) -> bool {
        let path = folder().join(file(name));
        let new = path.with_extension("new");
        if let Some((what, rx)) = &self.loading {
            let Some(end) = rx.try_iter().find(|t| t.finished) else { return false };
            // It may have become another one meanwhile, and that one we are told of, too.
            let good = what == name && end.error.is_none() && fs::read(&new).is_ok_and(|bytes| pictures::name(&bytes) == name);
            self.loading = None;
            if good && fs::rename(&new, &path).is_ok() {
                self.here.borrow_mut().remove(name);
                return true;
            }
            let _ = fs::remove_file(&new);
            self.failed = Some(name.into());
            return false;
        }
        if path.exists() {
            return true;
        }
        if self.failed.as_deref() != Some(name) {
            let _ = fs::create_dir_all(folder());
            let ctx = ctx.clone();
            self.loading = Some((name.into(), client.download_look(&Look::Server, new, Look::Server.max_size(), move || wake_app(&ctx))));
        }
        false
    }

    /// Delete those that no server in the list has any more.
    pub fn keep<'a>(&self, names: impl Iterator<Item = &'a str>) {
        let kept: Vec<String> = names.map(file).collect();
        for f in fs::read_dir(folder()).into_iter().flatten().flatten() {
            if f.file_name().to_str().is_some_and(|n| !n.ends_with(".new") && !kept.iter().any(|k| k == n)) {
                let _ = fs::remove_file(f.path());
            }
        }
    }

    /// False if it is not here.
    pub fn paint(&self, ui: &Ui, rect: Rect, name: &str, tint: Color32) -> bool {
        let mut here = self.here.borrow_mut();
        let path = || folder().join(file(name));
        let read = || fs::read(path()).ok().and_then(|bytes| faces::prepare(&bytes, false).ok());
        let picture = here.entry(name.into()).or_insert_with(|| Some(Picture::new(read()?, path())));
        let Some(picture) = picture else { return false };
        let zoom = ui.ctx().pixels_per_point();
        let place = rect.round_to_pixels(zoom);
        let side = (place.width() * zoom).round().max(1.0) as u32;
        // Another size is seldom needed, so it is only in memory while one is made.
        if !picture.has(side) {
            if let Some(image) = read() {
                picture.give(image);
            }
        }
        egui::Image::new(picture.texture(ui.ctx(), side)).tint(tint).corner_radius(CornerRadius::same(255)).paint_at(ui, place);
        picture.rest();
        true
    }
}
