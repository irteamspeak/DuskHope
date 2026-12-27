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
//! `seq` doubles as the AEAD nonce counter, so it must never repeat per key and direction.
//! Client sequence numbers advance once per 20 ms tick (also for silent ticks that are not
//! sent), which lets the receiver tell packet loss from silence.
//! An empty Opus payload is a keep-alive that registers the client's UDP address.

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

const DIR_C2S: u8 = 0;
const DIR_S2C: u8 = 1;
/// Not a direction: makes the key for short packets.
const DIR_KEY: u8 = 2;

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
        Some(u32::from_le_bytes(pkt.get(..4)?.try_into().ok()?) & !SHORT)
    }

    /// Encrypts what follows the first `head` bytes, and adds the tag.
    fn seal(&self, dir: u8, seq: u64, head: usize, short: bool, out: &mut Vec<u8>) {
        let (aad, body) = out.split_at_mut(head);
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
        self.seal(DIR_C2S, seq, head, short, out);
    }

    /// Returns `(seq, whether it is a short one, opus)`; `pkt` is decrypted in place. `last` is the highest
    /// `seq` so far.
    pub fn open_c2s<'a>(&self, pkt: &'a mut [u8], last: u64) -> Option<(u64, bool, &'a [u8])> {
        let short = u32::from_le_bytes(pkt.get(..4)?.try_into().ok()?) & SHORT != 0;
        let (seq, head) = if short {
            (whole_seq(pkt.get(4..SHORT_C2S_HEADER)?, last), SHORT_C2S_HEADER)
        } else {
            (u64::from_le_bytes(pkt.get(4..C2S_HEADER)?.try_into().ok()?), C2S_HEADER)
        };
        Some((seq, short, self.open(DIR_C2S, seq, head, short, pkt)?))
    }

    pub fn seal_s2c(&self, seq: u64, sender: UserId, frame_seq: u64, opus: &[u8], short: bool, out: &mut Vec<u8>) {
        out.clear();
        if short {
            out.extend_from_slice(&seq.to_le_bytes()[..SEQ_LEN]);
            let mut rest = sender;
            while rest >= 0x80 {
                out.push(rest as u8 | 0x80);
                rest >>= 7;
            }
            out.push(rest as u8);
            out.extend_from_slice(&frame_seq.to_le_bytes()[..2]);
        } else {
            out.extend_from_slice(&seq.to_le_bytes());
            out.extend_from_slice(&sender.to_le_bytes());
            out.extend_from_slice(&frame_seq.to_le_bytes());
        }
        out.extend_from_slice(opus);
        self.seal(DIR_S2C, seq, if short { SEQ_LEN } else { S2C_HEADER }, short, out);
    }
}

/// Opens what a server sends, and remembers what short packets leave out.
#[derive(Default)]
pub struct Ears {
    /// Short ones come, and from then on nothing else.
    short: bool,
    last: u64,
    /// The highest `frame_seq` of everyone, and when it came.
    heard: HashMap<UserId, (u64, Instant)>,
}

impl Ears {
    /// So many packets may overtake one.
    const LATE: u64 = 64;
    /// Nothing is that late.
    const PAUSE: Duration = Duration::from_secs(5);

    /// Returns `(sender, frame_seq, opus)`. After more than 20 minutes of silence `frame_seq` may be too low, but
    /// it never goes back.
    pub fn open<'a>(&mut self, cipher: &VoiceCipher, pkt: &'a mut [u8], now: Instant) -> Option<(UserId, u64, &'a [u8])> {
        if !self.short {
            let seq = u64::from_le_bytes(pkt.get(..S2C_HEADER)?.try_into().ok()?);
            if cipher.open(DIR_S2C, seq, S2C_HEADER, false, pkt).is_some() {
                let body = &pkt[S2C_HEADER..pkt.len() - TAG_LEN];
                let (sender, rest) = body.split_first_chunk()?;
                let (frame_seq, opus) = rest.split_first_chunk()?;
                return Some((u32::from_le_bytes(*sender), u64::from_le_bytes(*frame_seq), opus));
            }
        }
        let seq = whole_seq(pkt.get(..SEQ_LEN)?, self.last);
        let mut body: &[u8] = cipher.open(DIR_S2C, seq, SEQ_LEN, true, pkt)?;
        self.short = true;
        self.last = self.last.max(seq);
        let mut sender = 0;
        for shift in (0..32).step_by(7) {
            let (&byte, rest) = body.split_first()?;
            body = rest;
            sender |= UserId::from(byte & 0x7f) << shift;
            if byte < 0x80 {
                break;
            }
        }
        let (low, opus) = body.split_first_chunk()?;
        let from = match self.heard.get(&sender) {
            Some(&(last, at)) if now.duration_since(at) < Self::PAUSE => last.saturating_sub(Self::LATE),
            Some(&(last, _)) => last + 1,
            // Leaves room for those before it.
            None => 1 << 16,
        };
        let frame_seq = widen(u16::from_le_bytes(*low).into(), 16, from);
        let last = self.heard.get(&sender).map_or(0, |h| h.0);
        self.heard.insert(sender, (last.max(frame_seq), now));
        Some((sender, frame_seq, opus))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_and_tamper() {
        let c = VoiceCipher::new(&[7; 32]);
        let mut pkt = Vec::new();
        for short in [false, true] {
            c.seal_c2s(5, 42, b"opus", short, &mut pkt);
            assert_eq!(VoiceCipher::peek_user(&pkt), Some(5));
            for i in 0..pkt.len() {
                let mut bad = pkt.clone();
                bad[i] ^= 1;
                // Whose it is, is looked up before.
                assert!(c.open_c2s(&mut bad, 41).is_none(), "{short} {i}");
                assert!(c.open_c2s(&mut pkt.clone()[..i], 41).is_none());
            }
            assert_eq!(c.open_c2s(&mut pkt, 41).unwrap(), (42, short, &b"opus"[..]));

            for sender in [0, 5, 127, 128, 70_000, SHORT - 1] {
                let mut ears = Ears::default();
                let now = Instant::now();
                c.seal_s2c(9, sender, 42, b"hello", short, &mut pkt);
                for i in 0..pkt.len() {
                    let mut bad = pkt.clone();
                    bad[i] ^= 1;
                    assert!(ears.open(&c, &mut bad, now).is_none(), "{short} {i}");
                    assert!(ears.open(&c, &mut pkt.clone()[..i], now).is_none());
                }
                let (from, frame, opus) = ears.open(&c, &mut pkt, now).unwrap();
                assert_eq!((from, frame % (1 << 16), opus), (sender, 42, &b"hello"[..]));
            }
        }
    }

    #[test]
    fn short_ones_are_short() {
        let c = VoiceCipher::new(&[7; 32]);
        let mut pkt = Vec::new();
        c.seal_s2c(1 << 40, 100, 1 << 40, &[0; 80], true, &mut pkt);
        assert_eq!(pkt.len(), 80 + 14);
        c.seal_c2s(100, 1 << 40, &[0; 80], true, &mut pkt);
        assert_eq!(pkt.len(), 80 + 15);
    }

    #[test]
    fn numbers_go_on_where_they_wrap() {
        let c = VoiceCipher::new(&[7; 32]);
        let (mut ears, mut pkt) = (Ears::default(), Vec::new());
        let start = Instant::now();
        let mut open = |seq: u64, frame: u64, at: u64| {
            c.seal_s2c(seq, 3, frame, b"x", true, &mut pkt);
            ears.open(&c, &mut pkt, start + Duration::from_secs(at)).unwrap().1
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
            assert_eq!(c.open_c2s(&mut pkt, (1 << 24) - 2).unwrap().0, seq);
        }
    }
}
