//! Screens with ScreenCaptureKit. Windows are photographed one by one, without the cursor.

use std::{
    sync::mpsc::RecvTimeoutError,
    time::Duration,
};

use xcap::{FrameReceiver, Monitor, OutputSize, VideoRecorder, VideoRecorderOptions};

use super::{Capture, Image, Source, SourceKind, GONE};

/// macOS asks the first time, and lets the app see the screen only after a restart.
fn failed(e: impl std::fmt::Display) -> String {
    tracing::warn!("capture: {e}");
    "allow DuskHope to record the screen in the System Settings, then start it again".into()
}

pub fn sources() -> Result<Vec<Source>, String> {
    let mut found = Vec::new();
    for m in Monitor::all().map_err(failed)? {
        let name = m.friendly_name().or_else(|_| m.name()).unwrap_or_default();
        let size = format!("{}×{}", m.width().unwrap_or(0), m.height().unwrap_or(0));
        found.push(Source { kind: SourceKind::Screen, name: format!("{name} {size}"), id: m.id().map_err(failed)?.into() });
    }
    for w in xcap::Window::all().unwrap_or_default() {
        let (app, title) = (w.app_name().unwrap_or_default(), w.title().unwrap_or_default());
        let ours = w.pid().is_ok_and(|p| p == std::process::id());
        if let (Ok(id), false, false) = (w.id(), ours, title.trim().is_empty() || w.is_minimized().unwrap_or(true)) {
            found.push(Source { kind: SourceKind::Window, name: format!("{app}: {title}"), id: id.into() });
        }
    }
    Ok(found)
}

enum Mac {
    Screen { recorder: VideoRecorder, frames: FrameReceiver, first: bool },
    Window { id: u32, last: Vec<u8> },
}

pub fn open(source: &Source) -> Result<Box<dyn Capture>, String> {
    let id = source.id as u32;
    if source.kind == SourceKind::Window {
        return Ok(Box::new(Mac::Window { id, last: Vec::new() }));
    }
    let monitor = Monitor::all().map_err(failed)?.into_iter().find(|m| m.id().is_ok_and(|i| i == id)).ok_or("the screen is not there any more")?;
    let options = VideoRecorderOptions::default().fps(20).captures_cursor(true).excludes_own_windows(false).output_size(OutputSize::Logical);
    let (recorder, frames) = monitor.video_recorder_with_options(options).map_err(failed)?;
    recorder.start().map_err(failed)?;
    Ok(Box::new(Mac::Screen { recorder, frames, first: true }))
}

fn put(image: &mut Image, (width, height): (u32, u32), rgba: &[u8]) -> Result<bool, String> {
    let (width, height) = (width as usize, height as usize);
    if rgba.len() != width * height * 4 {
        return Err(failed("a picture of another size"));
    }
    image.resize(width, height);
    for (to, from) in image.bgra.as_chunks_mut::<4>().0.iter_mut().zip(rgba.as_chunks::<4>().0.iter()) {
        to.copy_from_slice(&[from[2], from[1], from[0], 255]);
    }
    Ok(true)
}

impl Capture for Mac {
    fn grab(&mut self, image: &mut Image) -> Result<bool, String> {
        match self {
            Self::Screen { frames, first, .. } => {
                let wait = if std::mem::take(first) { Duration::from_secs(3) } else { Duration::ZERO };
                match frames.recv_timeout(wait) {
                    Ok(f) => put(image, (f.width, f.height), &f.raw),
                    Err(RecvTimeoutError::Timeout) => Ok(false),
                    Err(RecvTimeoutError::Disconnected) => Err("the screen can't be captured".into()),
                }
            }
            Self::Window { id, last } => {
                let windows = xcap::Window::all().map_err(failed)?;
                let window = windows.iter().find(|w| w.id().is_ok_and(|i| i == *id)).ok_or(GONE)?;
                if window.is_minimized().unwrap_or(false) {
                    return Ok(false);
                }
                let shot = window.capture_image().map_err(failed)?;
                let size = shot.dimensions();
                let rgba = shot.into_raw();
                if *last == rgba {
                    return Ok(false);
                }
                *last = rgba;
                put(image, size, last)
            }
        }
    }
}

impl Drop for Mac {
    fn drop(&mut self) {
        if let Self::Screen { recorder, .. } = self {
            if let Err(e) = recorder.stop() {
                tracing::warn!("capture: {e}");
            }
        }
    }
}
