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
}

impl Status {
    pub(crate) fn of(st: &Connection, c: &Client) -> Self {
        let needed = st.channels.get(&c.channel).and_then(|ch| ch.needed_talk_power).unwrap_or(0);
        let weak = c.talk_power < needed;
        Self {
            recording: c.is_recording,
            commander: c.is_channel_commander,
            priority: c.is_priority_speaker,
            silent: weak && !c.talk_power_granted,
            granted: weak && c.talk_power_granted,
            asks: c.talk_power_request.as_ref().map(|r| r.message.clone()),
        }
    }
}
