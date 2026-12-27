//! What the computer plays, without what this app plays: those who watch would hear themselves.

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod mac;
#[cfg(windows)]
mod windows;

/// Gets the sound as it comes: 48 kHz, left and right in turn.
pub type Heard = Box<dyn FnMut(&[f32]) + Send>;

/// Listens until it is dropped.
pub trait Listening {}

/// Whether this system can do it.
pub fn possible() -> bool {
    // Tests listen to a pretend computer, whatever this one can do.
    if cfg!(test) {
        return true;
    }
    #[cfg(target_os = "linux")]
    return linux::possible();
    #[cfg(target_os = "macos")]
    return mac::possible();
    #[cfg(windows)]
    return true;
    #[cfg(target_os = "android")]
    false
}

pub fn listen(heard: Heard) -> Result<Box<dyn Listening>, String> {
    #[cfg(test)]
    return pretend::listen(heard);
    #[cfg(all(not(test), target_os = "linux"))]
    return linux::listen(heard);
    #[cfg(all(not(test), target_os = "macos"))]
    return mac::listen(heard);
    #[cfg(all(not(test), windows))]
    return windows::listen(heard);
    #[cfg(all(not(test), target_os = "android"))]
    {
        drop(heard);
        Err(FAILED.into())
    }
}

const FAILED: &str = "the sound of the computer can't be shared";

/// A computer that hums, louder on the left.
#[cfg(test)]
mod pretend {
    use std::{
        sync::atomic::{AtomicBool, Ordering},
        sync::Arc,
        time::Duration,
    };

    use super::*;

    struct Hum(Arc<AtomicBool>);
    impl Listening for Hum {}
    impl Drop for Hum {
        fn drop(&mut self) {
            self.0.store(true, Ordering::Relaxed);
        }
    }

    pub fn listen(mut heard: Heard) -> Result<Box<dyn Listening>, String> {
        let stop = Arc::new(AtomicBool::new(false));
        let on = stop.clone();
        std::thread::spawn(move || {
            let mut at = 0;
            while !on.load(Ordering::Relaxed) {
                let some: Vec<f32> = (at..at + 480).flat_map(|i| [0.3f32, 0.1].map(|v| v * (i as f32 * 0.05).sin())).collect();
                heard(&some);
                at += 480;
                std::thread::sleep(Duration::from_millis(10));
            }
        });
        Ok(Box::new(Hum(stop)))
    }
}

#[cfg(test)]
mod tests {
    /// On a real computer that plays something:
    /// `cargo test -p duskhope-client-core hears_this_computer -- --ignored --nocapture`
    #[test]
    #[ignore = "needs a computer with sound, and on macOS the permission to record the screen"]
    fn hears_this_computer() {
        #[cfg(target_os = "linux")]
        use super::linux as real;
        #[cfg(target_os = "macos")]
        use super::mac as real;
        #[cfg(windows)]
        use super::windows as real;
        let (tx, rx) = std::sync::mpsc::channel();
        let listening = real::listen(Box::new(move |s| _ = tx.send((s.len(), s.iter().fold(0f32, |m, v| m.max(v.abs())))))).unwrap();
        std::thread::sleep(std::time::Duration::from_secs(4));
        drop(listening);
        let got: Vec<_> = rx.try_iter().collect();
        let (samples, loudest) = got.iter().fold((0, 0f32), |(n, m), (len, l)| (n + len, m.max(*l)));
        println!("{} pieces, {:.2} s, loudest {loudest}", got.len(), samples as f32 / 96_000.0);
        assert!(loudest > 0.001, "nothing was heard");
    }
}
