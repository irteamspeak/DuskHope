//! Soundboard: decode audio files to clips, and play clips on top of a live signal.
//!
//! A playing clip is mixed into our own outgoing voice (see `encode_loop`), so it needs nothing
//! from the server and everyone in the channel hears it, on DuskHope and TeamSpeak alike.

use std::{fs::File, path::Path, sync::Arc};

use anyhow::{bail, Context};
use symphonia::core::{
    codecs::audio::AudioDecoderOptions,
    errors::Error,
    formats::{probe::Hint, FormatOptions, TrackType},
    io::MediaSourceStream,
    meta::MetadataOptions,
};

const RATE: u32 = 48_000;
/// Clips are held decoded in memory (about 11 MB per minute), so keep them short.
pub const MAX_CLIP_SECS: u32 = 120;
/// Starting another sound beyond this many drops the oldest one.
const MAX_PLAYING: usize = 8;
/// Loudness (RMS) clips are levelled to: about -16 dB, like music and videos on the web.
const TARGET_RMS: f32 = 0.16;
/// Fade when a sound is cut off (stopped or trimmed), which would click otherwise.
const FADE: usize = RATE as usize / 100;

/// File extensions `Clip::load` understands.
pub const SOUND_EXTENSIONS: [&str; 7] = ["mp3", "wav", "ogg", "oga", "flac", "m4a", "aac"];

pub type SoundId = u64;

/// A decoded sound: 48 kHz mono, the format voice is sent in. Cheap to clone.
#[derive(Clone)]
pub struct Clip {
    pcm: Arc<[f32]>,
    /// The part that plays, in samples.
    start: usize,
    end: usize,
}

impl Clip {
    /// Decode a file. Slow (disk + CPU): call it off the UI thread.
    pub fn load(path: &Path) -> anyhow::Result<Self> {
        let (pcm, rate) = decode(path)?;
        let mut pcm = resample(&pcm, rate);
        level(&mut pcm);
        Ok(Self::new(pcm))
    }

    fn new(pcm: Vec<f32>) -> Self {
        Self { start: 0, end: pcm.len(), pcm: pcm.into() }
    }

    /// Length of the whole file.
    pub fn seconds(&self) -> f32 {
        self.pcm.len() as f32 / RATE as f32
    }

    /// Length of the part that plays.
    pub fn playing_seconds(&self) -> f32 {
        self.samples().len() as f32 / RATE as f32
    }

    /// The same sound, playing only from `start` to `end` (seconds into the file).
    pub fn trimmed(&self, start: f32, end: f32) -> Self {
        let at = |secs: f32| ((secs.max(0.0) * RATE as f32) as usize).min(self.pcm.len());
        let start = at(start);
        Self { pcm: self.pcm.clone(), start, end: at(end).max(start) }
    }

    /// Loudness of the whole file in `n` steps (0..1), for drawing it.
    pub fn peaks(&self, n: usize) -> Vec<f32> {
        let step = self.pcm.len().div_ceil(n.max(1)).max(1);
        let peaks: Vec<f32> = self.pcm.chunks(step).map(|c| c.iter().fold(0f32, |m, s| m.max(s.abs()))).collect();
        let top = peaks.iter().fold(1e-6f32, |m, p| m.max(*p));
        peaks.iter().map(|p| p / top).collect()
    }

    fn samples(&self) -> &[f32] {
        &self.pcm[self.start..self.end]
    }
}

/// Decode the default audio track to mono at its own sample rate.
fn decode(path: &Path) -> anyhow::Result<(Vec<f32>, u32)> {
    let file = File::open(path).context("cannot open file")?;
    let mut hint = Hint::new();
    if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
        hint.with_extension(ext);
    }
    let stream = MediaSourceStream::new(Box::new(file), Default::default());
    let mut format = symphonia::default::get_probe()
        .probe(&hint, stream, FormatOptions::default(), MetadataOptions::default())
        .context("not a supported audio file")?;
    let track = format.default_track(TrackType::Audio).context("no audio in this file")?;
    let track_id = track.id;
    let params = track.codec_params.as_ref().and_then(|p| p.audio()).context("unknown audio codec")?;
    let mut decoder = symphonia::default::get_codecs()
        .make_audio_decoder(params, &AudioDecoderOptions::default())
        .context("unsupported audio codec")?;

    let mut mono: Vec<f32> = Vec::new();
    let mut rate = 0;
    let mut buf: Vec<f32> = Vec::new();
    loop {
        let packet = match format.next_packet() {
            Ok(Some(p)) => p,
            Ok(None) | Err(Error::ResetRequired) => break,
            // Truncated file: keep what was decoded so far.
            Err(Error::IoError(e)) if e.kind() == std::io::ErrorKind::UnexpectedEof => break,
            Err(e) => return Err(e).context("damaged audio file"),
        };
        if packet.track_id != track_id {
            continue;
        }
        let audio = match decoder.decode(&packet) {
            Ok(a) => a,
            Err(Error::DecodeError(_)) => continue, // one bad packet is only a click
            Err(e) => return Err(e).context("damaged audio file"),
        };
        let channels = audio.spec().channels().count();
        if rate == 0 {
            rate = audio.spec().rate();
        }
        if channels == 0 || !(8_000..=384_000).contains(&rate) || audio.spec().rate() != rate {
            bail!("unsupported audio format");
        }
        audio.copy_to_vec_interleaved(&mut buf);
        mono.extend(buf.chunks_exact(channels).map(|f| f.iter().sum::<f32>() / channels as f32));
        if mono.len() > (MAX_CLIP_SECS * rate) as usize {
            bail!("longer than {MAX_CLIP_SECS} seconds");
        }
    }
    if mono.is_empty() {
        bail!("no audio in this file");
    }
    Ok((mono, rate))
}

fn gcd(a: usize, b: usize) -> usize {
    if b == 0 { a } else { gcd(b, a % b) }
}

/// Polyphase windowed-sinc filter that converts between sample rates.
pub(crate) struct Filter {
    /// Output sample n sits at input position n * step / phases.
    step: usize,
    phases: usize,
    taps: usize,
    kernel: Vec<f32>,
}

impl Filter {
    pub fn new(from: u32, to: u32) -> Self {
        if from == to {
            return Self { step: 1, phases: 1, taps: 1, kernel: vec![1.0] };
        }
        let g = gcd(from as usize, to as usize);
        let (step, phases) = (from as usize / g, to as usize / g);
        // When downsampling, cut everything the lower rate cannot carry, or it would alias.
        let cutoff = (to as f64 / from as f64).min(1.0) * 0.95;
        let half = (16.0 / cutoff).ceil() as usize;
        let taps = half * 2;
        let mut kernel = Vec::with_capacity(phases * taps);
        for p in 0..phases {
            let start = kernel.len();
            for k in 0..taps {
                let d = k as f64 - (half - 1) as f64 - p as f64 / phases as f64;
                let x = std::f64::consts::PI * cutoff * d;
                let sinc = if x.abs() < 1e-9 { 1.0 } else { x.sin() / x };
                let window = 0.5 + 0.5 * (std::f64::consts::PI * d / half as f64).cos();
                kernel.push((sinc * window) as f32);
            }
            let sum: f32 = kernel[start..].iter().sum();
            kernel[start..].iter_mut().for_each(|v| *v /= sum);
        }
        Self { step, phases, taps, kernel }
    }

    fn phase(&self, p: usize) -> &[f32] {
        &self.kernel[p * self.taps..][..self.taps]
    }
}

/// Converts a live signal of `C` channels, under 1 ms late.
pub(crate) struct Resampler<const C: usize> {
    filter: Filter,
    buf: Vec<[f32; C]>,
    at: usize,
    phase: usize,
}

impl<const C: usize> Resampler<C> {
    pub fn new(from: u32, to: u32) -> Self {
        Self { filter: Filter::new(from, to), buf: Vec::new(), at: 0, phase: 0 }
    }

    pub fn push(&mut self, input: impl Iterator<Item = [f32; C]>) {
        let used = self.at.min(self.buf.len());
        self.buf.drain(..used);
        self.at -= used;
        self.buf.extend(input);
    }

    /// The next output sample, `None` when it needs more input.
    pub fn next(&mut self) -> Option<[f32; C]> {
        let window = self.buf.get(self.at..self.at + self.filter.taps)?;
        let mut out = [0f32; C];
        for (h, s) in self.filter.phase(self.phase).iter().zip(window) {
            for c in 0..C {
                out[c] += h * s[c];
            }
        }
        self.phase += self.filter.step;
        self.at += self.phase / self.filter.phases;
        self.phase %= self.filter.phases;
        Some(out)
    }
}

/// Resample a whole file to 48 kHz.
fn resample(input: &[f32], rate: u32) -> Vec<f32> {
    if rate == RATE {
        return input.to_vec();
    }
    let f = Filter::new(rate, RATE);
    let half = f.taps / 2;
    (0..input.len() * f.phases / f.step)
        .map(|n| {
            let (at, phase) = (n * f.step / f.phases, n * f.step % f.phases);
            f.phase(phase)
                .iter()
                .enumerate()
                .filter_map(|(k, h)| input.get((at + k + 1).checked_sub(half)?).map(|s| s * h))
                .sum()
        })
        .collect()
}

/// Keep a mix within -1..1 by rounding off the peaks instead of cutting them, which crackles.
pub(crate) fn limit(s: f32) -> f32 {
    const KNEE: f32 = 0.7;
    if s.abs() <= KNEE {
        return s;
    }
    s.signum() * (KNEE + (1.0 - KNEE) * ((s.abs() - KNEE) / (1.0 - KNEE)).tanh())
}

/// Bring a clip to the common loudness without clipping, so sounds from different sources match.
fn level(pcm: &mut [f32]) {
    let rms = (pcm.iter().map(|s| s * s).sum::<f32>() / pcm.len().max(1) as f32).sqrt();
    let peak = pcm.iter().fold(0f32, |m, s| m.max(s.abs()));
    if rms > 1e-5 {
        let gain = (TARGET_RMS / rms).min(1.0 / peak).min(4.0);
        pcm.iter_mut().for_each(|s| *s *= gain);
    }
}

/// Short sounds the app itself makes. Only we hear them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cue {
    /// We came into a channel.
    Entered,
    /// Somebody came into ours.
    Joined,
    /// Somebody left ours.
    Left,
    /// Somebody wants our attention: a poke, or a private message.
    Called,
}

impl Cue {
    /// Bell-like notes, one after the other.
    pub(crate) fn clip(self) -> Clip {
        const SECS: f32 = 0.6;
        // Pitch, and when it starts.
        let notes: &[(f32, f32)] = match self {
            Self::Entered => &[(523.25, 0.0), (659.25, 0.09), (783.99, 0.18)],
            Self::Joined => &[(659.25, 0.0), (880.0, 0.1)],
            Self::Left => &[(659.25, 0.0), (440.0, 0.1)],
            Self::Called => &[(987.77, 0.0), (987.77, 0.16)],
        };
        let sample = |i: usize| {
            let at = i as f32 / RATE as f32;
            let sum: f32 = notes
                .iter()
                .map(|&(hz, start)| (hz * std::f32::consts::TAU, at - start))
                .filter(|&(_, t)| t > 0.0)
                .map(|(w, t)| (t / 0.005).min(1.0) * (-9.0 * t).exp() * ((w * t).sin() + 0.25 * (2.0 * w * t).sin()))
                .sum();
            0.14 * sum * ((SECS - at) / 0.05).min(1.0)
        };
        Clip::new((0..(SECS * RATE as f32) as usize).map(sample).collect())
    }
}

struct Playing {
    id: SoundId,
    clip: Clip,
    gain: f32,
    pos: usize,
    /// Stopped: samples left of the fade-out.
    fade: Option<usize>,
}

/// Clips being played right now.
pub(crate) struct Player {
    playing: Vec<Playing>,
    pub volume: f32,
}

impl Default for Player {
    fn default() -> Self {
        Self { playing: Vec::new(), volume: 1.0 }
    }
}

impl Player {
    /// Play from the start (restarts the sound if it is already playing).
    pub fn play(&mut self, id: SoundId, clip: Clip, gain: f32) {
        self.stop(id);
        if self.playing.len() >= MAX_PLAYING {
            self.playing.remove(0);
        }
        self.playing.push(Playing { id, clip, gain, pos: 0, fade: None });
    }

    pub fn stop(&mut self, id: SoundId) {
        for p in self.playing.iter_mut().filter(|p| p.id == id) {
            p.fade.get_or_insert(FADE);
        }
    }

    pub fn stop_all(&mut self) {
        for p in &mut self.playing {
            p.fade.get_or_insert(FADE);
        }
    }

    pub fn active(&self) -> bool {
        !self.playing.is_empty()
    }

    /// How far a playing sound is (0..1), `None` when it is not playing.
    pub fn progress(&self, id: SoundId) -> Option<f32> {
        self.playing.iter().find(|p| p.id == id && p.fade.is_none()).map(|p| p.pos as f32 / p.clip.samples().len().max(1) as f32)
    }

    /// Add the next `out.len()` mono samples of every playing sound to `out`.
    pub fn mix_into(&mut self, out: &mut [f32]) {
        let volume = self.volume;
        self.playing.retain_mut(|p| {
            let clip = p.clip.samples();
            let gain = volume * p.gain;
            // Files begin and end by themselves; only a cut inside one needs smoothing.
            let (cut_start, cut_end) = (p.clip.start > 0, p.clip.end < p.clip.pcm.len());
            let mut fade = p.fade;
            for (i, (o, s)) in out.iter_mut().zip(&clip[p.pos..]).enumerate() {
                let at = p.pos + i;
                let mut g = gain;
                if cut_start && at < FADE {
                    g *= at as f32 / FADE as f32;
                }
                if cut_end && clip.len() - at < FADE {
                    g *= (clip.len() - at) as f32 / FADE as f32;
                }
                if let Some(left) = &mut fade {
                    g *= *left as f32 / FADE as f32;
                    *left = left.saturating_sub(1);
                }
                *o += s * g;
            }
            p.fade = fade;
            p.pos = (p.pos + out.len()).min(clip.len());
            p.pos < clip.len() && fade != Some(0)
        });
    }
}

#[cfg(test)]
pub(crate) fn test_clip(samples: usize, value: f32) -> Clip {
    Clip::new(vec![value; samples])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine(freq: f32, rate: u32, secs: f32) -> Vec<f32> {
        (0..(rate as f32 * secs) as usize)
            .map(|i| (std::f32::consts::TAU * freq * i as f32 / rate as f32).sin() * 0.5)
            .collect()
    }
    fn rms(s: &[f32]) -> f32 {
        (s.iter().map(|v| v * v).sum::<f32>() / s.len() as f32).sqrt()
    }

    #[test]
    fn cues_are_soft_and_end_without_a_click() {
        for cue in [Cue::Entered, Cue::Joined, Cue::Left] {
            let clip = cue.clip();
            let peak = clip.pcm.iter().fold(0f32, |m, s| m.max(s.abs()));
            assert!((0.08..0.35).contains(&peak), "{cue:?}: {peak}");
            assert!(clip.pcm[0].abs() < 1e-3 && clip.pcm[clip.pcm.len() - 1].abs() < 1e-3);
        }
        assert_ne!(Cue::Joined.clip().pcm, Cue::Left.clip().pcm);
    }

    #[test]
    fn plays_to_the_end_and_overlaps() {
        let mut p = Player::default();
        p.play(1, test_clip(150, 0.2), 1.0);
        p.play(2, test_clip(50, 0.1), 1.0);
        p.volume = 0.5;
        let mut out = [0f32; 100];
        p.mix_into(&mut out);
        assert!((out[0] - 0.15).abs() < 1e-6 && (out[99] - 0.1).abs() < 1e-6);
        assert_eq!(p.progress(2), None);
        assert!(p.progress(1).unwrap() > 0.6);
        out.fill(0.0);
        p.mix_into(&mut out);
        assert!((out[49] - 0.1).abs() < 1e-6 && out[50] == 0.0);
        assert!(!p.active());
    }

    #[test]
    fn trims_and_scales() {
        let mut p = Player::default();
        let clip = test_clip(48_000, 0.2).trimmed(0.5, 0.55);
        p.play(1, clip, 2.0);
        let mut out = [0f32; 2500];
        p.mix_into(&mut out);
        // Fades in and out where it was cut.
        assert!(out[0] == 0.0 && (out[FADE] - 0.4).abs() < 1e-6 && out[2399] < 0.01 && out[2400] == 0.0);
        assert!(!p.active());
        // Nonsense from an edited settings file must not panic.
        p.play(1, test_clip(100, 0.2).trimmed(9.0, -1.0), 1.0);
        p.mix_into(&mut out);
        assert!(!p.active());
        assert_eq!(test_clip(1000, 0.2).peaks(10), [1.0; 10]);
    }

    #[test]
    fn stopping_fades_out() {
        let mut p = Player::default();
        p.play(1, test_clip(48_000, 0.2), 1.0);
        p.stop(1);
        assert!(p.progress(1).is_none() && p.active());
        let mut out = [0f32; FADE + 10];
        p.mix_into(&mut out);
        assert!((out[0] - 0.2).abs() < 1e-6 && out[FADE - 1] < 0.01 && out[FADE] == 0.0);
        assert!(!p.active());
    }

    #[test]
    fn limits_without_a_jump() {
        assert_eq!(limit(0.5), 0.5);
        assert!((limit(0.7001) - 0.7001).abs() < 1e-4);
        assert!(limit(4.0) <= 1.0 && limit(-4.0) >= -1.0 && limit(1.2) > limit(1.0));
    }

    #[test]
    fn live_resampling_matches() {
        // AirPods in call mode: 48 kHz has to come out clean at 24 kHz.
        let run = |freq: f32| {
            let mut r = Resampler::<1>::new(48_000, 24_000);
            let mut out = Vec::new();
            for block in sine(freq, 48_000, 0.5).chunks(960) {
                r.push(block.iter().map(|s| [*s]));
                while let Some([s]) = r.next() {
                    out.push(s);
                }
            }
            assert!((11_950..=12_000).contains(&out.len()), "{}", out.len());
            rms(&out[100..])
        };
        assert!((run(1000.0) - 0.3535).abs() < 0.003);
        assert!(run(17_000.0) < 0.002);
    }

    #[test]
    fn caps_simultaneous_sounds() {
        let mut p = Player::default();
        for id in 0..20 {
            p.play(id, test_clip(10, 0.1), 1.0);
        }
        assert_eq!(p.playing.len(), MAX_PLAYING);
        assert!(p.progress(0).is_none() && p.progress(19).is_some());
    }

    #[test]
    fn resampling_keeps_the_signal_and_removes_aliases() {
        let out = resample(&sine(1000.0, 44_100, 0.5), 44_100);
        let want = sine(1000.0, 48_000, 0.5);
        assert_eq!(out.len(), want.len());
        let err: Vec<f32> = out.iter().zip(&want).map(|(a, b)| a - b).collect();
        assert!(rms(&err[200..err.len() - 200]) < 0.002);
        // 40 kHz does not exist at 48 kHz: it must vanish, not fold down to 8 kHz.
        let out = resample(&sine(40_000.0, 96_000, 0.5), 96_000);
        assert!(rms(&out[200..out.len() - 200]) < 0.002);
    }

    #[test]
    fn loads_stereo_wav_and_rejects_junk() {
        let dir = std::env::temp_dir().join(format!("duskhope-sound-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let pcm: Vec<u8> = sine(440.0, 44_100, 1.0)
            .iter()
            .flat_map(|s| {
                let b = ((s * 32767.0) as i16).to_le_bytes();
                [b[0], b[1], b[0], b[1]]
            })
            .collect();
        let mut wav = Vec::new();
        wav.extend(b"RIFF");
        wav.extend((36 + pcm.len() as u32).to_le_bytes());
        wav.extend(b"WAVEfmt ");
        wav.extend(16u32.to_le_bytes());
        wav.extend(1u16.to_le_bytes()); // PCM
        wav.extend(2u16.to_le_bytes());
        wav.extend(44_100u32.to_le_bytes());
        wav.extend((44_100u32 * 4).to_le_bytes());
        wav.extend(4u16.to_le_bytes());
        wav.extend(16u16.to_le_bytes());
        wav.extend(b"data");
        wav.extend((pcm.len() as u32).to_le_bytes());
        wav.extend(&pcm);
        let good = dir.join("tone.wav");
        std::fs::write(&good, wav).unwrap();
        let clip = Clip::load(&good).unwrap();
        assert!((clip.seconds() - 1.0).abs() < 0.01);
        assert!((rms(&clip.pcm) - TARGET_RMS).abs() < 0.005);

        let bad = dir.join("notes.mp3");
        std::fs::write(&bad, "this is not audio").unwrap();
        assert!(Clip::load(&bad).is_err());
        let _ = std::fs::remove_dir_all(dir);
    }
}
