//! Whether the servers on the first screen are up, and how many people are there. They are only asked while somebody
//! looks at that screen.

use std::{
    collections::HashMap,
    sync::mpsc::{channel, Receiver, Sender},
    time::{Duration, Instant},
};

use duskhope_client_core::{pulse, Pulse, ServerKind};
use eframe::egui;

use crate::{
    store::{Kind, Profile},
    wake_app,
};

/// How often they are asked.
const EVERY: Duration = Duration::from_secs(45);
/// Those that can't say how many people there are, which only an update changes.
const SELDOM: Duration = Duration::from_secs(600);
/// What is older says nothing any more.
const OLD: Duration = Duration::from_secs(150);
const AT_ONCE: usize = 6;

struct Asked {
    /// With which password.
    password: String,
    at: Instant,
    waiting: bool,
    said: Option<(Pulse, Instant)>,
}

impl Asked {
    /// How long until it is asked again, or never with the same password.
    fn next(&self, password: &str, now: Instant) -> Option<Duration> {
        if self.waiting {
            return None;
        }
        let every = match self.said {
            _ if self.password != password => Duration::ZERO,
            // Every wrong password counts against us there.
            Some((Pulse::Refused, _)) => return None,
            Some((Pulse::Up, _)) => SELDOM,
            _ => EVERY,
        };
        Some(every.saturating_sub(now - self.at))
    }
}

type Answer = (String, Pulse);

pub struct Pulses {
    /// By [`Profile::id`].
    all: HashMap<String, Asked>,
    answers: (Sender<Answer>, Receiver<Answer>),
    /// Not in tests.
    asks: bool,
}

impl Default for Pulses {
    fn default() -> Self {
        Self { all: HashMap::new(), answers: channel(), asks: false }
    }
}

impl Pulses {
    pub fn asking() -> Self {
        Self { asks: true, ..Default::default() }
    }

    /// While the servers are on the screen.
    pub fn poll(&mut self, ctx: &egui::Context, profiles: &[Profile], passwords: &HashMap<String, String>) {
        let now = Instant::now();
        for (id, said) in self.answers.1.try_iter() {
            if let Some(a) = self.all.get_mut(&id) {
                (a.waiting, a.said) = (false, Some((said, now)));
            }
        }
        if !self.asks || !ctx.input(|i| i.focused) {
            return;
        }
        // The password is not for whatever answers at an address that nobody has been to.
        for p in profiles.iter().filter(|p| !p.moved) {
            let id = p.id();
            let password = passwords.get(&id).map_or("", String::as_str);
            let wait = self.all.get(&id).map_or(Some(Duration::ZERO), |a| a.next(password, now));
            let Some(wait) = wait else { continue };
            if !wait.is_zero() {
                ctx.request_repaint_after(wait);
                continue;
            }
            if self.all.values().filter(|a| a.waiting).count() >= AT_ONCE {
                // An answer brings us back here.
                return;
            }
            let said = self.all.remove(&id).and_then(|a| a.said);
            self.all.insert(id.clone(), Asked { password: password.into(), at: now, waiting: true, said });
            let (tx, ctx, address, password) = (self.answers.0.clone(), ctx.clone(), p.address.trim().to_string(), password.to_string());
            let kind = match p.kind {
                Kind::Dusk => ServerKind::Dusk,
                Kind::TeamSpeak => ServerKind::TeamSpeak,
            };
            std::thread::spawn(move || {
                let _ = tx.send((id, pulse(kind, &address, &password)));
                wake_app(&ctx);
            });
        }
    }

    pub fn of(&self, p: &Profile) -> Option<Pulse> {
        let (said, at) = self.all.get(&p.id())?.said?;
        let keeps = matches!(said, Pulse::Up | Pulse::Refused);
        (at.elapsed() < if keeps { SELDOM + OLD } else { OLD }).then_some(said)
    }

    /// For pictures of the screen.
    #[cfg(test)]
    pub fn pretend(&mut self, p: &Profile, said: Pulse) {
        let now = Instant::now();
        self.all.insert(p.id(), Asked { password: String::new(), at: now, waiting: false, said: Some((said, now)) });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn asks_no_more_than_it_helps() {
        let now = Instant::now();
        let asked = |said, waiting| Asked { password: "a".into(), at: now, waiting, said: Some((said, now)) };
        let later = now + EVERY;
        assert_eq!(asked(Pulse::People(3), false).next("a", now), Some(EVERY));
        assert_eq!(asked(Pulse::People(3), false).next("a", later), Some(Duration::ZERO));
        assert_eq!(asked(Pulse::Down, false).next("a", later), Some(Duration::ZERO));
        assert_eq!(asked(Pulse::Up, false).next("a", later), Some(SELDOM - EVERY));
        assert_eq!(asked(Pulse::Refused, false).next("a", now + SELDOM), None);
        assert_eq!(asked(Pulse::Refused, false).next("new", now), Some(Duration::ZERO));
        assert_eq!(asked(Pulse::People(3), true).next("a", later), None);
    }
}
