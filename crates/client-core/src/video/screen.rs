//! What can be shared on this computer.

#[cfg(target_os = "linux")]
#[path = "x11.rs"]
mod system;
#[cfg(windows)]
#[path = "windows.rs"]
mod system;
#[cfg(target_os = "macos")]
#[path = "mac.rs"]
mod system;

pub use system::sources;

use super::picture::Image;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SourceKind {
    Screen,
    Window,
}

/// A screen or a window that can be shared.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Source {
    pub kind: SourceKind,
    pub name: String,
    pub id: u64,
}

pub fn open(source: &Source) -> Result<Box<dyn Capture>, String> {
    #[cfg(test)]
    if source.id >= pretend::CLOSES {
        return Ok(Box::new(pretend::Page::new(source.id)));
    }
    system::open(source)
}

pub trait Capture {
    /// Puts how it looks now into `image`. False if nothing changed since the last time.
    fn grab(&mut self, image: &mut Image) -> Result<bool, String>;
}

/// Why something can't be captured (any more).
pub const GONE: &str = "the window was closed";

/// Something to share where there is no screen: a page that scrolls, or stands still if `id` is odd.
#[cfg(test)]
pub mod pretend {
    use super::*;

    pub const FROM: u64 = u64::MAX - 1;

    /// Closed as soon as somebody watches it for a second.
    pub const CLOSES: u64 = FROM - 1;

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
    #[ignore = "takes a picture of this computer's screen, which has to allow it"]
    fn sees_this_screen() {
        let sources = sources().unwrap();
        for kind in [SourceKind::Screen, SourceKind::Window] {
            let Some(source) = sources.iter().find(|s| s.kind == kind) else {
                assert!(kind == SourceKind::Window, "no screen");
                println!("no window to try");
                continue;
            };
            let (mut capture, mut image) = (open(source).unwrap(), Image::default());
            let started = std::time::Instant::now();
            while !capture.grab(&mut image).unwrap() {
                assert!(started.elapsed().as_secs() < 10, "no picture of {kind:?}");
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            let pixels = image.bgra.as_chunks::<4>().0;
            println!("{kind:?}: {}×{} after {:?}", image.width, image.height, started.elapsed());
            assert_eq!(pixels.len(), image.width * image.height);
            assert!(kind == SourceKind::Window || pixels.iter().any(|p| p[..3] != pixels[0][..3]), "all of one color");
        }
    }
}
