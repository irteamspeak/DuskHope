//! The screen of a phone. Only Java can ask for it, so the app does that for us: [`Phone`].

use std::sync::OnceLock;

use parking_lot::{Condvar, Mutex};

use super::{Capture, Image, Opener, Source, SourceKind, CANCELLED};

/// What the app does in Java.
pub trait Phone: Send + Sync {
    /// Has the system ask the user. The answer comes to [`answered`].
    fn ask(&self);
    /// Whether somebody watches. Without anybody, nothing is to be drawn for us.
    fn show(&self, on: bool);
    /// Has [`picture`] called before it returns, if the screen looks different than the last time.
    fn take(&self) -> bool;
    fn stop(&self);
}

#[derive(Default)]
struct State {
    allowed: Option<bool>,
    over: bool,
    image: Image,
}

static PHONE: OnceLock<Box<dyn Phone>> = OnceLock::new();
static STATE: OnceLock<(Mutex<State>, Condvar)> = OnceLock::new();

fn state() -> &'static (Mutex<State>, Condvar) {
    STATE.get_or_init(Default::default)
}

pub fn attach(phone: impl Phone + 'static) {
    let _ = PHONE.set(Box::new(phone));
}

pub fn answered(allowed: bool) {
    let (state, news) = state();
    state.lock().allowed = Some(allowed);
    news.notify_all();
}

/// The user ended it in the system's own menu, or the system did.
pub fn over() {
    state().0.lock().over = true;
}

/// How the screen looks: red, green, blue and one more byte for each pixel, in rows of `row` bytes.
pub fn picture(width: usize, height: usize, row: usize, pixels: &[u8]) {
    if width == 0 || height == 0 || row < width * 4 || pixels.len() < row * (height - 1) + width * 4 {
        return;
    }
    let image = &mut state().0.lock().image;
    image.resize(width, height);
    for (to, from) in image.bgra.chunks_exact_mut(width * 4).zip(pixels.chunks(row)) {
        for (to, from) in to.as_chunks_mut::<4>().0.iter_mut().zip(from.as_chunks::<4>().0) {
            *to = [from[2], from[1], from[0], from[3]];
        }
    }
}

#[cfg_attr(test, allow(dead_code))]
pub fn sources() -> Result<Vec<Source>, String> {
    Ok(vec![Source { kind: SourceKind::Asks, name: String::new(), id: 0 }])
}

#[cfg_attr(test, allow(dead_code))]
pub fn open(_: &Source) -> Result<Box<dyn Capture>, String> {
    Err("the screen can't be captured".into())
}

/// Waits for the user.
pub fn ask() -> Result<Box<dyn Opener>, String> {
    let phone = PHONE.get().ok_or("the screen can't be captured")?;
    let (state, news) = state();
    *state.lock() = State::default();
    phone.ask();
    let mut state = state.lock();
    loop {
        match state.allowed {
            Some(true) => return Ok(Box::new(Allowed(phone.as_ref()))),
            Some(false) => return Err(CANCELLED.into()),
            None => news.wait(&mut state),
        }
    }
}

struct Allowed(&'static dyn Phone);

impl Opener for Allowed {
    fn open(&mut self) -> Result<Box<dyn Capture>, String> {
        self.0.show(true);
        Ok(Box::new(Shown(self.0)))
    }
}

impl Drop for Allowed {
    fn drop(&mut self) {
        self.0.stop();
    }
}

struct Shown(&'static dyn Phone);

impl Capture for Shown {
    fn grab(&mut self, image: &mut Image) -> Result<bool, String> {
        if state().0.lock().over {
            // They know: it was them, or their screen was locked.
            return Err(CANCELLED.into());
        }
        if !self.0.take() {
            return Ok(false);
        }
        std::mem::swap(&mut state().0.lock().image, image);
        Ok(true)
    }
}

impl Drop for Shown {
    fn drop(&mut self) {
        self.0.show(false);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Pretend;
    impl Phone for Pretend {
        fn ask(&self) {
            std::thread::spawn(|| answered(true));
        }
        fn show(&self, _: bool) {}
        fn take(&self) -> bool {
            // Two pixels, and a gap behind them.
            picture(2, 1, 12, &[1, 2, 3, 255, 4, 5, 6, 255, 0, 0, 0, 0]);
            true
        }
        fn stop(&self) {}
    }

    #[test]
    fn shows_what_java_gives() {
        attach(Pretend);
        let mut allowed = ask().unwrap();
        let (mut screen, mut image) = (allowed.open().unwrap(), Image::default());
        assert!(screen.grab(&mut image).unwrap());
        assert_eq!((image.width, image.height, &image.bgra[..]), (2, 1, &[3, 2, 1, 255, 6, 5, 4, 255][..]));
        picture(9, 9, 36, &[0; 5]); // too little is no harm
        over();
        assert_eq!(screen.grab(&mut image).unwrap_err(), CANCELLED);
        // It can be shared again afterwards.
        assert!(ask().unwrap().open().unwrap().grab(&mut image).unwrap());
    }
}
