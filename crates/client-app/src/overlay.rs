//! Who is talking, in the corner of the screen above other windows: for games. It can't be clicked, so
//! it is never in the way. Games that take the whole screen for themselves ("exclusive") cover it.

use duskhope_client_core::{UserId, UserInfo};
use eframe::egui::{self, Align2, CornerRadius, Pos2, Rect, Vec2, ViewportBuilder, ViewportId};

use crate::{mirror, session::Session, theme};

const SIZE: Vec2 = Vec2::new(260.0, 330.0);
const ROW: f32 = 32.0;
const MOST: usize = 9;

/// Wayland lets no window decide where it is, or that it stays in front.
pub fn possible() -> bool {
    !cfg!(target_os = "linux") || std::env::var_os("WAYLAND_DISPLAY").is_none_or(|d| d.is_empty())
}

/// Who is talking in our channel, by name.
fn talking(s: &Session) -> Vec<&UserInfo> {
    let mut ids: Vec<UserId> = s.client.speaking();
    // It never stops talking.
    ids.retain(|id| Some(*id) != s.player.bot());
    if s.client.transmitting() && !crate::signs::silent(s) && !ids.contains(&s.me) {
        ids.push(s.me);
    }
    let mut who: Vec<&UserInfo> = ids.iter().filter_map(|id| s.users.get(id)).collect();
    who.sort_by_cached_key(|u| u.name.to_lowercase());
    who.truncate(MOST);
    who
}

/// Has to be called in every frame that it is to stay.
pub fn show(ctx: &egui::Context, s: &Session) {
    // Empty over DuskHope itself, but not gone: a minimized window is only drawn, and with it this one,
    // as long as there is another.
    let who = if ctx.input(|i| i.viewport().focused == Some(true)) { Vec::new() } else { talking(s) };
    let window = ViewportBuilder::default()
        .with_title("DuskHope overlay")
        .with_position([12.0, 12.0])
        .with_inner_size(SIZE)
        .with_decorations(false)
        .with_resizable(false)
        .with_transparent(true)
        .with_has_shadow(false)
        .with_always_on_top()
        .with_mouse_passthrough(true)
        .with_taskbar(false)
        .with_active(false)
        // Or X11 would give it the keyboard, and a game that loses that may minimise itself.
        .with_override_redirect(true)
        .with_window_type(egui::X11WindowType::Notification);
    ctx.show_viewport_immediate(ViewportId::from_hash_of("overlay"), window, |ui, _| {
        for (i, u) in who.iter().enumerate() {
            let y = ROW * i as f32 + i as f32 * 4.0;
            let galley = theme::line(ui, &u.name, theme::semibold(13.5), theme::NIGHT.text, SIZE.x - 54.0);
            // The usual finishing of a frame does not reach this window.
            let galley = mirror::in_order(&galley);
            let row = Rect::from_min_size(Pos2::new(0.0, y), Vec2::new(galley.size().x + 50.0, ROW));
            ui.painter().rect_filled(row, CornerRadius::same(theme::ROUND), theme::NIGHT.bg.gamma_multiply(0.85));
            s.faces.avatar(ui, Rect::from_center_size(Pos2::new(17.0, row.center().y), Vec2::splat(24.0)), u.uid.as_deref(), &u.name, theme::Voice::Talking);
            let at = Align2::LEFT_CENTER.anchor_size(Pos2::new(36.0, row.center().y), galley.size()).min;
            ui.painter().galley(at, galley, theme::NIGHT.text);
        }
    });
}
