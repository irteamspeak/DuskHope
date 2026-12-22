//! Encrypted UDP voice packets.
//!
//! Client → server: `[user u32 le][seq u64 le][AEAD(opus)]`
//! Server → client: `[seq u64 le][AEAD(sender u32 le | frame_seq u64 le | opus)]`
//!
//! `seq` doubles as the AEAD nonce counter, so it must never repeat per key and direction.
//! Client sequence numbers advance once per 20 ms tick (also for silent ticks that are not
//! sent), which lets the receiver tell packet loss from silence.
//! An empty Opus payload is a keep-alive that registers the client's UDP address.

use chacha20poly1305::{aead::AeadInOut, ChaCha20Poly1305, Key, KeyInit, Nonce, Tag};

use crate::UserId;

pub const TAG_LEN: usize = 16;
pub const C2S_HEADER: usize = 4 + 8;
pub const S2C_HEADER: usize = 8;
pub const MAX_PACKET: usize = 1500;

const DIR_C2S: u8 = 0;
const DIR_S2C: u8 = 1;

#[derive(Clone)]
pub struct VoiceCipher(ChaCha20Poly1305);

fn nonce(dir: u8, seq: u64) -> Nonce {
    let mut n = [0u8; 12];
    n[0] = dir;
    n[4..].copy_from_slice(&seq.to_le_bytes());
    n.into()
}

impl VoiceCipher {
    pub fn new(key: &[u8; 32]) -> Self {
        Self(ChaCha20Poly1305::new(&Key::from(*key)))
    }

    /// Reads the (unauthenticated) user id used to look up the key.
    pub fn peek_user(pkt: &[u8]) -> Option<UserId> {
        Some(u32::from_le_bytes(pkt.get(..4)?.try_into().ok()?))
    }

    pub fn seal_c2s(&self, user: UserId, seq: u64, opus: &[u8], out: &mut Vec<u8>) {
        out.clear();
        out.extend_from_slice(&user.to_le_bytes());
        out.extend_from_slice(&seq.to_le_bytes());
        out.extend_from_slice(opus);
        let (aad, body) = out.split_at_mut(C2S_HEADER);
        let tag = self.0.encrypt_inout_detached(&nonce(DIR_C2S, seq), aad, body.into()).expect("encrypt");
        out.extend_from_slice(&tag);
    }

    /// Returns `(seq, opus)`; `pkt` is decrypted in place.
    pub fn open_c2s<'a>(&self, pkt: &'a mut [u8]) -> Option<(u64, &'a [u8])> {
        if pkt.len() < C2S_HEADER + TAG_LEN {
            return None;
        }
        let seq = u64::from_le_bytes(pkt[4..12].try_into().ok()?);
        let (head, rest) = pkt.split_at_mut(C2S_HEADER);
        let (body, tag) = rest.split_at_mut(rest.len() - TAG_LEN);
        self.0.decrypt_inout_detached(&nonce(DIR_C2S, seq), head, (&mut *body).into(), &Tag::try_from(&*tag).ok()?).ok()?;
        Some((seq, body))
    }

    pub fn seal_s2c(&self, seq: u64, sender: UserId, frame_seq: u64, opus: &[u8], out: &mut Vec<u8>) {
        out.clear();
        out.extend_from_slice(&seq.to_le_bytes());
        out.extend_from_slice(&sender.to_le_bytes());
        out.extend_from_slice(&frame_seq.to_le_bytes());
        out.extend_from_slice(opus);
        let (aad, body) = out.split_at_mut(S2C_HEADER);
        let tag = self.0.encrypt_inout_detached(&nonce(DIR_S2C, seq), aad, body.into()).expect("encrypt");
        out.extend_from_slice(&tag);
    }

    /// Returns `(sender, frame_seq, opus)`.
    pub fn open_s2c<'a>(&self, pkt: &'a mut [u8]) -> Option<(UserId, u64, &'a [u8])> {
        if pkt.len() < S2C_HEADER + 12 + TAG_LEN {
            return None;
        }
        let seq = u64::from_le_bytes(pkt[..8].try_into().ok()?);
        let (head, rest) = pkt.split_at_mut(S2C_HEADER);
        let (body, tag) = rest.split_at_mut(rest.len() - TAG_LEN);
        self.0.decrypt_inout_detached(&nonce(DIR_S2C, seq), head, (&mut *body).into(), &Tag::try_from(&*tag).ok()?).ok()?;
        let sender = u32::from_le_bytes(body[..4].try_into().ok()?);
        let frame_seq = u64::from_le_bytes(body[4..12].try_into().ok()?);
        Some((sender, frame_seq, &body[12..]))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_and_tamper() {
        let c = VoiceCipher::new(&[7; 32]);
        let mut pkt = Vec::new();
        c.seal_c2s(5, 42, b"opus", &mut pkt);
        assert_eq!(VoiceCipher::peek_user(&pkt), Some(5));
        let mut bad = pkt.clone();
        bad[13] ^= 1;
        assert!(c.open_c2s(&mut bad).is_none());
        let (seq, data) = c.open_c2s(&mut pkt).unwrap();
        assert_eq!((seq, data), (42, &b"opus"[..]));

        let mut out = Vec::new();
        c.seal_s2c(9, 5, 42, b"hello", &mut out);
        assert_eq!(c.open_s2c(&mut out).unwrap(), (5, 42, &b"hello"[..]));
    }
}
