//! Encrypted UDP voice packets.
//!
//! Up to level 4, with ChaCha20-Poly1305:
//!
//! * Client → server: `[user u32 le][seq u64 le][AEAD(opus)]`
//! * Server → client: `[seq u64 le][AEAD(sender u32 le | frame_seq u64 le | opus)]`
//!
//! Since level 5, short ones. A server sends every packet to everyone in the channel, 50 times a second for each
//! who speaks, so every byte counts. They use AES-256-CCM-8 (RFC 6655), whose tag is meant to be 8 bytes long,
//! which that of Poly1305 is not:
//!
//! * Client → server: `[user u32 le | SHORT][low 3 bytes of seq][AEAD(opus)]`
//! * Server → client: `[low 3 bytes of seq][AEAD(sender, 7 bits a byte | low 2 bytes of frame_seq | opus)]`
//!
//! A client sends short ones to a server of level 5, and a server to those who sent it one.
//!
//! Since level 7, for connections that are slow or lose packets:
//!
//! * Client → server: `[user u32 le | SHORT | BUNDLE][low 3 bytes of seq][AEAD(one or two bundles)]`, see [`Frames`].
//!   What can be said in a short packet still is.
//! * Client → server: `[user u32 le | SHORT | PROBE][low 3 bytes of a count of its own][AEAD(probe)]`, see [`Probe`].
//! * Server → client, to those who sent it a probe:
//!   `[low 3 bytes of seq][AEAD(sender * 2 + whether it is a bundle, 7 bits a byte | low 2 bytes of the last frame_seq | opus or bundle)]`,
//!   or for sender 0 an [`Answer`].
//!
//! `seq` doubles as the AEAD nonce counter, so it must never repeat per key and direction.
//! Client sequence numbers advance once per 20 ms tick (also for silent ticks that are not
//! sent), which lets the receiver tell packet loss from silence.
//! An empty Opus payload is a keep-alive that registers the client's UDP address. A probe does that too.

use std::{
    collections::HashMap,
    time::{Duration, Instant},
};

use aes::Aes256Enc;
use ccm::{consts, Ccm};
use chacha20poly1305::{aead::AeadInOut, ChaCha20Poly1305, Key, KeyInit, Nonce, Tag};

use crate::UserId;

pub const TAG_LEN: usize = 16;
pub const C2S_HEADER: usize = 4 + 8;
pub const S2C_HEADER: usize = 8;
pub const MAX_PACKET: usize = 1500;

const SHORT_TAG_LEN: usize = 8;
const SHORT_C2S_HEADER: usize = 4 + SEQ_LEN;
const SEQ_LEN: usize = 3;
/// Marks a short packet to the server. No server hands out that many user ids.
const SHORT: UserId = 1 << 31;
/// With [`SHORT`]: there are bundles in it.
const BUNDLE: UserId = 1 << 30;
/// With [`SHORT`]: a probe.
const PROBE: UserId = 1 << 29;

const DIR_C2S: u8 = 0;
const DIR_S2C: u8 = 1;
/// Not a direction: makes the key for short packets.
const DIR_KEY: u8 = 2;
const DIR_PROBE: u8 = 3;
/// Server → client since level 7. It counts together with [`DIR_S2C`].
const DIR_S2C_7: u8 = 4;

/// The most frames in one bundle.
pub const MAX_FRAMES: usize = 8;

/// How a client wants to hear the others.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum Wish {
    #[default]
    Normal = 0,
    /// Packets get lost: every frame twice.
    Twice = 1,
    /// Little gets through: the light version of everybody who sends one.
    Light = 2,
    /// For a moment nothing. What is on its way would hold up all that comes behind it.
    Nothing = 3,
}

impl From<u8> for Wish {
    fn from(b: u8) -> Self {
        match b {
            1 => Self::Twice,
            2 => Self::Light,
            3 => Self::Nothing,
            _ => Self::Normal,
        }
    }
}

/// Asks the server how the connection is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Probe {
    /// When it was sent, in ms, by the clock of the client.
    pub stamp: u16,
    pub wish: Wish,
    /// So many bytes more than it needs, and as many come back. How much longer that takes shows how fast the
    /// connection is, without any voice that would have to wait.
    pub ballast: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Answer {
    /// That of the probe.
    pub stamp: u16,
    /// When that came, in ms, by the clock of the server.
    pub at: u16,
    /// How many packets with voice came from the client until then.
    pub received: u16,
    /// Somebody in the channel wants the light version.
    pub light: bool,
}

/// Frames that go together, one 20 ms after the other. Written as
/// `[LIGHT | MORE | back << 3 | how many - 1][size of each, but the last only with MORE][opus of each]`, with sizes as in
/// Opus. The last frame belongs `back` ticks before the number of the packet. With MORE another bundle follows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Frames<'a> {
    /// A version that needs little of the connection.
    pub light: bool,
    first: u64,
    count: usize,
    frames: [&'a [u8]; MAX_FRAMES],
}

impl<'a> Frames<'a> {
    const LIGHT: u8 = 1 << 7;
    const MORE: u8 = 1 << 6;
    /// The last frame can be so many ticks before the packet.
    pub const MAX_BACK: u64 = 7;

    /// One or more, up to [`MAX_FRAMES`], that end with the frame `last`.
    pub fn new(light: bool, last: u64, of: &[&'a [u8]]) -> Self {
        let count = of.len().clamp(1, MAX_FRAMES);
        let mut frames = [&[][..]; MAX_FRAMES];
        frames[..count].copy_from_slice(&of[..count]);
        Self { light, first: last.saturating_add(1).saturating_sub(count as u64), count, frames }
    }

    pub fn last(&self) -> u64 {
        self.first + self.count as u64 - 1
    }

    /// With their numbers.
    pub fn iter(&self) -> impl Iterator<Item = (u64, &'a [u8])> + use<'a> {
        let first = self.first;
        self.frames.into_iter().take(self.count).enumerate().map(move |(i, f)| (first + i as u64, f))
    }

    /// Those that did not come before: all in one, unless there is one that did between them.
    pub fn fresh<'b>(&'b self, seen: &'b mut Window) -> impl Iterator<Item = Self> + use<'a, 'b> {
        let mut at = 0;
        std::iter::from_fn(move || {
            let mut new = |i: usize| seen.first(self.first + i as u64) == Some(true);
            let start = (at..self.count).find(|i| new(*i))?;
            let end = (start + 1..self.count).find(|i| !new(*i)).unwrap_or(self.count);
            at = end + 1;
            Some(Self::new(self.light, self.first + end as u64 - 1, &self.frames[start..end]))
        })
    }

    /// Adds it to a packet with this number. `more` tells that another one follows.
    pub fn write(&self, seq: u64, more: bool, out: &mut Vec<u8>) {
        let flags = if self.light { Self::LIGHT } else { 0 } | if more { Self::MORE } else { 0 };
        out.push(flags | (seq.saturating_sub(self.last()).min(Self::MAX_BACK) as u8) << 3 | (self.count - 1) as u8);
        for f in &self.frames[..self.count - usize::from(!more)] {
            if f.len() < 252 {
                out.push(f.len() as u8);
            } else {
                let low = 252 + (f.len() & 3);
                out.extend([low as u8, ((f.len() - low) >> 2) as u8]);
            }
        }
        self.frames[..self.count].iter().for_each(|f| out.extend_from_slice(f));
    }

    /// Takes one from a packet with this number, and what follows it.
    pub fn read(seq: u64, body: &'a [u8]) -> Option<(Self, &'a [u8])> {
        let (&head, mut rest) = body.split_first()?;
        let more = head & Self::MORE != 0;
        let count = usize::from(head & 7) + 1;
        let mut sizes = [0; MAX_FRAMES];
        for size in &mut sizes[..count - usize::from(!more)] {
            let (&low, after) = rest.split_first()?;
            (*size, rest) = (low.into(), after);
            if low >= 252 {
                let (&high, after) = rest.split_first()?;
                (*size, rest) = (*size + 4 * usize::from(high), after);
            }
        }
        if !more {
            sizes[count - 1] = rest.len().checked_sub(sizes[..count - 1].iter().sum())?;
        }
        let mut frames = [&[][..]; MAX_FRAMES];
        for (frame, size) in frames.iter_mut().zip(sizes).take(count) {
            (*frame, rest) = rest.split_at_checked(size)?;
            if frame.is_empty() {
                return None;
            }
        }
        let last = seq.checked_sub(u64::from(head >> 3 & 7))?;
        let first = last.checked_add(1)?.checked_sub(count as u64)?;
        Some((Self { light: head & Self::LIGHT != 0, first, count, frames }, rest))
    }
}

/// Which numbers came, of the last 64: some overtake others on the way.
#[derive(Debug, Clone, Copy, Default)]
pub struct Window {
    highest: u64,
    /// The lowest bit is for the highest number.
    came: u64,
}

impl Window {
    pub fn highest(&self) -> u64 {
        self.highest
    }

    /// Notes that one came. `None` if it is too old to tell, or else whether it is the first time.
    pub fn first(&mut self, seq: u64) -> Option<bool> {
        if seq > self.highest {
            self.came = if seq - self.highest < 64 { self.came << (seq - self.highest) } else { 0 } | 1;
            self.highest = seq;
            return Some(true);
        }
        let bit = 1 << Some(self.highest - seq).filter(|n| *n < 64)?;
        let first = self.came & bit == 0;
        self.came |= bit;
        Some(first)
    }
}

/// What a client understands, by what it sent.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
#[repr(u8)]
pub enum Dialect {
    #[default]
    Long = 0,
    Short = 1,
    /// Level 7.
    Bundles = 2,
}

impl From<u8> for Dialect {
    fn from(b: u8) -> Self {
        match b {
            0 => Self::Long,
            1 => Self::Short,
            _ => Self::Bundles,
        }
    }
}

/// What a client sent.
#[derive(Debug, PartialEq, Eq)]
pub enum FromClient<'a> {
    /// Without any opus it only keeps the way open.
    Frame { seq: u64, dialect: Dialect, opus: &'a [u8] },
    /// To be read with [`Frames::read`].
    Bundles { seq: u64, body: &'a [u8] },
    Probe { count: u64, probe: Probe },
}

/// What a server sent.
#[derive(Debug, PartialEq, Eq)]
pub enum FromServer<'a> {
    /// The answer to one that keeps the way open.
    Alive,
    Answer(Answer),
    Voice { from: UserId, frames: Frames<'a> },
}

type Short = Ccm<Aes256Enc, consts::U8, consts::U13>;

#[derive(Clone)]
pub struct VoiceCipher {
    long: ChaCha20Poly1305,
    short: Short,
}

fn nonce(dir: u8, seq: u64) -> Nonce {
    let mut n = [0u8; 12];
    n[0] = dir;
    n[4..].copy_from_slice(&seq.to_le_bytes());
    n.into()
}

fn short_nonce(dir: u8, seq: u64) -> ccm::Nonce<consts::U13> {
    let mut n = [0u8; 13];
    n[0] = dir;
    n[5..].copy_from_slice(&seq.to_le_bytes());
    n.into()
}

/// The number with these low `bits` that is the first from `from` on.
fn widen(low: u64, bits: u32, from: u64) -> u64 {
    from.wrapping_add(low.wrapping_sub(from) & ((1 << bits) - 1))
}

/// The number that the low bytes in a header stand for: the closest to the last one.
fn whole_seq(low: &[u8], last: u64) -> u64 {
    let low = u64::from(low[0]) | u64::from(low[1]) << 8 | u64::from(low[2]) << 16;
    widen(low, 24, last.saturating_sub(1 << 23))
}

impl VoiceCipher {
    pub fn new(key: &[u8; 32]) -> Self {
        let long = ChaCha20Poly1305::new(&Key::from(*key));
        // Never one key for two ciphers.
        let mut other = [0u8; 32];
        let _ = long.encrypt_inout_detached(&nonce(DIR_KEY, 0), &[], (&mut other[..]).into()).expect("encrypt");
        Self { long, short: Short::new(&other.into()) }
    }

    /// Reads the (unauthenticated) user id used to look up the key.
    pub fn peek_user(pkt: &[u8]) -> Option<UserId> {
        let id = u32::from_le_bytes(pkt.get(..4)?.try_into().ok()?);
        Some(id & if id & SHORT != 0 { !(SHORT | BUNDLE | PROBE) } else { !SHORT })
    }

    /// Encrypts what follows the first `head` bytes from `start` on, and adds the tag.
    fn seal(&self, dir: u8, seq: u64, start: usize, head: usize, short: bool, out: &mut Vec<u8>) {
        let (aad, body) = out[start..].split_at_mut(head);
        if short {
            let tag = self.short.encrypt_inout_detached(&short_nonce(dir, seq), aad, body.into()).expect("encrypt");
            out.extend_from_slice(&tag);
        } else {
            let tag = self.long.encrypt_inout_detached(&nonce(dir, seq), aad, body.into()).expect("encrypt");
            out.extend_from_slice(&tag);
        }
    }

    /// Decrypts in place. A long packet that is not genuine stays as it was.
    fn open<'a>(&self, dir: u8, seq: u64, head: usize, short: bool, pkt: &'a mut [u8]) -> Option<&'a mut [u8]> {
        let (aad, rest) = pkt.split_at_mut_checked(head)?;
        let (body, tag) = rest.split_at_mut_checked(rest.len().checked_sub(if short { SHORT_TAG_LEN } else { TAG_LEN })?)?;
        if short {
            self.short.decrypt_inout_detached(&short_nonce(dir, seq), aad, (&mut *body).into(), &ccm::Tag::try_from(&*tag).ok()?).ok()?;
        } else {
            self.long.decrypt_inout_detached(&nonce(dir, seq), aad, (&mut *body).into(), &Tag::try_from(&*tag).ok()?).ok()?;
        }
        Some(body)
    }

    pub fn seal_c2s(&self, user: UserId, seq: u64, opus: &[u8], short: bool, out: &mut Vec<u8>) {
        out.clear();
        out.extend_from_slice(&(if short { user | SHORT } else { user }).to_le_bytes());
        out.extend_from_slice(&seq.to_le_bytes()[..if short { SEQ_LEN } else { 8 }]);
        let head = out.len();
        out.extend_from_slice(opus);
        self.seal(DIR_C2S, seq, 0, head, short, out);
    }

    /// `more` goes behind `first`. Their numbers count together with those of [`Self::seal_c2s`].
    pub fn seal_bundles(&self, user: UserId, seq: u64, first: &Frames, more: Option<&Frames>, out: &mut Vec<u8>) {
        out.clear();
        out.extend_from_slice(&(user | SHORT | BUNDLE).to_le_bytes());
        out.extend_from_slice(&seq.to_le_bytes()[..SEQ_LEN]);
        first.write(seq, more.is_some(), out);
        if let Some(more) = more {
            more.write(seq, false, out);
        }
        self.seal(DIR_C2S, seq, 0, SHORT_C2S_HEADER, true, out);
    }

    /// Probes have a `count` of their own, so that they leave no gap in what is said.
    pub fn seal_probe(&self, user: UserId, count: u64, probe: Probe, out: &mut Vec<u8>) {
        out.clear();
        out.extend_from_slice(&(user | SHORT | PROBE).to_le_bytes());
        out.extend_from_slice(&count.to_le_bytes()[..SEQ_LEN]);
        out.extend_from_slice(&probe.stamp.to_le_bytes());
        out.push(probe.wish as u8);
        out.resize(out.len() + probe.ballast, 0);
        self.seal(DIR_PROBE, count, 0, SHORT_C2S_HEADER, true, out);
    }

    /// `pkt` is decrypted in place. `last` is the highest `seq` so far, and `last_probe` that of the probes.
    pub fn open_c2s<'a>(&self, pkt: &'a mut [u8], last: u64, last_probe: u64) -> Option<FromClient<'a>> {
        let id = u32::from_le_bytes(pkt.get(..4)?.try_into().ok()?);
        if id & SHORT == 0 {
            let seq = u64::from_le_bytes(pkt.get(4..C2S_HEADER)?.try_into().ok()?);
            let opus = self.open(DIR_C2S, seq, C2S_HEADER, false, pkt)?;
            return Some(FromClient::Frame { seq, dialect: Dialect::Long, opus });
        }
        let low = pkt.get(4..SHORT_C2S_HEADER)?;
        if id & PROBE != 0 {
            let count = whole_seq(low, last_probe);
            let body = self.open(DIR_PROBE, count, SHORT_C2S_HEADER, true, pkt)?;
            let (stamp, rest) = body.split_first_chunk()?;
            let (&wish, ballast) = rest.split_first()?;
            let probe = Probe { stamp: u16::from_le_bytes(*stamp), wish: wish.into(), ballast: ballast.len() };
            return Some(FromClient::Probe { count, probe });
        }
        let seq = whole_seq(low, last);
        let body = self.open(DIR_C2S, seq, SHORT_C2S_HEADER, true, pkt)?;
        Some(if id & BUNDLE != 0 { FromClient::Bundles { seq, body } } else { FromClient::Frame { seq, dialect: Dialect::Short, opus: body } })
    }

    /// Adds a packet with one frame behind what is in `out`.
    pub fn seal_s2c(&self, seq: u64, sender: UserId, frame_seq: u64, opus: &[u8], dialect: Dialect, out: &mut Vec<u8>) {
        let start = out.len();
        if dialect == Dialect::Long {
            out.extend_from_slice(&seq.to_le_bytes());
            out.extend_from_slice(&sender.to_le_bytes());
            out.extend_from_slice(&frame_seq.to_le_bytes());
            out.extend_from_slice(opus);
            return self.seal(DIR_S2C, seq, start, S2C_HEADER, false, out);
        }
        let new = dialect == Dialect::Bundles;
        out.extend_from_slice(&seq.to_le_bytes()[..SEQ_LEN]);
        put_number(if new { u64::from(sender) << 1 } else { sender.into() }, out);
        out.extend_from_slice(&frame_seq.to_le_bytes()[..2]);
        out.extend_from_slice(opus);
        self.seal(if new { DIR_S2C_7 } else { DIR_S2C }, seq, start, SEQ_LEN, true, out);
    }

    /// Adds a packet with a bundle behind what is in `out`, for [`Dialect::Bundles`].
    pub fn seal_frames(&self, seq: u64, sender: UserId, frames: &Frames, out: &mut Vec<u8>) {
        let start = out.len();
        out.extend_from_slice(&seq.to_le_bytes()[..SEQ_LEN]);
        put_number(u64::from(sender) << 1 | 1, out);
        out.extend_from_slice(&frames.last().to_le_bytes()[..2]);
        frames.write(frames.last(), false, out);
        self.seal(DIR_S2C_7, seq, start, SEQ_LEN, true, out);
    }

    /// With as much ballast as the probe had.
    pub fn seal_answer(&self, seq: u64, a: Answer, ballast: usize, out: &mut Vec<u8>) {
        let start = out.len();
        out.extend_from_slice(&seq.to_le_bytes()[..SEQ_LEN]);
        out.push(0);
        for n in [a.stamp, a.at, a.received] {
            out.extend_from_slice(&n.to_le_bytes());
        }
        out.push(a.light.into());
        out.resize(out.len() + ballast, 0);
        self.seal(DIR_S2C_7, seq, start, SEQ_LEN, true, out);
    }
}

/// With 7 bits a byte.
fn put_number(mut n: u64, out: &mut Vec<u8>) {
    while n >= 0x80 {
        out.push(n as u8 | 0x80);
        n >>= 7;
    }
    out.push(n as u8);
}

fn take_number(body: &mut &[u8]) -> Option<u64> {
    let mut n = 0;
    for shift in (0..35).step_by(7) {
        let (&byte, rest) = body.split_first()?;
        *body = rest;
        n |= u64::from(byte & 0x7f) << shift;
        if byte < 0x80 {
            break;
        }
    }
    Some(n)
}

/// Whether packets get lost on the way, seen from where they arrive.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Tally {
    pub received: u64,
    /// The number of the last one, of which there are as many as were sent.
    pub last: u64,
}

/// Opens what a server sends, and remembers what short packets leave out.
#[derive(Default)]
pub struct Ears {
    /// The newest kind that came. From then on nothing older does.
    dialect: Dialect,
    tally: Tally,
    /// The highest `frame_seq` of everyone, and when it came.
    heard: HashMap<UserId, (u64, Instant)>,
}

impl Ears {
    /// So many packets may overtake one.
    const LATE: u64 = 64;
    /// Nothing is that late.
    const PAUSE: Duration = Duration::from_secs(5);

    pub fn tally(&self) -> Tally {
        self.tally
    }

    /// After more than 20 minutes of silence the numbers of the frames may be too low, but they never go back.
    pub fn open<'a>(&mut self, cipher: &VoiceCipher, pkt: &'a mut [u8], now: Instant) -> Option<FromServer<'a>> {
        if self.dialect == Dialect::Long {
            let seq = u64::from_le_bytes(pkt.get(..S2C_HEADER)?.try_into().ok()?);
            if cipher.open(DIR_S2C, seq, S2C_HEADER, false, pkt).is_some() {
                self.count(seq);
                let body = &pkt[S2C_HEADER..pkt.len() - TAG_LEN];
                let (sender, rest) = body.split_first_chunk()?;
                let (frame_seq, opus) = rest.split_first_chunk()?;
                return Some(voice(u32::from_le_bytes(*sender), u64::from_le_bytes(*frame_seq), opus));
            }
        }
        let seq = whole_seq(pkt.get(..SEQ_LEN)?, self.tally.last);
        let mut new = true;
        if self.dialect < Dialect::Bundles {
            // One that is not genuine is changed by trying, so that is done with another.
            let mut copy = [0; MAX_PACKET];
            let copy = copy.get_mut(..pkt.len())?;
            copy.copy_from_slice(pkt);
            new = cipher.open(DIR_S2C_7, seq, SEQ_LEN, true, copy).is_some();
        }
        let mut body: &[u8] = cipher.open(if new { DIR_S2C_7 } else { DIR_S2C }, seq, SEQ_LEN, true, pkt)?;
        self.dialect = if new { Dialect::Bundles } else { Dialect::Short };
        self.count(seq);
        let number = take_number(&mut body)?;
        if new && number == 0 {
            let (&[a, b, c, d, e, f, light], _) = body.split_first_chunk()?;
            let [stamp, at, received] = [[a, b], [c, d], [e, f]].map(u16::from_le_bytes);
            return Some(FromServer::Answer(Answer { stamp, at, received, light: light & 1 != 0 }));
        }
        let sender = UserId::try_from(if new { number >> 1 } else { number }).ok()?;
        let (low, rest) = body.split_first_chunk()?;
        let from = match self.heard.get(&sender) {
            Some(&(last, at)) if now.duration_since(at) < Self::PAUSE => last.saturating_sub(Self::LATE),
            Some(&(last, _)) => last + 1,
            // Leaves room for those before it.
            None => 1 << 16,
        };
        let frame_seq = widen(u16::from_le_bytes(*low).into(), 16, from);
        let heard = if new && number & 1 != 0 { FromServer::Voice { from: sender, frames: Frames::read(frame_seq, rest)?.0 } } else { voice(sender, frame_seq, rest) };
        let last = self.heard.get(&sender).map_or(0, |h| h.0);
        self.heard.insert(sender, (last.max(frame_seq), now));
        Some(heard)
    }

    fn count(&mut self, seq: u64) {
        self.tally.received += 1;
        self.tally.last = self.tally.last.max(seq);
    }
}

fn voice(from: UserId, seq: u64, opus: &[u8]) -> FromServer<'_> {
    if opus.is_empty() { FromServer::Alive } else { FromServer::Voice { from, frames: Frames::new(false, seq, &[opus]) } }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DIALECTS: [Dialect; 3] = [Dialect::Long, Dialect::Short, Dialect::Bundles];

    /// Who said it, and the number and content of its only frame.
    fn one(heard: Option<FromServer>) -> Option<(UserId, u64, Vec<u8>)> {
        let FromServer::Voice { from, frames } = heard? else { return None };
        let (seq, opus) = frames.iter().next()?;
        assert_eq!(frames.iter().count(), 1);
        Some((from, seq, opus.to_vec()))
    }

    /// Any change makes a packet useless, and so does leaving out the end.
    fn only_whole(pkt: &[u8], mut open: impl FnMut(&mut [u8]) -> bool) {
        for i in 0..pkt.len() {
            for bit in 0..8 {
                let mut bad = pkt.to_vec();
                bad[i] ^= 1 << bit;
                assert!(!open(&mut bad), "{i} {bit}");
            }
            assert!(!open(&mut pkt.to_vec()[..i]), "{i}");
        }
        assert!(open(&mut pkt.to_vec()));
    }

    #[test]
    fn roundtrip_and_tamper() {
        let c = VoiceCipher::new(&[7; 32]);
        let mut pkt = Vec::new();
        for (short, dialect) in [(false, Dialect::Long), (true, Dialect::Short)] {
            c.seal_c2s(5, 42, b"opus", short, &mut pkt);
            assert_eq!(VoiceCipher::peek_user(&pkt), Some(5));
            only_whole(&pkt, |p| c.open_c2s(p, 41, 0).is_some());
            assert_eq!(c.open_c2s(&mut pkt, 41, 0).unwrap(), FromClient::Frame { seq: 42, dialect, opus: b"opus" });
        }
        for dialect in DIALECTS {
            for sender in [1, 5, 63, 64, 127, 128, 70_000, PROBE - 1] {
                let now = Instant::now();
                pkt.clear();
                c.seal_s2c(9, sender, 42, b"hello", dialect, &mut pkt);
                let mut ears = Ears::default();
                only_whole(&pkt, |p| one(ears.open(&c, p, now)).is_some_and(|(_, _, opus)| opus == b"hello"));
                let (from, frame, opus) = one(Ears::default().open(&c, &mut pkt, now)).unwrap();
                assert_eq!((from, frame % (1 << 16), &opus[..]), (sender, 42, &b"hello"[..]));
            }
        }
    }

    #[test]
    fn short_ones_are_short() {
        let c = VoiceCipher::new(&[7; 32]);
        let mut pkt = Vec::new();
        for dialect in [Dialect::Short, Dialect::Bundles] {
            pkt.clear();
            c.seal_s2c(1 << 40, 50, 1 << 40, &[0; 80], dialect, &mut pkt);
            assert_eq!(pkt.len(), 80 + 14);
        }
        c.seal_c2s(100, 1 << 40, &[0; 80], true, &mut pkt);
        assert_eq!(pkt.len(), 80 + 15);
    }

    #[test]
    fn bundles_roundtrip() {
        let c = VoiceCipher::new(&[7; 32]);
        for size in [1, 251, 252, 253, 254, 255, 256, 257, 480, 1275] {
            let (frame, mut out) = (vec![7; size], Vec::new());
            let bundle = Frames::new(false, 9, &[&frame, b"x", &frame]);
            bundle.write(9, true, &mut out);
            assert_eq!(Frames::read(9, &out), Some((bundle, &[][..])), "{size}");
        }
        let long: Vec<Vec<u8>> = [1, 251, 252, 253, 255, 20, 30, 40].iter().map(|n| vec![*n as u8; *n]).collect();
        let all: Vec<&[u8]> = long.iter().map(|f| &f[..]).collect();
        let mut pkt = Vec::new();
        for n in 1..=MAX_FRAMES {
            for back in [0, 1, Frames::MAX_BACK] {
                let (loud, light) = (Frames::new(false, 100, &all[..n.min(5)]), Frames::new(true, 100 - back, &all[..n]));
                c.seal_bundles(5, 100, &loud, Some(&light), &mut pkt);
                assert_eq!(VoiceCipher::peek_user(&pkt), Some(5));
                let Some(FromClient::Bundles { seq: 100, body }) = c.open_c2s(&mut pkt, 99, 7) else { panic!() };
                let (first, rest) = Frames::read(100, body).unwrap();
                let (second, rest) = Frames::read(100, rest).unwrap();
                assert_eq!((first, second, rest.len()), (loud, light, 0));
                // And on to somebody else.
                pkt.clear();
                c.seal_frames(9, 5, &light, &mut pkt);
                let mut ears = Ears::default();
                let Some(FromServer::Voice { from: 5, frames }) = ears.open(&c, &mut pkt, Instant::now()) else { panic!() };
                assert_eq!(frames.last() % (1 << 16), 100 - back);
                assert!(frames.light && frames.iter().map(|f| f.1).eq(all[..n].iter().copied()));
            }
        }
        let some = Frames::new(false, 10, &all[..4]);
        let mut seen = Window::default();
        let mut fresh = |some: Frames| some.fresh(&mut seen).map(|f| f.iter().map(|f| f.0).collect()).collect::<Vec<Vec<u64>>>();
        assert_eq!(fresh(Frames::new(false, 8, &all[..1])), [[8]]);
        assert_eq!(fresh(some), [vec![7], vec![9, 10]]);
        assert!(fresh(some).is_empty());
    }

    #[test]
    fn packets_that_overtake_others_are_not_the_end_of_those() {
        let mut w = Window::default();
        let first: Vec<_> = [1, 3, 2, 3, 2, 70, 7, 6, 69, 200, 199, 136].iter().map(|n| w.first(*n)).collect();
        let (yes, no) = (Some(true), Some(false));
        assert_eq!(first, [yes, yes, yes, no, no, yes, yes, None, yes, yes, yes, None]);
        assert_eq!(w.highest(), 200);
    }

    #[test]
    fn nonsense_is_no_bundle() {
        let mut random = 1u32;
        for len in 0..40 {
            for _ in 0..2000 {
                let body: Vec<u8> = (0..len).map(|_| { random = random.wrapping_mul(1_664_525).wrapping_add(1_013_904_223); (random >> 24) as u8 }).collect();
                if let Some((frames, rest)) = Frames::read(50, &body) {
                    assert!(frames.iter().all(|(seq, f)| seq <= 50 && !f.is_empty()) && rest.len() < len);
                }
                let _ = Frames::read(0, &body);
            }
        }
    }

    #[test]
    fn probes_and_answers_roundtrip() {
        let c = VoiceCipher::new(&[7; 32]);
        let mut pkt = Vec::new();
        for wish in [Wish::Normal, Wish::Twice, Wish::Light] {
            let probe = Probe { stamp: 54_321, wish, ballast: 7 };
            c.seal_probe(5, 3, probe, &mut pkt);
            assert_eq!(VoiceCipher::peek_user(&pkt), Some(5));
            only_whole(&pkt, |p| c.open_c2s(p, 1 << 30, 2).is_some());
            assert_eq!(c.open_c2s(&mut pkt, 1 << 30, 2), Some(FromClient::Probe { count: 3, probe }));
        }
        let answer = Answer { stamp: 54_321, at: 12_345, received: 65_535, light: true };
        pkt.clear();
        c.seal_answer(1, answer, 9, &mut pkt);
        assert_eq!(Ears::default().open(&c, &mut pkt, Instant::now()), Some(FromServer::Answer(answer)));
    }

    #[test]
    fn a_connection_can_go_on_with_a_newer_kind() {
        let c = VoiceCipher::new(&[7; 32]);
        let mut ears = Ears::default();
        for (seq, dialect) in DIALECTS.into_iter().enumerate() {
            let mut pkt = Vec::new();
            c.seal_s2c(seq as u64, 3, 70_000 + seq as u64, b"x", dialect, &mut pkt);
            assert_eq!(one(ears.open(&c, &mut pkt, Instant::now())).unwrap().1 % (1 << 16), 70_000 % (1 << 16) + seq as u64);
        }
        assert_eq!(ears.tally(), Tally { received: 3, last: 2 });
    }

    #[test]
    fn numbers_go_on_where_they_wrap() {
        let c = VoiceCipher::new(&[7; 32]);
        let (mut ears, mut pkt) = (Ears::default(), Vec::new());
        let start = Instant::now();
        let mut open = |seq: u64, frame: u64, at: u64| {
            pkt.clear();
            c.seal_s2c(seq, 3, frame, b"x", Dialect::Short, &mut pkt);
            one(ears.open(&c, &mut pkt, start + Duration::from_secs(at))).unwrap().1
        };
        // The first says where it starts; loss, one that is late, and both numbers wrap.
        let base = open((1 << 24) - 3, 65_530, 0) - 65_530;
        for (seq, frame) in [((1 << 24) - 2, 65_531), (1 << 24, 65_537), ((1 << 24) - 1, 65_535), ((1 << 24) + 9, 65_540)] {
            assert_eq!(open(seq, frame, 1) - base, frame);
        }
        // An hour of silence, and then a new connection that starts at 1: never back.
        let after = open((1 << 24) + 10, 65_540 + 180_000, 3600);
        assert!(after - base > 65_540);
        assert!(open((1 << 24) + 11, 1, 3700) > after);
        // The server as well.
        for seq in [(1 << 24) - 1, 1 << 24, (1 << 24) + 1] {
            c.seal_c2s(3, seq, b"x", true, &mut pkt);
            assert!(matches!(c.open_c2s(&mut pkt, (1 << 24) - 2, 0), Some(FromClient::Frame { seq: s, .. }) if s == seq));
        }
    }
}
