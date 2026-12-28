//! Cameras. One is on only while somebody watches.

#[cfg(target_os = "linux")]
#[path = "linux.rs"]
mod system;
#[cfg(target_os = "macos")]
#[path = "mac.rs"]
mod system;
#[cfg(windows)]
#[path = "windows.rs"]
mod system;

pub use system::{all, ask, open};

use std::time::Duration;

const FAILED: &str = "the camera can't be used";
const UNPLUGGED: &str = "the camera is not there any more";
#[cfg(not(target_os = "macos"))]
const BUSY: &str = "another app is using the camera";
/// Some take a while to wake up.
const PATIENCE: Duration = Duration::from_secs(5);

fn failed(e: impl std::fmt::Display) -> String {
    tracing::warn!("camera: {e}");
    FAILED.into()
}

#[cfg(any(windows, target_os = "macos"))]
pub use slot::{Slot, Slots};

/// For systems that hand over the pictures on a thread of their own.
#[cfg(any(windows, target_os = "macos"))]
mod slot {
    use std::{sync::Arc, time::Instant};

    use parking_lot::{Condvar, Mutex};

    use super::{failed, PATIENCE};
    use crate::video::picture::Image;

    #[derive(Default)]
    struct Last {
        image: Image,
        fresh: bool,
        over: Option<String>,
    }

    /// Where the latest picture waits.
    #[derive(Default)]
    pub struct Slots(Mutex<Last>, Condvar);
    pub type Slot = Arc<Slots>;

    impl Slots {
        /// `fill` says whether it made a picture.
        pub fn put(&self, fill: impl FnOnce(&mut Image) -> bool) {
            let mut last = self.0.lock();
            if fill(&mut last.image) {
                last.fresh = true;
                self.1.notify_all();
            }
        }

        /// No more will come.
        #[cfg_attr(target_os = "macos", allow(dead_code))]
        pub fn end(&self, why: String) {
            self.0.lock().over = Some(why);
            self.1.notify_all();
        }

        /// `came`: when the last one did.
        pub fn take(&self, came: &mut Instant, image: &mut Image) -> Result<bool, String> {
            let mut last = self.0.lock();
            if last.image.width == 0 && !last.fresh && last.over.is_none() {
                self.1.wait_for(&mut last, PATIENCE);
            }
            if let Some(why) = &last.over {
                return Err(why.clone());
            }
            if !std::mem::take(&mut last.fresh) {
                // Unplugged, or another app has taken it.
                return if came.elapsed() > PATIENCE { Err(failed("no pictures")) } else { Ok(false) };
            }
            *came = Instant::now();
            // The old one takes the next picture.
            std::mem::swap(image, &mut last.image);
            Ok(true)
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn hands_over_each_picture_once() {
            let (slot, mut came, mut image) = (Slots::default(), Instant::now(), Image::default());
            slot.put(|_| false);
            slot.put(|image| {
                image.resize(2, 1);
                true
            });
            assert_eq!(slot.take(&mut came, &mut image), Ok(true));
            assert_eq!((image.width, image.height), (2, 1));
            slot.put(|image| {
                image.resize(4, 1);
                true
            });
            assert_eq!(slot.take(&mut came, &mut image), Ok(true));
            assert_eq!(slot.take(&mut came, &mut image), Ok(false), "the same again");
            slot.end("gone".into());
            assert_eq!(slot.take(&mut came, &mut image), Err("gone".into()));
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    #[ignore = "turns this computer's camera on, which has to be allowed"]
    fn sees_through_this_camera() {
        use super::*;
        use crate::video::{picture::Image, screen::Capture};
        ask().unwrap();
        let cameras = all();
        println!("{cameras:?}");
        // As when it is shared: once to try it, and again when somebody comes to watch.
        for _ in 0..2 {
            let started = std::time::Instant::now();
            let (mut image, mut on): (_, Box<dyn Capture>) = (Image::default(), open(&cameras[0]).unwrap());
            assert!(on.grab(&mut image).unwrap());
            println!("{}×{} after {:?}", image.width, image.height, started.elapsed());
            assert_eq!(image.bgra.len(), image.width * image.height * 4);
            let (started, mut seen) = (std::time::Instant::now(), 0);
            while started.elapsed() < Duration::from_secs(3) {
                seen += u32::from(on.grab(&mut image).unwrap());
                std::thread::sleep(Duration::from_millis(5));
            }
            println!("{seen} pictures in 3 seconds");
            assert!(seen >= 15);
        }
    }
}
