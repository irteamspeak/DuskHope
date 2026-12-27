//! Watches the connection to a DuskHope server, and fits voice to it: every frame twice where packets get lost, a
//! light version where only little gets through.

use std::{
    collections::{HashMap, VecDeque},
    time::{Duration, Instant},
};

use duskhope_protocol::{
    voice::{Answer, Frames, Probe, Tally, VoiceCipher, Wish},
    UserId,
};

use crate::VoiceWanted;

/// While nobody speaks this is all that keeps the way open. Routers forget it after half a minute or more.
const REST: Duration = Duration::from_secs(5);
/// While somebody does.
const PACE: Duration = Duration::from_secs(1);
/// When somebody has just begun to, or something seems to be wrong.
const HURRY: Duration = Duration::from_millis(300);
/// Nothing was said for this long: nobody speaks.
const QUIET: Duration = Duration::from_secs(2);
/// An answer that takes this much longer than the fastest is not coming.
const OVERDUE: Duration = Duration::from_millis(800);

/// Packets that wait this many ms longer than the fastest wait in a line, which gets longer and longer.
const LATE: i32 = 200;
/// With the light version, that many ms are not waited for. The line is given time to get empty.
const TOO_LATE: i32 = 300;
/// But never longer than this.
const LONGEST: Duration = Duration::from_secs(4);
/// This many ms more for [`BALLAST`] is a connection of 64 kbit/s: enough for one person's normal voice.
const SLOW: i32 = 20;
const BALLAST: usize = 160;
/// How often it is sent before more is tried.
const TRIES: u32 = 4;

/// How long it has to go well before more is tried. Twice as long after each time that failed, up to the second.
const HOLD: (Duration, Duration) = (Duration::from_secs(10), Duration::from_secs(160));
/// It has failed if it goes wrong again before so many answers.
const PROOF: u32 = 10;

/// The fastest of the last while.
struct Least {
    now: i32,
    before: i32,
    since: Instant,
}

impl Least {
    const LONG: Duration = Duration::from_secs(30);

    fn take(&mut self, value: i32, now: Instant) -> i32 {
        if now - self.since >= Self::LONG {
            (self.before, self.now, self.since) = (self.now, i32::MAX, now);
        }
        self.now = self.now.min(value);
        self.now.min(self.before)
    }
}

/// One direction.
struct Way {
    mode: Wish,
    /// Of the clocks at both ends. Only how it changes means something.
    first: Option<u16>,
    least: Least,
    /// So many answers in a row came late.
    late: u32,
    /// Of the packets with voice in the last few seconds.
    lost: f32,
    sent: f32,
    /// The part of them that got lost before we sent all twice.
    lost_before: f32,
    /// Since when it goes well.
    calm: Instant,
    hold: Duration,
    /// Answers since the mode changed, while somebody spoke.
    proof: u32,
    /// More was tried since the light version.
    climbed: bool,
    /// The light version got lost just as much, so it does not help.
    lossy: bool,
    /// Nothing is said until then, as too much is on its way.
    pause: Option<Instant>,
    /// How often ballast came through, and how much later it did at best.
    tried: (u32, i32),
}

impl Way {
    fn new(light: bool, now: Instant) -> Self {
        Self {
            mode: if light { Wish::Light } else { Wish::Normal },
            first: None,
            least: Least { now: i32::MAX, before: i32::MAX, since: now },
            late: 0,
            lost: 0.0,
            sent: 0.0,
            lost_before: 0.0,
            calm: now,
            hold: HOLD.0,
            proof: 0,
            climbed: false,
            lossy: false,
            pause: None,
            tried: (0, i32::MAX),
        }
    }

    fn change(&mut self, mode: Wish, now: Instant) {
        if mode == Wish::Light {
            let failed = self.climbed && self.proof < PROOF;
            self.hold = if failed { (self.hold * 2).min(HOLD.1) } else { HOLD.0 };
        }
        self.climbed = self.mode == Wish::Light;
        tracing::info!("voice: {:?} -> {mode:?}, {:.0} % lost", self.mode, self.loss() * 100.0);
        self.lost_before = self.loss();
        self.mode = mode;
        (self.lost, self.sent, self.late, self.proof, self.calm, self.tried) = (0.0, 0.0, 0, 0, now, (0, i32::MAX));
    }

    fn loss(&self) -> f32 {
        if self.sent < 1.0 { 0.0 } else { self.lost / self.sent }
    }

    fn pauses(&self, now: Instant) -> bool {
        self.pause.is_some_and(|until| now < until)
    }

    /// A probe or its answer took `delay` ms, by two clocks. Since the last one so many packets with voice were
    /// sent, and so many of them got lost.
    fn arrived(&mut self, delay: u16, asked: &Asked, (sent, lost): (u32, u32), now: Instant) {
        let ballast = asked.ballast;
        let first = *self.first.get_or_insert(delay);
        let delay = i32::from(delay.wrapping_sub(first) as i16);
        let least = if ballast { self.least.now.min(self.least.before) } else { self.least.take(delay, now) };
        let waited = delay.saturating_sub(least);
        if ballast {
            self.tried = (self.tried.0 + 1, self.tried.1.min(waited));
        }
        self.late = if waited > LATE { self.late + 1 } else { 0 };
        (self.lost, self.sent) = (self.lost * 0.8 + lost as f32, self.sent * 0.8 + sent as f32);
        if self.mode == Wish::Light && now - self.calm < QUIET {
            // These are from before.
            (self.lost, self.sent) = (0.0, 0.0);
        }
        self.proof += u32::from(sent > 0);
        tracing::debug!("voice: {:?} waited {waited} ms, {lost} of {sent} lost{}", self.mode, if ballast { ", ballast" } else { "" });
        self.judge(now);
        // Those from before the last pause tell nothing about how it is after it.
        if self.mode == Wish::Light && waited > TOO_LATE && self.pause.is_none_or(|p| asked.at >= p) {
            self.pause = Some(now + Duration::from_millis(waited as u64).min(LONGEST));
            tracing::info!("voice: a pause, as {waited} ms are on the way");
        }
    }

    fn judge(&mut self, now: Instant) {
        let (loss, sure) = (self.loss(), self.sent >= 20.0);
        match self.mode {
            Wish::Light => {
                if self.late > 0 {
                    (self.calm, self.tried) = (now, (0, i32::MAX));
                } else if sure && loss > 0.1 && !self.lossy {
                    // So little and nothing waits: it is not because of too much.
                    self.lossy = true;
                    self.change(Wish::Twice, now);
                } else if self.tried.0 >= TRIES {
                    if self.tried.1 <= SLOW {
                        self.change(if loss > 0.03 { Wish::Twice } else { Wish::Normal }, now);
                    } else {
                        (self.calm, self.tried) = (now, (0, i32::MAX));
                    }
                }
            }
            _ if self.late >= 2 => self.change(Wish::Light, now),
            // Our packets were in each other's way, and now even more.
            Wish::Twice if self.sent >= 50.0 && (loss > self.lost_before + if self.lossy { 0.25 } else { 0.15 } || !self.lossy && loss > 0.5) => self.change(Wish::Light, now),
            Wish::Twice => {
                if loss > 0.01 {
                    self.calm = now;
                } else if now - self.calm >= HOLD.0 && self.proof >= PROOF {
                    self.lossy = false;
                    self.change(Wish::Normal, now);
                }
            }
            Wish::Normal if sure && loss > 0.03 => self.change(Wish::Twice, now),
            Wish::Normal | Wish::Nothing => {}
        }
    }

    /// It went well for long enough to find out whether there is room for more.
    fn wants_more(&self, now: Instant) -> bool {
        self.mode == Wish::Light && now - self.calm >= self.hold
    }
}

struct Asked {
    at: Instant,
    stamp: u16,
    /// Packets with voice until then.
    sent: u16,
    ballast: bool,
}

pub struct Link {
    started: Instant,
    up: Way,
    down: Way,
    /// Somebody else in the channel hears the light version.
    others: bool,
    /// Packets with voice.
    sent: u16,
    /// Those that were not answered yet.
    asked: VecDeque<Asked>,
    count: u64,
    last: Option<Instant>,
    /// What the server knows of our wish.
    told: Option<Wish>,
    /// The last answer: how many packets we had sent, how many had come, and what had come to us.
    before: Option<(u16, u16, Tally)>,
    /// When voice went out, and when some came.
    spoke: Option<Instant>,
    heard: Option<Instant>,
    /// How much later than their numbers tell the frames of others came at best, and the last one, in ms.
    others_late: HashMap<UserId, (i64, i64, Instant)>,
    /// Since when somebody speaks.
    busy: Option<Instant>,
    /// The fastest answer.
    quickest: Duration,
    /// Until then it is known what became of the probes without an answer.
    blamed: Instant,
}

impl Link {
    /// `slow`: so far little got through.
    pub fn new(slow: bool, now: Instant) -> Self {
        Self {
            started: now,
            up: Way::new(slow, now),
            down: Way::new(slow, now),
            others: false,
            sent: 0,
            asked: VecDeque::new(),
            count: 0,
            last: None,
            told: None,
            before: None,
            spoke: None,
            heard: None,
            others_late: HashMap::new(),
            busy: None,
            quickest: Duration::from_secs(1),
            blamed: now,
        }
    }

    pub fn slow(&self) -> bool {
        self.up.mode == Wish::Light || self.down.mode == Wish::Light
    }

    pub fn wanted(&self, now: Instant) -> VoiceWanted {
        if self.up.pauses(now) {
            return VoiceWanted { normal: false, twice: false, light: false };
        }
        VoiceWanted { normal: self.up.mode != Wish::Light, twice: self.up.mode == Wish::Twice, light: self.others || self.up.mode == Wish::Light }
    }

    /// A packet with voice went out.
    pub fn spoke(&mut self, now: Instant) {
        self.sent = self.sent.wrapping_add(1);
        self.spoke = Some(now);
        self.busy.get_or_insert(now);
    }

    /// One came, whose last frame has this number.
    pub fn heard(&mut self, from: UserId, seq: u64, now: Instant) {
        self.heard = Some(now);
        let late = (now - self.started).as_millis() as i64 - seq as i64 * 20;
        let (least, last, at) = self.others_late.entry(from).or_insert((late, late, now));
        // It may not have counted while nobody spoke.
        *least = if now - *at > Duration::from_millis(500) { late } else { late.min(*least) };
        (*last, *at) = (late, now);
        self.busy.get_or_insert(now);
    }

    /// A probe, if it is time for one, and its number.
    pub fn due(&mut self, now: Instant) -> Option<(u64, Probe)> {
        let recent = |t: Option<Instant>| t.is_some_and(|t| now - t < QUIET);
        let (spoke, heard) = (recent(self.spoke), recent(self.heard));
        if !(spoke || heard) {
            self.busy = None;
            self.others_late.clear();
        }
        // Not even one came back of all these: they wait somewhere. Where many get lost it takes more to be sure.
        let patience = self.quickest + OVERDUE;
        let back = [&self.up, &self.down].iter().map(|w| 1.0 - w.loss().max(w.lost_before)).product::<f32>();
        let enough = (0.01f32.ln() / (1.0 - back).clamp(0.01, 0.6).ln()).max(3.0) as usize;
        if (spoke || heard) && self.asked.iter().filter(|a| a.at > self.blamed && now - a.at > patience).count() >= enough {
            // What the others say shows whether it is our way to them or theirs to us.
            let ours = self.spoke.is_some_and(|t| now - t < HOLD.0);
            let theirs = !ours || self.others_late.values().any(|(least, last, _)| last - least > LATE.into());
            let (likely, other) = if theirs { (&mut self.down, &mut self.up) } else { (&mut self.up, &mut self.down) };
            if likely.mode != Wish::Light {
                self.blamed = now;
                likely.change(Wish::Light, now);
            } else if other.mode == Wish::Light {
                // Not even the light version gets through, as too much is still on its way.
                self.blamed = now;
                for way in [likely, other] {
                    (way.calm, way.tried) = (now, (0, i32::MAX));
                    if way.pause.is_none_or(|p| now.saturating_duration_since(p) > HOLD.0) {
                        way.pause = Some(now + QUIET);
                    }
                }
            } else if now - self.blamed > LONGEST + QUIET {
                // What was on its way when the first one changed has arrived by now.
                self.blamed = now;
                other.change(Wish::Light, now);
            }
        }
        let wish = if self.down.pauses(now) { Wish::Nothing } else { self.down.mode };
        let ballast = self.up.wants_more(now) || self.down.wants_more(now);
        // Where little gets through, these must not take much of it.
        let narrow = self.up.mode == Wish::Light && self.down.mode == Wish::Light;
        let wonder = self.busy.is_some_and(|b| now - b < QUIET) || self.up.late + self.down.late > 0;
        let pace = if self.busy.is_some() && wonder && !narrow {
            HURRY
        } else if self.busy.is_some() || ballast || (self.before.is_none() && self.count < 10) {
            PACE
        } else {
            REST
        };
        if self.told == Some(wish) && self.last.is_some_and(|l| now - l < pace) {
            return None;
        }
        self.count += 1;
        (self.last, self.told) = (Some(now), Some(wish));
        let stamp = self.clock(now);
        self.asked.push_back(Asked { at: now, stamp, sent: self.sent, ballast });
        if self.asked.len() > 32 {
            self.asked.pop_front();
        }
        Some((self.count, Probe { stamp, wish, ballast: if ballast { BALLAST } else { 0 } }))
    }

    fn clock(&self, now: Instant) -> u16 {
        (now - self.started).as_millis() as u16
    }

    /// The answer to a probe came, and `tally` until then.
    pub fn answered(&mut self, a: Answer, tally: Tally, now: Instant) {
        self.others = a.light;
        let Some(i) = self.asked.iter().position(|p| p.stamp == a.stamp) else { return };
        // What was asked before will not be answered any more, or too late to be of use.
        let Some(asked) = self.asked.drain(..=i).next_back() else { return };
        self.quickest = self.quickest.min(now - asked.at);
        let [mut up, mut down] = [(0, 0); 2];
        if let Some((sent, received, t)) = self.before.replace((asked.sent, a.received, tally)) {
            let losses = |sent: u64, came: u64| (sent as u32, sent.saturating_sub(came) as u32);
            up = losses(asked.sent.wrapping_sub(sent).into(), a.received.wrapping_sub(received).into());
            down = losses(tally.last.saturating_sub(t.last), tally.received.saturating_sub(t.received));
        }
        self.up.arrived(a.at.wrapping_sub(a.stamp), &asked, up, now);
        self.down.arrived(self.clock(now).wrapping_sub(a.at), &asked, down, now);
    }
}

/// Puts what is said into packets.
#[derive(Default)]
pub struct Packer {
    before: (u64, Vec<u8>),
    /// Light frames that wait for more, up to that number.
    light: Vec<Vec<u8>>,
    last: u64,
}

impl Packer {
    /// So many of them go together. The headers of a packet are longer than any of them.
    pub const TOGETHER: usize = 6;

    /// What to send at tick `seq`, if anything, goes to `out`. Without any light frame, what waits for more goes too.
    pub fn pack(&mut self, to: (&VoiceCipher, u32), seq: u64, normal: Option<&[u8]>, light: Option<&[u8]>, twice: bool, out: &mut Vec<u8>) -> bool {
        // They have to follow each other.
        let ends = !self.light.is_empty() && (light.is_none() || self.last + 1 != seq);
        let mut ready = if ends { std::mem::take(&mut self.light) } else { Vec::new() };
        let mut last = self.last;
        if let Some(light) = light {
            self.light.push(light.to_vec());
            self.last = seq;
            if self.light.len() == Self::TOGETHER {
                (ready, last) = (std::mem::take(&mut self.light), seq);
            }
        }
        let ready: Vec<&[u8]> = ready.iter().map(Vec::as_slice).collect();
        // Too old to be of use to anybody.
        let ready = (!ready.is_empty() && seq - last <= Frames::MAX_BACK).then(|| Frames::new(true, last, &ready));
        let (cipher, user) = to;
        let said = normal;
        let normal = normal.map(|now| {
            let both = [&self.before.1[..], now];
            Frames::new(false, seq, if twice && self.before.0 + 1 == seq { &both } else { &both[1..] })
        });
        let any = match (normal, ready) {
            (Some(n), None) if n.iter().count() == 1 => {
                cipher.seal_c2s(user, seq, n.iter().next().map_or(&[], |f| f.1), true, out);
                true
            }
            (Some(first), more) => {
                cipher.seal_bundles(user, seq, &first, more.as_ref(), out);
                true
            }
            (None, Some(light)) => {
                cipher.seal_bundles(user, seq, &light, None, out);
                true
            }
            (None, None) => false,
        };
        if let Some(opus) = said {
            self.before.0 = seq;
            self.before.1.clear();
            self.before.1.extend_from_slice(opus);
        }
        any
    }
}

#[cfg(test)]
mod tests {
    use duskhope_protocol::voice::FromClient;

    use super::*;

    /// One direction of a connection that is not real: so many bytes a second, and part of the packets gets lost.
    struct Pipe {
        rate: f64,
        lose: f64,
        /// When all that is on the way will have come, in ms.
        busy: f64,
        /// It holds packets for so many ms, and drops what comes then.
        room: f64,
        dice: u32,
    }

    impl Pipe {
        fn new(kbit: f64, lose: f64) -> Self {
            Self { rate: kbit / 8.0, lose, busy: 0.0, room: 3000.0, dice: 1 }
        }

        /// When it comes.
        fn send(&mut self, now: f64, bytes: usize) -> Option<f64> {
            self.dice = self.dice.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            if self.busy - now > self.room {
                return None;
            }
            self.busy = self.busy.max(now) + bytes as f64 / self.rate;
            (f64::from(self.dice >> 8) / f64::from(1 << 24) >= self.lose).then_some(self.busy + 30.0)
        }
    }

    /// Two people talk, and each second gives how both directions are used and the longest that a packet took.
    fn talk(link: &mut Link, start: Instant, secs: std::ops::Range<u64>, up: &mut Pipe, down: &mut Pipe) -> Vec<(Wish, Wish, f64)> {
        let at = |ms: f64| start + Duration::from_micros((ms * 1000.0) as u64);
        let size = |mode: Wish, tick: u64| match mode {
            Wish::Normal => Some(122),
            Wish::Twice => Some(164),
            Wish::Light => (tick % 6 == 5).then_some(145),
            Wish::Nothing => None,
        };
        let (mut to_us, mut received, mut tally) = (Vec::<(f64, Option<Answer>, u64, u64)>::new(), 0u16, Tally::default());
        let (mut to_server, mut out_seq) = (Vec::<(f64, Option<Probe>)>::new(), 0);
        let (mut wish, mut seconds, mut worst) = (link.down.mode, Vec::new(), 0f64);
        // What it counted in an earlier call is not known here.
        link.before = None;
        for tick in secs.start * 50..secs.end * 50 {
            let ms = tick as f64 * 20.0;
            let mode = if link.up.pauses(at(ms)) { Wish::Nothing } else { link.up.mode };
            if let Some(size) = size(mode, tick) {
                link.spoke(at(ms));
                let came = up.send(ms, size);
                worst = worst.max(came.map_or(0.0, |c| c - ms));
                to_server.extend(came.map(|c| (c, None)));
            }
            if let Some((_, p)) = link.due(at(ms)) {
                to_server.extend(up.send(ms, 46 + p.ballast).map(|c| (c, Some(p))));
            }
            let mut answers = Vec::new();
            to_server.retain(|(came, probe)| {
                if *came <= ms {
                    match probe {
                        Some(p) => answers.push((*came, *p)),
                        None => received = received.wrapping_add(1),
                    }
                }
                *came > ms
            });
            for (came, p) in answers {
                wish = p.wish;
                out_seq += 1;
                // Its clock is another.
                let answer = Answer { stamp: p.stamp, at: (came as u64 + 40_000) as u16, received, light: false };
                to_us.extend(down.send(ms, 47 + p.ballast).map(|c| (c, Some(answer), out_seq, tick)));
            }
            if let Some(size) = size(wish, tick) {
                out_seq += 1;
                let came = down.send(ms, size);
                worst = worst.max(came.map_or(0.0, |c| c - ms));
                to_us.extend(came.map(|c| (c, None, out_seq, tick)));
            }
            to_us.retain(|(came, answer, seq, tick)| {
                if *came <= ms {
                    tally = Tally { received: tally.received + 1, last: tally.last.max(*seq) };
                    match answer {
                        Some(a) => link.answered(*a, tally, at(*came)),
                        None => link.heard(2, *tick, at(*came)),
                    }
                }
                *came > ms
            });
            if tick % 50 == 49 {
                seconds.push((link.up.mode, link.down.mode, std::mem::take(&mut worst)));
            }
        }
        seconds
    }

    const FAST: f64 = 10_000.0;

    #[test]
    fn a_good_connection_is_left_alone() {
        let start = Instant::now();
        let all = talk(&mut Link::new(false, start), start, 0..300, &mut Pipe::new(FAST, 0.005), &mut Pipe::new(FAST, 0.005));
        assert!(all.iter().all(|s| (s.0, s.1) == (Wish::Normal, Wish::Normal)), "{all:?}");
    }

    #[test]
    fn a_slow_direction_gets_the_light_version_and_only_that() {
        let start = Instant::now();
        let all = talk(&mut Link::new(false, start), start, 0..300, &mut Pipe::new(16.0, 0.0), &mut Pipe::new(FAST, 0.0));
        assert!(all[4..].iter().all(|s| s.0 == Wish::Light), "never more than fits: {all:?}");
        assert!(all.iter().all(|s| s.1 == Wish::Normal), "{all:?}");
        assert!(all[8..].iter().all(|s| s.2 < 400.0), "nothing waits for long: {all:?}");
        let all = talk(&mut Link::new(false, start), start, 0..300, &mut Pipe::new(FAST, 0.0), &mut Pipe::new(16.0, 0.0));
        assert!(all[4..].iter().all(|s| (s.0, s.1) == (Wish::Normal, Wish::Light)), "{all:?}");
    }

    #[test]
    fn one_known_to_be_slow_starts_with_the_light_version_and_a_fast_one_leaves_it() {
        let start = Instant::now();
        let all = talk(&mut Link::new(true, start), start, 0..60, &mut Pipe::new(14.0, 0.0), &mut Pipe::new(14.0, 0.0));
        assert!(all.iter().all(|s| (s.0, s.1) == (Wish::Light, Wish::Light) && s.2 < 400.0), "{all:?}");
        let all = talk(&mut Link::new(true, start), start, 0..60, &mut Pipe::new(FAST, 0.0), &mut Pipe::new(FAST, 0.0));
        assert!(all[17..].iter().all(|s| (s.0, s.1) == (Wish::Normal, Wish::Normal)), "{all:?}");
    }

    #[test]
    fn lost_packets_are_sent_twice_until_none_get_lost() {
        let (start, mut link) = (Instant::now(), Link::new(false, Instant::now()));
        let all = talk(&mut link, start, 0..60, &mut Pipe::new(FAST, 0.12), &mut Pipe::new(FAST, 0.12));
        assert!(all[8..].iter().all(|s| (s.0, s.1) == (Wish::Twice, Wish::Twice)), "{all:?}");
        let all = talk(&mut link, start, 60..100, &mut Pipe::new(FAST, 0.0), &mut Pipe::new(FAST, 0.0));
        assert!(all[25..].iter().all(|s| (s.0, s.1) == (Wish::Normal, Wish::Normal)), "{all:?}");
    }

    /// It is not because of how much we send, so less of it would not help.
    #[test]
    fn a_connection_that_loses_very_many_gets_all_twice() {
        for dice in 1..40 {
            let (start, bad) = (Instant::now(), |dice| Pipe { dice, ..Pipe::new(FAST, 0.25) });
            let all = talk(&mut Link::new(false, start), start, 0..60, &mut bad(dice), &mut bad(dice * 77));
            let twice = |s: &(Wish, Wish, f64)| usize::from(s.0 == Wish::Twice) + usize::from(s.1 == Wish::Twice);
            let twice: usize = all.iter().map(twice).sum();
            assert!(twice > 80, "{dice}: {twice} {all:?}");
        }
    }

    /// Some connections don't let packets wait but drop them.
    #[test]
    fn a_connection_that_drops_what_is_too_much_gets_the_light_version() {
        let (start, slow) = (Instant::now(), || Pipe { room: 60.0, ..Pipe::new(24.0, 0.0) });
        let all = talk(&mut Link::new(false, start), start, 0..120, &mut slow(), &mut slow());
        let light = all.iter().filter(|s| (s.0, s.1) == (Wish::Light, Wish::Light)).count();
        assert!(light > 100, "{light}: {all:?}");
    }

    /// All that was lost before the light version still waits on both ways.
    #[test]
    fn a_long_line_at_both_ends_gets_empty() {
        let (start, full) = (Instant::now(), || Pipe { room: 2000.0, ..Pipe::new(14.0, 0.0) });
        let all = talk(&mut Link::new(false, start), start, 0..60, &mut full(), &mut full());
        assert!(all[16..].iter().all(|s| (s.0, s.1) == (Wish::Light, Wish::Light) && s.2 < 500.0), "{all:?}");
    }

    #[test]
    fn it_gets_slow_and_fast_again_in_the_middle_of_a_talk() {
        let (start, mut link) = (Instant::now(), Link::new(false, Instant::now()));
        talk(&mut link, start, 0..20, &mut Pipe::new(FAST, 0.0), &mut Pipe::new(FAST, 0.0));
        let all = talk(&mut link, start, 20..50, &mut Pipe { busy: 20_000.0, ..Pipe::new(16.0, 0.0) }, &mut Pipe::new(FAST, 0.0));
        assert!(all[6..].iter().all(|s| s.0 == Wish::Light), "{all:?}");
        let all = talk(&mut link, start, 50..90, &mut Pipe::new(FAST, 0.0), &mut Pipe::new(FAST, 0.0));
        assert!(all[20..].iter().all(|s| (s.0, s.1) == (Wish::Normal, Wish::Normal)), "{all:?}");
    }

    #[test]
    fn a_connection_that_rests_costs_nearly_nothing() {
        let (start, mut link) = (Instant::now(), Link::new(false, Instant::now()));
        let mut probes = 0;
        for ms in (0..60_000).step_by(20) {
            let now = start + Duration::from_millis(ms);
            if let Some((_, p)) = link.due(now) {
                probes += 1;
                link.answered(Answer { stamp: p.stamp, at: p.stamp, received: 0, light: false }, Tally::default(), now);
            }
        }
        assert!((12..=13).contains(&probes), "{probes}");
    }

    /// What a server makes of the packets.
    fn unpack(cipher: &VoiceCipher, pkt: &mut [u8]) -> Vec<(bool, Vec<u64>)> {
        let numbers = |f: &Frames| (f.light, f.iter().map(|(n, opus)| { assert_eq!(opus[0] as u64, n); n }).collect());
        match cipher.open_c2s(pkt, 0, 0).unwrap() {
            FromClient::Frame { seq, opus, .. } => vec![numbers(&Frames::new(false, seq, &[opus]))],
            FromClient::Bundles { seq, body } => {
                let (first, rest) = Frames::read(seq, body).unwrap();
                let mut all = vec![numbers(&first)];
                if !rest.is_empty() {
                    all.push(numbers(&Frames::read(seq, rest).unwrap().0));
                }
                all
            }
            FromClient::Probe { .. } => panic!(),
        }
    }

    #[test]
    fn frames_are_packed_as_they_are_wanted() {
        let cipher = VoiceCipher::new(&[1; 32]);
        let mut p = Packer::default();
        let mut out = Vec::new();
        let mut tick = |seq: u64, normal: bool, light: bool, twice: bool| {
            let frame = [seq as u8; 20];
            let (normal, light) = (normal.then_some(&frame[..]), light.then_some(&frame[..]));
            p.pack((&cipher, 3), seq, normal, light, twice, &mut out).then(|| unpack(&cipher, &mut out))
        };
        assert_eq!(tick(1, true, false, false), Some(vec![(false, vec![1])]));
        assert_eq!(tick(2, true, false, true), Some(vec![(false, vec![1, 2])]));
        // There was a pause before it.
        assert_eq!(tick(4, true, false, true), Some(vec![(false, vec![4])]));
        for seq in 5..10 {
            assert_eq!(tick(seq, true, true, false), Some(vec![(false, vec![seq])]));
        }
        assert_eq!(tick(10, true, true, true), Some(vec![(false, vec![9, 10]), (true, vec![5, 6, 7, 8, 9, 10])]));
        for seq in 11..14 {
            assert_eq!(tick(seq, false, true, false), None);
        }
        // The end of what is said does not wait.
        assert_eq!(tick(14, false, false, false), Some(vec![(true, vec![11, 12, 13])]));
        assert_eq!(tick(15, false, false, false), None);
        // A frame is missing.
        assert_eq!(tick(16, false, true, false), None);
        assert_eq!(tick(18, false, true, false), Some(vec![(true, vec![16])]));
    }
}
