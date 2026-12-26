//! Pictures in the chat. They are loaded once they are on screen, decoded on their own thread and made
//! small enough for it. Those from the internet are only loaded when the user asks for them: whoever
//! runs the site gets to know their address.

use std::{
    collections::{HashMap, HashSet},
    io::Cursor,
    path::PathBuf,
    sync::mpsc::{channel, Receiver, Sender},
    time::{Duration, Instant},
};

use duskhope_client_core::{Client, FileId, FileInfo};
use eframe::egui::{self, ColorImage, TextureHandle};

use crate::wake_app;

/// Shared pictures up to this size are shown without asking.
const MAX_AUTO: u64 = 5 << 20;
const MAX_BYTES: u64 = 25 << 20;
/// The longer side, in pixels.
const MAX_SIDE: u32 = 1280;
/// Kept in memory. The others are loaded again when they come back into view.
const MAX_KEPT: usize = 20;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Source {
    File(FileId),
    Link(String),
    /// Somebody's own, which is on this device.
    Kept(PathBuf),
}

enum State {
    Loading,
    Ready(TextureHandle),
    Failed,
}

pub enum Look<'a> {
    /// The user has to ask for it.
    Offer,
    Loading,
    Ready(&'a TextureHandle),
    Failed,
}

pub struct Pictures {
    all: HashMap<Source, (State, Instant)>,
    asked: HashSet<Source>,
    done: (Sender<Loaded>, Receiver<Loaded>),
}

type Loaded = (Source, Option<ColorImage>);

impl Default for Pictures {
    fn default() -> Self {
        Self { all: HashMap::new(), asked: HashSet::new(), done: channel() }
    }
}

/// Whether a shared file can be shown.
pub fn shown(file: &FileInfo) -> bool {
    is_picture(&file.name) && file.size <= MAX_BYTES
}

/// Whether we can show a file or link, by its ending.
pub fn is_picture(name: &str) -> bool {
    let name = name.split(['?', '#']).next().unwrap_or_default();
    let ending = name.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase());
    matches!(ending.as_deref(), Some("png" | "jpg" | "jpeg" | "webp" | "gif"))
}

fn folder() -> PathBuf {
    duskhope_client_core::config_dir().join("pictures")
}

/// What was being downloaded when the app was last closed.
pub fn clean() {
    let _ = std::fs::remove_dir_all(folder());
}

impl Pictures {
    /// Take in the ones that are ready.
    pub fn poll(&mut self, ctx: &egui::Context) {
        for (source, image) in self.done.1.try_iter() {
            let state = match image {
                Some(image) => State::Ready(ctx.load_texture("picture", image, egui::TextureOptions::LINEAR)),
                None => State::Failed,
            };
            self.all.insert(source, (state, Instant::now()));
        }
        let ready = self.all.iter().filter(|(_, (s, _))| matches!(s, State::Ready(_))).count();
        if ready > MAX_KEPT {
            let old = self.all.iter().filter(|(_, (s, seen))| matches!(s, State::Ready(_)) && seen.elapsed() > Duration::from_secs(5));
            if let Some(oldest) = old.min_by_key(|(_, (_, seen))| *seen).map(|(k, _)| k.clone()) {
                self.all.remove(&oldest);
            }
        }
    }

    pub fn ask(&mut self, source: Source) {
        if matches!(self.all.get(&source), Some((State::Failed, _))) {
            self.all.remove(&source);
        }
        self.asked.insert(source);
    }

    /// A picture that is on screen now. `file` has to be the one of a [`Source::File`].
    pub fn look(&mut self, ctx: &egui::Context, client: &Client, source: &Source, file: Option<&FileInfo>) -> Look<'_> {
        if !self.all.contains_key(source) {
            let size = file.map_or(0, |f| f.size);
            if !self.asked.contains(source) && (file.is_none() || size > MAX_AUTO) {
                return Look::Offer;
            }
            self.load(ctx, client, source, file);
        }
        let (state, seen) = self.all.entry(source.clone()).or_insert((State::Loading, Instant::now()));
        *seen = Instant::now();
        match state {
            State::Loading => Look::Loading,
            State::Ready(t) => Look::Ready(t),
            State::Failed => Look::Failed,
        }
    }

    fn load(&self, ctx: &egui::Context, client: &Client, source: &Source, file: Option<&FileInfo>) {
        let (tx, ctx, source) = (self.done.0.clone(), ctx.clone(), source.clone());
        let get: Box<dyn FnOnce() -> anyhow::Result<Vec<u8>> + Send> = match (&source, file) {
            (Source::Link(link), _) => {
                let link = link.clone();
                Box::new(move || fetch(&link))
            }
            (Source::File(id), Some(file)) => {
                let path = folder().join(format!("{}-{id}", std::process::id()));
                let _ = std::fs::create_dir_all(folder());
                // What a message says about the size may be wrong.
                let limit = if self.asked.contains(&source) { MAX_BYTES } else { MAX_AUTO };
                let progress = client.download_file(file.clone(), path.clone(), limit, || {});
                Box::new(move || {
                    let end = progress.iter().find(|t| t.finished);
                    let bytes = std::fs::read(&path);
                    let _ = std::fs::remove_file(&path);
                    anyhow::ensure!(end.is_some_and(|t| t.error.is_none()), "download failed");
                    Ok(bytes?)
                })
            }
            (Source::Kept(path), _) => {
                let path = path.clone();
                Box::new(move || Ok(std::fs::read(&path)?))
            }
            (Source::File(_), None) => return,
        };
        std::thread::spawn(move || {
            let image = get().and_then(|bytes| decode(&bytes));
            if let Err(e) = &image {
                tracing::info!("picture not shown: {e:#}");
            }
            let _ = tx.send((source, image.ok()));
            wake_app(&ctx);
        });
    }
}

fn fetch(link: &str) -> anyhow::Result<Vec<u8>> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(30)))
        .https_only(true)
        .user_agent("DuskHope")
        .build()
        .into();
    Ok(agent.get(link).call()?.body_mut().with_config().limit(MAX_BYTES).read_to_vec()?)
}

fn decode(bytes: &[u8]) -> anyhow::Result<ColorImage> {
    decode_within(bytes, 12_000)
}

/// Nothing with a longer side than that.
pub fn decode_within(bytes: &[u8], side: u32) -> anyhow::Result<ColorImage> {
    use image::ImageDecoder;
    let mut reader = image::ImageReader::new(Cursor::new(bytes)).with_guessed_format()?;
    // A small file can claim to be a huge picture.
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(side);
    limits.max_image_height = Some(side);
    limits.max_alloc = Some(400 << 20);
    reader.limits(limits);
    let mut decoder = reader.into_decoder()?;
    let turned = decoder.orientation()?;
    let mut picture = image::DynamicImage::from_decoder(decoder)?;
    if picture.width().max(picture.height()) > MAX_SIDE {
        picture = picture.thumbnail(MAX_SIDE, MAX_SIDE);
    }
    picture.apply_orientation(turned);
    let picture = picture.into_rgba8();
    Ok(ColorImage::from_rgba_unmultiplied([picture.width() as usize, picture.height() as usize], picture.as_raw()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn knows_pictures_by_their_name() {
        assert!(["a.png", "عکس.JPG", "https://x.com/a.webp?w=1#b"].into_iter().all(is_picture));
        assert!(!["png", "a.svg", "a.png.exe", "https://x.com/?a.png", ""].into_iter().any(is_picture));
    }

    #[test]
    fn decodes_and_makes_smaller() {
        let mut png = Vec::new();
        image::RgbImage::new(3000, 1000).write_to(&mut Cursor::new(&mut png), image::ImageFormat::Png).unwrap();
        let size = decode(&png).unwrap().resolution();
        assert_eq!(size[0], MAX_SIDE as usize);
        assert!((426..=427).contains(&size[1]), "{size:?}");
        assert!(decode(&png[..png.len() / 2]).is_err() && decode(b"no picture").is_err() && decode(b"").is_err());

        // It says 60000 x 60000, in a few bytes.
        let mut bomb = png[..33].to_vec();
        bomb[16..24].copy_from_slice(&[0, 0, 0xEA, 0x60, 0, 0, 0xEA, 0x60]);
        assert!(decode(&bomb).is_err());
    }
}
