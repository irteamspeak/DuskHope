//! A connection straight from one to the other, with WebRTC: how TeamSpeak 6 shares screens and cameras.

use std::{
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    sync::Arc,
    time::{Duration, Instant},
};

use str0m::{
    bwe::{Bitrate, BweKind},
    change::{SdpAnswer, SdpOffer, SdpPendingOffer},
    format::{Codec, CodecExtra},
    media::{Direction, KeyframeRequestKind, MediaKind, MediaTime, Mid},
    net::{Protocol, Receive},
    Candidate, Event, IceConnectionState, Input, Output, Rtc, RtcConfig,
};
use tokio::{net::UdpSocket, sync::mpsc::UnboundedReceiver};

use crate::ts_streams::{Signal, KBPS};

/// They tell us how we look from outside, without which nobody behind a router could be reached. The first
/// answer counts. TeamSpeak's own did not answer when this was made.
const STUN: [&str; 2] = ["stun.cloudflare.com:3478", "stun.l.google.com:19302"];
const STUN_WAIT: Duration = Duration::from_millis(400);
/// How long to try to reach the other.
const CONNECT: Duration = Duration::from_secs(20);
/// Without anything from the other for this long, it is over.
const LOST: Duration = Duration::from_secs(8);
/// Between two requests for a whole picture.
const KEY_PAUSE: Duration = Duration::from_millis(500);
pub const UNREACHABLE: &str = "no direct connection to them is possible";

/// Where the other can reach us.
pub struct Lines {
    socks: Vec<(SocketAddr, UdpSocket)>,
    /// The address from outside, and which of ours it belongs to.
    outside: Vec<(SocketAddr, SocketAddr)>,
}

impl Lines {
    pub async fn open(server: Option<SocketAddr>) -> Self {
        let mut socks: Vec<(SocketAddr, UdpSocket)> = Vec::new();
        for ip in own_addresses(server) {
            match UdpSocket::bind((ip, 0)).await.and_then(|s| Ok((s.local_addr()?, s))) {
                Ok(s) => socks.push(s),
                Err(e) => tracing::debug!("no line at {ip}: {e}"),
            }
        }
        let mut outside = Vec::new();
        let found = STUN.map(|s| tokio::time::timeout(STUN_WAIT, tokio::net::lookup_host(s)));
        let servers: Vec<SocketAddr> = futures::future::join_all(found).await.into_iter().flatten().flatten().flatten().collect();
        if !servers.is_empty() {
            let all = socks.iter().map(|(own, sock)| tokio::time::timeout(STUN_WAIT, from_outside(*own, sock, &servers)));
            outside = futures::future::join_all(all).await.into_iter().flatten().flatten().collect();
        }
        Self { socks, outside }
    }

    fn tell(&self, rtc: &mut Rtc) {
        let own = self.socks.iter().map(|(a, _)| Candidate::host(*a, "udp"));
        for c in own.chain(self.outside.iter().map(|(seen, own)| Candidate::server_reflexive(*seen, *own, "udp"))) {
            match c {
                Ok(c) => drop(rtc.add_local_candidate(c)),
                Err(e) => tracing::debug!("an address of ours: {e}"),
            }
        }
    }
}

async fn from_outside(own: SocketAddr, sock: &UdpSocket, servers: &[SocketAddr]) -> Option<(SocketAddr, SocketAddr)> {
    // Which question it answers. Whoever could guess it would only make a connection fail.
    let mut id = [0; 12];
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    id.copy_from_slice(&now.to_le_bytes()[..12]);
    for server in servers.iter().filter(|s| s.is_ipv4() == own.is_ipv4()) {
        let _ = sock.send_to(&stun::ask(id), server).await;
    }
    let mut buf = [0; 512];
    loop {
        // The system may only tell that one of them can't be reached.
        let Ok((n, from)) = sock.recv_from(&mut buf).await else { continue };
        if let Some(seen) = stun::read(&buf[..n], id).filter(|_| servers.contains(&from)) {
            return (seen != own).then_some((seen, own));
        }
    }
}

/// Those from which others are reached. Nothing is sent to find that out.
fn own_addresses(server: Option<SocketAddr>) -> Vec<IpAddr> {
    let mut all = Vec::new();
    let any = |v4: bool| if v4 { IpAddr::V4(Ipv4Addr::UNSPECIFIED) } else { IpAddr::V6(Ipv6Addr::UNSPECIFIED) };
    // Somewhere far away, the usual home networks, and the server.
    let far = ["192.0.2.1:9", "192.168.0.1:9", "10.0.0.1:9", "[2001:db8::1]:9"].into_iter().filter_map(|a| a.parse().ok());
    for to in far.chain(server) {
        let found = std::net::UdpSocket::bind((any(to.is_ipv4()), 0)).and_then(|s| {
            s.connect(to)?;
            s.local_addr()
        });
        if let Ok(a) = found {
            if !a.ip().is_unspecified() && !a.ip().is_loopback() && !all.contains(&a.ip()) {
                all.push(a.ip());
            }
        }
    }
    all
}

mod stun {
    use super::*;

    const COOKIE: [u8; 4] = [0x21, 0x12, 0xa4, 0x42];

    pub fn ask(id: [u8; 12]) -> [u8; 20] {
        let mut out = [0; 20];
        out[1] = 1;
        out[4..8].copy_from_slice(&COOKIE);
        out[8..].copy_from_slice(&id);
        out
    }

    /// Our address, as the server sees it.
    pub fn read(answer: &[u8], id: [u8; 12]) -> Option<SocketAddr> {
        let (head, mut rest) = answer.split_at_checked(20)?;
        if head[..2] != [1, 1] || head[4..8] != COOKIE || head[8..] != id {
            return None;
        }
        while let Some((field, after)) = rest.split_at_checked(4) {
            let len = u16::from_be_bytes([field[2], field[3]]) as usize;
            let value = after.get(..len)?;
            if field[..2] == [0, 0x20] {
                let port = u16::from_be_bytes([*value.get(2)?, *value.get(3)?]) ^ 0x2112;
                let hidden = value.get(4..)?;
                let mask = head[4..].iter();
                let ip = match hidden.len() {
                    4 => IpAddr::from(<[u8; 4]>::try_from(plain(hidden, mask)).ok()?),
                    16 => IpAddr::from(<[u8; 16]>::try_from(plain(hidden, mask)).ok()?),
                    _ => return None,
                };
                return Some(SocketAddr::new(ip, port));
            }
            rest = after.get(len.next_multiple_of(4)..)?;
        }
        None
    }

    fn plain<'a>(hidden: &[u8], mask: impl Iterator<Item = &'a u8>) -> Vec<u8> {
        hidden.iter().zip(mask).map(|(a, b)| a ^ b).collect()
    }
}

/// What goes in.
pub enum In {
    Signal(Signal),
    Picture(Arc<[u8]>),
    Sound(Arc<[u8]>),
    /// We need a whole picture.
    Key,
}

/// What comes out.
pub enum Out {
    Signal(Signal),
    Connected,
    /// Whether it needs none before it.
    Picture(Arc<[u8]>, bool),
    /// Some before the next one are missing.
    Gap,
    Sound(Arc<[u8]>),
    /// The other needs a whole picture.
    Key,
    /// What gets through, in kbit/s.
    Through(u32),
}

/// How many of a hundred packets get lost, for tests.
#[cfg(test)]
pub static LOSS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

pub struct Peer {
    rtc: Rtc,
    lines: Lines,
    asked: Option<SdpPendingOffer>,
    video: Option<Mid>,
    audio: Option<Mid>,
    started: Instant,
}

fn config() -> RtcConfig {
    Rtc::builder().clear_codecs().enable_opus(true, false).set_reordering_size_video(200)
}

impl Peer {
    /// To show something, with what we offer for it.
    pub fn send(lines: Lines, sound: bool) -> Result<(Self, String), String> {
        let mut config = config().enable_bwe(Some(Bitrate::kbps(u64::from(KBPS))));
        // What all of our encoders make: Constrained Baseline.
        config.codec_config().add_h264(108.into(), Some(109.into()), true, 0x42e01f);
        let mut rtc = config.build(Instant::now());
        rtc.bwe().set_bitrate(Bitrate::kbps(0), Bitrate::kbps(u64::from(KBPS)));
        lines.tell(&mut rtc);
        let mut change = rtc.sdp_api();
        let stream = Some("outgoing_video".to_string());
        let video = change.add_media(MediaKind::Video, Direction::SendOnly, stream.clone(), None, None);
        let audio = change.add_media(MediaKind::Audio, if sound { Direction::SendOnly } else { Direction::Inactive }, stream, None, None);
        let (offer, asked) = change.apply().ok_or("nothing to offer")?;
        let me = Self { rtc, lines, asked: Some(asked), video: Some(video), audio: sound.then_some(audio), started: Instant::now() };
        Ok((me, offer.to_sdp_string()))
    }

    /// To see what was offered, with our answer.
    pub fn receive(lines: Lines, offer: &str) -> Result<(Self, String), String> {
        let mut rtc = config().enable_h264(true).build(Instant::now());
        lines.tell(&mut rtc);
        let mut me = Self { rtc, lines, asked: None, video: None, audio: None, started: Instant::now() };
        let answer = me.accept(offer)?;
        // Nothing to say yes to: it is shared in another format.
        if !answer.contains("H264/90000") {
            return Err("it is shared in a format that DuskHope can't show".into());
        }
        Ok((me, answer))
    }

    fn accept(&mut self, offer: &str) -> Result<String, String> {
        let offer = SdpOffer::from_sdp_string(offer).map_err(|e| e.to_string())?;
        Ok(self.rtc.sdp_api().accept_offer(offer).map_err(|e| e.to_string())?.to_sdp_string())
    }

    /// Until it is over, and why.
    pub async fn run(mut self, mut input: UnboundedReceiver<In>, mut out: impl FnMut(Out)) -> String {
        match self.go(&mut input, &mut out).await {
            Ok(()) => {
                // So that the other does not wait for more.
                let _ = self.rtc.close();
                let _ = self.drain(&mut out, &mut State::new()).await;
                String::new()
            }
            Err(why) => why,
        }
    }

    async fn go(&mut self, input: &mut UnboundedReceiver<In>, out: &mut impl FnMut(Out)) -> Result<(), String> {
        let mut state = State::new();
        let mut buf = vec![0; 2048];
        loop {
            let next = self.drain(out, &mut state).await?;
            let now = Instant::now();
            if state.connected.is_none() && now - self.started > CONNECT || state.away.is_some_and(|since| now - since > LOST) {
                return Err(if state.connected.is_none() { UNREACHABLE } else { crate::transfer::LOST }.into());
            }
            tokio::select! {
                some = input.recv() => match some {
                    Some(what) => self.take(what, out)?,
                    None => return Ok(()),
                },
                (at, got) = receive(&self.lines.socks, &mut buf) => {
                    let Ok((n, source)) = got else {
                        // The system tells here that an earlier one did not arrive.
                        continue;
                    };
                    let destination = self.lines.socks[at].0;
                    if let Ok(contents) = buf[..n].try_into() {
                        let what = Input::Receive(Instant::now(), Receive { proto: Protocol::Udp, source, destination, contents });
                        if self.rtc.accepts(&what) {
                            self.rtc.handle_input(what).map_err(|e| e.to_string())?;
                        }
                    }
                }
                () = tokio::time::sleep_until(next.min(now + Duration::from_secs(1)).into()) => {
                    self.rtc.handle_input(Input::Timeout(Instant::now())).map_err(|e| e.to_string())?;
                }
            }
        }
    }

    /// Sends what is to be sent. Returns when to look again.
    async fn drain(&mut self, out: &mut impl FnMut(Out), state: &mut State) -> Result<Instant, String> {
        loop {
            match self.rtc.poll_output().map_err(|e| e.to_string())? {
                Output::Timeout(at) => return Ok(at),
                Output::Transmit(t) => {
                    #[cfg(test)]
                    if LOSS.load(std::sync::atomic::Ordering::Relaxed) > t.contents.iter().fold(0u32, |a, b| a.wrapping_mul(31).wrapping_add(u32::from(*b))) % 100 {
                        continue;
                    }
                    if let Some((_, sock)) = self.lines.socks.iter().find(|(a, _)| *a == t.source) {
                        // One that can't be sent is as good as lost on the way.
                        let _ = sock.send_to(&t.contents, t.destination).await;
                    }
                }
                Output::Event(e) => match e {
                    Event::Connected => {
                        state.connected = Some(Instant::now());
                        out(Out::Connected);
                    }
                    Event::IceConnectionStateChange(IceConnectionState::Disconnected) => state.away = state.away.or(Some(Instant::now())),
                    Event::IceConnectionStateChange(_) => state.away = None,
                    Event::Closed => return Err(crate::transfer::LOST.into()),
                    Event::MediaData(m) if m.params.spec().codec == Codec::Opus => out(Out::Sound(m.data)),
                    Event::MediaData(m) => {
                        self.video = Some(m.mid);
                        if !m.contiguous {
                            out(Out::Gap);
                        }
                        out(Out::Picture(m.data, matches!(m.codec_extra, CodecExtra::H264(h) if h.is_keyframe)));
                    }
                    Event::KeyframeRequest(_) => out(Out::Key),
                    Event::EgressBitrateEstimate(BweKind::Twcc { estimate, .. }) => out(Out::Through((estimate.as_u64() / 1000) as u32)),
                    _ => {}
                },
            }
        }
    }

    fn take(&mut self, what: In, out: &mut impl FnMut(Out)) -> Result<(), String> {
        match what {
            In::Signal(Signal::Offer(o)) => {
                let answer = self.accept(&o)?;
                out(Out::Signal(Signal::Answer(answer)));
            }
            In::Signal(Signal::Answer(a)) => {
                let Some(asked) = self.asked.take() else { return Ok(()) };
                let answer = SdpAnswer::from_sdp_string(&a).map_err(|e| e.to_string())?;
                self.rtc.sdp_api().accept_answer(asked, answer).map_err(|e| e.to_string())?;
            }
            In::Signal(Signal::Candidate(c)) => match Candidate::from_sdp_string(c.trim_start_matches("a=")) {
                Ok(c) => self.rtc.add_remote_candidate(c),
                Err(e) => tracing::debug!("an address of theirs: {e}"),
            },
            In::Picture(data) => {
                let at = MediaTime::from_90khz(self.started.elapsed().as_micros() as u64 * 9 / 100);
                self.write(self.video, at, data);
            }
            In::Sound(data) => {
                let at = MediaTime::new(self.started.elapsed().as_micros() as u64 * 48 / 1000, str0m::media::Frequency::FORTY_EIGHT_KHZ);
                self.write(self.audio, at, data);
            }
            In::Key => {
                if let Some(mut w) = self.video.and_then(|mid| self.rtc.writer(mid)) {
                    let _ = w.request_keyframe(None, KeyframeRequestKind::Pli);
                }
            }
        }
        Ok(())
    }

    fn write(&mut self, to: Option<Mid>, at: MediaTime, data: Arc<[u8]>) {
        let Some(w) = to.and_then(|mid| self.rtc.writer(mid)) else { return };
        let Some(pt) = w.payload_params().next().map(|p| p.pt()) else { return };
        if let Err(e) = w.write(pt, Instant::now(), at, data) {
            tracing::debug!("not sent: {e}");
        }
    }
}

struct State {
    connected: Option<Instant>,
    /// Since when nothing gets through.
    away: Option<Instant>,
}

impl State {
    fn new() -> Self {
        Self { connected: None, away: None }
    }
}

/// From whichever has something.
async fn receive(socks: &[(SocketAddr, UdpSocket)], buf: &mut [u8]) -> (usize, std::io::Result<(usize, SocketAddr)>) {
    std::future::poll_fn(|cx| {
        for (at, (_, sock)) in socks.iter().enumerate() {
            let mut into = tokio::io::ReadBuf::new(buf);
            if let std::task::Poll::Ready(got) = sock.poll_recv_from(cx, &mut into) {
                return std::task::Poll::Ready((at, got.map(|from| (into.filled().len(), from))));
            }
        }
        std::task::Poll::Pending
    })
    .await
}

/// Asks for whole pictures, but not all the time.
pub struct Asking {
    last: Option<Instant>,
    /// What comes now can't be shown.
    pub waits: bool,
}

impl Default for Asking {
    fn default() -> Self {
        Self { last: None, waits: true }
    }
}

impl Asking {
    pub fn now(&mut self) -> bool {
        let due = self.last.is_none_or(|l| l.elapsed() >= KEY_PAUSE);
        if due {
            self.last = Some(Instant::now());
        }
        due
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_what_a_stun_server_says() {
        let id = *b"abcdefghijkl";
        assert_eq!(stun::ask(id)[..8], [0, 1, 0, 0, 0x21, 0x12, 0xa4, 0x42]);
        // 203.0.113.7:50000, after a field that is not for us.
        let mut answer = vec![1, 1, 0, 20, 0x21, 0x12, 0xa4, 0x42];
        answer.extend_from_slice(&id);
        answer.extend_from_slice(&[0x80, 0x22, 0, 3, b'x', b'y', b'z', 0]);
        answer.extend_from_slice(&[0, 0x20, 0, 8, 0, 1]);
        answer.extend_from_slice(&(50_000u16 ^ 0x2112).to_be_bytes());
        answer.extend([203, 0, 113, 7].iter().zip([0x21, 0x12, 0xa4, 0x42]).map(|(a, b)| a ^ b));
        assert_eq!(stun::read(&answer, id), Some("203.0.113.7:50000".parse().unwrap()));
        assert_eq!(stun::read(&answer, *b"another one!"), None);
        for n in 0..answer.len() {
            assert_eq!(stun::read(&answer[..n], id), None);
        }
    }
}
