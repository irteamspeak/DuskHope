mod access;
mod archive;
mod avatar;
mod avatar_ui;
mod bans;
mod bidi;
mod channels_ui;
mod chat_ui;
#[cfg(not(target_os = "android"))]
mod desktop;
mod devices;
mod emoji;
mod faces;
mod files;
mod format;
mod hotkeys;
mod i18n;
#[cfg(not(target_os = "android"))]
mod install;
#[cfg(not(target_os = "android"))]
mod instance;
mod invite;
mod key;
mod library;
mod login;
mod manage;
mod message;
mod mirror;
mod music;
mod paste;
mod player;
mod pulses;
mod notify;
#[cfg(not(target_os = "android"))]
mod overlay;
mod pictures;
mod report;
#[cfg(test)]
mod screens;
mod search;
mod search_ui;
mod session;
mod session_ui;
mod settings;
mod signs;
mod site;
mod site_sounds;
mod sounds;
mod store;
mod theme;
#[cfg(not(target_os = "android"))]
mod tray;
mod update;
mod server_faces;
mod server_info;
mod video_ui;
mod voice_ui;

use std::{
    collections::HashMap,
    sync::{
        mpsc::{channel, Receiver},
        Arc, Mutex,
    },
    thread,
    time::{Duration, Instant},
};

use duskhope_client_core::{find_server, Client, MAX_SERVER_NAME_LEN};
use eframe::egui;
use invite::Invite;
use session::Session;
use store::{Kind, KeyMsg, Profile};

/// How often to try to get back to the last server when the app opens. The network may need a moment.
const RETRIES: u32 = 6;
const RETRY_AFTER: Duration = Duration::from_secs(10);

#[derive(Clone)]
struct Form {
    /// What the user calls the server. Empty: what it calls itself.
    name: String,
    /// What it calls itself, as far as we know.
    server: String,
    address: String,
    /// Empty: the name we have everywhere, see [`login::Home::me`].
    nickname: String,
    password: String,
    /// The password of our account there, if the name belongs to one.
    account: String,
    save: bool,
    /// Where the address came from, if from a link.
    invite: Option<Invite>,
    /// [`Profile::id`] of the saved connection that this is to become.
    replaces: Option<String>,
    /// The face that we give the server.
    face: Option<avatar::Avatar>,
}

impl Default for Form {
    fn default() -> Self {
        let empty = String::new;
        Self { name: empty(), server: empty(), address: empty(), nickname: empty(), password: empty(), account: empty(), save: true, invite: None, replaces: None, face: None }
    }
}

/// On the way back to the last server.
struct Return {
    id: String,
    tries: u32,
    next: Instant,
}

struct App {
    ctx: egui::Context,
    profiles: Vec<Profile>,
    passwords: HashMap<String, String>,
    selected: Option<usize>,
    form: Form,
    /// The user pressed Connect with a required field still empty: show which.
    show_missing: bool,
    home: login::Home,
    error: Option<String>,
    notice: Option<String>,
    /// The connection being made, and the form it was started with: the one on screen can change.
    pending: Option<(Form, Receiver<Result<Client, String>>)>,
    /// Until the user does something else.
    returning: Option<Return>,
    /// A link that was opened, until we can follow it.
    invite: Option<Invite>,
    keys: store::Keychain,
    /// The saved passwords are here, as far as we can get them.
    keys_ready: bool,
    key_rx: Receiver<KeyMsg>,
    session: Option<Session>,
    panels: session_ui::Panels,
    /// The user is looking at the app, so there is nothing to notify them of.
    watched: bool,
    updates: Arc<update::Updates>,
    /// How it looks on the servers in the list.
    pulses: pulses::Pulses,
    server_faces: server_faces::ServerFaces,
}

impl App {
    /// `back` to the last server, whatever the settings say.
    fn new(ctx: &egui::Context, back: bool) -> Self {
        let settings = store::Settings::load();
        settings.language.unwrap_or_else(i18n::Lang::of_system).set();
        let profiles = store::load();
        let (key_tx, key_rx) = channel();
        let keys = store::Keychain::new(key_tx, ctx.clone());
        keys.load(profiles.iter().flat_map(|p| [p.id(), store::account_key(&p.id())]).chain([music::KEY.to_string()]).collect());
        pictures::clean();
        let returning = settings.last.clone().filter(|_| settings.reconnect || back).map(|id| Return { id, tries: 0, next: Instant::now() });
        let mut app = Self {
            ctx: ctx.clone(),
            profiles,
            passwords: HashMap::new(),
            selected: None,
            form: Form::default(),
            show_missing: false,
            home: Default::default(),
            error: None,
            notice: None,
            pending: None,
            returning,
            invite: None,
            keys,
            keys_ready: false,
            key_rx,
            session: None,
            panels: session_ui::Panels {
                dock: Default::default(),
                chat: false,
                sounds: sounds::Sounds::load(ctx.clone()),
                music: music::Music::new(ctx.clone()),
                settings,
                unsaved: false,
                forget_chats: false,
                avatar: Default::default(),
                replace: false,
                draft: None,
                leaving: false,
                page: None,
                last_page: settings::Section::Voice,
                devices: Default::default(),
                choosing: None,
            },
            watched: true,
            updates: update::check(ctx.clone()),
            pulses: pulses::Pulses::asking(),
            server_faces: Default::default(),
        };
        // Versions before 0.8.3 did not keep it: as on the server that we were on last.
        let last = app.profiles.iter().position(|p| Some(p.id()) == app.panels.settings.last).unwrap_or_default();
        let me = Some(&app.panels.settings.name).filter(|n| !n.trim().is_empty()).or(app.profiles.get(last).map(|p| &p.nickname));
        app.home = login::Home::of(me.map_or("", |n| n));
        app
    }

    fn select(&mut self, i: usize) {
        let p = self.profiles[i].clone();
        self.form = Form {
            password: self.passwords.get(&p.id()).cloned().unwrap_or_default(),
            account: self.passwords.get(&store::account_key(&p.id())).cloned().unwrap_or_default(),
            name: p.name,
            server: p.server,
            address: p.address,
            nickname: if p.nickname.trim() == self.home.me { String::new() } else { p.nickname },
            save: true,
            invite: None,
            replaces: None,
            face: p.face,
        };
        self.selected = Some(i);
        self.show_missing = false;
        self.error = None;
    }

    fn new_connection(&mut self) {
        self.form = Form::default();
        self.selected = None;
        self.show_missing = false;
        self.error = None;
    }

    fn delete_profile(&mut self, i: usize) {
        let p = self.profiles.remove(i);
        for id in [p.id(), store::account_key(&p.id())] {
            self.passwords.remove(&id);
            self.keys.delete(id);
        }
        store::save(&self.profiles);
        self.tidy_faces();
        self.selected = None;
    }

    fn tidy_faces(&self) {
        self.server_faces.keep(self.profiles.iter().filter_map(|p| p.picture.as_deref()));
    }

    /// Have the picture of the server we are on in our list, too.
    fn check_picture(&mut self) {
        let Some(s) = &self.session else { return };
        let Some(picture) = s.picture.clone() else { return };
        let Some(i) = self.selected.filter(|i| self.profiles.get(*i).is_some_and(|p| p.picture != picture)) else { return };
        if picture.as_ref().is_none_or(|name| self.server_faces.fetch(&self.ctx, &s.client, name)) {
            self.profiles[i].picture = picture;
            store::save(&self.profiles);
            self.tidy_faces();
        }
    }

    /// Follow a link. Only to a server the user knows: a web page must not open the microphone to strangers.
    fn follow(&mut self, invite: Invite) {
        self.returning = None;
        if let Some(i) = self.profiles.iter().position(|p| invite.leads_to(&p.address)) {
            self.select(i);
            self.form.invite = Some(Invite { address: self.form.address.clone(), ..invite });
            self.start_connect();
        } else {
            self.fill_in(invite);
            self.home.form = true;
        }
    }

    /// Put an invite into the form, for the user to look at.
    fn fill_in(&mut self, invite: Invite) {
        self.new_connection();
        self.take_in(invite);
    }

    /// Put an invite into the form, next to what else is in there.
    fn take_in(&mut self, invite: Invite) {
        self.form.address.clone_from(&invite.address);
        self.form.server.clone_from(&invite.name);
        if !invite.password.is_empty() {
            self.form.password.clone_from(&invite.password);
        }
        self.form.invite = Some(invite);
    }

    /// Our name everywhere from now on, except where a saved connection says otherwise.
    fn call_me(&mut self, name: &str) {
        self.home.me = name.trim().to_string();
        self.panels.settings.name.clone_from(&self.home.me);
        self.panels.settings.save();
    }

    /// The server we are on has told what it is called.
    fn server_is(&mut self, name: &str) {
        let name = invite::clean(name, MAX_SERVER_NAME_LEN);
        let Some(s) = self.session.as_mut().filter(|_| !name.is_empty()) else { return };
        match self.selected.and_then(|i| self.profiles.get_mut(i)) {
            Some(p) => {
                p.server = name;
                s.title = p.title().to_string();
                store::save(&self.profiles);
            }
            None if self.form.name.trim().is_empty() => s.title = name,
            None => {}
        }
    }

    /// Take care of a link once nothing is in its way. While we are on another server, `ui` asks.
    fn check_invite(&mut self) {
        self.invite = invite::take().or_else(|| self.invite.take());
        let Some(invite) = &self.invite else { return };
        if let Some(s) = &mut self.session {
            if invite.leads_to(&s.address) {
                if let Some(channel) = invite.channel.filter(|c| *c != s.my_channel()) {
                    s.join(channel);
                }
                self.invite = None;
            }
        } else if self.pending.is_none() && self.keys_ready {
            if let Some(invite) = self.invite.take() {
                self.follow(invite);
            }
        }
    }

    /// Get back to the last server, if it is time for that.
    fn check_return(&mut self) {
        let Some(r) = &mut self.returning else { return };
        if self.pending.is_some() || !self.keys_ready {
            return;
        }
        let wait = r.next.saturating_duration_since(Instant::now());
        if !wait.is_zero() {
            return self.ctx.request_repaint_after(wait);
        }
        r.tries += 1;
        r.next = Instant::now() + RETRY_AFTER;
        let id = r.id.clone();
        match self.profiles.iter().position(|p| p.id() == id) {
            Some(i) => {
                self.select(i);
                self.start_connect();
            }
            None => self.returning = None,
        }
    }

    /// The user leaves, and won't want to be brought back.
    fn leave(&mut self) {
        self.session = None;
        self.panels.sounds.detach();
        self.remember(None);
        self.ctx.request_repaint();
    }

    /// Save a password, or forget it if it is empty.
    fn keep(&mut self, id: String, password: String) {
        self.keys.set(id.clone(), password.clone());
        self.passwords.insert(id, password);
    }

    fn remember(&mut self, last: Option<String>) {
        if self.panels.settings.last != last {
            self.panels.settings.last = last;
            self.panels.settings.save();
        }
    }

    fn start_connect(&mut self) {
        let known = self.selected.map(|i| &self.profiles[i]);
        // Once it turns out to be of the other kind, it has another id.
        if let Some(p) = known.filter(|p| p.moved) {
            self.form.replaces.get_or_insert(p.id());
        }
        let mut f = self.form.clone();
        if f.nickname.trim().is_empty() {
            f.nickname.clone_from(&self.home.me);
        }
        f.server = self.known_as().to_string();
        let form = f.clone();
        // A saved connection knows what it is, as long as it is the same address.
        let saved = known.filter(|p| !p.moved && p.address.trim() == f.address.trim()).map(|p| p.kind);
        let (tx, rx) = channel();
        let (c1, c2) = (self.ctx.clone(), self.ctx.clone());
        thread::spawn(move || {
            let wake = move || wake_app(&c1);
            let (address, nickname) = (f.address.trim(), f.nickname.trim());
            // When neither answers, TeamSpeak's own search for the address gets a try.
            let r = match saved.unwrap_or_else(|| find_server(address).map_or(Kind::TeamSpeak, Kind::from)) {
                Kind::Dusk => Client::connect(address, nickname, &f.password, Some(f.account.as_str()).filter(|a| !a.is_empty()), wake),
                Kind::TeamSpeak => Client::connect_teamspeak(address, nickname, &f.password, wake),
            }
            .map_err(|e| format!("{e:#}"));
            let _ = tx.send(r);
            wake_app(&c2);
        });
        self.pending = Some((form, rx));
        self.error = None;
    }

    /// Save a connection, in the place of the one with the id `replaces` if there is one. Returns its id, under which
    /// the passwords are still to be kept.
    fn put(&mut self, p: Profile, replaces: Option<String>) -> String {
        let id = p.id();
        let replaced = replaces.filter(|was| *was != id);
        let at = |id: &String| self.profiles.iter().position(|q| q.id() == *id);
        match replaced.as_ref().and_then(at).or_else(|| at(&id)) {
            Some(i) => self.profiles[i] = p,
            None => self.profiles.push(p),
        }
        // It may have become the same as another one.
        let mut there = false;
        self.profiles.retain(|q| q.id() != id || !std::mem::replace(&mut there, true));
        for old in replaced.into_iter().flat_map(|was| [store::account_key(&was), was]) {
            self.passwords.remove(&old);
            self.keys.delete(old);
        }
        self.selected = self.profiles.iter().position(|q| q.id() == id);
        store::save(&self.profiles);
        id
    }

    /// Save what the form says about the selected connection, without going there.
    fn save_form(&mut self) {
        let Some(old) = self.selected.map(|i| self.profiles[i].clone()) else { return };
        let f = self.form.clone();
        let (address, nickname) = (f.address.trim(), Some(f.nickname.trim()).filter(|n| !n.is_empty()).unwrap_or(&self.home.me));
        let p = Profile {
            kind: old.kind,
            name: f.name.trim().into(),
            server: self.known_as().into(),
            address: address.into(),
            nickname: nickname.into(),
            moved: old.moved || address != old.address.trim(),
            face: f.face,
            // That is another server.
            picture: old.picture.clone().filter(|_| invite::same_address(address, &old.address)),
        };
        let was = old.id();
        let id = self.put(p, Some(was.clone()));
        if id != was && self.panels.settings.last.as_ref() == Some(&was) {
            self.remember(Some(id.clone()));
        }
        for (key, password) in [(store::account_key(&id), f.account), (id, f.password)] {
            // One that could not be read is empty here, and stays what it is.
            if self.passwords.get(&key).map_or("", String::as_str) != password {
                self.keep(key, password);
            }
        }
    }

    fn finish_connect(&mut self, f: Form, client: Client) {
        self.form = Form { invite: None, ..f.clone() };
        self.selected = None;
        self.returning = None;
        if self.home.me.is_empty() {
            self.call_me(&f.nickname);
        }
        self.home.arrived();
        self.server_faces.connected();
        let picture = self.profiles.iter().find(|p| invite::same_address(&p.address, &f.address)).and_then(|p| p.picture.clone());
        let mut last = None;
        let p = Profile { kind: client.kind.into(), name: f.name.trim().into(), server: f.server.clone(), address: f.address.trim().into(), nickname: f.nickname.trim().into(), moved: false, face: f.face.clone(), picture };
        let title = p.title().to_string();
        if f.save {
            let id = self.put(p, f.replaces);
            last = Some(id.clone());
            self.keep(store::account_key(&id), f.account);
            self.keep(id, f.password);
        }
        self.remember(last);
        self.panels.sounds.attach(&client, &self.panels.settings.keys);
        files::forget();
        self.panels.music.reset();
        self.panels.settings.apply_all(&client);
        let volumes = self.panels.settings.volumes.get(f.address.trim()).cloned().unwrap_or_default();
        let archive = client.welcome.server_uid.as_deref().map(|id| archive::Archive::open(id, self.panels.settings.save_chats));
        let mut session = Session::new(client, title, f.address.trim().to_string(), f.nickname.trim().to_string(), volumes, archive);
        // The address may have been changed after the link was opened.
        if let Some(channel) = f.invite.filter(|i| i.leads_to(&f.address)).and_then(|i| i.channel).filter(|c| *c != session.my_channel()) {
            session.join(channel);
        }
        self.session = Some(session);
    }

    fn drain_background(&mut self) {
        self.panels.sounds.poll();
        self.panels.music.poll();
        if let Some(token) = self.panels.music.save_token.take() {
            self.keys.set(music::KEY.into(), token);
        }
        while let Ok(m) = self.key_rx.try_recv() {
            match m {
                KeyMsg::Loaded(id, token) if id == music::KEY => self.panels.music.restore(token),
                KeyMsg::Loaded(id, pw) => {
                    if let Some(selected) = self.selected.map(|i| self.profiles[i].id()) {
                        let account = store::account_key(&selected) == id;
                        let field = if account { &mut self.form.account } else { &mut self.form.password };
                        if (account || selected == id) && field.is_empty() {
                            field.clone_from(&pw);
                        }
                    }
                    self.passwords.insert(id, pw);
                }
                KeyMsg::Ready => self.keys_ready = true,
                KeyMsg::Failed(e) => self.notice = Some(e),
            }
        }
        if let Some(r) = self.pending.as_ref().and_then(|(_, rx)| rx.try_recv().ok()) {
            let form = self.pending.take().map(|(form, _)| form).unwrap_or_default();
            match r {
                Ok(c) => self.finish_connect(form, c),
                Err(e) => {
                    if !login::may_pass(&e) || self.returning.as_ref().is_some_and(|r| r.tries >= RETRIES) {
                        self.returning = None;
                    }
                    self.home.failed(&e);
                    self.error = Some(e);
                }
            }
        }
        self.check_invite();
        self.check_return();
        self.updates.in_call(self.session.is_some() || self.pending.is_some());
        if std::mem::take(&mut self.panels.forget_chats) {
            if let Some(s) = &mut self.session {
                s.forget_chats();
            }
            archive::delete_all();
        }
        if let Some(s) = &mut self.session {
            if let Some(a) = &mut s.archive {
                a.saving = self.panels.settings.save_chats;
            }
            s.directions = self.panels.settings.directions;
            if !s.blocking.is_empty() {
                for (key, name, on) in std::mem::take(&mut s.blocking) {
                    self.panels.settings.block(&s.address, key, name, on);
                }
                self.panels.settings.save();
            }
            s.set_blocked(self.panels.settings.blocked.get(&s.address));
            s.pump();
            self.panels.avatar = s.place(&self.panels.settings);
            s.wear_avatar(&self.panels.settings);
            let replace = std::mem::take(&mut self.panels.replace);
            if s.give_avatar(&mut self.panels.settings, replace, &self.ctx) {
                self.panels.settings.save();
            }
            let news = std::mem::take(&mut s.news);
            if !self.watched {
                notify::notes(&news, &s.title, &self.panels.settings).into_iter().for_each(notify::show);
            }
            if let Some(reason) = s.disconnected.take() {
                self.error = Some(reason);
                // Where the reason is shown.
                self.panels.page = None;
                self.session = None;
                self.panels.sounds.detach();
            }
        }
        if let Some(name) = self.session.as_mut().and_then(|s| s.named.take()) {
            self.server_is(&name);
        }
        self.check_picture();
        if self.session.as_mut().is_some_and(|s| std::mem::take(&mut s.account_gone)) {
            self.form.account.clear();
            if let Some(id) = self.panels.settings.last.clone() {
                self.keep(store::account_key(&id), String::new());
            }
        }
        if let Some(secret) = self.session.as_mut().and_then(|s| s.new_secret.take()) {
            self.form.account.clone_from(&secret);
            // Unless this connection is not saved.
            let id = self.panels.settings.last.clone();
            if let Some(s) = &mut self.session {
                s.account.unsaved = id.is_none();
            }
            if let Some(id) = id {
                self.keep(store::account_key(&id), secret);
            }
        }
        #[cfg(target_os = "android")]
        android::in_call(self.session.as_ref().map(|s| s.title.as_str()));
    }
}

/// Have the news from a connection taken in soon.
fn wake_app(ctx: &egui::Context) {
    ctx.request_repaint();
    #[cfg(target_os = "android")]
    android::wake();
}

/// The app as the window sees it. Shared, because on Android another thread goes on while there is no
/// window.
struct Window {
    app: Arc<Mutex<App>>,
    #[cfg(not(target_os = "android"))]
    background: Background,
}

/// Going on without a window.
#[cfg(not(target_os = "android"))]
#[derive(Default)]
struct Background {
    tray: Option<tray::Tray>,
    hidden: bool,
    /// The computer started the app: get out of the way after this many more frames.
    hide_in: Option<u8>,
    quitting: bool,
}

#[cfg(not(target_os = "android"))]
impl Background {
    /// Wayland can't hide a window, only minimize it.
    fn can_hide() -> bool {
        !cfg!(target_os = "linux") || std::env::var_os("WAYLAND_DISPLAY").is_none_or(|d| d.is_empty())
    }

    fn hide(&mut self, ctx: &egui::Context) {
        if Self::can_hide() && self.tray.as_ref().is_some_and(tray::Tray::there) {
            self.hidden = true;
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
        } else {
            ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true));
        }
    }

    fn show(&mut self, ctx: &egui::Context) {
        self.hidden = false;
        for c in [egui::ViewportCommand::Visible(true), egui::ViewportCommand::Minimized(false), egui::ViewportCommand::Focus] {
            ctx.send_viewport_cmd(c);
        }
    }

    fn check(&mut self, ctx: &egui::Context, app: &mut App) {
        let muted = app.session.as_ref().map(|s| s.client.muted());
        if app.panels.settings.tray {
            let tip = app.session.as_ref().map_or_else(|| "DuskHope".to_string(), |s| format!("DuskHope · {}", s.title));
            let look = tray::Look::new(tip, muted);
            self.tray.get_or_insert_with(|| tray::Tray::new(ctx, look.clone())).show(look);
        } else {
            self.tray = None;
        }
        for click in tray::clicks() {
            match click {
                tray::Click::Open => self.show(ctx),
                tray::Click::Mute => {
                    if let (Some(s), Some(muted)) = (&app.session, muted) {
                        s.client.set_muted(!muted);
                        ctx.request_repaint();
                    }
                }
                tray::Click::Quit => {
                    self.quitting = true;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
            }
        }
        if !self.quitting && app.updates.state() == update::State::Installed {
            install::return_to_server(app.session.is_some());
            self.quitting = true;
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
        if let Some(frames) = self.hide_in {
            self.hide_in = frames.checked_sub(1);
            if self.hide_in.is_none() {
                self.hide(ctx);
            }
            ctx.request_repaint();
        }
        // Without its icon the window could not be found again.
        let lost = self.hidden && !self.tray.as_ref().is_some_and(tray::Tray::there);
        if instance::wanted() || lost {
            self.hide_in = None;
            self.show(ctx);
        }
        if ctx.input(|i| i.viewport().close_requested()) && !self.quitting && self.tray.as_ref().is_some_and(tray::Tray::there) {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.hide(ctx);
        }
    }
}

impl eframe::App for Window {
    /// Runs before every frame, and on its own while the window is hidden.
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        let mut app = self.app.lock().unwrap();
        app.watched = cfg!(target_os = "android") || ctx.input(|i| i.focused);
        app.drain_background();
        theme::follow(ctx, app.panels.settings.look);
        #[cfg(not(target_os = "android"))]
        self.background.check(ctx, &mut app);
    }

    fn raw_input_hook(&mut self, ctx: &egui::Context, raw_input: &mut egui::RawInput) {
        #[cfg(target_os = "android")]
        android::input(ctx, raw_input);
        mirror::before(ctx, raw_input);
    }

    fn output_hook(&mut self, ctx: &egui::Context, output: &mut egui::FullOutput) {
        mirror::after(ctx, output);
        #[cfg(target_os = "android")]
        android::output(ctx, output);
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.app.lock().unwrap().ui(ui);
    }
}

impl App {
    fn ui(&mut self, ui: &mut egui::Ui) {
        // As in every app on a Mac, and in many elsewhere.
        if self.panels.page.is_none() && ui.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::Comma)) {
            settings::open(ui.ctx(), &mut self.panels);
        }
        // Android's back button. The session first closes what is open.
        #[cfg(target_os = "android")]
        if ui.input(|i| i.key_pressed(egui::Key::BrowserBack)) {
            let went_back = match self.session.as_mut() {
                Some(s) => self.panels.back(s),
                None => self.panels.page.take().is_some(),
            };
            if !went_back {
                android::to_background();
            }
        }
        // The window reaches under the status bar and the keyboard; the app stays between them.
        #[cfg(target_os = "android")]
        let ui = &mut {
            ui.painter().rect_filled(ui.ctx().viewport_rect(), 0, theme::NIGHT.bg);
            ui.new_child(egui::UiBuilder::new().max_rect(ui.ctx().content_rect()))
        };
        match &mut self.session {
            Some(s) => {
                let to = self.invite.as_ref().map(|i| if i.name.is_empty() { i.address.clone() } else { i.name.clone() });
                let answer = to.and_then(|to| session_ui::ask_to_switch(ui.ctx(), &s.title, &to));
                #[cfg(not(target_os = "android"))]
                if self.panels.settings.overlay && see_through() && overlay::possible() {
                    overlay::show(ui.ctx(), s);
                }
                if session_ui::show(ui, s, &mut self.panels, &self.updates, &self.server_faces) || answer == Some(true) {
                    self.leave();
                } else if answer == Some(false) {
                    self.invite = None;
                }
            }
            None => self.login_ui(ui),
        }
        theme::focus_ring(ui.ctx());
    }
}

fn human(b: u64) -> String {
    const U: [&str; 4] = ["B", "KB", "MB", "GB"];
    let (mut v, mut i) = (b as f64, 0);
    while v >= 1024.0 && i < 3 {
        v /= 1024.0;
        i += 1;
    }
    if i == 0 { format!("{b} B") } else { format!("{v:.1} {}", U[i]) }
}

/// Whether windows may be transparent, which is decided when the app starts.
#[cfg(not(target_os = "android"))]
static SEE_THROUGH: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

#[cfg(not(target_os = "android"))]
fn see_through() -> bool {
    SEE_THROUGH.load(std::sync::atomic::Ordering::Relaxed)
}

/// Start the UI. Desktop `main` and Android `android_main` both come through here.
pub fn run(mut opts: eframe::NativeOptions) -> eframe::Result {
    report::start();
    #[cfg(not(target_os = "android"))]
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    #[cfg(not(target_os = "android"))]
    {
        let link = arguments.iter().find(|a| a.contains("://"));
        if instance::hand_over(link.map_or("", |l| l)) {
            return Ok(());
        }
        link.into_iter().for_each(|l| invite::opened(l));
    }
    report::keep();
    #[cfg(not(target_os = "android"))]
    if store::Settings::load().overlay && overlay::possible() {
        // Asked for only when needed: not every graphics driver does it well.
        opts.viewport = opts.viewport.with_transparent(true);
        SEE_THROUGH.store(true, std::sync::atomic::Ordering::Relaxed);
    }
    // On a Mac there is some room around every icon, or it looks larger than the others.
    #[cfg(target_os = "macos")]
    let icon = include_bytes!("../assets/icon-macos.png");
    #[cfg(not(target_os = "macos"))]
    let icon = include_bytes!("../assets/icon.png");
    let icon = eframe::icon_data::from_png_bytes(icon).unwrap_or_default();
    opts.viewport = opts.viewport.with_inner_size([1200.0, 700.0]).with_min_inner_size([760.0, 480.0]).with_title("DuskHope").with_app_id("VoiceTeam.DuskHope").with_icon(icon);
    let done = eframe::run_native(
        "DuskHope",
        opts,
        Box::new(|cc| {
            theme::apply(&cc.egui_ctx);
            #[cfg(target_os = "android")]
            let back = false;
            #[cfg(not(target_os = "android"))]
            let back = arguments.iter().any(|a| a == install::RETURN);
            let app = Arc::new(Mutex::new(App::new(&cc.egui_ctx, back)));
            #[cfg(target_os = "android")]
            {
                let app = app.clone();
                android::attach(&cc.egui_ctx, move || {
                    let mut app = app.lock().unwrap();
                    app.watched = false;
                    app.drain_background();
                });
            }
            #[cfg(not(target_os = "android"))]
            {
                desktop::register();
                instance::listen(cc.egui_ctx.clone());
            }
            Ok(Box::new(Window {
                app,
                #[cfg(not(target_os = "android"))]
                background: Background { hide_in: arguments.iter().any(|a| a == desktop::HIDDEN).then_some(2), ..Default::default() },
            }))
        }),
    );
    // After an update.
    #[cfg(not(target_os = "android"))]
    install::restart();
    done
}

pub fn desktop_options() -> eframe::NativeOptions {
    let mut opts = eframe::NativeOptions::default();
    #[cfg(not(target_os = "android"))]
    if let eframe::egui_wgpu::WgpuSetup::CreateNew(new) = &mut opts.wgpu_options.wgpu_setup {
        // It sets aside memory for a game otherwise.
        let usual = new.device_descriptor.clone();
        new.device_descriptor = Arc::new(move |adapter| eframe::wgpu::DeviceDescriptor { memory_hints: eframe::wgpu::MemoryHints::MemoryUsage, ..usual(adapter) });
    }
    opts
}

#[cfg(target_os = "android")]
mod android;
