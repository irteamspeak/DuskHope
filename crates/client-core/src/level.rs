//! Brings quiet people to about the loudness of everybody else, and keeps anybody from being far too loud. Microphones differ by 20 dB and more. Our own voice goes
//! through this before it is sent, and those of others before they are played: they may use TeamSpeak or an older version,
//! which send it as it is.

use crate::{rms, sound::limit};

/// How loud (RMS) the louder syllables are to be. All of what somebody says is some dB below that.
const TARGET: f32 = 0.16;
/// Nothing gets louder than this, about -14 dB: a scream, or a sound from a soundboard at full volume.
const CEILING: f32 = 0.2;
/// 18 dB. More would mostly be noise.
const MOST: f32 = 8.0;
/// Quieter than this, about -48 dB, nobody speaks.
const FLOOR: f32 = 0.004;
/// 5 ms: what is too loud has to be found before it hurts.
const BLOCK: usize = 240;
/// So much louder at most from one block to the next, 15 dB in a second.
const RISE: f32 = 1.0087;
/// It gets quieter within 1 ms. At once would click.
const FALL: usize = 48;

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
    /// Makes a voice louder if it is quiet, and nothing louder than the ceiling. One frame of 20 ms.
    pub fn level(&mut self, frame: &mut [f32]) {
        // Louder than that is all the same here, and would take long to forget.
        let now = rms(frame).min(TARGET);
        if now > FLOOR {
            let part = if now > self.loud {
                0.2
            } else if now > self.loud / 4.0 {
                0.01
            } else {
                // A pause, or what was loud was not their voice. That takes some seconds.
                0.006
            };
            self.loud += (now - self.loud) * part;
        }
        let wanted = if self.loud > 0.0 { (TARGET / self.loud).clamp(1.0, MOST) } else { 1.0 };
        self.apply(frame, wanted);
    }

    /// Only the ceiling, for what is not a voice.
    pub fn cap(&mut self, frame: &mut [f32]) {
        self.apply(frame, 1.0);
    }

    fn apply(&mut self, frame: &mut [f32], wanted: f32) {
        for block in frame.chunks_mut(BLOCK) {
            let before = self.gain;
            self.gain = wanted.min(before * RISE).min(CEILING / rms(block).max(f32::EPSILON));
            if before == 1.0 && self.gain == 1.0 {
                continue;
            }
            let over = if self.gain < before { FALL } else { block.len() } as f32;
            for (i, s) in block.iter_mut().enumerate() {
                *s = limit(*s * (before + (self.gain - before) * (i as f32 / over).min(1.0)));
            }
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
    }

    #[test]
    fn nothing_gets_too_loud_whoever_plays_it() {
        // Somebody quiet, who is made louder, plays the loudest there is. And the same without a voice before it.
        for quiet in [true, false] {
            let mut l = Leveler::default();
            let before = if quiet { say(&mut l, 6, 0.02) } else { 0.0 };
            if quiet {
                assert!(l.gain > 4.0);
            }
            for n in 0..100 {
                let mut blast: Vec<f32> = (0..FRAME_SAMPLES).map(|i| if i / 24 % 2 == 0 { 1.0 } else { -1.0 }).collect();
                if quiet { l.level(&mut blast) } else { l.cap(&mut blast) }
                // The first millisecond is where it gets quieter.
                for (b, block) in blast.chunks(FALL).enumerate().skip(usize::from(n == 0)) {
                    assert!(rms(block) <= CEILING * 1.01, "{n}/{b}: {}", rms(block));
                }
            }
            // Their voice is not lost after that: most of it is back soon, less than 6 dB below.
            if quiet {
                let heard = say(&mut l, 15, 0.02);
                assert!(heard > before / 2.0, "{before} -> {heard}");
            }
        }
    }

    #[test]
    fn a_normal_sound_stays_as_it_is() {
        let mut l = Leveler::default();
        let sound: Vec<f32> = (0..FRAME_SAMPLES).map(|i| 0.22 * (i as f32 * 0.05).sin()).collect();
        let mut frame = sound.clone();
        l.cap(&mut frame);
        assert_eq!(frame, sound);
    }

    #[test]
    fn follows_somebody_who_gets_louder_at_once_and_quieter_soon() {
        let mut l = Leveler::default();
        say(&mut l, 5, 0.03);
        assert!(l.gain > 3.0);
        let loud = say(&mut l, 2, 0.4);
        assert!(loud < CEILING, "{loud}");
        say(&mut l, 12, 0.1);
        assert!(l.gain > 1.3, "{}", l.gain);
    }

    #[test]
    fn silence_and_a_fan_do_not_make_it_louder() {
        let mut l = Leveler::default();
        say(&mut l, 5, 0.2);
        let gain = l.gain;
        for n in 0..50 * 60 {
            // Half a minute of nothing, and then of a fan.
            let mut noise: Vec<f32> = (0..FRAME_SAMPLES).map(|i| if n < 1500 { 0.0005 } else { 0.003 } * if i % 2 == 0 { 1.0 } else { -1.0 }).collect();
            l.level(&mut noise);
        }
        assert!(l.gain < gain * 2.0, "{gain} -> {}", l.gain);
    }
}
