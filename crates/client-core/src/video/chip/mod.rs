//! H.264 made by the graphics card, which leaves the processor to the game. Drivers differ a lot, so it has
//! to prove itself first: what it makes must be readable by our own decoder. If anything is wrong, the
//! processor does it, as it does where there is no such card.

#[cfg(target_os = "macos")]
#[path = "mac.rs"]
mod system;
#[cfg(windows)]
#[path = "windows.rs"]
mod system;
#[cfg(target_os = "android")]
#[path = "android.rs"]
mod system;

#[cfg(windows)]
pub use system::{blank_type, made};

use std::sync::atomic::{AtomicU8, Ordering};

/// One picture in planes without gaps; the colours have half of the width and height.
#[derive(Clone, Copy)]
pub struct Planes<'a> {
    pub size: (usize, usize),
    pub y: &'a [u8],
    pub u: &'a [u8],
    pub v: &'a [u8],
}

impl Planes<'_> {
    /// Writes it as NV12, which all of them take: the brightness, then both colours in turn.
    #[allow(dead_code)] // not every system needs it
    pub fn nv12(&self, y: &mut [u8], y_row: usize, uv: &mut [u8], uv_row: usize) {
        let width = self.size.0;
        for (to, from) in y.chunks_mut(y_row).zip(self.y.chunks_exact(width)) {
            to[..width].copy_from_slice(from);
        }
        let colours = self.u.chunks_exact(width / 2).zip(self.v.chunks_exact(width / 2));
        for (to, (u, v)) in uv.chunks_mut(uv_row).zip(colours) {
            for (to, (u, v)) in to.as_chunks_mut::<2>().0.iter_mut().zip(u.iter().zip(v)) {
                *to = [*u, *v];
            }
        }
    }
}

/// A picture in the form with start codes, and whether it needs none before it.
pub type Coded = (Vec<u8>, bool);

pub trait Chip {
    /// At once, not after the next pictures. `None` if it left this one out to keep to the rate.
    fn encode(&mut self, picture: Planes, ms: u64, key: bool, kbps: u32) -> Result<Option<Coded>, String>;
}

/// Smaller ones are no work, and some cards don't take them.
const MIN_SIDE: usize = 256;

const UNKNOWN: u8 = 0;
const GOOD: u8 = 1;
const BAD: u8 = 2;
/// What we know of it since the app was started.
static CARD: AtomicU8 = AtomicU8::new(UNKNOWN);

/// It failed, so don't ask it again.
pub fn give_up(why: &str) {
    tracing::warn!("the processor makes the video, not the graphics card: {why}");
    CARD.store(BAD, Ordering::Relaxed);
}

/// `None` if the processor has to do it.
pub fn open(size: (usize, usize), kbps: u32, fps: u32) -> Option<Box<dyn Chip>> {
    if size.0.min(size.1) < MIN_SIDE || CARD.load(Ordering::Relaxed) == BAD {
        return None;
    }
    let mut chip = match system::open(size, kbps, fps) {
        Ok(c) => c,
        Err(e) => {
            give_up(&e);
            return None;
        }
    };
    if CARD.load(Ordering::Relaxed) == UNKNOWN {
        if let Err(e) = trial(chip.as_mut(), size, kbps) {
            give_up(&e);
            return None;
        }
        CARD.store(GOOD, Ordering::Relaxed);
        tracing::info!("the graphics card makes the video");
    }
    Some(chip)
}

/// How much time the trial takes on the clock of the pictures.
pub const TRIAL_MS: u64 = 1000;

/// Some pictures that move, which have to come out as they went in.
fn trial(chip: &mut dyn Chip, size: (usize, usize), kbps: u32) -> Result<(), String> {
    use openh264::formats::YUVSource;
    let mut decoder = openh264::decoder::Decoder::new().map_err(|e| e.to_string())?;
    let (width, height) = size;
    let mut seen = 0;
    for n in 0..4 {
        let y: Vec<u8> = (0..width * height).map(|i| 40 + (((i % width + n * 8) / 32 + i / width / 32) % 5 * 40) as u8).collect();
        let half = width / 2;
        let colour = |by: usize| -> Vec<u8> { (0..half * (height / 2)).map(|i| 90 + ((i % half / by + i / half / by) % 3 * 35) as u8).collect() };
        let (u, v) = (colour(40), colour(64));
        let Some((picture, key)) = chip.encode(Planes { size, y: &y, u: &u, v: &v }, n as u64 * 67, n == 0, kbps)? else { continue };
        if key != (seen == 0) {
            return Err(format!("picture {n} of the trial: whole is {key}"));
        }
        let decoded = decoder.decode(&picture).map_err(|e| format!("the trial can't be read: {e}"))?.ok_or("the trial shows nothing")?;
        if decoded.dimensions() != size {
            return Err(format!("the trial has the size {:?}", decoded.dimensions()));
        }
        let off = |want: &[u8], got: &[u8], width: usize, row: usize| {
            let sum: u64 = want.chunks_exact(width).zip(got.chunks(row)).flat_map(|(w, g)| w.iter().zip(g)).map(|(w, g)| u64::from(w.abs_diff(*g))).sum();
            sum / want.len() as u64
        };
        let (y_row, u_row, v_row) = decoded.strides();
        let worst = off(&y, decoded.y(), width, y_row).max(off(&u, decoded.u(), half, u_row)).max(off(&v, decoded.v(), half, v_row));
        if worst > 14 {
            return Err(format!("the trial looks different by {worst}"));
        }
        seen += 1;
    }
    if seen < 2 { Err(format!("only {seen} pictures of the trial")) } else { Ok(()) }
}

/// Puts start codes in place of the lengths that some encoders write.
#[allow(dead_code)] // not every system needs it
fn with_start_codes(mut data: &[u8], length: usize, to: &mut Vec<u8>) -> Result<(), String> {
    while !data.is_empty() {
        let (len, rest) = data.split_at_checked(length).ok_or("a picture was cut off")?;
        let len = len.iter().fold(0usize, |n, b| n << 8 | usize::from(*b));
        let (unit, rest) = rest.split_at_checked(len).ok_or("a picture was cut off")?;
        to.extend_from_slice(&[0, 0, 0, 1]);
        to.extend_from_slice(unit);
        data = rest;
    }
    Ok(())
}

#[cfg(not(any(windows, target_os = "macos", target_os = "android")))]
mod system {
    pub fn open(_: (usize, usize), _: u32, _: u32) -> Result<Box<dyn super::Chip>, String> {
        Err("not on this system".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lengths_become_start_codes() {
        let mut to = vec![9];
        with_start_codes(&[0, 0, 0, 2, 7, 8, 0, 0, 0, 1, 5], 4, &mut to).unwrap();
        assert_eq!(to, [9, 0, 0, 0, 1, 7, 8, 0, 0, 0, 1, 5]);
        assert!(with_start_codes(&[0, 0, 0, 9, 1], 4, &mut to).is_err());
        assert!(with_start_codes(&[0, 0], 4, &mut to).is_err());
    }

    #[test]
    fn colours_take_turns() {
        let p = Planes { size: (4, 2), y: &[1, 2, 3, 4, 5, 6, 7, 8], u: &[10, 11], v: &[20, 21] };
        let (mut y, mut uv) = ([0; 12], [0; 6]);
        p.nv12(&mut y, 6, &mut uv, 6);
        assert_eq!(y, [1, 2, 3, 4, 0, 0, 5, 6, 7, 8, 0, 0]);
        assert_eq!(uv, [10, 20, 11, 21, 0, 0]);
    }

    /// One that makes the wrong picture is not trusted.
    #[test]
    fn a_broken_card_is_found_out() {
        struct Broken(openh264::encoder::Encoder);
        impl Chip for Broken {
            fn encode(&mut self, p: Planes, _: u64, _: bool, _: u32) -> Result<Option<Coded>, String> {
                let grey = vec![128; p.y.len()];
                let yuv = openh264::formats::YUVSlices::new((&grey, p.u, p.v), p.size, (p.size.0, p.size.0 / 2, p.size.0 / 2));
                let bits = self.0.encode(&yuv).map_err(|e| e.to_string())?;
                Ok(Some((bits.to_vec(), matches!(bits.frame_type(), openh264::encoder::FrameType::IDR))))
            }
        }
        let e = trial(&mut Broken(openh264::encoder::Encoder::new().unwrap()), (320, 256), 1000).unwrap_err();
        assert!(e.contains("looks different"), "{e}");
    }
}
