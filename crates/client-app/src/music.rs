//! The music bot panel. The bot itself runs at VoiceTeam; the server's owner controls it from
//! here through the website, and so does everyone with the server's DJ role, without an account.
//! Everyone else can still use the bot's chat commands.

use std::{
    collections::VecDeque,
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
    site::{same_server, Answer, Error, Link, Phase, Playback, Poll, Queued, Server, Site, Track},
    theme::{self, base},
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

/// Puts the song with this key in front of another one, or at the end.
#[derive(Clone, PartialEq, Debug)]
struct Move {
    key: String,
    before: Option<String>,
}

impl Move {
    /// The one that brings the song at `from` to the place `to`.
    fn new(queue: &[Queued], from: usize, to: usize) -> Self {
        let before = queue.get(if to > from { to + 1 } else { to });
        Self { key: queue[from].key.clone(), before: before.map(|q| q.key.clone()) }
    }

    /// Nothing happens when one of the two is gone: it may be playing by now.
    fn apply(&self, queue: &mut Vec<Queued>) {
        let at = |queue: &[Queued], key: &str| queue.iter().position(|q| q.key == key);
        let Some(from) = at(queue, &self.key).filter(|_| self.before.as_ref().is_none_or(|b| at(queue, b).is_some())) else { return };
        let song = queue.remove(from);
        let to = self.before.as_ref().and_then(|b| at(queue, b)).unwrap_or(queue.len());
        queue.insert(to, song);
    }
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
    /// The song that is being dragged, and which place in the queue it would get.
    drag: Held,
    /// Moves that still have to be sent, one after the other. On screen they are done already.
    moves: VecDeque<Move>,
    sent_move: Option<Move>,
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

/// Chat commands for VoiceTeam's bot, for whoever can't control it otherwise.
pub fn remote(ui: &mut Ui, query: &mut String, client: &Client) {
    ui.add_space(14.0);
    theme::section(ui, tr("Or use chat commands"));
    let r = theme::icon_field(ui, icon::MUSIC_NOTES, query, tr("Song, artist or link"), false);
    let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
    ui.horizontal(|ui| {
        let send = ui.button(theme::with_icon(icon::PLAY, tr("Request"), 13.5, base().text)).clicked() || enter;
        if send && !query.trim().is_empty() {
            client.send_chat(format!("!play {}", query.trim()));
            query.clear();
        }
        for (i, tip, cmd) in [
            (icon::PAUSE, tr("Pause"), "!pause"),
            (icon::PLAY_PAUSE, tr("Resume"), "!resume"),
            (icon::SKIP_FORWARD, tr("Next song"), "!next"),
            (icon::STOP, tr("Stop and clear the queue"), "!stop"),
            (icon::QUEUE, tr("Show the queue"), "!queue"),
        ] {
            if theme::icon_button(ui, i, tip, base().subtle).clicked() {
                client.send_chat(cmd.into());
            }
        }
    });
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
        "musicServer" => tr("The server does not answer voiceteam.ir. Try again in a few minutes, or restart it there."),
        "djChannel" => tr("You can start the bot only in the channel you are in. Try again in a moment."),
        "djOnly" => tr("You need the DJ role on this server to use the bot."),
        "musicFull" => tr("The queue is full."),
        "musicEnded" => tr("Playback has changed in the meantime. Try again."),
        _ => tr("The music service did not answer. Try again in a moment."),
    }
    .into()
}

pub fn clock(secs: f64) -> String {
    let s = secs.max(0.0) as u64;
    format!("{}:{:02}", s / 60, s % 60)
}

/// The artist. For a direct link the site gives the host of the file instead, which is not shown.
fn byline(t: &Track) -> &str {
    if t.id == "direct" || t.id.contains("://") { "" } else { &t.artist }
}

/// The title and artist of a song, around the height `y`.
pub fn paint_song(ui: &Ui, at: Pos2, width: f32, title: (&str, egui::FontId), by: (&str, egui::FontId, egui::Color32), apart: f32) {
    let apart = if by.0.is_empty() { 0.0 } else { apart };
    theme::paint_line(ui, Pos2::new(at.x, at.y - apart), title.0, title.1, base().text, width);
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
            drag: None,
            moves: VecDeque::new(),
            sent_move: None,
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
        self.drag = None;
        self.moves.clear();
        self.sent_move = None;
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
                    let sent = self.sent_move.take();
                    if a.state.is_some() || a.error.is_none() {
                        self.state = a.state;
                        if let Some(s) = &mut self.state {
                            // A site from before this command answers as if nothing had been asked.
                            let mut wanted = s.queue.clone();
                            sent.iter().for_each(|m| m.apply(&mut wanted));
                            if a.error.is_none() && wanted.iter().zip(&s.queue).any(|(w, q)| w.key != q.key) {
                                self.moves.clear();
                                self.error = Some(tr("voiceteam.ir can't move songs in the queue yet.").into());
                            }
                            self.moves.iter().for_each(|m| m.apply(&mut s.queue));
                        }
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
                    // The queue on screen may be ahead of the real one.
                    let moved = self.sent_move.take().is_some();
                    self.moves.clear();
                    self.next_poll = Instant::now() + Duration::from_secs(if moved { 2 } else { 10 });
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

    /// Finds out how we may control the bot here, and keeps what is on screen current. Returns the server, if it is ours.
    fn settle(&mut self, here: &Here) -> Option<Server> {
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
        mine
    }

    /// On DuskHope servers, where DJs have a panel of their own: whether this one is for us, as the server's owner.
    pub fn ready(&mut self, here: &Here) -> bool {
        self.settle(here);
        self.link.is_some() || self.using.is_some()
    }

    pub fn signed_in(&self) -> bool {
        self.token.is_some()
    }

    pub fn sign_out(&mut self) {
        if let Some(t) = self.token.clone() {
            let site = self.site.clone();
            thread::spawn(move || site.sign_out(&t));
        }
        self.forget();
    }

    /// The way to it. Returns false if we are signed in, and this server is not ours.
    pub fn sign_in(&mut self, ui: &mut Ui) -> bool {
        self.problem(ui);
        if self.token.is_none() {
            self.welcome(ui);
        }
        self.token.is_none() || self.servers.is_none()
    }

    fn problem(&mut self, ui: &mut Ui) {
        if let Some(e) = self.error.clone() {
            if theme::notice(ui, icon::WARNING, &e, base().danger).interact(Sense::click()).on_hover_text(tr("Click to dismiss")).clicked() {
                self.error = None;
            }
        }
    }

    /// Draw the panel. Returns true to close it.
    pub fn ui(&mut self, ui: &mut Ui, here: &Here) -> bool {
        let mine = self.settle(here);
        let (mut close, mut sign_out) = (false, false);
        dock_header(ui, tr("Music bot"), |ui| {
            close = theme::icon_button(ui, icon::X, tr("Close"), base().muted).clicked();
            if self.token.is_some() {
                sign_out = theme::icon_button(ui, icon::SIGN_OUT, tr("Sign out of voiceteam.ir"), base().muted).clicked();
            }
        });
        if sign_out {
            self.sign_out();
        }
        Frame::new().inner_margin(Margin::symmetric(14, 0)).show(ui, |ui| {
            self.problem(ui);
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
                    None if self.dj_refused => tr("Music needs a VoiceTeam server with the Premium plan.").into(),
                    None => tr("To play songs, ask an admin for the DJ role.").into(),
                };
                paragraph(ui, &text);
                if self.token.is_none() {
                    self.welcome(ui);
                }
                if here.bot_here {
                    remote(ui, &mut self.query, here.client);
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
        ui.painter().rect_filled(r, CornerRadius::same(theme::ROUND), base().card);
        ui.painter().text(r.center(), Align2::CENTER_CENTER, &link.code, theme::semibold(26.0), base().text);
        ui.horizontal(|ui| {
            if ui.button(tr("Open the page again")).clicked() {
                ui.ctx().open_url(egui::OpenUrl::new_tab(self.site.page(&link)));
            }
            if ui.button(tr("Cancel")).clicked() {
                self.link = None;
            }
        });
    }

    /// Move a song in the queue that is shown to the place `to`.
    fn shift(&mut self, key: &str, to: usize) {
        let Some(s) = self.state.as_mut() else { return };
        let Some(from) = s.queue.iter().position(|q| q.key == key).filter(|from| *from != to && to < s.queue.len()) else { return };
        let m = Move::new(&s.queue, from, to);
        m.apply(&mut s.queue);
        self.moves.push_back(m);
        self.ctx.request_repaint();
    }

    fn player(&mut self, ui: &mut Ui, server: &str, here: &Here) {
        if let Some(m) = self.moves.pop_front_if(|_| !self.busy) {
            self.control(server, json!({ "command": "move", "key": m.key, "before": m.before }));
            self.sent_move = Some(m);
        }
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
            ui.vertical_centered(|ui| ui.label(RichText::new(text).size(13.0).color(base().muted)));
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
                Tab::Queue => remove = self.queue(ui, queue),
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

    /// The songs that wait. Returns the key of one to remove.
    fn queue(&mut self, ui: &mut Ui, queue: Vec<Queued>) -> Option<String> {
        let all = queue.iter().map(|q| Row { key: q.key.clone(), title: &q.track.title, by: byline(&q.track), secs: q.track.seconds, now: false }).collect();
        match rows(ui, &mut self.drag, all, true, !self.busy)? {
            Change::Remove(key) => return Some(key),
            Change::Shift(key, to) => self.shift(&key, to),
            Change::Play(_) => {}
        }
        None
    }

    fn now_playing(&mut self, ui: &mut Ui, server: &str, here: &Here) {
        let failed = self.state.as_ref().filter(|s| s.phase == Phase::Failed).map(|s| explain(s.error.as_deref().unwrap_or_default()));
        let state = self.active().cloned();
        let mut command = None;
        Frame::new().fill(base().card).corner_radius(CornerRadius::same(theme::ROUND)).inner_margin(12.0).show(ui, |ui| {
            ui.set_width(ui.available_width());
            let Some(s) = &state else {
                self.idle(ui, server, here, failed);
                return;
            };
            let (dot, status) = match s.phase {
                Phase::Playing => (base().green, "Playing in {}"),
                Phase::Paused => (base().muted, "Paused in {}"),
                Phase::Idle => (base().green, "Waiting in {}"),
                _ => (theme::base().amber, "Getting ready in {}"),
            };
            let channel = s.channel_id.parse().map(here.names).unwrap_or_default();
            let (r, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 16.0), Sense::hover());
            ui.painter().circle_filled(Pos2::new(r.left() + 4.0, r.center().y), 3.5, dot);
            theme::paint_line(ui, Pos2::new(r.left() + 14.0, r.center().y), &trf(status, &[&channel]), theme::regular(12.0), base().muted, r.width() - 14.0);

            let (r, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 40.0), Sense::hover());
            let (title, by) = match &s.track {
                Some(t) => (t.title.as_str(), byline(t)),
                None if s.phase == Phase::Idle => (tr("Ready"), tr("Pick a song below")),
                None => (tr("Starting…"), ""),
            };
            let at = Pos2::new(r.left(), r.top() + 21.0);
            paint_song(ui, at, r.width(), (title, theme::semibold(17.0)), (by, theme::regular(12.5), base().subtle), 10.0);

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
                    p.text(r.left_center(), Align2::LEFT_CENTER, clock(at), theme::regular(11.5), base().muted);
                    p.text(r.right_center(), Align2::RIGHT_CENTER, clock(t.seconds), theme::regular(11.5), base().muted);
                    let bar = Rect::from_center_size(r.center(), egui::vec2(r.width() - 80.0, 4.0));
                    p.rect_filled(bar, CornerRadius::same(2), base().bg);
                    p.rect_filled(bar.with_max_x(bar.left() + bar.width() * (at / t.seconds) as f32), CornerRadius::same(2), theme::lit());
                } else {
                    p.text(r.left_center(), Align2::LEFT_CENTER, clock(at), theme::regular(11.5), base().muted);
                }
            }
            ui.horizontal(|ui| {
                match s.phase {
                    Phase::Playing if theme::icon_button(ui, icon::PAUSE, tr("Pause"), base().text).clicked() => command = Some(json!({ "command": "pause" })),
                    Phase::Paused if theme::icon_button(ui, icon::PLAY, tr("Resume"), base().text).clicked() => command = Some(json!({ "command": "resume" })),
                    _ => {}
                }
                if s.track.is_some() && !s.queue.is_empty() && theme::icon_button(ui, icon::SKIP_FORWARD, tr("Next song"), base().text).clicked() {
                    command = Some(json!({ "command": "next", "sequence": s.sequence.unwrap_or(0) }));
                }
                if self.busy {
                    ui.spinner();
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if theme::icon_button(ui, icon::STOP, tr("Stop, and take the bot out of the channel"), base().danger).clicked() {
                        command = Some(json!({ "command": "stop" }));
                    }
                    if s.chat {
                        ui.label(RichText::new(icon::CHAT_CIRCLE).font(theme::icons(16.0)).color(base().muted)).on_hover_text(tr("Everyone here can use chat commands, like !help"));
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
            theme::notice(ui, icon::WARNING, &f, base().danger);
        }
        let (r, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 38.0), Sense::hover());
        theme::paint_line(ui, Pos2::new(r.left(), r.top() + 10.0), tr("The bot is off"), theme::semibold(15.0), base().text, r.width());
        theme::paint_line(ui, Pos2::new(r.left(), r.top() + 29.0), &trf("Everyone in {} can use it", &[here.channel_name]), theme::regular(12.5), base().subtle, r.width());
        // Boxes and fields have the card's own color by default.
        ui.visuals_mut().widgets.inactive.bg_fill = base().bg;
        ui.visuals_mut().widgets.hovered.bg_fill = base().bg;
        theme::checkbox(ui, &mut self.options, RichText::new(tr("Server or channel has a password")).size(13.0).color(base().subtle));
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

/// The song that is being dragged, and which place it would get.
pub type Held = Option<(String, usize)>;

/// A song in a queue.
pub struct Row<'a> {
    pub key: String,
    pub title: &'a str,
    pub by: &'a str,
    pub secs: f64,
    /// It plays now. Those of a queue that has one can be clicked to be played.
    pub now: bool,
}

/// What somebody does with a queue.
pub enum Change {
    Play(String),
    Remove(String),
    /// To this place.
    Shift(String, usize),
}

/// The songs of a queue. Whoever may `edit` it can drag them, but only remove one while the bot is `free`.
pub fn rows(ui: &mut Ui, held: &mut Held, mut queue: Vec<Row>, edit: bool, free: bool) -> Option<Change> {
    const ROW: f32 = 48.0;
    const BUTTON: f32 = 28.0;
    // A finger does not hover.
    const TOUCH: bool = cfg!(target_os = "android");
    // Shown where it would be if it were let go now.
    if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
        *held = None;
    }
    let real: Vec<String> = queue.iter().map(|q| q.key.clone()).collect();
    held.take_if(|(key, _)| !real.contains(key)); // it began to play
    if let Some((key, to)) = held {
        *to = (*to).min(real.len() - 1);
        let from = real.iter().position(|k| k == key).unwrap_or_default();
        let song = queue.remove(from);
        queue.insert(*to, song);
    }
    let plays = edit && queue.iter().any(|q| q.now);
    let top = ui.cursor().top();
    ui.spacing_mut().item_spacing.y = 0.0;
    let (mut change, mut shift, mut drop) = (None, None, false);
    for (i, q) in queue.iter().enumerate() {
        let (r, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), ROW), Sense::hover());
        let r = r.shrink2(egui::vec2(0.0, 1.0));
        let id = egui::Id::unique(("queued song", &q.key));
        let title = q.title;
        let row = ui.interact(r, id, if plays && !q.now { Sense::click() } else { Sense::hover() });
        if plays && !q.now {
            row.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, format!("{}: {title}", tr("Play now"))));
        }
        let handle = ui.interact(r.with_max_x(r.left() + BUTTON), id.with("handle"), if edit { Sense::drag() } else { Sense::hover() });
        handle.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, format!("{}: {title}", tr("Drag to move"))));
        // Between two of them only one is meant, also when both can be clicked.
        let over = row.contains_pointer() && ui.rect_contains_pointer(r);
        let grabbed = held.as_ref().is_some_and(|(key, _)| *key == q.key);
        let place = |n: f32| Rect::from_center_size(Pos2::new(r.right() - 4.0 - BUTTON * (n + 0.5), r.center().y), egui::Vec2::splat(BUTTON));
        // Dragging is not for everyone, and not for the keyboard.
        let last = i + 1 == queue.len();
        let buttons = [
            (icon::X, tr("Remove from the queue"), free),
            (icon::CARET_DOWN, tr("Move down"), !last),
            (icon::CARET_UP, tr("Move up"), i > 0),
        ];
        let answers: [_; 3] = std::array::from_fn(|n| {
            let (_, tip, on) = buttons[n];
            let resp = ui.interact(place(n as f32), id.with(n), if on && edit { Sense::click() } else { Sense::hover() });
            resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, on, format!("{tip}: {title}")));
            resp
        });
        let open = edit && (TOUCH || (held.is_none() && (over || answers.iter().any(|a| a.has_focus()))));
        if grabbed {
            ui.painter().rect(r, CornerRadius::same(theme::ROUND), base().hover, egui::Stroke::new(1.5, base().accent), egui::StrokeKind::Inside);
        } else if open && !TOUCH || q.now {
            ui.painter().rect_filled(r, CornerRadius::same(theme::ROUND), base().card);
        }
        let grip = if grabbed { base().accent } else if handle.hovered() { base().text } else { base().muted };
        let (symbol, grip) = match q.now {
            true if !(edit && over) => (icon::SPEAKER_HIGH, base().accent),
            _ if edit => (icon::DOTS_SIX_VERTICAL, grip),
            _ => (icon::MUSIC_NOTE, base().muted),
        };
        ui.painter().text(handle.rect.center(), Align2::CENTER_CENTER, symbol, theme::icons(17.0), grip);
        let mut right = r.right() - 8.0;
        if open {
            for ((symbol, _, on), a) in buttons.iter().zip(&answers) {
                if *on && (a.hovered() || a.has_focus()) {
                    ui.painter().rect_filled(a.rect, CornerRadius::same(theme::ROUND), if a.is_pointer_button_down_on() { theme::base().pressed } else { base().hover });
                }
                let color = if *on { base().subtle } else { theme::base().outline };
                ui.painter().text(a.rect.center(), Align2::CENTER_CENTER, *symbol, theme::icons(15.0), color);
            }
            right = place(2.0).left() - 4.0;
        } else if q.secs > 0.0 {
            ui.painter().text(Pos2::new(right, r.center().y), Align2::RIGHT_CENTER, clock(q.secs), theme::regular(12.0), base().muted);
            right -= 40.0;
        }
        let x = r.left() + BUTTON + 4.0;
        paint_song(ui, Pos2::new(x, r.center().y), right - x, (title, if q.now { theme::semibold(13.5) } else { theme::regular(13.5) }), (q.by, theme::regular(12.0), base().muted), 9.0);

        if handle.drag_started() {
            *held = Some((q.key.clone(), i));
        }
        if let (true, Some(p), Some((_, to))) = (handle.dragged(), handle.interact_pointer_pos(), held.as_mut()) {
            let at = (((p.y - top) / ROW).max(0.0) as usize).min(queue.len() - 1);
            if at != *to {
                *to = at;
                ui.ctx().request_repaint();
            }
            // Further than what is in sight.
            let clip = ui.clip_rect();
            let over = (clip.top() + 24.0 - p.y).max(0.0) - (p.y - clip.bottom() + 24.0).max(0.0);
            if over != 0.0 {
                ui.scroll_with_delta(egui::vec2(0.0, over.clamp(-8.0, 8.0)));
                ui.ctx().request_repaint();
            }
        }
        drop |= handle.drag_stopped();
        if !edit {
            continue;
        }
        handle.on_hover_and_drag_cursor(if grabbed { egui::CursorIcon::Grabbing } else { egui::CursorIcon::Grab }).on_hover_text(tr("Drag to move"));
        if row.clicked() {
            change = Some(Change::Play(q.key.clone()));
        }
        let [x, down, up] = answers;
        if x.on_hover_text(buttons[0].1).clicked() {
            change = Some(Change::Remove(q.key.clone()));
        }
        if down.on_hover_text(buttons[1].1).clicked() {
            shift = Some((q.key.clone(), i + 1));
        }
        if up.on_hover_text(buttons[2].1).clicked() {
            shift = Some((q.key.clone(), i - 1));
        }
    }
    change.or_else(|| shift.or_else(|| held.take_if(|_| drop)).map(|(key, to)| Change::Shift(key, to)))
}

fn paragraph(ui: &mut Ui, text: &str) {
    ui.add(egui::Label::new(RichText::new(text).size(13.0).color(base().subtle)).wrap());
}

/// A song. Returns true when clicked.
fn track_row(ui: &mut Ui, t: &Track, action: &str, tip: &str, enabled: bool) -> bool {
    let (r, resp) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 46.0), if enabled { Sense::click() } else { Sense::hover() });
    if !ui.is_rect_visible(r) {
        return false;
    }
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, format!("{tip}: {}", t.title)));
    if resp.hovered() {
        ui.painter().rect_filled(r, CornerRadius::same(theme::ROUND), base().hover);
    }
    let mut right = r.right() - 8.0;
    if resp.hovered() {
        ui.painter().text(Pos2::new(right - 8.0, r.center().y), Align2::CENTER_CENTER, action, theme::icons(17.0), base().text);
        right -= 26.0;
    } else if t.seconds > 0.0 {
        ui.painter().text(Pos2::new(right, r.center().y), Align2::RIGHT_CENTER, clock(t.seconds), theme::regular(12.0), base().muted);
        right -= 40.0;
    }
    let x = r.left() + 8.0;
    let at = Pos2::new(x, r.center().y);
    paint_song(ui, at, right - x, (&t.title, theme::regular(13.5)), (byline(t), theme::regular(12.0), base().muted), 9.0);
    resp.on_hover_text(tip).clicked()
}

#[cfg(test)]
impl Music {
    /// As if the bot played on this server of ours, with songs waiting. For pictures.
    pub fn pretend(&mut self, address: &str) {
        let server = Server { id: "1".into(), name: "Night Raiders".into(), addresses: vec![address.into()], premium: true, running: true };
        let track = |title: &str, artist: &str, seconds| Track { id: title.into(), title: title.into(), artist: artist.into(), seconds };
        let songs = [("Midnight City", "M83", 243.0), ("Breezeblocks", "alt-J", 227.0), ("یه شب مهتاب", "فرهاد", 251.0), ("A title that is much too long to fit into the queue", "Somebody with a long name", 199.0)];
        let queue = songs.iter().map(|(t, a, s)| Queued { key: (*t).into(), track: track(t, a, *s) }).collect();
        let state = Playback { id: "s".into(), channel_id: "0".into(), chat: true, phase: Phase::Playing, track: Some(track("Nightcall", "Kavinsky", 258.0)), elapsed: 61.0, sequence: Some(1), queue, error: None };
        (self.token, self.servers, self.state) = (Some("t".into()), Some(vec![server]), Some(state));
        (self.using, self.tab) = (Some(("t".into(), "1".into())), Tab::Queue);
        self.next_poll = Instant::now() + Duration::from_secs(3600);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shows_the_artist_but_not_where_a_song_is_from() {
        let by = |id: &str, artist: &str| byline(&Track { id: id.into(), title: "T".into(), artist: artist.into(), seconds: 0.0 }).to_string();
        assert_eq!(by("site:1", "Chaartaar"), "Chaartaar");
        assert_eq!(by("other:1", ""), "");
        assert_eq!(by("direct", "files.example.com"), "");
        assert_eq!(by("https://files.example.com/a.mp3", "files.example.com"), "");
    }

    /// Needs the server binary (`cargo build -p duskhope-server` first).
    #[test]
    #[ignore]
    fn the_owner_of_a_duskhope_server_signs_in_and_searches() {
        use std::io::{Read, Write};
        struct Server(std::process::Child);
        impl Drop for Server {
            fn drop(&mut self) {
                _ = self.0.kill();
                _ = self.0.wait();
            }
        }
        let at = "127.0.0.1:27934";
        // Stands in for the website.
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let site = format!("http://{}", l.local_addr().unwrap());
        thread::spawn(move || for mut s in l.incoming().flatten() {
            let (mut asked, mut part) = (String::new(), [0; 4096]);
            _ = s.set_read_timeout(Some(Duration::from_millis(100)));
            while let Ok(n @ 1..) = s.read(&mut part) {
                asked += &String::from_utf8_lossy(&part[..n]);
            }
            assert!(asked.to_lowercase().contains("authorization: bearer owner"), "{asked}");
            let answer = if asked.starts_with("GET /api/app/servers") {
                json!({ "servers": [{ "id": "7", "name": "Mine", "addresses": [at], "premium": true, "running": true }] })
            } else if asked.contains("\"search\"") {
                json!({ "tracks": [{ "id": "site:1", "title": "Nightcall", "artist": "Kavinsky", "seconds": 258 }] })
            } else {
                json!({ "state": null })
            };
            let answer = answer.to_string();
            _ = write!(s, "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{answer}", answer.len());
        });
        let dir = std::env::temp_dir().join(format!("duskhope-owner-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::env::set_var("DUSKHOPE_CONFIG_DIR", &dir);
        let bin = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/debug/duskhope-server");
        let mut server = std::process::Command::new(bin);
        server.args(["--open", "--bind", at]).arg("--files-dir").arg(dir.join("f")).arg("--tls-dir").arg(dir.join("tls"));
        let _server = Server(server.spawn().expect("server binary"));
        while std::net::TcpStream::connect(at).is_err() {
            thread::sleep(Duration::from_millis(20));
        }
        let client = Client::connect(at, "Amir", "", None, || {}).unwrap();
        let names = |_| String::new();
        let mut m = Music::new(egui::Context::default());
        m.site = Site::at(site);
        let ready = |m: &mut Music, address: &str| {
            let here = Here { client: &client, address, channel: 0, channel_name: "Lobby", names: &names, bot_here: false };
            let end = Instant::now() + Duration::from_secs(3);
            while Instant::now() < end && !m.ready(&here) {
                m.poll();
                thread::sleep(Duration::from_millis(10));
            }
            m.ready(&here)
        };
        assert!(!ready(&mut m, at), "nobody signed in");
        m.restore("owner".into());
        assert!(ready(&mut m, at));
        m.query = "nightcall".into();
        m.search("7");
        let end = Instant::now() + Duration::from_secs(5);
        while m.results.is_none() && Instant::now() < end {
            m.poll();
            thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(m.results.as_ref().map(|r| r[0].title.as_str()), Some("Nightcall"), "{:?}", m.error);
        // Somebody else's server.
        assert!(!ready(&mut m, "other.example.com"));
        _ = std::fs::remove_dir_all(dir);
    }

    fn songs(keys: &str) -> Vec<Queued> {
        let track = |k: char| Track { id: format!("x:{k}"), title: format!("Song {k}"), artist: "Somebody".into(), seconds: 200.0 };
        keys.chars().map(|k| Queued { key: k.into(), track: track(k) }).collect()
    }

    fn order(queue: &[Queued]) -> String {
        queue.iter().map(|q| q.key.as_str()).collect()
    }

    fn playing(ctx: &egui::Context, keys: &str) -> Music {
        let mut m = Music::new(ctx.clone());
        m.state = Some(answer(keys));
        m
    }

    fn answer(keys: &str) -> Playback {
        Playback { id: "s".into(), channel_id: "1".into(), chat: true, phase: Phase::Playing, track: None, elapsed: 0.0, sequence: Some(1), queue: songs(keys), error: None }
    }

    #[test]
    fn moves_songs() {
        for (from, to, then) in [(0, 3, "bcda"), (3, 0, "dabc"), (1, 2, "acbd"), (2, 1, "acbd"), (0, 1, "bacd")] {
            let mut q = songs("abcd");
            Move::new(&songs("abcd"), from, to).apply(&mut q);
            assert_eq!(order(&q), then, "{from} to {to}");
        }
        // The one it should go in front of plays by now.
        let mut q = songs("bcd");
        Move { key: "d".into(), before: Some("a".into()) }.apply(&mut q);
        assert_eq!(order(&q), "bcd");
    }

    #[test]
    fn keeps_what_was_moved_until_the_site_knows() {
        let ctx = egui::Context::default();
        let mut m = playing(&ctx, "abcd");
        m.shift("d", 0);
        m.shift("a", 3);
        assert_eq!(order(&m.state.as_ref().unwrap().queue), "dbca");
        // The first is sent, and its answer does not know of the second.
        m.sent_move = m.moves.pop_front();
        m.tx.send(Msg::State(0, Ok(Answer { state: Some(answer("dabc")), error: None }))).unwrap();
        m.poll();
        assert_eq!((order(&m.state.as_ref().unwrap().queue), m.error.is_none(), m.moves.len()), ("dbca".into(), true, 1));
        // A site that can't: back to what it says.
        m.sent_move = m.moves.pop_front();
        m.tx.send(Msg::State(0, Ok(Answer { state: Some(answer("dabc")), error: None }))).unwrap();
        m.poll();
        assert_eq!((order(&m.state.as_ref().unwrap().queue), m.error.is_some()), ("dabc".into(), true));
    }

    #[test]
    fn a_song_can_be_dragged() {
        let ctx = egui::Context::default();
        theme::apply(&ctx);
        let mut m = playing(&ctx, "abcd");
        let frame = |m: &mut Music, events: Vec<egui::Event>| {
            let raw = egui::RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(312.0, 400.0))), events, ..Default::default() };
            let mut removed = None;
            let mut out = ctx.run_ui(raw, |ui| removed = m.queue(ui, m.state.as_ref().unwrap().queue.clone()));
            out.textures_delta.clear();
            removed
        };
        let at = |row: f32| Pos2::new(14.0, 24.0 + 48.0 * row);
        let press = |pos, pressed| egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() };
        frame(&mut m, vec![egui::Event::PointerMoved(at(0.0))]);
        frame(&mut m, vec![press(at(0.0), true)]);
        for row in [0.5, 1.0, 2.0] {
            frame(&mut m, vec![egui::Event::PointerMoved(at(row))]);
        }
        assert!(m.moves.is_empty(), "not before it is let go");
        frame(&mut m, vec![press(at(2.0), false)]);
        assert_eq!((order(&m.state.as_ref().unwrap().queue), m.moves.pop_front()), ("bcad".into(), Some(Move { key: "a".into(), before: Some("d".into()) })));
        // The buttons: down for the first, then remove for the last.
        let button = |n: f32, row: f32| Pos2::new(312.0 - 4.0 - 28.0 * (n + 0.5), at(row).y);
        for (n, row) in [(1.0, 0.0), (0.0, 3.0)] {
            frame(&mut m, vec![egui::Event::PointerMoved(button(n, row))]);
            frame(&mut m, vec![press(button(n, row), true)]);
            let removed = frame(&mut m, vec![press(button(n, row), false)]);
            assert_eq!(removed.as_deref(), (n == 0.0).then_some("d"));
        }
        assert_eq!(order(&m.state.as_ref().unwrap().queue), "cbad");
    }

    #[test]
    fn knows_the_bot() {
        assert!(is_bot("VoiceTeam Music") && is_bot("VoiceTeam Music1"));
        assert!(!is_bot("VoiceTeam Music fan") && !is_bot("sara"));
    }
}
