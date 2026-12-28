//! The emoji picker. The system's own font draws them, in color. All are old enough to be in any.

use eframe::egui::{self, Align2, CornerRadius, Sense, Ui};

use crate::theme::{self, CARD_HOVER, TEXT};

const EMOJI: &str = "\
😀😁😂😃😄😅😆😇😉😊😋😌😍😎😏😐😒😓😔😕😖😘😚😜😝😞😟😠😡😢😣😤😥😨😩😪😫😭😮😰😱😲😳😴😵😷😈👿💀👻👽💩\
👍👎👌👊✊✋👋👏🙏💪👆👇👈👉🙈🙉🙊👀👑💃👫👪\
❤💔💕💖💗💘💙💚💛💜💝💋💯💢💥💤💦💨\
🎉🎊🎁🎂🎈🎮🎯🎲🎵🎶🎤🎧🎬🏆⚽🏀🏁🚀🔥⭐🌟✨⚡☀☁☔❄🌈🌙🌹🌷🌻🍀🌴\
🐶🐱🐭🐰🐻🐼🐯🐮🐷🐸🐵🐔🐧🐦🐍🐢🐙🐟🐬🐝\
☕🍵🍺🍻🍷🍕🍔🍟🍗🍩🍪🍫🍬🍰🍎🍉🍓🍌🍇\
💻📱📷💡🔔🔒🔑🔨💣💰📌📎📅⏰✅❌❓❗➕➖✔";

const CELL: f32 = 34.0;
const COLUMNS: usize = 8;

pub fn all() -> impl Iterator<Item = &'static str> {
    EMOJI.char_indices().map(|(i, c)| &EMOJI[i..i + c.len_utf8()])
}

/// Returns the one that was clicked.
pub fn picker(ui: &mut Ui) -> Option<&'static str> {
    let mut picked = None;
    ui.set_width(CELL * COLUMNS as f32 + 8.0);
    egui::ScrollArea::vertical().max_height(CELL * 6.5).show(ui, |ui| {
        ui.spacing_mut().item_spacing = egui::Vec2::ZERO;
        let all: Vec<&str> = all().collect();
        for row in all.chunks(COLUMNS) {
            ui.horizontal(|ui| {
                for e in row {
                    let (r, resp) = ui.allocate_exact_size(egui::Vec2::splat(CELL), Sense::click());
                    if !ui.is_rect_visible(r) {
                        continue;
                    }
                    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, *e));
                    if resp.hovered() {
                        ui.painter().rect_filled(r, CornerRadius::same(theme::ROUND), CARD_HOVER);
                    }
                    ui.painter().text(r.center(), Align2::CENTER_CENTER, *e, theme::regular(20.0), TEXT);
                    if resp.clicked() {
                        picked = Some(*e);
                    }
                }
            });
        }
    });
    picked
}

/// Put it where the cursor is in a text box, and the cursor behind it.
pub fn insert(ctx: &egui::Context, field: egui::Id, text: &mut String, emoji: &str) {
    use egui::text::{CCursor, CCursorRange};
    let mut state = egui::TextEdit::load_state(ctx, field).unwrap_or_default();
    let letters = text.chars().count();
    let range = state.cursor.char_range().map_or(letters..letters, |r| {
        let (a, b) = (r.primary.index.0.min(letters), r.secondary.index.0.min(letters));
        a.min(b)..a.max(b)
    });
    let byte = |n: usize| text.char_indices().nth(n).map_or(text.len(), |(i, _)| i);
    text.replace_range(byte(range.start)..byte(range.end), emoji);
    state.cursor.set_char_range(Some(CCursorRange::one(CCursor::new(range.start + emoji.chars().count()))));
    state.store(ctx, field);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_emoji_is_there_once() {
        let twice: Vec<&str> = all().filter(|e| EMOJI.matches(e).count() > 1).collect();
        assert!(twice.is_empty(), "{twice:?}");
    }

    #[test]
    fn goes_where_the_cursor_is() {
        use egui::text::{CCursor, CCursorRange};
        let ctx = egui::Context::default();
        let id = egui::Id::unique("box");
        let mut text = "سلام خوبی".to_string();
        insert(&ctx, id, &mut text, "😀");
        assert_eq!(text, "سلام خوبی😀");
        let mut state = egui::TextEdit::load_state(&ctx, id).unwrap();
        state.cursor.set_char_range(Some(CCursorRange::two(CCursor::new(5), CCursor::new(4))));
        state.store(&ctx, id);
        insert(&ctx, id, &mut text, "🔥");
        insert(&ctx, id, &mut text, "🎉");
        assert_eq!(text, "سلام🔥🎉خوبی😀");
    }
}
