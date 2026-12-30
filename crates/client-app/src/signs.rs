//! The small signs next to a person, and what TeamSpeak tells about who may speak.

use std::collections::HashMap;

use duskhope_client_core::{ChannelId, Manage, Muted, UserId, UserInfo};
use eframe::egui::{self, Align2, Color32, CornerRadius, Frame, Margin, Pos2, RichText, Ui};
use egui_phosphor::regular as icon;

use crate::{
    i18n::{tr, trf},
    session::Session,
    theme::{self},
};

const STEP: f32 = 19.0;
/// A longer name keeps at least this much room.
const NAME: f32 = 70.0;

struct Sign {
    symbol: &'static str,
    color: Color32,
    text: &'static str,
    /// When there is no room for all, those with the highest go first.
    rank: u8,
}

/// From the right to the left.
fn signs(u: &UserInfo, muted: Muted, volume: f32, skin: &theme::Skin) -> Vec<Sign> {
    let loud = if volume == 0.0 { icon::SPEAKER_SLASH } else if volume < 1.0 { icon::SPEAKER_LOW } else { icon::SPEAKER_HIGH };
    let st = &u.status;
    [
        (volume != 1.0, loud, if volume == 0.0 { skin.danger } else { skin.muted }, "", 8),
        (muted.speakers, icon::EAR_SLASH, skin.danger, tr("Deafened"), 2),
        (muted.microphone, icon::MICROPHONE_SLASH, skin.danger, tr("Muted"), 3),
        (u.away.is_some(), icon::MOON, skin.amber, tr("Away"), 5),
        (st.recording, icon::RECORD, skin.danger, tr("Recording"), 0),
        (st.silent && st.asks.is_some(), icon::HAND_PALM, skin.amber, tr("Asks to speak"), 1),
        (st.silent && st.asks.is_none(), icon::PROHIBIT, skin.muted, tr("Can't speak here"), 4),
        (st.granted, icon::MICROPHONE, skin.muted, tr("Was allowed to speak"), 9),
        (st.priority, icon::MEGAPHONE_SIMPLE, skin.accent, tr("Priority speaker"), 6),
        (st.commander, icon::STAR, skin.accent, tr("Channel commander"), 7),
    ]
    .into_iter()
    .filter(|s| s.0)
    .map(|(_, symbol, color, text, rank)| Sign { symbol, color, text, rank })
    .collect()
}

/// All of it in words.
pub fn words(u: &UserInfo, muted: Muted) -> String {
    signs(u, muted, 1.0, theme::base()).iter().map(|s| s.text).collect::<Vec<_>>().join(" · ")
}

fn fit(signs: &mut Vec<Sign>, room: f32) {
    let max = (room / STEP).max(1.0) as usize;
    while signs.len() > max {
        let least = signs.iter().map(|s| s.rank).max();
        signs.retain(|s| Some(s.rank) != least);
    }
}

/// The most important one that a face does not show by itself: the eyes are shut of whoever is muted, unless it is
/// their own picture.
pub fn badge(u: &UserInfo, muted: Muted, volume: f32, pictured: bool) -> Option<&'static str> {
    let all = signs(u, muted, volume, theme::base());
    all.iter().filter(|s| s.rank < 9 && (pictured || s.symbol != icon::MICROPHONE_SLASH)).min_by_key(|s| s.rank).map(|s| s.symbol)
}

/// Paint them to the left of `right`, with `room` for them and the name. Returns where they end.
pub fn paint(ui: &Ui, mut right: Pos2, room: f32, u: &UserInfo, muted: Muted, volume: f32) -> f32 {
    let skin = theme::skin(ui);
    let mut signs = signs(u, muted, volume, skin);
    let name = theme::line(ui, &u.name, theme::semibold(13.5), skin.text, NAME).size().x;
    fit(&mut signs, room - name);
    for s in &signs {
        if s.symbol == icon::RECORD {
            // Easier to see than the ring alone.
            ui.painter().circle_filled(right - egui::vec2(7.0, 0.0), 3.5, s.color);
        }
        ui.painter().text(right, Align2::RIGHT_CENTER, s.symbol, theme::icons(14.0), s.color);
        right.x -= STEP;
    }
    right.x
}

/// The same in the menu of a person.
pub fn details(ui: &mut Ui, u: &UserInfo) {
    let skin = theme::skin(ui);
    let mut line = |symbol, color, text: &str| {
        ui.horizontal_top(|ui| {
            ui.label(RichText::new(symbol).font(theme::icons(15.0)).color(color));
            ui.add(egui::Label::new(RichText::new(text).size(12.5).color(skin.subtle)).wrap());
        });
    };
    let plain = UserInfo { status: u.status.clone(), ..Default::default() };
    for s in signs(&plain, Muted::default(), 1.0, skin) {
        match u.status.asks.as_deref().filter(|why| s.symbol == icon::HAND_PALM && !why.is_empty()) {
            Some(why) => line(s.symbol, s.color, &trf("Asks to speak: {}", &[why])),
            None => line(s.symbol, s.color, s.text),
        }
    }
}

/// Whether nobody hears us here, whatever we do.
pub fn silent(s: &Session) -> bool {
    s.users.get(&s.me).is_some_and(|u| u.status.silent)
}

/// Tell the user that nobody hears them here, and let them ask.
pub fn cant_speak(ui: &mut Ui, s: &Session) {
    let skin = theme::skin(ui);
    let Some(me) = s.users.get(&s.me).filter(|u| u.status.silent) else { return };
    let rights = s.client.rights();
    let asked = me.status.asks.is_some();
    Frame::new().fill(skin.amber.gamma_multiply(0.12)).corner_radius(CornerRadius::same(theme::ROUND)).inner_margin(Margin::symmetric(10, 8)).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.spacing_mut().item_spacing.y = 7.0;
        ui.horizontal_top(|ui| {
            ui.label(RichText::new(if asked { icon::HAND_PALM } else { icon::PROHIBIT }).font(theme::icons(16.0)).color(skin.amber));
            ui.add_space(6.0);
            let text = if asked { tr("You asked to speak. Nobody hears you yet.") } else { tr("Nobody hears you: you can't speak in this channel.") };
            ui.add(egui::Label::new(RichText::new(text).size(12.5).color(skin.subtle)).wrap());
        });
        if !asked && !rights.ask_to_speak && !rights.let_speak {
            return;
        }
        let text = if asked { tr("Cancel") } else { tr("Ask to speak") };
        if ui.add_sized([ui.available_width(), 30.0], egui::Button::new(RichText::new(text).size(13.0).color(skin.text))).clicked() {
            // Whoever may let others speak has nobody to ask.
            s.client.manage(if !asked && rights.let_speak { Manage::LetSpeak { user: s.me, speak: true } } else { Manage::AskToSpeak(!asked) });
        }
    });
}

/// What to say in the chat: that somebody records in our channel, and who asks to speak if we can let them.
pub fn notes(old: &HashMap<UserId, UserInfo>, new: &HashMap<UserId, UserInfo>, me: UserId, let_speak: bool) -> Vec<(ChannelId, String)> {
    let Some(here) = new.get(&me).map(|u| u.channel) else { return Vec::new() };
    let came = old.get(&me).is_none_or(|u| u.channel != here);
    let mut out = Vec::new();
    for u in new.values().filter(|u| u.id != me && u.channel == here) {
        let before = old.get(&u.id).filter(|o| !came && o.channel == here).map(|o| &o.status);
        if u.status.recording && !before.is_some_and(|b| b.recording) {
            out.push((here, trf("{} is recording", &[&u.name])));
        }
        if let Some(why) = u.status.asks.as_deref().filter(|_| let_speak && u.status.silent && !before.is_some_and(|b| b.asks.is_some())) {
            out.push((here, if why.is_empty() { trf("{} asks to speak", &[&u.name]) } else { trf("{} asks to speak: {}", &[&u.name, why]) }));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use duskhope_client_core::Status;

    fn user(id: UserId, channel: ChannelId, status: Status) -> UserInfo {
        UserInfo { id, name: format!("u{id}"), channel, status, ..Default::default() }
    }

    #[test]
    fn keeps_the_important_signs() {
        let status = Status { recording: true, commander: true, priority: true, silent: true, asks: Some(String::new()), ..Default::default() };
        let u = UserInfo { away: Some(String::new()), ..user(1, 1, status) };
        let all = || signs(&u, Muted { microphone: true, speakers: true }, 0.5, theme::base());
        assert_eq!(all().len(), 8);
        let kept = |room| {
            let mut s = all();
            fit(&mut s, room);
            s.iter().map(|s| s.rank).collect::<Vec<_>>()
        };
        assert_eq!(kept(400.0).len(), 8);
        assert_eq!(kept(3.5 * STEP), [2, 0, 1]);
        assert_eq!(kept(0.0), [0], "never without the most important one");
        assert!(signs(&user(1, 1, Status::default()), Muted::default(), 1.0, theme::base()).is_empty());
    }

    #[test]
    fn a_face_says_itself_that_it_is_muted() {
        let off = |microphone, speakers| Muted { microphone, speakers };
        let u = user(1, 1, Status::default());
        assert_eq!(badge(&u, off(false, false), 1.0, false), None);
        assert_eq!(badge(&u, off(true, false), 1.0, false), None);
        assert_eq!(badge(&u, off(true, false), 1.0, true), Some(icon::MICROPHONE_SLASH), "a picture can't");
        assert_eq!(badge(&u, off(true, true), 1.0, false), Some(icon::EAR_SLASH), "that is more than muted");
        let away = UserInfo { away: Some("lunch".into()), ..u };
        assert_eq!(badge(&away, off(true, false), 0.0, false), Some(icon::MOON));
    }

    #[test]
    fn tells_of_recording_and_asking_once() {
        let rec = || Status { recording: true, ..Default::default() };
        let ask = || Status { silent: true, asks: Some("hi".into()), ..Default::default() };
        let users = |list: Vec<UserInfo>| -> HashMap<UserId, UserInfo> { list.into_iter().map(|u| (u.id, u)).collect() };
        let me = |channel| user(1, channel, Status::default());
        let quiet = users(vec![me(5), user(2, 5, Status::default()), user(3, 5, Status::default())]);
        let busy = users(vec![me(5), user(2, 5, rec()), user(3, 5, ask()), user(4, 6, rec())]);
        let mut said = notes(&quiet, &busy, 1, true);
        said.sort();
        assert_eq!(said, [(5, "u2 is recording".to_string()), (5, "u3 asks to speak: hi".to_string())]);
        assert_eq!(notes(&quiet, &busy, 1, false).len(), 1, "only those who can let them speak hear of it");
        assert!(notes(&busy, &busy, 1, true).is_empty());
        let moved = users(vec![me(6), user(4, 6, rec())]);
        assert_eq!(notes(&busy, &moved, 1, true), [(6, "u4 is recording".to_string())], "also when it began before we came");
    }
}
