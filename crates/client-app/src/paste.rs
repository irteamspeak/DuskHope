//! Pictures and files from the clipboard. They wait above the message until it is sent: what was copied last may be
//! nobody's business.

use std::{path::PathBuf, sync::Arc, time::{Duration, Instant}};

use crossbeam_channel::{bounded, Receiver};
use eframe::egui::{self, Align2, Color32, ColorImage, CornerRadius, Pos2, Rect, Sense, TextureHandle, Ui, Vec2};
use egui_phosphor::regular as icon;

use crate::{
    i18n::{tr, trf},
    theme, wake_app,
};

/// At once. Whoever wants to share more than that has a folder to drag.
const MOST: usize = 10;
/// The longer side of the small picture, in pixels.
const SMALL: u32 = 160;
const TILE: f32 = 64.0;
/// Nothing takes this long to be sent.
const OLD: Duration = Duration::from_secs(2 * 24 * 3600);
const NOTE: Duration = Duration::from_secs(5);

struct Waiting {
    name: String,
    path: PathBuf,
    /// It is being written. Says how it looks, or nothing if that did not work.
    making: Option<Receiver<Option<ColorImage>>>,
    small: Option<TextureHandle>,
    /// We made the file, and nobody else needs it.
    ours: bool,
}

impl Drop for Waiting {
    fn drop(&mut self) {
        if self.ours {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

/// What waits to be sent with the next message.
#[derive(Default)]
pub struct Pasted {
    all: Vec<Waiting>,
    /// Why there is not more, and since when.
    note: Option<(&'static str, Instant)>,
}

fn folder() -> PathBuf {
    duskhope_client_core::cache_dir().join("pasted")
}

/// Whether we made this file only to share it.
pub fn is_ours(path: &std::path::Path) -> bool {
    path.starts_with(folder())
}

/// Files that stayed behind, as after a crash.
fn forget(dir: &std::path::Path, age: Duration) {
    for f in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let old = f.metadata().and_then(|m| m.modified()).is_ok_and(|t| t.elapsed().is_ok_and(|e| e >= age));
        if old && is_ours(&f.path()) {
            let _ = std::fs::remove_file(f.path());
        }
    }
}

/// Save it, and make a small one to look at. Takes a while with a whole screen.
fn make(image: &ColorImage, path: &std::path::Path) -> Option<ColorImage> {
    let [w, h] = image.resolution().map(|n| n as u32);
    let bytes = image.pixels().iter().flat_map(|c| c.to_srgba_unmultiplied()).collect();
    let whole = image::RgbaImage::from_raw(w, h, bytes).filter(|i| !i.is_empty())?;
    let dir = path.parent()?;
    std::fs::create_dir_all(dir).ok()?;
    forget(dir, OLD);
    whole.save_with_format(path, image::ImageFormat::Png).inspect_err(|e| tracing::warn!("cannot keep a pasted picture: {e}")).ok()?;
    let part = (SMALL as f32 / w.max(h) as f32).min(1.0);
    let side = |n: u32| ((n as f32 * part) as u32).max(1);
    let small = image::imageops::thumbnail(&whole, side(w), side(h));
    Some(ColorImage::from_rgba_unmultiplied([small.width() as usize, small.height() as usize], &small))
}

/// The files that were copied, if `text` is what the system says in their place.
#[cfg(not(target_os = "android"))]
fn files(text: &str) -> Vec<PathBuf> {
    let Ok(files) = arboard::Clipboard::new().and_then(|mut c| c.get().file_list()) else { return Vec::new() };
    let named = |f: &PathBuf| f.file_name().is_some_and(|n| text.contains(&*n.to_string_lossy()));
    if files.iter().all(named) { files.into_iter().filter(|f| f.is_file()).collect() } else { Vec::new() }
}

#[cfg(target_os = "android")]
fn files(_: &str) -> Vec<PathBuf> {
    Vec::new()
}

impl Pasted {
    pub fn is_empty(&self) -> bool {
        self.all.is_empty()
    }

    /// All of it is there to be sent.
    pub fn ready(&self) -> bool {
        !self.all.is_empty() && self.all.iter().all(|w| w.making.is_none())
    }

    fn add(&mut self, w: Waiting) {
        if self.all.len() < MOST {
            self.all.push(w);
        } else {
            self.note = Some((tr("That is all for one message."), Instant::now()));
        }
    }

    /// Before the text box gets to see it. `here`: files can be shared where we write.
    pub fn take_in(&mut self, ctx: &egui::Context, here: bool) {
        let mut pictures = Vec::new();
        let mut copied = Vec::new();
        ctx.input_mut(|i| {
            i.events.retain(|e| match e {
                egui::Event::PasteImage(image) => {
                    pictures.push(image.clone());
                    false
                }
                egui::Event::Paste(text) => {
                    let files = files(text);
                    copied.extend(files.iter().cloned());
                    files.is_empty()
                }
                _ => true,
            });
        });
        if pictures.is_empty() && copied.is_empty() {
            return;
        }
        if !here {
            self.note = Some((tr("Pictures and files can only be shared in a channel."), Instant::now()));
            return;
        }
        for image in pictures {
            self.picture(ctx, image);
        }
        for path in copied {
            let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            self.add(Waiting { name, path, making: None, small: None, ours: false });
        }
    }

    fn picture(&mut self, ctx: &egui::Context, image: Arc<ColorImage>) {
        let when = chrono::Local::now().format("%Y-%m-%d %H.%M.%S%.3f");
        let name = format!("picture {when}.png");
        let path = folder().join(&name);
        let (tx, rx) = bounded(1);
        let (to, ctx) = (path.clone(), ctx.clone());
        let work = move || {
            // If it was put away meanwhile, so is the file.
            if tx.send(make(&image, &to)).is_err() {
                let _ = std::fs::remove_file(&to);
            }
            wake_app(&ctx);
        };
        if std::thread::Builder::new().name("pasted".into()).spawn(work).is_ok() {
            self.add(Waiting { name, path, making: Some(rx), small: None, ours: true });
        }
    }

    /// The files, to be shared now.
    pub fn send(&mut self) -> Vec<PathBuf> {
        self.all.drain(..).map(|mut w| {
            // Whoever sends it puts it away.
            w.ours = false;
            std::mem::take(&mut w.path)
        }).collect()
    }

    /// What waits, side by side. Each can be put away again.
    pub fn show(&mut self, ui: &mut Ui) {
        let mut failed = false;
        self.all.retain_mut(|w| {
            let Some(made) = w.making.as_ref().and_then(|rx| rx.try_recv().ok()) else { return true };
            w.making = None;
            w.small = made.map(|small| ui.ctx().load_texture("pasted", small, egui::TextureOptions::LINEAR));
            failed |= w.small.is_none();
            w.small.is_some()
        });
        if failed {
            self.note = Some((tr("The picture could not be pasted."), Instant::now()));
        }
        let skin = theme::skin(ui);
        if let Some((text, _)) = self.note.filter(|(_, at)| at.elapsed() < NOTE) {
            theme::notice(ui, icon::INFO, text, skin.muted);
            ui.ctx().request_repaint_after(NOTE);
            ui.add_space(6.0);
        }
        if self.all.is_empty() {
            return;
        }
        let mut gone = None;
        // Sunk in like the field below: they belong to what is being written.
        let tray = egui::Frame::new().fill(skin.panel).corner_radius(CornerRadius::same(theme::ROUND + 8)).inner_margin(8.0);
        tray.show(ui, |ui| ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::splat(8.0);
            for (i, w) in self.all.iter().enumerate() {
                let wide = if w.ours { TILE } else { 190.0 };
                let (r, _) = ui.allocate_exact_size(Vec2::new(wide, TILE), Sense::hover());
                ui.painter().rect_filled(r, CornerRadius::same(theme::ROUND), skin.card);
                if let Some(small) = &w.small {
                    // The middle of it.
                    let size = small.resolution_vec2();
                    let part = Vec2::splat(size.min_elem()) / size;
                    let uv = Rect::from_center_size(Pos2::new(0.5, 0.5), part);
                    egui::Image::new(small).uv(uv).corner_radius(CornerRadius::same(theme::ROUND)).paint_at(ui, r);
                } else if w.ours {
                    egui::Spinner::new().size(20.0).color(skin.muted).paint_at(ui, Rect::from_center_size(r.center(), Vec2::splat(20.0)));
                } else {
                    theme::paint_icon(ui, Pos2::new(r.left() + 22.0, r.center().y), icon::FILE, 20.0, skin.muted);
                    theme::paint_line(ui, Pos2::new(r.left() + 40.0, r.center().y), &w.name, theme::regular(13.0), skin.text, wide - 74.0);
                }
                let at = Rect::from_center_size(r.right_top() + egui::vec2(-14.0, 14.0), Vec2::splat(22.0));
                let name = trf("Don't send {}", &[&w.name]);
                let resp = ui.interact(at, ui.scope_id().with(("put away", &w.path)), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
                resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &name));
                ui.painter().circle_filled(at.center(), 11.0, if resp.hovered() || resp.has_focus() { Color32::BLACK } else { Color32::from_black_alpha(190) });
                ui.painter().text(at.center(), Align2::CENTER_CENTER, icon::X, theme::icons(12.0), Color32::WHITE);
                if resp.on_hover_text(name).clicked() {
                    gone = Some(i);
                }
            }
        }));
        if let Some(i) = gone {
            self.all.remove(i);
        }
        ui.add_space(8.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_picture_is_saved_as_it_was_and_goes_when_it_is_put_away() {
        let dir = std::env::temp_dir().join(format!("duskhope-paste-{}", std::process::id()));
        let path = dir.join("a.png");
        let half = Color32::from_rgba_unmultiplied(200, 100, 0, 128);
        let image = ColorImage::new([400, 100], [vec![Color32::RED; 200 * 100], vec![half; 200 * 100]].concat());
        let small = make(&image, &path).unwrap();
        assert_eq!(small.resolution(), [160, 40]);
        let saved = image::open(&path).unwrap().to_rgba8();
        assert_eq!((saved.dimensions(), saved.get_pixel(0, 0).0), ((400, 100), [255, 0, 0, 255]));
        let got = saved.get_pixel(300, 50).0;
        assert!(got[3] == 128 && got[0].abs_diff(200) < 3 && got[1].abs_diff(100) < 3, "{got:?}");
        let waiting = |ours| Waiting { name: "a.png".into(), path: path.clone(), making: None, small: None, ours };
        drop(waiting(false));
        assert!(path.exists(), "a file of the user's stays");
        let mut p = Pasted { all: vec![waiting(true)], note: None };
        assert!(p.ready() && p.send() == [path.clone()] && p.is_empty() && path.exists());
        drop(waiting(true));
        assert!(!path.exists());
        assert!(make(&ColorImage::new([0, 0], Vec::new()), &path).is_none());
        let _ = std::fs::remove_dir_all(dir);
    }
}
