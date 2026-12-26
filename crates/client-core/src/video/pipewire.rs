//! Pictures from PipeWire. The library is loaded when it is needed: the app has to start without it too. What
//! is declared here has been the same since its version 0.3.

use std::{
    ffi::{c_char, c_int, c_void, CStr},
    os::fd::{IntoRawFd, OwnedFd},
    ptr::null_mut,
    sync::OnceLock,
    time::{Duration, Instant},
};

use parking_lot::{Condvar, Mutex};

use super::super::{Capture, Image, GONE};

macro_rules! functions {
    ($($name:ident($($arg:ty),*) $(-> $ret:ty)?;)*) => {
        #[allow(non_snake_case)]
        struct Library { $($name: unsafe extern "C" fn($($arg),*) $(-> $ret)?,)* }

        impl Library {
            fn load() -> Option<Self> {
                // SAFETY: the library may be loaded at any time, and its functions have these types.
                unsafe {
                    let lib = libc::dlopen(c"libpipewire-0.3.so.0".as_ptr(), libc::RTLD_NOW);
                    if lib.is_null() {
                        return None;
                    }
                    Some(Self { $($name: {
                        let f = libc::dlsym(lib, concat!(stringify!($name), "\0").as_ptr().cast());
                        if f.is_null() {
                            return None;
                        }
                        std::mem::transmute::<*mut c_void, unsafe extern "C" fn($($arg),*) $(-> $ret)?>(f)
                    },)* })
                }
            }
        }
    };
}

type Ptr = *mut c_void;

functions! {
    pw_init(*mut c_int, *mut *mut *mut c_char);
    pw_thread_loop_new(*const c_char, *const c_void) -> Ptr;
    pw_thread_loop_get_loop(Ptr) -> Ptr;
    pw_thread_loop_start(Ptr) -> c_int;
    pw_thread_loop_stop(Ptr);
    pw_thread_loop_destroy(Ptr);
    pw_context_new(Ptr, Ptr, usize) -> Ptr;
    pw_context_destroy(Ptr);
    pw_context_connect_fd(Ptr, c_int, Ptr, usize) -> Ptr;
    pw_properties_new_string(*const c_char) -> Ptr;
    pw_stream_new(Ptr, *const c_char, Ptr) -> Ptr;
    pw_stream_add_listener(Ptr, *mut Hook, *const Events, Ptr);
    pw_stream_connect(Ptr, c_int, u32, c_int, *const *const u32, u32) -> c_int;
    pw_stream_update_params(Ptr, *const *const u32, u32) -> c_int;
    pw_stream_dequeue_buffer(Ptr) -> *mut PwBuffer;
    pw_stream_queue_buffer(Ptr, *mut PwBuffer) -> c_int;
    pw_stream_destroy(Ptr);
}

fn library() -> Option<&'static Library> {
    static LIBRARY: OnceLock<Option<Library>> = OnceLock::new();
    LIBRARY
        .get_or_init(|| {
            let lib = Library::load()?;
            // SAFETY: it takes no arguments, and is called once.
            unsafe { (lib.pw_init)(null_mut(), null_mut()) };
            Some(lib)
        })
        .as_ref()
}

#[repr(C)]
struct Hook([usize; 6]);

#[repr(C)]
struct Events {
    version: u32,
    destroy: Option<unsafe extern "C" fn(Ptr)>,
    state_changed: Option<unsafe extern "C" fn(Ptr, c_int, c_int, *const c_char)>,
    control_info: usize,
    io_changed: usize,
    param_changed: Option<unsafe extern "C" fn(Ptr, u32, *const u32)>,
    add_buffer: usize,
    remove_buffer: usize,
    process: Option<unsafe extern "C" fn(Ptr)>,
    drained: usize,
    command: usize,
    trigger_done: usize,
}

static EVENTS: Events = Events {
    version: 2,
    destroy: None,
    state_changed: Some(state_changed),
    control_info: 0,
    io_changed: 0,
    param_changed: Some(param_changed),
    add_buffer: 0,
    remove_buffer: 0,
    process: Some(process),
    drained: 0,
    command: 0,
    trigger_done: 0,
};

#[repr(C)]
struct PwBuffer {
    buffer: *const SpaBuffer,
    // and more that we don't need
}

#[repr(C)]
struct SpaBuffer {
    metas_len: u32,
    datas_len: u32,
    metas: *const Meta,
    datas: *const Data,
}

#[repr(C)]
struct Meta {
    kind: u32,
    size: u32,
    data: *const c_void,
}

#[repr(C)]
struct Data {
    kind: u32,
    flags: u32,
    fd: i64,
    offset: u32,
    max: u32,
    data: *const u8,
    chunk: *const Chunk,
}

#[repr(C)]
struct Chunk {
    offset: u32,
    size: u32,
    stride: i32,
    flags: i32,
}

const RGBX: u32 = 7;
const BGRX: u32 = 8;
const RGBA: u32 = 11;
const BGRA: u32 = 12;

const FORMAT: u32 = 4;
const VIDEO_FORMAT: u32 = 0x2_0001;
const VIDEO_SIZE: u32 = 0x2_0003;

const OBJECT: u32 = 15;
const CHOICE: u32 = 19;

const CROP: u32 = 2;
const EMPTY_OR_BROKEN: i32 = 1 | 2;

// The library speaks in "pods": the length in bytes, the type, then the value, filled up to 8 bytes. An object
// has its type and id, then for each property its key, flags and a pod.

/// Uncompressed pictures in four bytes for each pixel, of any size, about 20 in a second. It says nothing of
/// modifiers, so they come in memory that we can read, not in that of the graphics card.
#[rustfmt::skip]
static WANTED: [u32; 58] = [
    224, OBJECT, 0x4_0003, 3,
    1, 0, 4, 3, 2, 0,
    2, 0, 4, 3, 1, 0,
    VIDEO_FORMAT, 0, 36, CHOICE, 3, 0, 4, 3, BGRX, BGRX, BGRA, RGBX, RGBA, 0,
    VIDEO_SIZE, 0, 40, CHOICE, 1, 0, 8, 10, 1920, 1080, 1, 1, 16384, 16384,
    0x2_0004, 0, 40, CHOICE, 1, 0, 8, 11, 20, 1, 0, 1, 1000, 1,
];

/// Memory that can be read, by address or as a file.
static MEMORY: [u32; 14] = [48, OBJECT, 0x4_0004, 5, 6, 0, 20, CHOICE, 4, 0, 4, 4, 1 << 1 | 1 << 2, 0];

/// Tell which part of it is the window.
static CROPPED: [u32; 16] = [56, OBJECT, 0x4_0005, 6, 1, 0, 4, 3, CROP, 0, 2, 0, 4, 4, 16, 0];

/// The values of a property in an object, without what it could be instead.
fn property(pod: &[u32], key: u32) -> Option<&[u32]> {
    let (head, mut rest) = pod.split_at_checked(4)?;
    if head[1] != OBJECT {
        return None;
    }
    while let Some((&[k, _, len, kind], after)) = rest.split_first_chunk() {
        let words = (len as usize).div_ceil(8).checked_mul(2)?;
        let (value, next) = after.split_at_checked(words)?;
        if k == key {
            return if kind == CHOICE { value.get(4..) } else { Some(value) };
        }
        rest = next;
    }
    None
}

#[derive(Default)]
struct Last {
    image: Image,
    fresh: bool,
    closed: bool,
    /// Its kind of pixel, width and height.
    format: Option<(u32, usize, usize)>,
}

struct Shared {
    last: Mutex<Last>,
    news: Condvar,
    stream: Ptr,
    lib: &'static Library,
}

unsafe extern "C" fn state_changed(to: Ptr, _: c_int, state: c_int, error: *const c_char) {
    // SAFETY: here and below, that is what we gave with the listener, which lives until the stream is gone.
    let to = unsafe { &*to.cast::<Shared>() };
    if state <= 0 {
        let why = if error.is_null() { "".into() } else { unsafe { CStr::from_ptr(error) }.to_string_lossy() };
        tracing::info!("PipeWire ended it: {why}");
        to.last.lock().closed = true;
        to.news.notify_all();
    }
}

unsafe extern "C" fn param_changed(to: Ptr, id: u32, pod: *const u32) {
    if id != FORMAT || pod.is_null() {
        return;
    }
    let to = unsafe { &*to.cast::<Shared>() };
    // SAFETY: a pod begins with the length of what comes after its first 8 bytes.
    let pod = unsafe { std::slice::from_raw_parts(pod, 2 + *pod as usize / 4) };
    let (Some([kind, ..]), Some([width, height, ..])) = (property(pod, VIDEO_FORMAT), property(pod, VIDEO_SIZE)) else { return };
    to.last.lock().format = Some((*kind, *width as usize, *height as usize));
    let params = [MEMORY.as_ptr(), CROPPED.as_ptr()];
    unsafe { (to.lib.pw_stream_update_params)(to.stream, params.as_ptr(), 2) };
}

unsafe extern "C" fn process(to: Ptr) {
    let to = unsafe { &*to.cast::<Shared>() };
    // Only the newest counts.
    let mut newest: *mut PwBuffer = null_mut();
    loop {
        let next = unsafe { (to.lib.pw_stream_dequeue_buffer)(to.stream) };
        if next.is_null() {
            break;
        }
        if !newest.is_null() {
            unsafe { (to.lib.pw_stream_queue_buffer)(to.stream, newest) };
        }
        newest = next;
    }
    if newest.is_null() {
        return;
    }
    let mut last = to.last.lock();
    if unsafe { read(&*(*newest).buffer, &mut last) }.is_some() {
        last.fresh = true;
        to.news.notify_all();
    }
    drop(last);
    unsafe { (to.lib.pw_stream_queue_buffer)(to.stream, newest) };
}

/// SAFETY: the buffer comes from PipeWire, and stays until it is given back.
unsafe fn read(buffer: &SpaBuffer, last: &mut Last) -> Option<()> {
    let (kind, width, height) = last.format?;
    if buffer.datas_len == 0 || buffer.datas.is_null() {
        return None;
    }
    let data = unsafe { &*buffer.datas };
    let chunk = unsafe { data.chunk.as_ref() }?;
    // Some come only to say that the pointer moved.
    if data.data.is_null() || chunk.size == 0 || chunk.flags & EMPTY_OR_BROKEN != 0 {
        return None;
    }
    // SAFETY: as much is mapped.
    let bytes = unsafe { std::slice::from_raw_parts(data.data, data.max as usize) }.get(chunk.offset as usize..)?;
    let metas = if buffer.metas.is_null() { &[] } else { unsafe { std::slice::from_raw_parts(buffer.metas, buffer.metas_len as usize) } };
    let crop = metas.iter().find(|m| m.kind == CROP && m.size >= 16 && !m.data.is_null()).map(|m| unsafe { *m.data.cast::<[u32; 4]>() });
    copy(kind, (width, height), crop, bytes, usize::try_from(chunk.stride).ok()?, &mut last.image)
}

fn copy(kind: u32, (width, height): (usize, usize), crop: Option<[u32; 4]>, bytes: &[u8], stride: usize, to: &mut Image) -> Option<()> {
    let [x, y, w, h] = crop.map(|c| c.map(|n| n as usize)).filter(|c| c[2] > 0 && c[3] > 0).unwrap_or([0, 0, width, height]);
    if x.checked_add(w)? > width || y.checked_add(h)? > height || stride < width * 4 || bytes.len() < stride * (height - 1) + width * 4 {
        return None;
    }
    to.resize(w, h);
    for (to, from) in to.bgra.chunks_exact_mut(w * 4).zip(bytes[y * stride..].chunks(stride)) {
        to.copy_from_slice(&from[x * 4..][..w * 4]);
        if matches!(kind, RGBX | RGBA) {
            to.as_chunks_mut::<4>().0.iter_mut().for_each(|p| p.swap(0, 2));
        }
    }
    Some(())
}

pub struct Stream {
    lib: &'static Library,
    thread: Ptr,
    context: Ptr,
    shared: *mut Shared,
    _hook: Box<Hook>,
}

impl Stream {
    /// What the portal gave us: a connection, and the number of what is shown there.
    pub fn new(connection: OwnedFd, node: u32) -> Result<Self, String> {
        let failed = |what: &str| {
            tracing::warn!("PipeWire: {what}");
            "the screen can't be captured".to_string()
        };
        let lib = library().ok_or_else(|| failed("no library"))?;
        let mut hook = Box::new(Hook([0; 6]));
        // SAFETY: used as its manual says. The thread runs only once all is set up, and is stopped before
        // anything is taken down.
        unsafe {
            let thread = (lib.pw_thread_loop_new)(c"duskhope".as_ptr(), std::ptr::null());
            if thread.is_null() {
                return Err(failed("no thread"));
            }
            let context = (lib.pw_context_new)((lib.pw_thread_loop_get_loop)(thread), null_mut(), 0);
            let shared = Box::new(Shared { last: Mutex::default(), news: Condvar::new(), stream: null_mut(), lib });
            // From here on, dropping it cleans up.
            let mut new = Self { lib, thread, context, shared: Box::into_raw(shared), _hook: Box::new(Hook([0; 6])) };
            if context.is_null() {
                return Err(failed("no context"));
            }
            let core = (lib.pw_context_connect_fd)(context, connection.into_raw_fd(), null_mut(), 0);
            if core.is_null() {
                return Err(failed("no connection"));
            }
            let how = (lib.pw_properties_new_string)(c"media.type=Video media.category=Capture media.role=Screen".as_ptr());
            let stream = (lib.pw_stream_new)(core, c"DuskHope".as_ptr(), how);
            if stream.is_null() {
                return Err(failed("no stream"));
            }
            (*new.shared).stream = stream;
            (lib.pw_stream_add_listener)(stream, &mut *hook, &EVENTS, new.shared.cast());
            new._hook = hook;
            const AUTOCONNECT_AND_MAP: c_int = 1 << 0 | 1 << 2;
            let params = [WANTED.as_ptr()];
            if (lib.pw_stream_connect)(stream, 0, node, AUTOCONNECT_AND_MAP, params.as_ptr(), 1) < 0 {
                return Err(failed("not connected"));
            }
            if (lib.pw_thread_loop_start)(thread) < 0 {
                return Err(failed("not started"));
            }
            // The first picture comes by itself, but not at once.
            let (shared, end) = (&*new.shared, Instant::now() + Duration::from_secs(3));
            let mut last = shared.last.lock();
            while !last.fresh && !last.closed && !shared.news.wait_until(&mut last, end).timed_out() {}
            drop(last);
            Ok(new)
        }
    }
}

impl Capture for Stream {
    fn grab(&mut self, image: &mut Image) -> Result<bool, String> {
        // SAFETY: ours until we are dropped.
        let mut last = unsafe { &*self.shared }.last.lock();
        if last.closed {
            return Err(GONE.into());
        }
        if std::mem::take(&mut last.fresh) {
            std::mem::swap(&mut last.image, image);
            return Ok(true);
        }
        Ok(false)
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        // SAFETY: after the thread has stopped, nobody else uses any of it.
        unsafe {
            (self.lib.pw_thread_loop_stop)(self.thread);
            let shared = Box::from_raw(self.shared);
            if !shared.stream.is_null() {
                (self.lib.pw_stream_destroy)(shared.stream);
            }
            if !self.context.is_null() {
                // With the connection.
                (self.lib.pw_context_destroy)(self.context);
            }
            (self.lib.pw_thread_loop_destroy)(self.thread);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_what_a_format_says() {
        assert_eq!(property(&WANTED, VIDEO_FORMAT).unwrap()[0], BGRX);
        assert_eq!(property(&WANTED, VIDEO_SIZE).unwrap()[..2], [1920, 1080]);
        assert_eq!(property(&WANTED, 2).unwrap()[0], 1);
        assert_eq!(property(&WANTED, 99), None);
        for len in 0..WANTED.len() {
            let _ = property(&WANTED[..len], 99); // cut off is no harm
        }
        for pod in [&WANTED[..], &MEMORY, &CROPPED] {
            assert_eq!(pod[0] as usize + 8, pod.len() * 4);
        }
    }

    #[test]
    fn copies_only_the_window() {
        // Three pixels in a row, and one that is only filling.
        let bytes: Vec<u8> = (0..32).collect();
        let mut to = Image::default();
        copy(BGRX, (3, 2), None, &bytes, 16, &mut to).unwrap();
        assert_eq!((to.width, to.height, to.bgra[12]), (3, 2, 16));
        copy(RGBA, (3, 2), Some([1, 1, 2, 1]), &bytes, 16, &mut to).unwrap();
        assert_eq!((to.width, to.height), (2, 1));
        assert_eq!(to.bgra, [22, 21, 20, 23, 26, 25, 24, 27]);
        assert!(copy(BGRX, (3, 2), Some([2, 0, 2, 1]), &bytes, 16, &mut to).is_none());
        assert!(copy(BGRX, (3, 3), None, &bytes, 16, &mut to).is_none());
    }
}
