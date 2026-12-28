//! Per-speaker jitter buffer + Opus decoding + stereo mixing.
//!
//! The mixer is the single place where decoded voices become the output signal, which is
//! also where the side that somebody is heard from is applied.

use std::{
    collections::{BTreeMap, HashMap, VecDeque},
    time::{Duration, Instant},
};

use duskhope_protocol::{voice::{Frames, Window, MAX_FRAMES}, ShareId, UserId, FRAME_SAMPLES};

use crate::{level::Leveler, sound::{limit, Player}};

/// Frames to collect before a talk spurt is played, on a connection that is even, and at most.
const PREBUFFER: usize = 2;
const MAX_PREBUFFER: usize = 20;
/// This many frames more than that, and old audio is dropped to cap latency.
const MAX_EXTRA: usize = 6;
/// Hard limit on queued packets (1 s), for when nothing is playing them.
const MAX_WAITING: usize = 50;
/// A sequence jump larger than this is treated as silence, not loss. One packet can hold that many frames.
const MAX_GAP: u64 = 6;
/// While nothing comes, so many frames are made up at least and at most, before it counts as silence.
const MADE_UP: (usize, usize) = (3, 6);
const SPEAKING_HOLD: Duration = Duration::from_millis(200);

/// How unevenly somebody's packets arrive, and so how many frames have to wait before they are played.
struct Jitter {
    /// The least and the most delay in this talk spurt, in ms, against a clock that starts anywhere.
    spurt: Option<(f64, f64)>,
    last: Option<Instant>,
    started: Instant,
    frames: usize,
    /// The most that was needed since `since`.
    needed: usize,
    since: Instant,
}

impl Jitter {
    const FRAME_MS: f64 = 20.0;
    /// Nothing for so long is silence, or the connection stood still. If it did, what comes next comes all
    /// at once, and that shows below.
    const PAUSE: Duration = Duration::from_millis(150);
    /// And so much longer for each frame more that comes with one packet.
    const PER_FRAME: Duration = Duration::from_millis(40);
    /// How long it has to go better before less waits.
    const CALM: Duration = Duration::from_secs(8);

    fn new(now: Instant) -> Self {
        Self { spurt: None, last: None, started: now, frames: PREBUFFER, needed: PREBUFFER, since: now }
    }

    /// `together`: how many came with it.
    fn arrived(&mut self, seq: u64, together: usize, now: Instant) {
        let delay = (now - self.started).as_secs_f64() * 1000.0 - seq as f64 * Self::FRAME_MS;
        let pause = Self::PAUSE + Self::PER_FRAME * (together - 1) as u32;
        if self.last.replace(now).is_none_or(|l| now - l >= pause) {
            self.spurt = None;
        }
        let (least, most) = self.spurt.map_or((delay, delay), |(a, b)| (a.min(delay), b.max(delay)));
        self.spurt = Some((least, most));
        // A few ms are only the clocks.
        let frames = 1 + ((most - least - 4.0).max(0.0) / Self::FRAME_MS).ceil() as usize;
        self.needed = self.needed.max(frames.clamp(PREBUFFER, MAX_PREBUFFER));
        self.frames = self.frames.max(self.needed);
        if now - self.since >= Self::CALM {
            // Not all at once: it may have been bad for a reason that comes back.
            self.frames -= (self.frames - self.needed).div_ceil(2);
            (self.needed, self.since, self.spurt) = (PREBUFFER, now, None);
        }
    }
}

/// The sound of a shared screen, on its way to our speakers. It comes in order, but not evenly.
pub struct Stream {
    pcm: VecDeque<[f32; 2]>,
    playing: bool,
    pub volume: f32,
    /// Any has come.
    pub came: bool,
}

impl Default for Stream {
    fn default() -> Self {
        Self { pcm: VecDeque::new(), playing: false, volume: 1.0, came: false }
    }
}

impl Stream {
    const START: usize = 5 * FRAME_SAMPLES;
    const MOST: usize = 25 * FRAME_SAMPLES;

    pub fn push(&mut self, some: &[f32]) {
        self.came = true;
        self.pcm.extend(some.as_chunks::<2>().0);
        if self.pcm.len() > Self::MOST {
            self.pcm.drain(..self.pcm.len() - Self::START);
        }
    }

    fn mix_into(&mut self, out: &mut [f32]) {
        self.playing = self.pcm.len() >= if self.playing { 1 } else { Self::START };
        if !self.playing {
            return;
        }
        for (o, s) in out.as_chunks_mut::<2>().0.iter_mut().zip(self.pcm.drain(..self.pcm.len().min(FRAME_SAMPLES))) {
            o[0] += s[0] * self.volume;
            o[1] += s[1] * self.volume;
        }
    }
}

struct Peer {
    dec: audiopus::coder::Decoder,
    q: BTreeMap<u64, Vec<u8>>,
    next: Option<u64>,
    came: Window,
    starve: u32,
    last_rx: Instant,
    side: Side,
    leveler: Leveler,
    jitter: Jitter,
    /// Frames of playback since the first of a talk spurt came.
    waited: usize,
    /// How many frames after it came this talk spurt is played.
    depth: usize,
    /// The fewest that waited in the last while, and for how many frames we have looked.
    spare: (usize, u32),
}

/// Lets a voice come from one side, the way we hear it: later, duller and quieter in the other ear.
#[derive(Default)]
struct Side {
    /// -1.0 (left) … +1.0 (right)
    pan: f32,
    /// The end of the last frame, for the ear that hears it later.
    tail: [f32; Self::LATEST],
    /// State of the far ear's low-pass filter.
    dull: f32,
}

impl Side {
    /// 0.6 ms, about the width of a head.
    const LATEST: usize = 29;

    /// The frame at the near and at the far ear.
    fn apply(&mut self, pcm: &[f32; FRAME_SAMPLES], mut to: impl FnMut(usize, f32, f32)) {
        let much = self.pan.abs();
        let late = (much * Self::LATEST as f32).round() as usize;
        // At 0 both ears hear the same.
        let (quieter, smooth) = (1.0 - 0.45 * much, 0.6 * much);
        for (i, &near) in pcm.iter().enumerate() {
            let far = if i >= late { pcm[i - late] } else { self.tail[Self::LATEST + i - late] };
            self.dull = far * (1.0 - smooth) + self.dull * smooth;
            to(i, near, self.dull * quieter);
        }
        self.tail.copy_from_slice(&pcm[FRAME_SAMPLES - Self::LATEST..]);
    }
}

impl Peer {
    fn new(now: Instant) -> Option<Self> {
        Some(Self {
            dec: audiopus::coder::Decoder::new(audiopus::SampleRate::Hz48000, audiopus::Channels::Mono).ok()?,
            q: BTreeMap::new(),
            next: None,
            came: Window::default(),
            starve: 0,
            last_rx: now,
            side: Side::default(),
            leveler: Leveler::default(),
            jitter: Jitter::new(now),
            waited: 0,
            depth: 0,
            spare: (usize::MAX, 0),
        })
    }

    /// Decode one packet (or conceal/recover when `pkt` is None / `fec`). Zero-pads short frames.
    fn decode(&mut self, pkt: Option<&[u8]>, out: &mut [f32], fec: bool) -> bool {
        let input = match pkt {
            Some(p) => match audiopus::packet::Packet::try_from(p) {
                Ok(p) => Some(p),
                Err(_) => return false,
            },
            None => None,
        };
        let len = out.len();
        let Ok(sig) = audiopus::MutSignals::try_from(&mut out[..]) else { return false };
        match self.dec.decode_float(input, sig, fec) {
            Ok(n) => {
                out[n.min(len)..].fill(0.0);
                true
            }
            Err(_) => false,
        }
    }

    /// If for a while more waited than has to, leave a frame out, so that we hear people earlier again.
    fn hurry(&mut self, out: &mut [f32]) {
        self.spare = (self.spare.0.min(self.q.len()), self.spare.1 + 1);
        // Faster if it is a lot.
        if self.spare.1 < if self.depth > self.jitter.frames + 4 { 15 } else { 50 } {
            return;
        }
        let (least, _) = std::mem::replace(&mut self.spare, (usize::MAX, 0));
        let Some(next) = self.next.filter(|_| least > self.jitter.frames) else { return };
        if let Some(pkt) = self.q.remove(&next) {
            // The decoder has to hear it, or it would click.
            self.decode(Some(&pkt), out, false);
            self.next = Some(next + 1);
            self.depth = self.depth.saturating_sub(1);
        }
    }

    /// Whether it is the first time that a frame comes.
    fn first(&mut self, seq: u64) -> bool {
        self.came.first(seq).unwrap_or_else(|| {
            // Older than all of them: somebody counts from the start again.
            self.came = Window::default();
            self.came.first(seq);
            true
        })
    }

    fn pull(&mut self, out: &mut [f32]) -> bool {
        if self.next.is_none() {
            // What is shorter than that must be heard too.
            self.waited += usize::from(!self.q.is_empty());
            if self.q.len() < self.jitter.frames && self.waited <= self.jitter.frames {
                return false;
            }
            self.depth = self.waited.max(self.q.len());
            (self.waited, self.spare) = (0, (usize::MAX, 0));
            self.next = self.q.keys().next().copied();
        }
        while self.q.len() > self.jitter.frames + MAX_EXTRA {
            self.q.pop_first();
            self.next = self.q.keys().next().copied();
        }
        self.hurry(out);
        // Nobody spoke for a while, or there was nothing to play: see above.
        let Some(next) = self.next else { return false };
        while let Some(e) = self.q.first_entry() {
            if *e.key() < next {
                e.remove();
            } else {
                break;
            }
        }

        if let Some(pkt) = self.q.remove(&next) {
            self.next = Some(next + 1);
            self.starve = 0;
            return self.decode(Some(&pkt), out, false);
        }
        if let Some((&k, _)) = self.q.first_key_value() {
            if self.starve > 0 {
                // It did not come late but got lost, and its time was filled already.
                self.next = Some(k.min(next + u64::from(std::mem::take(&mut self.starve))));
                return self.pull(out);
            }
            if k - next > MAX_GAP {
                self.next = Some(k);
                return self.pull(out);
            }
            // It got worse in the middle of a sentence. Wait for this one: it may only be late, and so may
            // those after it.
            if self.depth < self.jitter.frames {
                self.depth += 1;
                return self.decode(None, out, false);
            }
            // Loss: recover from in-band FEC of the following packet when it is the very
            // next one, otherwise conceal.
            self.next = Some(next + 1);
            self.starve = 0;
            let ok = if k == next + 1 {
                let pkt = self.q.get(&k).cloned().unwrap_or_default();
                self.decode(Some(&pkt), out, true)
            } else {
                self.decode(None, out, false)
            };
            return ok;
        }
        // Underrun: wait briefly, then re-prime the jitter buffer.
        self.starve += 1;
        self.depth += 1;
        if self.starve as usize > self.jitter.frames.clamp(MADE_UP.0, MADE_UP.1) {
            self.next = None;
            self.starve = 0;
            return false;
        }
        // It fades away by itself.
        self.decode(None, out, false)
    }
}

#[derive(Default)]
pub struct Mixer {
    peers: HashMap<UserId, Peer>,
    /// How loud we want people, where that is not 1. Peers come and go with their voice.
    pub(crate) volumes: HashMap<UserId, f32>,
    /// The music bot, which is as loud as it should be. Its quiet parts are meant to be that.
    pub(crate) bot: Option<UserId>,
    /// From which side people are heard, -1 to 1, where that is not the middle.
    pub(crate) places: HashMap<UserId, f32>,
    /// What comes with the shared screens that we watch.
    pub(crate) streams: HashMap<ShareId, Stream>,
    /// Our own soundboard clips, played back locally so we hear them too.
    pub(crate) sounds: Player,
    ceiling: Leveler,
    /// Apart from the soundboard, whose volume and "stop all" are not meant for these.
    pub(crate) cues: Player,
    /// Wants to know when somebody begins to speak.
    pub(crate) watcher: Option<std::thread::Thread>,
}

impl Mixer {
    pub fn push(&mut self, user: UserId, seq: u64, opus: &[u8]) {
        self.push_at(user, &Frames::new(false, seq, &[opus]), Instant::now());
    }

    /// What came with one packet.
    pub fn push_at(&mut self, user: UserId, frames: &Frames, now: Instant) {
        let peer = match self.peers.entry(user) {
            std::collections::hash_map::Entry::Occupied(e) => e.into_mut(),
            std::collections::hash_map::Entry::Vacant(v) => match Peer::new(now) {
                Some(p) => v.insert(p),
                None => return,
            },
        };
        if peer.q.is_empty() && peer.next.is_none() {
            // It may be a while until the next look at who speaks.
            self.watcher.iter().for_each(std::thread::Thread::unpark);
        }
        peer.last_rx = now;
        let mut new = [None; MAX_FRAMES];
        for (new, (seq, opus)) in new.iter_mut().zip(frames.iter()) {
            *new = peer.first(seq).then_some((seq, opus));
        }
        let together = new.iter().flatten().count();
        for (seq, opus) in new.into_iter().flatten() {
            peer.jitter.arrived(seq, together, now);
            peer.q.insert(seq, opus.to_vec());
        }
        // Playback normally empties this; without a working speaker nothing does.
        while peer.q.len() > MAX_WAITING {
            peer.q.pop_first();
        }
    }

    /// Whose voice is arriving. Does not depend on playback, so it works without speakers too.
    pub fn speaking(&self) -> Vec<UserId> {
        let now = Instant::now();
        self.peers
            .iter()
            .filter(|(_, p)| now.duration_since(p.last_rx) < SPEAKING_HOLD)
            .map(|(&u, _)| u)
            .collect()
    }

    /// Mix one 20 ms stereo frame (interleaved L,R) into `out` (`FRAME_SAMPLES * 2` floats).
    pub fn mix_frame(&mut self, out: &mut [f32]) {
        out.fill(0.0);
        let mut pcm = [0f32; FRAME_SAMPLES];
        let now = Instant::now();
        for (user, p) in &mut self.peers {
            // Only between two sentences: a jump would click.
            if p.next.is_none() {
                let pan = self.places.get(user).map_or(0.0, |p| p.clamp(-1.0, 1.0));
                p.side = Side { pan, ..Default::default() };
            }
            if p.pull(&mut pcm) {
                if self.bot != Some(*user) {
                    p.leveler.level(&mut pcm);
                }
                // Centre of the constant-power pan law.
                let gain = std::f32::consts::FRAC_1_SQRT_2 * self.volumes.get(user).copied().unwrap_or(1.0);
                let (near, far) = if p.side.pan < 0.0 { (0, 1) } else { (1, 0) };
                p.side.apply(&pcm, |i, a, b| {
                    out[2 * i + near] += a * gain;
                    out[2 * i + far] += b * gain;
                });
            }
        }
        self.streams.values_mut().for_each(|s| s.mix_into(out));
        if self.sounds.active() || self.cues.active() {
            pcm.fill(0.0);
            self.sounds.mix_into(&mut pcm);
            self.ceiling.cap(&mut pcm);
            self.cues.mix_into(&mut pcm);
            for (o, s) in out.as_chunks_mut::<2>().0.iter_mut().zip(pcm.iter()) {
                // Like a voice in the middle.
                o[0] += s * std::f32::consts::FRAC_1_SQRT_2;
                o[1] += s * std::f32::consts::FRAC_1_SQRT_2;
            }
        }
        for s in out.iter_mut() {
            *s = limit(*s);
        }
        self.peers.retain(|_, p| now.duration_since(p.last_rx) < Duration::from_secs(30));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cues_ignore_the_soundboard_volume() {
        let mut m = Mixer::default();
        m.sounds.volume = 0.0;
        m.cues.play(0, crate::Cue::Joined.clip(), 1.0);
        m.sounds.stop_all();
        let mut out = [0f32; FRAME_SAMPLES * 2];
        m.mix_frame(&mut out);
        assert!(out.iter().any(|s| s.abs() > 0.05));
    }

    /// Plays packets that arrive with these delays, in ms, and returns for each second how many frames of
    /// it were missing or came too late, and how many waited at its end.
    fn heard(delays: impl Iterator<Item = u64>) -> Vec<(usize, usize)> {
        let start = Instant::now();
        let packet = &tone()[5];
        let mut arrivals: Vec<(u64, u64)> = delays.enumerate().map(|(i, d)| (i as u64 * 20 + d, i as u64)).collect();
        let end = arrivals.len() as u64 * 20;
        arrivals.sort_unstable();
        let (mut m, mut out) = (Mixer::default(), [0f32; FRAME_SAMPLES * 2]);
        let mut arrivals = arrivals.into_iter().peekable();
        let (mut seconds, mut missing) = (Vec::new(), 0);
        for ms in (0..end).step_by(20) {
            while let Some((at, seq)) = arrivals.next_if(|(at, _)| *at <= ms) {
                missing += usize::from(m.peers.get(&7).and_then(|p| p.next).is_some_and(|next| seq < next));
                m.push_at(7, &Frames::new(false, seq, &[packet]), start + Duration::from_millis(at));
            }
            m.mix_frame(&mut out);
            missing += usize::from(crate::rms(&out) < 0.001);
            if ms % 1000 == 980 {
                seconds.push((std::mem::take(&mut missing), m.peers[&7].q.len()));
            }
        }
        seconds
    }

    #[test]
    fn an_even_connection_is_not_made_to_wait() {
        let all = heard((0..500).map(|i| 30 + i % 3));
        assert!(all[1..].iter().all(|(missing, waiting)| *missing == 0 && *waiting <= PREBUFFER), "{all:?}");
    }

    #[test]
    fn a_bad_connection_gets_more_time_and_a_good_one_less_again() {
        // Every packet is up to 110 ms late, for 20 seconds. Then all is well.
        let late = |i: u64| if i < 1000 { 30 + i * 37 % 111 } else { 30 };
        let all = heard((0..6000).map(late));
        let missing = |s: std::ops::Range<usize>| all[s].iter().map(|(m, _)| m).sum::<usize>();
        assert!(missing(3..19) <= 2, "{all:?}");
        // What comes in time again shows how long we waited.
        assert!(all[21].1 >= 4, "{all:?}");
        assert!(all[119].1 <= PREBUFFER + 1, "{all:?}");
        assert!(missing(25..120) <= 2, "{all:?}");
    }

    /// Plays 20 seconds that come in packets with so many frames, of which some get lost, and returns how many
    /// frames were silent after the first second, and how many waited at the end.
    fn bundled(together: u64, again: u64, lost: impl Fn(u64) -> bool) -> (usize, usize) {
        let (start, packet) = (Instant::now(), &tone()[5]);
        let (mut m, mut out, mut silent) = (Mixer::default(), [0f32; FRAME_SAMPLES * 2], 0);
        for tick in 0..1000u64 {
            if tick % together == together - 1 && !lost(tick / together) {
                let frames = vec![&packet[..]; (together + again) as usize];
                m.push_at(7, &Frames::new(true, tick + 10, &frames), start + Duration::from_millis(tick * 20));
            }
            m.mix_frame(&mut out);
            silent += usize::from(tick > 50 && crate::rms(&out) < 0.001);
        }
        (silent, m.peers[&7].q.len())
    }

    #[test]
    fn many_frames_in_one_packet_are_played_without_a_gap() {
        let (silent, waiting) = bundled(6, 0, |_| false);
        assert!(silent == 0 && waiting <= 7, "{silent} {waiting}");
        // One of ten is lost, and what is missing is made up for.
        let (silent, waiting) = bundled(6, 0, |n| n % 10 == 9);
        assert!(silent < 60 && waiting <= 14, "{silent} {waiting}");
    }

    #[test]
    fn frames_that_come_twice_are_heard_once_and_fill_the_gaps() {
        assert_eq!(bundled(1, 1, |_| false), (0, 1));
        let (silent, waiting) = bundled(1, 1, |n| n % 7 == 3);
        assert!(silent == 0 && waiting <= 4, "{silent} {waiting}");
    }

    #[test]
    fn silence_is_not_a_bad_connection() {
        let mut j = Jitter::new(Instant::now());
        let start = j.started;
        // TeamSpeak does not count while nobody speaks.
        for seq in 0..200u64 {
            j.arrived(seq, 1, start + Duration::from_millis(seq * 20 + seq / 20 * 400));
        }
        assert_eq!(j.frames, PREBUFFER);
        // It stood still, and then all of it came at once.
        for seq in 200..220 {
            j.arrived(seq, 1, start + Duration::from_millis(210 * 20 + 9 * 400 + 200));
        }
        assert!(j.frames >= 10, "{}", j.frames);
    }

    #[test]
    fn a_short_word_is_heard_on_a_bad_connection_too() {
        let mut m = Mixer::default();
        m.push(7, 0, &tone()[5]);
        m.peers.get_mut(&7).unwrap().jitter.frames = MAX_PREBUFFER;
        let mut out = [0f32; FRAME_SAMPLES * 2];
        let heard = (0..MAX_PREBUFFER + 2).any(|_| {
            m.mix_frame(&mut out);
            crate::rms(&out) > 0.001
        });
        assert!(heard);
    }

    #[test]
    fn the_sound_of_a_screen_waits_a_little_and_keeps_its_sides() {
        let mut m = Mixer::default();
        let mut out = [0f32; FRAME_SAMPLES * 2];
        let piece: Vec<f32> = (0..FRAME_SAMPLES).flat_map(|_| [0.3, 0.1]).collect();
        for i in 1..=5 {
            m.mix_frame(&mut out);
            assert!(out.iter().all(|s| *s == 0.0));
            m.streams.entry(1).or_default().push(&piece);
            assert_eq!(m.streams[&1].pcm.len(), i * FRAME_SAMPLES);
        }
        m.mix_frame(&mut out);
        assert_eq!(&out[..2], &[0.3, 0.1]);
        for _ in 0..100 {
            m.streams.get_mut(&1).unwrap().push(&piece);
        }
        assert!(m.streams[&1].pcm.len() <= Stream::MOST, "nobody wants to hear it that late");
    }

    fn tone() -> Vec<Vec<u8>> {
        let enc = audiopus::coder::Encoder::new(audiopus::SampleRate::Hz48000, audiopus::Channels::Mono, audiopus::Application::Voip).unwrap();
        let mut packets = Vec::new();
        for f in 0..20 {
            let pcm: Vec<f32> = (0..FRAME_SAMPLES).map(|i| 0.2 * ((f * FRAME_SAMPLES + i) as f32 * 0.05).sin()).collect();
            let mut buf = [0u8; 480];
            let n = enc.encode_float(&pcm, &mut buf).unwrap();
            packets.push(buf[..n].to_vec());
        }
        packets
    }

    #[test]
    fn people_are_heard_from_their_side() {
        let ears = |pan: Option<f32>| {
            let mut m = Mixer::default();
            m.places.extend(pan.map(|p| (7, p)));
            let (mut out, mut ears) = ([0f32; FRAME_SAMPLES * 2], [Vec::new(), Vec::new()]);
            for (seq, p) in tone().iter().enumerate() {
                m.push(7, seq as u64, p);
                m.mix_frame(&mut out);
                for (i, s) in out.iter().enumerate() {
                    ears[i % 2].push(*s);
                }
            }
            ears.map(|e| e[e.len() / 2..].to_vec())
        };
        let [l, r] = ears(None);
        assert!(l == r);
        let (middle, [l, r]) = (crate::rms(&l), ears(Some(-1.0)));
        assert!((crate::rms(&l) - middle).abs() < 0.001 && crate::rms(&r) < 0.7 * middle, "louder on the left");
        // Where the two fit best is how much later the right ear hears it.
        let fit = |lag: usize| l.iter().zip(&r[lag..]).map(|(a, b)| a * b).sum::<f32>();
        let best = (0..60).max_by(|a, b| fit(*a).total_cmp(&fit(*b))).unwrap();
        assert!((27..=34).contains(&best), "{best}");
        // No clicks where frames meet.
        let jump = r.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0, f32::max);
        assert!(jump < 0.02, "{jump}");
        let [l2, r2] = ears(Some(1.0));
        assert!(l == r2 && r == l2);
    }

    #[test]
    fn people_have_their_own_volume() {
        let packets = tone();
        let loudness = |volume: Option<f32>| {
            let mut m = Mixer::default();
            m.volumes.extend(volume.map(|v| (7, v)));
            let (mut out, mut last) = ([0f32; FRAME_SAMPLES * 2], 0.0);
            for (seq, p) in packets.iter().enumerate() {
                m.push(7, seq as u64, p);
                m.mix_frame(&mut out);
                last = crate::rms(&out);
            }
            last
        };
        let normal = loudness(None);
        assert!(normal > 0.05);
        assert!((loudness(Some(0.5)) / normal - 0.5).abs() < 0.05);
        assert_eq!(loudness(Some(0.0)), 0.0);
    }

    /// Without a speaker nobody calls `mix_frame`: people must still show as speaking, and their
    /// voice must not pile up in memory.
    #[test]
    fn works_without_playback() {
        let mut m = Mixer::default();
        for seq in 0..1000 {
            m.push(7, seq, &[0; 4]);
        }
        assert_eq!(m.speaking(), [7]);
        assert_eq!(m.peers[&7].q.len(), MAX_WAITING);
        assert_eq!(*m.peers[&7].q.last_key_value().unwrap().0, 999);
    }
}
