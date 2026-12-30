//! How people and groups look on a TeamSpeak server. Its clients keep their pictures and the icons as files
//! of channel 0, which is none: `/avatar_…` with the person's identity, and `/icon_…` with a number.
//! Whoever wants to see them has to download them.

use std::{collections::HashMap, path::PathBuf, sync::Arc};

use crossbeam_channel::Receiver;
use tsclientlib::data;

use crate::{
    transfer::{Report, LOST, UNREACHABLE},
    ts, ts_files, Client, Net, Transfer,
};

/// Icons with smaller numbers are part of TeamSpeak's own client, and on no server.
pub const FIRST_ICON: u32 = 1000;

#[derive(Debug, Clone, PartialEq)]
pub struct GroupLook {
    pub name: String,
    /// 0 is none.
    pub icon: u32,
    /// Smaller ones come first.
    pub order: (i32, u64),
}

/// The groups of a server by their ids, and its own icon.
#[derive(Debug, Default, PartialEq)]
pub struct Looks {
    pub groups: HashMap<u64, GroupLook>,
    pub channel_groups: HashMap<u64, GroupLook>,
    /// The channel group of those who have no other.
    pub usual: u64,
    pub icon: u32,
}

impl Looks {
    pub(crate) fn of(st: &data::Connection) -> Self {
        Self {
            groups: st.server_groups.values().map(|g| (g.id.0, GroupLook { name: g.name.clone(), icon: g.icon.0, order: (g.sort_id, g.id.0) })).collect(),
            channel_groups: st.channel_groups.values().map(|g| (g.id.0, GroupLook { name: g.name.clone(), icon: g.icon.0, order: (g.sort_id, g.id.0) })).collect(),
            usual: st.server.default_channel_group.0,
            icon: st.server.icon.0,
        }
    }
}

/// A picture that a server may have.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Look {
    /// Of the person with this `uid`, or the account with this name on DuskHope.
    Person(String),
    /// Of a TeamSpeak server.
    Icon(u32),
    /// Of a DuskHope server, about itself: wide, and small.
    Banner,
    Server,
}

impl From<duskhope_protocol::Look> for Look {
    fn from(l: duskhope_protocol::Look) -> Self {
        match l {
            duskhope_protocol::Look::Person(name) => Self::Person(name),
            duskhope_protocol::Look::Banner => Self::Banner,
            duskhope_protocol::Look::Server => Self::Server,
        }
    }
}

impl Look {
    pub(crate) fn on_dusk(&self) -> Option<duskhope_protocol::Look> {
        match self {
            Self::Person(name) => Some(duskhope_protocol::Look::Person(name.clone())),
            Self::Banner => Some(duskhope_protocol::Look::Banner),
            Self::Server => Some(duskhope_protocol::Look::Server),
            Self::Icon(_) => None,
        }
    }

    /// The most bytes that a DuskHope server takes.
    pub fn max_size(&self) -> u64 {
        self.on_dusk().map_or(0, |l| l.max_size())
    }

    fn path(&self) -> String {
        match self {
            // The bytes of the identity with the letters from a to p as digits.
            Self::Person(uid) => format!("/avatar_{}", uid.chars().filter_map(|c| c.to_digit(16)).map(|d| (b'a' + d as u8) as char).collect::<String>()),
            Self::Icon(id) => format!("/icon_{id}"),
            // TeamSpeak's is on some website.
            Self::Banner | Self::Server => String::new(),
        }
    }
}

/// Why there is no picture.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Miss {
    /// Not this one.
    None,
    /// We may not have any, or no more.
    NotAllowed,
    /// The server's files can't be reached.
    Unreachable,
    /// The connection broke meanwhile.
    Lost,
}

impl Miss {
    pub fn of(error: &str) -> Self {
        match error {
            ts_files::NOT_ALLOWED | ts_files::LIMIT => Self::NotAllowed,
            UNREACHABLE => Self::Unreachable,
            LOST => Self::Lost,
            _ => Self::None,
        }
    }
}

impl Client {
    /// The groups of a TeamSpeak server.
    pub fn looks(&self) -> Arc<Looks> {
        self.shared.looks.lock().clone()
    }

    /// Get a picture, if it is not larger than `limit`. It waits until nothing else is to be sent or received, so
    /// ask for one after the other.
    pub fn download_look(&self, what: &Look, dest: PathBuf, limit: u64, wake: impl Fn() + Send + Sync + 'static) -> Receiver<Transfer> {
        let (mut report, rx) = Report::new(String::new(), false, 0, Arc::new(wake));
        match &self.net {
            Net::Ts(_) if matches!(what, Look::Banner | Look::Server) => report.end(Err("no such file".into())),
            Net::Ts(tx) => drop(tx.send(ts::TsCmd::Files(ts_files::Ask::Look { path: what.path(), dest, limit, report }))),
            Net::Dusk(n) => match what.on_dusk().filter(|_| self.supports_look(what)) {
                Some(what) => {
                    let (door, place) = (n.door.clone(), *n.place.lock());
                    n.rt.spawn(async move {
                        let result = door.look(place, what, &dest, limit, &mut report).await;
                        report.end(result);
                    });
                }
                None => report.end(Err("no such file".into())),
            },
        }
        rx
    }

    /// Give a DuskHope server another picture of us, or as an admin of itself. `make` may take its time.
    pub fn set_look(&self, what: &Look, make: impl FnOnce() -> Result<Vec<u8>, String> + Send + 'static, wake: impl Fn() + Send + Sync + 'static) -> Receiver<Transfer> {
        let (report, rx) = Report::new(String::new(), true, 0, Arc::new(wake));
        match (&self.net, what.on_dusk()) {
            (Net::Dusk(n), Some(on_dusk)) if self.supports_look(what) => {
                let (door, place, what) = (n.door.clone(), *n.place.lock(), on_dusk);
                n.rt.spawn(async move {
                    let made = tokio::task::spawn_blocking(make).await.unwrap_or_else(|_| Err("the picture could not be read".into()));
                    report.end(match made {
                        Ok(picture) => door.set_look(place, what, &picture).await,
                        Err(e) => Err(e),
                    });
                });
            }
            _ => report.end(Err("this server takes no pictures".into())),
        }
        rx
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_files_of_pictures() {
        let uid = [0xc7, 0x00, 0x1f, 0xa9];
        assert_eq!(Look::Person(crate::tls::hex(&uid)).path(), format!("/avatar_{}", tsproto_types::Uid::from_bytes(&uid).as_avatar()));
        assert_eq!(Look::Person("c7001fa9".into()).path(), "/avatar_mhaabpkj");
        assert_eq!(Look::Icon(4_198_830_354).path(), "/icon_4198830354");
    }

    #[test]
    fn knows_whether_to_ask_again() {
        let all = [ts_files::NOT_ALLOWED, ts_files::LIMIT, UNREACHABLE, LOST, "the file is no longer there", crate::transfer::TOO_LARGE];
        assert_eq!(all.map(Miss::of), [Miss::NotAllowed, Miss::NotAllowed, Miss::Unreachable, Miss::Lost, Miss::None, Miss::None]);
    }
}
