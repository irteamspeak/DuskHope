//! The music bot panel. The bot itself runs at VoiceTeam; the server's owner controls it from
//! here through the website, and so does everyone with the server's DJ role, without an account.
//! Everyone else can still use the bot's chat commands.

use std::{
    sync::mpsc::{channel, Receiver, Sender},
    thread,
    time::{Duration, Instant},
};

use duskhope_client_core::{ChannelId, Client};
use eframe::egui::{self, Align2, CornerRadius, Frame, Margin, Pos2, Rect, RichText, Sense, Ui};
use egui_phosphor::regular as icon;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::{
    i18n::{tr, trf},
    session_ui::dock_header,
    site::{same_server, Answer, Error, Link, Phase, Playback, Poll, Server, Site, Track},
    theme::{self, ACCENT, BG, CARD, CARD_HOVER, DANGER, GREEN, MUTED, SUBTLE, TEXT},
};

/// Our entry in the OS keychain.
pub const KEY: &str = "voiceteam-website";

enum Msg {
    Link(Result<Link, Error>),
    Linked(Result<Poll, Error>),
    Servers(Result<Vec<Server>, Error>),
    /// For the connection it was asked for (see `Music::visit`).
    Dj(u64, Result<(String, String), Error>),
    /// Numbered, so an answer that was overtaken by a newer action is dropped.
    State(u64, Result<Answer, Error>),
    Found(Result<Found, Error>),
}

#[derive(Deserialize)]
struct Found {
    tracks: Vec<Track>,
    error: Option<String>,
}

#[derive(PartialEq, Clone, Copy)]
enum Tab {
    Search,
    Queue,
}

pub struct Music {
    site: Site,
    token: Option<String>,
    /// Set when the token has to be stored (or cleared, when empty).
    pub save_token: Option<String>,
    link: Option<Link>,
    servers: Option<Vec<Server>>,
    /// Token and server id, while we have the DJ role.
    dj: Option<(String, String)>,
    /// The site did not agree that we are a DJ.
    dj_refused: bool,
    /// Counts connections.
    visit: u64,
    /// What the panel acts with this frame: token and server id, as the owner or as a DJ.
    using: Option<(String, String)>,
    state: Option<Playback>,
    state_at: Instant,
    /// Counts our actions; see `Msg::State`.
    turn: u64,
    busy: bool,
    polling: bool,
    next_poll: Instant,
    query: String,
    results: Option<Vec<Track>>,
    searching: bool,
    tab: Tab,
    error: Option<String>,
    options: bool,
    server_password: String,
    channel_password: String,
    tx: Sender<Msg>,
    rx: Receiver<Msg>,
    ctx: egui::Context,
}

/// Where the bot would play: what the session knows about our connection.
pub struct Here<'a> {
    pub client: &'a Client,
    pub address: &'a str,
    pub channel: ChannelId,
    pub channel_name: &'a str,
    pub names: &'a dyn Fn(ChannelId) -> String,
    /// The bot is in our channel, the only one whose chat it reads.
    pub bot_here: bool,
}

/// Whether this is the name of VoiceTeam's bot. A server adds a number when the name is taken.
pub fn is_bot(name: &str) -> bool {
    name.strip_prefix("VoiceTeam Music").is_some_and(|rest| rest.chars().all(|c| c.is_ascii_digit()))
}

fn explain(code: &str) -> String {
    match code {
        "missing" => tr("voiceteam.ir can't be controlled from this app yet."),
        "musicAccess" => tr("The bot is not available for this server."),
        "musicSlow" | "slow" => tr("Too many requests. Wait a few seconds and try again."),
        "musicInvalidLink" => tr("This link can't be played. Use a direct HTTPS link to an audio file."),
        "musicSource" | "source" => tr("Could not get the song. Try again, or pick another one."),
        "musicVoice" | "voice" => tr("The bot could not play in the channel. Check the passwords, free slots and talk permission."),
        "musicAudio" | "audio" => tr("This file could not be played. Pick another song."),
        "musicBusy" => tr("The bot is busy. Stop it first."),
        "musicServer" => tr("The TeamSpeak server does not answer voiceteam.ir. Try again in a few minutes, or restart the server there."),
        "djChannel" => tr("You can start the bot only in the channel you are in. Try again in a moment."),
        "djOnly" => tr("You need the DJ role on this server to use the bot."),
        "musicFull" => tr("The queue is full (20 songs)."),
        "musicEnded" => tr("Playback has changed in the meantime. Try again."),
        _ => tr("The music service did not answer. Try again in a moment."),
    }
    .into()
}

fn clock(secs: f64) -> String {
    let s = secs.max(0.0) as u64;
    format!("{}:{:02}", s / 60, s % 60)
}

/// The artist. For a direct link the site gives the host of the file instead, which is not shown.
fn byline(t: &Track) -> &str {
    if t.id == "direct" || t.id.contains("://") { "" } else { &t.artist }
}

/// The title and artist of a song, around the height `y`.
fn paint_song(ui: &Ui, at: Pos2, width: f32, title: (&str, egui::FontId), by: (&str, egui::FontId, egui::Color32), apart: f32) {
    let apart = if by.0.is_empty() { 0.0 } else { apart };
    theme::paint_line(ui, Pos2::new(at.x, at.y - apart), title.0, title.1, TEXT, width);
    theme::paint_line(ui, Pos2::new(at.x, at.y + apart), by.0, by.1, by.2, width);
}

impl Music {
    pub fn new(ctx: egui::Context) -> Self {
        let (tx, rx) = channel();
        let now = Instant::now();
        Self {
            site: Site::new(),
            token: None,
            save_token: None,
            link: None,
            servers: None,
            dj: None,
            dj_refused: false,
            visit: 0,
            using: None,
            state: None,
            state_at: now,
            turn: 0,
            busy: false,
            polling: false,
            next_poll: now,
            query: String::new(),
            results: None,
            searching: false,
            tab: Tab::Search,
            error: None,
            options: false,
            server_password: String::new(),
            channel_password: String::new(),
            tx,
            rx,
            ctx,
        }
    }

    /// The token from the keychain.
    pub fn restore(&mut self, token: String) {
        self.token = Some(token);
    }

    /// Forget what belonged to the previous connection.
    pub fn reset(&mut self) {
        self.turn += 1;
        self.state = None;
        self.visit += 1;
        self.dj = None;
        self.dj_refused = false;
        self.using = None;
        self.servers = None; // looked up again: it may have been bought or started since
        self.busy = false;
        self.polling = false;
        self.results = None;
        self.error = None;
        self.next_poll = Instant::now();
        self.server_password.clear();
        self.channel_password.clear();
    }

    fn run(&self, job: impl FnOnce(&Site) -> Msg + Send + 'static) {
        let (site, tx, ctx) = (self.site.clone(), self.tx.clone(), self.ctx.clone());
        thread::spawn(move || {
            let _ = tx.send(job(&site));
            ctx.request_repaint();
        });
    }

    /// Whether we act as a DJ rather than as the server's owner.
    fn as_dj(&self) -> bool {
        self.dj.is_some() && self.using == self.dj
    }

    fn fail(&mut self, e: Error) {
        if self.as_dj() {
            match &e {
                // Expired: get another one, silently.
                Error::SignedOut => {
                    self.dj = None;
                    self.next_poll = Instant::now();
                    return;
                }
                Error::Code(c) if c == "djOnly" => {
                    self.dj = None;
                    self.dj_refused = true;
                    self.state = None;
                    return; // the panel explains it
                }
                _ => {}
            }
        }
        self.error = match e {
            Error::SignedOut => {
                self.forget();
                Some(tr("You were signed out. Sign in again.").into())
            }
            Error::Code(c) => {
                tracing::warn!("the site refused a music request: {c}");
                Some(explain(&c))
            }
            Error::Network => Some(tr("Could not reach voiceteam.ir. Check your internet connection.").into()),
        };
    }

    fn forget(&mut self) {
        self.token = None;
        self.save_token = Some(String::new());
        self.reset();
    }

    pub fn poll(&mut self) {
        let msgs: Vec<Msg> = self.rx.try_iter().collect();
        for m in msgs {
            match m {
                Msg::Link(Ok(link)) => {
                    self.busy = false;
                    self.ctx.open_url(egui::OpenUrl::new_tab(self.site.page(&link)));
                    self.link = Some(link);
                    self.next_poll = Instant::now() + Duration::from_secs(3);
                }
                Msg::Linked(Ok(Poll::Token(t))) => {
                    self.polling = false;
                    self.link = None;
                    self.save_token = Some(t.clone());
                    self.token = Some(t);
                    self.next_poll = Instant::now();
                }
                Msg::Linked(Ok(Poll::Expired)) => {
                    self.polling = false;
                    if self.link.take().is_some() {
                        self.error = Some(tr("The code has expired. Sign in again.").into());
                    }
                }
                // A hiccup while waiting is no reason to start over.
                Msg::Linked(_) => self.polling = false,
                Msg::Servers(Ok(all)) => {
                    self.polling = false;
                    self.servers = Some(all);
                    self.next_poll = Instant::now();
                }
                Msg::Dj(visit, _) if visit != self.visit => {}
                Msg::Dj(_, res) => {
                    self.polling = false;
                    self.dj_refused = matches!(&res, Err(Error::Code(c)) if c == "djOnly");
                    self.next_poll = Instant::now() + Duration::from_secs(if res.is_ok() { 0 } else { 15 });
                    match res {
                        Ok(grant) => self.dj = Some(grant),
                        Err(_) if self.dj_refused => {} // the panel says so
                        Err(e) => self.fail(e),
                    }
                }
                Msg::State(turn, _) if turn != self.turn => {}
                Msg::State(_, Ok(a)) => {
                    self.polling = false;
                    self.busy = false;
                    if let Some(e) = &a.error {
                        tracing::warn!("the site refused the music bot: {e}");
                        self.error = Some(explain(e));
                    }
                    let had_failed = self.state.as_ref().is_some_and(|s| s.phase == Phase::Failed);
                    if let Some(s) = a.state.as_ref().filter(|s| s.phase == Phase::Failed && !had_failed) {
                        tracing::warn!("the music bot stopped: {}", s.error.as_deref().unwrap_or("no reason given"));
                    }
                    if a.state.is_some() || a.error.is_none() {
                        self.state = a.state;
                        self.state_at = Instant::now();
                    }
                }
                Msg::Found(Ok(f)) => {
                    self.searching = false;
                    self.error = f.error.as_deref().map(explain);
                    self.results = Some(f.tracks);
                }
                Msg::Link(Err(e)) | Msg::Servers(Err(e)) | Msg::State(_, Err(e)) | Msg::Found(Err(e)) => {
                    (self.busy, self.polling, self.searching) = (false, false, false);
                    self.next_poll = Instant::now() + Duration::from_secs(10);
                    self.fail(e);
                }
            }
        }
    }

    /// Keep what is on screen current. Runs only while the panel is open.
    fn refresh(&mut self, here: &Here) {
        let now = Instant::now();
        if self.polling || self.busy {
            return; // the answer wakes us
        }
        // egui wakes up to a frame early; without the slack we would redraw until the exact time.
        if now + Duration::from_millis(30) < self.next_poll {
            self.ctx.request_repaint_after(self.next_poll - now);
            return;
        }
        let every = match (&self.link, &self.token) {
            (Some(link), _) => {
                let link = link.clone();
                self.run(move |s| Msg::Linked(s.poll_link(&link)));
                3
            }
            _ if self.using.is_some() => {
                let ((token, id), turn) = (self.using.clone().unwrap_or_default(), self.turn);
                self.run(move |s| Msg::State(turn, s.music(&token, json!({ "action": "state", "server": id }))));
                if self.active().is_some() { 2 } else { 10 }
            }
            (None, Some(token)) if self.servers.is_none() => {
                let token = token.clone();
                self.run(move |s| Msg::Servers(s.servers(&token)));
                10
            }
            _ if here.client.is_dj() => {
                let (address, visit) = (here.address.to_string(), self.visit);
                self.run(move |s| Msg::Dj(visit, s.dj(&address)));
                15
            }
            _ => return,
        };
        self.polling = true;
        self.next_poll = now + Duration::from_secs(every);
    }

    /// The running session, if any. A failed one can be replaced.
    fn active(&self) -> Option<&Playback> {
        self.state.as_ref().filter(|s| s.phase != Phase::Failed)
    }

    fn act(&mut self, body: Value) {
        let Some((token, _)) = self.using.clone() else { return };
        self.turn += 1;
        let turn = self.turn;
        self.busy = true;
        self.polling = false;
        self.error = None;
        self.next_poll = Instant::now() + Duration::from_secs(1);
        self.run(move |s| Msg::State(turn, s.music(&token, body)));
    }

    fn control(&mut self, server: &str, command: Value) {
        let Some(s) = self.active() else { return };
        let mut control = command;
        control["id"] = json!(s.id);
        self.act(json!({ "action": "state", "server": server, "control": control }));
    }

    fn start(&mut self, server: &str, channel: ChannelId, track: Option<&Track>) {
        let known = track.filter(|t| t.seconds > 0.0);
        let mut input = json!({
            "channelId": channel.to_string(), "trackId": track.map(|t| &t.id), "chat": true,
            "serverPassword": self.server_password, "channelPassword": self.channel_password,
        });
        if let Some(t) = known {
            input["match"] = json!({ "title": t.title, "artist": t.artist, "seconds": t.seconds });
        }
        self.act(json!({ "action": "play", "server": server, "input": input }));
    }

    fn search(&mut self, server: &str) {
        let (Some((token, _)), false) = (self.using.clone(), self.searching || self.query.trim().is_empty()) else { return };
        self.searching = true;
        self.error = None;
        let body = json!({ "action": "search", "server": server, "query": self.query.trim() });
        self.run(move |s| Msg::Found(s.music(&token, body)));
    }

    /// Draw the panel. Returns true to close it.
    pub fn ui(&mut self, ui: &mut Ui, here: &Here) -> bool {
        let mine = self.servers.as_ref().and_then(|all| all.iter().find(|s| same_server(s, here.address))).cloned();
        let owner = mine.as_ref().filter(|s| s.premium && s.running).and_then(|s| Some((self.token.clone()?, s.id.clone())));
        if !here.client.is_dj() {
            self.dj = None;
            self.dj_refused = false;
        }
        let using = owner.or_else(|| self.dj.clone());
        if using != self.using {
            self.using = using;
            self.turn += 1; // answers to the previous one no longer count
            (self.busy, self.polling, self.searching) = (false, false, false);
            self.next_poll = Instant::now();
        }
        self.refresh(here);

        let (mut close, mut sign_out) = (false, false);
        dock_header(ui, tr("Music bot"), |ui| {
            close = theme::icon_button(ui, icon::X, tr("Close"), MUTED).clicked();
            if self.token.is_some() {
                sign_out = theme::icon_button(ui, icon::SIGN_OUT, tr("Sign out of voiceteam.ir"), MUTED).clicked();
            }
        });
        if sign_out {
            if let Some(t) = self.token.clone() {
                let site = self.site.clone();
                thread::spawn(move || site.sign_out(&t));
            }
            self.forget();
        }
        Frame::new().inner_margin(Margin::symmetric(14, 0)).show(ui, |ui| {
            if let Some(e) = self.error.clone() {
                if theme::notice(ui, icon::WARNING, &e, DANGER).interact(Sense::click()).on_hover_text(tr("Click to dismiss")).clicked() {
                    self.error = None;
                }
            }
            if self.link.is_some() {
                self.linking(ui);
            } else if let Some((_, id)) = self.using.clone() {
                self.player(ui, &id, here);
            } else if (self.token.is_some() && self.servers.is_none()) || (here.client.is_dj() && !self.dj_refused && self.error.is_none()) {
                ui.vertical_centered(|ui| {
                    ui.add_space(40.0);
                    ui.spinner();
                });
            } else {
                let text = match &mine {
                    Some(s) if !s.premium => trf("Music needs the Premium plan on “{}”.", &[&s.name]),
                    Some(s) => trf("Start “{}” on voiceteam.ir first.", &[&s.name]),
                    None if self.dj_refused => tr("Your DJ role could not be confirmed. Music needs a VoiceTeam server with the Premium plan.").into(),
                    None => tr("To play songs, ask an admin for the DJ role.").into(),
                };
                paragraph(ui, &text);
                if self.token.is_none() {
                    self.welcome(ui);
                }
                if here.bot_here {
                    self.remote(ui, here.client);
                }
            }
        });
        close
    }

    fn welcome(&mut self, ui: &mut Ui) {
        ui.add_space(10.0);
        theme::section(ui, tr("Is this your server?"));
        let text = if self.busy { tr("Opening the browser…") } else { tr("Sign in with the browser") };
        if theme::primary_button(ui, text, egui::vec2(ui.available_width(), 38.0), !self.busy).clicked() {
            self.busy = true;
            self.error = None;
            self.run(|s| Msg::Link(s.link()));
        }
    }

    fn linking(&mut self, ui: &mut Ui) {
        let Some(link) = self.link.clone() else { return };
        paragraph(ui, tr("Approve it in the browser if the code is the same:"));
        let (r, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 64.0), Sense::hover());
        ui.painter().rect_filled(r, CornerRadius::same(10), CARD);
        ui.painter().text(r.center(), Align2::CENTER_CENTER, &link.code, theme::semibold(26.0), TEXT);
        ui.horizontal(|ui| {
            if ui.button(tr("Open the page again")).clicked() {
                ui.ctx().open_url(egui::OpenUrl::new_tab(self.site.page(&link)));
            }
            if ui.button(tr("Cancel")).clicked() {
                self.link = None;
            }
        });
    }

    /// Chat commands, for people who do not own the server.
    fn remote(&mut self, ui: &mut Ui, client: &Client) {
        ui.add_space(14.0);
        theme::section(ui, tr("Or use chat commands"));
        paragraph(ui, tr("Everyone sees these messages."));
        let r = theme::icon_field(ui, icon::MUSIC_NOTES, &mut self.query, tr("Song, artist or link"), false);
        let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        ui.horizontal(|ui| {
            let send = ui.button(theme::with_icon(icon::PLAY, tr("Request"), 13.5, TEXT)).clicked() || enter;
            if send && !self.query.trim().is_empty() {
                client.send_chat(format!("!play {}", self.query.trim()));
                self.query.clear();
            }
            for (i, tip, cmd) in [
                (icon::PAUSE, tr("Pause"), "!pause"),
                (icon::PLAY_PAUSE, tr("Resume"), "!resume"),
                (icon::SKIP_FORWARD, tr("Next song"), "!next"),
                (icon::STOP, tr("Stop and clear the queue"), "!stop"),
                (icon::QUEUE, tr("Show the queue"), "!queue"),
            ] {
                if theme::icon_button(ui, i, tip, SUBTLE).clicked() {
                    client.send_chat(cmd.into());
                }
            }
        });
    }

    fn player(&mut self, ui: &mut Ui, server: &str, here: &Here) {
        self.now_playing(ui, server, here);
        ui.add_space(2.0);
        let r = theme::icon_field(ui, icon::MAGNIFYING_GLASS, &mut self.query, tr("Song, artist or link"), false);
        if r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
            self.tab = Tab::Search;
            self.search(server);
        }
        let queue = self.active().map(|s| s.queue.clone()).unwrap_or_default();
        let up_next = trf("Up next ({})", &[&queue.len().to_string()]);
        theme::segmented(ui, &mut self.tab, &[(Tab::Search, tr("Results")), (Tab::Queue, &up_next)]);
        let hint = |ui: &mut Ui, text: &str| {
            ui.add_space(18.0);
            ui.vertical_centered(|ui| ui.label(RichText::new(text).size(13.0).color(MUTED)));
        };
        let on = self.active().is_some();
        let mut pick = None;
        let mut remove = None;
        egui::ScrollArea::vertical().id_salt(self.tab == Tab::Queue).auto_shrink([false, false]).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            match self.tab {
                Tab::Search if self.searching => {
                    ui.add_space(18.0);
                    ui.vertical_centered(|ui| ui.spinner());
                }
                Tab::Search => match &self.results {
                    None => hint(ui, tr("Type a song and press Enter")),
                    Some(r) if r.is_empty() => hint(ui, tr("Nothing found. Try another name.")),
                    Some(r) => {
                        for t in r {
                            let (i, tip) = if on { (icon::PLUS, tr("Add to the queue")) } else { (icon::PLAY, tr("Play now")) };
                            if track_row(ui, t, i, tip, !self.busy) {
                                pick = Some(t.clone());
                            }
                        }
                    }
                },
                Tab::Queue if queue.is_empty() => hint(ui, if on { tr("The queue is empty") } else { tr("Start a song first, then add more") }),
                Tab::Queue => {
                    for q in &queue {
                        if track_row(ui, &q.track, icon::X, tr("Remove from the queue"), !self.busy) {
                            remove = Some(q.key.clone());
                        }
                    }
                }
            }
            ui.add_space(8.0);
        });
        if let Some(t) = pick {
            if on {
                self.control(server, json!({ "command": "add", "track": t }));
            } else {
                self.start(server, here.channel, Some(&t));
            }
        }
        if let Some(key) = remove {
            self.control(server, json!({ "command": "remove", "key": key }));
        }
    }

    fn now_playing(&mut self, ui: &mut Ui, server: &str, here: &Here) {
        let failed = self.state.as_ref().filter(|s| s.phase == Phase::Failed).map(|s| explain(s.error.as_deref().unwrap_or_default()));
        let state = self.active().cloned();
        let mut command = None;
        Frame::new().fill(CARD).corner_radius(CornerRadius::same(12)).inner_margin(12.0).show(ui, |ui| {
            ui.set_width(ui.available_width());
            let Some(s) = &state else {
                self.idle(ui, server, here, failed);
                return;
            };
            let (dot, status) = match s.phase {
                Phase::Playing => (GREEN, "Playing in {}"),
                Phase::Paused => (MUTED, "Paused in {}"),
                Phase::Idle => (GREEN, "Waiting in {}"),
                _ => (theme::AMBER, "Getting ready in {}"),
            };
            let channel = s.channel_id.parse().map(here.names).unwrap_or_default();
            let (r, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 16.0), Sense::hover());
            ui.painter().circle_filled(Pos2::new(r.left() + 4.0, r.center().y), 3.5, dot);
            theme::paint_line(ui, Pos2::new(r.left() + 14.0, r.center().y), &trf(status, &[&channel]), theme::regular(12.0), MUTED, r.width() - 14.0);

            let (r, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 40.0), Sense::hover());
            let (title, by) = match &s.track {
                Some(t) => (t.title.as_str(), byline(t)),
                None if s.phase == Phase::Idle => (tr("Ready"), tr("Pick a song below")),
                None => (tr("Starting…"), ""),
            };
            let at = Pos2::new(r.left(), r.top() + 21.0);
            paint_song(ui, at, r.width(), (title, theme::semibold(15.0)), (by, theme::regular(12.5), SUBTLE), 10.0);

            if let Some(t) = &s.track {
                let mut at = s.elapsed;
                if s.phase == Phase::Playing {
                    at += self.state_at.elapsed().as_secs_f64();
                    // Redraw when the clock shows the next second, no more often.
                    ui.ctx().request_repaint_after(Duration::from_secs_f64(1.05 - at.max(0.0).fract()));
                }
                let (r, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 16.0), Sense::hover());
                let p = ui.painter();
                if t.seconds > 0.0 {
                    let at = at.min(t.seconds);
                    p.text(r.left_center(), Align2::LEFT_CENTER, clock(at), theme::regular(11.5), MUTED);
                    p.text(r.right_center(), Align2::RIGHT_CENTER, clock(t.seconds), theme::regular(11.5), MUTED);
                    let bar = Rect::from_center_size(r.center(), egui::vec2(r.width() - 80.0, 4.0));
                    p.rect_filled(bar, CornerRadius::same(2), BG);
                    p.rect_filled(bar.with_max_x(bar.left() + bar.width() * (at / t.seconds) as f32), CornerRadius::same(2), ACCENT);
                } else {
                    p.text(r.left_center(), Align2::LEFT_CENTER, clock(at), theme::regular(11.5), MUTED);
                }
            }
            ui.horizontal(|ui| {
                match s.phase {
                    Phase::Playing if theme::icon_button(ui, icon::PAUSE, tr("Pause"), TEXT).clicked() => command = Some(json!({ "command": "pause" })),
                    Phase::Paused if theme::icon_button(ui, icon::PLAY, tr("Resume"), TEXT).clicked() => command = Some(json!({ "command": "resume" })),
                    _ => {}
                }
                if s.track.is_some() && !s.queue.is_empty() && theme::icon_button(ui, icon::SKIP_FORWARD, tr("Next song"), TEXT).clicked() {
                    command = Some(json!({ "command": "next", "sequence": s.sequence.unwrap_or(0) }));
                }
                if self.busy {
                    ui.spinner();
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if theme::icon_button(ui, icon::STOP, tr("Stop, and take the bot out of the channel"), DANGER).clicked() {
                        command = Some(json!({ "command": "stop" }));
                    }
                    if s.chat {
                        ui.label(RichText::new(icon::CHAT_CIRCLE).font(theme::icons(16.0)).color(MUTED)).on_hover_text(tr("Everyone here can use chat commands, like !help"));
                    }
                });
            });
        });
        if let Some(c) = command {
            self.control(server, c);
        }
    }

    /// The card while the bot is off.
    fn idle(&mut self, ui: &mut Ui, server: &str, here: &Here, failed: Option<String>) {
        if let Some(f) = failed {
            theme::notice(ui, icon::WARNING, &f, DANGER);
        }
        let (r, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 38.0), Sense::hover());
        theme::paint_line(ui, Pos2::new(r.left(), r.top() + 10.0), tr("The bot is off"), theme::semibold(15.0), TEXT, r.width());
        theme::paint_line(ui, Pos2::new(r.left(), r.top() + 29.0), &trf("Everyone in {} can use it", &[here.channel_name]), theme::regular(12.5), SUBTLE, r.width());
        // Boxes and fields have the card's own color by default.
        ui.visuals_mut().widgets.inactive.bg_fill = BG;
        ui.visuals_mut().widgets.hovered.bg_fill = BG;
        ui.visuals_mut().widgets.inactive.weak_bg_fill = BG;
        theme::checkbox(ui, &mut self.options, RichText::new(tr("Server or channel has a password")).size(13.0).color(SUBTLE));
        if self.options {
            theme::icon_field(ui, icon::LOCK_SIMPLE, &mut self.server_password, tr("Server password"), true);
            theme::icon_field(ui, icon::LOCK_SIMPLE, &mut self.channel_password, tr("Channel password"), true);
        }
        let text = if self.busy { tr("Starting…") } else { tr("Add the music bot") };
        if theme::primary_button(ui, text, egui::vec2(ui.available_width(), 36.0), !self.busy).clicked() {
            self.start(server, here.channel, None);
        }
    }
}

fn paragraph(ui: &mut Ui, text: &str) {
    ui.add(egui::Label::new(RichText::new(text).size(13.0).color(SUBTLE)).wrap());
}

/// A song. Returns true when clicked.
fn track_row(ui: &mut Ui, t: &Track, action: &str, tip: &str, enabled: bool) -> bool {
    let (r, resp) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 46.0), if enabled { Sense::click() } else { Sense::hover() });
    if !ui.is_rect_visible(r) {
        return false;
    }
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, format!("{tip}: {}", t.title)));
    if resp.hovered() {
        ui.painter().rect_filled(r, CornerRadius::same(8), CARD_HOVER);
    }
    let mut right = r.right() - 8.0;
    if resp.hovered() {
        ui.painter().text(Pos2::new(right - 8.0, r.center().y), Align2::CENTER_CENTER, action, theme::icons(17.0), TEXT);
        right -= 26.0;
    } else if t.seconds > 0.0 {
        ui.painter().text(Pos2::new(right, r.center().y), Align2::RIGHT_CENTER, clock(t.seconds), theme::regular(12.0), MUTED);
        right -= 40.0;
    }
    let x = r.left() + 8.0;
    let at = Pos2::new(x, r.center().y);
    paint_song(ui, at, right - x, (&t.title, theme::regular(13.5)), (byline(t), theme::regular(12.0), MUTED), 9.0);
    resp.on_hover_text(tip).clicked()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shows_the_artist_but_not_where_a_song_is_from() {
        let by = |id: &str, artist: &str| byline(&Track { id: id.into(), title: "T".into(), artist: artist.into(), seconds: 0.0 }).to_string();
        assert_eq!(by("mehr:1", "Chaartaar"), "Chaartaar");
        assert_eq!(by("musicdel:1", ""), "");
        assert_eq!(by("direct", "files.example.com"), "");
        assert_eq!(by("https://files.example.com/a.mp3", "files.example.com"), "");
    }

    #[test]
    fn knows_the_bot() {
        assert!(is_bot("VoiceTeam Music") && is_bot("VoiceTeam Music1"));
        assert!(!is_bot("VoiceTeam Music fan") && !is_bot("sara"));
    }
}
