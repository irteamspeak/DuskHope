//! Pictures of people, and on TeamSpeak servers icons of groups. Only what is on screen is loaded, one after
//! the other, and kept on disk. What can't be had is just not there: everybody still has their bars.
//!
//! They are files that strangers chose: they are decoded within limits, and somebody's picture is only shown
//! for their identity, never for their name, which anybody can take. On DuskHope that is the name of an account.

use std::{
    cell::RefCell,
    collections::HashMap,
    fs, io,
    path::{Path, PathBuf},
    sync::{
        mpsc::{channel, Receiver, Sender},
        Arc,
    },
    time::{Duration, Instant, SystemTime},
};

use duskhope_client_core::{text, Client, Look, Looks, Miss, Transfer, UserId, UserInfo, FIRST_ICON};
use eframe::egui::{self, emath::GuiRounding, Align2, Color32, ColorImage, CornerRadius, Pos2, Rect, Sense, Stroke, TextureHandle, Ui, Vec2};
use egui_phosphor::regular as icon;
use image::{imageops, RgbaImage};
use sha2::{Digest, Sha256};

use crate::{
    avatar::{self, Avatar, Mood, Part},
    i18n::tr,
    pictures::{self, Source},
    theme::{self, base, Voice},
    wake_app,
};

/// What servers allow is 200 KB unless they are set up differently.
const MAX_PICTURE: u64 = 1 << 20;
const MAX_ICON: u64 = 256 << 10;
/// The longer side they may have, in pixels.
const MAX_SIDE: u32 = 4096;
/// On disk, of all servers. The ones not used for the longest time go first.
const MAX_CACHE: u64 = 50 << 20;
/// Look at that again after so many bytes.
const TIDY_AFTER: u64 = 2 << 20;
/// In memory, and the sides they have there. Everything on screen is made from that.
const MAX_KEPT: usize = 200;
const PICTURE_SIDE: u32 = 192;
const ICON_SIDE: u32 = 64;
/// How long a picture stays in memory besides what was made from it for the screen. After that it is only on disk.
const RESTS: Duration = Duration::from_secs(5);
/// How often a picture is tried when the connection breaks meanwhile.
const TRIES: u8 = 3;

/// Icons next to a name.
const MAX_BADGES: usize = 3;
const BADGE: f32 = 16.0;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum Key {
    Person { uid: String, hash: String },
    /// Somebody who is not here: whatever picture we got of them last.
    Last(String),
    Icon(u32),
}

pub struct Picture {
    /// Its colors are multiplied with how opaque they are. Only here while sizes are made from it.
    image: Option<RgbaImage>,
    path: PathBuf,
    /// By width in pixels: made for the screen they look better than what it does itself.
    sizes: Vec<(u32, TextureHandle)>,
    /// When the last one was made.
    made: Instant,
    again: Again,
}

/// Whether the picture is needed from the disk once more, for another size.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Again {
    No,
    Wanted,
    Asked,
}

enum State {
    /// The reader looks for it.
    Reading,
    /// It has to be downloaded, after so many tries.
    Wanted(u8),
    Ready(Picture),
    None,
}

enum Found {
    Picture(RgbaImage, PathBuf),
    Nothing,
    Broken,
}

struct Reader {
    jobs: Sender<(Key, bool)>,
    found: Receiver<(Key, Found)>,
}

#[derive(Default)]
struct Inner {
    /// The server's identity. A DuskHope server gets one once it says which pictures it has.
    server: Option<String>,
    /// `known` is all there is.
    complete: bool,
    looks: Arc<Looks>,
    /// Who has which picture, also of those who left.
    known: HashMap<String, String>,
    all: HashMap<Key, (State, Instant)>,
    loading: Option<(Key, u8, crossbeam_channel::Receiver<Transfer>)>,
    reader: Option<Reader>,
    /// The groups we were in when the server did not let us have pictures.
    barred: Option<Vec<u64>>,
    /// The server's files can't be reached.
    unreachable: bool,
    /// The faces that people here drew, which are live: by identity, or on DuskHope by name as accounts have it. A name
    /// says no more about a guest than their face does.
    drawn: HashMap<String, Avatar>,
    /// When the last frame began.
    frame: Option<Instant>,
}

#[derive(Default)]
pub struct Faces(RefCell<Inner>);

fn folder() -> PathBuf {
    duskhope_client_core::cache_dir().join("faces")
}

/// Names of files say nothing about who it is, and nothing that a server says gets into them as it is.
fn short(parts: &[&str]) -> String {
    Sha256::digest(parts.join("\n"))[..12].iter().map(|b| format!("{b:02x}")).collect()
}

impl Key {
    fn is_icon(&self) -> bool {
        matches!(self, Self::Icon(_))
    }

    fn limit(&self) -> u64 {
        if self.is_icon() { MAX_ICON } else { MAX_PICTURE }
    }

    /// The file it is in, or with [`Key::Last`] how its name starts.
    fn file(&self, server: &str) -> String {
        match self {
            Self::Person { uid, hash } => format!("p{}-{}", short(&[server, uid]), short(&[hash])),
            Self::Last(uid) => format!("p{}-", short(&[server, uid])),
            Self::Icon(id) => format!("i{}", short(&[server, &id.to_string()])),
        }
    }

    fn look(&self) -> Option<Look> {
        match self {
            Self::Person { uid, .. } => Some(Look::Person(uid.clone())),
            Self::Icon(id) => Some(Look::Icon(*id)),
            Self::Last(_) => None,
        }
    }
}

// ───────────────────────── on disk ─────────────────────────

fn files(folder: &Path) -> Vec<(PathBuf, u64, SystemTime)> {
    let about = |f: io::Result<fs::DirEntry>| f.ok().and_then(|f| f.metadata().ok().filter(fs::Metadata::is_file).map(|m| (f.path(), m.len(), m.modified().unwrap_or(SystemTime::UNIX_EPOCH))));
    fs::read_dir(folder).into_iter().flatten().filter_map(about).collect()
}

fn tidy(folder: &Path, most: u64) {
    let mut files = files(folder);
    files.sort_by_key(|f| f.2);
    let mut size: u64 = files.iter().map(|f| f.1).sum();
    // Some more than needed, or it would be the same again with the next one.
    let enough = if size > most { most / 10 * 9 } else { most };
    for (path, len, _) in files {
        if size <= enough {
            return;
        }
        if fs::remove_file(path).is_ok() {
            size -= len;
        }
    }
}

fn read(folder: &Path, server: &str, key: &Key) -> Found {
    let name = key.file(server);
    let path = if let Key::Last(_) = key {
        let of_them = files(folder).into_iter().filter(|f| f.0.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with(&name)));
        of_them.max_by_key(|f| f.2).map(|f| f.0)
    } else {
        Some(folder.join(name))
    };
    let Some(path) = path else { return Found::Nothing };
    match fs::metadata(&path) {
        Ok(m) if (1..=key.limit()).contains(&m.len()) => {}
        _ => return Found::Nothing,
    }
    let Ok(bytes) = fs::read(&path) else { return Found::Nothing };
    match prepare(&bytes, key.is_icon()) {
        Ok(image) => {
            // It is in use. An older picture must not become somebody's last one by that.
            if !matches!(key, Key::Last(_)) {
                let _ = fs::File::options().append(true).open(&path).and_then(|f| f.set_modified(SystemTime::now()));
            }
            Found::Picture(image, path)
        }
        Err(e) => {
            tracing::info!("no picture: {e:#}");
            Found::Broken
        }
    }
}

/// Decode it, and make it as small as we need it: people are round, icons stay as they are.
pub fn prepare(bytes: &[u8], icon: bool) -> anyhow::Result<RgbaImage> {
    let image = pictures::decode_within(bytes, MAX_SIDE)?;
    let [w, h] = image.resolution().map(|s| s as u32);
    let raw: Vec<u8> = image.pixels().iter().flat_map(|c| c.to_array()).collect();
    let mut image = RgbaImage::from_raw(w, h, raw).ok_or_else(|| anyhow::anyhow!("no pixels"))?;
    anyhow::ensure!(w > 0 && h > 0, "empty");
    let most = if icon {
        ICON_SIDE
    } else {
        let side = w.min(h);
        image = imageops::crop_imm(&image, (w - side) / 2, (h - side) / 2, side, side).to_image();
        PICTURE_SIDE
    };
    let (w, h) = image.dimensions();
    if w.max(h) > most {
        let (w, h) = fit(w, h, most);
        image = resize(&image, w, h);
    }
    Ok(image)
}

fn fit(w: u32, h: u32, side: u32) -> (u32, u32) {
    let by = f64::from(side) / f64::from(w.max(h));
    let to = |v: u32| ((f64::from(v) * by).round() as u32).max(1);
    (to(w), to(h))
}

fn resize(image: &RgbaImage, w: u32, h: u32) -> RgbaImage {
    // Twice as large, small icons are sharpest with every pixel doubled.
    let whole = w >= image.width() && w.is_multiple_of(image.width()) && h.is_multiple_of(image.height());
    let mut out = imageops::resize(image, w, h, if whole { imageops::FilterType::Nearest } else { imageops::FilterType::CatmullRom });
    // It overshoots at edges.
    out.pixels_mut().for_each(|p| (0..3).for_each(|i| p.0[i] = p.0[i].min(p.0[3])));
    out
}

impl Reader {
    fn start(ctx: &egui::Context, server: String) -> Self {
        let (jobs, asked) = channel::<(Key, bool)>();
        let (tx, found) = channel();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let folder = folder();
            tidy(&folder, MAX_CACHE);
            let mut new = 0;
            for (key, fresh) in asked {
                let result = read(&folder, &server, &key);
                if let (true, Found::Picture(_, path)) = (fresh, &result) {
                    new += fs::metadata(path).map_or(0, |m| m.len());
                    if new > TIDY_AFTER {
                        tidy(&folder, MAX_CACHE);
                        new = 0;
                    }
                }
                if tx.send((key, result)).is_err() {
                    return;
                }
                wake_app(&ctx);
            }
        });
        Self { jobs, found }
    }
}

// ───────────────────────── loading ─────────────────────────

impl Picture {
    pub fn new(image: RgbaImage, path: PathBuf) -> Self {
        Self { image: Some(image), path, sizes: Vec::new(), made: Instant::now(), again: Again::No }
    }

    /// Whether there is one for a square of so many pixels, or can be right away.
    pub fn has(&self, side: u32) -> bool {
        self.image.is_some() || self.sizes.iter().any(|(s, _)| *s == side)
    }

    /// It was read again.
    pub fn give(&mut self, image: RgbaImage) {
        (self.image, self.made, self.again) = (Some(image), Instant::now(), Again::No);
    }

    /// Only keep what was made from it.
    pub fn rest(&mut self) {
        if !self.sizes.is_empty() {
            self.image = None;
        }
    }

    /// For a square of so many pixels. Without the picture it is the one that comes closest, until that is here again.
    pub fn texture(&mut self, ctx: &egui::Context, side: u32) -> &TextureHandle {
        if let Some(i) = self.sizes.iter().position(|(s, _)| *s == side) {
            return &self.sizes[i].1;
        }
        let Some(image) = &self.image else {
            if self.again == Again::No {
                self.again = Again::Wanted;
                ctx.request_repaint();
            }
            let near = (0..self.sizes.len()).min_by_key(|i| self.sizes[*i].0.abs_diff(side));
            return &self.sizes[near.unwrap_or(0)].1;
        };
        let (w, h) = fit(image.width(), image.height(), side);
        let small = resize(image, w, h);
        let image = ColorImage::from_rgba_premultiplied([w as usize, h as usize], small.as_raw());
        // More than there are places for them: the screen changed.
        if self.sizes.len() >= 6 {
            self.sizes.clear();
        }
        self.made = Instant::now();
        self.sizes.push((side, ctx.load_texture("face", image, egui::TextureOptions::LINEAR)));
        &self.sizes[self.sizes.len() - 1].1
    }
}

impl Inner {
    /// Something that is on screen now.
    fn look(&mut self, ctx: &egui::Context, key: Key) -> Option<&mut Picture> {
        let server = self.server.as_ref()?;
        let now = Instant::now();
        if !self.all.contains_key(&key) {
            let reader = self.reader.get_or_insert_with(|| Reader::start(ctx, server.clone()));
            let _ = reader.jobs.send((key.clone(), false));
            self.all.insert(key.clone(), (State::Reading, now));
        }
        let idle = self.loading.is_none() && self.barred.is_none() && !self.unreachable;
        let (state, seen) = self.all.get_mut(&key)?;
        *seen = now;
        match state {
            State::Ready(p) => {
                if let (Again::Wanted, Some(reader)) = (p.again, &self.reader) {
                    let _ = reader.jobs.send((key, false));
                    p.again = Again::Asked;
                }
                return Some(p);
            }
            // It came into view, and the next frame can begin with it.
            State::Wanted(_) if idle => ctx.request_repaint(),
            _ => {}
        }
        None
    }

    fn key(&self, uid: &str) -> Option<Key> {
        match self.known.get(uid) {
            Some(hash) if hash.is_empty() => None,
            Some(hash) => Some(Key::Person { uid: uid.into(), hash: hash.clone() }),
            None if self.complete => None,
            None => Some(Key::Last(uid.into())),
        }
    }

    fn set(&mut self, key: Key, state: State) {
        if let Some(entry) = self.all.get_mut(&key) {
            entry.0 = state;
        }
    }

    fn take_in(&mut self) {
        let found: Vec<_> = self.reader.iter().flat_map(|r| r.found.try_iter()).collect();
        for (key, found) in found {
            if let Some((State::Ready(p), _)) = self.all.get_mut(&key) {
                match found {
                    Found::Picture(image, path) if path == p.path => p.give(image),
                    Found::Picture(image, path) => *p = Picture::new(image, path),
                    // It is no longer on disk. What we have of it is good enough.
                    Found::Nothing | Found::Broken => {}
                }
                continue;
            }
            let state = match found {
                Found::Picture(image, path) => State::Ready(Picture::new(image, path)),
                Found::Nothing if key.look().is_some() => State::Wanted(0),
                Found::Nothing | Found::Broken => State::None,
            };
            self.set(key, state);
        }
        let end = self.loading.as_ref().and_then(|(.., rx)| rx.try_iter().find(|t| t.finished));
        let Some((end, (key, tries, _))) = end.and_then(|end| Some((end, self.loading.take()?))) else { return };
        let state = match end.error.as_deref().map(Miss::of) {
            None => {
                if let Some(reader) = &self.reader {
                    let _ = reader.jobs.send((key.clone(), true));
                }
                State::Reading
            }
            Some(Miss::None) => State::None,
            Some(Miss::Lost) if tries + 1 >= TRIES => State::None,
            Some(Miss::Lost) => State::Wanted(tries + 1),
            Some(Miss::NotAllowed) => {
                self.barred = Some(Vec::new());
                State::Wanted(tries)
            }
            Some(Miss::Unreachable) => {
                self.unreachable = true;
                State::Wanted(tries)
            }
        };
        self.set(key, state);
    }

    fn drawn(&self, uid: Option<&str>, name: &str) -> Option<&Avatar> {
        if self.drawn.is_empty() {
            return None;
        }
        match uid {
            Some(uid) => self.drawn.get(uid),
            None => self.drawn.get(&text::same_name(name)),
        }
    }

    /// The next one to download: something from the last frame, small ones first.
    fn next(&self, last: Instant) -> Option<(Key, u8)> {
        let wanted = self.all.iter().filter_map(|(k, (state, seen))| match state {
            State::Wanted(tries) if *seen >= last => Some((k, *tries, *seen)),
            _ => None,
        });
        wanted.min_by_key(|(k, _, seen)| (!k.is_icon(), *seen)).map(|(k, tries, _)| (k.clone(), tries))
    }

    fn forget_some(&mut self, last: Instant) {
        for (state, _) in self.all.values_mut() {
            if let State::Ready(p) = state {
                if p.made.elapsed() > RESTS {
                    p.rest();
                }
            }
        }
        let mut old: Vec<(Instant, Key)> = self.all.iter().filter(|(_, (s, _))| matches!(s, State::Ready(_))).map(|(k, (_, seen))| (*seen, k.clone())).collect();
        if old.len() > MAX_KEPT {
            old.sort_by_key(|(seen, _)| *seen);
            let many = old.len() - MAX_KEPT;
            old.iter().take(many).filter(|(seen, _)| *seen < last).for_each(|(_, k)| drop(self.all.remove(k)));
        }
    }
}

/// Around somebody who talks.
fn ring(ui: &Ui, rect: Rect) {
    // The orange of a plain face that talks can't be seen on orange.
    let c = theme::skin(ui);
    let color = if c.bg == theme::CORAL.bg { c.text } else { c.accent };
    ui.painter().circle_stroke(rect.center(), rect.width() * 0.5 - 0.5, Stroke::new((rect.width() * 0.05).max(2.0), color));
}

impl Faces {
    pub fn new(server: Option<String>) -> Self {
        Self(RefCell::new(Inner { server, ..Inner::default() }))
    }

    /// Who is here, with which picture.
    pub fn note(&self, users: &HashMap<UserId, UserInfo>) {
        let mut inner = self.0.borrow_mut();
        if inner.complete {
            return;
        }
        for u in users.values() {
            if let Some(uid) = u.uid.as_ref().filter(|uid| inner.known.get(*uid) != Some(&u.avatar)) {
                inner.known.insert(uid.clone(), u.avatar.clone());
            }
        }
    }

    /// The accounts of a DuskHope server that have a picture, and which one.
    pub fn accounts(&self, server: String, people: impl Iterator<Item = (String, String)>) {
        let mut inner = self.0.borrow_mut();
        inner.server.get_or_insert(server);
        (inner.complete, inner.known) = (true, people.collect());
    }

    pub fn changed(&self, uid: String, hash: Option<String>) {
        self.0.borrow_mut().known.insert(uid, hash.unwrap_or_default());
    }

    /// What the server calls the picture of an account, once it said which ones it has.
    pub fn of_account(&self, uid: &str) -> Option<Option<String>> {
        let inner = self.0.borrow();
        inner.complete.then(|| inner.known.get(uid).filter(|hash| !hash.is_empty()).cloned())
    }

    /// The faces that people here drew.
    pub fn draw(&self, drawn: HashMap<String, Avatar>) {
        self.0.borrow_mut().drawn = drawn;
    }

    /// Whether they look like something else than the face that everybody has.
    pub fn dressed(&self, ctx: &egui::Context, uid: Option<&str>, name: &str) -> bool {
        self.0.borrow().drawn(uid, name).is_some() || self.large(ctx, uid).is_some()
    }

    /// Whether they have one for certain.
    pub fn has(&self, uid: Option<&str>) -> bool {
        uid.is_some_and(|uid| self.0.borrow().known.get(uid).is_some_and(|hash| !hash.is_empty()))
    }

    /// Another try after the connection was made again.
    pub fn reconnected(&self) {
        let mut inner = self.0.borrow_mut();
        (inner.unreachable, inner.barred) = (false, None);
    }

    /// At the start of every frame. `mine`: the groups we are in.
    pub fn poll(&self, ctx: &egui::Context, client: &Client, mine: &[u64]) {
        let mut inner = self.0.borrow_mut();
        let Some(server) = inner.server.clone() else { return };
        let now = Instant::now();
        let last = inner.frame.replace(now).unwrap_or(now);
        inner.looks = client.looks();
        let barred = inner.barred.is_some();
        // With another group we may be allowed to.
        if inner.barred.as_ref().is_some_and(|with| with != mine) {
            inner.barred = None;
        }
        inner.take_in();
        if !barred && inner.barred.is_some() {
            inner.barred = Some(mine.to_vec());
        }
        inner.forget_some(last);
        if inner.loading.is_some() || inner.barred.is_some() || inner.unreachable {
            return;
        }
        let Some((key, tries)) = inner.next(last) else { return };
        let Some(look) = key.look() else { return };
        let folder = folder();
        let _ = fs::create_dir_all(&folder);
        let ctx = ctx.clone();
        let rx = client.download_look(&look, folder.join(key.file(&server)), key.limit(), move || wake_app(&ctx));
        inner.loading = Some((key, tries, rx));
    }

    // ───────────────────────── drawing ─────────────────────────

    /// Somebody's picture, or the face they have without one. `uid` has to be theirs for certain.
    pub fn avatar(&self, ui: &Ui, rect: Rect, uid: Option<&str>, name: &str, voice: Voice) {
        let inner = &mut *self.0.borrow_mut();
        if let Some(a) = inner.drawn(uid, name) {
            let place = if voice == Voice::Talking { rect.shrink(2.5) } else { rect };
            match voice {
                Voice::Off => a.with(Part::Eyes, avatar::ASLEEP).paint_tinted(ui, place, Mood::Still, Color32::from_gray(140)),
                Voice::Quiet => a.paint(ui, place, Mood::Still),
                Voice::Talking => a.paint(ui, place, Mood::Talking((theme::mouth(ui, name) * f32::from(avatar::WIDE)).round() as u8)),
            }
            if voice == Voice::Talking {
                ring(ui, rect);
            }
            return;
        }
        let key = uid.and_then(|uid| inner.key(uid));
        let Some(picture) = key.and_then(|k| inner.look(ui.ctx(), k)) else {
            return theme::paint_face(ui, rect, name, voice);
        };
        let speaking = voice == Voice::Talking;
        let zoom = ui.ctx().pixels_per_point();
        let place = if speaking { rect.shrink(2.5) } else { rect }.round_to_pixels(zoom);
        // Some are partly transparent.
        ui.painter().circle_filled(place.center(), place.width() * 0.5 - 0.5, base().hover);
        let texture = picture.texture(ui.ctx(), (place.width() * zoom).round().max(1.0) as u32);
        egui::Image::new(texture).tint(if voice == Voice::Off { Color32::from_gray(140) } else { Color32::WHITE }).corner_radius(CornerRadius::same(255)).paint_at(ui, place);
        if speaking {
            ring(ui, rect);
        }
    }

    /// To show it large, if they have one and it is here.
    pub fn large(&self, ctx: &egui::Context, uid: Option<&str>) -> Option<Source> {
        let inner = &mut *self.0.borrow_mut();
        let key = inner.key(uid?)?;
        inner.look(ctx, key).map(|p| Source::Kept(p.path.clone()))
    }

    /// One of the server's icons. False if there is none, or not yet.
    pub fn icon(&self, ui: &Ui, id: u32, center: Pos2) -> bool {
        match id {
            0 => false,
            1..FIRST_ICON => {
                ui.painter().text(center, Align2::CENTER_CENTER, built_in(id), theme::icons(14.0), theme::skin(ui).accent);
                true
            }
            _ => {
                let inner = &mut *self.0.borrow_mut();
                let Some(picture) = inner.look(ui.ctx(), Key::Icon(id)) else { return false };
                let zoom = ui.ctx().pixels_per_point();
                let texture = picture.texture(ui.ctx(), (BADGE * zoom).round().max(1.0) as u32);
                let place = Rect::from_center_size(center, texture.resolution_vec2() / zoom).round_to_pixels(zoom);
                egui::Image::new(texture).paint_at(ui, place);
                true
            }
        }
    }

    /// The icon of a channel or server behind its name, if there is room for it before `right`.
    pub fn behind(&self, ui: &Ui, id: u32, x: f32, right: f32, y: f32) {
        if x + BADGE <= right {
            self.icon(ui, id, Pos2::new(x + BADGE * 0.5, y));
        }
    }

    /// The icons of somebody's groups behind their name, as many as fit between `x` and `right`.
    pub fn badges(&self, ui: &Ui, u: &UserInfo, mut x: f32, right: f32, y: f32) {
        let looks = self.0.borrow().looks.clone();
        let mut shown = 0;
        for (i, (id, name)) in icons(&looks, u).into_iter().enumerate() {
            if shown == MAX_BADGES || x + BADGE > right {
                return;
            }
            let center = Pos2::new(x + BADGE * 0.5, y);
            if !self.icon(ui, id, center) {
                continue;
            }
            let resp = ui.interact(Rect::from_center_size(center, Vec2::splat(BADGE)), ui.scope_id().with(("badge", u.id, i)), Sense::hover());
            if let Some(name) = name {
                resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Image, true, name));
                resp.on_hover_text(name);
            }
            (shown, x) = (shown + 1, x + BADGE + 3.0);
        }
    }

    /// The head of somebody's card: their picture, name and groups. Returns the picture when it was clicked.
    pub fn card(&self, ui: &mut Ui, u: &UserInfo, width: f32) -> Option<Source> {
        let teamspeak = self.0.borrow().server.is_some();
        let (r, _) = ui.allocate_exact_size(egui::vec2(width, if teamspeak { 52.0 } else { 20.0 }), Sense::hover());
        let mut x = r.left();
        let mut clicked = None;
        if teamspeak {
            let face = Rect::from_min_size(r.min, Vec2::splat(52.0));
            self.avatar(ui, face, u.uid.as_deref(), &u.name, Voice::Quiet);
            if let Some(large) = self.large(ui.ctx(), u.uid.as_deref()) {
                let resp = ui.interact(face, ui.scope_id().with("face"), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
                resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, tr("Show the picture")));
                clicked = resp.clicked().then_some(large);
            }
            x = face.right() + 12.0;
        }
        theme::paint_line(ui, Pos2::new(x, r.center().y), &u.name, theme::semibold(14.0), theme::skin(ui).text, r.right() - x);
        let looks = self.0.borrow().looks.clone();
        let groups = groups(&looks, u);
        if !groups.is_empty() {
            egui::ScrollArea::vertical().id_salt("their groups").max_height(100.0).show(ui, |ui| {
                ui.set_width(width);
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = Vec2::splat(4.0);
                    ui.spacing_mut().interact_size.y = 24.0;
                    groups.iter().for_each(|(id, name)| self.group(ui, *id, name, width));
                });
            });
        }
        clicked
    }

    fn group(&self, ui: &mut Ui, id: u32, name: &str, width: f32) {
        // The place for an icon that is not here yet, so that nothing moves.
        let before = if id == 0 { 8.0 } else { 26.0 };
        let text = theme::line(ui, name, theme::regular(12.5), theme::skin(ui).subtle, width - before - 8.0);
        let (r, resp) = ui.allocate_exact_size(egui::vec2(before + text.size().x + 8.0, 24.0), Sense::hover());
        resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, name));
        ui.painter().rect_filled(r, CornerRadius::same(theme::ROUND), base().bg);
        self.icon(ui, id, Pos2::new(r.left() + 14.0, r.center().y));
        ui.painter().galley(Pos2::new(r.left() + before, r.center().y - text.size().y * 0.5), text, Color32::PLACEHOLDER);
    }
}

/// TeamSpeak's own icons are not ours to use, so these mean the same.
fn built_in(id: u32) -> &'static str {
    match id {
        100 => icon::STAR,
        200 => icon::SHIELD,
        300 => icon::CROWN_SIMPLE,
        500 => icon::TERMINAL_WINDOW,
        600 => icon::WAVEFORM,
        _ => icon::MEDAL,
    }
}

/// Icon and name of the groups somebody is in, in TeamSpeak's order: the channel group comes first. That one is
/// left out where it is what everybody has.
fn groups<'a>(looks: &'a Looks, u: &UserInfo) -> Vec<(u32, &'a str)> {
    let channel = looks.channel_groups.get(&u.channel_group).filter(|_| u.channel_group != looks.usual);
    let mut server: Vec<_> = u.groups.iter().filter_map(|g| looks.groups.get(g)).collect();
    server.sort_by_key(|g| g.order);
    channel.into_iter().chain(server).map(|g| (g.icon, g.name.as_str())).collect()
}

/// The icons after a name. The one of the person has no name.
fn icons<'a>(looks: &'a Looks, u: &UserInfo) -> Vec<(u32, Option<&'a str>)> {
    let groups = groups(looks, u).into_iter().map(|(id, name)| (id, Some(name)));
    groups.chain([(u.icon, None)]).filter(|(id, _)| *id != 0).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use duskhope_client_core::GroupLook;

    fn png(w: u32, h: u32, color: [u8; 4]) -> Vec<u8> {
        let mut out = Vec::new();
        RgbaImage::from_pixel(w, h, image::Rgba(color)).write_to(&mut io::Cursor::new(&mut out), image::ImageFormat::Png).unwrap();
        out
    }

    fn dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("duskhope-faces-{name}-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn person(uid: &str, hash: &str) -> Key {
        Key::Person { uid: uid.into(), hash: hash.into() }
    }

    #[test]
    fn groups_come_in_the_servers_order() {
        let look = |name: &str, icon, order| GroupLook { name: name.into(), icon, order };
        let looks = Looks {
            groups: [(6, look("Admin", 300, (5, 6))), (9, look("Friend", 0, (1, 9))), (10, look("Star", 4_198_830_354, (1, 10)))].into(),
            channel_groups: [(5, look("Channel Admin", 100, (0, 5))), (8, look("Guest", 0, (0, 8)))].into(),
            usual: 8,
            icon: 0,
        };
        let mut u = UserInfo { groups: vec![6, 10, 9, 77], channel_group: 8, icon: 5000, ..Default::default() };
        assert_eq!(groups(&looks, &u), [(0, "Friend"), (4_198_830_354, "Star"), (300, "Admin")]);
        u.channel_group = 5;
        assert_eq!(icons(&looks, &u), [(100, Some("Channel Admin")), (4_198_830_354, Some("Star")), (300, Some("Admin")), (5000, None)]);
    }

    #[test]
    fn pictures_are_found_again() {
        let dir = dir("cache");
        let old = person("ab", "h1");
        fs::write(dir.join(old.file("s")), png(300, 200, [255, 0, 0, 128])).unwrap();
        let size = |f: Found| if let Found::Picture(i, _) = f { Some((i.dimensions(), i.get_pixel(5, 5).0)) } else { None };
        // Cut to a square and made smaller, with colors that are multiplied.
        assert_eq!(size(read(&dir, "s", &old)), Some(((PICTURE_SIDE, PICTURE_SIDE), [128, 0, 0, 128])));
        assert!(matches!(read(&dir, "s", &person("ab", "h2")), Found::Nothing), "another picture");
        assert!(matches!(read(&dir, "s", &person("cd", "h1")), Found::Nothing), "somebody else says it is theirs");
        assert!(matches!(read(&dir, "t", &old), Found::Nothing), "another server");

        let new = person("ab", "h2");
        fs::write(dir.join(new.file("s")), png(10, 10, [0, 0, 255, 255])).unwrap();
        let earlier = SystemTime::now() - Duration::from_secs(100);
        fs::File::options().append(true).open(dir.join(old.file("s"))).unwrap().set_modified(earlier).unwrap();
        assert_eq!(size(read(&dir, "s", &Key::Last("ab".into()))), Some(((10, 10), [0, 0, 255, 255])));
        assert!(matches!(read(&dir, "s", &Key::Last("cd".into())), Found::Nothing));

        let icon = Key::Icon(4_198_830_354);
        fs::write(dir.join(icon.file("s")), png(16, 8, [1, 2, 3, 255])).unwrap();
        assert_eq!(size(read(&dir, "s", &icon)), Some(((16, 8), [1, 2, 3, 255])));
        fs::write(dir.join(icon.file("s")), vec![0; MAX_ICON as usize + 1]).unwrap();
        assert!(matches!(read(&dir, "s", &icon), Found::Nothing), "too large");
        fs::write(dir.join(icon.file("s")), b"<svg/>").unwrap();
        assert!(matches!(read(&dir, "s", &icon), Found::Broken));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn the_oldest_go_first() {
        let dir = dir("tidy");
        for i in 0..10u64 {
            fs::write(dir.join(format!("{i}")), vec![0; 100]).unwrap();
            fs::File::options().append(true).open(dir.join(format!("{i}"))).unwrap().set_modified(SystemTime::now() - Duration::from_secs(100 - i)).unwrap();
        }
        tidy(&dir, 1000);
        assert_eq!(files(&dir).len(), 10);
        tidy(&dir, 500);
        let mut left: Vec<_> = files(&dir).into_iter().map(|f| f.0.file_name().unwrap().to_str().unwrap().to_string()).collect();
        left.sort();
        assert_eq!(left, ["6", "7", "8", "9"]);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn takes_no_giant() {
        assert!(prepare(&png(MAX_SIDE + 1, 1, [0; 4]), false).is_err());
        assert_eq!(prepare(&png(1000, 1, [0; 4]), true).unwrap().dimensions(), (ICON_SIDE, 1));
        assert_eq!(prepare(&png(1000, 1, [0; 4]), false).unwrap().dimensions(), (1, 1));
        let small = RgbaImage::from_fn(16, 16, |x, _| image::Rgba(if x < 8 { [255; 4] } else { [0; 4] }));
        let twice = resize(&small, 32, 32);
        assert_eq!((twice.get_pixel(15, 3).0, twice.get_pixel(16, 3).0), ([255; 4], [0; 4]));
        assert!(resize(&small, 24, 24).pixels().all(|p| p.0[0] <= p.0[3]));
    }

    #[test]
    fn a_picture_is_only_in_memory_while_sizes_are_made() {
        let ctx = egui::Context::default();
        let image = || RgbaImage::from_pixel(192, 192, image::Rgba([9; 4]));
        let key = person("ab", "h1");
        let mut inner = Inner { server: Some("s".into()), ..Default::default() };
        let ((jobs, asked), (tx, found)) = (channel(), channel());
        inner.reader = Some(Reader { jobs, found });
        inner.all.insert(key.clone(), (State::Ready(Picture::new(image(), "p".into())), Instant::now()));
        let width = |inner: &mut Inner, side| inner.look(&ctx, key.clone()).unwrap().texture(&ctx, side).resolution()[0];
        assert_eq!(width(&mut inner, 60), 60);
        let old = |inner: &mut Inner| {
            let State::Ready(p) = &mut inner.all.values_mut().next().unwrap().0 else { panic!() };
            p.made -= RESTS * 2;
        };
        old(&mut inner);
        inner.forget_some(Instant::now());
        // One that was made stays, and is stretched until the picture is here again. That is asked for once.
        assert_eq!((width(&mut inner, 60), asked.try_iter().count()), (60, 0));
        assert_eq!([(); 3].map(|()| width(&mut inner, 50)), [60; 3]);
        assert_eq!(asked.try_iter().count(), 1);
        tx.send((person("ab", "h1"), Found::Picture(image(), "p".into()))).unwrap();
        inner.take_in();
        assert_eq!((width(&mut inner, 50), width(&mut inner, 60)), (50, 60));
        // When it is gone from the disk, it stays as it is, and nobody asks for ever.
        old(&mut inner);
        inner.forget_some(Instant::now());
        assert_eq!([(); 2].map(|()| width(&mut inner, 100)), [60; 2]);
        tx.send((person("ab", "h1"), Found::Nothing)).unwrap();
        inner.take_in();
        assert_eq!((width(&mut inner, 100), asked.try_iter().count()), (60, 1));
    }

    #[test]
    fn asks_again_only_where_it_helps() {
        // What happened, what becomes of the picture (`None` is given up), and whether any other is tried.
        let ends = |errors: &[&str]| {
            let mut inner = Inner { server: Some("s".into()), ..Default::default() };
            let key = person("ab", "h1");
            inner.all.insert(key.clone(), (State::Wanted(0), Instant::now()));
            for error in errors {
                let State::Wanted(tries) = inner.all[&key].0 else { return (None, true) };
                let (tx, rx) = crossbeam_channel::unbounded();
                inner.loading = Some((key.clone(), tries, rx));
                inner.take_in();
                assert!(inner.loading.is_some());
                tx.send(Transfer { name: String::new(), upload: false, done: 0, total: 0, finished: true, error: Some(error.to_string()) }).unwrap();
                inner.take_in();
                assert!(inner.loading.is_none());
            }
            let left = if let State::Wanted(tries) = inner.all[&key].0 { Some(tries) } else { None };
            (left, inner.barred.is_none() && !inner.unreachable)
        };
        assert_eq!(ends(&["the file is no longer there"]), (None, true));
        assert_eq!(ends(&["connection lost"]), (Some(1), true));
        assert_eq!(ends(&["connection lost"; 3]), (None, true));
        assert_eq!(ends(&["you are not allowed to get files here"]), (Some(0), false));
        assert_eq!(ends(&["the server's port for files can't be reached"]), (Some(0), false));
    }

    /// Who is not known gets their last picture; who has none now gets none, whatever they had before.
    #[test]
    fn a_picture_belongs_to_an_identity() {
        let faces = Faces::new(Some("s".into()));
        let user = |id, uid: &str, avatar: &str| (id, UserInfo { id, uid: Some(uid.into()), avatar: avatar.into(), name: "ali".into(), ..Default::default() });
        faces.note(&[user(1, "ab", "h1"), user(2, "cd", "")].into());
        let key = |uid: &str| faces.0.borrow().key(uid);
        assert_eq!((key("ab"), key("cd"), key("ef")), (Some(person("ab", "h1")), None, Some(Key::Last("ef".into()))));
        faces.note(&[user(1, "ab", "h2")].into());
        assert_eq!(key("ab"), Some(person("ab", "h2")));

        // DuskHope tells of everybody.
        faces.accounts("s".into(), [("ali".to_string(), "h3".to_string())].into_iter());
        faces.note(&[user(1, "ali", "")].into());
        assert_eq!((key("ali"), key("ab")), (Some(person("ali", "h3")), None));
        faces.changed("ali".into(), None);
        assert!(key("ali").is_none() && !faces.has(Some("ali")) && !faces.has(None));
    }
}
