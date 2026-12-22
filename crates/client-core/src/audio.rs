//! Device I/O via cpal (WASAPI on Windows). Everything inside the audio callbacks is
//! allocation-light and lock-short; the heavy lifting (Opus, crypto) happens on other threads.

use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};

use anyhow::{bail, Context};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use crossbeam_channel::Sender;
use duskhope_protocol::FRAME_SAMPLES;
use parking_lot::Mutex;

use crate::{mixer::Mixer, sound::Resampler};

/// An open device. `lost` is set once it stopped working and has to be opened again.
pub struct Device {
    _stream: cpal::Stream,
    id: Option<cpal::DeviceId>,
    lost: Arc<AtomicBool>,
}

impl Device {
    /// Whether it should be opened again: it failed, or the user has since picked another one.
    pub fn stale(&self, current: Option<cpal::DeviceId>) -> bool {
        self.lost.load(Ordering::Relaxed) || (current.is_some() && current != self.id)
    }
}

pub fn current_input() -> Option<cpal::DeviceId> {
    cpal::default_host().default_input_device()?.id().ok()
}

pub fn current_output() -> Option<cpal::DeviceId> {
    cpal::default_host().default_output_device()?.id().ok()
}

fn on_error(what: &'static str, lost: &Arc<AtomicBool>) -> impl FnMut(cpal::Error) + Send + 'static {
    let lost = lost.clone();
    move |e| {
        use cpal::ErrorKind::{DeviceChanged, RealtimeDenied, Xrun};
        // These are only news; after anything else the stream may be dead.
        if matches!(e.kind(), DeviceChanged | RealtimeDenied | Xrun) {
            tracing::info!("{what}: {e}");
        } else {
            tracing::error!("{what} failed: {e}");
            lost.store(true, Ordering::Relaxed);
        }
    }
}

pub fn start_capture(frames: Sender<Vec<f32>>) -> anyhow::Result<Device> {
    let lost = Arc::new(AtomicBool::new(false));
    let dev = cpal::default_host().default_input_device().context("no microphone found")?;
    let cfg = dev.default_input_config().map_err(|e| anyhow::anyhow!("{e}"))?;
    if cfg.sample_format() != cpal::SampleFormat::F32 {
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
    Ok(Device { _stream: stream, id: dev.id().ok(), lost })
}

pub fn start_playback(
    mixer: Arc<Mutex<Mixer>>,
    deafened: Arc<AtomicBool>,
) -> anyhow::Result<Device> {
    let lost = Arc::new(AtomicBool::new(false));
    let dev = cpal::default_host().default_output_device().context("no speakers found")?;
    let cfg = dev.default_output_config().map_err(|e| anyhow::anyhow!("{e}"))?;
    if cfg.sample_format() != cpal::SampleFormat::F32 {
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
                        rs.push(frame.chunks_exact(2).map(|f| [f[0], f[1]]));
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
    Ok(Device { _stream: stream, id: dev.id().ok(), lost })
}
