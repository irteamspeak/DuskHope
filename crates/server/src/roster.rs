//! What the server's admins decide: accounts and their roles, bans, and the channels. Kept in one
//! private file, `roster.json`. The key that makes somebody an admin is in `admin-key` beside it.

use std::{
    net::IpAddr,
    path::{Path, PathBuf},
};

use anyhow::Context;
use argon2::{Argon2, PasswordHasher, PasswordVerifier};
use duskhope_protocol::{Access, AccountInfo, BanInfo, ChannelId, ChannelInfo, Look, Quality, ReportInfo, Role};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};

use crate::{limits::network, tls::write_private};

/// Anybody can make an account, so there has to be an end to it.
const MAX_ACCOUNTS: usize = 5000;
const MAX_BANS: usize = 5000;
/// They are sent in one frame.
const MAX_REPORTS: usize = 200;
/// Open ones by the same person, so that nobody can push out those of others.
const MAX_REPORTS_BY_ONE: usize = 10;

#[derive(Clone, Serialize, Deserialize)]
struct Account {
    name: String,
    /// Argon2id, as a PHC string.
    secret: String,
    role: Role,
    /// Tells the music bot what to do.
    #[serde(default)]
    dj: bool,
    /// See [`crate::looks`].
    #[serde(default)]
    picture: Option<String>,
}

#[derive(Clone, Serialize, Deserialize)]
struct Ban {
    #[serde(flatten)]
    info: BanInfo,
    /// Everybody from there, unless they have an account of a moderator or an admin.
    network: IpAddr,
    account: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Room {
    pub id: ChannelId,
    pub name: String,
    pub access: Access,
    /// The channel it is in.
    #[serde(default)]
    pub parent: Option<ChannelId>,
    #[serde(default)]
    pub quality: Quality,
    /// Whoever does nothing for so many minutes is moved here.
    #[serde(default)]
    pub idle: Option<u16>,
}

impl Room {
    /// How deep it is inside others, or nothing if it is, over some others, in itself.
    pub fn depth(rooms: &[Room], id: ChannelId) -> Option<usize> {
        let up = |id| rooms.iter().find(|r| r.id == id).and_then(|r| r.parent);
        let depth = std::iter::successors(up(id), |p| up(*p)).take(rooms.len()).count();
        (depth < rooms.len()).then_some(depth)
    }

    /// Whether it is this one, or somewhere in it.
    pub fn within(rooms: &[Room], id: ChannelId, top: ChannelId) -> bool {
        let up = |id: &ChannelId| rooms.iter().find(|r| r.id == *id).and_then(|r| r.parent);
        std::iter::successors(Some(id), up).take(rooms.len() + 1).any(|r| r == top)
    }

    /// Those inside a channel follow it.
    pub fn arrange(rooms: &mut Vec<Room>) {
        let all = std::mem::take(rooms);
        let there = |id: Option<ChannelId>| id.filter(|id| all.iter().any(|r| r.id == *id && Room::depth(&all, r.id).is_some()));
        fn add(all: &[Room], inside: Option<ChannelId>, there: &dyn Fn(Option<ChannelId>) -> Option<ChannelId>, out: &mut Vec<Room>) {
            for r in all.iter().filter(|r| there(r.parent) == inside) {
                out.push(Room { parent: inside, ..r.clone() });
                add(all, Some(r.id), there, out);
            }
        }
        add(&all, None, &there, rooms);
    }
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Saved {
    accounts: Vec<Account>,
    bans: Vec<Ban>,
    next_ban: u32,
    /// Empty until somebody changes a channel: until then they come from the command line.
    channels: Vec<Room>,
    /// What an admin called the server in the app. `None`: what the command line says.
    name: Option<String>,
    /// The picture of the server, see [`crate::looks`].
    banner: Option<String>,
    /// The small one.
    picture: Option<String>,
    /// The oldest first.
    reports: Vec<ReportInfo>,
    next_report: u32,
}

impl Saved {
    /// Moderators are not told what is said about them or those above.
    fn may_see(&self, role: Role, report: &ReportInfo) -> bool {
        let about = self.accounts.iter().find(|a| fold(&a.name) == fold(&report.about)).map_or(Role::Guest, |a| a.role);
        role == Role::Admin || role.over(about)
    }
}

pub struct Roster {
    path: PathBuf,
    key_path: PathBuf,
    inner: Mutex<Saved>,
}

pub use duskhope_protocol::text::same_name as fold;

/// Slow on purpose: call it where that does no harm.
pub fn hash(secret: &str) -> anyhow::Result<String> {
    let hash = Argon2::default().hash_password(secret.as_bytes()).map_err(|e| anyhow::anyhow!("{e}"))?;
    Ok(hash.to_string())
}

/// As slow as [`hash`].
pub fn verify(secret: &str, hash: &str) -> bool {
    PasswordVerifier::<str>::verify_password(&Argon2::default(), secret.as_bytes(), hash).is_ok()
}

impl Roster {
    /// An unreadable file is an error: starting without it would lift every ban and free every name.
    pub fn load(dir: &Path) -> anyhow::Result<Self> {
        std::fs::create_dir_all(dir)?;
        let path = dir.join("roster.json");
        let saved = match std::fs::read(&path) {
            Ok(json) => serde_json::from_slice(&json).with_context(|| format!("reading {}", path.display()))?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Saved::default(),
            Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
        };
        let roster = Self { path, key_path: dir.join("admin-key"), inner: Mutex::new(saved) };
        if roster.admin_key().is_none() {
            roster.new_admin_key()?;
        }
        Ok(roster)
    }

    /// For tests, in memory.
    #[cfg(test)]
    pub fn empty() -> Self {
        Self { path: PathBuf::new(), key_path: PathBuf::new(), inner: Mutex::default() }
    }

    fn save(&self, saved: &Saved) {
        if self.path.as_os_str().is_empty() {
            return;
        }
        let new = self.path.with_extension("new");
        let written = serde_json::to_vec_pretty(saved).map_err(Into::into).and_then(|json| write_private(&new, &json)).and_then(|()| std::fs::rename(&new, &self.path));
        if let Err(e) = written {
            tracing::error!("cannot save {}: {e}", self.path.display());
        }
    }

    /// Where the pictures are.
    pub fn album(&self) -> PathBuf {
        if self.path.as_os_str().is_empty() { PathBuf::new() } else { self.path.with_file_name("looks") }
    }

    pub fn admin_key(&self) -> Option<String> {
        let key = std::fs::read_to_string(&self.key_path).ok()?;
        Some(key.trim().to_string()).filter(|k| !k.is_empty())
    }

    /// Every key works once.
    pub fn new_admin_key(&self) -> std::io::Result<()> {
        write_private(&self.key_path, format!("{:032x}\n", rand::random::<u128>()).as_bytes())
    }

    pub fn has_admin(&self) -> bool {
        self.inner.lock().accounts.iter().any(|a| a.role == Role::Admin)
    }

    /// The account with that name, as it is written, and the hash of its password.
    pub fn account(&self, name: &str) -> Option<(String, String, Role, bool)> {
        let name = fold(name);
        let saved = self.inner.lock();
        saved.accounts.iter().find(|a| fold(&a.name) == name).map(|a| (a.name.clone(), a.secret.clone(), a.role, a.dj))
    }

    pub fn add_account(&self, name: &str, secret: String) -> Result<(), &'static str> {
        let mut saved = self.inner.lock();
        if saved.accounts.iter().any(|a| fold(&a.name) == fold(name)) {
            return Err("this name belongs to an account");
        }
        if saved.accounts.len() >= MAX_ACCOUNTS {
            return Err("this server takes no more accounts");
        }
        saved.accounts.push(Account { name: name.into(), secret, role: Role::Member, dj: false, picture: None });
        self.save(&saved);
        Ok(())
    }

    fn change(&self, name: &str, change: impl FnOnce(&mut Account)) -> bool {
        let mut saved = self.inner.lock();
        let Some(account) = saved.accounts.iter_mut().find(|a| a.name == name) else { return false };
        change(account);
        self.save(&saved);
        true
    }

    pub fn set_secret(&self, name: &str, secret: String) -> bool {
        self.change(name, |a| a.secret = secret)
    }

    pub fn set_role(&self, name: &str, role: Role) -> bool {
        self.change(name, |a| a.role = role)
    }

    pub fn set_dj(&self, name: &str, dj: bool) -> bool {
        self.change(name, |a| a.dj = dj)
    }

    /// Which picture an account has, or the server.
    pub fn look(&self, what: &Look) -> Option<String> {
        let saved = self.inner.lock();
        match what {
            Look::Person(name) => saved.accounts.iter().find(|a| fold(&a.name) == fold(name))?.picture.clone(),
            Look::Banner => saved.banner.clone(),
            Look::Server => saved.picture.clone(),
        }
    }

    /// Whether anybody has this picture, or the server.
    pub fn uses(&self, picture: &str) -> bool {
        let saved = self.inner.lock();
        let of_server = [&saved.banner, &saved.picture];
        let found = saved.accounts.iter().map(|a| &a.picture).chain(of_server).any(|p| p.as_deref() == Some(picture));
        found
    }

    /// Everybody's by the name of their account, and the banner of the server.
    pub fn looks(&self) -> (Vec<(String, String)>, Option<String>) {
        let saved = self.inner.lock();
        let people = saved.accounts.iter().filter_map(|a| Some((a.name.clone(), a.picture.clone()?))).collect();
        (people, saved.banner.clone())
    }

    /// False if the account is gone.
    pub fn set_look(&self, what: &Look, picture: Option<String>) -> bool {
        match what {
            Look::Person(name) => self.change(name, |a| a.picture = picture),
            Look::Banner | Look::Server => {
                let mut saved = self.inner.lock();
                *(if *what == Look::Banner { &mut saved.banner } else { &mut saved.picture }) = picture;
                self.save(&saved);
                true
            }
        }
    }

    pub fn djs(&self) -> Vec<String> {
        self.inner.lock().accounts.iter().filter(|a| a.dj).map(|a| a.name.clone()).collect()
    }

    pub fn drop_account(&self, name: &str) -> bool {
        let mut saved = self.inner.lock();
        let before = saved.accounts.len();
        saved.accounts.retain(|a| a.name != name);
        self.save(&saved);
        saved.accounts.len() < before
    }

    pub fn accounts(&self) -> Vec<AccountInfo> {
        self.inner.lock().accounts.iter().map(|a| AccountInfo { name: a.name.clone(), role: a.role }).collect()
    }

    pub fn rooms(&self) -> Vec<Room> {
        self.inner.lock().channels.clone()
    }

    pub fn name(&self) -> Option<String> {
        self.inner.lock().name.clone()
    }

    pub fn set_name(&self, name: &str) {
        let mut saved = self.inner.lock();
        saved.name = Some(name.into());
        self.save(&saved);
    }

    pub fn set_rooms(&self, rooms: &[Room]) {
        let mut saved = self.inner.lock();
        saved.channels = rooms.to_vec();
        self.save(&saved);
    }

    pub fn ban(&self, mut info: BanInfo, ip: IpAddr, account: Option<String>, now_ms: u64) {
        let mut saved = self.inner.lock();
        saved.bans.retain(|b| b.info.until_ms.is_none_or(|t| t > now_ms));
        if saved.bans.len() >= MAX_BANS {
            saved.bans.remove(0);
        }
        saved.next_ban += 1;
        info.id = saved.next_ban;
        saved.bans.push(Ban { info, network: network(ip), account });
        self.save(&saved);
    }

    pub fn unban(&self, id: u32) {
        let mut saved = self.inner.lock();
        saved.bans.retain(|b| b.info.id != id);
        self.save(&saved);
    }

    /// The number it is given does not matter.
    pub fn report(&self, mut report: ReportInfo) -> Result<(), &'static str> {
        let mut saved = self.inner.lock();
        if saved.reports.iter().filter(|r| fold(&r.by) == fold(&report.by)).count() >= MAX_REPORTS_BY_ONE {
            return Err("the moderators have not looked at your other reports yet");
        }
        if saved.reports.len() >= MAX_REPORTS {
            saved.reports.remove(0);
        }
        saved.next_report += 1;
        report.id = saved.next_report;
        saved.reports.push(report);
        self.save(&saved);
        Ok(())
    }

    /// Those that somebody with this role may see, the newest first.
    pub fn reports(&self, role: Role) -> Vec<ReportInfo> {
        let saved = self.inner.lock();
        saved.reports.iter().rev().filter(|r| saved.may_see(role, r)).cloned().collect()
    }

    pub fn close_report(&self, role: Role, id: u32) {
        let mut saved = self.inner.lock();
        let Some(at) = saved.reports.iter().position(|r| r.id == id && saved.may_see(role, r)) else { return };
        saved.reports.remove(at);
        self.save(&saved);
    }

    pub fn bans(&self, now_ms: u64) -> Vec<BanInfo> {
        let saved = self.inner.lock();
        saved.bans.iter().map(|b| b.info.clone()).filter(|b| b.until_ms.is_none_or(|t| t > now_ms)).collect()
    }

    /// The ban that keeps this person out.
    pub fn banned(&self, ip: IpAddr, account: Option<&str>, role: Role, now_ms: u64) -> Option<BanInfo> {
        let ip = network(ip);
        let saved = self.inner.lock();
        // Many people can share an address: the staff must not be locked out with a neighbour.
        let hit = |b: &&Ban| (b.network == ip && role < Role::Moderator) || (account.is_some() && b.account.as_deref() == account);
        saved.bans.iter().filter(|b| b.info.until_ms.is_none_or(|t| t > now_ms)).find(hit).map(|b| b.info.clone())
    }
}

/// Who may enter, given their role and the name of their account.
pub fn may_enter(access: &Access, role: Role, account: Option<&str>) -> bool {
    role == Role::Admin
        || match access {
            Access::Everyone => true,
            Access::Members => role >= Role::Member,
            Access::Moderators => role >= Role::Moderator,
            Access::Only(names) => account.is_some_and(|a| names.iter().any(|n| n == a)),
        }
}

/// The channels from the command line, until somebody changes them in the app.
pub fn rooms_of(channels: &[ChannelInfo]) -> Vec<Room> {
    channels.iter().map(|c| Room { id: c.id, name: c.name.clone(), ..Default::default() }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_that_look_the_same_are_the_same() {
        assert_eq!(fold(" Ali\u{200B}  Reza "), fold("ali reza"));
        assert_ne!(fold("ali"), fold("ali2"));
    }

    #[test]
    fn passwords_are_hashed_and_checked() {
        let h = hash("سلام 12345").unwrap();
        assert!(h.starts_with("$argon2id$") && h != hash("سلام 12345").unwrap());
        assert!(verify("سلام 12345", &h) && !verify("سلام 1234", &h) && !verify("", &h) && !verify("x", "nonsense"));
    }

    #[test]
    fn closed_channels_let_in_who_they_are_for() {
        let only = Access::Only(vec!["ali".into()]);
        assert!(may_enter(&only, Role::Member, Some("ali")) && !may_enter(&only, Role::Moderator, Some("sara")));
        assert!(may_enter(&only, Role::Admin, Some("sara")) && !may_enter(&only, Role::Guest, None));
        assert!(!may_enter(&Access::Members, Role::Guest, None) && may_enter(&Access::Members, Role::Member, Some("x")));
        assert!(!may_enter(&Access::Moderators, Role::Member, Some("x")));
    }

    #[test]
    fn channels_inside_others_follow_them() {
        let room = |id, parent| Room { id, name: id.to_string(), parent, ..Default::default() };
        let mut rooms = vec![room(1, None), room(2, None), room(3, Some(1)), room(4, Some(3)), room(5, Some(1)), room(6, Some(99))];
        assert_eq!((Room::depth(&rooms, 1), Room::depth(&rooms, 4)), (Some(0), Some(2)));
        assert!(Room::within(&rooms, 4, 1) && Room::within(&rooms, 4, 4) && !Room::within(&rooms, 1, 4));
        Room::arrange(&mut rooms);
        assert_eq!(rooms.iter().map(|r| r.id).collect::<Vec<_>>(), [1, 3, 4, 5, 2, 6]);
        assert_eq!(rooms[5].parent, None, "what it was in is not there");
        // Only somebody who edits the file can do this. No channel may get lost.
        let mut round = vec![room(1, None), room(2, Some(3)), room(3, Some(2))];
        assert_eq!(Room::depth(&round, 2), None);
        Room::arrange(&mut round);
        assert_eq!(round.len(), 3);
        let old: Room = serde_json::from_str(r#"{"id":1,"name":"a","access":"Everyone"}"#).unwrap();
        assert_eq!(old.parent, None);
    }

    #[test]
    fn bans_end_and_spare_the_staff() {
        let r = Roster::empty();
        let ip: IpAddr = "192.0.2.1".parse().unwrap();
        let other: IpAddr = "192.0.2.2".parse().unwrap();
        let ban = |until_ms| BanInfo { id: 0, name: "eve".into(), by: "ali".into(), reason: String::new(), until_ms };
        r.ban(ban(Some(100)), ip, Some("eve".into()), 0);
        assert!(r.banned(ip, None, Role::Guest, 50).is_some() && r.banned(other, Some("eve"), Role::Member, 50).is_some());
        assert!(r.banned(other, None, Role::Guest, 50).is_none() && r.banned(ip, Some("ali"), Role::Admin, 50).is_none());
        assert!(r.banned(ip, None, Role::Guest, 100).is_none() && r.bans(100).is_empty());
        r.ban(ban(None), ip, None, 100);
        assert_eq!(r.bans(u64::MAX - 1).len(), 1);
        r.unban(r.bans(200)[0].id);
        assert!(r.banned(ip, None, Role::Guest, 200).is_none());
    }

    #[test]
    fn reports_go_to_those_above() {
        let r = Roster::empty();
        for (name, role) in [("mod", Role::Moderator), ("ali", Role::Admin)] {
            r.add_account(name, "x".into()).unwrap();
            r.set_role(name, role);
        }
        let report = |about: &str, by: &str| ReportInfo { id: 0, about: about.into(), said: String::new(), sure: false, why: "rude".into(), by: by.into(), ts_ms: 0 };
        r.report(report("eve", "sara")).unwrap();
        r.report(report("Mod", "sara")).unwrap();
        let about = |role| r.reports(role).into_iter().map(|r| r.about).collect::<Vec<_>>();
        assert_eq!((about(Role::Admin), about(Role::Moderator)), (vec!["Mod".into(), "eve".into()], vec!["eve".to_string()]));
        assert!(about(Role::Member).is_empty());
        r.close_report(Role::Moderator, 2);
        assert_eq!(about(Role::Admin).len(), 2, "not one about themselves");
        r.close_report(Role::Moderator, 1);
        assert_eq!(about(Role::Admin), ["Mod"]);
        let sent = (0..20).filter(|_| r.report(report("eve", "Sara ")).is_ok()).count();
        assert_eq!(sent, MAX_REPORTS_BY_ONE - 1);
        (0..MAX_REPORTS).for_each(|i| r.report(report("eve", &i.to_string())).unwrap());
        assert_eq!(about(Role::Admin).len(), MAX_REPORTS);
    }

    #[test]
    fn survives_a_restart_but_not_a_broken_file() {
        let dir = std::env::temp_dir().join(format!("duskhope-roster-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let r = Roster::load(&dir).unwrap();
        let key = r.admin_key().unwrap();
        r.add_account("Ali", "hash".into()).unwrap();
        assert!(r.add_account("ali ", "x".into()).is_err());
        assert!(r.set_role("Ali", Role::Admin) && r.set_dj("Ali", true) && !r.set_dj("Sara", true));
        r.set_rooms(&[Room { id: 7, name: "Staff".into(), access: Access::Only(vec!["Ali".into()]), ..Default::default() }]);
        let r = Roster::load(&dir).unwrap();
        assert_eq!(r.admin_key().unwrap(), key);
        assert_eq!(r.account("ALI").unwrap(), ("Ali".into(), "hash".into(), Role::Admin, true));
        assert_eq!(r.djs(), ["Ali"]);
        // From before there were any.
        assert!(!serde_json::from_str::<Account>(r#"{"name":"a","secret":"b","role":"Member"}"#).unwrap().dj);
        assert!(r.has_admin() && r.rooms()[0].id == 7);
        #[cfg(unix)]
        for file in ["roster.json", "admin-key"] {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(dir.join(file)).unwrap().permissions().mode() & 0o777, 0o600, "{file}");
        }
        std::fs::write(dir.join("roster.json"), "{").unwrap();
        assert!(Roster::load(&dir).is_err());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
