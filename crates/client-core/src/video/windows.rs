//! With the Graphics Capture API of Windows 10 and later.

use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use parking_lot::{Condvar, Mutex};
use windows_capture::{
    capture::{CaptureControl, Context, GraphicsCaptureApiHandler},
    frame::Frame,
    graphics_capture_api::InternalCaptureControl,
    monitor::Monitor,
    settings::{
        ColorFormat, CursorCaptureSettings, DirtyRegionSettings, DrawBorderSettings, GraphicsCaptureItemType, MinimumUpdateIntervalSettings,
        SecondaryWindowSettings, Settings,
    },
    window::Window,
};

use super::{Capture, Image, Source, SourceKind, GONE};

const FAILED: &str = "the screen can't be captured";

fn failed(e: impl std::fmt::Display) -> String {
    tracing::warn!("capture: {e}");
    FAILED.into()
}

pub fn sources() -> Result<Vec<Source>, String> {
    let mut found = Vec::new();
    for (i, m) in Monitor::enumerate().map_err(failed)?.into_iter().enumerate() {
        let name = m.name().unwrap_or_else(|_| (i + 1).to_string());
        let size = format!("{}×{}", m.width().unwrap_or(0), m.height().unwrap_or(0));
        found.push(Source { kind: SourceKind::Screen, name: format!("{name} {size}"), id: m.as_raw_hmonitor() as u64 });
    }
    // The ones in front come first.
    for w in Window::enumerate().map_err(failed)? {
        let name = w.title().unwrap_or_default();
        if w.is_valid() && !name.trim().is_empty() && w.process_id().is_ok_and(|p| p != std::process::id()) {
            found.push(Source { kind: SourceKind::Window, name, id: w.as_raw_hwnd() as u64 });
        }
    }
    Ok(found)
}

#[derive(Default)]
struct Last {
    image: Image,
    fresh: bool,
    closed: bool,
}

type Slot = Arc<(Mutex<Last>, Condvar)>;

struct Handler(Slot);

impl GraphicsCaptureApiHandler for Handler {
    type Flags = Slot;
    type Error = String;

    fn new(ctx: Context<Slot>) -> Result<Self, String> {
        Ok(Self(ctx.flags))
    }

    fn on_frame_arrived(&mut self, frame: &mut Frame, _: InternalCaptureControl) -> Result<(), String> {
        let (width, height) = (frame.width() as usize, frame.height() as usize);
        let mut buffer = frame.buffer().map_err(failed)?;
        let pitch = buffer.row_pitch() as usize;
        let bytes = buffer.as_raw_buffer();
        let mut last = self.0 .0.lock();
        last.image.resize(width, height);
        for (to, from) in last.image.bgra.chunks_exact_mut(width * 4).zip(bytes.chunks(pitch)) {
            to.copy_from_slice(&from[..width * 4]);
        }
        last.fresh = true;
        self.0 .1.notify_all();
        Ok(())
    }

    fn on_closed(&mut self) -> Result<(), String> {
        self.0 .0.lock().closed = true;
        self.0 .1.notify_all();
        Ok(())
    }
}

struct Graphics {
    slot: Slot,
    control: Option<CaptureControl<Handler, String>>,
}

fn start<T: TryInto<GraphicsCaptureItemType> + Copy + Send + 'static>(item: T, slot: &Slot) -> Result<CaptureControl<Handler, String>, String> {
    let with = |every, border| {
        let settings = Settings::new(
            item,
            CursorCaptureSettings::Default,
            border,
            SecondaryWindowSettings::Default,
            every,
            DirtyRegionSettings::Default,
            ColorFormat::Bgra8,
            slot.clone(),
        );
        Handler::start_free_threaded(settings)
    };
    // Not every Windows can do all of it.
    let seldom = MinimumUpdateIntervalSettings::Custom(Duration::from_millis(50));
    with(seldom, DrawBorderSettings::Default).or_else(|_| with(MinimumUpdateIntervalSettings::Default, DrawBorderSettings::Default)).map_err(failed)
}

pub fn open(source: &Source) -> Result<Box<dyn Capture>, String> {
    let slot = Slot::default();
    let raw = source.id as *mut std::ffi::c_void;
    let control = match source.kind {
        SourceKind::Screen => start(Monitor::from_raw_hmonitor(raw), &slot)?,
        SourceKind::Window => start(Window::from_raw_hwnd(raw), &slot)?,
        SourceKind::Asks | SourceKind::Camera => return Err("the screen can't be captured".into()),
    };
    let capture = Graphics { slot, control: Some(control) };
    // The first picture comes by itself, but not at once.
    let end = Instant::now() + Duration::from_secs(3);
    {
        let mut last = capture.slot.0.lock();
        while !last.fresh && !last.closed && !capture.slot.1.wait_until(&mut last, end).timed_out() {}
    }
    Ok(Box::new(capture))
}

impl Capture for Graphics {
    fn grab(&mut self, image: &mut Image) -> Result<bool, String> {
        let mut last = self.slot.0.lock();
        if last.closed {
            return Err(GONE.into());
        }
        if std::mem::take(&mut last.fresh) {
            std::mem::swap(&mut last.image, image);
            return Ok(true);
        }
        drop(last);
        if self.control.as_ref().is_some_and(CaptureControl::is_finished) {
            return Err(FAILED.into());
        }
        Ok(false)
    }
}

impl Drop for Graphics {
    fn drop(&mut self) {
        if let Some(Err(e)) = self.control.take().map(CaptureControl::stop) {
            tracing::warn!("capture: {e}");
        }
    }
}
