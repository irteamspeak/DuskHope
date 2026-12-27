//! Screens and cameras on TeamSpeak 6. The server only says who shares and passes on what two sides have to
//! agree on; the pictures go straight from one to the other, see [`crate::video`]. `tsclientlib` knows none of
//! this, so it is read and written here. How it works was found out with a real server: nobody describes it.

use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
    time::{Duration, Instant},
};

use duskhope_protocol::{
    video::{ShareInfo, VideoKind},
    ShareId,
};
use parking_lot::Mutex;
use tokio::sync::{
    mpsc::{unbounded_channel, UnboundedReceiver, UnboundedSender},
    oneshot,
};
use tsclientlib::{data, Connection, TsError};
use tsproto::connection::Event as Packet;
use tsproto_packets::{
    commands::{CommandItem, CommandParser},
    packets::{Direction, Flags, OutCommand, PacketType},
};

use crate::{ts::TsCmd, Event};

/// What sharing may take for each who watches, in kbit/s.
pub const KBPS: u32 = 4000;
/// What the official app says it needs, which is only told to the others.
const TOLD_KBPS: u32 = 4608;
/// When to ask again what somebody shares, and how often.
const ASK_AGAIN: Duration = Duration::from_secs(5);
const ASKS: u32 = 3;
/// The server takes only so many commands in a while.
const FLOOD: Duration = Duration::from_secs(2);
const TRIES: u32 = 6;

type Fields = HashMap<String, String>;

/// Something the server said, once for each that it is about.
#[derive(Debug)]
pub struct Notice {
    name: String,
    items: Vec<Fields>,
}

/// Every new connection needs this again.
pub fn listen(con: &mut Connection, to: &UnboundedSender<Notice>) {
    let to = to.clone();
    let Ok(client) = con.get_tsproto_client_mut() else { return };
    client.event_listeners.push(Box::new(move |e: &Packet| {
        let Packet::ReceivePacket(p) = e else { return };
        if p.header().packet_type() == PacketType::Command {
            if let Some(n) = notice(p.content()) {
                let _ = to.send(n);
            }
        }
    }));
}

fn notice(packet: &[u8]) -> Option<Notice> {
    let name = std::str::from_utf8(packet.split(|b| *b == b' ').next()?).ok()?;
    let people = matches!(name, "notifycliententerview" | "notifyclientupdated");
    if !people && !name.starts_with("notifystream") && !matches!(name, "notifyjoinstreamrequest" | "notifyrespondjoinstreamrequest" | "notifyremovedfromstream") {
        return None;
    }
    let mut items = Vec::new();
    let mut item = Fields::new();
    for part in CommandParser::new(packet).1.chain([CommandItem::NextCommand]) {
        match part {
            CommandItem::NextCommand => items.push(std::mem::take(&mut item)),
            CommandItem::Argument(arg) => {
                let key = String::from_utf8_lossy(arg.name()).into_owned();
                if !people || key == "clid" || key == "client_is_streaming" {
                    item.insert(key, arg.value().get_str().map(|t| t.into_owned()).unwrap_or_default());
                }
            }
        }
    }
    items.retain(|i| i.contains_key("clid") && (!people || i.contains_key("client_is_streaming")));
    (!items.is_empty()).then(|| Notice { name: name.into(), items })
}

/// What the two sides of a connection tell each other.
#[derive(Debug, Clone, PartialEq)]
pub enum Signal {
    Offer(String),
    Answer(String),
    /// An address where the other may be reached.
    Candidate(String),
}

impl Signal {
    fn read(json: &str) -> Option<Self> {
        let json: serde_json::Value = serde_json::from_str(json).ok()?;
        let text = |key: &str| Some(json["args"][key].as_str()?.to_string());
        match json["cmd"].as_str()? {
            "offer" => text("offer").map(Self::Offer),
            "answer" => text("answer").map(Self::Answer),
            "iceCandidate" => text("sdp").map(Self::Candidate),
            _ => None,
        }
    }

    fn write(&self) -> String {
        let (cmd, args) = match self {
            Self::Offer(sdp) => ("offer", serde_json::json!({ "offer": sdp })),
            Self::Answer(sdp) => ("answer", serde_json::json!({ "answer": sdp })),
            Self::Candidate(c) => ("iceCandidate", serde_json::json!({ "mLine": 0, "mid": "0", "sdp": c })),
        };
        serde_json::json!({ "cmd": cmd, "args": args }).to_string()
    }
}

/// For whoever watches or shares something.
#[derive(Debug, Clone, PartialEq)]
pub enum Said {
    /// The server has taken what we share.
    Started,
    /// Somebody wants to see it.
    Asked(u16),
    Left(u16),
    /// Whether we may watch, with the offer, or else why not.
    Decided(Result<String, String>),
    Signal(u16, Signal),
    /// People came or went, or we did.
    Moved,
    /// It ended.
    Stopped,
}

struct Stream {
    id: String,
    info: ShareInfo,
}

#[derive(Default)]
struct State {
    me: u16,
    channel: u64,
    /// Those in our channel, and whether they use DuskHope.
    people: HashMap<u16, bool>,
    /// Those on the server who share something.
    streaming: HashSet<u16>,
    asked: HashMap<u16, (Instant, u32)>,
    streams: Vec<Stream>,
    /// The server has long names for them. They stay the same when we have to connect again.
    numbers: HashMap<String, ShareId>,
    watching: HashMap<String, UnboundedSender<Said>>,
    ours: Vec<Ours>,
}

struct Ours {
    kind: VideoKind,
    /// Once the server has given it one.
    id: Option<String>,
    to: UnboundedSender<Said>,
}

pub struct Hub {
    out: UnboundedSender<TsCmd>,
    /// Where the server is. Others may be reachable the same way, over a VPN for example.
    pub server: Mutex<Option<std::net::SocketAddr>>,
    state: Mutex<State>,
}

impl Hub {
    pub fn new(out: UnboundedSender<TsCmd>) -> Self {
        Self { out, server: Mutex::default(), state: Mutex::default() }
    }

    /// Whom we see, whenever that changes.
    pub fn people(&self, st: &data::Connection) -> Vec<Event> {
        let Some(me) = st.clients.get(&st.own_client) else { return Vec::new() };
        let people = st.clients.values().filter(|c| c.channel == me.channel).map(|c| (c.id.0, c.metadata.starts_with("DuskHope/"))).collect();
        self.here(st.own_client.0, me.channel.0, people)
    }

    fn here(&self, me: u16, channel: u64, people: HashMap<u16, bool>) -> Vec<Event> {
        let mut s = self.state.lock();
        if (s.me, s.channel) == (me, channel) && s.people == people {
            return Vec::new();
        }
        if s.channel != channel {
            s.asked.clear();
        }
        (s.me, s.channel, s.people) = (me, channel, people);
        let gone: Vec<String> = s.streams.iter().filter(|t| t.info.channel != channel as u32 || !s.people.contains_key(&(t.info.user as u16))).map(|t| t.id.clone()).collect();
        let events = gone.iter().filter_map(|id| s.ended(id)).collect();
        let State { asked, people, .. } = &mut *s;
        asked.retain(|who, _| people.contains_key(who));
        s.ours.iter().for_each(|o| drop(o.to.send(Said::Moved)));
        drop(s);
        self.look();
        events
    }

    /// Ask what those share of whom we only know that they do. The server says it by itself only when it begins.
    pub fn look(&self) {
        let mut s = self.state.lock();
        if s.streaming.is_empty() {
            return;
        }
        let State { streaming, people, streams, asked, .. } = &mut *s;
        let now = Instant::now();
        for who in streaming.iter().filter(|w| people.contains_key(w) && !streams.iter().any(|t| t.info.user == u32::from(**w))) {
            let (last, times) = asked.entry(*who).or_insert((now, 0));
            if *times == 0 || (*times < ASKS && now - *last >= ASK_AGAIN) {
                (*last, *times) = (now, *times + 1);
                let _ = self.out.send(TsCmd::Stream("requeststreaminfo", vec![("clid", who.to_string())], None));
            }
        }
    }

    /// The connection is lost, and with it everything the server knew.
    pub fn lost(&self) {
        let mut s = self.state.lock();
        // Whoever waits for something hears that nothing more comes.
        *s = State { numbers: std::mem::take(&mut s.numbers), ..State::default() };
    }

    /// We stopped sharing it.
    pub fn stopped(&self, id: &str) -> Option<Event> {
        self.state.lock().ended(id)
    }

    pub fn hear(&self, n: Notice) -> Vec<Event> {
        let mut events = Vec::new();
        for i in n.items {
            self.one(&n.name, &i, &mut events);
        }
        if !matches!(n.name.as_str(), "notifystreamsignaling" | "notifyjoinstreamrequest") {
            self.look();
        }
        events
    }

    fn one(&self, name: &str, i: &Fields, events: &mut Vec<Event>) {
        let field = |k: &str| i.get(k).map_or("", String::as_str);
        let (Ok(who), id) = (field("clid").parse::<u16>(), field("id")) else { return };
        let mut s = self.state.lock();
        match name {
            "notifycliententerview" | "notifyclientupdated" => {
                if field("client_is_streaming") == "1" {
                    s.streaming.insert(who);
                } else {
                    s.streaming.remove(&who);
                }
                s.asked.remove(&who);
            }
            "notifystreamstarted" | "notifystreaminfo" if !id.is_empty() && !s.streams.iter().any(|t| t.id == id) && s.people.contains_key(&who) => {
                let kind = if field("type") == "2" { VideoKind::Camera } else { VideoKind::Screen };
                let next = s.numbers.len() as ShareId + 1;
                let number = *s.numbers.entry(id.into()).or_insert(next);
                let info = ShareInfo { id: number, user: who.into(), channel: s.channel as u32, kind };
                s.streams.push(Stream { id: id.into(), info: info.clone() });
                let me = s.me;
                if let Some(o) = s.ours.iter_mut().find(|o| who == me && o.kind == kind && o.id.is_none()) {
                    o.id = Some(id.into());
                    let _ = o.to.send(Said::Started);
                }
                events.push(Event::ShareStarted(info));
            }
            "notifystreamstopped" => events.extend(s.ended(id)),
            "notifyjoinstreamrequest" => s.owner(id, if field("is_remove") == "1" { Said::Left(who) } else { Said::Asked(who) }),
            "notifystreamclientleft" => s.owner(id, Said::Left(who)),
            "notifyremovedfromstream" => s.watcher(id, Said::Stopped),
            "notifyrespondjoinstreamrequest" => {
                s.watcher(id, Said::Decided(if field("decision") == "1" { Ok(field("offer").into()) } else { Err(field("msg").into()) }));
            }
            "notifystreamsignaling" => {
                let Some(signal) = Signal::read(field("json")) else { return };
                let said = Said::Signal(who, signal);
                if s.ours.iter().any(|o| o.id.as_deref() == Some(id)) { s.owner(id, said) } else { s.watcher(id, said) }
            }
            _ => {}
        }
    }

    /// Whether somebody may see what we share: only those in our channel. And only with DuskHope for now:
    /// others found that TeamSpeak's own app can crash from pictures made by another program than its own.
    pub fn may_watch(&self, who: u16) -> Result<(), &'static str> {
        match self.state.lock().people.get(&who) {
            Some(true) => Ok(()),
            Some(false) => Err("This is shared with DuskHope, and for now only DuskHope can show it."),
            None => Err("You are in another channel."),
        }
    }

    /// Hear about something that somebody shares. `None` if we don't know of it (any more).
    pub fn watch(self: &Arc<Self>, number: ShareId) -> Option<Watching> {
        let mut s = self.state.lock();
        let stream = s.streams.iter().find(|t| t.info.id == number)?;
        let (id, who) = (stream.id.clone(), stream.info.user as u16);
        let (to, said) = unbounded_channel();
        s.watching.insert(id.clone(), to);
        Some(Watching { hub: self.clone(), id, who, said, own: who == s.me })
    }

    /// Share something. The server's answer comes as [`Said::Started`].
    pub fn share(self: &Arc<Self>, kind: VideoKind) -> Sharing {
        let (to, said) = unbounded_channel();
        let mut s = self.state.lock();
        s.ours.retain(|o| o.kind != kind);
        s.ours.push(Ours { kind, id: None, to });
        Sharing { hub: self.clone(), kind, said }
    }

    /// The server says something, while there is nobody but us in that channel.
    #[cfg(test)]
    pub fn pretend(&self, line: &str, me: u16, channel: u64) {
        self.here(me, channel, HashMap::from([(me, true)]));
        notice(line.as_bytes()).map(|n| self.hear(n));
    }

    /// Whether we are on the server at all.
    pub fn there(&self) -> bool {
        !self.state.lock().people.is_empty()
    }

    async fn tell(&self, name: &'static str, args: Vec<(&'static str, String)>) -> Result<(), String> {
        for _ in 0..TRIES {
            let (to, answer) = oneshot::channel();
            let _ = self.out.send(TsCmd::Stream(name, args.clone(), Some(to)));
            match answer.await {
                Ok(Ok(())) => return Ok(()),
                Ok(Err(TsError::ClientIsFlooding)) => tokio::time::sleep(FLOOD).await,
                Ok(Err(e)) => return Err(crate::ts::reason(e)),
                Err(_) => break,
            }
        }
        Err(crate::transfer::LOST.into())
    }
}

impl State {
    fn owner(&self, id: &str, said: Said) {
        if let Some(o) = self.ours.iter().find(|o| o.id.as_deref() == Some(id)) {
            let _ = o.to.send(said);
        }
    }

    fn watcher(&self, id: &str, said: Said) {
        if let Some(to) = self.watching.get(id) {
            let _ = to.send(said);
        }
    }

    fn ended(&mut self, id: &str) -> Option<Event> {
        let at = self.streams.iter().position(|t| t.id == id)?;
        self.watcher(id, Said::Stopped);
        Some(Event::ShareEnded(self.streams.remove(at).info.id))
    }
}

/// We watch something, until this is dropped.
pub struct Watching {
    hub: Arc<Hub>,
    id: String,
    who: u16,
    pub said: UnboundedReceiver<Said>,
    /// It is ours. The server need not know.
    own: bool,
}

impl Watching {
    pub async fn ask(&self) -> Result<(), String> {
        if self.own {
            self.hub.state.lock().owner(&self.id, Said::Asked(self.who));
            return Ok(());
        }
        self.hub.tell("joinstreamrequest", self.join(false)).await
    }

    fn join(&self, leave: bool) -> Vec<(&'static str, String)> {
        vec![("id", self.id.clone()), ("clid", self.who.to_string()), ("msg", String::new()), ("is_remove", u8::from(leave).to_string())]
    }

    pub async fn answer(&self, sdp: String) -> Result<(), String> {
        let signal = Signal::Answer(sdp);
        if self.own {
            self.hub.state.lock().owner(&self.id, Said::Signal(self.who, signal));
            return Ok(());
        }
        self.hub.tell("streamsignaling", vec![("id", self.id.clone()), ("clid", self.who.to_string()), ("json", signal.write())]).await
    }
}

impl Drop for Watching {
    fn drop(&mut self) {
        self.said.close();
        let mut s = self.hub.state.lock();
        // Unless we watch it again already.
        if s.watching.get(&self.id).is_none_or(|to| !to.is_closed()) {
            return;
        }
        s.watching.remove(&self.id);
        if self.own {
            s.owner(&self.id, Said::Left(self.who));
        } else if s.streams.iter().any(|t| t.id == self.id) {
            let _ = self.hub.out.send(TsCmd::Stream("joinstreamrequest", self.join(true), None));
        }
    }
}

/// We share something, until this is dropped.
pub struct Sharing {
    hub: Arc<Hub>,
    kind: VideoKind,
    pub said: UnboundedReceiver<Said>,
}

impl Sharing {
    pub async fn begin(&self, sound: bool) -> Result<(), String> {
        let (name, kind) = if self.kind == VideoKind::Camera { ("Camera", "2") } else { ("Screen", "3") };
        // Everyone may ask, and it goes straight to them.
        let args = [("name", name), ("type", kind), ("accessibility", "1"), ("mode", "1"), ("viewer_limit", "0"), ("audio", if sound { "1" } else { "0" })];
        let mut args: Vec<_> = args.map(|(k, v)| (k, v.to_string())).into();
        args.push(("bitrate", TOLD_KBPS.to_string()));
        self.hub.tell("setupstream", args).await
    }

    /// For the connection to one who watches.
    pub fn voice(&self) -> Voice {
        Voice { hub: self.hub.clone(), kind: self.kind }
    }

    pub fn server(&self) -> Option<std::net::SocketAddr> {
        *self.hub.server.lock()
    }

    pub fn may_watch(&self, who: u16) -> Result<(), &'static str> {
        self.hub.may_watch(who)
    }
}

impl Drop for Sharing {
    fn drop(&mut self) {
        self.said.close();
        let mut s = self.hub.state.lock();
        let Some(at) = s.ours.iter().position(|o| o.to.is_closed()) else { return };
        if let Some(id) = s.ours.remove(at).id {
            // The server doesn't tell us of our own.
            let _ = self.hub.out.send(TsCmd::Stream("stopstream", vec![("id", id.clone()), ("reason", "0".into())], None));
            let _ = self.hub.out.send(TsCmd::StreamGone(id));
        }
    }
}

/// Says something to one who watches what we share.
#[derive(Clone)]
pub struct Voice {
    hub: Arc<Hub>,
    kind: VideoKind,
}

impl Voice {
    /// Let them watch, or not and why.
    pub async fn decide(&self, who: u16, decision: Result<String, &str>) -> Result<(), String> {
        let id = {
            let s = self.hub.state.lock();
            let Some(id) = s.ours.iter().find(|o| o.kind == self.kind).and_then(|o| o.id.clone()) else { return Err(crate::transfer::LOST.into()) };
            if who == s.me {
                s.watcher(&id, Said::Decided(decision.map_err(Into::into)));
                return Ok(());
            }
            id
        };
        let (yes, offer, msg) = match decision {
            Ok(offer) => ("1", offer, String::new()),
            Err(why) => ("0", String::new(), why.to_string()),
        };
        self.hub.tell("respondjoinstreamrequest", vec![("id", id), ("clid", who.to_string()), ("decision", yes.into()), ("offer", offer), ("msg", msg)]).await
    }
}

pub fn command(name: &str, args: &[(&'static str, String)]) -> OutCommand {
    let mut cmd = OutCommand::new(Direction::C2S, Flags::empty(), PacketType::Command, name);
    args.iter().for_each(|(k, v)| cmd.write_arg(k, v));
    cmd
}

#[cfg(test)]
mod tests {
    use super::*;

    const STARTED: &str = "notifystreamstarted clid=6 id=ed25-4c name=x\\sy type=3 access=1 mode=1 bitrate=4608 viewer_limit=0 audio=0";

    fn hub() -> (Arc<Hub>, UnboundedReceiver<TsCmd>) {
        let (out, sent) = unbounded_channel();
        (Arc::new(Hub::new(out)), sent)
    }

    fn hear(h: &Hub, line: &str) -> Vec<Event> {
        notice(line.as_bytes()).map_or_else(Vec::new, |n| h.hear(n))
    }

    fn sent(from: &mut UnboundedReceiver<TsCmd>) -> Vec<String> {
        std::iter::from_fn(|| from.try_recv().ok()).filter_map(|c| if let TsCmd::Stream(name, ..) = c { Some(name.into()) } else { None }).collect()
    }

    fn people(of: &[u16]) -> HashMap<u16, bool> {
        of.iter().map(|w| (*w, w % 2 == 0)).collect()
    }

    #[test]
    fn knows_who_shares() {
        let (h, mut out) = hub();
        // From a real server.
        assert!(hear(&h, "notifycliententerview cfid=0 ctid=1 clid=6 client_nickname=a client_is_streaming=1").is_empty());
        assert!(sent(&mut out).is_empty(), "not in our channel yet");
        h.here(7, 1, people(&[6, 7]));
        assert_eq!(sent(&mut out), ["requeststreaminfo"]);
        h.look();
        assert!(sent(&mut out).is_empty(), "asked already");
        let events = hear(&h, "notifystreaminfo return_code=3 clid=6 id=a name=x type=2 mode=1|clid=6 id=b name=y type=3 mode=1");
        let infos: Vec<_> = events.iter().filter_map(|e| if let Event::ShareStarted(i) = e { Some((i.id, i.user, i.kind)) } else { None }).collect();
        assert_eq!(infos, [(1, 6, VideoKind::Camera), (2, 6, VideoKind::Screen)]);
        assert!(hear(&h, "notifystreaminfo return_code=4 clid=6 id=a type=2").is_empty(), "known already");
        assert!(matches!(hear(&h, "notifystreamstopped clid=6 id=a reason=0")[..], [Event::ShareEnded(1)]));
        // They go to another channel, and nobody tells that it ended.
        assert!(matches!(h.here(7, 1, people(&[7]))[..], [Event::ShareEnded(2)]));
        assert!(hear(&h, STARTED).is_empty(), "not here");
        // After a new connection it has the same number.
        h.lost();
        h.here(9, 1, people(&[6, 9]));
        assert!(matches!(&hear(&h, "notifystreaminfo clid=6 id=b type=3")[..], [Event::ShareStarted(i)] if i.id == 2));
    }

    #[test]
    fn passes_on_what_is_for_us() {
        let (h, mut out) = hub();
        h.here(7, 1, people(&[6, 7, 9]));
        hear(&h, STARTED);
        let mut w = h.watch(1).unwrap();
        hear(&h, "notifyrespondjoinstreamrequest clid=6 id=ed25-4c msg=no\\sway decision=0");
        hear(&h, r#"notifystreamsignaling clid=6 id=ed25-4c json={"cmd":"offer","args":{"offer":"a\pb\\r\\n"}}"#);
        assert_eq!(w.said.try_recv(), Ok(Said::Decided(Err("no way".into()))));
        assert_eq!(w.said.try_recv(), Ok(Said::Signal(6, Signal::Offer("a|b\r\n".into()))));
        // Watching it again does not end when the first is let go of.
        let mut again = h.watch(1).unwrap();
        drop(w);
        hear(&h, "notifystreamstopped clid=6 id=ed25-4c reason=0");
        assert_eq!(again.said.try_recv(), Ok(Said::Stopped));
        drop(again);
        assert!(sent(&mut out).is_empty(), "nothing to leave any more");
        assert!(h.watch(1).is_none());
        hear(&h, STARTED);
        drop(h.watch(1).unwrap());
        assert_eq!(sent(&mut out), ["joinstreamrequest"]);

        let mut ours = h.share(VideoKind::Screen);
        hear(&h, "notifystreamstarted clid=7 id=mine type=3 return_code=1");
        hear(&h, "notifyjoinstreamrequest clid=6 id=mine msg is_remove=0");
        hear(&h, r#"notifystreamsignaling clid=6 id=mine json={"cmd":"iceCandidate","args":{"mLine":0,"mid":"0","sdp":"candidate:1"}}"#);
        hear(&h, "notifystreamclientleft clid=6 id=mine reason=1");
        let said: Vec<_> = std::iter::from_fn(|| ours.said.try_recv().ok()).collect();
        assert_eq!(said, [Said::Started, Said::Asked(6), Said::Signal(6, Signal::Candidate("candidate:1".into())), Said::Left(6)]);
        // Not with another app, nor from elsewhere.
        assert!(h.may_watch(6).is_ok() && h.may_watch(9).is_err() && h.may_watch(8).is_err());
        drop(ours);
        assert_eq!(sent(&mut out), ["stopstream"]);
        assert!(matches!(h.stopped("mine"), Some(Event::ShareEnded(_))));
    }

    #[test]
    fn nonsense_does_no_harm() {
        let (h, _out) = hub();
        h.here(7, 1, people(&[6, 7]));
        for line in ["notifystreamstarted", "notifystreamstarted clid=x id=1", "notifystreamstarted clid=6", "notifystreamstarted |||", "notifystreamsignaling clid=6 id=q json={", "notifystreaminfo return_code=2", "notifytextmessage clid=6", ""] {
            assert!(hear(&h, line).is_empty(), "{line}");
        }
        for s in [Signal::Offer("a\r\n\"|".into()), Signal::Answer("ب".into()), Signal::Candidate("candidate:1 1 udp".into())] {
            assert_eq!(Signal::read(&s.write()), Some(s));
        }
    }
}
