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
/// So many pixels of pictures that are not on screen stay in memory, at 4 bytes each: about a dozen photos. The others
/// are loaded again when they come back into view.
const MAX_HIDDEN: usize = 12 << 20;
/// Whatever was on screen before that is not there any more.
const HIDDEN: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Source {
    File(FileId),
    Link(String),
    /// Somebody's own, which is on this device.
    Kept(PathBuf),
    /// That of the DuskHope server, which changes with this.
    Banner(String),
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
        self.forget_some(HIDDEN);
    }

    /// The ones not seen for the longest time go first.
    fn forget_some(&mut self, after: Duration) {
        let hidden = self.all.iter().filter_map(|(source, (state, seen))| match state {
            State::Ready(t) if seen.elapsed() > after => Some((*seen, t.resolution().iter().product(), source)),
            _ => None,
        });
        let mut hidden: Vec<_> = hidden.collect();
        let mut pixels: usize = hidden.iter().map(|(_, size, _)| *size).sum();
        if pixels <= MAX_HIDDEN {
            return;
        }
        hidden.sort_by_key(|(seen, ..)| *seen);
        let go = hidden.into_iter().take_while(|(_, size, _)| {
            let more = pixels > MAX_HIDDEN;
            pixels -= size;
            more
        });
        let go: Vec<Source> = go.map(|(.., source)| source.clone()).collect();
        go.iter().for_each(|source| drop(self.all.remove(source)));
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
            (Source::Banner(_), _) => {
                let path = folder().join(format!("{}-banner", std::process::id()));
                let _ = std::fs::create_dir_all(folder());
                let what = duskhope_client_core::Look::Banner;
                let progress = client.download_look(&what, path.clone(), what.max_size(), || {});
                Box::new(move || {
                    let end = progress.iter().find(|t| t.finished);
                    let bytes = std::fs::read(&path);
                    let _ = std::fs::remove_file(&path);
                    anyhow::ensure!(end.is_some_and(|t| t.error.is_none()), "download failed");
                    Ok(bytes?)
                })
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

/// What a DuskHope server calls it.
pub fn name(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(bytes)[..12].iter().map(|b| format!("{b:02x}")).collect()
}

/// What a server gets of a picture that the user chose: a square of a person or itself, or a banner three times as wide as it is
/// high. Without anything else that was in the file, like the place where it was taken.
pub fn for_server(path: &std::path::Path, banner: bool, limit: u64) -> Result<Vec<u8>, String> {
    const TOO_LARGE: &str = "the picture is too large";
    let unread = |_| "the picture could not be read".to_string();
    if std::fs::metadata(path).map_err(unread)?.len() > MAX_BYTES {
        return Err(TOO_LARGE.into());
    }
    let picture = decode(&std::fs::read(path).map_err(unread)?).map_err(|_| "this is not a picture")?;
    let [w, h] = picture.resolution().map(|s| s as u32);
    // What can be seen through is on the dark of the app.
    let raw = picture.pixels().iter().flat_map(|c| [c.r(), c.g(), c.b()].map(|v| v.saturating_add((255 - c.a()) / 8))).collect();
    let whole = image::RgbImage::from_raw(w, h, raw).filter(|_| w > 0 && h > 0).ok_or("this is not a picture")?;
    let (most, times) = if banner { (960, 3) } else { (256, 1) };
    let high = h.min(w / times).max(1);
    let wide = w.min(high * times);
    let mut cut = image::imageops::crop_imm(&whole, (w - wide) / 2, (h - high) / 2, wide, high).to_image();
    if wide > most {
        cut = image::imageops::resize(&cut, most, most / times, image::imageops::FilterType::Lanczos3);
    }
    for quality in [88, 75, 60, 40] {
        let mut out = Vec::new();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, quality).encode_image(&cut).map_err(|_| TOO_LARGE)?;
        if out.len() as u64 <= limit {
            return Ok(out);
        }
    }
    Err(TOO_LARGE.into())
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
    fn large_pictures_make_room_for_each_other() {
        let ctx = egui::Context::default();
        let mut p = Pictures::default();
        let start = Instant::now();
        let add = |p: &mut Pictures, n: usize, side: usize| {
            let picture = ctx.load_texture("picture", ColorImage::filled([side; 2], egui::Color32::RED), egui::TextureOptions::LINEAR);
            p.all.insert(Source::Link(n.to_string()), (State::Ready(picture), start + Duration::from_micros(n as u64)));
        };
        let there = |p: &Pictures, n: usize| p.all.contains_key(&Source::Link(n.to_string()));
        (0..30).for_each(|n| add(&mut p, n, 1024));
        p.forget_some(Duration::from_secs(60));
        assert_eq!(p.all.len(), 30, "they are on screen");
        std::thread::sleep(Duration::from_millis(1));
        p.forget_some(Duration::ZERO);
        assert!(p.all.len() == 12 && !there(&p, 17) && there(&p, 18), "the newest 12 stay");
        // Small ones take no room worth speaking of.
        let mut p = Pictures::default();
        (0..100).for_each(|n| add(&mut p, n, 200));
        std::thread::sleep(Duration::from_millis(1));
        p.forget_some(Duration::ZERO);
        assert_eq!(p.all.len(), 100);
    }

    #[test]
    fn a_server_gets_a_small_part() {
        let dir = std::env::temp_dir().join(format!("duskhope-for-server-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("a.png");
        let made = |w, h, banner, limit| {
            // Noise, which takes the most room.
            image::RgbImage::from_fn(w, h, |x, y| image::Rgb([((x * 7919) ^ (y * 104_729)) as u8, (x * y) as u8, (x ^ y) as u8])).save(&path).unwrap();
            for_server(&path, banner, limit).map(|jpeg| {
                assert!(jpeg.starts_with(b"\xFF\xD8\xFF") && jpeg.len() as u64 <= limit);
                decode(&jpeg).unwrap().resolution()
            })
        };
        assert_eq!(made(800, 500, false, 100 << 10), Ok([256, 256]));
        assert_eq!(made(90, 120, false, 100 << 10), Ok([90, 90]));
        assert_eq!(made(1200, 900, true, 400 << 10), Ok([960, 320]));
        assert_eq!(made(300, 20, true, 400 << 10), Ok([60, 20]));
        assert_eq!(made(1, 1, true, 400 << 10), Ok([1, 1]));
        assert!(made(800, 800, false, 100).unwrap_err().contains("too large"));
        std::fs::write(&path, "no picture").unwrap();
        assert!(for_server(&path, false, 1 << 20).unwrap_err().contains("not a picture"));
        assert!(for_server(&dir.join("none"), false, 1 << 20).unwrap_err().contains("could not be read"));
        std::fs::remove_dir_all(dir).unwrap();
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
