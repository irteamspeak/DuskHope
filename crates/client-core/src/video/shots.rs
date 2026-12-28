//! Single pictures on Windows and macOS, for the choice of what to share. Unlike a capture they don't put a frame around
//! what they show, and need nothing to start.

use xcap::{image::RgbaImage, Monitor, Window};

use super::{Image, Source, SourceKind};

fn put(shot: RgbaImage) -> Image {
    let mut image = Image::default();
    image.resize(shot.width() as usize, shot.height() as usize);
    for (to, from) in image.bgra.as_chunks_mut::<4>().0.iter_mut().zip(shot.as_raw().as_chunks::<4>().0) {
        to.copy_from_slice(&[from[2], from[1], from[0], 255]);
    }
    image
}

/// Shows each of them, or that there is nothing to see. Ends when `show` returns false.
pub fn all(sources: &[Source], show: &mut dyn FnMut(usize, Option<Image>) -> bool) {
    let (monitors, windows) = (Monitor::all().unwrap_or_default(), Window::all().unwrap_or_default());
    for (i, source) in sources.iter().enumerate() {
        let id = source.id as u32;
        let shot = match source.kind {
            SourceKind::Screen => monitors.iter().find(|m| m.id().is_ok_and(|i| i == id)).and_then(|m| m.capture_image().ok()),
            SourceKind::Window => windows.iter().find(|w| w.id().is_ok_and(|i| i == id)).filter(|w| !w.is_minimized().unwrap_or(false)).and_then(|w| w.capture_image().ok()),
            SourceKind::Asks | SourceKind::Camera => None,
        };
        if !show(i, shot.filter(|s| s.width() > 0 && s.height() > 0).map(put)) {
            return;
        }
    }
}
