//! What can be shared on this computer.

#[cfg(target_os = "linux")]
#[path = "wayland.rs"]
mod wayland;
#[cfg(target_os = "linux")]
#[path = "x11.rs"]
mod system;
#[cfg(windows)]
#[path = "windows.rs"]
mod system;
#[cfg(target_os = "macos")]
#[path = "mac.rs"]
mod system;

/// Also in the tests of other systems.
#[cfg(any(test, target_os = "android"))]
#[path = "phone.rs"]
pub mod phone;
#[cfg(target_os = "android")]
use phone as system;

#[cfg(any(windows, target_os = "macos"))]
#[path = "shots.rs"]
mod shots;

use super::picture::{self, Frame, Image};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SourceKind {
    Screen,
    Window,
    /// Whatever the user picks when the system asks.
    Asks,
    Camera,
}

/// A screen, a window or a camera that can be shared.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Source {
    pub kind: SourceKind,
    pub name: String,
    pub id: u64,
}

pub fn sources() -> Result<Vec<Source>, String> {
    #[cfg(target_os = "linux")]
    if crate::portal::wayland() {
        return Ok(wayland::sources());
    }
    system::sources()
}

/// The most that [`previews`] are wide and high.
const PREVIEW: (usize, usize) = (480, 270);

/// How each of these looks now, small, one after the other: which one, and `None` if there is nothing to see of it, as
/// of a minimized window. Takes a while. Ends when `show` returns false.
pub fn previews(sources: &[Source], mut show: impl FnMut(usize, Option<Frame>) -> bool) {
    let mut each = |i: usize, image: Option<Image>| show(i, image.map(|image| picture::small(&image, PREVIEW)));
    #[cfg(any(windows, target_os = "macos"))]
    shots::all(sources, &mut each);
    #[cfg(target_os = "linux")]
    for (i, source) in sources.iter().enumerate() {
        let mut image = Image::default();
        // The desktop has its own when it asks.
        let seen = source.kind != SourceKind::Asks && source.clone().open().and_then(|mut c| c.grab(&mut image)).unwrap_or(false);
        if !each(i, seen.then_some(image)) {
            return;
        }
    }
    // Android asks the user itself.
    #[cfg(target_os = "android")]
    let _ = (sources, &mut each);
}

/// Whether we can use cameras on this system.
pub const CAMERAS: bool = cfg!(not(target_os = "android"));

/// Does not turn any of them on.
pub fn cameras() -> Vec<Source> {
    #[cfg(not(target_os = "android"))]
    return super::camera::all();
    #[cfg(target_os = "android")]
    Vec::new()
}

/// Something that the user agreed to share. It is captured only while somebody watches.
pub trait Opener {
    fn open(&mut self) -> Result<Box<dyn Capture>, String>;
}

impl Opener for Source {
    fn open(&mut self) -> Result<Box<dyn Capture>, String> {
        #[cfg(test)]
        if self.id >= pretend::CLOSES {
            return Ok(Box::new(pretend::Page::new(self.id)));
        }
        #[cfg(not(target_os = "android"))]
        if self.kind == SourceKind::Camera {
            return super::camera::open(self);
        }
        system::open(self)
    }
}

/// May wait for the user, where the system asks them.
pub fn prepare(source: &Source) -> Result<Box<dyn Opener>, String> {
    #[cfg(target_os = "linux")]
    if source.kind == SourceKind::Asks {
        return wayland::ask();
    }
    #[cfg(target_os = "android")]
    if source.kind == SourceKind::Asks {
        return phone::ask();
    }
    #[cfg(not(target_os = "android"))]
    if source.kind == SourceKind::Camera && source.id < TESTS {
        super::camera::ask()?;
    }
    Ok(Box::new(source.clone()))
}

/// Sources from here on are only for tests.
#[cfg(not(target_os = "android"))]
const TESTS: u64 = u64::MAX - 15;

pub trait Capture {
    /// Puts how it looks now into `image`. False if nothing changed since the last time.
    fn grab(&mut self, image: &mut Image) -> Result<bool, String>;
}

/// Why something can't be captured (any more).
#[cfg_attr(target_os = "android", allow(dead_code))]
pub const GONE: &str = "the window was closed";

/// The user changed their mind, which is no problem to tell them about.
pub const CANCELLED: &str = "cancelled";

/// Something to share where there is no screen: a page that scrolls, or stands still if `id` is odd.
#[cfg(test)]
pub mod pretend {
    use super::*;

    pub const FROM: u64 = u64::MAX - 1;

    /// Closed as soon as somebody watches it for a second.
    pub const CLOSES: u64 = FROM - 1;

        #[cfg_attr(windows, allow(dead_code))] // for the tests that need a server
    pub fn source(moves: bool) -> Source {
        Source { kind: SourceKind::Screen, name: "test".into(), id: FROM + u64::from(!moves) }
    }

    pub struct Page {
        moves: bool,
        closes: bool,
        started: std::time::Instant,
        shown: Option<usize>,
    }

    impl Page {
        pub fn new(id: u64) -> Self {
            Self { moves: id == FROM, closes: id == CLOSES, started: std::time::Instant::now(), shown: None }
        }
    }

    impl Capture for Page {
        fn grab(&mut self, image: &mut Image) -> Result<bool, String> {
            if self.closes && self.started.elapsed().as_secs() >= 1 {
                return Err(GONE.into());
            }
            let line = if self.moves { self.started.elapsed().as_millis() as usize / 200 } else { 0 };
            if self.shown.replace(line) == Some(line) {
                return Ok(false);
            }
            *image = super::super::picture::tests::page(960, 540, line);
            Ok(true)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "takes pictures of this computer's screens and windows"]
    fn previews_what_can_be_shared() {
        let sources = sources().unwrap();
        let (started, mut seen) = (std::time::Instant::now(), Vec::new());
        previews(&sources, |i, frame| {
            println!("{:?} {i} after {:?}: {:?}", sources[i].kind, started.elapsed(), frame.as_ref().map(|f| (f.width, f.height)));
            seen.push(frame.is_some());
            true
        });
        assert_eq!(seen.len(), sources.len());
        assert!(sources.iter().zip(&seen).all(|(s, seen)| *seen || s.kind != SourceKind::Screen), "a screen without a picture");
        let mut first = 0;
        previews(&sources, |_, _| {
            first += 1;
            false
        });
        assert_eq!(first, 1, "goes on though nobody looks");
    }

    #[test]
    #[ignore = "takes a picture of this computer's screen, which has to allow it"]
    fn sees_this_screen() {
        let sources = sources().unwrap();
        let asks = sources.iter().any(|s| s.kind == SourceKind::Asks);
        for kind in if asks { &[SourceKind::Asks][..] } else { &[SourceKind::Screen, SourceKind::Window] } {
            let Some(source) = sources.iter().find(|s| s.kind == *kind) else {
                assert!(*kind == SourceKind::Window, "no screen");
                println!("no window to try");
                continue;
            };
            let mut opener = prepare(source).unwrap();
            let (mut capture, mut image) = (opener.open().unwrap(), Image::default());
            let started = std::time::Instant::now();
            while !capture.grab(&mut image).unwrap() {
                assert!(started.elapsed().as_secs() < 10, "no picture of {kind:?}");
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            let pixels = image.bgra.as_chunks::<4>().0;
            println!("{kind:?}: {}×{} after {:?}", image.width, image.height, started.elapsed());
            assert_eq!(pixels.len(), image.width * image.height);
            assert!(*kind == SourceKind::Window || pixels.iter().any(|p| p[..3] != pixels[0][..3]), "all of one color");
            // And once more, as when the next one comes to watch; then all over, as when it is shared again.
            drop(capture);
            opener.open().unwrap().grab(&mut image).unwrap();
            drop(opener);
            prepare(source).unwrap().open().unwrap().grab(&mut image).unwrap();
        }
    }
}
