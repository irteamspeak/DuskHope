//! Device I/O via cpal (WASAPI on Windows). Everything inside the audio callbacks is
//! allocation-light and lock-short; the heavy lifting (Opus, crypto) happens on other threads.

use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::{Duration, Instant},
};

use anyhow::{bail, Context};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use crossbeam_channel::Sender;
use duskhope_protocol::FRAME_SAMPLES;
use parking_lot::Mutex;

use crate::{mixer::Mixer, sound::Resampler};

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Side {
    Input,
    Output,
}

/// A microphone or speaker to choose from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceName {
    /// Stays the same from one start of the app to the next.
    pub id: String,
    pub name: String,
}

/// Whether the microphone is chosen with care when the user leaves it to us, see [`automatic`]. Elsewhere it is
/// the system's: Linux does not tell which device that is, and on Windows the microphone and speakers of a
/// laptop look like one device.
pub const AUTOMATIC: bool = cfg!(target_os = "macos");
/// In place of the id of a microphone: whatever the system uses, even if it is the one of the headphones.
pub const SYSTEM: &str = "system";

/// The microphone and the speakers of wireless headphones have ids that differ only at the end.
fn same(a: &str, b: &str) -> bool {
    let root = |id: &str| id.trim_end_matches(":input").trim_end_matches(":output").to_string();
    root(a) == root(b)
}

const KINDS: [&str; 3] = ["BuiltIn", "AppleHDAEngineInput", "AppleUSBAudioEngine"];

/// The microphone in the computer, or else one on a cable, which is not that of the `speakers`. Never a phone
/// nearby or one that is only software: nobody would expect these.
fn apart(speakers: &str, all: &[String]) -> Option<String> {
    KINDS.iter().find_map(|kind| all.iter().find(|id| id.contains(kind) && !same(id, speakers))).cloned()
}

/// The microphone to use for these speakers, if it should not be the system's. Headphones that have to be both
/// sound like a telephone, so with them it is another one. Without another one they are both.
pub fn automatic(speakers: Option<&str>) -> Option<String> {
    if !AUTOMATIC {
        return None;
    }
    let id = |d: cpal::Device| Some(d.id().ok()?.to_string());
    let speakers = chosen(speakers).or_else(|| default(Side::Output)).and_then(id)?;
    if !same(&default(Side::Input).and_then(id)?, &speakers) {
        return None;
    }
    // What a device can do takes long to find out, and this is asked again and again: only for the few that count.
    let all = cpal::default_host().devices().ok()?.filter_map(|d| {
        let id = d.id().ok()?.to_string();
        (KINDS.iter().any(|k| id.contains(k)) && d.supports_input()).then_some(id)
    });
    let all: Vec<String> = all.collect();
    apart(&speakers, &all)
}

/// Where the system's own choice of device is played. On Linux that is ALSA's "default", which leads to
/// whatever sound server runs.
fn host() -> cpal::Host {
    #[cfg(target_os = "linux")]
    if let Ok(alsa) = cpal::host_from_id(cpal::HostId::Alsa) {
        return alsa;
    }
    cpal::default_host()
}

/// All microphones, or all speakers. Slow on some systems: not for the UI thread.
pub fn devices(side: Side) -> Vec<DeviceName> {
    // On Linux this is the sound server when there is one: it has better names than ALSA, and lets
    // other apps use the device too.
    let Ok(all) = cpal::default_host().devices() else { return Vec::new() };
    let mut out: Vec<DeviceName> = Vec::new();
    for d in all {
        let (Ok(id), Ok(about)) = (d.id(), d.description()) else { continue };
        let id = id.to_string();
        // Not devices: what a speaker plays, and ALSA's plugins.
        if id.ends_with(".monitor") || (id.starts_with("alsa:") && !id.starts_with("alsa:hw:")) {
            continue;
        }
        if if side == Side::Input { d.supports_input() } else { d.supports_output() } {
            out.push(DeviceName { id, name: about.name().trim().to_string() });
        }
    }
    out
}

/// The one that the system uses now. As in [`devices`], and like that not for the UI thread.
pub fn system_device(side: Side) -> Option<DeviceName> {
    let host = cpal::default_host();
    let d = if side == Side::Input { host.default_input_device() } else { host.default_output_device() }?;
    Some(DeviceName { id: d.id().ok()?.to_string(), name: d.description().ok()?.name().trim().to_string() })
}

/// An open device. `lost` is set once it stopped working and has to be opened again.
pub struct Device {
    _stream: cpal::Stream,
    side: Side,
    id: Option<cpal::DeviceId>,
    /// The one the user chose, or `None` for the one the system uses.
    wanted: Option<String>,
    lost: Arc<AtomicBool>,
    opened: Instant,
}

impl Device {
    /// Whether it stopped working after it had worked for a while, so opening it again at once
    /// should help. One that fails right after opening has to wait for the next check.
    pub fn broke(&self) -> bool {
        self.lost.load(Ordering::Relaxed) && self.opened.elapsed() > Duration::from_secs(2)
    }

    /// Whether it should be opened again: it failed, or it is no longer the right one.
    pub fn stale(&self, wanted: Option<&str>) -> bool {
        if self.lost.load(Ordering::Relaxed) || wanted != self.wanted.as_deref() {
            return true;
        }
        if self.stand_in() {
            return chosen(wanted).is_some(); // plugged in again
        }
        let current = default(self.side).and_then(|d| d.id().ok());
        matches!(wanted, None | Some(SYSTEM)) && current.is_some() && current != self.id
    }

    /// Used because the one the user chose is not there.
    pub fn stand_in(&self) -> bool {
        self.wanted.as_deref().is_some_and(|w| w != SYSTEM) && self.id.as_ref().map(ToString::to_string) != self.wanted
    }
}

fn default(side: Side) -> Option<cpal::Device> {
    let host = host();
    if side == Side::Input { host.default_input_device() } else { host.default_output_device() }
}

fn chosen(wanted: Option<&str>) -> Option<cpal::Device> {
    let id: cpal::DeviceId = wanted.filter(|w| *w != SYSTEM)?.parse().ok()?;
    cpal::host_from_id(id.host()).ok()?.device_by_id(&id)
}

/// Whether we can use samples as they are. A sound server converts whatever the device has.
fn takes_floats(dev: &cpal::Device, format: cpal::SampleFormat) -> bool {
    format == cpal::SampleFormat::F32 || dev.id().is_ok_and(|id| id.to_string().starts_with("pulseaudio:"))
}

fn on_error(what: &'static str, lost: &Arc<AtomicBool>) -> impl FnMut(cpal::Error) + Send + 'static {
    let lost = lost.clone();
    move |e| {
        use cpal::ErrorKind::{DeviceChanged, RealtimeDenied, Xrun};
        // These are only news; after anything else the stream may be dead.
        if matches!(e.kind(), DeviceChanged | RealtimeDenied | Xrun) {
            tracing::info!("{what}: {e}");
        } else {
            // It repeats until the device is closed.
            if !lost.swap(true, Ordering::Relaxed) {
                tracing::error!("{what} failed, opening again: {e}");
            }
        }
    }
}

pub fn start_capture(wanted: Option<String>, frames: Sender<Vec<f32>>) -> anyhow::Result<Device> {
    let lost = Arc::new(AtomicBool::new(false));
    let dev = chosen(wanted.as_deref()).or_else(|| default(Side::Input)).context("no microphone found")?;
    let cfg = dev.default_input_config().map_err(|e| anyhow::anyhow!("{e}"))?;
    if !takes_floats(&dev, cfg.sample_format()) {
        bail!("unsupported microphone sample format {:?}", cfg.sample_format());
    }
    let ch = cfg.channels() as usize;
    let mut rs = Resampler::<1>::new(cfg.sample_rate(), 48_000);
    let mut acc: Vec<f32> = Vec::with_capacity(FRAME_SAMPLES * 4);
    let stream = dev
        .build_input_stream(
            cfg.config(),
            move |data: &[f32], _| {
                let inv = 1.0 / ch as f32;
                rs.push(data.chunks_exact(ch).map(|f| [f.iter().sum::<f32>() * inv]));
                while let Some([s]) = rs.next() {
                    acc.push(s);
                }
                while acc.len() >= FRAME_SAMPLES {
                    let frame: Vec<f32> = acc.drain(..FRAME_SAMPLES).collect();
                    let _ = frames.try_send(frame);
                }
            },
            on_error("microphone", &lost),
            None,
        )
        .map_err(|e| anyhow::anyhow!("{e}"))?;
    stream.play().map_err(|e| anyhow::anyhow!("{e}"))?;
    Ok(Device { _stream: stream, side: Side::Input, id: dev.id().ok(), wanted, lost, opened: Instant::now() })
}

/// `played` gets everything that comes out of the speakers: left, right, left, …
pub fn start_playback(
    wanted: Option<String>,
    mixer: Arc<Mutex<Mixer>>,
    played: Sender<Vec<f32>>,
    deafened: Arc<AtomicBool>,
) -> anyhow::Result<Device> {
    let lost = Arc::new(AtomicBool::new(false));
    let dev = chosen(wanted.as_deref()).or_else(|| default(Side::Output)).context("no speakers found")?;
    let cfg = dev.default_output_config().map_err(|e| anyhow::anyhow!("{e}"))?;
    if !takes_floats(&dev, cfg.sample_format()) {
        bail!("unsupported output sample format {:?}", cfg.sample_format());
    }
    let ch = cfg.channels() as usize;
    let mut rs = Resampler::<2>::new(48_000, cfg.sample_rate());
    let mut frame = vec![0f32; FRAME_SAMPLES * 2];

    let stream = dev
        .build_output_stream(
            cfg.config(),
            move |out: &mut [f32], _| {
                let deaf = deafened.load(Ordering::Relaxed);
                for dst in out.chunks_exact_mut(ch) {
                    let [l, r] = loop {
                        if let Some(s) = rs.next() {
                            break s;
                        }
                        mixer.lock().mix_frame(&mut frame);
                        if deaf {
                            frame.fill(0.0);
                        }
                        let _ = played.try_send(frame.clone());
                        rs.push(frame.as_chunks::<2>().0.iter().copied());
                    };
                    let (l, r) = if deaf { (0.0, 0.0) } else { (l, r) };
                    match ch {
                        1 => dst[0] = (l + r) * 0.5,
                        _ => {
                            dst[0] = l;
                            dst[1] = r;
                            dst[2..].fill(0.0);
                        }
                    }
                }
            },
            on_error("speakers", &lost),
            None,
        )
        .map_err(|e| anyhow::anyhow!("{e}"))?;
    stream.play().map_err(|e| anyhow::anyhow!("{e}"))?;
    Ok(Device { _stream: stream, side: Side::Output, id: dev.id().ok(), wanted, lost, opened: Instant::now() })
}

#[cfg(test)]
mod tests {
    #[test]
    fn headphones_are_not_the_microphone_too() {
        let ids = |all: &[&str]| all.iter().map(ToString::to_string).collect::<Vec<_>>();
        let airpods = "coreaudio:AA-BB:output";
        assert!(super::same("coreaudio:AA-BB:input", airpods) && !super::same("coreaudio:AA-CC:input", airpods));
        let all = ids(&["coreaudio:AA-BB:input", "coreaudio:1234-iphone", "coreaudio:BlackHole2ch_UID", "coreaudio:AppleUSBAudioEngine:Blue:Yeti:1", "coreaudio:BuiltInMicrophoneDevice"]);
        assert_eq!(super::apart(airpods, &all).as_deref(), Some("coreaudio:BuiltInMicrophoneDevice"));
        assert_eq!(super::apart(airpods, &all[..4]).as_deref(), Some("coreaudio:AppleUSBAudioEngine:Blue:Yeti:1"));
        assert_eq!(super::apart(airpods, &all[..3]), None, "then the headphones are both");
        assert_eq!(super::apart(&all[3], &all[..4]), None);
    }

    #[test]
    #[ignore = "asks this computer, and opens nothing"]
    fn automatic_here() {
        for _ in 0..5 {
            let start = std::time::Instant::now();
            println!("{:?} after {:?}", super::automatic(None), start.elapsed());
        }
    }

    #[test]
    #[ignore = "prints this computer's devices"]
    fn list() {
        for side in [super::Side::Input, super::Side::Output] {
            println!("the system's: {:?}", super::system_device(side));
            let start = std::time::Instant::now();
            let all = super::devices(side);
            println!("{side:?} {:?} {all:#?}", start.elapsed());
        }
    }
}
