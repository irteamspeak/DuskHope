//! Songs become sound in a process of their own: this program again, started with [`ARG`]. What people send in can be
//! broken or made to do harm, and then that process ends, and not the server with everybody in it.
//!
//! It gets the file as its standard input and reads it from the disk bit by bit, so that a long song takes no more memory
//! than a short one. It answers with `[u32 le length][About as JSON]` and then the sound:
//! 48 kHz, one channel, 16 bits. It ends when nobody reads any more.

use std::{
    fs::File,
    io::{Read, Seek, Write},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{
        mpsc::{sync_channel, Receiver, RecvTimeoutError, TryRecvError},
        Arc,
    },
    time::Duration,
};

use duskhope_audio::{limit, Resampler};
use duskhope_protocol::{FRAME_SAMPLES, SAMPLE_RATE};
use serde::{Deserialize, Serialize};
use symphonia::core::{
    codecs::audio::{AudioDecoder, AudioDecoderOptions},
    errors::Error,
    formats::{probe::Hint, FormatOptions, FormatReader, SeekMode, SeekTo, TrackType},
    io::{MediaSource, MediaSourceStream},
    meta::{MetadataOptions, StandardTag},
    units::Time,
};

/// The first argument of the process that decodes. Behind it: from where on in ms, and how loud, if that is known.
pub const ARG: &str = "decode-song";
/// The most memory that the process takes, whatever is in the file. The covers in it count, too.
const MEMORY: u64 = 256 << 20;
/// The largest file that is played.
pub const MAX_BYTES: u64 = 100 << 20;
/// How loud songs are (RMS): below people who talk.
const TARGET_RMS: f32 = 0.1;
/// So much of a song tells how loud it is.
const LISTEN_SECS: u64 = 120;
/// How much sound is ready before it is needed, in frames.
const AHEAD: usize = 50;
/// Longer than it takes to begin with the largest file.
const PATIENCE: Duration = Duration::from_secs(30);
const NOT_AUDIO: &str = "this file can't be played";
pub const TOO_LARGE: &str = "this file is too large to be played";

/// What a file says about itself.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct About {
    pub ms: Option<u64>,
    /// What brings it to the common loudness.
    pub gain: f32,
    pub title: Option<String>,
    pub artist: Option<String>,
}

// ───────────────────────── in the process of its own ─────────────────────────

struct Reader {
    format: Box<dyn FormatReader>,
    decoder: Box<dyn AudioDecoder>,
    track: u32,
    buf: Vec<f32>,
}

impl Reader {
    fn open(file: impl MediaSource + 'static) -> Option<Self> {
        let stream = MediaSourceStream::new(Box::new(file), Default::default());
        let format = symphonia::default::get_probe().probe(&Hint::new(), stream, FormatOptions::default(), MetadataOptions::default()).ok()?;
        let track = format.default_track(TrackType::Audio)?;
        let decoder = symphonia::default::get_codecs().make_audio_decoder(track.codec_params.as_ref()?.audio()?, &AudioDecoderOptions::default()).ok()?;
        Some(Self { track: track.id, decoder, format, buf: Vec::new() })
    }

    /// The next piece, in one channel, and its sample rate. Nothing at the end.
    fn next(&mut self) -> Option<(u32, impl Iterator<Item = f32> + '_)> {
        loop {
            let packet = match self.format.next_packet() {
                Ok(Some(p)) => p,
                // A part is missing at the end, or it is broken from here on: what came before was fine.
                _ => return None,
            };
            if packet.track_id != self.track {
                continue;
            }
            let audio = match self.decoder.decode(&packet) {
                Ok(a) => a,
                Err(Error::DecodeError(_)) => continue, // only a click
                Err(_) => return None,
            };
            let (rate, channels) = (audio.spec().rate(), audio.spec().channels().count());
            if channels == 0 || !(8_000..=384_000).contains(&rate) {
                return None;
            }
            audio.copy_to_vec_interleaved(&mut self.buf);
            return Some((rate, self.buf.chunks_exact(channels).map(move |f| f.iter().sum::<f32>() / channels as f32)));
        }
    }

    fn about(&mut self) -> About {
        let mut about = About { gain: 1.0, ..Default::default() };
        if let Some(t) = self.format.tracks().iter().find(|t| t.id == self.track) {
            let ms = t.time_base.zip(t.duration).and_then(|(base, long)| base.calc_duration(long)).map(|t| (t.as_secs_f64() * 1000.0) as u64);
            about.ms = ms.filter(|ms| *ms > 0);
        }
        if let Some(now) = self.format.metadata().skip_to_latest() {
            for tag in &now.media.tags {
                let (to, text) = match &tag.std {
                    Some(StandardTag::TrackTitle(t)) => (&mut about.title, t),
                    Some(StandardTag::Artist(a)) => (&mut about.artist, a),
                    _ => continue,
                };
                let text = tidy(text);
                if to.is_none() && !text.is_empty() {
                    *to = Some(text);
                }
            }
        }
        about
    }

    /// Goes to a place, and tells how much from there on has to be left out, in ms.
    fn seek(&mut self, ms: u64) -> Option<u64> {
        let time = Time::try_from_secs_f64(ms as f64 / 1000.0)?;
        let to = self.format.seek(SeekMode::Accurate, SeekTo::Time { time, track_id: Some(self.track) }).ok()?;
        self.decoder.reset();
        let base = self.format.tracks().iter().find(|t| t.id == self.track)?.time_base?;
        let secs = |ts| base.calc_time_saturating(ts).as_secs_f64();
        Some(((secs(to.required_ts) - secs(to.actual_ts)).max(0.0) * 1000.0) as u64)
    }
}

/// In one line, and not endless.
pub fn tidy(text: &str) -> String {
    let text: String = text.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
    text.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(duskhope_protocol::music::MAX_TITLE_LEN).collect()
}

/// How loud to play it. Goes through the first minutes, or all of a shorter one, which also tells how long that is.
fn listen(file: impl MediaSource + 'static, about: &mut About) -> Option<()> {
    let mut r = Reader::open(file)?;
    *about = r.about();
    let (mut squares, mut peak, mut n, mut rate) = (0f64, 0f32, 0u64, 0u64);
    let mut ended = true;
    while let Some((now, piece)) = r.next() {
        rate = now.into();
        for s in piece {
            squares += f64::from(s) * f64::from(s);
            peak = peak.max(s.abs());
            n += 1;
        }
        if n > LISTEN_SECS * rate {
            ended = false;
            break;
        }
    }
    if n == 0 {
        return None;
    }
    if ended {
        about.ms = Some(n * 1000 / rate);
    }
    let rms = (squares / n as f64).sqrt() as f32;
    if rms > 1e-5 {
        about.gain = (TARGET_RMS / rms).min(1.0 / peak).min(4.0);
    }
    Some(())
}

/// Keeps what is in the file from harming the server.
fn fence() {
    #[cfg(target_os = "linux")]
    // SAFETY: a plain call into the system, with a value that outlives it.
    unsafe {
        let most = libc::rlimit { rlim_cur: MEMORY, rlim_max: MEMORY };
        libc::setrlimit(libc::RLIMIT_AS, &most);
    }
    // When memory runs out, the system ends this process and not the server with everybody in it.
    #[cfg(target_os = "linux")]
    let _ = std::fs::write("/proc/self/oom_score_adj", "1000");
}

/// The song, from its start.
fn input() -> std::io::Result<File> {
    #[cfg(unix)]
    let mut file = File::from(std::os::fd::AsFd::as_fd(&std::io::stdin()).try_clone_to_owned()?);
    #[cfg(windows)]
    let mut file = File::from(std::os::windows::io::AsHandle::as_handle(&std::io::stdin()).try_clone_to_owned()?);
    file.rewind()?;
    Ok(file)
}

/// All that the process does.
pub fn run(args: &[String]) -> anyhow::Result<()> {
    fence();
    let from: u64 = args.first().map_or(Ok(0), |a| a.parse())?;
    let gain: Option<f32> = args.get(1).map(|a| a.parse()).transpose()?;
    let mut about = About { gain: gain.unwrap_or(1.0), ..Default::default() };
    if gain.is_none() {
        listen(input()?, &mut about).ok_or_else(|| anyhow::anyhow!("not audio"))?;
    }
    let gain = about.gain;
    let mut out = std::io::stdout().lock();
    let head = serde_json::to_vec(&about)?;
    out.write_all(&(head.len() as u32).to_le_bytes())?;
    out.write_all(&head)?;
    out.flush()?;

    let mut r = Reader::open(input()?).ok_or_else(|| anyhow::anyhow!("not audio"))?;
    let mut skip = from;
    if from > 0 {
        match r.seek(from) {
            Some(rest) => skip = rest,
            // It can't: then from the start, and everything before is left out.
            None => r = Reader::open(input()?).ok_or_else(|| anyhow::anyhow!("not audio"))?,
        }
    }
    let (mut resampler, mut rate, mut left) = (None, 0, 0u64);
    let mut bytes = Vec::new();
    while let Some((now, piece)) = r.next() {
        if now != rate {
            left = if rate == 0 { skip * u64::from(now) / 1000 } else { 0 };
            (rate, resampler) = (now, Some(Resampler::<1>::new(now, SAMPLE_RATE)));
        }
        let Some(to) = resampler.as_mut() else { continue };
        to.push(piece.filter(|_| {
            let keep = left == 0;
            left = left.saturating_sub(1);
            keep
        }).map(|s| [s * gain]));
        bytes.clear();
        while let Some([s]) = to.next() {
            bytes.extend_from_slice(&((limit(s) * 32767.0) as i16).to_le_bytes());
        }
        out.write_all(&bytes)?; // waits until somebody wants it
    }
    out.flush()?;
    Ok(())
}

// ───────────────────────── in the server ─────────────────────────

/// A song as a file.
#[derive(Clone)]
pub enum Tape {
    /// Somebody shared it. It is theirs.
    Shared(PathBuf),
    /// It is only there to be played.
    Fetched(Arc<Fetched>),
}

/// A downloaded song. It is deleted once nobody needs it.
#[derive(Debug)]
pub struct Fetched(PathBuf);

const FETCHED: &str = "song-";

impl Fetched {
    pub fn create(dir: &Path) -> std::io::Result<(Self, File)> {
        let path = dir.join(format!("{FETCHED}{:016x}", rand::random::<u64>()));
        let file = File::create_new(&path)?;
        Ok((Self(path), file))
    }

    /// Those that were left when the server ended while one played.
    pub fn sweep(dir: &Path) {
        let all = std::fs::read_dir(dir).into_iter().flatten().flatten();
        all.filter(|e| e.file_name().to_string_lossy().starts_with(FETCHED)).for_each(|e| _ = std::fs::remove_file(e.path()));
    }
}

impl Drop for Fetched {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// A song that plays.
pub struct Stream {
    child: Child,
    frames: Receiver<Box<[i16; FRAME_SAMPLES]>>,
}

pub enum Next {
    Frame(Box<[i16; FRAME_SAMPLES]>),
    /// It is not that far yet.
    Wait,
    End,
    Broken,
}

impl Stream {
    /// Takes a moment. `gain`: as it was the first time.
    pub fn open(tape: &Tape, from_ms: u64, gain: Option<f32>) -> Result<(Self, About), String> {
        let fail = |e: std::io::Error| {
            tracing::warn!("cannot play a song: {e}");
            NOT_AUDIO.to_string()
        };
        let path = match tape {
            Tape::Shared(path) => path,
            Tape::Fetched(song) => &song.0,
        };
        // Opened each time: two that read the same open file would move each other's place in it.
        let file = File::open(path).map_err(|_| "this file is not there any more")?;
        if file.metadata().map_err(fail)?.len() > MAX_BYTES {
            return Err(TOO_LARGE.into());
        }
        let mut command = Command::new(std::env::current_exe().map_err(fail)?);
        command.arg(ARG).arg(from_ms.to_string()).args(gain.map(|g| g.to_string()));
        // It needs to know nothing about us.
        command.env_clear().stdin(file).stdout(Stdio::piped()).stderr(Stdio::null());
        let mut child = command.spawn().map_err(fail)?;
        let mut from = child.stdout.take().expect("piped");
        let (heads, head) = sync_channel(1);
        let (tx, frames) = sync_channel(AHEAD);
        // From here on it is ended whatever happens.
        let stream = Self { child, frames };
        std::thread::spawn(move || {
            let mut len = [0; 4];
            let mut about = Vec::new();
            if from.read_exact(&mut len).is_err() || from.by_ref().take(u32::from_le_bytes(len).min(1 << 16).into()).read_to_end(&mut about).is_err() {
                return;
            }
            let Ok(about) = serde_json::from_slice::<About>(&about) else { return };
            if heads.send(about).is_err() {
                return;
            }
            loop {
                let mut bytes = Vec::with_capacity(FRAME_SAMPLES * 2);
                if from.by_ref().take(FRAME_SAMPLES as u64 * 2).read_to_end(&mut bytes).is_err() || bytes.is_empty() {
                    return;
                }
                let mut frame = Box::new([0; FRAME_SAMPLES]);
                frame.iter_mut().zip(bytes.as_chunks::<2>().0).for_each(|(to, b)| *to = i16::from_le_bytes(*b));
                if tx.send(frame).is_err() {
                    return;
                }
            }
        });
        match head.recv_timeout(PATIENCE) {
            Ok(about) => Ok((stream, about)),
            Err(RecvTimeoutError::Timeout | RecvTimeoutError::Disconnected) => Err(NOT_AUDIO.into()),
        }
    }

    pub fn next(&mut self) -> Next {
        match self.frames.try_recv() {
            Ok(frame) => Next::Frame(frame),
            Err(TryRecvError::Empty) => Next::Wait,
            // It closed its output, so it is over or as good as that.
            Err(TryRecvError::Disconnected) => match self.child.wait() {
                Ok(how) if how.success() => Next::End,
                _ => Next::Broken,
            },
        }
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    /// A tone as a WAV file in two channels.
    fn wav(secs: f32, loud: f32) -> Cursor<Vec<u8>> {
        const RATE: u32 = 44_100;
        let pcm: Vec<u8> = (0..(RATE as f32 * secs) as usize)
            .flat_map(|i| {
                let s = (std::f32::consts::TAU * 440.0 * i as f32 / RATE as f32).sin() * loud;
                let b = ((s * 32767.0) as i16).to_le_bytes();
                [b[0], b[1], b[0], b[1]]
            })
            .collect();
        let mut w = Vec::new();
        w.extend(b"RIFF");
        w.extend((36 + pcm.len() as u32).to_le_bytes());
        w.extend(b"WAVEfmt ");
        w.extend(16u32.to_le_bytes());
        w.extend([1, 0, 2, 0]);
        w.extend(RATE.to_le_bytes());
        w.extend((RATE * 4).to_le_bytes());
        w.extend([4, 0, 16, 0]);
        w.extend(b"data");
        w.extend((pcm.len() as u32).to_le_bytes());
        w.extend(pcm);
        Cursor::new(w)
    }

    #[test]
    fn loud_and_quiet_songs_become_the_same() {
        for loud in [0.9, 0.05] {
            let mut about = About::default();
            listen(wav(2.0, loud), &mut about).unwrap();
            assert!(about.ms.unwrap().abs_diff(2000) < 5, "{about:?}");
            let rms = loud * about.gain / 2f32.sqrt();
            assert!((rms - TARGET_RMS).abs() < 0.005, "{loud}: {rms}");
        }
        assert!(listen(Cursor::new(b"no music at all, only words"), &mut About::default()).is_none());
    }

    #[test]
    fn goes_to_a_place() {
        let mut r = Reader::open(wav(3.0, 0.5)).unwrap();
        let skip = r.seek(2000).unwrap();
        let mut n = 0;
        while let Some((_, piece)) = r.next() {
            n += piece.count();
        }
        let ms = n as u64 * 1000 / 44_100 - skip;
        assert!(ms.abs_diff(1000) < 5, "{ms}");
    }

    #[test]
    fn titles_are_one_short_line() {
        assert_eq!(tidy(" a\n b\u{0}c "), "a b c");
        assert_eq!(tidy(&"x".repeat(999)).len(), duskhope_protocol::music::MAX_TITLE_LEN);
    }
}
