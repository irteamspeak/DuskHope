//! MediaCodec, which phones have a chip for.

use std::time::{Duration, Instant};

use ndk::media::{
    media_codec::{DequeuedInputBufferResult, DequeuedOutputBufferInfoResult, MediaCodec, MediaCodecDirection},
    media_format::MediaFormat,
};

use super::{Chip, Coded, Planes};

/// Brightness, then both colours in turn.
const NV12: i32 = 21;
const CONSTANT_RATE: i32 = 2;
const BASELINE: i32 = 1;
const CONSTRAINED_BASELINE: i32 = 1 << 16;

const WHOLE: u32 = 1;
const HEADER: u32 = 2;

const PATIENCE: Duration = Duration::from_millis(500);

fn text(e: ndk::media_error::MediaError) -> String {
    e.to_string()
}

pub fn open(size: (usize, usize), kbps: u32, fps: u32) -> Result<Box<dyn Chip>, String> {
    // Phones leave gaps in their memory for other sizes, and only tell Java about them. The screen comes in
    // such a size.
    if size.0 % 16 != 0 || size.1 % 16 != 0 {
        return Err("not a size for the chip".into());
    }
    let mut why = String::new();
    for profile in [Some(CONSTRAINED_BASELINE), Some(BASELINE), None] {
        // One that refused can't be used again.
        let codec = MediaCodec::from_encoder_type("video/avc").ok_or("no encoder")?;
        let mut f = MediaFormat::new();
        f.set_str("mime", "video/avc");
        f.set_i32("width", size.0 as i32);
        f.set_i32("height", size.1 as i32);
        f.set_i32("color-format", NV12);
        f.set_i32("bitrate", kbps as i32 * 1000);
        f.set_i32("bitrate-mode", CONSTANT_RATE);
        f.set_i32("frame-rate", fps as i32);
        // Whole pictures come when a viewer needs one.
        f.set_i32("i-frame-interval", 3600);
        f.set_i32("max-bframes", 0);
        f.set_i32("latency", 1);
        f.set_i32("priority", 0);
        if let Some(p) = profile {
            f.set_i32("profile", p);
        }
        match codec.configure(&f, None, MediaCodecDirection::Encoder).and_then(|()| codec.start()) {
            Ok(()) => return Ok(Box::new(Encoder { codec, kbps, header: Vec::new() })),
            Err(e) => why = text(e),
        }
    }
    Err(why)
}

struct Encoder {
    codec: MediaCodec,
    kbps: u32,
    /// Describes the video. It comes once, but is needed before each whole picture.
    header: Vec<u8>,
}

impl Encoder {
    fn tell(&self, what: &str, value: i32) -> Result<(), String> {
        let mut f = MediaFormat::new();
        f.set_i32(what, value);
        self.codec.set_parameters(f).map_err(text)
    }
}

impl Chip for Encoder {
    fn encode(&mut self, picture: Planes, ms: u64, key: bool, kbps: u32) -> Result<Option<Coded>, String> {
        if self.kbps != kbps {
            self.tell("video-bitrate", kbps as i32 * 1000)?;
            self.kbps = kbps;
        }
        if key {
            self.tell("request-sync", 0)?;
        }
        let (width, height) = picture.size;
        let (bright, len) = (width * height, width * height * 3 / 2);
        match self.codec.dequeue_input_buffer(PATIENCE).map_err(text)? {
            DequeuedInputBufferResult::Buffer(mut buffer) => {
                let to = buffer.buffer_mut().get_mut(..len).ok_or("its memory is too small")?;
                to.fill(std::mem::MaybeUninit::new(0));
                // SAFETY: all of it was just set.
                let to = unsafe { std::slice::from_raw_parts_mut(to.as_mut_ptr().cast::<u8>(), len) };
                let (y, uv) = to.split_at_mut(bright);
                picture.nv12(y, width, uv, width);
                self.codec.queue_input_buffer(buffer, 0, len, ms * 1000, 0).map_err(text)?;
            }
            DequeuedInputBufferResult::TryAgainLater => return Err("it takes no pictures".into()),
        }
        let end = Instant::now() + PATIENCE;
        loop {
            let left = end.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err("it is too slow".into());
            }
            let DequeuedOutputBufferInfoResult::Buffer(buffer) = self.codec.dequeue_output_buffer(left).map_err(text)? else { continue };
            let info = *buffer.info();
            let (from, len) = (info.offset().max(0) as usize, info.size().max(0) as usize);
            let data = buffer.buffer().get(from..from + len).ok_or("a picture was cut off")?.to_vec();
            self.codec.release_output_buffer(buffer, false).map_err(text)?;
            if info.flags() & HEADER != 0 {
                self.header = data;
                continue;
            }
            let whole = info.flags() & WHOLE != 0;
            let described = data.windows(4).any(|w| w[..3] == [0, 0, 1] && w[3] & 0x1f == 7);
            let data = if whole && !described { [&self.header[..], &data].concat() } else { data };
            return Ok(Some((data, whole)));
        }
    }
}

impl Drop for Encoder {
    fn drop(&mut self) {
        let _ = self.codec.stop();
    }
}
