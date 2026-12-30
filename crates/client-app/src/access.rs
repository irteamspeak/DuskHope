//! Tells the user when the system keeps the microphone or the camera from us: a microphone is then only silent.

use std::{
    sync::Mutex,
    time::{Duration, Instant},
};

use duskhope_client_core::{ask_permission, cameras, devices, open_permission_page, permission, Device, Permission, Side, PERMISSION_PAGES};
use eframe::egui::{self, Align2, Button, Color32, Pos2, RichText, Sense, Ui};
use egui_phosphor::regular as icon;

use crate::{
    i18n::tr,
    theme::{self, base},
};

const BOTH: [Device; 2] = [Device::Microphone, Device::Camera];
/// The user may allow it in the settings of the system meanwhile.
const AGAIN: Duration = Duration::from_secs(3);

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum State {
    Allowed,
    Blocked,
    NotAsked,
    /// There is none.
    Missing,
}

struct Seen {
    /// Of microphone and camera.
    states: Option<[State; 2]>,
    at: Option<Instant>,
    busy: bool,
    /// The user pressed the button of this one.
    asking: Option<Device>,
}

/// The same for the whole app, as it is for the system.
static SEEN: Mutex<Seen> = Mutex::new(Seen { states: None, at: None, busy: false, asking: None });

fn state(device: Device, permission: Permission) -> State {
    let there = || match device {
        Device::Microphone => !devices(Side::Input).is_empty(),
        Device::Camera => !cameras().is_empty(),
    };
    match permission {
        Permission::Blocked => State::Blocked,
        _ if !there() => State::Missing,
        Permission::Allowed => State::Allowed,
        Permission::NotAsked => State::NotAsked,
    }
}

/// On a thread of its own: the user may take a while to answer. `ask`: have the system ask about this one.
fn look(ctx: &egui::Context, ask: Option<Device>) {
    let mut seen = SEEN.lock().unwrap();
    if ask.is_some() {
        seen.asking = ask;
    }
    if seen.busy || cfg!(any(test, target_os = "android")) {
        return;
    }
    seen.busy = true;
    let ctx = ctx.clone();
    let work = move || loop {
        let ask = SEEN.lock().unwrap().asking;
        let states = BOTH.map(|d| state(d, if ask == Some(d) { ask_permission(d) } else { permission(d) }));
        let mut seen = SEEN.lock().unwrap();
        let new = ask.is_some() || seen.states != Some(states);
        // The button may have been pressed while this was looking.
        let again = seen.asking != ask;
        *seen = Seen { states: Some(states), at: Some(Instant::now()), busy: again, asking: seen.asking.filter(|_| again) };
        if new {
            ctx.request_repaint();
        }
        if !again {
            return;
        }
    };
    if std::thread::Builder::new().name("access".into()).spawn(work).is_err() {
        seen.busy = false;
    }
}

/// What is known, and news of it if that is old.
fn follow(ctx: &egui::Context) -> Option<[State; 2]> {
    let (states, old) = {
        let seen = SEEN.lock().unwrap();
        (seen.states, seen.at.is_none_or(|at| at.elapsed() >= AGAIN))
    };
    if old {
        look(ctx, None);
    }
    states
}

/// Whether nobody can hear us because the system does not let us listen.
pub fn microphone_blocked(ctx: &egui::Context) -> bool {
    let blocked = follow(ctx).is_some_and(|[mic, _]| mic == State::Blocked);
    if blocked {
        ctx.request_repaint_after(AGAIN);
    }
    blocked
}

/// During a call.
pub fn warning(ui: &mut Ui) {
    theme::notice(ui, icon::MICROPHONE_SLASH, tr("Nobody hears you: your system blocks the microphone for DuskHope."), theme::skin(ui).danger);
    if PERMISSION_PAGES && ui.add_sized([ui.available_width(), 30.0], Button::new(RichText::new(tr("Open the system settings")).size(13.0))).clicked() {
        open_permission_page(Device::Microphone);
    }
}

/// For the settings: both, each with a button that has the system ask if it did not yet.
pub fn ui(ui: &mut Ui) {
    let states = follow(ui.ctx());
    ui.ctx().request_repaint_after(AGAIN);
    for (i, device) in BOTH.into_iter().enumerate() {
        let (symbol, name) = match device {
            Device::Microphone => (icon::MICROPHONE, tr("Microphone")),
            Device::Camera => (icon::VIDEO_CAMERA, tr("Camera")),
        };
        let (mark, text, color): (_, _, Color32) = match states.map(|s| s[i]) {
            None => (icon::DOTS_THREE, tr("Checking…"), base().muted),
            Some(State::Allowed) => (icon::CHECK_CIRCLE, tr("Allowed"), base().green),
            Some(State::Blocked) => (icon::X_CIRCLE, tr("Blocked"), base().danger),
            Some(State::NotAsked) => (icon::QUESTION, tr("Not allowed yet"), base().amber),
            Some(State::Missing) => (icon::MINUS_CIRCLE, tr("None found"), base().subtle),
        };
        let (r, resp) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 32.0), Sense::hover());
        resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, format!("{name}: {text}")));
        let y = r.center().y;
        ui.painter().text(Pos2::new(r.left() + 4.0, y), Align2::LEFT_CENTER, symbol, theme::icons(16.0), base().text);
        theme::paint_line(ui, Pos2::new(r.left() + 28.0, y), name, theme::regular(13.5), base().text, 110.0);
        ui.painter().text(Pos2::new(r.left() + 140.0, y), Align2::LEFT_CENTER, mark, theme::icons(16.0), color);
        let blocked = PERMISSION_PAGES && states.is_some_and(|s| s[i] == State::Blocked);
        theme::paint_line(ui, Pos2::new(r.left() + 162.0, y), text, theme::regular(13.0), color, r.width() - if blocked { 162.0 + 118.0 } else { 162.0 });
        if blocked {
            let place = egui::Rect::from_min_max(Pos2::new(r.right() - 110.0, r.top() + 1.0), Pos2::new(r.right(), r.bottom() - 1.0));
            if ui.put(place, Button::new(RichText::new(tr("Open settings")).size(12.5))).clicked() {
                open_permission_page(device);
            }
        }
    }
    let asking = SEEN.lock().unwrap().asking;
    ui.add_space(2.0);
    ui.horizontal(|ui| {
        let wide = ((ui.available_width() - 8.0) * 0.5).min(190.0);
        for (device, symbol, text) in [(Device::Microphone, icon::MICROPHONE, tr("Check microphone")), (Device::Camera, icon::VIDEO_CAMERA, tr("Check camera"))] {
            let text = if asking == Some(device) { tr("Checking…") } else { text };
            // One after the other: the system asks about one at a time.
            let button = Button::new(theme::with_icon(symbol, text, 13.0, if asking.is_some() { base().muted } else { base().text }));
            if ui.add_enabled_ui(asking.is_none(), |ui| ui.add_sized([wide, 34.0], button)).inner.clicked() {
                look(ui.ctx(), Some(device));
            }
        }
    });
    if states.is_some_and(|s| s.contains(&State::Blocked)) {
        crate::settings::hint(ui, tr("After you allow it, close DuskHope and open it again."));
    }
}

/// As if the system had said so. For pictures.
#[cfg(test)]
pub fn pretend(states: Option<[State; 2]>) {
    SEEN.lock().unwrap().states = states;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_blocked_is_not_called_missing() {
        assert_eq!(state(Device::Microphone, Permission::Blocked), State::Blocked);
        assert_eq!(state(Device::Camera, Permission::Blocked), State::Blocked);
    }
}
