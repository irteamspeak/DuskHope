//! Cleans up the microphone: takes out what our own speakers play (echo) and steady background
//! noise. WebRTC's algorithms, by way of `sonora`.

use crossbeam_channel::Receiver;
use sonora::{
    config::{EchoCanceller, EchoCanceller3Config, NoiseSuppression, NoiseSuppressionLevel},
    AudioProcessing, Config, StreamConfig,
};

/// The algorithms work on 10 ms at a time.
const BLOCK: usize = 480;

/// How long the speakers have to be silent before nobody looks for their echo, in frames. That it does is most of what
/// a call costs, and it can come more than a second late.
const NO_ECHO: u32 = 100;

pub(crate) struct Cleaner {
    /// Each on its own, as only one of them can be left out for a while.
    echo: AudioProcessing,
    noise: AudioProcessing,
    /// What the speakers play: left, right, left, …
    played: Receiver<Vec<f32>>,
    /// Frames since they last played anything.
    silent: u32,
    /// Frames that went through `echo` since.
    looked: u32,
}

fn processing(config: Config) -> AudioProcessing {
    // Both sides of the speakers: somebody who is heard from one side reaches the microphone another way.
    // As long as both are the same it works with one.
    AudioProcessing::builder()
        .config(config)
        .capture_config(StreamConfig::new(48_000, 1))
        .render_config(StreamConfig::new(48_000, 2))
        .echo_canceller3_config(tuning())
        .build()
}

impl Cleaner {
    pub fn new(played: Receiver<Vec<f32>>) -> Self {
        let noise = NoiseSuppression { level: NoiseSuppressionLevel::High, ..Default::default() };
        Self {
            echo: processing(Config { echo_canceller: Some(EchoCanceller::default()), ..Default::default() }),
            noise: processing(Config { noise_suppression: Some(noise), ..Default::default() }),
            played,
            silent: NO_ECHO,
            looked: 0,
        }
    }

    /// There is no microphone right now. What is played meanwhile must not pile up, or it would be taken for
    /// what is played once there is one again.
    pub fn skip(&mut self) {
        self.played.try_iter().for_each(drop);
    }

    /// Clean one microphone frame in place.
    pub fn clean(&mut self, frame: &mut [f32], echo: bool, noise: bool) {
        let mut unused = [[0f32; BLOCK]; 2];
        let before = self.looked > 0;
        // Also taken while nothing needs it, or it would be old by the time something does.
        for played in self.played.try_iter() {
            self.silent = if played.iter().any(|s| *s != 0.0) { 0 } else { self.silent.saturating_add(1) };
            if echo && (before || self.silent < NO_ECHO) {
                for block in played.as_chunks::<{ BLOCK * 2 }>().0 {
                    let sides = [0, 1].map(|side| std::array::from_fn::<f32, BLOCK, _>(|i| block[i * 2 + side]));
                    let [left, right] = &mut unused;
                    let _ = self.echo.process_render_f32(&[&sides[0], &sides[1]], &mut [left, right]);
                }
            }
        }
        let now = self.silent < NO_ECHO;
        let mut out = [0f32; BLOCK];
        if !echo {
            self.looked = 0;
        } else if before || now {
            // The first one only pushes out what is left from the last time.
            self.looked = if now { self.looked.saturating_add(1) } else { 0 };
            for (n, block) in frame.as_chunks_mut::<BLOCK>().0.iter_mut().enumerate() {
                if self.echo.process_capture_f32(&[&*block], &mut [&mut out]).is_err() {
                    continue;
                }
                // It is a little later than what was not looked at. Without a transition that would click.
                for (i, (was, cleaned)) in block.iter_mut().zip(out).enumerate() {
                    let part = if n > 0 { 1.0 } else { i as f32 / BLOCK as f32 };
                    let part = match self.looked {
                        0 => 1.0 - part,
                        1 => 0.0,
                        2 => part,
                        _ => 1.0,
                    };
                    *was = cleaned * part + *was * (1.0 - part);
                }
            }
        }
        if noise {
            for block in frame.as_chunks_mut::<BLOCK>().0 {
                if self.noise.process_capture_f32(&[&*block], &mut [&mut out]).is_ok() {
                    *block = out;
                }
            }
        }
    }
}

/// WebRTC looks for the echo up to half a second after it was played. Televisions, wireless speakers and some
/// sound servers take longer, and then nothing at all was taken out. Looking twice as far would cost almost
/// twice the CPU, so it looks at half the rate; and because less detail is easier to mistake for an echo, it has
/// to be surer, or with headphones it would take away from our own voice.
fn tuning() -> EchoCanceller3Config {
    let mut c = EchoCanceller3Config::default();
    c.delay.num_filters = 10;
    c.delay.down_sampling_factor = 8;
    c.delay.delay_selection_thresholds.initial = 10;
    c.delay.delay_selection_thresholds.converged = 25;
    c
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

    /// Runs `seconds` through a cleaner; `mic` and `speakers` make the samples. Returns how loud the
    /// last second was before and after.
    fn run(seconds: usize, echo: bool, noise: bool, mut mic: impl FnMut(usize) -> f32, speakers: impl Fn(usize) -> [f32; 2]) -> (f32, f32) {
        let (tx, rx) = crossbeam_channel::unbounded();
        let mut c = Cleaner::new(rx);
        let (mut before, mut after) = (Vec::new(), Vec::new());
        for f in 0..seconds * 50 {
            let at = |i| f * FRAME_SAMPLES + i;
            tx.send((0..FRAME_SAMPLES).flat_map(|i| speakers(at(i))).collect()).unwrap();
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
        let (before, after) = run(8, true, false, echo, |i| [theirs(i); 2]);
        assert!(after < before * 0.05, "echo {before} -> {after}");
        // Only we talk: it has to get through.
        let (before, after) = run(8, true, true, |i| voice(i, 130.0), |_| [0.0; 2]);
        assert!(after > before * 0.6, "voice {before} -> {after}");
    }

    /// Syllables that never repeat, unlike those of [`voice`]: that would hide a wrong delay.
    fn talk(seed: u32, len: usize) -> Vec<f32> {
        let mut random = Noise(seed);
        let mut out = Vec::with_capacity(len);
        while out.len() < len {
            let mut between = |least: f32, most: f32| least + (random.next() + 1.0) * 0.5 * (most - least);
            let (n, hz, loud) = (between(4e3, 14e3), between(90.0, 260.0), between(0.05, 0.2));
            out.extend((0..n as usize).map(|i| {
                let t = i as f32 / 48_000.0;
                let buzz: f32 = (1..12).map(|h| (t * hz * h as f32 * std::f32::consts::TAU).sin() / h as f32).sum();
                loud * (buzz + 0.3 * random.next()) * (i as f32 / n * std::f32::consts::PI).sin()
            }));
        }
        out.truncate(len);
        out
    }

    #[test]
    fn finds_a_late_echo() {
        // 800 ms, as with a television.
        const LATE: usize = 48 * 800;
        let theirs = talk(7, 48_000 * 9);
        let echo = |i: usize| if i < LATE { 0.0 } else { 0.4 * theirs[i - LATE] };
        let (before, after) = run(9, true, false, echo, |i| [theirs[i]; 2]);
        assert!(after < before * 0.02, "echo {before} -> {after}");
    }

    #[test]
    fn takes_out_the_echo_at_once_after_a_silence() {
        // Nobody spoke for four seconds, and it did not look. The last second is the one after that.
        let theirs = talk(7, 48_000 * 13);
        let play = |i: usize| if (8..12).contains(&(i / 48_000)) { 0.0 } else { theirs[i] };
        let echo = |i: usize| if i < DELAY { 0.0 } else { 0.4 * play(i - DELAY) };
        let (before, after) = run(13, true, false, echo, |i| [play(i); 2]);
        assert!(after < before * 0.05, "echo {before} -> {after}");
    }

    #[test]
    fn our_voice_goes_on_while_the_others_stop_and_begin() {
        let theirs = talk(7, 48_000 * 12);
        let play = |i: usize| if (i / 48_000 / 3).is_multiple_of(2) { 0.0 } else { theirs[i] };
        let (tx, rx) = crossbeam_channel::unbounded();
        let (mut c, mut last, mut jump) = (Cleaner::new(rx), 0f32, 0f32);
        for f in 0..12 * 50 {
            tx.send((0..FRAME_SAMPLES).flat_map(|i| [play(f * FRAME_SAMPLES + i); 2]).collect()).unwrap();
            // A low tone, whose steps are small.
            let mut frame: Vec<f32> = (0..FRAME_SAMPLES).map(|i| 0.3 * ((f * FRAME_SAMPLES + i) as f32 * 0.02).sin()).collect();
            c.clean(&mut frame, true, false);
            for s in frame {
                jump = jump.max((s - last).abs());
                last = s;
            }
        }
        assert!(jump < 0.02, "a click of {jump}");
    }

    #[test]
    fn takes_out_people_on_different_sides() {
        // They take turns, each from one side, and each side has its own way to the microphone. It takes a while
        // to learn both.
        let theirs = talk(7, 48_000 * 20);
        let sides = |i: usize| if (i / 48_000).is_multiple_of(2) { [theirs[i], 0.3 * theirs[i]] } else { [0.3 * theirs[i], theirs[i]] };
        let echo = |i: usize| if i < DELAY + 200 { 0.0 } else { 0.4 * sides(i - DELAY)[0] - 0.3 * sides(i - DELAY - 200)[1] };
        let (before, after) = run(20, true, false, echo, sides);
        assert!(after < before * 0.04, "echo {before} -> {after}");
    }

    #[test]
    fn takes_out_steady_noise() {
        let mut fan = Noise(1);
        let (before, after) = run(6, false, true, move |_| 0.02 * fan.next(), |_| [0.0; 2]);
        assert!(after < before * 0.25, "noise {before} -> {after}");
    }

    #[test]
    fn leaves_everything_alone_when_off() {
        let mut fan = Noise(1);
        let (before, after) = run(1, false, false, move |_| 0.02 * fan.next(), |_| [0.0; 2]);
        assert_eq!(before, after);
    }
}
