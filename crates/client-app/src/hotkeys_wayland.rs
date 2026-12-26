//! Hotkeys on Wayland: we ask the desktop, which may ask the user, and tells us when they are pressed.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};

use ashpd::desktop::{
    global_shortcuts::{GlobalShortcuts, NewShortcut},
    ResponseError,
};
use duskhope_client_core::portal;
use eframe::egui;
use futures::StreamExt;
use tokio::sync::watch;

use super::{Action, Live};
use crate::i18n::tr;

/// The desktop's name for a key, its keys, and what it is for in words.
type Wanted = Vec<(String, String, String)>;

pub struct Desktop {
    wanted: watch::Sender<Wanted>,
}

impl Desktop {
    pub fn new(live: Arc<Mutex<Live>>, ctx: egui::Context) -> Self {
        let (wanted, news) = watch::channel(Wanted::new());
        let run = move || match tokio::runtime::Builder::new_current_thread().enable_all().build() {
            Ok(rt) => rt.block_on(listen(news, &live, &ctx)),
            Err(e) => tracing::warn!("no global hotkeys: {e}"),
        };
        if let Err(e) = std::thread::Builder::new().name("hotkeys".into()).spawn(run) {
            tracing::warn!("no global hotkeys: {e}");
        }
        Self { wanted }
    }

    /// Returns what each is bound to. The desktop is only asked when the keys are others than before.
    pub fn set(&self, wanted: Vec<(String, Action)>) -> HashMap<u32, Action> {
        let mut keys = Wanted::new();
        let mut bound = HashMap::new();
        for (key, action) in wanted {
            // Desktops remember a name with the keys that it got. With others, it has to be new to them.
            let (name, text) = match &action {
                Action::Voice(v) => (format!("{v:?} {key}"), v.name().to_string()),
                Action::Sound(s) => (format!("Sound {key}"), s.name.clone()),
            };
            bound.insert(number(&name), action);
            keys.push((name, trigger(&key), text));
        }
        self.wanted.send_if_modified(|old| {
            let other = old.iter().map(|k| &k.0).ne(keys.iter().map(|k| &k.0));
            if other {
                *old = keys;
            }
            other
        });
        bound
    }
}

fn number(name: &str) -> u32 {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let mut h = DefaultHasher::new();
    name.hash(&mut h);
    h.finish() as u32
}

/// `Ctrl+Shift+K` the way desktops write it: `CTRL+SHIFT+k`.
fn trigger(keys: &str) -> String {
    let mut parts: Vec<String> = keys.split('+').map(str::to_string).collect();
    let last = parts.len() - 1;
    for (i, p) in parts.iter_mut().enumerate() {
        *p = match p.as_str() {
            "Cmd" => "LOGO".into(),
            key if i < last => key.to_uppercase(),
            key if key.len() == 1 => key.to_lowercase(),
            key => key.into(),
        };
    }
    parts.join("+")
}

async fn listen(mut news: watch::Receiver<Wanted>, live: &Mutex<Live>, ctx: &egui::Context) {
    loop {
        let wanted = news.borrow_and_update().clone();
        let result = if wanted.is_empty() { Ok(()) } else { hold(&wanted, &mut news, live, ctx).await };
        // Nobody would hear that it is let go of.
        if let Some(c) = &live.lock().unwrap().controls {
            c.talk(false);
        }
        if let Err(e) = result {
            tracing::warn!("no global hotkeys: {e}");
            let refused = matches!(e, ashpd::Error::Response(ResponseError::Cancelled));
            tell(live, ctx, Some(if refused { tr("DuskHope was not allowed to have these keys") } else { tr("This desktop does not let apps have such keys") }));
        } else {
            tell(live, ctx, None);
        }
        // `hold` ends when there is news, or when the desktop does not want to go on.
        if news.changed().await.is_err() {
            return;
        }
    }
}

fn tell(live: &Mutex<Live>, ctx: &egui::Context, problem: Option<&'static str>) {
    live.lock().unwrap().problem = problem;
    ctx.request_repaint();
}

/// Has these keys until others are wanted.
async fn hold(wanted: &Wanted, news: &mut watch::Receiver<Wanted>, live: &Mutex<Live>, ctx: &egui::Context) -> Result<(), ashpd::Error> {
    let portal = GlobalShortcuts::with_connection(portal::connect().await?).await?;
    let session = portal.create_session(Default::default()).await?;
    let (mut down, mut up, mut closed) = (portal.receive_activated().await?, portal.receive_deactivated().await?, session.receive_closed().await?);
    let keys: Vec<NewShortcut> = wanted.iter().map(|(name, trigger, text)| NewShortcut::new(name, text).preferred_trigger(trigger.as_str())).collect();
    portal.bind_shortcuts(&session, &keys, None, Default::default()).await?.response()?;
    tell(live, ctx, None);
    let press = |name: &str, down| {
        live.lock().unwrap().press(number(name), down);
        crate::wake_app(ctx);
    };
    loop {
        tokio::select! {
            Some(e) = down.next() => press(e.shortcut_id(), true),
            Some(e) = up.next() => press(e.shortcut_id(), false),
            _ = closed.next() => return Ok(()),
            _ = news.changed() => {
                // Seen by the one who called us, too.
                news.mark_changed();
                let _ = session.close().await;
                return Ok(());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{super::Voice, *};

    #[test]
    fn writes_keys_as_desktops_do() {
        assert_eq!(trigger("Ctrl+Shift+K"), "CTRL+SHIFT+k");
        assert_eq!(trigger("Alt+Cmd+1"), "ALT+LOGO+1");
        assert_eq!(trigger("F5"), "F5");
    }

    /// Needs a desktop that has the portal, and somebody (or something) who presses each of the keys.
    #[test]
    #[ignore]
    fn hears_the_desktop() {
        let live = Arc::new(Mutex::new(Live::default()));
        let desktop = Desktop::new(live.clone(), egui::Context::default());
        for keys in ["Ctrl+Shift+K", "F5"] {
            let wanted = vec![(keys.to_string(), Action::Voice(Voice::Talk)), ("F6".into(), Action::Voice(Voice::Mute))];
            let bound = desktop.set(wanted.clone());
            {
                let mut live = live.lock().unwrap();
                live.bound = bound;
                live.heard.clear();
            }
            // The same again changes nothing.
            desktop.set(wanted);
            std::thread::sleep(std::time::Duration::from_secs(3));
            let live = live.lock().unwrap();
            assert_eq!(live.problem, None);
            for key in [(Voice::Talk, true), (Voice::Talk, false), (Voice::Mute, true)] {
                assert!(live.heard.contains(&key), "{keys}: {:?}", live.heard);
            }
        }
        desktop.set(Vec::new());
        std::thread::sleep(std::time::Duration::from_millis(500));
        live.lock().unwrap().heard.clear();
        std::thread::sleep(std::time::Duration::from_secs(1));
        assert!(live.lock().unwrap().heard.is_empty());
    }
}
