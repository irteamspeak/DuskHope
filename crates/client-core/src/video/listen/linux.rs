//! With PulseAudio, or PipeWire in its place. What a whole output plays has us in it, so every other program
//! is recorded by itself, and they are mixed here.

use std::{
    collections::{HashMap, VecDeque},
    ffi::CString,
    io::BufReader,
    os::unix::net::UnixStream,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::{Duration, Instant},
};

use futures::executor::block_on;
use parking_lot::Mutex;
use pulseaudio::{
    protocol::{self, stream::BufferAttr, stream::StreamFlags, ChannelMap, Command, CommandReply, Prop, Props, RecordStreamParams, SampleFormat, SampleSpec},
    Client, RecordStream,
};

use super::{Heard, Listening, FAILED};

const PATIENCE: Duration = Duration::from_secs(5);
/// How often to look for programs that began or stopped to play.
const LOOK: Duration = Duration::from_millis(500);
/// How much is mixed at once.
const PIECE: Duration = Duration::from_millis(10);
const PIECE_LEN: usize = 2 * 480;
/// So much of a program is there before it is heard, as it comes in pieces of its own.
const AHEAD: usize = 4 * PIECE_LEN;
/// More only makes it late.
const MOST: usize = 25 * PIECE_LEN;

pub fn possible() -> bool {
    pulseaudio::socket_path_from_env().is_some()
}

fn failed(e: impl std::fmt::Display) -> String {
    tracing::warn!("sound of the computer: {e}");
    FAILED.into()
}

/// To ask what plays now, which the client of that library can't.
struct Asker {
    sock: BufReader<UnixStream>,
    version: u16,
    seq: u32,
}

impl Asker {
    fn new() -> Result<Self, String> {
        let path = pulseaudio::socket_path_from_env().ok_or_else(|| failed("no server"))?;
        let cookie = pulseaudio::cookie_path_from_env().and_then(|p| std::fs::read(p).ok()).unwrap_or_default();
        let sock = UnixStream::connect(path).map_err(failed)?;
        sock.set_read_timeout(Some(PATIENCE)).and_then(|()| sock.set_write_timeout(Some(PATIENCE))).map_err(failed)?;
        let mut asker = Self { sock: BufReader::new(sock), version: protocol::MAX_VERSION, seq: 0 };
        let auth = protocol::AuthParams { version: protocol::MAX_VERSION, supports_shm: false, supports_memfd: false, cookie };
        let reply: protocol::AuthReply = asker.ask(&Command::Auth(auth))?;
        asker.version = protocol::MAX_VERSION.min(reply.version);
        let mut props = Props::new();
        props.set(Prop::ApplicationName, c"DuskHope");
        let _: protocol::SetClientNameReply = asker.ask(&Command::SetClientName(props))?;
        Ok(asker)
    }

    fn ask<R: CommandReply>(&mut self, what: &Command) -> Result<R, String> {
        self.seq += 1;
        protocol::write_command_message(self.sock.get_mut(), self.seq, what, self.version).map_err(failed)?;
        let (seq, reply) = protocol::read_reply_message(&mut self.sock, self.version).map_err(failed)?;
        if seq == self.seq { Ok(reply) } else { Err(failed("answers in the wrong order")) }
    }

    /// Everything that others play: its number, and the number of the source to record it from.
    fn others(&mut self) -> Result<Vec<(u32, u32)>, String> {
        let ours = |p: &Props| {
            let pid = p.get(Prop::ApplicationProcessId).map(|b| String::from_utf8_lossy(b).trim_end_matches('\0').to_string());
            pid.is_some_and(|p| p == std::process::id().to_string())
        };
        let clients: protocol::ClientInfoList = self.ask(&Command::GetClientInfoList)?;
        let ourselves: Vec<u32> = clients.iter().filter(|c| ours(&c.props)).map(|c| c.index).collect();
        let sinks: protocol::SinkInfoList = self.ask(&Command::GetSinkInfoList)?;
        let playing: protocol::SinkInputInfoList = self.ask(&Command::GetSinkInputInfoList)?;
        let others = playing.iter().filter(|p| !ours(&p.props) && !p.client_index.is_some_and(|c| ourselves.contains(&c)));
        Ok(others.filter_map(|p| Some((p.index, sinks.iter().find(|s| s.index == p.sink_index)?.monitor_source_index?))).collect())
    }
}

/// What came from one program and was not mixed yet.
#[derive(Default)]
struct Waiting {
    samples: VecDeque<f32>,
    heard: bool,
}

impl Waiting {
    fn push(&mut self, bytes: &[u8]) {
        self.samples.extend(bytes.as_chunks::<4>().0.iter().map(|b| f32::from_le_bytes(*b)));
        if self.samples.len() > MOST {
            self.samples.drain(..self.samples.len() - AHEAD);
        }
    }

    fn mix_into(&mut self, piece: &mut [f32]) {
        self.heard = self.samples.len() >= if self.heard { piece.len() } else { AHEAD };
        if self.heard {
            let len = piece.len();
            piece.iter_mut().zip(self.samples.drain(..len)).for_each(|(to, s)| *to += s);
        }
    }
}

struct Program {
    source: u32,
    waiting: Arc<Mutex<Waiting>>,
    /// Ends when it is dropped.
    _stream: RecordStream,
}

fn record(client: &Client, input: u32, source: u32) -> Result<Program, String> {
    let waiting = Arc::new(Mutex::new(Waiting::default()));
    let to = waiting.clone();
    let mut props = Props::new();
    props.set(Prop::MediaName, CString::from(c"DuskHope"));
    let params = RecordStreamParams {
        sample_spec: SampleSpec { format: SampleFormat::Float32Le, channels: 2, sample_rate: 48_000 },
        channel_map: ChannelMap::stereo(),
        source_index: Some(source),
        direct_on_input_index: Some(input),
        buffer_attr: BufferAttr { max_length: u32::MAX, fragment_size: (PIECE_LEN * 4) as u32, ..Default::default() },
        // Without it, listening would keep an output awake that nobody uses.
        flags: StreamFlags { adjust_latency: true, no_inhibit_auto_suspend: true, ..Default::default() },
        props,
        ..Default::default()
    };
    let stream = block_on(client.create_record_stream(params, move |bytes: &[u8]| to.lock().push(bytes))).map_err(failed)?;
    Ok(Program { source, waiting, _stream: stream })
}

struct Ear(Arc<AtomicBool>);

impl Listening for Ear {}

impl Drop for Ear {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

pub fn listen(mut heard: Heard) -> Result<Box<dyn Listening>, String> {
    let mut asker = Asker::new()?;
    asker.others()?;
    let client = Client::from_env(c"DuskHope").map_err(failed)?;
    let stop = Arc::new(AtomicBool::new(false));
    let on = stop.clone();
    let run = move || {
        let mut programs: HashMap<u32, Program> = HashMap::new();
        let (mut next, mut look) = (Instant::now(), Instant::now());
        while !on.load(Ordering::Relaxed) {
            if Instant::now() >= look {
                look = Instant::now() + LOOK;
                let Ok(others) = asker.others() else { return };
                programs.retain(|input, p| others.contains(&(*input, p.source)));
                for (input, source) in others {
                    if let std::collections::hash_map::Entry::Vacant(e) = programs.entry(input) {
                        // It may have ended just now.
                        if let Ok(p) = record(&client, input, source) {
                            e.insert(p);
                        }
                    }
                }
            }
            let mut piece = [0f32; PIECE_LEN];
            programs.values().for_each(|p| p.waiting.lock().mix_into(&mut piece));
            piece.iter_mut().for_each(|s| *s = s.clamp(-1.0, 1.0));
            heard(&piece);
            // After a long pause, it does not catch up.
            next = (next + PIECE).max(Instant::now().checked_sub(10 * PIECE).unwrap_or(next));
            std::thread::sleep(next.saturating_duration_since(Instant::now()));
        }
    };
    std::thread::Builder::new().name("sound-in".into()).spawn(run).map_err(failed)?;
    Ok(Box::new(Ear(stop)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn waits_until_enough_is_there() {
        let mut w = Waiting::default();
        let some = |n: usize| 0.25f32.to_le_bytes().repeat(n);
        let heard = |w: &mut Waiting| {
            let mut piece = [0.5; PIECE_LEN];
            w.mix_into(&mut piece);
            piece[0] == 0.75 && piece[PIECE_LEN - 1] == 0.75
        };
        w.push(&some(AHEAD - 2));
        assert!(!heard(&mut w));
        w.push(&some(2));
        assert_eq!((0..5).map(|_| heard(&mut w)).collect::<Vec<_>>(), [true, true, true, true, false]);
        w.push(&some(PIECE_LEN));
        assert!(!heard(&mut w), "it ran dry, so it gathers again");
        w.push(&some(MOST));
        assert_eq!(w.samples.len(), AHEAD);
    }

    /// Our own sound must not come back to those who watch. With a server and nothing else that plays:
    /// `cargo test -p duskhope-client-core hears_others_only -- --ignored --nocapture`
    #[test]
    #[ignore = "needs PulseAudio or PipeWire, and pacat"]
    fn hears_others_only() {
        use pulseaudio::{protocol::PlaybackStreamParams, AsPlaybackSource};
        let loudest = Arc::new(Mutex::new(0f32));
        let to = loudest.clone();
        let _ear = listen(Box::new(move |s| {
            let mut m = to.lock();
            *m = s.iter().fold(*m, |m, v| m.max(v.abs()));
        }))
        .unwrap();
        let us = Client::from_env(c"us").unwrap();
        let params = PlaybackStreamParams {
            sample_spec: SampleSpec { format: SampleFormat::Float32Le, channels: 2, sample_rate: 48_000 },
            channel_map: ChannelMap::stereo(),
            ..Default::default()
        };
        let hum = |buf: &mut [u8]| {
            buf.as_chunks_mut::<4>().0.iter_mut().enumerate().for_each(|(i, b)| *b = (0.8 * (i as f32 * 0.05).sin()).to_le_bytes());
            buf.len()
        };
        let _ours = block_on(us.create_playback_stream(params, hum.as_playback_source())).unwrap();
        std::thread::sleep(Duration::from_secs(3));
        assert!(*loudest.lock() < 0.001, "we hear ourselves: {}", loudest.lock());
        // Another program, which ends when it has played this.
        let noise: Vec<u8> = (0..48_000 * 4).flat_map(|i| [0.3 * (i as f32 * 0.05).sin(); 2]).flat_map(f32::to_le_bytes).collect();
        let mut other = std::process::Command::new("pacat").args(["--format=float32le", "--rate=48000", "--channels=2"]).stdin(std::process::Stdio::piped()).spawn().unwrap();
        std::io::Write::write_all(&mut other.stdin.take().unwrap(), &noise).unwrap();
        let _ = other.wait();
        let now = *loudest.lock();
        println!("loudest: {now}");
        assert!((0.1..0.5).contains(&now), "{now}");
    }
}
