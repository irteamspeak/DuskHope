mod bidi;
mod hotkeys;
mod key;
mod library;
mod login;
mod music;
mod notify;
mod session;
mod session_ui;
mod site;
mod site_sounds;
mod sounds;
mod store;
mod theme;

use std::{
    collections::HashMap,
    sync::{
        mpsc::{channel, Receiver},
        Arc, Mutex,
    },
    thread,
};

use duskhope_client_core::{find_server, Client};
use eframe::egui;
use session::Session;
use store::{Kind, KeyMsg, Profile};

#[derive(Clone)]
struct Form {
    name: String,
    address: String,
    nickname: String,
    password: String,
    save: bool,
}

impl Default for Form {
    fn default() -> Self {
        let empty = String::new;
        Self { name: empty(), address: empty(), nickname: empty(), password: empty(), save: true }
    }
}

struct App {
    profiles: Vec<Profile>,
    passwords: HashMap<String, String>,
    selected: Option<usize>,
    form: Form,
    /// The user pressed Connect with a required field still empty: show which.
    show_missing: bool,
    error: Option<String>,
    notice: Option<String>,
    /// The connection being made, and the form it was started with: the one on screen can change.
    pending: Option<(Form, Receiver<Result<Client, String>>)>,
    keys: store::Keychain,
    key_rx: Receiver<KeyMsg>,
    session: Option<Session>,
    panels: session_ui::Panels,
    /// The user is looking at the app, so there is nothing to notify them of.
    watched: bool,
}

impl App {
    fn new(ctx: &egui::Context) -> Self {
        let profiles = store::load();
        let (key_tx, key_rx) = channel();
        let keys = store::Keychain::new(key_tx, ctx.clone());
        keys.load(profiles.iter().map(Profile::id).chain([music::KEY.to_string()]).collect());
        let mut app = Self {
            profiles,
            passwords: HashMap::new(),
            selected: None,
            form: Form::default(),
            show_missing: false,
            error: None,
            notice: None,
            pending: None,
            keys,
            key_rx,
            session: None,
            panels: session_ui::Panels {
                dock: None,
                chat: false,
                sounds: sounds::Sounds::load(ctx.clone()),
                music: music::Music::new(ctx.clone()),
                settings: store::Settings::load(),
            },
            watched: true,
        };
        if !app.profiles.is_empty() {
            app.select(0);
        }
        app
    }

    fn select(&mut self, i: usize) {
        let p = self.profiles[i].clone();
        self.form = Form {
            password: self.passwords.get(&p.id()).cloned().unwrap_or_default(),
            name: p.name,
            address: p.address,
            nickname: p.nickname,
            save: true,
        };
        self.selected = Some(i);
        self.show_missing = false;
        self.error = None;
    }

    fn new_connection(&mut self) {
        // People usually keep their nickname from server to server.
        self.form = Form { nickname: std::mem::take(&mut self.form.nickname), ..Default::default() };
        self.selected = None;
        self.show_missing = false;
        self.error = None;
    }

    fn delete_profile(&mut self, i: usize) {
        let p = self.profiles.remove(i);
        self.keys.delete(p.id());
        self.passwords.remove(&p.id());
        store::save(&self.profiles);
        self.selected = None;
    }

    fn start_connect(&mut self, ctx: &egui::Context) {
        let f = self.form.clone();
        let form = f.clone();
        // A saved connection knows what it is, as long as it is the same address.
        let saved = self.selected.map(|i| &self.profiles[i]).filter(|p| p.address.trim() == f.address.trim()).map(|p| p.kind);
        let (tx, rx) = channel();
        let (c1, c2) = (ctx.clone(), ctx.clone());
        thread::spawn(move || {
            let wake = move || wake_app(&c1);
            let (address, nickname) = (f.address.trim(), f.nickname.trim());
            // When neither answers, TeamSpeak's own search for the address gets a try.
            let r = match saved.unwrap_or_else(|| find_server(address).map_or(Kind::TeamSpeak, Kind::from)) {
                Kind::Dusk => Client::connect(address, nickname, &f.password, wake),
                Kind::TeamSpeak => Client::connect_teamspeak(address, nickname, &f.password, wake),
            }
            .map_err(|e| format!("{e:#}"));
            let _ = tx.send(r);
            wake_app(&c2);
        });
        self.pending = Some((form, rx));
        self.error = None;
    }

    fn finish_connect(&mut self, f: Form, client: Client) {
        self.form = f.clone();
        self.selected = None;
        if f.save {
            let p = Profile { kind: client.kind.into(), name: f.name.trim().into(), address: f.address.trim().into(), nickname: f.nickname.trim().into() };
            let id = p.id();
            match self.profiles.iter().position(|q| q.id() == id) {
                Some(i) => self.profiles[i] = p,
                None => self.profiles.push(p),
            }
            self.selected = self.profiles.iter().position(|q| q.id() == id);
            store::save(&self.profiles);
            self.keys.set(id.clone(), f.password.clone());
            self.passwords.insert(id, f.password);
        }
        self.panels.sounds.attach(&client);
        self.panels.music.reset();
        let title = if f.name.trim().is_empty() { f.address.trim() } else { f.name.trim() };
        self.session = Some(Session::new(client, title.to_string(), f.address.trim().to_string(), f.nickname.trim().to_string()));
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
                    if self.selected.is_some_and(|i| self.profiles[i].id() == id) && self.form.password.is_empty() {
                        self.form.password = pw.clone();
                    }
                    self.passwords.insert(id, pw);
                }
                KeyMsg::Failed(e) => self.notice = Some(e),
            }
        }
        if let Some(r) = self.pending.as_ref().and_then(|(_, rx)| rx.try_recv().ok()) {
            let form = self.pending.take().map(|(form, _)| form).unwrap_or_default();
            match r {
                Ok(c) => self.finish_connect(form, c),
                Err(e) => self.error = Some(e),
            }
        }
        if let Some(s) = &mut self.session {
            s.pump();
            let news = std::mem::take(&mut s.news);
            if !self.watched {
                notify::notes(&news, &s.title, &self.panels.settings).into_iter().for_each(notify::show);
            }
            if let Some(reason) = s.disconnected.take() {
                self.error = Some(format!("Disconnected: {reason}"));
                self.session = None;
                self.panels.sounds.detach();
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
struct Window(Arc<Mutex<App>>);

impl eframe::App for Window {
    /// Runs before every frame, and on its own while the window is hidden.
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        let mut app = self.0.lock().unwrap();
        app.watched = if cfg!(target_os = "android") { true } else { ctx.input(|i| i.focused) };
        app.drain_background();
    }

    #[cfg(target_os = "android")]
    fn raw_input_hook(&mut self, ctx: &egui::Context, raw_input: &mut egui::RawInput) {
        android::input(ctx, raw_input);
    }

    #[cfg(target_os = "android")]
    fn output_hook(&mut self, ctx: &egui::Context, output: &mut egui::FullOutput) {
        android::output(ctx, output);
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.0.lock().unwrap().ui(ui);
    }
}

impl App {
    fn ui(&mut self, ui: &mut egui::Ui) {
        // Android's back button. The session first closes what is open.
        #[cfg(target_os = "android")]
        if ui.input(|i| i.key_pressed(egui::Key::BrowserBack)) && !(self.session.is_some() && self.panels.back()) {
            android::to_background();
        }
        // The window reaches under the status bar and the keyboard; the app stays between them.
        #[cfg(target_os = "android")]
        let ui = &mut {
            let color = if self.session.is_some() { theme::PANEL } else { theme::BG };
            ui.painter().rect_filled(ui.ctx().viewport_rect(), 0, color);
            ui.new_child(egui::UiBuilder::new().max_rect(ui.ctx().content_rect()))
        };
        match &mut self.session {
            Some(s) => {
                if session_ui::show(ui, s, &mut self.panels) {
                    self.session = None;
                    self.panels.sounds.detach();
                    ui.ctx().request_repaint();
                }
            }
            None => self.login_ui(ui),
        }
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

/// Start the UI. Desktop `main` and Android `android_main` both come through here.
pub fn run(mut opts: eframe::NativeOptions) -> eframe::Result {
    tracing_subscriber::fmt::init();
    let icon = eframe::icon_data::from_png_bytes(include_bytes!("../assets/icon.png")).unwrap_or_default();
    opts.viewport = opts.viewport.with_inner_size([1080.0, 700.0]).with_min_inner_size([760.0, 480.0]).with_title("DuskHope").with_icon(icon);
    eframe::run_native(
        "DuskHope",
        opts,
        Box::new(|cc| {
            theme::apply(&cc.egui_ctx);
            let app = Arc::new(Mutex::new(App::new(&cc.egui_ctx)));
            #[cfg(target_os = "android")]
            {
                let app = app.clone();
                android::attach(&cc.egui_ctx, move || {
                    let mut app = app.lock().unwrap();
                    app.watched = false;
                    app.drain_background();
                });
            }
            Ok(Box::new(Window(app)))
        }),
    )
}

pub fn desktop_options() -> eframe::NativeOptions {
    eframe::NativeOptions::default()
}

#[cfg(target_os = "android")]
mod android;

/// File pickers do not exist on Android yet (no `rfd` backend there), so the soundboard there has
/// only the VoiceTeam sounds.
pub(crate) const CAN_PICK_FILES: bool = cfg!(not(target_os = "android"));

#[cfg(not(target_os = "android"))]
pub(crate) fn pick_sounds() -> Option<Vec<std::path::PathBuf>> {
    rfd::FileDialog::new().add_filter("Audio", &duskhope_client_core::SOUND_EXTENSIONS).pick_files()
}
#[cfg(target_os = "android")]
pub(crate) fn pick_sounds() -> Option<Vec<std::path::PathBuf>> {
    None
}
#[cfg(not(target_os = "android"))]
pub(crate) fn pick_file() -> Option<std::path::PathBuf> {
    rfd::FileDialog::new().pick_file()
}
#[cfg(target_os = "android")]
pub(crate) fn pick_file() -> Option<std::path::PathBuf> {
    None
}
#[cfg(not(target_os = "android"))]
pub(crate) fn save_file(name: &str) -> Option<std::path::PathBuf> {
    rfd::FileDialog::new().set_file_name(name).save_file()
}
#[cfg(target_os = "android")]
pub(crate) fn save_file(_name: &str) -> Option<std::path::PathBuf> {
    None
}
