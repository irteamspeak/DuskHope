//! What keeps strangers from filling the disk or guessing the password.

use std::{
    collections::HashMap,
    net::{IpAddr, Ipv6Addr},
    path::Path,
    sync::Arc,
    time::{Duration, Instant},
};

use parking_lot::Mutex;

/// Disk space taken by shared files, including uploads still in progress.
pub struct Storage {
    used: Mutex<u64>,
    max: u64,
}

impl Storage {
    pub fn new(used: u64, max: u64) -> Self {
        Self { used: Mutex::new(used), max }
    }

    /// Claim room for a file before accepting it; released on drop unless [`Reservation::keep`].
    pub fn reserve(&self, size: u64) -> Option<Reservation<'_>> {
        let mut used = self.used.lock();
        let next = used.checked_add(size).filter(|n| *n <= self.max)?;
        *used = next;
        Some(Reservation { storage: self, size })
    }

    /// A file is gone.
    pub fn free(&self, size: u64) {
        let mut used = self.used.lock();
        *used = used.saturating_sub(size);
    }
}

pub struct Reservation<'a> {
    storage: &'a Storage,
    size: u64,
}

impl Reservation<'_> {
    pub fn keep(mut self) {
        self.size = 0;
    }
}

impl Drop for Reservation<'_> {
    fn drop(&mut self) {
        *self.storage.used.lock() -= self.size;
    }
}

/// Bytes used by, and highest id among, the files left by earlier runs.
pub fn scan_files(dir: &Path) -> std::io::Result<(u64, u64)> {
    let (mut used, mut last_id) = (0, 0);
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name();
        let Some(id) = name.to_str().and_then(|n| n.strip_suffix(".bin")).and_then(|n| n.parse::<u64>().ok()) else {
            continue;
        };
        used += entry.metadata()?.len();
        last_id = last_id.max(id);
    }
    Ok((used, last_id))
}

const WINDOW: Duration = Duration::from_secs(60);
const MAX_FAILS: u32 = 10;

#[derive(PartialEq, Debug)]
pub enum Login {
    Ok,
    Wrong,
    Blocked,
}

/// Wrong passwords per address. After [`MAX_FAILS`] in a window, even the right one is refused.
#[derive(Default)]
pub struct LoginGuard {
    fails: Mutex<HashMap<IpAddr, (u32, Instant)>>,
}

impl LoginGuard {
    /// Checks and records under one lock, so parallel connections can't get extra guesses.
    pub fn attempt(&self, ip: IpAddr, correct: bool, now: Instant) -> Login {
        let ip = network(ip);
        let mut fails = self.fails.lock();
        fails.retain(|_, (_, since)| now.duration_since(*since) < WINDOW);
        if fails.get(&ip).is_some_and(|(n, _)| *n >= MAX_FAILS) {
            return Login::Blocked;
        }
        if correct {
            return Login::Ok;
        }
        fails.entry(ip).or_insert((0, now)).0 += 1;
        Login::Wrong
    }

    /// Take back one wrong attempt. For checks that take long: count them as wrong first, so that
    /// many at once are no way around the limit.
    pub fn forgive(&self, ip: IpAddr) {
        if let Some((n, _)) = self.fails.lock().get_mut(&network(ip)) {
            *n = n.saturating_sub(1);
        }
    }
}

/// One IPv6 subscriber holds a whole /64, so it counts as one address.
pub fn network(ip: IpAddr) -> IpAddr {
    match ip.to_canonical() {
        IpAddr::V6(v6) => IpAddr::V6(Ipv6Addr::from(u128::from(v6) & (!0u128 << 64))),
        v4 => v4,
    }
}

/// Connections that have not logged in yet, in total and from one address. They need no password,
/// so without a limit anyone could use up the server's file descriptors.
const MAX_WAITING: u32 = 256;
const MAX_WAITING_PER_IP: u32 = 32;

#[derive(Default)]
pub struct Waiting {
    counts: Mutex<HashMap<IpAddr, u32>>,
}

/// A place among the waiting connections, given back on drop.
pub struct Admitted {
    waiting: Arc<Waiting>,
    ip: IpAddr,
}

impl Waiting {
    pub fn admit(self: &Arc<Self>, ip: IpAddr) -> Option<Admitted> {
        let ip = network(ip);
        let mut counts = self.counts.lock();
        if counts.values().sum::<u32>() >= MAX_WAITING || counts.get(&ip).is_some_and(|n| *n >= MAX_WAITING_PER_IP) {
            return None;
        }
        *counts.entry(ip).or_default() += 1;
        Some(Admitted { waiting: self.clone(), ip })
    }
}

impl Drop for Admitted {
    fn drop(&mut self) {
        let mut counts = self.waiting.counts.lock();
        if let Some(n) = counts.get_mut(&self.ip) {
            *n -= 1;
            if *n == 0 {
                counts.remove(&self.ip);
            }
        }
    }
}

/// Messages a client may send in a burst, and how fast the allowance comes back.
const BURST: f32 = 10.0;
const PER_SECOND: f32 = 2.0;

/// Token bucket for one session's chat and channel moves.
pub struct RateLimit {
    tokens: f32,
    last: Instant,
}

impl RateLimit {
    pub fn new(now: Instant) -> Self {
        Self { tokens: BURST, last: now }
    }

    pub fn allow(&mut self, now: Instant) -> bool {
        self.tokens = (self.tokens + now.duration_since(self.last).as_secs_f32() * PER_SECOND).min(BURST);
        self.last = now;
        let ok = self.tokens >= 1.0;
        if ok {
            self.tokens -= 1.0;
        }
        ok
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn storage_counts_uploads_in_progress_and_releases_failed_ones() {
        let storage = Storage::new(40, 100);
        let first = storage.reserve(50).unwrap();
        assert!(storage.reserve(11).is_none());
        drop(first);
        storage.reserve(60).unwrap().keep();
        assert!(storage.reserve(1).is_none());
        assert!(storage.reserve(u64::MAX).is_none());
    }

    #[test]
    fn a_burst_is_allowed_then_messages_are_refused_until_time_passes() {
        let now = Instant::now();
        let mut limit = RateLimit::new(now);
        assert!((0..10).all(|_| limit.allow(now)));
        assert!(!limit.allow(now));
        assert!(limit.allow(now + Duration::from_secs(1)));
    }

    #[test]
    fn connections_that_never_log_in_are_limited() {
        let waiting = Arc::new(Waiting::default());
        let ip = |n: u8| IpAddr::from([192, 0, 2, n]);
        let mut held: Vec<_> = (0..MAX_WAITING_PER_IP).map(|_| waiting.admit(ip(1)).unwrap()).collect();
        assert!(waiting.admit(ip(1)).is_none());
        held.pop();
        held.push(waiting.admit(ip(1)).expect("a place was given back"));
        for n in 2.. {
            let Some(a) = waiting.admit(ip(n)) else { panic!("one address must not lock out the others") };
            held.push(a);
            if held.len() == MAX_WAITING as usize {
                break;
            }
        }
        assert!(waiting.admit(ip(0)).is_none());
        held.clear();
        assert!(waiting.counts.lock().is_empty());
    }

    #[test]
    fn repeated_wrong_passwords_block_an_address_for_a_while() {
        let guard = LoginGuard::default();
        let (now, ip): (_, IpAddr) = (Instant::now(), "2001:db8::1".parse().unwrap());
        for _ in 0..MAX_FAILS {
            assert_eq!(guard.attempt(ip, false, now), Login::Wrong);
        }
        assert_eq!(guard.attempt("2001:db8::2".parse().unwrap(), true, now), Login::Blocked);
        assert_eq!(guard.attempt("192.0.2.1".parse().unwrap(), true, now), Login::Ok);
        guard.forgive(ip);
        assert_eq!(guard.attempt(ip, true, now), Login::Ok);
        assert_eq!(guard.attempt(ip, true, now + WINDOW), Login::Ok);
    }
}
