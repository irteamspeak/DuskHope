//! Notifications of the operating system, for when the user is not looking at the app.

use crate::{
    i18n::{tr, trf},
    session::News,
    store::Settings,
};

/// Longer messages are cut: this is a hint, the chat has the rest.
const MAX_TEXT: usize = 200;

#[derive(Debug, Clone, PartialEq)]
pub struct Note {
    /// A new one replaces the last of its kind, so they don't pile up.
    pub kind: Kind,
    pub title: String,
    pub text: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Kind {
    Message = 1,
    Join = 2,
    Connection = 3,
    Poke = 4,
}

impl Kind {
    #[cfg_attr(not(target_os = "android"), allow(dead_code))]
    pub const COUNT: i32 = 4;
}

/// What to show for the news of one moment: at most one note of each kind.
pub fn notes(news: &[News], server: &str, settings: &Settings) -> Vec<Note> {
    let mut out = Vec::new();
    let messages: Vec<_> = news.iter().filter_map(|n| if let News::Message { from, text } = n { Some((from, text)) } else { None }).collect();
    if let Some((from, text)) = messages.last().filter(|_| settings.notify_messages) {
        let title = match messages.len() {
            1 => from.to_string(),
            n => trf("{} (+{} more)", &[from, &(n - 1).to_string()]),
        };
        out.push(Note { kind: Kind::Message, title, text: short(text) });
    }
    if let Some((from, text)) = news.iter().rev().find_map(|n| if let News::Poked { from, text } = n { Some((from, text)) } else { None }) {
        if settings.notify_messages {
            out.push(Note { kind: Kind::Poke, title: trf("{} poked you", &[from]), text: short(text) });
        }
    }
    let joined: Vec<&str> = news.iter().filter_map(|n| if let News::Joined { name } = n { Some(name.as_str()) } else { None }).collect();
    if !joined.is_empty() && settings.notify_joins {
        out.push(Note { kind: Kind::Join, title: server.to_string(), text: short(&trf("{} joined your channel", &[&joined.join(", ")])) });
    }
    // Not a matter of taste: without it, a lost call looks like a quiet one.
    if news.contains(&News::Disconnected) {
        out.push(Note { kind: Kind::Connection, title: trf("Disconnected from {}", &[server]), text: tr("Open DuskHope to connect again.").into() });
    }
    out
}

fn short(text: &str) -> String {
    let text = text.trim();
    match text.char_indices().nth(MAX_TEXT) {
        Some((end, _)) => format!("{}…", &text[..end]),
        None => text.to_string(),
    }
}

#[cfg(target_os = "android")]
pub use crate::android::notify as show;
#[cfg(not(target_os = "android"))]
pub use desktop::show;
#[cfg(target_os = "linux")]
pub use desktop::icon;

#[cfg(not(target_os = "android"))]
mod desktop {
    use std::sync::{mpsc, OnceLock};

    use notify_rust::Notification;

    use super::Note;

    /// Show it, without waiting for the system.
    pub fn show(note: Note) {
        static QUEUE: OnceLock<mpsc::Sender<Note>> = OnceLock::new();
        let queue = QUEUE.get_or_init(|| {
            let (tx, rx) = mpsc::channel::<Note>();
            std::thread::spawn(move || {
                let mut system = System::new();
                for note in rx {
                    let mut n = Notification::new();
                    n.appname("DuskHope").summary(&note.title);
                    if let Err(e) = system.show(n, &note) {
                        tracing::warn!("no notification: {e}");
                    }
                }
            });
            tx
        });
        let _ = queue.send(note);
    }

    /// The app is a single file, so its icon has to be put somewhere for the system to find.
    #[cfg(not(target_os = "macos"))]
    pub fn icon() -> Option<String> {
        let path = duskhope_client_core::config_dir().join("icon.png");
        std::fs::create_dir_all(path.parent()?).ok()?;
        std::fs::write(&path, include_bytes!("../assets/icon.png")).ok()?;
        Some(path.to_str()?.to_string())
    }

    #[cfg(target_os = "macos")]
    struct System;

    #[cfg(target_os = "macos")]
    impl System {
        fn new() -> Self {
            Self
        }
        fn show(&mut self, mut n: Notification, note: &Note) -> notify_rust::error::Result<()> {
            n.body(&note.text).show().map(drop)
        }
    }

    #[cfg(windows)]
    struct System;

    #[cfg(windows)]
    const APP_ID: &str = "VoiceTeam.DuskHope";

    #[cfg(windows)]
    impl System {
        /// Windows shows notifications only for apps it knows, by the name and icon in the registry.
        fn new() -> Self {
            let register = || -> windows_registry::Result<()> {
                let key = windows_registry::CURRENT_USER.create(format!("Software\\Classes\\AppUserModelId\\{APP_ID}"))?;
                key.set_string("DisplayName", "DuskHope")?;
                icon().map_or(Ok(()), |icon| key.set_string("IconUri", icon))
            };
            if let Err(e) = register() {
                tracing::warn!("could not register for notifications: {e}");
            }
            Self
        }
        fn show(&mut self, mut n: Notification, note: &Note) -> notify_rust::error::Result<()> {
            n.body(&note.text).app_id(APP_ID).show().map(drop)
        }
    }

    #[cfg(not(any(windows, target_os = "macos")))]
    struct System {
        icon: Option<String>,
        /// The number the desktop gave the last note of each kind.
        last: std::collections::HashMap<super::Kind, u32>,
    }

    #[cfg(not(any(windows, target_os = "macos")))]
    impl System {
        fn new() -> Self {
            Self { icon: icon(), last: Default::default() }
        }
        fn show(&mut self, mut n: Notification, note: &Note) -> notify_rust::error::Result<()> {
            // Linux desktops read the text as markup.
            n.body(&note.text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;"));
            // The app has its own sound for this.
            n.hint(notify_rust::Hint::SuppressSound(note.kind == super::Kind::Join));
            if let Some(icon) = &self.icon {
                n.icon(icon);
            }
            if let Some(last) = self.last.get(&note.kind) {
                n.id(*last);
            }
            self.last.insert(note.kind, n.show()?.id());
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message(from: &str, text: &str) -> News {
        News::Message { from: from.into(), text: text.into() }
    }

    #[test]
    fn one_note_of_each_kind() {
        let news = [
            message("Sara", "hi"),
            News::Joined { name: "Ali".into() },
            message("Reza", " سلام "),
            News::Joined { name: "Mina".into() },
            News::Disconnected,
        ];
        let got = notes(&news, "My server", &Settings::default());
        let got: Vec<_> = got.iter().map(|n| (n.kind, n.title.as_str(), n.text.as_str())).collect();
        assert_eq!(
            got,
            [
                (Kind::Message, "Reza (+1 more)", "سلام"),
                (Kind::Join, "My server", "Ali, Mina joined your channel"),
                (Kind::Connection, "Disconnected from My server", "Open DuskHope to connect again."),
            ]
        );
        assert_eq!(notes(&[message("Sara", "hi")], "s", &Settings::default())[0].title, "Sara");
        assert!(notes(&[], "s", &Settings::default()).is_empty());
        let poke = &notes(&[News::Poked { from: "Ali".into(), text: "".into() }], "s", &Settings::default())[0];
        assert_eq!((poke.kind, poke.title.as_str()), (Kind::Poke, "Ali poked you"));
    }

    #[test]
    fn only_what_is_wanted() {
        let news = [message("Sara", "hi"), News::Joined { name: "Ali".into() }, News::Disconnected];
        let kinds = |messages, joins| -> Vec<Kind> {
            let s = Settings { notify_messages: messages, notify_joins: joins, ..Default::default() };
            notes(&news, "s", &s).iter().map(|n| n.kind).collect()
        };
        assert_eq!(kinds(false, true), [Kind::Join, Kind::Connection]);
        assert_eq!(kinds(true, false), [Kind::Message, Kind::Connection]);
    }

    #[test]
    fn long_messages_are_cut_between_letters() {
        let text = short(&"س".repeat(5000));
        assert_eq!(text.chars().count(), MAX_TEXT + 1);
        assert!(text.ends_with('…'));
    }
}
