//! The settings page. It takes the whole window, during a call and on the connect screen alike: sections
//! on the left, or all of them below each other on a phone. Changes count at once and are saved at once.

use std::{sync::Arc, time::Duration};

use duskhope_client_core::{Client, MicMode};
use eframe::egui::{self, Align2, CornerRadius, Frame, Margin, Pos2, Rect, RichText, Sense, Ui, Vec2, WidgetInfo};
use egui_phosphor::regular as icon;

use crate::{
    access, avatar_ui,
    hotkeys::{self, Voice},
    i18n::{problem, tr, trf, Lang},
    mirror,
    session_ui::{Panels, NARROW},
    store::Settings,
    theme::{self, base, Look, HEADER},
    update::{State, Updates},
};

/// Every language in itself, for those who can't read the other one.
const ENGLISH: &str = "English";
const PERSIAN: &str = "فارسی";

/// Where the app is made.
const SOURCE: &str = "https://github.com/irteamspeak/DuskHope";

/// Lines longer than this are hard to read, and put the switches far from their texts.
pub const WIDTH: f32 = 620.0;
/// Android moves the sound to a headset by itself, and cpal crashes when asked for its devices.
pub const CHOOSE_DEVICES: bool = cfg!(not(target_os = "android"));

#[derive(PartialEq, Clone, Copy, Debug)]
pub enum Section {
    Voice,
    Notifications,
    Avatar,
    App,
    Games,
    About,
}

impl Section {
    /// Those that make sense on this system.
    fn all() -> impl Iterator<Item = Self> {
        #[cfg(not(target_os = "android"))]
        let games = crate::overlay::possible();
        #[cfg(target_os = "android")]
        let games = false;
        [Self::Voice, Self::Notifications, Self::Avatar, Self::App, Self::Games, Self::About].into_iter().filter(move |s| games || *s != Self::Games)
    }

    fn look(self) -> (&'static str, &'static str) {
        match self {
            Self::Voice => (icon::MICROPHONE, tr("Voice and sound")),
            Self::Notifications => (icon::BELL, tr("Notifications")),
            Self::Avatar => (icon::SMILEY, tr("Your avatar")),
            // The globe is for those who can't read the language they are in.
            Self::App => (icon::GLOBE_SIMPLE, tr("Language and app")),
            Self::Games => (icon::GAME_CONTROLLER, tr("In games")),
            Self::About => (icon::INFO, tr("About")),
        }
    }
}

/// Switch the language. The caller saves the settings.
fn speak(ctx: &egui::Context, settings: &mut Settings, language: Lang) {
    settings.language = Some(language);
    language.set();
    mirror::reset(ctx);
}

/// Where they were left the last time.
pub fn open(ctx: &egui::Context, panels: &mut Panels) {
    panels.page = Some(panels.last_page);
    if CHOOSE_DEVICES {
        panels.devices.look(ctx, &panels.settings.audio);
    }
}

/// At this section, wherever they were left.
pub fn open_at(ctx: &egui::Context, panels: &mut Panels, section: Section) {
    panels.last_page = section;
    ctx.data_mut(|d| d.insert_temp(jump(), section as u8));
    open(ctx, panels);
}

/// The section to scroll to, where they are all below each other.
fn jump() -> egui::Id {
    egui::Id::unique("jump to a section")
}

/// `client` is the running connection, if there is one. `updates` knows of a version that could be installed.
pub fn show(ui: &mut Ui, panels: &mut Panels, client: Option<&Client>, updates: &Arc<Updates>) {
    let Some(mut section) = panels.page else { return };
    let before = panels.settings.clone();
    let narrow = ui.available_width() < NARROW;
    let mut close = panels.choosing.is_none() && !ui.ctx().egui_wants_keyboard_input() && ui.input(|i| i.key_pressed(egui::Key::Escape));
    if narrow {
        egui::Panel::top("settings title").exact_size(HEADER).show_separator_line(false).frame(Frame::new().fill(base().bg).inner_margin(Margin::symmetric(10, 0))).show(ui, |ui| close |= title(ui));
    } else {
        egui::Panel::left("settings sections").exact_size(230.0).resizable(false).frame(Frame::new().fill(base().panel).inner_margin(Margin::symmetric(10, 0))).show(ui, |ui| {
            ui.allocate_ui(egui::vec2(ui.available_width(), HEADER), |ui| close |= title(ui));
            ui.spacing_mut().item_spacing.y = 4.0;
            Section::all().for_each(|s| tab(ui, s, &mut section));
        });
    }
    let side = if narrow { 14 } else { 26 };
    if avatar_ui::changed(&panels.settings, &panels.draft) {
        // It is not lost with one wrong key: the bar asks first.
        panels.leaving |= std::mem::take(&mut close);
        egui::Panel::bottom("save the avatar").resizable(false).show_separator_line(false).frame(Frame::new().fill(base().panel).inner_margin(Margin::symmetric(side, 12))).show(ui, |ui| {
            if let Some(save) = avatar_ui::bar(ui, panels.leaving) {
                if let Some(new) = panels.draft.take().filter(|_| save) {
                    panels.settings.avatar = new;
                }
                close = std::mem::take(&mut panels.leaving);
            }
        });
    } else {
        (panels.draft, panels.leaving) = (None, false);
    }
    egui::CentralPanel::default().frame(Frame::new().fill(base().bg)).show(ui, |ui| {
        // Every section starts at its top.
        egui::ScrollArea::vertical().id_salt(("settings", section as u8)).auto_shrink([false, false]).show(ui, |ui| {
            Frame::new().inner_margin(Margin { left: side, right: side, top: if narrow { 0 } else { 14 }, bottom: 24 }).show(ui, |ui| {
                ui.set_width(ui.available_width().min(WIDTH));
                ui.spacing_mut().item_spacing.y = 8.0;
                if narrow {
                    for s in Section::all() {
                        ui.add_space(6.0);
                        if ui.data(|d| d.get_temp::<u8>(jump())) == Some(s as u8) {
                            ui.data_mut(|d| d.remove::<u8>(jump()));
                            ui.scroll_to_cursor(Some(egui::Align::TOP));
                        }
                        ui.label(RichText::new(s.look().1).font(theme::semibold(22.0)));
                        content(ui, s, panels, client, updates);
                        ui.add_space(12.0);
                    }
                } else {
                    ui.label(RichText::new(section.look().1).font(theme::semibold(30.0)));
                    ui.add_space(4.0);
                    content(ui, section, panels, client, updates);
                }
            });
        });
    });
    panels.page = (!close).then_some(section);
    panels.last_page = section;
    if close {
        panels.choosing = None;
    }

    let settings = &mut panels.settings;
    #[cfg(not(target_os = "android"))]
    if settings.autostart != before.autostart {
        if let Err(e) = crate::desktop::start_with_system(settings.autostart) {
            tracing::warn!("could not change whether the app starts with the computer: {e}");
            settings.autostart = before.autostart;
        }
    }
    if *settings != before {
        if let Some(c) = client {
            settings.apply(c, &before);
        }
        if settings.keys != before.keys {
            panels.sounds.set_voice(&settings.keys);
        }
        panels.unsaved = true;
        ui.ctx().request_repaint();
    }
    // Not again and again while something is dragged.
    if panels.unsaved && (close || !ui.input(|i| i.pointer.any_down())) {
        panels.unsaved = false;
        panels.settings.save();
    }
}

fn title(ui: &mut Ui) -> bool {
    ui.horizontal_centered(|ui| {
        let back = theme::icon_button(ui, icon::ARROW_LEFT, tr("Back"), base().text).clicked();
        ui.label(RichText::new(tr("Settings")).font(theme::semibold(18.0)));
        back
    })
    .inner
}

fn tab(ui: &mut Ui, section: Section, chosen: &mut Section) {
    let (symbol, name) = section.look();
    let (r, resp) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 44.0), Sense::click());
    let on = *chosen == section;
    resp.widget_info(|| WidgetInfo::selected(egui::Role::Tab, true, on, name));
    if on || resp.hovered() || resp.has_focus() {
        let fill = if on { base().text } else if resp.is_pointer_button_down_on() { theme::base().pressed } else { base().card };
        ui.painter().rect_filled(r, CornerRadius::same(theme::ROUND), fill);
    }
    let y = r.center().y;
    ui.painter().text(Pos2::new(r.left() + 12.0, y), Align2::LEFT_CENTER, symbol, theme::icons(18.0), if on { base().bg } else { base().muted });
    theme::paint_line(ui, Pos2::new(r.left() + 40.0, y), name, if on { theme::semibold(14.0) } else { theme::regular(14.0) }, if on { base().bg } else { base().subtle }, r.width() - 50.0);
    if resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
        *chosen = section;
    }
}

fn content(ui: &mut Ui, section: Section, panels: &mut Panels, client: Option<&Client>, updates: &Arc<Updates>) {
    let settings = &mut panels.settings;
    match section {
        Section::Voice => {
            for e in client.map(|c| c.audio_errors()).unwrap_or_default() {
                theme::notice(ui, icon::WARNING, &problem(&e), base().danger);
            }
            card(ui, |ui| {
                heading(ui, tr("Send my voice"));
                theme::segmented(ui, &mut settings.mic_mode, &[(MicMode::Vad, tr("Voice")), (MicMode::Ptt, tr("Push to talk")), (MicMode::Open, tr("Always"))]);
                hint(ui, match settings.mic_mode {
                    MicMode::Vad if settings.mic_auto => tr("Sends when you are louder than the background noise. The marker follows it by itself."),
                    MicMode::Vad => tr("Sends when you are louder than the marker. Drag it just above your background noise."),
                    MicMode::Ptt => tr("Sends only while you hold the ` key or the button."),
                    MicMode::Open => tr("Sends all the time."),
                });
                if settings.mic_mode == MicMode::Ptt && hotkeys::possible() && settings.keys.of(Voice::Talk).is_none() {
                    hint(ui, tr("To talk while a game or another app is in front, choose a key for “Hold to talk” below."));
                }
                let level = client.map(Client::input_level);
                if settings.mic_mode != MicMode::Vad {
                    if level.is_some() {
                        level_meter(ui, level, None, false);
                    }
                } else {
                    if theme::checkbox(ui, &mut settings.mic_auto, tr("Set the marker automatically")).changed() && !settings.mic_auto {
                        // Go on from where it is.
                        settings.mic_marker = client.map_or(settings.mic_marker, Client::vad_threshold);
                    }
                    if !settings.mic_auto {
                        level_meter(ui, level, Some(&mut settings.mic_marker), true);
                    } else if let Some(client) = client {
                        level_meter(ui, level, Some(&mut client.vad_threshold()), false);
                    }
                }
                if client.is_none() {
                    hint(ui, tr("Connect to a server to see how loud you are."));
                }
            });
            if hotkeys::possible() {
                card(ui, |ui| keys(ui, &mut settings.keys, &mut panels.choosing, &panels.sounds.failed, panels.sounds.no_keys()));
            }
            toggle(ui, &mut settings.audio.noise, tr("Reduce background noise"), tr("Turn it off to send music through your microphone."));
            toggle(ui, &mut settings.audio.echo, tr("Cancel echo"), tr("Keeps what your speakers play out of your microphone."));
            if CHOOSE_DEVICES {
                card(ui, |ui| {
                    heading(ui, tr("Devices"));
                    panels.devices.ui(ui, &mut settings.audio);
                });
                card(ui, |ui| {
                    heading(ui, tr("Microphone and camera access"));
                    access::ui(ui);
                });
            }
            toggle(ui, &mut settings.directions, tr("Hear people from different sides"), tr("Needs headphones. Everyone in the channel gets their own place."));
        }
        Section::Notifications => {
            toggle(ui, &mut settings.notify_messages, tr("New messages"), tr("Pokes too."));
            toggle(ui, &mut settings.notify_joins, tr("Somebody joins my channel"), "");
            hint(ui, tr("Only while you are in another app."));
        }
        Section::Avatar => panels.replace |= avatar_ui::show(ui, settings, &mut panels.draft, panels.avatar),
        Section::App => {
            card(ui, |ui| {
                // In both languages, or whoever needs it can't find it.
                ui.horizontal(|ui| {
                    ui.label(RichText::new(icon::GLOBE_SIMPLE).font(theme::icons(18.0)).color(base().muted));
                    heading(ui, "Language");
                    ui.label(RichText::new("·").color(base().muted));
                    heading(ui, "زبان");
                });
                let mut language = Lang::now();
                theme::segmented(ui, &mut language, &[(Lang::English, ENGLISH), (Lang::Persian, PERSIAN)]);
                if language != Lang::now() {
                    speak(ui.ctx(), settings, language);
                }
            });
            card(ui, |ui| {
                heading(ui, tr("Look"));
                theme::segmented(ui, &mut settings.look, &[(Look::Dark, tr("Dark")), (Look::Light, tr("Light")), (Look::System, tr("Like the system"))]);
            });
            toggle(ui, &mut settings.reconnect, tr("Reconnect to the last server"), tr("When the app opens, unless you had left that server yourself."));
            toggle(ui, &mut settings.save_chats, tr("Save chats on this device"), tr("On TeamSpeak servers, up to 1,000 messages of every channel and person. DuskHope servers keep their own."));
            card(ui, |ui| panels.forget_chats |= delete_chats(ui));
            if !settings.blocked.is_empty() {
                card(ui, |ui| blocked(ui, settings));
            }
            #[cfg(not(target_os = "android"))]
            {
                toggle(ui, &mut settings.autostart, tr("Start with the computer"), tr("In the background."));
                toggle(ui, &mut settings.tray, tr("Closing the window keeps it running"), tr("It stays in the system tray, and in the call. Quit from the icon there."));
            }
        }
        Section::Games => {
            #[cfg(not(target_os = "android"))]
            {
                toggle(ui, &mut settings.overlay, tr("Show who is talking over other windows"), tr("In the corner of the screen. Set the game to “borderless window” if you can't see it."));
                if settings.overlay && !crate::see_through() {
                    theme::notice(ui, icon::INFO, tr("Open DuskHope again to see it."), theme::base().amber);
                }
            }
        }
        Section::About => {
            card(ui, |ui| {
                ui.horizontal(|ui| {
                    let (r, _) = ui.allocate_exact_size(Vec2::splat(40.0), Sense::hover());
                    theme::paint_logo(ui, r);
                    ui.add_space(4.0);
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 2.0;
                        heading(ui, "DuskHope");
                        hint(ui, &trf("Version {}", &[env!("CARGO_PKG_VERSION")]));
                    });
                });
                match updates.offer() {
                    Some((text, clickable)) => {
                        if theme::primary_button(ui, &text, egui::vec2(ui.available_width(), 38.0), clickable).clicked() {
                            updates.accept();
                        }
                    }
                    None if updates.by_store() => hint(ui, tr("Google Play keeps the app up to date.")),
                    None => hint(ui, tr("The app looks for new versions by itself, and tells you here and on the connect screen.")),
                }
                if updates.moves() {
                    hint(ui, tr("It is put into your Applications folder, and from then on you open it there."));
                }
                match updates.state() {
                    State::Page { problem: Some(e), .. } => hint(ui, &trf("It could not be installed by itself: {}", &[&problem(&e)])),
                    State::Ready { .. } if client.is_some() => hint(ui, tr("This interrupts the call. The app comes back to this server by itself.")),
                    _ => {}
                }
                let text = theme::with_icon(icon::GITHUB_LOGO, tr("DuskHope on GitHub"), 14.0, base().accent);
                if ui.add(egui::Button::new(text).frame(false)).on_hover_text(SOURCE).on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                    ui.ctx().open_url(egui::OpenUrl::new_tab(SOURCE));
                }
            });
            card(ui, |ui| {
                heading(ui, tr("Something went wrong?"));
                if crate::report::crashed_before() {
                    hint(ui, tr("The app crashed the last time. The report says where."));
                }
                hint(ui, tr("Copy the report and send it to those who help you. It has the app's log, and in it the addresses of servers. The app sends it to nobody."));
                let id = egui::Id::unique("report copied");
                let now = ui.input(|i| i.time);
                let done = ui.data(|d| d.get_temp::<f64>(id)).is_some_and(|at| now - at < 2.0);
                let (symbol, text) = if done { (icon::CHECK, tr("Copied")) } else { (icon::COPY, tr("Copy the report")) };
                if ui.button(theme::with_icon(symbol, text, 14.0, base().text)).clicked() {
                    ui.copy_text(crate::report::text());
                    ui.data_mut(|d| d.insert_temp(id, now));
                    ui.request_repaint_after(std::time::Duration::from_secs(2));
                }
            });
        }
    }
}

/// The keys for talking and muting while another app is in front.
fn keys(ui: &mut Ui, keys: &mut hotkeys::Keys, choosing: &mut Option<(Voice, Option<&'static str>)>, failed: &[String], problem: Option<&str>) {
    heading(ui, tr("Keys that work in games too"));
    hint(ui, tr("They work while another app is in front. The key to talk is for “Push to talk”."));
    if hotkeys::asks() {
        hint(ui, tr("Your desktop may ask you about them, and lets you change them in its own settings."));
    }
    if let Some((what, wrong)) = choosing {
        if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
            *choosing = None;
        } else {
            match hotkeys::captured(ui.ctx()) {
                Some(Ok(key)) => {
                    for other in Voice::ALL {
                        keys.of(other).take_if(|k| *k == key);
                    }
                    *keys.of(*what) = Some(key);
                    *choosing = None;
                }
                Some(Err(e)) => *wrong = Some(e),
                None => {}
            }
        }
    }
    for what in Voice::ALL {
        ui.horizontal(|ui| {
            let (r, _) = ui.allocate_exact_size(egui::vec2((ui.available_width() - if keys.of(what).is_some() { 208.0 } else { 168.0 }).max(80.0), 32.0), Sense::hover());
            theme::paint_line(ui, r.left_center(), what.name(), theme::regular(13.5), base().text, r.width());
            let waits = choosing.is_some_and(|(w, _)| w == what);
            let text = match keys.of(what) {
                _ if waits => tr("Press the keys…").to_string(),
                Some(k) => k.clone(),
                None => tr("Set a hotkey").to_string(),
            };
            let button = egui::Button::new(RichText::new(text).size(13.0).color(if waits { base().accent } else { base().text }));
            let button = ui.add_sized([160.0, 32.0], button);
            button.widget_info(|| WidgetInfo::labeled(egui::Role::Button, true, what.name()));
            if button.clicked() {
                *choosing = (!waits).then_some((what, None));
            }
            if keys.of(what).is_some() && theme::icon_button(ui, icon::X, tr("Remove the hotkey"), base().muted).clicked() {
                *keys.of(what) = None;
            }
        });
    }
    if let Some((_, Some(wrong))) = choosing {
        theme::notice(ui, icon::WARNING, wrong, base().danger);
    }
    if let Some(problem) = problem {
        theme::notice(ui, icon::WARNING, problem, base().danger);
    }
    for k in failed {
        theme::notice(ui, icon::WARNING, &trf("{} is used by another app or not available here", &[k]), base().danger);
    }
}

/// Everybody who is blocked, wherever they are: they may not be there to be clicked on.
fn blocked(ui: &mut Ui, settings: &mut Settings) {
    heading(ui, tr("Blocked people"));
    hint(ui, tr("You don't hear them, and don't see what they write."));
    let mut lift = None;
    for (address, list) in &settings.blocked {
        for (key, name) in list {
            ui.push_id((address, key), |ui| {
                ui.horizontal(|ui| {
                    let (r, _) = ui.allocate_exact_size(egui::vec2((ui.available_width() - 110.0).max(80.0), 32.0), Sense::hover());
                    let x = theme::paint_line(ui, r.left_center(), name, theme::regular(13.5), base().text, r.width() * 0.5);
                    theme::paint_line(ui, Pos2::new(x + 8.0, r.center().y), address, theme::regular(12.5), base().muted, r.right() - x - 8.0);
                    if ui.button(RichText::new(tr("Unblock")).size(13.0)).clicked() {
                        lift = Some((address.clone(), key.clone()));
                    }
                });
            });
        }
    }
    if let Some((address, key)) = lift {
        settings.block(&address, key, String::new(), false);
    }
}

/// Asks once more. True when it is to be done.
fn delete_chats(ui: &mut Ui) -> bool {
    #[derive(Clone, Copy, Default, PartialEq)]
    enum Step {
        #[default]
        Offer,
        Ask,
        Done,
    }
    let id = ui.scope_id().with("delete chats");
    let step: Step = ui.data(|d| d.get_temp(id)).unwrap_or_default();
    let mut next = step;
    let button = |ui: &mut Ui, text, color| ui.add(egui::Button::new(theme::with_icon(icon::TRASH, text, 14.0, color))).clicked();
    ui.horizontal_wrapped(|ui| match step {
        Step::Offer if button(ui, tr("Delete saved chats"), base().text) => next = Step::Ask,
        Step::Ask => {
            if button(ui, tr("Delete them all, of every server"), base().danger) {
                next = Step::Done;
            }
            if ui.button(tr("Cancel")).clicked() {
                next = Step::Offer;
            }
        }
        Step::Done => hint(ui, tr("The saved chats are deleted.")),
        Step::Offer => {}
    });
    if next != step {
        ui.data_mut(|d| d.insert_temp(id, next));
        ui.ctx().request_repaint();
    }
    next != step && next == Step::Done
}

fn heading(ui: &mut Ui, text: &str) {
    ui.label(RichText::new(text).font(theme::semibold(14.0)));
}

pub fn hint(ui: &mut Ui, text: &str) {
    ui.add(egui::Label::new(RichText::new(text).size(12.5).color(base().muted)).wrap());
}

pub fn card(ui: &mut Ui, add: impl FnOnce(&mut Ui)) {
    Frame::new().fill(base().panel).corner_radius(CornerRadius::same(theme::ROUND)).inner_margin(Margin::symmetric(14, 12)).show(ui, |ui| {
        ui.set_width(ui.available_width());
        add(ui);
    });
}

/// A switch with what it does. All of it can be pressed.
fn toggle(ui: &mut Ui, on: &mut bool, name: &str, about: &str) {
    const SWITCH: Vec2 = Vec2::new(40.0, 22.0);
    let id = ui.scope_id().with(("switch", name));
    let hovered = ui.ctx().read_response(id).is_some_and(|r| r.hovered() || r.has_focus());
    let frame = Frame::new().fill(if hovered { base().card } else { base().panel }).corner_radius(CornerRadius::same(theme::ROUND)).inner_margin(Margin::symmetric(14, 12));
    let r = frame.show(ui, |ui| {
        let width = ui.available_width();
        ui.set_width(width);
        ui.vertical(|ui| {
            ui.set_max_width(width - SWITCH.x - 16.0);
            ui.spacing_mut().item_spacing.y = 3.0;
            ui.add(egui::Label::new(RichText::new(name).font(theme::semibold(14.0))).wrap());
            if !about.is_empty() {
                hint(ui, about);
            }
        });
    });
    let r = r.response.rect;
    let resp = ui.interact(r, id, Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
    if resp.clicked() {
        *on = !*on;
    }
    resp.widget_info(|| WidgetInfo::selected(egui::Role::Switch, true, *on, name));
    let track = Rect::from_center_size(Pos2::new(r.right() - 14.0 - SWITCH.x * 0.5, r.center().y), SWITCH);
    let t = ui.ctx().animate_bool_responsive(id, *on);
    ui.painter().rect_filled(track, CornerRadius::same(11), base().hover.lerp_to_gamma(theme::lit(), t));
    if !*on {
        ui.painter().rect_stroke(track, CornerRadius::same(11), egui::Stroke::new(1.0, theme::base().outline), egui::StrokeKind::Inside);
    }
    let x = egui::lerp(track.left() + 11.0..=track.right() - 11.0, t);
    ui.painter().circle_filled(Pos2::new(x, track.center().y), 8.0, base().subtle.lerp_to_gamma(theme::INK, t));
}

/// How loud the microphone is, and on the same scale the marker from which on it is sent.
/// The marker can be dragged if it is `loose`.
fn level_meter(ui: &mut Ui, level: Option<f32>, marker: Option<&mut f32>, loose: bool) {
    const MIN: f32 = 0.002;
    const RANGE: f32 = 100.0; // 40 dB
    let pos = |rms: f32| ((rms.max(1e-6) / MIN).ln() / RANGE.ln()).clamp(0.0, 1.0);
    let sense = if loose { Sense::click_and_drag() } else { Sense::hover() };
    let (r, resp) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 26.0), sense);
    let bar = Rect::from_center_size(r.center(), egui::vec2(r.width(), 8.0));
    let round = CornerRadius::same(4);
    ui.painter().rect_filled(bar, round, base().hover);
    if let Some(level) = level {
        let sent = marker.as_ref().is_none_or(|m| level > **m);
        let mut fill = bar;
        fill.set_width(bar.width() * pos(level));
        ui.painter().rect_filled(fill, round, if sent { base().green } else { base().muted });
        ui.ctx().request_repaint_after(Duration::from_millis(33));
    }
    if let Some(marker) = marker {
        if let Some(p) = resp.interact_pointer_pos().filter(|_| loose) {
            let t = ((p.x - bar.left()) / bar.width()).clamp(0.0, 1.0);
            *marker = MIN * RANGE.powf(t);
        }
        let x = bar.left() + bar.width() * pos(*marker);
        let knob = Rect::from_center_size(Pos2::new(x.clamp(bar.left() + 3.0, bar.right() - 3.0), r.center().y), egui::vec2(6.0, 22.0));
        ui.painter().rect_filled(knob, CornerRadius::same(3), if loose && (resp.hovered() || resp.dragged()) { base().text } else { base().subtle });
        if loose {
            resp.on_hover_cursor(egui::CursorIcon::ResizeHorizontal);
        }
    }
}
