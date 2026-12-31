//! Draws the real screens without a window: into pictures, to look at a change of the design, and many
//! times over, to see what a frame costs. Needs the server binary, and opens audio devices like the app:
//!
//! ```text
//! cargo build --release -p duskhope-server
//! SCREENS=/tmp/screens cargo test --release -p duskhope-client-app screens -- --ignored --nocapture
//! ```

use std::{
    collections::HashMap,
    path::PathBuf,
    process::{Child, Command},
    sync::mpsc::channel,
    time::{Duration, Instant},
};

use duskhope_client_core::{AccountInfo, ChannelNode, Client, Clip, Facts, Look, ServerKind, Muted, Reaction, ReportInfo, Role, UserInfo};
use eframe::egui::{self, epaint::Primitive, Color32, Context, Event, Pos2, Rect, TextureId, Vec2};

use crate::{
    i18n::Lang,
    message::Quote,
    mirror,
    session::{ChatLine, Kept, Question, Session, Talk},
    session_ui::{Dock, Panels},
    settings::Section,
    store::{self, Profile},
    theme,
    update::State,
    App, Form,
};

/// The languages and looks can be drawn at the same time, by runs with `SCREENS_IN=en` and `SCREENS_IN=fa`, and with
/// `SCREENS_LOOK=light`.
fn port() -> u16 {
    let light = if look() == theme::Look::Light { 20 } else { 0 };
    light + if std::env::var("SCREENS_IN").as_deref() == Ok("fa") { 27_932 } else { 27_931 }
}
const ZOOM: f32 = 2.0;
/// Whether `SCREENS_ONLY` leaves it out.
fn wanted(name: &str) -> bool {
    std::env::var("SCREENS_ONLY").map_or(true, |only| only.split(',').any(|o| o == name))
}
/// How far in the arrows in our own buttons are, for microphones and speakers.
const DEVICES: [f32; 2] = [715.0, 807.0];
const PHONE: Vec2 = Vec2::new(390.0, 844.0);

struct Server(Child);
impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn server(dir: &std::path::Path, port: u16, args: &[&str]) -> Server {
    let bin = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/release/duskhope-server");
    let at = format!("127.0.0.1:{port}");
    let s = Server(Command::new(bin).args(["--bind", &at]).args(args).arg("--files-dir").arg(dir.join("f")).arg("--tls-dir").arg(dir).spawn().expect("server binary"));
    let started = Instant::now();
    while std::net::TcpStream::connect(&at).is_err() {
        assert!(started.elapsed() < Duration::from_secs(20), "server did not start");
        std::thread::sleep(Duration::from_millis(20));
    }
    s
}

/// The app with nothing of this computer in it: no saved passwords, and it does not look for updates.
pub fn app(ctx: &Context) -> App {
    let (tx, key_rx) = channel();
    let profile = |name: &str, address: &str| Profile { kind: Default::default(), name: name.into(), server: String::new(), address: address.into(), nickname: "Amir".into(), moved: false, face: None, picture: None };
    let profiles = vec![profile("Night Raiders", "raiders.example.com"), profile("Design team", "voice.example.org"), profile("", "192.168.1.20:7878")];
    let form = Form { name: profiles[0].name.clone(), address: profiles[0].address.clone(), nickname: "Amir".into(), ..Default::default() };
    App {
        ctx: ctx.clone(),
        profiles,
        passwords: HashMap::new(),
        selected: Some(0),
        form,
        show_missing: false,
        home: crate::login::Home::of("Amir"),
        error: None,
        notice: None,
        pending: None,
        returning: None,
        invite: None,
        keys: store::Keychain::new(tx, ctx.clone()),
        keys_ready: true,
        key_rx,
        session: None,
        panels: Panels {
            dock: Default::default(),
            chat: false,
            sounds: crate::sounds::Sounds::load(ctx.clone()),
            music: crate::music::Music::new(ctx.clone()),
            settings: Default::default(),
            unsaved: false,
            forget_chats: false,
            avatar: Default::default(),
            replace: false,
            draft: None,
            leaving: false,
            page: None,
            last_page: Section::Voice,
            devices: Default::default(),
            choosing: None,
        },
        watched: true,
        updates: Default::default(),
        pulses: Default::default(),
        server_faces: Default::default(),
    }
}

/// SCREENS_LOOK=light makes the pictures in the light.
fn look() -> theme::Look {
    if std::env::var("SCREENS_LOOK").as_deref() == Ok("light") { theme::Look::Light } else { theme::Look::Dark }
}

/// A busy server: `people` in its channels, and `lines` of chat in ours.
fn session(people: u32, lines: u64) -> Session {
    session_at(port(), people, lines)
}

fn session_at(port: u16, people: u32, lines: u64) -> Session {
    let client = Client::connect(&format!("127.0.0.1:{port}"), "Amir", "", None, || {}).unwrap();
    let mut s = Session::new(client, "Night Raiders".into(), "raiders.example.com".into(), "Amir".into(), Default::default(), None);
    // What the server says at the beginning, so that it does not replace the rest later.
    let end = Instant::now() + Duration::from_secs(5);
    while Instant::now() < end && !(s.client.voice_connected() && s.rtt_ms.is_some()) {
        s.pump();
        std::thread::sleep(Duration::from_millis(20));
    }
    let here = s.my_channel();
    let channel = |id, name: &str, depth, locked| ChannelNode { id, name: name.into(), depth, locked, open: true, ..Default::default() };
    s.channels = vec![channel(here, "Lobby", 0, false), channel(901, "Raid planning", 0, false), channel(902, "Squad one", 1, false), channel(903, "Squad two", 1, false), channel(904, "Officers", 0, true), channel(905, "Music", 0, false), channel(906, "Away", 0, false)];
    let names = ["Sara", "Navid", "Leila", "Kian", "Mina", "Omid", "Yasmin", "Dara", "Roya", "Arash"];
    let places = [here, here, here, here, 902, 902, 903, 905, 906, here];
    for i in 0..people {
        let n = i as usize % names.len();
        let name = if i < 10 { names[n].to_string() } else { format!("{} {i}", names[n]) };
        let muted = Muted { microphone: i % 4 == 2, speakers: i % 8 == 6 };
        let role = if i == 0 { Role::Admin } else { Role::Guest };
        s.users.insert(5000 + i, UserInfo { id: 5000 + i, name, channel: places[n], muted, role, away: (n == 8).then(String::new), ..Default::default() });
    }
    let texts = [
        "Everyone ready for tonight? We start at **21:00** sharp.",
        "Yes, finishing dinner first",
        "I moved the plan here: https://example.com/raid-plan and the old one is gone. Read the part about the second gate, it changed since last week and we lost there twice.",
        "ok",
        "سلام، من ده دقیقه دیر می‌رسم",
        "Bring `potions x20` this time",
    ];
    let start = chrono::Local::now().timestamp_millis() as u64 - lines * 90_000;
    let chat: Vec<ChatLine> = (0..lines)
        .map(|i| {
            let from = names[[0, 1, 0, 0, 2, 3][i as usize % 6]];
            let mut l = ChatLine { id: 1_000_000 + i, ..ChatLine::new(from.into(), texts[i as usize % 6], start + i * 90_000, false) };
            if i % 6 == 1 {
                l.quote = Some(Quote::new("Sara", texts[0]));
                l.kept = Some(Kept { id: i as _, ours: false, edited: false, raw: String::new(), reactions: vec![Reaction { emoji: "👍".into(), by: vec!["Sara".into(), "Amir".into()] }, Reaction { emoji: "🎉".into(), by: vec!["Kian".into()] }] });
            }
            l
        })
        .collect();
    s.chat.insert(here, chat);
    s.talks.push(Talk { user: Some(5001), uid: None, name: "Navid".into(), lines: Vec::new(), unread: 2, input: String::new() });
    s
}

struct Texture {
    size: [usize; 2],
    pixels: Vec<Color32>,
}

/// Half a minute of a tone, as a WAV file.
fn tone(dir: &std::path::Path) -> PathBuf {
    let pcm: Vec<u8> = (0..48_000 * 30).flat_map(|i| (((i as f32 * 0.0576).sin() * 9000.0) as i16).to_le_bytes()).collect();
    let mut w = b"RIFF".to_vec();
    w.extend((36 + pcm.len() as u32).to_le_bytes());
    w.extend(b"WAVEfmt \x10\0\0\0\x01\0\x01\0");
    w.extend(48_000u32.to_le_bytes());
    w.extend(96_000u32.to_le_bytes());
    w.extend(b"\x02\0\x10\0data");
    w.extend((pcm.len() as u32).to_le_bytes());
    w.extend(pcm);
    let path = dir.join("tone.wav");
    std::fs::write(&path, w).unwrap();
    path
}

/// Stands in for the window and the graphics card.
struct Screen {
    ctx: Context,
    size: Vec2,
    time: f64,
    textures: HashMap<TextureId, Texture>,
}

struct Drawn {
    picture: Vec<egui::ClippedPrimitive>,
    took: Duration,
    /// When the app wants to draw again by itself.
    again: Duration,
}

impl Screen {
    fn new(size: Vec2) -> Self {
        let ctx = Context::default();
        theme::apply(&ctx);
        ctx.add_font_provider(std::sync::Arc::new(egui_system_font_provider::SystemFontProvider::new()));
        Self { ctx, size, time: 0.0, textures: HashMap::new() }
    }

    fn frame(&mut self, app: &mut App, events: Vec<Event>) -> Drawn {
        self.time += 1.0 / 60.0;
        // As on a computer set to light: the app is dark all the same, unless it is told otherwise.
        let system = egui::Theme::Light;
        theme::follow(&self.ctx, app.panels.settings.look);
        let mut raw = egui::RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, self.size)), time: Some(self.time), system_theme: Some(system), focused: true, events, ..Default::default() };
        raw.viewports.entry(egui::ViewportId::ROOT).or_default().native_pixels_per_point = Some(ZOOM);
        let start = Instant::now();
        mirror::before(&self.ctx, &mut raw);
        let mut out = self.ctx.run_ui(raw, |ui| app.ui(ui));
        mirror::after(&self.ctx, &mut out);
        let picture = self.ctx.tessellate(std::mem::take(&mut out.shapes), out.pixels_per_point);
        let took = start.elapsed();
        for (id, deltas) in &out.textures_delta.set {
            for d in deltas {
                let egui::ImageData::Color(new) = &d.image;
                let new = Texture { size: new.resolution(), pixels: new.pixels().to_vec() };
                match (d.pos, self.textures.get_mut(id)) {
                    (Some([x, y]), Some(old)) => {
                        for row in 0..new.size[1] {
                            let to = (y + row) * old.size[0] + x;
                            old.pixels[to..to + new.size[0]].copy_from_slice(&new.pixels[row * new.size[0]..][..new.size[0]]);
                        }
                    }
                    (_, _) => _ = self.textures.insert(*id, new),
                }
            }
        }
        out.textures_delta.clear();
        let again = out.viewport_output.get(&egui::ViewportId::ROOT).map_or(Duration::MAX, |v| v.repaint_delay);
        Drawn { picture, took, again }
    }

    /// Until nothing moves any more.
    fn settle(&mut self, app: &mut App, pointer: Option<Pos2>) -> Drawn {
        self.frame(app, vec![pointer.map_or(Event::PointerGone, Event::PointerMoved)]);
        (0..40).for_each(|_| _ = self.frame(app, Vec::new()));
        self.frame(app, Vec::new())
    }

    fn click(&mut self, app: &mut App, pos: Pos2) {
        self.frame(app, vec![Event::PointerMoved(pos)]);
        for pressed in [true, false] {
            self.frame(app, vec![Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() }]);
        }
    }

    fn save(&self, drawn: &Drawn, name: &str) {
        let Some(dir) = std::env::var_os("SCREENS").map(PathBuf::from) else { return };
        std::fs::create_dir_all(&dir).unwrap();
        let (w, h) = ((self.size.x * ZOOM) as usize, (self.size.y * ZOOM) as usize);
        let mut to = vec![[0f32; 3]; w * h];
        for p in &drawn.picture {
            let Primitive::Mesh(mesh) = &p.primitive else { continue };
            let Some(texture) = self.textures.get(&mesh.texture_id) else { continue };
            for t in mesh.indices.as_chunks::<3>().0 {
                triangle(&mut to, [w, h], p.clip_rect, t.map(|i| &mesh.vertices[i as usize]), texture);
            }
        }
        let bytes = to.iter().flatten().map(|v| v.round().clamp(0.0, 255.0) as u8).collect();
        image::RgbImage::from_raw(w as u32, h as u32, bytes).unwrap().save(dir.join(format!("{name}.png"))).unwrap();
    }
}

fn triangle(to: &mut [[f32; 3]], [w, h]: [usize; 2], clip: Rect, v: [&egui::epaint::Vertex; 3], texture: &Texture) {
    let p = v.map(|v| v.pos * ZOOM);
    let edge = |a: Pos2, b: Pos2, x: f32, y: f32| (b.x - a.x) * (y - a.y) - (b.y - a.y) * (x - a.x);
    let area = edge(p[0], p[1], p[2].x, p[2].y);
    if area == 0.0 {
        return;
    }
    let clip = Rect::from_min_max((clip.min * ZOOM).round(), (clip.max * ZOOM).round());
    let r = Rect::from_points(&p).intersect(clip).intersect(Rect::from_min_size(Pos2::ZERO, egui::vec2(w as f32, h as f32)));
    // A point on an edge belongs to only one of the triangles that share it.
    let owns = |a: Pos2, b: Pos2| (b.y - a.y) * area.signum() < 0.0 || (b.y == a.y && (b.x - a.x) * area.signum() > 0.0);
    let sides = [(p[1], p[2]), (p[2], p[0]), (p[0], p[1])];
    for y in r.top().floor().max(0.0) as usize..(r.bottom().ceil().max(0.0) as usize).min(h) {
        for x in r.left().floor().max(0.0) as usize..(r.right().ceil().max(0.0) as usize).min(w) {
            let (cx, cy) = (x as f32 + 0.5, y as f32 + 0.5);
            if !r.contains(egui::pos2(cx, cy)) {
                continue;
            }
            let k = sides.map(|(a, b)| edge(a, b, cx, cy) / area);
            if (0..3).any(|i| k[i] < 0.0 || (k[i] == 0.0 && !owns(sides[i].0, sides[i].1))) {
                continue;
            }
            let mix = |f: &dyn Fn(&egui::epaint::Vertex) -> f32| k[0] * f(v[0]) + k[1] * f(v[1]) + k[2] * f(v[2]);
            let texel = sample(texture, mix(&|v| v.uv.x), mix(&|v| v.uv.y));
            let color: [f32; 4] = std::array::from_fn(|i| mix(&|v| f32::from(v.color.to_array()[i])) * texel[i] / 255.0);
            let at = &mut to[y * w + x];
            (0..3).for_each(|i| at[i] = color[i] + at[i] * (1.0 - color[3] / 255.0));
        }
    }
}

fn sample(t: &Texture, u: f32, v: f32) -> [f32; 4] {
    let [w, h] = t.size;
    let (x, y) = (u * w as f32 - 0.5, v * h as f32 - 0.5);
    let at = |x: f32, y: f32| -> Color32 { t.pixels[(y.max(0.0) as usize).min(h - 1) * w + (x.max(0.0) as usize).min(w - 1)] };
    let (fx, fy) = (x - x.floor(), y - y.floor());
    let (x, y) = (x.floor(), y.floor());
    let parts = [(at(x, y), (1.0 - fx) * (1.0 - fy)), (at(x + 1.0, y), fx * (1.0 - fy)), (at(x, y + 1.0), (1.0 - fx) * fy), (at(x + 1.0, y + 1.0), fx * fy)];
    std::array::from_fn(|i| parts.iter().map(|(c, k)| f32::from(c.to_array()[i]) * k).sum())
}

/// What a frame costs: the middle one of many, so that a busy computer matters less.
fn measure(screen: &mut Screen, app: &mut App, name: &str) {
    let last = screen.settle(app, None);
    let again = last.again;
    let mut times: Vec<_> = (0..600).map(|_| screen.frame(app, Vec::new()).took).collect();
    times.sort();
    let meshes = last.picture.iter().filter_map(|p| if let Primitive::Mesh(m) = &p.primitive { Some(m) } else { None });
    let triangles: usize = meshes.clone().map(|m| m.indices.len() / 3).sum();
    let us = |d: Duration| d.as_secs_f64() * 1e6;
    let idle = if again > Duration::from_secs(60) { "never".to_string() } else { format!("{again:?}") };
    println!("{name:<18} median {:>7.1} us   p95 {:>7.1} us   {triangles:>6} triangles   {:>3} draws   repaints by itself: {idle}", us(times[times.len() / 2]), us(times[times.len() * 95 / 100]), meshes.count());
}

type Shot<'a> = &'a dyn Fn(&mut Screen, &mut App, &str, Option<Pos2>);

/// The list of channels as it changes: looking for something, without the empty ones, folded, on TeamSpeak
/// with a password, and after a move. On a phone too.
fn channels(screen: &mut Screen, app: &mut App, shot: Shot) {
    let s = app.session.as_mut().unwrap();
    s.view.find = if crate::i18n::rtl() { "سارا" } else { "mina" }.into();
    if let Some(u) = s.users.get_mut(&5000).filter(|_| crate::i18n::rtl()) {
        u.name = "سارا محمدی".into();
    }
    shot(screen, app, "find", None);
    app.session.as_mut().unwrap().view.find = "nobody at all".into();
    shot(screen, app, "find-nothing", None);
    app.session.as_mut().unwrap().view.find.clear();
    app.panels.settings.hide_empty = true;
    shot(screen, app, "hide-empty", None);
    app.panels.settings.hide_empty = false;
    let s = app.session.as_mut().unwrap();
    let before = (s.my_channel(), s.users.clone());
    s.view.fold(901);
    s.client.kind = ServerKind::TeamSpeak;
    let me = s.me;
    s.users.get_mut(&me).unwrap().channel = 905;
    shot(screen, app, "moved", None);
    let mut phone = Screen::new(PHONE);
    shot(&mut phone, app, "phone-moved", None);
    let s = app.session.as_mut().unwrap();
    s.client.kind = ServerKind::Dusk;
    s.view.fold(901);
    s.users = before.1;
    s.talks.clear();
    screen.settle(app, None);
    assert_eq!(app.session.as_ref().unwrap().my_channel(), before.0);
    shot(&mut phone, app, "phone-channels", None);
}

#[test]
#[ignore = "makes pictures and measures, tests nothing"]
fn screens() {
    let dir = std::env::temp_dir().join(format!("duskhope-screens-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::env::set_var("DUSKHOPE_CONFIG_DIR", &dir);
    std::env::set_var("DUSKHOPE_KNOWN_HOSTS", dir.join("known"));
    // Nobody is asked about sounds from the site either.
    std::env::set_var("DUSKHOPE_SITE", "http://127.0.0.1:9");
    let _server = server(&dir, port(), &["--open"]);
    let desk = egui::vec2(1080.0, 700.0);
    for language in [Lang::English, Lang::Persian] {
        let fa = language == Lang::Persian;
        if std::env::var("SCREENS_IN").is_ok_and(|only| fa != (only == "fa")) {
            continue;
        }
        language.set();
        let name = |n: &str| if fa { format!("fa-{n}") } else { n.to_string() };
        let mut screen = Screen::new(desk);
        let app = &mut app(&screen.ctx);
        app.panels.settings.look = look();
        let shot = |screen: &mut Screen, app: &mut App, n: &str, pointer: Option<Pos2>| {
            if !wanted(n) {
                return;
            }
            let drawn = screen.settle(app, pointer);
            screen.save(&drawn, &name(n));
        };
        shot(&mut screen, app, "login", None);
        if !fa {
            measure(&mut screen, app, "login");
            app.error = Some("connection timed out".into());
            shot(&mut screen, app, "login-error", None);
            app.error = Some("server refused login: wrong password".into());
            app.home.form = true;
            app.select(1);
            app.error = Some("server refused login: wrong password".into());
            shot(&mut screen, app, "login-form", None);
            app.error = None;
            app.home.form = false;
        }
        app.updates.set(State::Loading { version: "9.0.0".into(), percent: 40 });
        shot(&mut screen, app, "login-update", None);
        app.updates.set(State::Newest);
        // Somebody new, then without a server yet, and then with the form for one.
        let saved = std::mem::take(&mut app.profiles);
        (app.selected, app.home.me) = (None, String::new());
        shot(&mut screen, app, "login-new", None);
        shot(&mut Screen::new(PHONE), app, "phone-login-new", None);
        app.home = crate::login::Home::of("Amir");
        shot(&mut screen, app, "login-none", None);
        shot(&mut Screen::new(PHONE), app, "phone-login-none", None);
        app.profiles = saved;
        app.new_connection();
        app.home.form = true;
        shot(&mut screen, app, "login-add", None);
        shot(&mut Screen::new(PHONE), app, "phone-login-add", None);
        app.home.form = false;
        let more = app.profiles.clone();
        app.profiles.extend((1..6).map(|i| Profile { server: format!("Server {i}"), address: format!("{i}.example.com"), ..more[2].clone() }));
        shot(&mut screen, app, "login-many", None);
        app.profiles = more;
        for (n, size) in [("login-large", egui::vec2(1600.0, 900.0)), ("login-small", egui::vec2(760.0, 480.0))] {
            shot(&mut Screen::new(size), app, n, None);
        }
        shot(&mut screen, app, "login-over", Some(egui::pos2(540.0, 560.0)));
        // The bin of the second one, which asks first.
        let kept = app.profiles.len();
        app.select(1);
        app.home.form = true;
        screen.settle(app, None);
        let bin = egui::pos2(if fa { 663.0 } else { 417.0 }, 516.0);
        screen.click(app, bin);
        shot(&mut screen, app, "login-remove", Some(bin));
        assert_eq!(app.profiles.len(), kept, "one click deletes nothing");
        // Save, next to it.
        let was = std::mem::replace(&mut app.form.name, "Designers".into());
        screen.click(app, egui::pos2(540.0, bin.y));
        assert!(app.profiles[1].name == "Designers" && !app.home.form && app.pending.is_none());
        app.profiles[1].name = was;
        // The cross in the corner changes nothing.
        app.home.form = true;
        app.select(1);
        app.form.name = "Nobody".into();
        screen.click(app, egui::pos2(if fa { 376.0 } else { 704.0 }, 176.0));
        assert!(app.profiles[1].name != "Nobody" && !app.home.form);
        // Another face for it, which is there at once.
        app.home.form = true;
        app.select(1);
        screen.settle(app, None);
        screen.click(app, egui::pos2(if fa { 698.0 } else { 382.0 }, 176.0));
        shot(&mut screen, app, "login-face", None);
        shot(&mut Screen::new(PHONE), app, "phone-login-face", None);
        shot(&mut Screen::new(egui::vec2(760.0, 480.0)), app, "login-face-low", None);
        app.home.make_face(crate::avatar::Avatar::of("Amir").with(crate::avatar::Part::Top, 9));
        shot(&mut screen, app, "login-face-made", None);
        screen.click(app, egui::pos2(540.0, 598.0));
        assert!(app.profiles[1].face.is_some() && app.home.form && app.form.face == app.profiles[1].face);
        shot(&mut screen, app, "login-face-form", None);
        app.home.form = false;
        shot(&mut screen, app, "login-face-home", None);
        app.profiles[1].face = None;
        // The keyboard goes to the first in the list.
        screen.settle(app, None);
        let tab = |pressed| Event::Key { key: egui::Key::Tab, physical_key: None, pressed, repeat: false, modifiers: Default::default() };
        for _ in 0..4 {
            screen.frame(app, vec![tab(true), tab(false)]);
        }
        let drawn = screen.frame(app, Vec::new());
        screen.save(&drawn, &name("login-keyboard"));
        app.session = Some(session(10, 24));
        shot(&mut screen, app, "session", None);
        app.panels.devices.pretend();
        for (x, name) in DEVICES.into_iter().zip(["microphones", "speakers"]) {
            screen.click(app, egui::pos2(if fa { 1080.0 - x } else { x }, 62.0));
            shot(&mut screen, app, name, None);
            screen.click(app, egui::pos2(540.0, 600.0));
        }
        {
            let c = &app.session.as_ref().unwrap().client;
            c.set_muted(true);
            c.set_deafened(true);
        }
        shot(&mut screen, app, "muted", None);
        app.session.as_ref().unwrap().client.set_deafened(false);
        app.session.as_ref().unwrap().client.set_muted(false);
        {
            use crate::access::{pretend, State};
            pretend(Some([State::Blocked, State::NotAsked]));
            shot(&mut screen, app, "blocked", None);
            app.panels.page = Some(Section::Voice);
            // Down to the devices.
            let mut tall = Screen::new(egui::vec2(1080.0, 1100.0));
            shot(&mut tall, app, "settings-blocked", None);
            shot(&mut Screen::new(egui::vec2(390.0, 1500.0)), app, "phone-settings-blocked", None);
            pretend(Some([State::Allowed, State::Missing]));
            shot(&mut tall, app, "settings-allowed", None);
            pretend(None);
        }
        app.panels.page = Some(Section::Voice);
        shot(&mut screen, app, "settings", None);
        if !fa {
            measure(&mut screen, app, "settings");
        }
        app.panels.settings.mic_auto = false;
        shot(&mut screen, app, "settings-marker", None);
        app.panels.settings.mic_auto = true;
        for (page, n) in [(Section::App, "settings-app"), (Section::About, "settings-about")] {
            app.panels.page = Some(page);
            shot(&mut screen, app, n, None);
        }
        app.updates.set(State::Ready { version: "9.0.0".into() });
        shot(&mut screen, app, "settings-update", None);
        app.panels.page = None;
        shot(&mut screen, app, "session-update", None);
        app.updates.set(State::Newest);
        screen.click(app, egui::pos2(if fa { 1000.0 } else { 80.0 }, 40.0));
        shot(&mut screen, app, "server", None);
        app.session.as_mut().unwrap().ask = None;
        app.session.as_mut().unwrap().video.pretend_picker();
        shot(&mut screen, app, "camera", None);
        app.session.as_mut().unwrap().video.pretend_screens(&screen.ctx);
        shot(&mut screen, app, "share", None);
        app.session.as_mut().unwrap().video.pretend_no_picker();
        app.session.as_mut().unwrap().pretend_share();
        shot(&mut screen, app, "sharing", None);
        app.session.as_mut().unwrap().video.stop_all();
        {
            let s = app.session.as_mut().unwrap();
            s.client.kind = ServerKind::TeamSpeak;
            let up = Some((Duration::from_secs(405_526), Instant::now()));
            s.facts = Some(Facts { version: "6.0.0-beta15".into(), platform: "Linux".into(), up, room: Some(32), welcome: "Welcome to TeamSpeak, check [URL]www.teamspeak.com[/URL] for latest information".into() });
            s.ask(Question::Server);
        }
        shot(&mut screen, app, "server-ts", None);
        app.session.as_mut().unwrap().ask = None;
        screen.click(app, egui::pos2(if fa { 852.0 } else { 228.0 }, 664.0));
        shot(&mut screen, app, "key", None);
        screen.click(app, egui::pos2(540.0, 90.0));
        app.panels.dock.open(Dock::Music);
        app.panels.music.pretend("raiders.example.com");
        shot(&mut screen, app, "queue", None);
        let (row, handle) = if fa { (egui::pos2(150.0, 400.0), 304.0) } else { (egui::pos2(930.0, 400.0), 776.0) };
        shot(&mut screen, app, "queue-over", Some(row));
        // Held by its handle, two places further down.
        let at = |y| Event::PointerMoved(egui::pos2(handle, y));
        screen.frame(app, vec![at(400.0)]);
        screen.frame(app, vec![Event::PointerButton { pos: egui::pos2(handle, 400.0), button: egui::PointerButton::Primary, pressed: true, modifiers: Default::default() }]);
        (1..=10).for_each(|i| _ = screen.frame(app, vec![at(400.0 + 9.6 * i as f32)]));
        let drawn = screen.settle(app, Some(egui::pos2(handle, 496.0)));
        screen.save(&drawn, &name("queue-drag"));
        screen.frame(app, vec![Event::Key { key: egui::Key::Escape, physical_key: None, pressed: true, repeat: false, modifiers: Default::default() }]);
        screen.frame(app, vec![Event::PointerButton { pos: egui::pos2(handle, 496.0), button: egui::PointerButton::Primary, pressed: false, modifiers: Default::default() }]);
        app.panels.dock.clear();
        app.session.as_mut().unwrap().client.kind = ServerKind::Dusk;
        app.panels.dock.open(Dock::Music);
        // The owner, signed in at voiceteam.ir.
        app.session.as_mut().unwrap().player.told(None);
        shot(&mut screen, app, "music-owner", None);
        app.panels.music = crate::music::Music::new(screen.ctx.clone());
        {
            let s = app.session.as_mut().unwrap();
            let channel = s.my_channel();
            s.users.insert(4999, UserInfo { id: 4999, name: "VoiceTeam Music".into(), channel, ..Default::default() });
            s.player.told(None);
            let bot = s.users.remove(&4999).unwrap();
            shot(&mut screen, app, "music-off", None);
            app.session.as_mut().unwrap().users.insert(4999, bot);
        }
        // VoiceTeam's bot, started on the website, and somebody who can't choose DJs.
        {
            let s = app.session.as_mut().unwrap();
            let me = s.me;
            let role = std::mem::replace(&mut s.users.get_mut(&me).unwrap().role, Role::Guest);
            shot(&mut screen, app, "music-website", None);
            let bot = app.session.as_mut().unwrap().users.remove(&4999).unwrap();
            shot(&mut screen, app, "music-off-guest", None);
            app.session.as_mut().unwrap().users.insert(4999, bot);
            app.session.as_mut().unwrap().users.get_mut(&me).unwrap().role = role;
        }
        for (tab, dj, n) in [(0, false, "music-listen"), (0, true, "music"), (1, true, "music-add"), (2, true, "music-lists")] {
            let s = app.session.as_mut().unwrap();
            let (me, channel) = (s.me, s.my_channel());
            s.users.get_mut(&me).unwrap().dj = dj;
            s.player.pretend(4999, channel, tab);
            shot(&mut screen, app, n, (tab < 2).then_some(egui::pos2(if fa { 150.0 } else { 930.0 }, 560.0)));
        }
        {
            let s = app.session.as_mut().unwrap();
            let channel = s.my_channel();
            s.player.pretend(4999, channel, 0);
        }
        // As large as the window is at first.
        shot(&mut Screen::new(egui::vec2(1200.0, 700.0)), app, "side-music", None);
        shot(&mut Screen::new(PHONE), app, "phone-music", None);
        app.panels.dock.open(Dock::Sounds);
        app.panels.sounds.pretend(&tone(&dir), false);
        shot(&mut Screen::new(egui::vec2(1200.0, 700.0)), app, "both", None);
        shot(&mut Screen::new(egui::vec2(1600.0, 1000.0)), app, "both-wide", None);
        shot(&mut screen, app, "both-narrow", None);
        shot(&mut Screen::new(egui::vec2(900.0, 1100.0)), app, "both-high", None);
        shot(&mut Screen::new(PHONE), app, "phone-both", None);
        app.panels.sounds.pretend_site();
        shot(&mut Screen::new(egui::vec2(1200.0, 700.0)), app, "both-site", None);
        shot(&mut Screen::new(egui::vec2(1200.0, 600.0)), app, "both-site-low", None);
        shot(&mut Screen::new(egui::vec2(1600.0, 1000.0)), app, "both-site-wide", None);
        app.panels.dock.clear();
        app.session.as_mut().unwrap().users.remove(&4999);
        channels(&mut screen, app, &shot);
        if fa {
            continue;
        }
        app.panels.dock.open(Dock::Sounds);
        shot(&mut screen, app, "sounds", None);
        app.panels.sounds.pretend(&tone(&dir), false);
        shot(&mut screen, app, "sounds-some", Some(egui::pos2(820.0, 260.0)));
        app.panels.sounds.pretend(&tone(&dir), true);
        shot(&mut screen, app, "sounds-edit", None);
        app.panels.sounds.pretend_site();
        shot(&mut screen, app, "sounds-site", None);
        app.panels.sounds.pretend(&tone(&dir), false);
        app.panels.dock.clear();
        for (at, n) in [(egui::pos2(228.0, 664.0), "account"), (egui::pos2(966.0, 646.0), "emoji")] {
            screen.click(app, at);
            shot(&mut screen, app, n, None);
            screen.click(app, egui::pos2(600.0, 90.0));
        }
        {
            let s = app.session.as_mut().unwrap();
            let me = s.me;
            let role = std::mem::replace(&mut s.users.get_mut(&me).unwrap().role, Role::Guest);
            screen.click(app, egui::pos2(228.0, 664.0));
            shot(&mut screen, app, "account-guest", None);
            let s = app.session.as_mut().unwrap();
            s.users.get_mut(&me).unwrap().role = Role::Admin;
            s.account.made = true;
            s.key.answer(Ok(()));
            shot(&mut screen, app, "account-key", None);
            app.session.as_mut().unwrap().account.dropping = true;
            shot(&mut screen, app, "account-drop", None);
            let s = app.session.as_mut().unwrap();
            s.account.dropping = false;
            (s.users.get_mut(&me).unwrap().role, s.account.made) = (role, false);
            screen.click(app, egui::pos2(600.0, 90.0));
        }
        for (what, n) in [(Question::People, "people"), (Question::Channel(crate::manage::ChannelForm::new(None)), "channel-form")] {
            let s = app.session.as_mut().unwrap();
            let account = |name: &str, role| AccountInfo { name: name.into(), role };
            s.ask(what);
            s.people = Some((vec![account("Amir", Role::Admin), account("Sara", Role::Moderator), account("Navid", Role::Member)], Vec::new()));
            shot(&mut screen, app, n, None);
        }
        {
            let s = app.session.as_mut().unwrap();
            let report = |id, about: &str, said: &str, sure, why: &str| ReportInfo { id, about: about.into(), said: said.into(), sure, why: why.into(), by: "Leila".into(), ts_ms: 1_790_000_000_000 };
            s.reports = vec![report(2, "Navid", "You are all useless", true, "Insults everybody in the lobby"), report(1, "Kian", "Send me money", false, "Writes this to people in private")];
            s.ask(Question::People);
            shot(&mut screen, app, "reports", None);
            let s = app.session.as_mut().unwrap();
            s.reports.clear();
            s.ask(Question::Report { about: "Navid".into(), user: Some(5001), line: None, said: "You are all useless".into() });
            shot(&mut screen, app, "report", None);
            app.session.as_mut().unwrap().ask = None;
        }
        let s = app.session.as_mut().unwrap();
        s.server_name = "Night Raiders".into();
        crate::manage::start(s, Question::Rename);
        shot(&mut screen, app, "rename", None);
        app.session.as_mut().unwrap().ask = None;
        // A sound of ours counts as talking.
        let clip = Clip::load(&tone(&dir)).unwrap();
        app.session.as_ref().unwrap().client.sounds().play(1, &clip, 1.0, false);
        std::thread::sleep(Duration::from_millis(400));
        shot(&mut screen, app, "talking", None);
        app.session.as_ref().unwrap().client.sounds().stop_all();
        app.session.as_mut().unwrap().ask(Question::Kick { user: 5000 });
        shot(&mut screen, app, "dialog", None);
        app.session.as_mut().unwrap().ask = None;
        // Somebody in our channel.
        screen.click(app, egui::pos2(510.0, 156.0));
        shot(&mut screen, app, "person", Some(egui::pos2(510.0, 156.0)));
        screen.click(app, egui::pos2(900.0, 300.0));
        app.session.as_mut().unwrap().chat.clear();
        shot(&mut screen, app, "empty", None);
        let mut phone = Screen::new(PHONE);
        shot(&mut phone, app, "phone", None);
        app.session = Some(session(10, 24));
        app.panels.chat = true;
        shot(&mut phone, app, "phone-chat", None);
        app.panels.chat = false;
        phone.click(app, egui::pos2(352.0, 34.0));
        shot(&mut phone, app, "phone-more", None);
        phone.click(app, egui::pos2(100.0, 800.0));
        app.panels.dock.open(Dock::Sounds);
        shot(&mut phone, app, "phone-sounds", None);
        app.panels.dock.clear();
        app.session.as_ref().unwrap().client.set_mode(duskhope_client_core::MicMode::Ptt);
        shot(&mut phone, app, "phone-hold", None);
        app.updates.set(State::Page { version: "9.0.0".into(), problem: None });
        shot(&mut phone, app, "phone-update", None);
        app.updates.set(State::Newest);
        app.panels.chat = true;
        app.session.as_ref().unwrap().client.set_muted(false);
        shot(&mut phone, app, "phone-chat-hold", None);
        app.panels.chat = false;
        shot(&mut screen, app, "hold", None);
        app.session.as_ref().unwrap().client.set_mode(duskhope_client_core::MicMode::Vad);
        // Who is in another channel.
        screen.click(app, egui::pos2(284.0, 210.0));
        shot(&mut screen, app, "channel-menu", None);
        screen.click(app, egui::pos2(600.0, 90.0));
        {
            // Somebody shares a screen, and something is looked for.
            let s = app.session.as_mut().unwrap();
            let channel = s.my_channel();
            s.video.started(duskhope_client_core::ShareInfo { id: 1, user: 5000, channel, kind: duskhope_client_core::VideoKind::Screen });
        }
        shot(&mut screen, app, "shared", None);
        app.panels.chat = true;
        shot(&mut phone, app, "phone-shared", None);
        app.panels.chat = false;
        app.session.as_mut().unwrap().video.ended(1);
        screen.click(app, egui::pos2(1038.0, 418.0));
        screen.settle(app, None);
        screen.frame(app, vec![Event::Text("plan".into())]);
        std::thread::sleep(Duration::from_millis(400));
        shot(&mut screen, app, "search", None);
        app.session.as_mut().unwrap().search.close();
        app.session.as_mut().unwrap().open_talk(0);
        shot(&mut screen, app, "private", None);
        app.session = None;
        shot(&mut phone, app, "phone-login", None);
        app.updates.set(State::Page { version: "9.0.0".into(), problem: None });
        shot(&mut phone, app, "phone-login-update", None);
        app.updates.set(State::Newest);
        app.panels.page = Some(Section::Voice);
        shot(&mut phone, app, "phone-settings", None);
        app.panels.page = None;
        // Between a phone and a desktop.
        app.session = Some(session(10, 24));
        app.panels.chat = false;
        let mut small = Screen::new(egui::vec2(760.0, 480.0));
        shot(&mut small, app, "small", None);
        let mut wide = Screen::new(egui::vec2(1600.0, 900.0));
        app.panels.dock.open(Dock::Sounds);
        shot(&mut wide, app, "wide", None);
        app.panels.dock.clear();
        app.session = Some(session(60, 1000));
        measure(&mut screen, app, "busy session");
        shot(&mut screen, app, "crowd", None);
        shot(&mut phone, app, "phone-crowd", None);
    }
    let _ = std::fs::remove_dir_all(dir);
}

/// The first screen and our drawn face. Needs no server.
#[test]
#[ignore = "makes pictures, tests little"]
fn screens_of_faces() {
    use crate::avatar::{Avatar, Part};
    use duskhope_client_core::Pulse;
    let fa = std::env::var("SCREENS_IN").as_deref() == Ok("fa");
    if fa { Lang::Persian } else { Lang::English }.set();
    let mut screen = Screen::new(egui::vec2(1080.0, 700.0));
    let app = &mut app(&screen.ctx);
    app.panels.settings.look = look();
    let shot = |screen: &mut Screen, app: &mut App, n: &str, pointer: Option<Pos2>| {
        if wanted(n) {
            let drawn = screen.settle(app, pointer);
            screen.save(&drawn, &if fa { format!("fa-{n}") } else { n.to_string() });
        }
    };
    let at = |x: f32, y: f32| egui::pos2(if fa { 1080.0 - x } else { x }, y);
    for (i, said) in [Pulse::People(4), Pulse::Up, Pulse::Down].into_iter().enumerate() {
        app.pulses.pretend(&app.profiles[i], said);
    }
    let mut phone = Screen::new(PHONE);
    shot(&mut screen, app, "faces-home-plain", None);
    // A click on the face leads to where it is made.
    screen.click(app, at(750.0, 330.0));
    assert_eq!(app.panels.page, Some(Section::Avatar));
    shot(&mut screen, app, "faces-settings-plain", None);
    app.panels.settings.avatar = Some(Avatar::of("Amir").with(Part::Top, 9).with(Part::Eyes, 2).with_color(Part::Background, Color32::from_rgb(120, 60, 200)));
    let tabs = if fa { [330.0, 480.0, 620.0, 760.0] } else { [330.0, 480.0, 620.0, 770.0] };
    for (i, x) in tabs.into_iter().enumerate() {
        screen.settle(app, None);
        screen.click(app, at(x, 262.0));
        shot(&mut screen, app, &format!("faces-tab-{i}"), None);
    }
    crate::settings::open_at(&phone.ctx, &mut app.panels, Section::Avatar);
    shot(&mut phone, app, "faces-phone-settings", None);
    app.panels.page = None;
    shot(&mut screen, app, "faces-home", None);
    shot(&mut phone, app, "faces-phone", None);
    shot(&mut Screen::new(egui::vec2(760.0, 480.0)), app, "faces-small", None);
    app.new_connection();
    app.home.form = true;
    shot(&mut screen, app, "faces-add", None);
    app.form.save = false;
    shot(&mut screen, app, "faces-add-off", None);
}

/// A guest's own face, from the settings to everybody else, and a picture from the clipboard, with a real server.
#[test]
#[ignore = "opens audio devices"]
fn screens_of_a_guest_with_a_face() {
    use crate::avatar::{Avatar, Part};
    let fa = std::env::var("SCREENS_IN").as_deref() == Ok("fa");
    let dir = std::env::temp_dir().join(format!("duskhope-guest-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::env::set_var("DUSKHOPE_CONFIG_DIR", &dir);
    std::env::set_var("DUSKHOPE_KNOWN_HOSTS", dir.join("known"));
    let port = port() + 8;
    let _server = server(&dir, port, &["--open"]);
    if fa { Lang::Persian } else { Lang::English }.set();
    let at = format!("127.0.0.1:{port}");
    let sara = Client::connect(&at, "Sara", "", None, || {}).unwrap();
    let mut screen = Screen::new(egui::vec2(1080.0, 700.0));
    let app = &mut app(&screen.ctx);
    app.panels.settings.look = look();
    let x = |x: f32| if fa { 1080.0 - x } else { x };
    app.panels.settings.avatar = Some(Avatar::of("Amir").with(Part::Top, 9));
    app.session = Some(Session::new(Client::connect(&at, "Amir", "", None, || {}).unwrap(), "Test".into(), at.clone(), "Amir".into(), Default::default(), None));
    let me = app.session.as_ref().unwrap().me;
    // What Sara hears, while the app goes on.
    let hears = |screen: &mut Screen, app: &mut App, what: &str, wanted: &mut dyn FnMut(duskhope_client_core::Event) -> bool| {
        let end = Instant::now() + Duration::from_secs(8);
        while !sara.poll_events().any(&mut *wanted) {
            assert!(Instant::now() < end, "timed out: {what}");
            app.drain_background();
            screen.frame(app, Vec::new());
            std::thread::sleep(Duration::from_millis(10));
        }
    };
    let face = |a: &Option<Avatar>| {
        let code = a.clone().map(String::from);
        move |e| matches!(e, duskhope_client_core::Event::UserAvatar { user, avatar } if user == me && avatar == code)
    };
    let first = app.panels.settings.avatar.clone();
    hears(&mut screen, app, "our face", &mut face(&first));
    sara.set_avatar(Some(Avatar::of("Sara").with(Part::Extra, 2).into()));
    sara.send_chat("Nice face!".into());
    app.session.as_ref().unwrap().client.send_chat("Thanks, I made it myself".into());
    let end = Instant::now() + Duration::from_secs(5);
    let both = |s: &Session| ["Amir", "Sara"].iter().all(|n| s.faces.dressed(&Context::default(), None, n)) && s.chat.values().flatten().filter(|l| !l.system).count() == 2;
    while !both(app.session.as_ref().unwrap()) {
        assert!(Instant::now() < end, "timed out: both faces");
        app.drain_background();
        std::thread::sleep(Duration::from_millis(10));
    }
    let shot = |screen: &mut Screen, app: &mut App, n: &str| {
        let drawn = screen.settle(app, None);
        screen.save(&drawn, &if fa { format!("fa-{n}") } else { n.to_string() });
    };
    shot(&mut screen, app, "guest-lobby");
    // Both talk, and the mouths of both move.
    let clip = duskhope_client_core::Clip::load(&tone(&dir)).unwrap();
    let their = app.session.as_ref().unwrap().users.values().find(|u| u.name == "Sara").unwrap().id;
    sara.sounds().play(1, &clip, 1.0, false);
    app.session.as_ref().unwrap().client.sounds().play(1, &clip, 1.0, false);
    let end = Instant::now() + Duration::from_secs(8);
    while !app.session.as_ref().unwrap().client.speaking().contains(&their) {
        assert!(Instant::now() < end, "timed out: Sara's voice");
        std::thread::sleep(Duration::from_millis(10));
        screen.frame(app, Vec::new());
    }
    shot(&mut screen, app, "guest-talking");
    shot(&mut screen, app, "guest-talking-on");
    sara.sounds().stop_all();
    app.session.as_ref().unwrap().client.sounds().stop_all();

    // Nothing counts before it is saved, and going back asks first.
    crate::settings::open_at(&screen.ctx, &mut app.panels, Section::Avatar);
    screen.settle(app, None);
    screen.click(app, egui::pos2(x(303.0), 336.0));
    shot(&mut screen, app, "guest-unsaved");
    let new = app.panels.draft.clone().expect("another shape is chosen");
    assert!(new != first && app.panels.settings.avatar == first);
    let back = egui::pos2(x(26.0), 27.0);
    screen.click(app, back);
    shot(&mut screen, app, "guest-leaving");
    shot(&mut Screen::new(PHONE), app, "guest-phone-leaving");
    assert!(app.panels.page.is_some() && app.panels.leaving);
    let (save, cancel) = (egui::pos2(x(820.0), 669.0), egui::pos2(x(690.0), 669.0));
    screen.click(app, cancel);
    assert!(app.panels.page.is_none() && app.panels.draft.is_none() && app.panels.settings.avatar == first);
    crate::settings::open_at(&screen.ctx, &mut app.panels, Section::Avatar);
    screen.settle(app, None);
    screen.click(app, egui::pos2(x(303.0), 336.0));
    screen.settle(app, None);
    screen.click(app, save);
    assert!(app.panels.page.is_some() && app.panels.settings.avatar == new);
    hears(&mut screen, app, "our new face", &mut face(&new));
    screen.settle(app, None);
    screen.click(app, back);
    assert!(app.panels.page.is_none(), "there is nothing to ask");

    // A picture from the clipboard waits until it is sent.
    let picture = egui::ColorImage::new([600, 400], (0..600 * 400).map(|i| Color32::from_rgb((i % 600 / 3) as u8, (i / 600 / 2) as u8, 160)).collect());
    screen.frame(app, vec![egui::Event::PasteImage(std::sync::Arc::new(picture))]);
    let end = Instant::now() + Duration::from_secs(10);
    while !app.session.as_ref().unwrap().pasted.ready() {
        assert!(Instant::now() < end, "timed out: the pasted picture");
        std::thread::sleep(Duration::from_millis(10));
        screen.frame(app, Vec::new());
    }
    shot(&mut screen, app, "guest-paste");
    screen.click(app, egui::pos2(x(1026.0), 646.0));
    hears(&mut screen, app, "the picture", &mut |e| matches!(e, duskhope_client_core::Event::Said { line, .. } if line.file.as_ref().is_some_and(|f| f.name.starts_with("picture ") && f.name.ends_with(".png"))));
    assert!(app.session.as_ref().unwrap().pasted.is_empty());
    let end = Instant::now() + Duration::from_secs(5);
    while std::fs::read_dir(duskhope_client_core::cache_dir().join("pasted")).unwrap().count() > 0 {
        assert!(Instant::now() < end, "our copy stays behind");
        app.drain_background();
        std::thread::sleep(Duration::from_millis(10));
    }
    shot(&mut screen, app, "guest-sent");
    app.session = None;
    let _ = std::fs::remove_dir_all(dir);
}

/// Our picture and that of the server, from files to the screen, and what else came with them.
#[test]
#[ignore = "opens audio devices"]
fn screens_with_pictures() {
    let fa = std::env::var("SCREENS_IN").as_deref() == Ok("fa");
    let dir = std::env::temp_dir().join(format!("duskhope-pictures-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::env::set_var("DUSKHOPE_CONFIG_DIR", &dir);
    std::env::set_var("DUSKHOPE_KNOWN_HOSTS", dir.join("known"));
    let port = port() + 4;
    let _server = server(&dir, port, &["--open"]);
    if fa { Lang::Persian } else { Lang::English }.set();
    let mut screen = Screen::new(egui::vec2(1080.0, 700.0));
    let app = &mut app(&screen.ctx);
    app.panels.settings.look = look();
    let shot = |screen: &mut Screen, app: &mut App, n: &str| {
        if wanted(n) {
            let drawn = screen.settle(app, None);
            screen.save(&drawn, &if fa { format!("fa-{n}") } else { n.to_string() });
        }
    };
    app.session = Some(session_at(port, 10, 24));
    let wait = |screen: &mut Screen, app: &mut App, what: &str, done: &dyn Fn(&Session) -> bool| {
        let end = Instant::now() + Duration::from_secs(8);
        while !done(app.session.as_ref().unwrap()) {
            assert!(Instant::now() < end, "timed out: {what}");
            app.session.as_mut().unwrap().pump();
            screen.frame(app, Vec::new());
            std::thread::sleep(Duration::from_millis(10));
        }
    };
    let mine = |s: &Session| s.users[&s.me].clone();
    app.session.as_ref().unwrap().client.set_secret("correct horse".into());
    wait(&mut screen, app, "account", &|s| mine(s).role == Role::Member);
    app.session.as_ref().unwrap().client.use_privilege_key(std::fs::read_to_string(dir.join("admin-key")).unwrap().trim().into());
    wait(&mut screen, app, "admin", &|s| s.client.rights().banner && s.my_role() == Role::Admin);
    let picture = |name: &str, w: u32, h: u32| {
        let path = dir.join(name);
        image::RgbImage::from_fn(w, h, |x, y| image::Rgb([(x * 255 / w) as u8, (y * 200 / h) as u8, if (x / 40 + y / 40) % 2 == 0 { 200 } else { 90 }])).save(&path).unwrap();
        path
    };
    let s = app.session.as_mut().unwrap();
    s.set_picture(&Look::Person("Amir".into()), picture("me.png", 500, 700), || {});
    wait(&mut screen, app, "our picture", &|s| s.faces.has(mine(s).uid.as_deref()));
    // Our drawn face leaves the one that we chose alone, until we say otherwise.
    let given = |app: &mut App, screen: &mut Screen, what: &str, replace: bool, done: &dyn Fn(&Session, &store::Settings) -> bool| {
        let end = Instant::now() + Duration::from_secs(15);
        let mut replace = replace;
        while !done(app.session.as_ref().unwrap(), &app.panels.settings) {
            assert!(Instant::now() < end, "timed out: {what}");
            let s = app.session.as_mut().unwrap();
            s.pump();
            // Asked for once, as with a click. It may have to wait for its turn.
            s.give_avatar(&mut app.panels.settings, std::mem::take(&mut replace), &screen.ctx);
            screen.frame(app, Vec::new());
            std::thread::sleep(Duration::from_millis(10));
        }
    };
    let there = |s: &Session| s.faces.of_account(mine(s).uid.as_deref().unwrap()).flatten();
    let photo = there(app.session.as_ref().unwrap()).unwrap();
    let drawn = |name: &str| Some(crate::avatar::Avatar::of(name));
    app.panels.settings.avatar = drawn("Amir");
    let started = Instant::now();
    // The server takes one every 5 seconds.
    given(app, &mut screen, "nothing happens", false, &|_, _| started.elapsed() > Duration::from_secs(5));
    let s = app.session.as_ref().unwrap();
    assert_eq!((there(s), s.place(&app.panels.settings)), (Some(photo.clone()), crate::avatar_ui::Place::Other));
    given(app, &mut screen, "replaced", true, &|s, set| set.given.len() == 1 && there(s) != Some(photo.clone()));
    let first = there(app.session.as_ref().unwrap());
    app.panels.settings.avatar = drawn("Sara");
    given(app, &mut screen, "changed", false, &|s, set| there(s).is_some_and(|p| Some(&p) != first.as_ref() && set.given.values().all(|g| g.picture == p)));
    wait(&mut screen, app, "our drawn face", &|s| s.faces.large(&Context::default(), mine(s).uid.as_deref()).is_some());
    shot(&mut screen, app, "looks-drawn");
    app.panels.settings.avatar = None;
    given(app, &mut screen, "taken away", false, &|s, set| there(s).is_none() && set.given.is_empty());
    // The server takes one every 5 seconds.
    std::thread::sleep(Duration::from_secs(5));
    app.session.as_mut().unwrap().set_picture(&Look::Person("Amir".into()), dir.join("me.png"), || {});
    std::thread::sleep(Duration::from_secs(5));
    app.session.as_mut().unwrap().set_picture(&Look::Banner, picture("banner.png", 1500, 600), || {});
    wait(&mut screen, app, "the banner", &|s| s.banner.is_some());
    std::thread::sleep(Duration::from_secs(5));
    // The small one gets into the list of servers.
    let at = format!("127.0.0.1:{port}");
    app.profiles[1] = Profile { address: at, ..app.profiles[1].clone() };
    app.selected = Some(1);
    app.session.as_mut().unwrap().set_picture(&Look::Server, picture("small.png", 600, 500), || {});
    let end = Instant::now() + Duration::from_secs(8);
    while app.profiles[1].picture.is_none() {
        assert!(Instant::now() < end, "timed out: the server's picture");
        app.session.as_mut().unwrap().pump();
        app.check_picture();
        std::thread::sleep(Duration::from_millis(10));
    }
    let kept = || std::fs::read_dir(duskhope_client_core::config_dir().join("servers")).unwrap().count();
    assert_eq!((kept(), store::load()[1].picture.clone()), (1, app.profiles[1].picture.clone()));
    wait(&mut screen, app, "our face", &|s| s.faces.large(&Context::default(), mine(s).uid.as_deref()).is_some());
    std::thread::sleep(Duration::from_millis(500));
    shot(&mut screen, app, "looks");
    let me = Pos2::new(if fa { 1080.0 - 372.0 } else { 372.0 }, 160.0);
    screen.click(app, me);
    shot(&mut screen, app, "looks-me");
    screen.click(app, egui::pos2(600.0, 90.0));
    let mut phone = Screen::new(PHONE);
    app.session.as_mut().unwrap().ask(Question::Server);
    shot(&mut screen, app, "looks-server");
    shot(&mut phone, app, "looks-phone-server");
    let mut small = Screen::new(egui::vec2(760.0, 480.0));
    for start in [true, false] {
        let s = app.session.as_mut().unwrap();
        s.channels[1].idle = Some(15);
        let form = crate::manage::ChannelForm::of(&s.channels[usize::from(!start)], &s.channels, start);
        crate::manage::start(s, Question::Channel(form));
        shot(&mut screen, app, if start { "looks-start" } else { "looks-channel" });
    }
    shot(&mut phone, app, "looks-phone-channel");
    shot(&mut small, app, "looks-small-channel");
    let s = app.session.as_mut().unwrap();
    s.ask = None;
    let line = |from: &str, text: &str, id| ChatLine { id, uid: Some(from.to_lowercase()), ..ChatLine::new(from.into(), text, chrono::Local::now().timestamp_millis() as u64, false) };
    s.talks[0].lines = vec![line("Navid", "Can you help me with the second gate?", 1), line("Amir", "Sure, give me five minutes", 2)];
    s.open_talk(0);
    shot(&mut screen, app, "looks-private");
    app.session.as_ref().unwrap().client.manage(duskhope_client_core::Manage::DropLook(Look::Banner));
    wait(&mut screen, app, "no banner", &|s| s.banner.is_none());
    let there = app.session.take();
    shot(&mut screen, app, "looks-home");
    app.select(1);
    app.home.form = true;
    shot(&mut screen, app, "looks-form");
    app.home.form = false;
    app.session = there;
    app.session.as_ref().unwrap().client.manage(duskhope_client_core::Manage::DropLook(Look::Server));
    wait(&mut screen, app, "no picture", &|s| s.picture == Some(None));
    app.check_picture();
    assert_eq!((kept(), app.profiles[1].picture.is_none()), (0, true));
    app.session = None;
    let _ = std::fs::remove_dir_all(dir);
}

/// Nothing comes from somebody who is blocked, and our account goes when we say so, with a real server.
#[test]
#[ignore = "opens audio devices"]
fn blocking_reporting_and_leaving_for_good() {
    let dir = std::env::temp_dir().join(format!("duskhope-block-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::env::set_var("DUSKHOPE_CONFIG_DIR", &dir);
    std::env::set_var("DUSKHOPE_KNOWN_HOSTS", dir.join("known"));
    let port = 27_938;
    let _server = server(&dir, port, &["--open"]);
    let at = format!("127.0.0.1:{port}");
    let eve = Client::connect(&at, "Eve", "", None, || {}).unwrap();
    let mut screen = Screen::new(egui::vec2(1080.0, 700.0));
    let app = &mut app(&screen.ctx);
    app.panels.settings.look = look();
    let client = Client::connect(&at, "Amir", "", None, || {}).unwrap();
    app.session = Some(Session::new(client, "Test".into(), at.clone(), "Amir".into(), Default::default(), None));
    let wait = |screen: &mut Screen, app: &mut App, what: &str, done: &dyn Fn(&Session) -> bool| {
        let end = Instant::now() + Duration::from_secs(8);
        while !done(app.session.as_ref().unwrap()) {
            assert!(Instant::now() < end, "timed out: {what}");
            app.drain_background();
            screen.frame(app, Vec::new());
            std::thread::sleep(Duration::from_millis(10));
        }
    };
    let (me, her) = (app.session.as_ref().unwrap().me, eve.welcome.user);
    wait(&mut screen, app, "eve", &|s| s.users.contains_key(&her) && s.client.supports_reports());
    eve.send_private(me, "one".into());
    wait(&mut screen, app, "a private message", &|s| s.talks.first().is_some_and(|t| t.lines.len() == 1));
    let s = app.session.as_mut().unwrap();
    s.open_talk(0);
    s.block(None, "Eve", true);
    assert!(s.talk.is_none() && s.talks.is_empty());
    wait(&mut screen, app, "blocked", &|s| s.blocks(her));
    assert!(store::Settings::load().blocked.contains_key(&at));
    eve.send_private(me, "two".into());
    eve.poke(me, "three".into());
    eve.send_chat("four".into());
    let has = |s: &Session, text: &str| s.chat.get(&s.my_channel()).is_some_and(|all| all.iter().any(|l| l.text == text));
    wait(&mut screen, app, "what she says to all", &|s| has(s, "four"));
    let s = app.session.as_mut().unwrap();
    assert!(s.talks.is_empty() && s.news.is_empty());
    s.block(None, "eve", false);
    wait(&mut screen, app, "no longer blocked", &|s| !s.blocks(her));
    eve.send_private(me, "five".into());
    wait(&mut screen, app, "another private message", &|s| s.talks.first().is_some_and(|t| t.lines.len() == 1 && t.lines[0].text == "five"));

    let report = duskhope_client_core::Manage::Report { about: "Eve".into(), user: Some(her), line: None, said: "five".into(), why: "a test".into() };
    app.session.as_ref().unwrap().client.manage(report);
    wait(&mut screen, app, "the answer", &|s| matches!(&s.ask, Some(a) if matches!(a.what, Question::Told(_))));
    app.session.as_mut().unwrap().ask = None;

    let role = |s: &Session| s.users[&s.me].role;
    let s = app.session.as_mut().unwrap();
    s.account.sent = Some("correct horse".into());
    s.client.set_secret("correct horse".into());
    wait(&mut screen, app, "account", &|s| role(s) == Role::Member && s.account.answer.is_some());
    assert_eq!(app.form.account, "correct horse");
    app.session.as_ref().unwrap().client.manage(duskhope_client_core::Manage::DropMe);
    wait(&mut screen, app, "a guest again", &|s| role(s) == Role::Guest && s.ask.is_some());
    app.drain_background();
    assert!(app.form.account.is_empty());
    app.session = None;
    let _ = std::fs::remove_dir_all(&dir);
}

/// From the first start to being on a server, with the keyboard, at a real one.
#[test]
#[ignore = "opens audio devices"]
fn the_first_server() {
    let dir = std::env::temp_dir().join(format!("duskhope-first-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::env::set_var("DUSKHOPE_CONFIG_DIR", &dir);
    std::env::set_var("DUSKHOPE_KNOWN_HOSTS", dir.join("known"));
    let at = "127.0.0.1:27934";
    let _server = server(&dir, 27_934, &["--password", "secret", "--name", "Night Raiders"]);
    let mut screen = Screen::new(egui::vec2(1080.0, 700.0));
    let app = &mut app(&screen.ctx);
    app.panels.settings.look = look();
    (app.profiles, app.selected, app.home) = (Vec::new(), None, crate::login::Home::of(""));
    let key = |key| [true, false].map(|pressed| Event::Key { key, physical_key: None, pressed, repeat: false, modifiers: Default::default() }).to_vec();
    let write = |screen: &mut Screen, app: &mut App, text: &str, then| {
        screen.settle(app, None);
        screen.frame(app, vec![Event::Text(text.into())]);
        screen.frame(app, key(then));
        screen.settle(app, None);
    };
    let wait = |screen: &mut Screen, app: &mut App, done: &dyn Fn(&App) -> bool| {
        let end = Instant::now() + Duration::from_secs(8);
        while !done(app) {
            assert!(Instant::now() < end, "{:?}", app.error);
            app.drain_background();
            screen.frame(app, Vec::new());
            std::thread::sleep(Duration::from_millis(10));
        }
    };
    write(&mut screen, app, "Amir", egui::Key::Enter);
    assert_eq!((app.home.me.as_str(), store::Settings::load().name.as_str()), ("Amir", "Amir"));

    screen.click(app, egui::pos2(300.0, 610.0));
    assert!(app.home.form);
    // Nothing of this gets into the keychain of this computer.
    app.form.save = false;
    write(&mut screen, app, at, egui::Key::Tab);
    screen.frame(app, key(egui::Key::Enter));
    wait(&mut screen, app, &|app| app.error.is_some());
    assert!(app.home.form && app.error.as_ref().unwrap().contains("wrong password"), "{:?}", app.error);
    // The cursor is where the password goes.
    write(&mut screen, app, "secret", egui::Key::Enter);
    wait(&mut screen, app, &|app| app.session.as_ref().is_some_and(|s| s.title == "Night Raiders"));
    let s = app.session.as_ref().unwrap();
    assert_eq!(s.users[&s.me].name, "Amir");

    // A saved one keeps what the server is called, unless it has a name from us.
    app.profiles = vec![Profile { kind: Default::default(), name: String::new(), server: String::new(), address: at.into(), nickname: "Amir".into(), moved: false, face: None, picture: None }];
    app.selected = Some(0);
    app.server_is("Night\u{7} Raiders");
    assert_eq!(store::load()[0].title(), "Night Raiders");
    app.profiles[0].name = "Mine".into();
    app.server_is("Day Raiders");
    assert_eq!((app.session.as_ref().unwrap().title.as_str(), store::load()[0].server.as_str()), ("Mine", "Day Raiders"));
    app.session = None;
    let _ = std::fs::remove_dir_all(&dir);
}
