//! Cameras on Windows, with Media Foundation. It is loaded when it is needed, as for encoding.

use std::{
    hash::{DefaultHasher, Hash, Hasher},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{sync_channel, Receiver},
        Arc, OnceLock,
    },
    time::{Duration, Instant},
};

use windows::{
    core::{s, w, Interface, GUID, HRESULT, PCSTR, PWSTR},
    Win32::{
        Media::MediaFoundation::*,
        System::{
            Com::{CoInitializeEx, CoTaskMemFree, COINIT_MULTITHREADED},
            LibraryLoader::{GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_SYSTEM32},
        },
    },
};

use super::{failed, Slot, BUSY, UNPLUGGED};
use crate::video::{
    chip::{blank_type, made},
    picture::Image,
    screen::{Capture, Source, SourceKind},
};

const DENIED: &str = "allow DuskHope to use the camera in the System Settings";
const STREAM: u32 = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
const PIXELS: u64 = 1280 * 720;
/// Fewer pictures look like a slide show.
const FEW: u32 = 24;

type Raw = *mut std::ffi::c_void;

struct Library {
    attributes: unsafe extern "system" fn(*mut Raw, u32) -> HRESULT,
    find: unsafe extern "system" fn(Raw, *mut *mut Option<IMFActivate>, *mut u32) -> HRESULT,
    reader: unsafe extern "system" fn(Raw, Raw, *mut Raw) -> HRESULT,
}

#[allow(clippy::missing_transmute_annotations)] // the fields say it
fn library() -> Result<&'static Library, String> {
    static LIBRARY: OnceLock<Option<Library>> = OnceLock::new();
    LIBRARY
        .get_or_init(|| {
            // SAFETY: parts of Windows, whose functions have these types.
            unsafe {
                let get = |lib, name: PCSTR| GetProcAddress(LoadLibraryExW(lib, None, LOAD_LIBRARY_SEARCH_SYSTEM32).ok()?, name);
                Some(Library {
                    attributes: std::mem::transmute(get(w!("mfplat.dll"), s!("MFCreateAttributes"))?),
                    find: std::mem::transmute(get(w!("mf.dll"), s!("MFEnumDeviceSources"))?),
                    reader: std::mem::transmute(get(w!("mfreadwrite.dll"), s!("MFCreateSourceReaderFromMediaSource"))?),
                })
            }
        })
        .as_ref()
        .ok_or_else(|| failed("no Media Foundation"))
}

fn why(e: windows::core::Error) -> String {
    const NOT_ALLOWED: HRESULT = HRESULT(0x8007_0005_u32.cast_signed());
    const IN_USE: HRESULT = HRESULT(0x8007_0020_u32.cast_signed());
    match e.code() {
        NOT_ALLOWED => DENIED.into(),
        IN_USE | MF_E_HW_MFT_FAILED_START_STREAMING | MF_E_VIDEO_RECORDING_DEVICE_PREEMPTED => BUSY.into(),
        MF_E_VIDEO_RECORDING_DEVICE_INVALIDATED => UNPLUGGED.into(),
        _ => failed(e),
    }
}

fn attributes() -> Result<IMFAttributes, String> {
    let lib = library()?;
    // SAFETY: it makes an object of this type.
    made(|to| unsafe { (lib.attributes)(to, 2) }).map_err(failed)
}

/// None of them is turned on.
fn devices() -> Result<Vec<IMFActivate>, String> {
    // SAFETY: says that this thread may use COM. That it already does is fine.
    let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
    // This one starts Media Foundation.
    blank_type().map_err(failed)?;
    let wish = attributes()?;
    let (mut list, mut len) = (std::ptr::null_mut(), 0);
    // SAFETY: it makes a list of so many, which we take over and free.
    unsafe {
        wish.SetGUID(&MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE, &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_GUID).map_err(why)?;
        (library()?.find)(wish.as_raw(), &mut list, &mut len).ok().map_err(why)?;
        if list.is_null() {
            return Ok(Vec::new());
        }
        let found = (0..len as usize).filter_map(|i| list.add(i).read()).collect();
        CoTaskMemFree(Some(list as *const _));
        Ok(found)
    }
}

fn text(of: &IMFActivate, what: &GUID) -> Option<String> {
    let (mut text, mut len) = (PWSTR::null(), 0);
    // SAFETY: it makes a text that ends with a zero, which we copy and free.
    unsafe {
        of.GetAllocatedString(what, &mut text, &mut len).ok()?;
        let copy = text.to_string().ok();
        CoTaskMemFree(Some(text.0 as *const _));
        copy
    }
}

fn id(d: &IMFActivate) -> Option<u64> {
    let mut h = DefaultHasher::new();
    text(d, &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_SYMBOLIC_LINK)?.hash(&mut h);
    Some(h.finish() >> 1) // the largest ones are for tests
}

pub fn all() -> Vec<Source> {
    let camera = |d: &IMFActivate| Some(Source { kind: SourceKind::Camera, name: text(d, &MF_DEVSOURCE_ATTRIBUTE_FRIENDLY_NAME)?, id: id(d)? });
    devices().unwrap_or_default().iter().filter_map(camera).collect()
}

/// Whether we may shows when it is opened.
pub fn ask() -> Result<(), String> {
    Ok(())
}

/// Turned on. It lives on one thread, because reading waits for the next picture.
struct Eye {
    source: IMFMediaSource,
    reader: IMFSourceReader,
    size: (usize, usize),
    /// From one row to the next, backwards if the lowest comes first.
    row: isize,
}

/// Two numbers in one, as Media Foundation keeps sizes and fractions.
fn halves(n: u64) -> (u32, u32) {
    ((n >> 32) as u32, n as u32)
}

/// The smallest is the best: fast enough first, then about the size that we want.
fn far_off(size: u64, rate: u64) -> (bool, u64) {
    let ((width, height), (pictures, seconds)) = (halves(size), halves(rate));
    (pictures < FEW * seconds.max(1), (u64::from(width) * u64::from(height)).abs_diff(PIXELS))
}

impl Eye {
    fn open(source: &Source) -> Result<Self, String> {
        let device = devices()?.into_iter().find(|d| id(d) == Some(source.id)).ok_or(UNPLUGGED)?;
        // SAFETY: here and below, used as the documentation of Media Foundation says.
        unsafe {
            let source: IMFMediaSource = device.ActivateObject().map_err(why)?;
            // From here on, dropping it turns the camera off.
            let settings = attributes()?;
            settings.SetUINT32(&MF_SOURCE_READER_ENABLE_ADVANCED_VIDEO_PROCESSING, 1).map_err(why)?;
            let lib = library()?;
            let reader: IMFSourceReader = match made(|to| (lib.reader)(source.as_raw(), settings.as_raw(), to)) {
                Ok(r) => r,
                Err(e) => {
                    let _ = source.Shutdown();
                    return Err(failed(e));
                }
            };
            let mut eye = Self { source, reader, size: (0, 0), row: 0 };
            eye.set_up()?;
            Ok(eye)
        }
    }

    fn set_up(&mut self) -> Result<(), String> {
        unsafe {
            let known = (0..).map_while(|i| self.reader.GetNativeMediaType(STREAM, i).ok());
            let best = known
                .filter_map(|t| Some((far_off(t.GetUINT64(&MF_MT_FRAME_SIZE).ok()?, t.GetUINT64(&MF_MT_FRAME_RATE).unwrap_or(0)), t)))
                .min_by_key(|(off, _)| *off)
                .ok_or_else(|| failed("it has no pictures"))?
                .1;
            self.reader.SetCurrentMediaType(STREAM, None, &best).map_err(why)?;
            // Windows makes this of whatever the camera has.
            let wish = blank_type().map_err(failed)?;
            wish.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video).map_err(why)?;
            wish.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32).map_err(why)?;
            wish.SetUINT64(&MF_MT_FRAME_SIZE, best.GetUINT64(&MF_MT_FRAME_SIZE).map_err(why)?).map_err(why)?;
            self.reader.SetCurrentMediaType(STREAM, None, &wish).map_err(why)?;
        }
        self.measure()
    }

    fn measure(&mut self) -> Result<(), String> {
        unsafe {
            let now = self.reader.GetCurrentMediaType(STREAM).map_err(why)?;
            let (width, height) = halves(now.GetUINT64(&MF_MT_FRAME_SIZE).map_err(why)?);
            self.size = (width as usize, height as usize);
            self.row = now.GetUINT32(&MF_MT_DEFAULT_STRIDE).map_or(self.size.0 as isize * 4, |n| n.cast_signed() as isize);
        }
        if self.size.0 == 0 || self.size.1 == 0 { Err(failed("empty pictures")) } else { Ok(()) }
    }

    /// Waits for the next one.
    fn next(&mut self) -> Result<Option<IMFSample>, String> {
        let (mut flags, mut sample) = (0, None);
        unsafe { self.reader.ReadSample(STREAM, 0, None, Some(&mut flags), None, Some(&mut sample)) }.map_err(why)?;
        let has = |flag: MF_SOURCE_READER_FLAG| flags & flag.0 as u32 != 0;
        if has(MF_SOURCE_READERF_ERROR) || has(MF_SOURCE_READERF_ENDOFSTREAM) {
            return Err(failed("no more pictures"));
        }
        if has(MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED) {
            self.measure()?;
        }
        Ok(sample)
    }

    fn copy(&self, sample: &IMFSample, image: &mut Image) -> windows::core::Result<bool> {
        let row = self.size.0 * 4;
        // SAFETY: the pixels are only read, between locking and unlocking, and within what is there.
        unsafe {
            let buffer = sample.GetBufferByIndex(0)?;
            let mut take = |top: *const u8, step: isize| {
                image.resize(self.size.0, self.size.1);
                for (y, to) in image.bgra.chunks_exact_mut(row).enumerate() {
                    to.copy_from_slice(std::slice::from_raw_parts(top.offset(y as isize * step), row));
                }
            };
            if let Ok(flat) = buffer.cast::<IMF2DBuffer>() {
                let (mut top, mut step) = (std::ptr::null_mut(), 0);
                flat.Lock2D(&mut top, &mut step)?;
                let good = !top.is_null() && step.unsigned_abs() as usize >= row;
                if good {
                    take(top, step as isize);
                }
                flat.Unlock2D()?;
                return Ok(good);
            }
            let (mut start, mut len) = (std::ptr::null_mut(), 0);
            buffer.Lock(&mut start, None, Some(&mut len))?;
            let step = self.row.unsigned_abs();
            let good = !start.is_null() && step >= row && len as usize >= step * (self.size.1 - 1) + row;
            if good {
                let top = if self.row < 0 { start.add(step * (self.size.1 - 1)) } else { start };
                take(top, self.row);
            }
            buffer.Unlock()?;
            Ok(good)
        }
    }
}

impl Drop for Eye {
    fn drop(&mut self) {
        // SAFETY: nobody uses it any more. Without this, it stays on.
        let _ = unsafe { self.source.Shutdown() };
    }
}

struct Camera {
    slot: Slot,
    came: Instant,
    stop: Arc<AtomicBool>,
    /// Ends when the camera is off.
    off: Receiver<()>,
}

pub fn open(source: &Source) -> Result<Box<dyn Capture>, String> {
    let (slot, stop, source) = (Slot::default(), Arc::new(AtomicBool::new(false)), source.clone());
    let (ready_tx, ready) = sync_channel(1);
    let (off_tx, off) = sync_channel::<()>(1);
    let (to, stopped) = (slot.clone(), stop.clone());
    let run = move || {
        let _off = off_tx;
        let mut eye = match Eye::open(&source) {
            Ok(eye) => eye,
            Err(e) => return drop(ready_tx.send(Err(e))),
        };
        let _ = ready_tx.send(Ok(()));
        while !stopped.load(Ordering::Relaxed) {
            match eye.next() {
                Ok(Some(sample)) => to.put(|image| eye.copy(&sample, image).unwrap_or(false)),
                Ok(None) => {}
                Err(e) => return to.end(e),
            }
        }
    };
    std::thread::Builder::new().name("camera".into()).spawn(run).map_err(failed)?;
    ready.recv().map_err(failed)??;
    Ok(Box::new(Camera { slot, came: Instant::now(), stop, off }))
}

impl Capture for Camera {
    fn grab(&mut self, image: &mut Image) -> Result<bool, String> {
        self.slot.take(&mut self.came, image)
    }
}

impl Drop for Camera {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        // So that it can be turned on again at once. One that hangs is left alone.
        let _ = self.off.recv_timeout(Duration::from_secs(2));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chooses_what_looks_best() {
        let kind = |width: u64, height: u64, rate: u64| (width << 32 | height, rate << 32 | 1);
        let all = [kind(1920, 1080, 30), kind(1280, 720, 10), kind(640, 480, 30), kind(1280, 720, 30), kind(1280, 960, 30)];
        let best = all.iter().min_by_key(|(size, rate)| far_off(*size, *rate)).unwrap();
        assert_eq!(*best, all[3]);
        assert_eq!(far_off(all[0].0, 30_000 << 32 | 1001), (false, 1920 * 1080 - PIXELS));
        assert!(far_off(all[0].0, 0).0);
    }

    #[test]
    fn looks_for_cameras() {
        // There may be none, but asking must work.
        println!("{:?}", all());
        if let Err(e) = devices() {
            // Servers and some editions come without Media Foundation.
            return println!("{e}");
        }
        assert_eq!(open(&Source { kind: SourceKind::Camera, name: String::new(), id: 1 }).err().as_deref(), Some(UNPLUGGED));
    }
}
