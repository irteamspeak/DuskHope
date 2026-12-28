//! Brings quiet people to about the loudness of everybody else. Microphones differ by 20 dB and more. Our own voice goes
//! through this before it is sent, and those of others before they are played: they may use TeamSpeak or an older version,
//! which send it as it is.

use crate::{rms, sound::limit};

/// How loud (RMS) the louder syllables are to be. All of what somebody says is some dB below that.
const TARGET: f32 = 0.16;
/// 18 dB. More would mostly be noise.
const MOST: f32 = 8.0;
/// Quieter than this, about -52 dB, nobody speaks.
const FLOOR: f32 = 0.0025;
/// So much louder at most from one frame to the next, 15 dB in a second.
const RISE: f32 = 1.035;

/// For one voice.
pub(crate) struct Leveler {
    /// How loud its louder syllables are.
    loud: f32,
    gain: f32,
}

impl Default for Leveler {
    fn default() -> Self {
        Self { loud: 0.0, gain: 1.0 }
    }
}

impl Leveler {
    /// One frame of 20 ms.
    pub fn level(&mut self, frame: &mut [f32]) {
        let now = rms(frame);
        if now > FLOOR {
            let part = if now > self.loud {
                0.2
            } else if now > self.loud / 4.0 {
                0.01
            } else {
                // A pause, or they went away from the microphone: only that takes long.
                0.0003
            };
            self.loud += (now - self.loud) * part;
        }
        let wanted = if self.loud > 0.0 { (TARGET / self.loud).clamp(1.0, MOST) } else { 1.0 };
        let before = self.gain;
        self.gain = wanted.min(before * RISE);
        if before == 1.0 && self.gain == 1.0 {
            return;
        }
        // Not at once, which would click.
        let step = (self.gain - before) / frame.len() as f32;
        for (i, s) in frame.iter_mut().enumerate() {
            *s = limit(*s * (before + step * i as f32));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use duskhope_protocol::FRAME_SAMPLES;

    /// Syllables with short pauses, in 20 ms frames, and the RMS of the last two seconds.
    fn say(l: &mut Leveler, secs: usize, loud: f32) -> f32 {
        let mut heard = Vec::new();
        for f in 0..secs * 50 {
            let mut frame: Vec<f32> = (0..FRAME_SAMPLES)
                .map(|i| {
                    let t = (f * FRAME_SAMPLES + i) as f32 / 48_000.0;
                    let buzz: f32 = (1..12).map(|h| (t * 140.0 * h as f32 * std::f32::consts::TAU).sin() / h as f32).sum();
                    loud * buzz * (t * 4.0 * std::f32::consts::PI).sin().max(0.0)
                })
                .collect();
            l.level(&mut frame);
            assert!(frame.iter().all(|s| s.abs() <= 1.0));
            if f >= (secs - 2) * 50 {
                heard.extend(frame);
            }
        }
        rms(&heard)
    }

    #[test]
    fn quiet_people_become_as_loud_as_others() {
        // 24 dB between the first and the last.
        let heard = [0.02, 0.05, 0.1, 0.3].map(|loud| say(&mut Leveler::default(), 6, loud));
        for (n, h) in heard.iter().enumerate() {
            assert!((0.06..0.2).contains(h), "{n}: {heard:?}");
        }
        // Somebody loud stays as they are.
        let mut same = Leveler::default();
        say(&mut same, 6, 0.4);
        assert_eq!(same.gain, 1.0);
    }

    #[test]
    fn follows_somebody_who_gets_louder_at_once_and_quieter_soon() {
        let mut l = Leveler::default();
        say(&mut l, 5, 0.03);
        assert!(l.gain > 3.0);
        say(&mut l, 2, 0.4);
        assert!(l.gain < 1.1, "{}", l.gain);
        say(&mut l, 12, 0.1);
        assert!(l.gain > 1.3, "{}", l.gain);
    }

    #[test]
    fn leaves_silence_and_what_is_far_quieter_alone() {
        let mut l = Leveler::default();
        say(&mut l, 5, 0.2);
        let gain = l.gain;
        for n in 0..50 * 60 {
            // Half a minute of nothing, and then of a fan.
            let mut noise: Vec<f32> = (0..FRAME_SAMPLES).map(|i| if n < 1500 { 0.0005 } else { 0.006 } * if i % 2 == 0 { 1.0 } else { -1.0 }).collect();
            l.level(&mut noise);
        }
        assert!(l.gain < gain * 2.0, "{gain} -> {}", l.gain);
    }
}
