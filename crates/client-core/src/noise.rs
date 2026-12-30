//! Finds out by itself how loud somebody has to be to be sent with voice activation: a bit louder than the room.

/// About 11 dB more than the noise. What noise reduction leaves of a fan goes up and down by nearly that much.
const ABOVE: f32 = 3.5;
/// However quiet the room, breathing is not speech.
const LEAST: f32 = 0.005;
/// However loud it is, somebody who speaks up gets through.
const MOST: f32 = 0.06;
/// About 3 dB in a second, in frames of 20 ms. Speech has pauses, and is not taken for noise at that pace.
const RISE: f32 = 1.007;
/// How much of the way down it goes in each frame.
const FALL: f32 = 0.1;
/// Quieter than any room: the microphone is turned off, which says nothing about the noise.
const NOTHING: f32 = 1e-5;

/// Follows the background noise of one microphone.
pub(crate) struct Noise(f32);

impl Default for Noise {
    /// As if it had been set by hand to the usual value, until we know better.
    fn default() -> Self {
        Self(0.015 / ABOVE)
    }
}

impl Noise {
    /// Takes how loud (RMS) the next frame is.
    pub fn hear(&mut self, level: f32) {
        if level < NOTHING {
            return;
        }
        let next = if level < self.0 { self.0 + (level - self.0) * FALL } else { level.min(self.0 * RISE) };
        self.0 = next.clamp(LEAST / ABOVE, MOST / ABOVE);
    }

    /// What is louder than this is sent.
    pub fn threshold(&self) -> f32 {
        self.0 * ABOVE
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// How much of `secs` seconds is sent, with the 300 ms after each sound. `level` gets the time in seconds.
    fn sent(n: &mut Noise, secs: usize, level: impl Fn(f32) -> f32) -> f32 {
        let frames = secs * 50;
        let mut hangover = 0;
        let open = (0..frames).filter(|f| {
            let now = level(*f as f32 / 50.0);
            n.hear(now);
            hangover = if now > n.threshold() { 15 } else { hangover - 1 };
            hangover > 0
        });
        open.count() as f32 / frames as f32
    }

    /// Syllables over the noise of a room, with a pause for breath every three seconds.
    fn speech(loud: f32, room: f32) -> impl Fn(f32) -> f32 {
        move |t| if t % 3.0 > 2.6 { room } else { room.max(loud * (t * 4.0 * std::f32::consts::PI).sin().abs()) }
    }

    #[test]
    fn quiet_people_are_heard_in_a_quiet_room() {
        let mut n = Noise::default();
        sent(&mut n, 2, |_| 0.0008);
        // With the marker where it was before, at 0.015, nothing of this was sent.
        assert!(sent(&mut n, 60, speech(0.012, 0.0008)) > 0.9);
    }

    #[test]
    fn a_fan_is_not_sent_for_long_and_speech_over_it_is() {
        let mut n = Noise::default();
        sent(&mut n, 5, |_| 0.001);
        let fan = |t: f32| 0.012 * (1.0 + 0.2 * (t * 37.0).sin());
        sent(&mut n, 8, fan);
        assert_eq!(sent(&mut n, 30, fan), 0.0);
        assert!(sent(&mut n, 60, speech(0.12, 0.012)) > 0.5);
        // It is turned off, and quiet people are heard again soon.
        sent(&mut n, 1, |_| 0.001);
        assert!(n.threshold() < LEAST * 1.01, "{}", n.threshold());
    }

    #[test]
    fn talking_for_long_does_not_shut_the_microphone() {
        let mut n = Noise::default();
        let first = sent(&mut n, 10, speech(0.05, 0.002));
        let later = (0..10).map(|_| sent(&mut n, 60, speech(0.05, 0.002))).fold(1.0, f32::min);
        assert!(later > first - 0.05, "{first} -> {later}");
    }

    #[test]
    fn speaking_up_always_works_and_a_microphone_that_is_off_changes_nothing() {
        let mut n = Noise::default();
        sent(&mut n, 120, |_| 0.5);
        assert!(n.threshold() <= MOST * 1.001);
        let before = n.threshold();
        sent(&mut n, 60, |_| 0.0);
        assert_eq!(n.threshold(), before);
    }
}
