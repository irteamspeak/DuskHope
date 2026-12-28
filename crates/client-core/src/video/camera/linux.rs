//! Cameras on Linux, with V4L2.

use std::{
    fs::{File, OpenOptions},
    io::{Error, ErrorKind},
    os::{fd::AsRawFd, unix::fs::OpenOptionsExt},
    time::Instant,
};

use zune_jpeg::{
    zune_core::{bytestream::ZCursor, colorspace::ColorSpace, options::DecoderOptions},
    JpegDecoder,
};

use super::{failed, BUSY, PATIENCE, UNPLUGGED};
use crate::video::{
    picture::Image,
    screen::{Capture, Source, SourceKind},
};

const CAPTURE: u32 = 1;
const MAPPED: u32 = 1;
const STREAMS: u32 = 0x0400_0000;
const DAMAGED: u32 = 0x40;
const MJPG: u32 = u32::from_le_bytes(*b"MJPG");
const JPEG: u32 = u32::from_le_bytes(*b"JPEG");
const YUYV: u32 = u32::from_le_bytes(*b"YUYV");
/// The best first: USB 2 has no room for large pictures that are not compressed.
const FORMATS: [u32; 3] = [MJPG, JPEG, YUYV];
const SIZE: (u32, u32) = (1280, 720);
const FPS: u32 = 30;
/// Far more than any camera has.
const MAX_SIDE: usize = 8192;

// As in linux/videodev2.h.

#[repr(C)]
#[derive(Default)]
struct Capability {
    driver: [u8; 16],
    card: [u8; 32],
    bus: [u8; 32],
    version: u32,
    all: u32,
    here: u32,
    reserved: [u32; 3],
}

#[repr(C)]
#[derive(Default)]
struct Described {
    index: u32,
    kind: u32,
    flags: u32,
    description: [u8; 32],
    format: u32,
    code: u32,
    reserved: [u32; 3],
}

#[repr(C, align(8))]
struct Format {
    kind: u32,
    gap: u32,
    width: u32,
    height: u32,
    format: u32,
    field: u32,
    row: u32,
    size: u32,
    rest: [u32; 44],
}

#[repr(C)]
struct Parameters {
    kind: u32,
    capability: u32,
    mode: u32,
    /// Seconds for each picture, as a fraction.
    time: (u32, u32),
    rest: [u32; 46],
}

#[repr(C)]
#[derive(Default)]
struct Request {
    count: u32,
    kind: u32,
    memory: u32,
    capabilities: u32,
    flags: u32,
}

#[repr(C)]
struct Buffer {
    index: u32,
    kind: u32,
    used: u32,
    flags: u32,
    field: u32,
    time: libc::timeval,
    code: [u32; 4],
    sequence: u32,
    memory: u32,
    /// A union with a pointer.
    offset: libc::c_ulong,
    length: u32,
    reserved: [u32; 2],
}

#[cfg(target_pointer_width = "64")]
const _: () = {
    assert!(size_of::<Capability>() == 104 && size_of::<Described>() == 64 && size_of::<Format>() == 208);
    assert!(size_of::<Parameters>() == 204 && size_of::<Request>() == 20 && size_of::<Buffer>() == 88);
};

const WRITE: u32 = 1;
const READ: u32 = 2;
const BOTH: u32 = 3;

struct Device(File);

impl Device {
    fn open(id: u64) -> std::io::Result<Self> {
        OpenOptions::new().read(true).write(true).custom_flags(libc::O_NONBLOCK | libc::O_CLOEXEC).open(format!("/dev/video{id}")).map(Self)
    }

    fn call<T>(&self, way: u32, number: u32, with: &mut T) -> std::io::Result<()> {
        let request = way << 30 | (size_of::<T>() as u32) << 16 | u32::from(b'V') << 8 | number;
        loop {
            // SAFETY: the number tells the driver how large it is, and each of ours is laid out as the driver has it.
            if unsafe { libc::ioctl(self.0.as_raw_fd(), request as _, std::ptr::from_mut(with)) } == 0 {
                return Ok(());
            }
            let e = Error::last_os_error();
            if e.kind() != ErrorKind::Interrupted {
                return Err(e);
            }
        }
    }

    /// Its name, if it is a camera. Others in the same place tell about the pictures, or take them.
    fn name(&self) -> Option<String> {
        let mut c = Capability::default();
        self.call(READ, 0, &mut c).ok()?;
        if c.here & CAPTURE == 0 || c.here & STREAMS == 0 {
            return None;
        }
        let name = c.card.split(|b| *b == 0).next().unwrap_or_default();
        Some(short(&String::from_utf8_lossy(name)))
    }

    /// The best that both sides know.
    fn format(&self) -> Option<u32> {
        let known: Vec<u32> = (0..64)
            .map_while(|index| {
                let mut d = Described { index, kind: CAPTURE, ..Default::default() };
                self.call(BOTH, 2, &mut d).ok().map(|()| d.format)
            })
            .collect();
        FORMATS.into_iter().find(|f| known.contains(f))
    }
}

/// Many say their name twice, as in "Camera: Camera".
fn short(name: &str) -> String {
    match name.split_once(": ") {
        Some((a, b)) if a.starts_with(b.trim()) => a.to_string(),
        _ => name.trim().to_string(),
    }
}

pub fn all() -> Vec<Source> {
    let mut ids: Vec<u64> = std::fs::read_dir("/dev")
        .into_iter()
        .flatten()
        .filter_map(|e| e.ok()?.file_name().to_str()?.strip_prefix("video")?.parse().ok())
        .collect();
    ids.sort_unstable();
    let camera = |id| {
        let device = Device::open(id).inspect_err(|e| tracing::warn!("camera {id}: {e}")).ok()?;
        device.format()?;
        Some(Source { kind: SourceKind::Camera, name: device.name()?, id })
    };
    ids.into_iter().filter_map(camera).collect()
}

pub fn ask() -> Result<(), String> {
    Ok(())
}

fn why(e: Error) -> String {
    match e.raw_os_error() {
        Some(libc::EBUSY) => BUSY.into(),
        Some(libc::ENODEV | libc::ENOENT | libc::ENXIO) => UNPLUGGED.into(),
        _ => failed(e),
    }
}

/// Memory that the camera writes to.
struct Mapped {
    at: *mut libc::c_void,
    len: usize,
}

// SAFETY: it belongs to no thread.
unsafe impl Send for Mapped {}

impl Drop for Mapped {
    fn drop(&mut self) {
        // SAFETY: nobody has it but us.
        unsafe { libc::munmap(self.at, self.len) };
    }
}

struct Camera {
    device: Device,
    buffers: Vec<Mapped>,
    format: u32,
    size: (usize, usize),
    row: usize,
    /// When the last picture came.
    came: Instant,
    seen: bool,
}

pub fn open(source: &Source) -> Result<Box<dyn Capture>, String> {
    let device = Device::open(source.id).map_err(why)?;
    let format = device.format().ok_or_else(|| failed("no format that we know"))?;
    let mut f = Format { kind: CAPTURE, gap: 0, width: SIZE.0, height: SIZE.1, format, field: 0, row: 0, size: 0, rest: [0; 44] };
    // It takes the nearest that it has.
    device.call(BOTH, 5, &mut f).map_err(why)?;
    let (width, height) = (f.width as usize, f.height as usize);
    if f.format != format || width == 0 || height == 0 || width.max(height) > MAX_SIDE {
        return Err(failed(format!("it has {width}×{height}, {:?}", f.format.to_le_bytes())));
    }
    // Some have only one speed, and don't know this.
    let _ = device.call(BOTH, 22, &mut Parameters { kind: CAPTURE, capability: 0, mode: 0, time: (1, FPS), rest: [0; 46] });

    let mut request = Request { count: 4, kind: CAPTURE, memory: MAPPED, ..Default::default() };
    device.call(BOTH, 8, &mut request).map_err(why)?;
    let mut camera = Camera { device, buffers: Vec::new(), format, size: (width, height), row: (f.row as usize).max(width * 2), came: Instant::now(), seen: false };
    for index in 0..request.count {
        let mut b = buffer(index);
        camera.device.call(BOTH, 9, &mut b).map_err(why)?;
        let len = b.length as usize;
        // SAFETY: a new mapping of what the driver says is there.
        let at = unsafe { libc::mmap(std::ptr::null_mut(), len, libc::PROT_READ, libc::MAP_SHARED, camera.device.0.as_raw_fd(), b.offset as _) };
        if at == libc::MAP_FAILED {
            return Err(failed(Error::last_os_error()));
        }
        camera.buffers.push(Mapped { at, len });
        camera.device.call(BOTH, 15, &mut b).map_err(why)?;
    }
    camera.device.call(WRITE, 18, &mut CAPTURE.cast_signed()).map_err(why)?;
    Ok(Box::new(camera))
}

fn buffer(index: u32) -> Buffer {
    let time = libc::timeval { tv_sec: 0, tv_usec: 0 };
    Buffer { index, kind: CAPTURE, used: 0, flags: 0, field: 0, time, code: [0; 4], sequence: 0, memory: MAPPED, offset: 0, length: 0, reserved: [0; 2] }
}

impl Camera {
    /// The next one that is ready.
    fn next(&self) -> Result<Option<Buffer>, String> {
        let mut b = buffer(0);
        match self.device.call(BOTH, 17, &mut b) {
            Ok(()) => Ok(Some(b)),
            Err(e) if e.kind() == ErrorKind::WouldBlock => Ok(None),
            Err(e) => Err(why(e)),
        }
    }

    /// Whether there was a good one.
    fn latest(&self, image: &mut Image) -> Result<bool, String> {
        let mut last = None;
        while let Some(b) = self.next()? {
            // Only the newest is worth the work.
            if let Some(mut old) = last.replace(b) {
                self.device.call(BOTH, 15, &mut old).map_err(why)?;
            }
        }
        let Some(mut b) = last else { return Ok(false) };
        let good = b.flags & DAMAGED == 0
            && self.buffers.get(b.index as usize).is_some_and(|m| {
                // SAFETY: the camera does not write to it until it gets it back.
                let data = unsafe { std::slice::from_raw_parts(m.at.cast::<u8>(), m.len.min(b.used as usize)) };
                if self.format == YUYV { yuyv(data, self.size, self.row, image) } else { jpeg(data, image) }
            });
        self.device.call(BOTH, 15, &mut b).map_err(why)?;
        Ok(good)
    }

    fn wait(&self) {
        let mut ready = libc::pollfd { fd: self.device.0.as_raw_fd(), events: libc::POLLIN, revents: 0 };
        // SAFETY: one of them, which is ours.
        unsafe { libc::poll(&mut ready, 1, 100) };
    }
}

impl Capture for Camera {
    fn grab(&mut self, image: &mut Image) -> Result<bool, String> {
        loop {
            if self.latest(image)? {
                (self.came, self.seen) = (Instant::now(), true);
                return Ok(true);
            }
            if self.came.elapsed() > PATIENCE {
                return Err(failed("no pictures"));
            }
            if self.seen {
                return Ok(false);
            }
            self.wait();
        }
    }
}

impl Drop for Camera {
    fn drop(&mut self) {
        let _ = self.device.call(WRITE, 19, &mut CAPTURE.cast_signed());
    }
}

/// False if it is damaged, which happens now and then.
fn jpeg(data: &[u8], image: &mut Image) -> bool {
    let options = DecoderOptions::default().set_max_width(MAX_SIDE).set_max_height(MAX_SIDE).jpeg_set_out_colorspace(ColorSpace::BGRA);
    let mut decoder = JpegDecoder::new_with_options(ZCursor::new(data), options);
    if let Err(e) = decoder.decode_headers() {
        tracing::debug!("camera: {e}");
        return false;
    }
    let Some((width, height)) = decoder.dimensions() else { return false };
    image.resize(width, height);
    decoder.decode_into(&mut image.bgra).inspect_err(|e| tracing::debug!("camera: {e}")).is_ok()
}

/// Two pixels in four bytes: each its own brightness, and one colour for both.
fn yuyv(data: &[u8], (width, height): (usize, usize), row: usize, image: &mut Image) -> bool {
    let width = width & !1;
    if width == 0 || height == 0 || data.len() < row * (height - 1) + width * 2 {
        return false;
    }
    image.resize(width, height);
    for (to, from) in image.bgra.chunks_exact_mut(width * 4).zip(data.chunks(row)) {
        for (to, from) in to.as_chunks_mut::<8>().0.iter_mut().zip(from.as_chunks::<4>().0) {
            let [y0, u, y1, v] = from.map(i32::from);
            let (u, v) = (u - 128, v - 128);
            for (to, y) in to.as_chunks_mut::<4>().0.iter_mut().zip([y0, y1]) {
                let y = (y - 16) * 298 + 128;
                let part = |n: i32| (n >> 8).clamp(0, 255) as u8;
                *to = [part(y + 516 * u), part(y - 100 * u - 208 * v), part(y + 409 * v), 255];
            }
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_plain_pictures() {
        // White and black, then red twice; three bytes more in each row.
        let row = [235, 128, 16, 128, 81, 90, 81, 240, 9, 9, 9];
        let data = [row, row].concat();
        let mut image = Image::default();
        assert!(yuyv(&data[..19], (4, 2), 11, &mut image), "nothing has to come after the last row");
        assert_eq!((image.width, image.height), (4, 2));
        let pixels = image.bgra.as_chunks::<4>().0;
        for (is, want) in pixels.iter().zip([[255, 255, 255], [0, 0, 0], [0, 0, 255], [0, 0, 255]].iter().cycle()) {
            assert!(is.iter().zip(want).all(|(a, b)| a.abs_diff(*b) < 3), "{pixels:?}");
        }
        assert!(!yuyv(&data[..18], (4, 2), 11, &mut image));
        assert!(!jpeg(&data, &mut image) && !jpeg(&[], &mut image));
    }

    #[test]
    fn says_names_once() {
        for (name, want) in [("Rapoo camera: Rapoo camera", "Rapoo camera"), ("HD Webcam: HD Web", "HD Webcam"), ("Cam: left", "Cam: left"), ("OBS", "OBS")] {
            assert_eq!(short(name), want);
        }
    }
}
