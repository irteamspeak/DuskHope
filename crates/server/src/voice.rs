//! Passes on voice. On threads of its own, so that nothing else the server does holds it up.

use std::{
    net::SocketAddr,
    sync::{atomic::Ordering, Arc},
    time::{Duration, Instant},
};

use duskhope_protocol::voice::{Answer, Dialect, Frames, FromClient, Probe, VoiceCipher, Window, Wish};
use tracing::{debug, info};

use crate::{
    state::{Hall, Session},
    udp::{bind, Outgoing, Port},
};

/// Somebody who sent no light version for this long sends none.
const LIGHT_GONE: Duration = Duration::from_secs(1);

/// What somebody said last.
#[derive(Default)]
pub struct Speech {
    /// The frames that were passed on.
    passed: Window,
    /// The last of them, for those who want everything twice.
    before: (u64, Vec<u8>),
    /// The same for the light version, and when that came.
    light: Window,
    light_at: Option<Instant>,
}

/// Returns what the server itself can send with.
pub fn spawn(hall: Arc<Hall>, addr: SocketAddr, workers: usize) -> anyhow::Result<Port> {
    // SO_REUSEPORT load-balancing across sockets is a Unix feature; Windows uses one socket.
    let workers = if cfg!(unix) { workers } else { 1 };
    // All before the first starts, so that everybody's packets go to the same one from the beginning.
    let sockets = (0..workers).map(|_| bind(addr, workers > 1)).collect::<Result<Vec<_>, _>>()?;
    // One of them for what the server says itself: people take packets from this address only. It is not another
    // socket, as that would get its share of what comes in.
    let own = Port::new(sockets[0].try_clone()?);
    let ports: Vec<Port> = sockets.into_iter().map(Port::new).collect();
    for (i, port) in ports.into_iter().enumerate() {
        // Here, not there: every thread that asks for memory gets a store of its own.
        let (hall, out) = (hall.clone(), Outgoing::with_room());
        std::thread::Builder::new().name(format!("voice-{i}")).stack_size(256 << 10).spawn(move || run(&hall, port, out))?;
    }
    info!("voice relay up on udp {addr} with {workers} worker(s)");
    Ok(own)
}

fn run(hall: &Hall, mut port: Port, mut out: Outgoing) {
    let started = Instant::now();
    loop {
        out.clear();
        let now = Instant::now();
        if let Err(e) = port.receive(|pkt, from| take(hall, pkt, from, started, &mut out)) {
            debug!("voice: {e}");
            // Should it fail at once every time, that must not take all of the processor.
            if now.elapsed() < Duration::from_millis(1) {
                std::thread::sleep(Duration::from_millis(1));
            }
            continue;
        }
        port.send(&out);
    }
}

fn take(hall: &Hall, pkt: &mut [u8], from: SocketAddr, started: Instant, out: &mut Outgoing) {
    let Some(sess) = VoiceCipher::peek_user(pkt).and_then(|id| hall.session(id)) else { return };
    let (packets, probes) = *sess.came.lock();
    let Some(what) = sess.cipher.open_c2s(pkt, packets.highest(), probes.highest()) else { return };
    // Replay protection: each only once, and none that is too old to know that. Those that overtake others are fine.
    let newest = {
        let mut came = sess.came.lock();
        let (window, seq) = match what {
            FromClient::Frame { seq, .. } | FromClient::Bundles { seq, .. } => (&mut came.0, seq),
            FromClient::Probe { count, .. } => (&mut came.1, count),
        };
        if window.first(seq) != Some(true) {
            return;
        }
        window.highest() == seq
    };
    // Authenticated packet: (re)learn the client's NAT-mapped address.
    if newest && *sess.udp_addr.read() != Some(from) {
        *sess.udp_addr.write() = Some(from);
    }
    match what {
        FromClient::Frame { seq, dialect, opus } => {
            // Whoever sent a newer kind before goes on with that.
            if dialect > sess.dialect() {
                sess.dialect.store(dialect as u8, Ordering::Relaxed);
            }
            if opus.is_empty() {
                // Keep-alive; also echo so the client can confirm the path works.
                sess.cipher.seal_s2c(sess.next_out(), 0, 0, &[], sess.dialect(), &mut out.data);
                return out.end(from);
            }
            sess.voices.fetch_add(1, Ordering::Relaxed);
            speak(hall, &sess, &Frames::new(false, seq, &[opus]), out);
        }
        FromClient::Bundles { seq, body } => {
            sess.voices.fetch_add(1, Ordering::Relaxed);
            let Some((first, rest)) = Frames::read(seq, body) else { return };
            speak(hall, &sess, &first, out);
            if let Some((second, _)) = Frames::read(seq, rest).filter(|_| !rest.is_empty()) {
                speak(hall, &sess, &second, out);
            }
        }
        FromClient::Probe { probe: Probe { stamp, wish, ballast }, .. } => {
            sess.dialect.store(Dialect::Bundles as u8, Ordering::Relaxed);
            sess.wish.store(wish as u8, Ordering::Relaxed);
            let light = hall.members(sess.channel.load(Ordering::Relaxed)).is_some_and(|all| all.iter().any(|u| u.id != sess.id && matches!(u.wish(), Wish::Light | Wish::Nothing)));
            let answer = Answer { stamp, at: started.elapsed().as_millis() as u16, received: sess.voices.load(Ordering::Relaxed) as u16, light };
            sess.cipher.seal_answer(sess.next_out(), answer, ballast, &mut out.data);
            out.end(from);
        }
    }
}

/// Pass on what somebody said to everybody else in the channel, as they want it.
pub fn speak(hall: &Hall, sess: &Session, said: &Frames, out: &mut Outgoing) {
    let Some(peers) = hall.members(sess.channel.load(Ordering::Relaxed)) else { return };
    // Those who turned their speakers off would only throw it away.
    let peers = || peers.iter().filter(|p| p.id != sess.id && p.wish() != Wish::Nothing && !p.muted.read().speakers);
    let mut speech = sess.speech.lock();
    let speech = &mut *speech;
    if said.light {
        speech.light_at = Some(Instant::now());
        for light in said.fresh(&mut speech.light) {
            peers().filter(|p| p.wish() == Wish::Light).for_each(|p| send(p, sess, &light, out));
        }
        // Who sends nothing else has a slow connection, and then this is for all.
        // What is missing before the last one is not made up for: it would be late, and everything after it with it.
        let last = speech.passed.highest();
        for news in said.fresh(&mut speech.passed).filter(|f| f.last() > last) {
            peers().filter(|p| p.wish() != Wish::Light).for_each(|p| send(p, sess, &news, out));
        }
        return;
    }
    let has_light = speech.light_at.is_some_and(|at| at.elapsed() < LIGHT_GONE);
    // What came twice is passed on once, unless it got lost the first time.
    for news in said.fresh(&mut speech.passed) {
        let (last, before) = &speech.before;
        let mut frames = news.iter();
        let twice = match (frames.next(), frames.next()) {
            (Some((seq, opus)), None) if last.wrapping_add(1) == seq && !before.is_empty() => Frames::new(false, seq, &[before, opus]),
            _ => news,
        };
        for p in peers() {
            match p.wish() {
                Wish::Light if has_light => {}
                Wish::Twice => send(p, sess, &twice, out),
                _ => send(p, sess, &news, out),
            }
        }
        if let Some((seq, opus)) = news.iter().last().filter(|(seq, _)| *seq > *last) {
            speech.before.0 = seq;
            speech.before.1.clear();
            speech.before.1.extend_from_slice(opus);
        }
    }
}

fn send(to: &Session, from: &Session, frames: &Frames, out: &mut Outgoing) {
    let Some(addr) = *to.udp_addr.read() else { return };
    let dialect = to.dialect();
    if dialect == Dialect::Bundles && frames.iter().count() > 1 {
        to.cipher.seal_frames(to.next_out(), from.id, frames, &mut out.data);
        return out.end(addr);
    }
    // Older clients know nothing but one at a time.
    for (seq, opus) in frames.iter() {
        to.cipher.seal_s2c(to.next_out(), from.id, seq, opus, dialect, &mut out.data);
        out.end(addr);
    }
}
