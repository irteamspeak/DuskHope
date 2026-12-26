//! The bans of a TeamSpeak server. `tsclientlib` drops the server's list: it wants an IP address in every
//! entry, but the server leaves it empty or writes it as a pattern. So the list is read here.

use std::{collections::HashMap, sync::Arc};

use parking_lot::Mutex;
use tsclientlib::{prelude::*, Connection, MessageHandle};
use tsproto::connection::Event as Packet;
use tsproto_packets::{
    commands::{CommandItem, CommandParser},
    packets::{Direction, Flags, OutCommand, PacketType},
};

/// Somebody who can't come in. The server has up to three entries for one: the address, the identity and
/// the myTeamSpeak account, which all have to go.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ServerBan {
    /// Of the entries.
    pub ids: Vec<u32>,
    /// Their last name. Empty if it was made for an address or identity by hand.
    pub name: String,
    pub by: String,
    pub reason: String,
    pub since_ms: u64,
    /// `None`: until somebody lifts it.
    pub until_ms: Option<u64>,
    /// Whom it keeps out: addresses, names and identities, or patterns for them.
    pub whom: Vec<String>,
    /// We may lift it, as far as the server tells.
    pub ours: bool,
}

/// One line of the server's list.
#[derive(Debug, Clone, Default)]
pub struct Entry {
    id: u32,
    ip: String,
    name: String,
    uid: String,
    account: String,
    nickname: String,
    created: u64,
    /// In seconds; 0 is for good.
    duration: u64,
    by: String,
    by_id: u64,
    reason: String,
}

/// The list as it comes in, while we have asked for it.
#[derive(Clone, Default)]
pub struct Inbox(Arc<Mutex<Option<Vec<Entry>>>>);

impl Inbox {
    /// Every new connection needs this again.
    pub fn listen(&self, con: &mut Connection) {
        let list = self.0.clone();
        let Ok(client) = con.get_tsproto_client_mut() else { return };
        client.event_listeners.push(Box::new(move |e: &Packet| {
            let Packet::ReceivePacket(p) = e else { return };
            if p.header().packet_type() == PacketType::Command && p.content().starts_with(b"notifybanlist ") {
                if let Some(list) = &mut *list.lock() {
                    list.extend(entries(p.content()));
                }
            }
        }));
    }

    pub fn ask(&self, con: &mut Connection) -> Result<MessageHandle, String> {
        *self.0.lock() = Some(Vec::new());
        command("banlist").send_with_result(con).map_err(|e| e.to_string())
    }

    /// Everything that came. `ours`: whether we may lift what somebody (by their number) banned.
    pub fn take(&self, ours: impl Fn(u64) -> bool) -> Vec<ServerBan> {
        together(self.0.lock().take().unwrap_or_default(), ours)
    }
}

fn command(name: &str) -> OutCommand {
    OutCommand::new(Direction::C2S, Flags::empty(), PacketType::Command, name)
}

pub fn lift(con: &mut Connection, id: u32) -> Result<MessageHandle, String> {
    let mut cmd = command("bandel");
    cmd.write_arg("banid", &id);
    cmd.send_with_result(con).map_err(|e| e.to_string())
}

fn entries(packet: &[u8]) -> Vec<Entry> {
    let mut out = Vec::new();
    let mut e = Entry::default();
    for item in CommandParser::new(packet).1.chain([CommandItem::NextCommand]) {
        let arg = match item {
            CommandItem::NextCommand => {
                out.push(std::mem::take(&mut e));
                continue;
            }
            CommandItem::Argument(arg) => arg,
        };
        let text = arg.value().get_str().map(|t| t.into_owned()).unwrap_or_default();
        let number = || text.parse().unwrap_or(0);
        match arg.name() {
            b"banid" => e.id = number() as u32,
            b"ip" => e.ip = text,
            b"name" => e.name = text,
            b"uid" => e.uid = text,
            b"mytsid" => e.account = text,
            b"lastnickname" => e.nickname = text,
            b"created" => e.created = number(),
            b"duration" => e.duration = number(),
            b"invokername" => e.by = text,
            b"invokercldbid" => e.by_id = number(),
            b"reason" => e.reason = text,
            _ => {}
        }
    }
    out.retain(|e| e.id != 0);
    out
}

/// The entries that were made with one ban, newest first.
fn together(mut entries: Vec<Entry>, ours: impl Fn(u64) -> bool) -> Vec<ServerBan> {
    entries.sort_by_key(|e| (e.created, e.id));
    let mut out: Vec<ServerBan> = Vec::new();
    // Where the last ban like this is, when it was made, and what kinds of entries it has.
    let mut last: HashMap<_, (usize, u64, [bool; 4])> = HashMap::new();
    for e in entries {
        let has = [&e.ip, &e.name, &e.uid, &e.account].map(|t| !t.is_empty());
        let like = (e.by_id, e.by.clone(), e.nickname.clone(), e.reason.clone(), e.duration);
        let same = last.get_mut(&like).filter(|(_, at, had)| {
            // The clock may go on between them. Two people can have the same name, but one ban has only one address.
            !e.nickname.is_empty() && e.created - *at <= 1 && !had.iter().zip(has).any(|(a, b)| *a && b)
        });
        let whom = [plain(&e.ip), plain(&e.name), e.uid, e.account].into_iter().filter(|t| !t.is_empty());
        if let Some((i, _, had)) = same {
            out[*i].ids.push(e.id);
            out[*i].whom.extend(whom);
            had.iter_mut().zip(has).for_each(|(a, b)| *a |= b);
            continue;
        }
        last.insert(like, (out.len(), e.created, has));
        out.push(ServerBan {
            ids: vec![e.id],
            name: e.nickname,
            by: e.by,
            reason: e.reason,
            since_ms: e.created.saturating_mul(1000),
            until_ms: (e.duration > 0).then(|| e.created.saturating_add(e.duration).saturating_mul(1000)),
            whom: whom.collect(),
            ours: ours(e.by_id),
        });
    }
    out.reverse();
    out
}

/// A pattern for exactly one text, as that text.
fn plain(pattern: &str) -> String {
    let text = pattern.replace("\\.", ".");
    let simple = !text.contains(['\\', '*', '+', '?', '[', ']', '(', ')', '|', '^', '$', '{', '}']);
    if simple { text } else { pattern.to_string() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn puts_together_what_belongs_together() {
        // From a real server, but for the second half.
        let end = "invokername=ali invokercldbid=3 invokeruid=TtAt= reason=بس\\s\\p\\sاست enforcements=0";
        let list = [
            format!("banid=1 ip name uid=FiBt= mytsid lastnickname=sara created=100 duration=3600 {end}"),
            format!("banid=2 ip=172.17.0.1 name uid mytsid lastnickname=sara created=101 duration=3600 {end}"),
            // Another Sara, right after her.
            format!("banid=3 ip name uid=Xy= mytsid lastnickname=sara created=101 duration=3600 {end}"),
            format!("banid=4 ip=10.0.0.9 name uid mytsid lastnickname=sara created=101 duration=3600 {end}"),
            format!("banid=5 ip name uid mytsid=abc lastnickname=sara created=101 duration=3600 {end}"),
            // Later, and those made by hand.
            format!("banid=6 ip name uid=FiBt= mytsid lastnickname=sara created=900 duration=0 {end}"),
            "banid=7 ip=10\\\\.0\\\\.0\\\\..* name uid mytsid lastnickname created=950 duration=0 invokername=x invokercldbid=8 reason enforcements=0".into(),
            "banid=8 ip=10\\\\.0\\\\.0\\\\.7 name uid mytsid lastnickname created=950 duration=0 invokername=x invokercldbid=8 reason enforcements=0".into(),
        ];
        let entries = entries(format!("notifybanlist {}", list.join("|")).as_bytes());
        assert_eq!(entries.len(), 8);
        let bans = together(entries, |by| by == 3);
        let ids: Vec<_> = bans.iter().map(|b| b.ids.clone()).collect();
        assert_eq!(ids, [vec![8], vec![7], vec![6], vec![3, 4, 5], vec![1, 2]]);
        let first = &bans[4];
        assert_eq!((first.name.as_str(), first.by.as_str(), first.reason.as_str()), ("sara", "ali", "بس | است"));
        assert_eq!((first.since_ms, first.until_ms, first.ours), (100_000, Some(3_700_000), true));
        assert_eq!(first.whom, ["FiBt=", "172.17.0.1"]);
        assert_eq!((bans[0].whom[0].as_str(), bans[1].whom[0].as_str()), ("10.0.0.7", "10\\.0\\.0\\..*"));
        assert!(bans[0].until_ms.is_none() && !bans[0].ours);
    }

    #[test]
    fn a_broken_list_does_no_harm() {
        for packet in ["notifybanlist", "notifybanlist ", "notifybanlist |||", "notifybanlist banid=x created=-1"] {
            assert!(entries(packet.as_bytes()).is_empty(), "{packet}");
        }
        let huge = entries(b"notifybanlist banid=1 created=18446744073709551615 duration=18446744073709551615");
        assert_eq!(together(huge, |_| false).len(), 1);
    }
}
