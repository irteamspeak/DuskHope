//! Per-speaker jitter buffer + Opus decoding + stereo mixing.
//!
//! The mixer is the single place where decoded voices become the output signal, which is
//! also where the side that somebody is heard from is applied.

use std::{
    collections::{BTreeMap, HashMap},
    time::{Duration, Instant},
};

use duskhope_protocol::{UserId, FRAME_SAMPLES};

use crate::sound::{limit, Player};

/// Frames to collect before starting playback of a talk spurt (jitter buffer depth).
const PREBUFFER: usize = 2;
/// Queue length above which we drop old audio to cap latency.
const MAX_QUEUED: usize = 8;
/// Hard limit on queued packets (1 s), for when nothing is playing them.
const MAX_WAITING: usize = 50;
/// A sequence jump larger than this is treated as silence, not loss.
const MAX_GAP: u64 = 5;
const SPEAKING_HOLD: Duration = Duration::from_millis(200);

struct Peer {
    dec: audiopus::coder::Decoder,
    q: BTreeMap<u64, Vec<u8>>,
    next: Option<u64>,
    starve: u32,
    last_rx: Instant,
    side: Side,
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
    fn new() -> Option<Self> {
        Some(Self {
            dec: audiopus::coder::Decoder::new(audiopus::SampleRate::Hz48000, audiopus::Channels::Mono).ok()?,
            q: BTreeMap::new(),
            next: None,
            starve: 0,
            last_rx: Instant::now(),
            side: Side::default(),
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

    fn pull(&mut self, out: &mut [f32]) -> bool {
        if self.next.is_none() {
            if self.q.len() < PREBUFFER {
                return false;
            }
            self.next = self.q.keys().next().copied();
        }
        while self.q.len() > MAX_QUEUED {
            self.q.pop_first();
            self.next = self.q.keys().next().copied();
        }
        let next = self.next.unwrap();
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
            if k - next > MAX_GAP {
                self.next = Some(k);
                return self.pull(out);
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
        if self.starve > 3 {
            self.next = None;
            self.starve = 0;
        }
        false
    }
}

#[derive(Default)]
pub struct Mixer {
    peers: HashMap<UserId, Peer>,
    /// How loud we want people, where that is not 1. Peers come and go with their voice.
    pub(crate) volumes: HashMap<UserId, f32>,
    /// From which side people are heard, -1 to 1, where that is not the middle.
    pub(crate) places: HashMap<UserId, f32>,
    /// Our own soundboard clips, played back locally so we hear them too.
    pub(crate) sounds: Player,
    /// Apart from the soundboard, whose volume and "stop all" are not meant for these.
    pub(crate) cues: Player,
}

impl Mixer {
    pub fn push(&mut self, user: UserId, seq: u64, opus: &[u8]) {
        let peer = match self.peers.entry(user) {
            std::collections::hash_map::Entry::Occupied(e) => e.into_mut(),
            std::collections::hash_map::Entry::Vacant(v) => match Peer::new() {
                Some(p) => v.insert(p),
                None => return,
            },
        };
        peer.last_rx = Instant::now();
        peer.q.insert(seq, opus.to_vec());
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
                // Centre of the constant-power pan law.
                let gain = std::f32::consts::FRAC_1_SQRT_2 * self.volumes.get(user).copied().unwrap_or(1.0);
                let (near, far) = if p.side.pan < 0.0 { (0, 1) } else { (1, 0) };
                p.side.apply(&pcm, |i, a, b| {
                    out[2 * i + near] += a * gain;
                    out[2 * i + far] += b * gain;
                });
            }
        }
        if self.sounds.active() || self.cues.active() {
            pcm.fill(0.0);
            self.sounds.mix_into(&mut pcm);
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
