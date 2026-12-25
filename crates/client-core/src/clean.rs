//! Cleans up the microphone: takes out what our own speakers play (echo) and steady background
//! noise. WebRTC's algorithms, by way of `sonora`.

use crossbeam_channel::Receiver;
use sonora::{
    config::{EchoCanceller, NoiseSuppression, NoiseSuppressionLevel},
    AudioProcessing, Config, StreamConfig,
};

/// The algorithms work on 10 ms at a time.
const BLOCK: usize = 480;

pub(crate) struct Cleaner {
    apm: AudioProcessing,
    /// What the speakers play, in mono.
    played: Receiver<Vec<f32>>,
    echo: bool,
    noise: bool,
}

impl Cleaner {
    pub fn new(played: Receiver<Vec<f32>>) -> Self {
        let mono = StreamConfig::new(48_000, 1);
        let apm = AudioProcessing::builder().config(Config::default()).capture_config(mono).render_config(mono).build();
        Self { apm, played, echo: false, noise: false }
    }

    /// Clean one microphone frame in place.
    pub fn clean(&mut self, frame: &mut [f32], echo: bool, noise: bool) {
        if (echo, noise) != (self.echo, self.noise) {
            (self.echo, self.noise) = (echo, noise);
            self.apm.apply_config(Config {
                echo_canceller: echo.then(EchoCanceller::default),
                noise_suppression: noise.then(|| NoiseSuppression { level: NoiseSuppressionLevel::High, ..Default::default() }),
                ..Default::default()
            });
        }
        let mut out = [0f32; BLOCK];
        // Also taken while nothing needs it, or it would be old by the time something does.
        for played in self.played.try_iter() {
            if echo {
                for block in played.as_chunks::<BLOCK>().0 {
                    let _ = self.apm.process_render_f32(&[block], &mut [&mut out]);
                }
            }
        }
        if echo || noise {
            for block in frame.as_chunks_mut::<BLOCK>().0 {
                if self.apm.process_capture_f32(&[&*block], &mut [&mut out]).is_ok() {
                    *block = out;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rms;
    use duskhope_protocol::FRAME_SAMPLES;

    /// Repeatable white noise.
    struct Noise(u32);

    impl Noise {
        fn next(&mut self) -> f32 {
            self.0 = self.0.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            self.0 as f32 / u32::MAX as f32 * 2.0 - 1.0
        }
    }

    /// Something like speech: a buzz that comes and goes four times a second.
    fn voice(i: usize, hz: f32) -> f32 {
        let t = i as f32 / 48_000.0;
        let buzz: f32 = (1..12).map(|h| (t * hz * h as f32 * std::f32::consts::TAU).sin() / h as f32).sum();
        0.15 * buzz * (t * 4.0 * std::f32::consts::PI).sin().max(0.0)
    }

    /// Runs `seconds` through a cleaner; `mic` and `speaker` make the samples. Returns how loud the
    /// last second was before and after.
    fn run(seconds: usize, echo: bool, noise: bool, mut mic: impl FnMut(usize) -> f32, speaker: impl Fn(usize) -> f32) -> (f32, f32) {
        let (tx, rx) = crossbeam_channel::unbounded();
        let mut c = Cleaner::new(rx);
        let (mut before, mut after) = (Vec::new(), Vec::new());
        for f in 0..seconds * 50 {
            let at = |i| f * FRAME_SAMPLES + i;
            tx.send((0..FRAME_SAMPLES).map(|i| speaker(at(i))).collect()).unwrap();
            let mut frame: Vec<f32> = (0..FRAME_SAMPLES).map(|i| mic(at(i))).collect();
            if f >= (seconds - 1) * 50 {
                before.extend_from_slice(&frame);
            }
            c.clean(&mut frame, echo, noise);
            if f >= (seconds - 1) * 50 {
                after.extend_from_slice(&frame);
            }
        }
        (rms(&before), rms(&after))
    }

    /// 120 ms from the speaker to the microphone, as on a phone.
    const DELAY: usize = 48 * 120;

    #[test]
    fn takes_out_the_echo_and_keeps_the_voice() {
        let theirs = |i| voice(i, 210.0);
        let echo = move |i: usize| if i < DELAY { 0.0 } else { 0.4 * theirs(i - DELAY) };
        let (before, after) = run(8, true, false, echo, theirs);
        assert!(after < before * 0.05, "echo {before} -> {after}");
        // Only we talk: it has to get through.
        let (before, after) = run(8, true, true, |i| voice(i, 130.0), |_| 0.0);
        assert!(after > before * 0.6, "voice {before} -> {after}");
    }

    #[test]
    fn takes_out_steady_noise() {
        let mut fan = Noise(1);
        let (before, after) = run(6, false, true, move |_| 0.02 * fan.next(), |_| 0.0);
        assert!(after < before * 0.25, "noise {before} -> {after}");
    }

    #[test]
    fn leaves_everything_alone_when_off() {
        let mut fan = Noise(1);
        let (before, after) = run(1, false, false, move |_| 0.02 * fan.next(), |_| 0.0);
        assert_eq!(before, after);
    }
}
