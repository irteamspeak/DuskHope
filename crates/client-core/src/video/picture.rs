//! Pictures: making them smaller, and H.264.

use openh264::{
    decoder::Decoder as H264Decoder,
    formats::YUVSource,
};

/// What came from somebody else, ready to be shown.
#[derive(Clone, Default)]
pub struct Frame {
    pub width: usize,
    pub height: usize,
    pub rgba: Vec<u8>,
}

pub struct Decoder(H264Decoder);

impl Decoder {
    /// Larger ones may not fit into the memory of the graphics card.
    const MAX_SIDE: usize = 4096;

    pub fn new() -> Result<Self, String> {
        Ok(Self(H264Decoder::new().map_err(|e| e.to_string())?))
    }

    /// `wanted` is false for a picture that would be replaced at once: the next ones build on it, but nobody
    /// gets to see it.
    pub fn decode(&mut self, picture: &[u8], wanted: bool) -> Result<Option<Frame>, String> {
        let Some(yuv) = self.0.decode(picture).map_err(|e| e.to_string())? else { return Ok(None) };
        let (width, height) = yuv.dimensions();
        if width == 0 || height == 0 || width.max(height) > Self::MAX_SIDE {
            return Err(format!("a picture of {width}x{height}"));
        }
        if !wanted {
            return Ok(None);
        }
        let mut rgba = vec![0; width * height * 4];
        yuv.write_rgba8(&mut rgba);
        Ok(Some(Frame { width, height, rgba }))
    }
}

pub use sending::*;

mod sending {
    use openh264::{
        encoder::{BitRate, Complexity, Encoder as H264Encoder, EncoderConfig, FrameRate, FrameType, QpRange, RateControlMode, UsageType},
        formats::{BgraSliceU8, YUVBuffer, YUVSource},
        OpenH264API, Timestamp,
    };
    use openh264_sys2::{SBitrateInfo, ENCODER_OPTION_BITRATE, SPATIAL_LAYER_ALL};

    use crate::video::chip::{self, Chip, Planes, TRIAL_MS};

    /// A picture in the order blue, green, red, nothing.
    #[derive(Default)]
    pub struct Image {
        pub width: usize,
        pub height: usize,
        pub bgra: Vec<u8>,
    }

    impl Image {
        pub fn resize(&mut self, width: usize, height: usize) {
            (self.width, self.height) = (width, height);
            self.bgra.resize(width * height * 4, 255);
        }
    }

    const MAX_PIXELS: f64 = 1920.0 * 1080.0;
    const MAX_SIDE: f64 = 2560.0;

    /// As large as we send it. H.264 needs even numbers.
    pub fn fit(width: usize, height: usize) -> (usize, usize) {
        let (w, h) = (width as f64, height as f64);
        let scale = (MAX_PIXELS / (w * h)).sqrt().min(MAX_SIDE / w.max(h)).min(1.0);
        let side = |n: f64| ((n * scale).round() as usize & !1).max(16);
        (side(w), side(h))
    }

    /// For each place in the smaller row, where to begin in the larger one, and how much each counts there. The
    /// weights add up to 256.
    fn weights(from: usize, to: usize) -> Vec<(usize, Vec<u32>)> {
        let ratio = from as f64 / to as f64;
        (0..to)
            .map(|i| {
                let (start, end) = (i as f64 * ratio, ((i + 1) as f64 * ratio).min(from as f64));
                let first = (start as usize).min(from - 1);
                let last = (end.ceil() as usize).clamp(first + 1, from);
                let mut w: Vec<u32> = (first..last)
                    .map(|p| (((end.min(p as f64 + 1.0) - start.max(p as f64)).max(0.0) / (end - start)) * 256.0).round() as u32)
                    .collect();
                let rest = 256 - w.iter().sum::<u32>() as i32;
                let most = (0..w.len()).max_by_key(|&k| w[k]).unwrap_or(0);
                w[most] = (w[most] as i32 + rest) as u32;
                (first, w)
            })
            .collect()
    }

    /// To be shown here, and no larger than `most`.
    pub fn small(from: &Image, most: (usize, usize)) -> super::Frame {
        let (w, h) = (from.width.max(1) as f64, from.height.max(1) as f64);
        let scale = (most.0 as f64 / w).min(most.1 as f64 / h).min(1.0);
        let mut to = Image::default();
        to.resize(((w * scale) as usize).max(1), ((h * scale) as usize).max(1));
        if !from.bgra.is_empty() {
            shrink(from, &mut to);
        }
        let mut rgba = to.bgra;
        for p in rgba.as_chunks_mut::<4>().0 {
            p.swap(0, 2);
            p[3] = 255;
        }
        super::Frame { width: to.width, height: to.height, rgba }
    }

    /// Every pixel becomes the average of those it covers, so that small text stays readable.
    pub fn shrink(from: &Image, to: &mut Image) {
        let (across, down) = (weights(from.width, to.width), weights(from.height, to.height));
        let (row, out_row) = (from.width * 4, to.width * 4);
        let threads = 4;
        let part = to.height.div_ceil(threads);
        std::thread::scope(|s| {
            for (rows, out) in down.chunks(part).zip(to.bgra.chunks_mut(part * out_row)) {
                let across = &across;
                s.spawn(move || {
                    let mut sum = vec![0u32; row];
                    for ((first, w), out) in rows.iter().zip(out.chunks_exact_mut(out_row)) {
                        sum.fill(0);
                        for (k, w) in w.iter().enumerate() {
                            let src = &from.bgra[(first + k) * row..][..row];
                            for (s, p) in sum.iter_mut().zip(src) {
                                *s += u32::from(*p) * w;
                            }
                        }
                        for ((first, w), out) in across.iter().zip(out.as_chunks_mut::<4>().0.iter_mut()) {
                            for (c, o) in out.iter_mut().enumerate() {
                                let v: u32 = w.iter().enumerate().map(|(k, w)| sum[(first + k) * 4 + c] * w).sum();
                                *o = (v >> 16) as u8;
                            }
                        }
                    }
                });
            }
        });
    }

    pub struct Encoder {
        maker: Maker,
        /// The graphics card may be asked.
        card: bool,
        yuv: YUVBuffer,
        small: Image,
        size: (usize, usize),
        kbps: u32,
        fps: u32,
        wants_key: bool,
    }

    enum Maker {
        Card(Box<dyn Chip>),
        Processor(Box<Processor>),
    }

    /// Without a graphics card that can do it.
    struct Processor {
        h264: H264Encoder,
        kbps: u32,
    }

    impl Processor {
        fn new(kbps: u32, fps: u32) -> Result<Self, String> {
            let threads = std::thread::available_parallelism().map_or(1, |n| (n.get() / 2).clamp(1, 4)) as u16;
            let config = EncoderConfig::new()
                .bitrate(BitRate::from_bps(kbps * 1000))
                .max_frame_rate(FrameRate::from_hz(fps as f32))
                .usage_type(UsageType::ScreenContentRealTime)
                .rate_control_mode(RateControlMode::Bitrate)
                // Without this, the bitrate is not kept.
                .skip_frames(true)
                // Below, it only costs; above, text can't be read.
                .qp(QpRange::new(20, 42))
                .complexity(Complexity::Low)
                .num_threads(threads)
                // Not for screens.
                .adaptive_quantization(false)
                .background_detection(false);
            let h264 = H264Encoder::with_api_config(OpenH264API::from_source(), config).map_err(|e| e.to_string())?;
            Ok(Self { h264, kbps })
        }

        fn encode(&mut self, yuv: &YUVBuffer, ms: u64, key: bool, kbps: u32) -> Result<Option<(Vec<u8>, bool)>, String> {
            if kbps != self.kbps {
                self.kbps = kbps;
                let mut to = SBitrateInfo { iLayer: SPATIAL_LAYER_ALL, iBitrate: kbps as i32 * 1000 };
                // SAFETY: this option takes a pointer to such a value, and only reads it.
                let failed = unsafe { self.h264.raw_api().set_option(ENCODER_OPTION_BITRATE, std::ptr::from_mut(&mut to).cast()) };
                // For a small picture there is a most that H.264 allows; then it stays as it was.
                if failed != 0 {
                    tracing::debug!("the encoder does not take {kbps} kbit/s: {failed}");
                }
            }
            if key {
                self.h264.force_intra_frame();
            }
            let bits = self.h264.encode_at(yuv, Timestamp::from_millis(ms)).map_err(|e| e.to_string())?;
            let (picture, key) = (bits.to_vec(), matches!(bits.frame_type(), FrameType::IDR));
            Ok((!picture.is_empty()).then_some((picture, key)))
        }
    }

    impl Encoder {
        /// `card` if the graphics card may do it.
        pub fn new(kbps: u32, fps: u32, card: bool) -> Result<Self, String> {
            let maker = Maker::Processor(Processor::new(kbps, fps)?.into());
            Ok(Self { maker, card, yuv: YUVBuffer::new(16, 16), small: Image::default(), size: (16, 16), kbps, fps, wants_key: true })
        }

        pub fn set_kbps(&mut self, kbps: u32) {
            self.kbps = kbps;
        }

        /// The next picture will need none before it.
        pub fn want_key(&mut self) {
            self.wants_key = true;
        }

        /// The picture, and whether it needs none before it. `None` if it would be too much now; the next one
        /// brings what is missing.
        pub fn encode(&mut self, image: &Image, ms: u64) -> Result<Option<(Vec<u8>, bool)>, String> {
            let size = fit(image.width, image.height);
            if size != self.size {
                (self.yuv, self.size, self.wants_key) = (YUVBuffer::new(size.0, size.1), size, true);
                let card = self.card.then(|| chip::open(size, self.kbps, self.fps)).flatten();
                match (card, &self.maker) {
                    (Some(c), _) => self.maker = Maker::Card(c),
                    (None, Maker::Card(_)) => self.maker = Maker::Processor(Processor::new(self.kbps, self.fps)?.into()),
                    (None, Maker::Processor(_)) => {}
                }
            }
            let bgra = if size == (image.width, image.height) {
                &image.bgra
            } else {
                self.small.resize(size.0, size.1);
                shrink(image, &mut self.small);
                &self.small.bgra
            };
            self.yuv.read_bgra8(BgraSliceU8::new(bgra, size));
            if let Maker::Card(c) = &mut self.maker {
                let planes = Planes { size, y: self.yuv.y(), u: self.yuv.u(), v: self.yuv.v() };
                match c.encode(planes, TRIAL_MS + ms, self.wants_key, self.kbps) {
                    Ok(made) => return Ok(self.made(made)),
                    Err(e) => {
                        chip::give_up(&e);
                        (self.maker, self.wants_key) = (Maker::Processor(Processor::new(self.kbps, self.fps)?.into()), true);
                    }
                }
            }
            let Maker::Processor(p) = &mut self.maker else { return Ok(None) };
            let made = p.encode(&self.yuv, ms, self.wants_key, self.kbps)?;
            Ok(self.made(made))
        }

        fn made(&mut self, picture: Option<(Vec<u8>, bool)>) -> Option<(Vec<u8>, bool)> {
            self.wants_key &= !picture.as_ref().is_some_and(|(_, key)| *key);
            picture
        }

        /// Whether the graphics card does it.
        #[cfg(test)]
        pub fn on_card(&self) -> bool {
            matches!(self.maker, Maker::Card(_))
        }
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// Black writing on white, more or less.
    pub fn page(width: usize, height: usize, line: usize) -> Image {
        let mut i = Image::default();
        i.resize(width, height);
        for (at, p) in i.bgra.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let (x, y) = (at % width, at / width + line * 18);
            let glyph = (y / 18 * 7919 + x / 8 * 104_729) % 31;
            let ink = y % 18 < 12 && x % 8 < 7 && (glyph * 2_654_435_761) >> ((x % 8 * 3 + y % 18 * 5) % 29) & 3 == 0;
            p[..3].fill(if ink { 30 } else { 250 });
        }
        i
    }

    fn error(a: &Image, b: &Frame) -> f64 {
        assert_eq!((a.width, a.height), (b.width, b.height));
        let sum: u64 = a.bgra.as_chunks::<4>().0.iter().zip(b.rgba.as_chunks::<4>().0.iter()).map(|(a, b)| u64::from(a[0].abs_diff(b[2])) + u64::from(a[2].abs_diff(b[0]))).sum();
        sum as f64 / (a.width * a.height * 2) as f64
    }

    #[test]
    fn sizes_are_even_and_not_too_large() {
        assert_eq!(fit(1920, 1080), (1920, 1080));
        assert_eq!(fit(3840, 2160), (1920, 1080));
        assert_eq!(fit(1367, 769), (1366, 768));
        assert_eq!(fit(1080, 1920), (1080, 1920));
        assert_eq!(fit(3, 900), (16, 900));
        let (w, h) = fit(5120, 1440);
        assert!(w <= 2560 && w * h <= 1920 * 1080 && w % 2 == 0 && h % 2 == 0, "{w}x{h}");
    }

    #[test]
    fn previews_keep_their_shape() {
        let mut i = Image::default();
        for (from, to) in [((2560, 1440), (480, 270)), ((1080, 1920), (151, 270)), ((100, 50), (100, 50)), ((5000, 3), (480, 1)), ((1, 1), (1, 1))] {
            i.resize(from.0, from.1);
            i.bgra.as_chunks_mut::<4>().0.fill([10, 20, 30, 0]);
            let f = small(&i, (480, 270));
            assert_eq!((f.width, f.height), to);
            assert_eq!((f.rgba.len(), &f.rgba[..4]), (to.0 * to.1 * 4, &[30, 20, 10, 255][..]));
        }
    }

    #[test]
    fn smaller_pictures_are_averages() {
        let (mut from, mut to) = (Image::default(), Image::default());
        from.resize(8, 8);
        for (i, p) in from.bgra.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            p[..3].copy_from_slice(&[if i % 2 == 0 { 0 } else { 200 }, 77, (i / 8 * 30) as u8]);
        }
        to.resize(4, 4);
        shrink(&from, &mut to);
        for (i, p) in to.bgra.as_chunks::<4>().0.iter().enumerate() {
            assert_eq!(p[..3], [100, 77, (i / 4 * 60 + 15) as u8]);
        }
        // Whatever the ratio, one colour stays that colour.
        from.resize(1367, 769);
        from.bgra.fill(203);
        to.resize(1000, 562);
        shrink(&from, &mut to);
        assert!(to.bgra.iter().all(|b| b.abs_diff(203) <= 1));
    }

    #[test]
    fn small_windows_work_at_any_rate() {
        let mut e = Encoder::new(4000, 15, false).unwrap();
        for (i, (w, h)) in [(1280, 720), (16, 16), (100, 40), (40, 300), (1920, 1080), (17, 19)].into_iter().enumerate() {
            e.set_kbps(3000 + i as u32 * 1000);
            let (picture, key) = e.encode(&page(w, h, 0), i as u64 * 500).unwrap().unwrap();
            assert!(key);
            let f = Decoder::new().unwrap().decode(&picture, true).unwrap().unwrap();
            assert_eq!((f.width, f.height), (w & !1, h & !1));
        }
    }

    #[test]
    fn what_is_encoded_can_be_seen() {
        let (mut e, mut d) = (Encoder::new(4000, 15, false).unwrap(), Decoder::new().unwrap());
        let mut seen = None;
        let mut keys = Vec::new();
        for n in 0..40 {
            if n == 20 {
                e.want_key();
                e.set_kbps(2000);
            }
            let image = page(960, 540, n / 10);
            if let Some((picture, key)) = e.encode(&image, n as u64 * 67).unwrap() {
                if key {
                    keys.push(n);
                }
                if let Some(f) = d.decode(&picture, true).unwrap() {
                    seen = Some(error(&image, &f));
                }
            }
        }
        assert!(seen.unwrap() < 12.0, "{seen:?}");
        assert!(keys[0] == 0 && keys.iter().any(|k| (20..25).contains(k)), "{keys:?}");
        // Somebody who comes later starts with a whole one. A new size makes one too.
        let mut late = Decoder::new().unwrap();
        let image = page(640, 480, 0);
        let (picture, key) = (40..60).find_map(|n| e.encode(&image, n * 67).unwrap()).unwrap();
        assert!(key);
        assert!(error(&image, &late.decode(&picture, true).unwrap().unwrap()) < 20.0);
        assert!(d.decode(&picture, false).unwrap().is_none());
    }

    #[test]
    fn nonsense_is_no_picture() {
        let mut d = Decoder::new().unwrap();
        for len in [1, 5, 100, 5000] {
            let junk: Vec<u8> = (0..len).map(|i: u32| (i.wrapping_mul(2_654_435_761) >> 13) as u8).collect();
            assert!(!matches!(d.decode(&junk, true), Ok(Some(_))));
        }
        let (mut e, image) = (Encoder::new(4000, 15, false).unwrap(), page(640, 480, 0));
        let (mut picture, _) = e.encode(&image, 0).unwrap().unwrap();
        for i in (40..picture.len()).step_by(37) {
            picture[i] ^= 0x5a;
        }
        let _ = d.decode(&picture, true); // whatever it makes of it, it lives on
    }

    /// What the graphics card of this computer makes, next to what the processor does:
    /// `cargo test --release -p duskhope-client-core card_or_processor -- --ignored --nocapture`
    #[test]
    #[ignore = "needs a graphics card that makes H.264"]
    fn card_or_processor() {
        for kbps in [4000, 1000] {
            for card in [false, true] {
                let (mut e, mut d) = (Encoder::new(kbps, 15, card).unwrap(), Decoder::new().unwrap());
                let (mut bytes, mut made, mut whole, mut took, mut off) = (0, 0, 0, std::time::Duration::ZERO, 0.0);
                for n in 0..90 {
                    let image = page(1920, 1080, n / 5);
                    if n == 45 {
                        e.want_key();
                    }
                    let start = std::time::Instant::now();
                    let coded = e.encode(&image, n as u64 * 67).unwrap();
                    if n > 0 {
                        took += start.elapsed();
                    }
                    let Some((picture, key)) = coded else { continue };
                    (bytes, made, whole) = (bytes + picture.len(), made + 1, whole + u32::from(key));
                    if let Some(f) = d.decode(&picture, true).unwrap() {
                        off = error(&image, &f);
                    }
                }
                assert_eq!(e.on_card(), card, "no graphics card");
                println!("{kbps} kbit/s, card: {card}: {made} pictures ({whole} whole), {} kbit/s, {:?} each, off by {off:.1}", bytes * 8 / 6000, took / 89);
                assert!(!card || made > 40 && whole == 2 && off < 25.0);
            }
        }
    }
}
