//! Media Foundation, which has an encoder from each maker of graphics cards. It is loaded when it is needed:
//! some editions of Windows come without it, and the app has to start there too.

use std::{
    sync::OnceLock,
    time::{Duration, Instant},
};

use windows::{
    core::{s, w, Interface, GUID, HRESULT, PCSTR},
    Win32::{
        Media::MediaFoundation::*,
        System::{
            Com::{CoInitializeEx, CoTaskMemFree, COINIT_MULTITHREADED},
            LibraryLoader::{GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_SYSTEM32},
            Variant::VARIANT,
        },
    },
};

use super::{Chip, Coded, Planes};

type Raw = *mut std::ffi::c_void;

struct Library {
    media_type: unsafe extern "system" fn(*mut Raw) -> HRESULT,
    sample: unsafe extern "system" fn(*mut Raw) -> HRESULT,
    buffer: unsafe extern "system" fn(u32, *mut Raw) -> HRESULT,
    find: unsafe extern "system" fn(GUID, u32, *const MFT_REGISTER_TYPE_INFO, *const MFT_REGISTER_TYPE_INFO, *mut *mut Option<IMFActivate>, *mut u32) -> HRESULT,
}

#[allow(clippy::missing_transmute_annotations)] // the fields say it
fn library() -> Option<&'static Library> {
    static LIBRARY: OnceLock<Option<Library>> = OnceLock::new();
    LIBRARY
        .get_or_init(|| {
            // SAFETY: a part of Windows, whose functions have these types.
            unsafe {
                let lib = LoadLibraryExW(w!("mfplat.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32).ok()?;
                let get = |name: PCSTR| GetProcAddress(lib, name);
                let start: unsafe extern "system" fn(u32, u32) -> HRESULT = std::mem::transmute(get(s!("MFStartup"))?);
                let library = Library {
                    media_type: std::mem::transmute(get(s!("MFCreateMediaType"))?),
                    sample: std::mem::transmute(get(s!("MFCreateSample"))?),
                    buffer: std::mem::transmute(get(s!("MFCreateMemoryBuffer"))?),
                    find: std::mem::transmute(get(s!("MFTEnumEx"))?),
                };
                start(MF_VERSION, MFSTARTUP_LITE).ok().ok()?;
                Some(library)
            }
        })
        .as_ref()
}

fn text(e: windows::core::Error) -> String {
    e.to_string()
}

pub fn made<T: Interface>(make: impl FnOnce(*mut Raw) -> HRESULT) -> Result<T, String> {
    let mut raw = std::ptr::null_mut();
    make(&mut raw).ok().map_err(text)?;
    if raw.is_null() {
        return Err("nothing was made".into());
    }
    // SAFETY: it was made just now, as this type, and is ours.
    Ok(unsafe { T::from_raw(raw) })
}

/// Says nothing yet. Media Foundation runs once there is one.
pub fn blank_type() -> Result<IMFMediaType, String> {
    let lib = library().ok_or("no Media Foundation")?;
    // SAFETY: it makes an object of this type.
    made(|to| unsafe { (lib.media_type)(to) })
}

pub fn open(size: (usize, usize), kbps: u32, fps: u32) -> Result<Box<dyn Chip>, String> {
    Ok(Box::new(Encoder::new(size, kbps, fps, MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_SORTANDFILTER)?))
}

struct Encoder {
    lib: &'static Library,
    activate: IMFActivate,
    transform: IMFTransform,
    /// Those of graphics cards work on their own, and tell with events what they want.
    events: Option<IMFMediaEventGenerator>,
    settings: ICodecAPI,
    streams: (u32, u32),
    /// How many pictures it asked for.
    wants: u32,
    kbps: u32,
    fps: u32,
    /// Describes the video. Not all write it before each whole picture.
    header: Vec<u8>,
}

/// It has to be done before the next picture, by far.
const PATIENCE: Duration = Duration::from_millis(500);

impl Encoder {
    fn new(size: (usize, usize), kbps: u32, fps: u32, which: MFT_ENUM_FLAG) -> Result<Self, String> {
        // SAFETY: says that this thread may use COM. That it already does is fine.
        let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        let lib = library().ok_or("no Media Foundation")?;
        let kind = |subtype| MFT_REGISTER_TYPE_INFO { guidMajorType: MFMediaType_Video, guidSubtype: subtype };
        let (from, to) = (kind(MFVideoFormat_NV12), kind(MFVideoFormat_H264));
        let (mut list, mut len) = (std::ptr::null_mut(), 0);
        // SAFETY: it makes a list of so many, which we take over and free.
        let found: Vec<IMFActivate> = unsafe {
            (lib.find)(MFT_CATEGORY_VIDEO_ENCODER, which.0 as u32, &from, &to, &mut list, &mut len).ok().map_err(text)?;
            if list.is_null() {
                Vec::new()
            } else {
                let found = (0..len as usize).filter_map(|i| list.add(i).read()).collect();
                CoTaskMemFree(Some(list as *const _));
                found
            }
        };
        let mut why = "no encoder".to_string();
        for activate in found {
            match Self::with(lib, activate, size, kbps, fps) {
                Ok(e) => return Ok(e),
                Err(e) => why = e,
            }
        }
        Err(why)
    }

    fn with(lib: &'static Library, activate: IMFActivate, size: (usize, usize), kbps: u32, fps: u32) -> Result<Self, String> {
        // SAFETY: here and below, used as the documentation of Media Foundation says.
        unsafe {
            let transform: IMFTransform = activate.ActivateObject().map_err(text)?;
            let attributes = transform.GetAttributes().ok();
            let events = match &attributes {
                Some(a) if a.GetUINT32(&MF_TRANSFORM_ASYNC).unwrap_or(0) != 0 => {
                    a.SetUINT32(&MF_TRANSFORM_ASYNC_UNLOCK, 1).map_err(text)?;
                    Some(transform.cast::<IMFMediaEventGenerator>().map_err(text)?)
                }
                _ => None,
            };
            let settings: ICodecAPI = transform.cast().map_err(text)?;
            let (mut input, mut output) = ([0], [0]);
            // Those that don't tell count from 0.
            let _ = transform.GetStreamIDs(&mut input, &mut output);
            let new = Self { lib, activate, transform, events, settings, streams: (input[0], output[0]), wants: 0, kbps, fps, header: Vec::new() };
            // Not all know all of these. What matters shows in the trial.
            new.set(&CODECAPI_AVLowLatencyMode, true.into());
            new.set(&CODECAPI_AVEncCommonRateControlMode, (eAVEncCommonRateControlMode_CBR.0 as u32).into());
            new.set(&CODECAPI_AVEncCommonMeanBitRate, (kbps * 1000).into());
            new.set(&CODECAPI_AVEncMPVDefaultBPictureCount, 0u32.into());
            // Whole pictures come when a viewer needs one.
            new.set(&CODECAPI_AVEncMPVGOPSize, (fps * 3600).into());
            let profiles = [eAVEncH264VProfile_ConstrainedBase, eAVEncH264VProfile_Base];
            let results = profiles.map(|p| new.types(size, kbps, fps, p.0 as u32));
            if results.iter().all(Result::is_err) {
                return Err(results.into_iter().find_map(Result::err).unwrap_or_default());
            }
            new.transform.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0).map_err(text)?;
            new.transform.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0).map_err(text)?;
            Ok(new)
        }
    }

    fn set(&self, what: &GUID, to: VARIANT) -> bool {
        // SAFETY: both live as long as the call.
        unsafe { self.settings.SetValue(what, &to) }.is_ok()
    }

    unsafe fn types(&self, size: (usize, usize), kbps: u32, fps: u32, profile: u32) -> Result<(), String> {
        let kind = |subtype: &GUID| -> Result<IMFMediaType, String> {
            // SAFETY: as above.
            unsafe {
                let t: IMFMediaType = made(|to| (self.lib.media_type)(to))?;
                t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video).map_err(text)?;
                t.SetGUID(&MF_MT_SUBTYPE, subtype).map_err(text)?;
                t.SetUINT64(&MF_MT_FRAME_SIZE, (size.0 as u64) << 32 | size.1 as u64).map_err(text)?;
                t.SetUINT64(&MF_MT_FRAME_RATE, u64::from(fps) << 32 | 1).map_err(text)?;
                t.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, 1 << 32 | 1).map_err(text)?;
                t.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32).map_err(text)?;
                Ok(t)
            }
        };
        let (from, to) = (kind(&MFVideoFormat_NV12)?, kind(&MFVideoFormat_H264)?);
        // SAFETY: as above.
        unsafe {
            to.SetUINT32(&MF_MT_AVG_BITRATE, kbps * 1000).map_err(text)?;
            to.SetUINT32(&MF_MT_MPEG2_PROFILE, profile).map_err(text)?;
            self.transform.SetOutputType(self.streams.1, &to, 0).map_err(text)?;
            self.transform.SetInputType(self.streams.0, &from, 0).map_err(text)
        }
    }

    /// Takes in what it has to say, until it says this or the time is up.
    fn wait(&mut self, end: Instant, done: impl Fn(&Self, MF_EVENT_TYPE) -> bool) -> Result<bool, String> {
        let Some(events) = self.events.clone() else { return Ok(true) };
        loop {
            // SAFETY: as above.
            let event = match unsafe { events.GetEvent(MF_EVENT_FLAG_NO_WAIT) } {
                Ok(e) => e,
                Err(e) if e.code() == MF_E_NO_EVENTS_AVAILABLE => {
                    if Instant::now() >= end {
                        return Ok(false);
                    }
                    std::thread::sleep(Duration::from_millis(1));
                    continue;
                }
                Err(e) => return Err(text(e)),
            };
            // SAFETY: as above.
            let (kind, status) = unsafe { (event.GetType().map_err(text)?, event.GetStatus().map_err(text)?) };
            status.ok().map_err(text)?;
            let kind = MF_EVENT_TYPE(kind as i32);
            if kind == METransformNeedInput {
                self.wants += 1;
            }
            if done(self, kind) {
                return Ok(true);
            }
        }
    }

    fn sample(&self, len: u32, fill: impl FnOnce(&mut [u8])) -> Result<IMFSample, String> {
        // SAFETY: the buffer is as long as we asked for, and ours while it is locked.
        unsafe {
            let sample: IMFSample = made(|to| (self.lib.sample)(to))?;
            let buffer: IMFMediaBuffer = made(|to| (self.lib.buffer)(len, to))?;
            let mut data = std::ptr::null_mut();
            buffer.Lock(&mut data, None, None).map_err(text)?;
            std::ptr::write_bytes(data, 0, len as usize);
            fill(std::slice::from_raw_parts_mut(data, len as usize));
            buffer.Unlock().map_err(text)?;
            sample.AddBuffer(&buffer).map_err(text)?;
            Ok(sample)
        }
    }

    /// `None` if it has nothing now.
    fn take(&mut self) -> Result<Option<Vec<u8>>, String> {
        // SAFETY: as above; what is in the struct afterwards is ours to release.
        unsafe {
            let info = self.transform.GetOutputStreamInfo(self.streams.1).map_err(text)?;
            let brings = (MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 | MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES.0) as u32;
            let ours = if info.dwFlags & brings == 0 { Some(self.sample(info.cbSize.max(1), |_| ())?) } else { None };
            if let Some(sample) = &ours {
                sample.GetBufferByIndex(0).and_then(|b| b.SetCurrentLength(0)).map_err(text)?;
            }
            let mut out = [MFT_OUTPUT_DATA_BUFFER { dwStreamID: self.streams.1, pSample: std::mem::ManuallyDrop::new(ours), ..Default::default() }];
            let result = self.transform.ProcessOutput(0, &mut out, &mut 0);
            let [out] = out;
            let sample = std::mem::ManuallyDrop::into_inner(out.pSample);
            drop(std::mem::ManuallyDrop::into_inner(out.pEvents));
            match result {
                Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => return Ok(None),
                Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE => {
                    let to = self.transform.GetOutputAvailableType(self.streams.1, 0).map_err(text)?;
                    self.transform.SetOutputType(self.streams.1, &to, 0).map_err(text)?;
                    return Ok(None);
                }
                r => r.map_err(text)?,
            }
            let buffer = sample.ok_or("no picture")?.ConvertToContiguousBuffer().map_err(text)?;
            let (mut data, mut len) = (std::ptr::null_mut(), 0);
            buffer.Lock(&mut data, None, Some(&mut len)).map_err(text)?;
            let bytes = std::slice::from_raw_parts(data, len as usize).to_vec();
            buffer.Unlock().map_err(text)?;
            Ok(Some(bytes))
        }
    }

    fn header(&mut self) -> Result<&[u8], String> {
        if self.header.is_empty() {
            // SAFETY: as above.
            unsafe {
                let kind = self.transform.GetOutputCurrentType(self.streams.1).map_err(text)?;
                let mut header = vec![0; kind.GetBlobSize(&MF_MT_MPEG_SEQUENCE_HEADER).map_err(text)? as usize];
                kind.GetBlob(&MF_MT_MPEG_SEQUENCE_HEADER, &mut header, None).map_err(text)?;
                self.header = header;
            }
        }
        Ok(&self.header)
    }
}

/// The kinds of units in it.
fn units(data: &[u8]) -> impl Iterator<Item = u8> + '_ {
    data.windows(4).filter(|w| w[..3] == [0, 0, 1]).map(|w| w[3] & 0x1f)
}

impl Chip for Encoder {
    fn encode(&mut self, picture: Planes, ms: u64, key: bool, kbps: u32) -> Result<Option<Coded>, String> {
        let end = Instant::now() + PATIENCE;
        if self.kbps != kbps {
            if !self.set(&CODECAPI_AVEncCommonMeanBitRate, (kbps * 1000).into()) {
                return Err("it does not change the rate".into());
            }
            self.kbps = kbps;
        }
        if key && !self.set(&CODECAPI_AVEncVideoForceKeyFrame, 1u32.into()) {
            return Err("it makes no whole pictures".into());
        }
        if self.events.is_some() && self.wants == 0 && !self.wait(end, |me, _| me.wants > 0)? {
            return Err("it takes no pictures".into());
        }
        let (width, height) = picture.size;
        let sample = self.sample((width * height * 3 / 2) as u32, |to| {
            let (y, uv) = to.split_at_mut(width * height);
            picture.nv12(y, width, uv, width);
        })?;
        // SAFETY: as above.
        unsafe {
            sample.GetBufferByIndex(0).and_then(|b| b.SetCurrentLength((width * height * 3 / 2) as u32)).map_err(text)?;
            sample.SetSampleTime(ms as i64 * 10_000).map_err(text)?;
            sample.SetSampleDuration(10_000_000 / i64::from(self.fps)).map_err(text)?;
            self.transform.ProcessInput(self.streams.0, &sample, 0).map_err(text)?;
        }
        self.wants = self.wants.saturating_sub(1);
        // The first time it may only say that its output is of another type now.
        let mut data = None;
        for _ in 0..2 {
            if !self.wait(end, |_, kind| kind == METransformHaveOutput)? {
                return Err("it is too slow".into());
            }
            data = self.take()?;
            if data.is_some() {
                break;
            }
        }
        let Some(mut data) = data else { return Ok(None) };
        let whole = units(&data).any(|u| u == 5);
        if whole && !units(&data).any(|u| u == 7) {
            data.splice(..0, self.header()?.iter().copied());
        }
        Ok(Some((data, whole)))
    }
}

impl Drop for Encoder {
    fn drop(&mut self) {
        // SAFETY: as above; nothing uses it afterwards.
        unsafe {
            let _ = self.transform.ProcessMessage(MFT_MESSAGE_NOTIFY_END_OF_STREAM, 0);
            let _ = self.transform.ProcessMessage(MFT_MESSAGE_NOTIFY_END_STREAMING, 0);
            let _ = self.activate.ShutdownObject();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The one that comes with Windows works on the processor, but is used in the same way.
    #[test]
    fn that_of_windows_passes_the_trial() {
        let mut encoder = match Encoder::new((640, 360), 1500, 15, MFT_ENUM_FLAG_SYNCMFT | MFT_ENUM_FLAG_SORTANDFILTER) {
            Err(e) if e == "no Media Foundation" => return eprintln!("skipped: {e}"),
            e => e.unwrap(),
        };
        super::super::trial(&mut encoder, (640, 360), 1500).unwrap();
        // And goes on with another rate.
        let (y, c) = (vec![90; 640 * 360], vec![128; 320 * 180]);
        let (_, whole) = encoder.encode(Planes { size: (640, 360), y: &y, u: &c, v: &c }, 2000, true, 700).unwrap().unwrap();
        assert!(whole);
    }
}
