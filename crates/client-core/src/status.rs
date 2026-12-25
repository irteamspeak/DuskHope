//! What TeamSpeak shows about people besides away and muted.

use tsclientlib::data::{Client, Connection};

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Status {
    pub recording: bool,
    pub commander: bool,
    pub priority: bool,
    /// The server drops their voice: their channel needs more talk power than they have.
    pub silent: bool,
    /// Somebody let them speak in a channel where they otherwise could not.
    pub granted: bool,
    /// They ask to speak, and why; the text may be empty.
    pub asks: Option<String>,
    /// Names of their groups, without those that everybody is in.
    pub groups: Vec<String>,
}

impl Status {
    pub(crate) fn of(st: &Connection, c: &Client) -> Self {
        let needed = st.channels.get(&c.channel).and_then(|ch| ch.needed_talk_power).unwrap_or(0);
        let weak = c.talk_power < needed;
        let mut groups: Vec<_> = c.server_groups.iter().filter(|g| **g != st.server.default_server_group).filter_map(|g| st.server_groups.get(g)).collect();
        groups.sort_by_key(|g| (g.sort_id, g.id.0));
        let here = st.channel_groups.get(&c.channel_group).filter(|g| g.id != st.server.default_channel_group);
        Self {
            recording: c.is_recording,
            commander: c.is_channel_commander,
            priority: c.is_priority_speaker,
            silent: weak && !c.talk_power_granted,
            granted: weak && c.talk_power_granted,
            asks: c.talk_power_request.as_ref().map(|r| r.message.clone()),
            groups: groups.into_iter().map(|g| g.name.clone()).chain(here.map(|g| g.name.clone())).collect(),
        }
    }
}
