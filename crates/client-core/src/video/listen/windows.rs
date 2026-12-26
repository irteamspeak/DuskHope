//! With WASAPI's process loopback, which there is since Windows 10 version 2004.

use std::{
    collections::VecDeque,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::sync_channel,
        Arc,
    },
    time::Duration,
};

use wasapi::{initialize_mta, AudioClient, Direction, SampleType, StreamMode, WaveFormat};

use super::{Heard, Listening, FAILED};

struct Loopback(Arc<AtomicBool>);

impl Listening for Loopback {}

impl Drop for Loopback {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

/// Until `stop`. `ready` hears once whether it works.
fn run(heard: &mut Heard, stop: &AtomicBool, ready: &dyn Fn()) -> Result<(), Box<dyn std::error::Error>> {
    initialize_mta().ok()?;
    let format = WaveFormat::new(32, 32, SampleType::Float, 48_000, 2, None);
    // All but us, and what we started.
    let mut client = AudioClient::new_application_loopback_client(std::process::id(), false)?;
    let mode = StreamMode::EventsShared { autoconvert: true, buffer_duration_hns: 200_000 };
    client.initialize_client(&format, Direction::Capture, mode, None)?;
    let event = client.set_get_eventhandle()?;
    let capture = client.get_audiocaptureclient()?;
    client.start_stream()?;
    ready();
    let mut bytes = VecDeque::new();
    while !stop.load(Ordering::Relaxed) {
        // While nothing plays, nothing comes.
        if event.wait_for_event(100).is_err() {
            continue;
        }
        while capture.get_next_packet_size()?.unwrap_or(0) > 0 {
            capture.read_from_device_to_deque(&mut bytes)?;
        }
        let whole = bytes.len() / 8 * 8;
        let some: Vec<u8> = bytes.drain(..whole).collect();
        let floats: Vec<f32> = some.as_chunks::<4>().0.iter().map(|b| f32::from_le_bytes(*b)).collect();
        if !floats.is_empty() {
            heard(&floats);
        }
    }
    client.stop_stream()?;
    Ok(())
}

pub fn listen(mut heard: Heard) -> Result<Box<dyn Listening>, String> {
    let stop = Arc::new(AtomicBool::new(false));
    let (tx, rx) = sync_channel(1);
    let on = stop.clone();
    let work = move || {
        let ready = || _ = tx.try_send(true);
        if let Err(e) = run(&mut heard, &on, &ready) {
            tracing::warn!("sound of the computer: {e}");
            let _ = tx.try_send(false);
        }
    };
    std::thread::Builder::new().name("computer-sound".into()).spawn(work).map_err(|e| e.to_string())?;
    let listening = Loopback(stop);
    match rx.recv_timeout(Duration::from_secs(5)) {
        Ok(true) => Ok(Box::new(listening)),
        _ => Err(FAILED.into()),
    }
}
