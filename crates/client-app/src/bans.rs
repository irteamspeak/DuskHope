//! The bans of a TeamSpeak server, in the window where a DuskHope server has its members and bans.

use duskhope_client_core::{Manage, ServerBan};
use eframe::egui::{self, RichText, Ui};
use egui_phosphor::regular as icon;

use crate::{
    i18n::{problem, tr, trf},
    manage::{self, WIDTH},
    search::{fold, Query},
    theme::{self, base},
};

const ROW: f32 = 66.0;
/// So many fit in without scrolling much. With more there is a box to search them.
const FEW: usize = 6;

/// What the window shows.
#[derive(Default)]
pub struct Bans {
    list: Option<Result<Vec<ServerBan>, String>>,
    /// Of every ban, what can be searched.
    texts: Vec<String>,
    filter: String,
    /// The server has yet to say whether this one is gone.
    lifting: Option<ServerBan>,
    /// When that was clicked. The next ban moves up to the same place, and a double click must not lift it too.
    clicked: f64,
    /// How the last one went.
    said: Option<Result<String, String>>,
}

fn who(b: &ServerBan) -> &str {
    if b.name.is_empty() { b.whom.first().map_or("", |w| w) } else { &b.name }
}

impl Bans {
    pub fn listed(&mut self, r: Result<Vec<ServerBan>, String>) {
        // A list we have is better than none.
        if let (Err(e), Some(Ok(_))) = (&r, &self.list) {
            self.said = Some(Err(problem(e)));
            return;
        }
        let text = |b: &ServerBan| fold(&[&b.name, &b.by, &b.reason, &b.whom.join("\n")].map(String::as_str).join("\n"));
        self.texts = r.iter().flatten().map(text).collect();
        self.list = Some(r.map_err(|e| problem(&e)));
    }

    pub fn lifted(&mut self, r: Result<(), String>) {
        let Some(ban) = self.lifting.take() else { return };
        self.said = Some(r.map_err(|e| problem(&e)).map(|()| {
            let others = self.list.iter().flatten().flatten().filter(|b| b.ids != ban.ids);
            let still = others.into_iter().any(|b| b.whom.iter().any(|w| ban.whom.contains(w)));
            let who = [who(&ban)];
            if still { trf("{} is still kept out by another ban.", &who) } else { trf("The ban on {} is lifted.", &who) }
        }));
    }

    fn found(&self) -> Vec<usize> {
        let query = Query::new(&self.filter);
        self.texts.iter().enumerate().filter(|(_, t)| query.finds(t)).map(|(i, _)| i).collect()
    }
}

pub fn show(ui: &mut Ui, s: &mut Bans, out: &mut Vec<Manage>) {
    manage::title(ui, tr("Bans"));
    match &s.said {
        Some(Ok(text)) => drop(theme::notice(ui, icon::CHECK, text, base().green)),
        Some(Err(e)) => drop(theme::notice(ui, icon::WARNING, &trf("The ban was not lifted: {}", &[e]), base().danger)),
        None => {}
    }
    let many = s.texts.len() > FEW;
    if many {
        manage::field(ui, "ban filter", &mut s.filter, tr("Search"), false, &mut false);
    }
    let found = s.found();
    let list = match &s.list {
        None => return drop(ui.label(RichText::new(tr("Loading…")).color(base().muted))),
        Some(Err(e)) => return drop(ui.label(RichText::new(e).color(base().danger))),
        Some(Ok(list)) => list,
    };
    if found.is_empty() {
        ui.label(RichText::new(if list.is_empty() { tr("Nobody is banned.") } else { tr("Nothing found") }).size(12.5).color(base().muted));
    }
    let mut lift = None;
    let now = ui.input(|i| i.time);
    let busy = s.lifting.is_some() || now - s.clicked < 0.6;
    if busy {
        ui.request_repaint_after_secs(0.2);
    }
    let height = ui.ctx().content_rect().height() - 280.0;
    ui.scope(|ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        // Of the same height while it is searched.
        let area = egui::ScrollArea::vertical().max_height(height.clamp(ROW * 2.0, ROW * FEW as f32)).auto_shrink([false, !many]);
        area.show_rows(ui, ROW, found.len(), |ui, rows| {
            for &i in &found[rows] {
                if row(ui, &list[i], busy) {
                    lift = Some(list[i].clone());
                }
            }
        });
    });
    if list.iter().any(|b| !b.ours) {
        let text = if list.iter().any(|b| b.ours) { tr("You may lift only your own bans.") } else { tr("You may not lift these bans.") };
        ui.label(RichText::new(text).size(12.5).color(base().muted));
    }
    if let Some(ban) = lift {
        out.push(Manage::LiftBan(ban.ids.clone()));
        (s.lifting, s.clicked) = (Some(ban), now);
    }
}

fn row(ui: &mut Ui, b: &ServerBan, busy: bool) -> bool {
    let (r, resp) = ui.allocate_exact_size(egui::vec2(WIDTH, ROW), egui::Sense::hover());
    let time = |ms: u64| chrono::DateTime::from_timestamp_millis(ms as i64).map(|t| t.with_timezone(&chrono::Local).format("%Y-%m-%d %H:%M").to_string());
    let since = time(b.since_ms).unwrap_or_default();
    let when = match b.until_ms.and_then(time) {
        Some(until) => trf("since {}, until {}", &[&since, &until]),
        None => trf("since {}, forever", &[&since]),
    };
    let mut why = trf("by {}", &[if b.by.is_empty() { "TeamSpeak" } else { &b.by }]);
    if !b.reason.is_empty() {
        why += &format!(" · {}", b.reason);
    }
    let button = egui::Rect::from_min_max(egui::pos2(r.right() - 106.0, r.top()), egui::pos2(r.right() - 8.0, r.bottom() - 22.0));
    let width = r.width() - if b.ours { 116.0 } else { 12.0 };
    theme::paint_line(ui, egui::pos2(r.left(), r.top() + 12.0), who(b), theme::semibold(13.5), base().text, width);
    theme::paint_line(ui, egui::pos2(r.left(), r.top() + 31.0), &why, theme::regular(12.0), base().subtle, width);
    theme::paint_line(ui, egui::pos2(r.left(), r.top() + 48.0), &when, theme::regular(12.0), base().muted, r.width() - 12.0);
    resp.on_hover_text([who(b), &why, &b.whom.join("\n")].join("\n"));
    if !b.ours {
        return false;
    }
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(button).layout(egui::Layout::right_to_left(egui::Align::Center)));
    child.add_enabled(!busy, egui::Button::new(RichText::new(tr("Lift the ban")).size(12.5))).clicked()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ban(ids: &[u32], name: &str, whom: &[&str]) -> ServerBan {
        ServerBan { ids: ids.into(), name: name.into(), whom: whom.iter().map(|w| w.to_string()).collect(), by: "علی".into(), ours: true, ..Default::default() }
    }

    #[test]
    fn says_how_it_went() {
        let (first, second, other) = (ban(&[1, 2], "sara", &["a=", "10.0.0.1"]), ban(&[3], "sara", &["a="]), ban(&[4], "", &["10.0.0.2"]));
        let mut s = Bans::default();
        s.listed(Ok(vec![first.clone(), second.clone(), other.clone()]));
        s.lifting = Some(first);
        s.lifted(Ok(()));
        assert_eq!(s.said, Some(Ok("sara is still kept out by another ban.".into())));
        s.listed(Ok(vec![second.clone(), other.clone()]));
        s.lifting = Some(second);
        s.lifted(Ok(()));
        assert_eq!(s.said, Some(Ok("The ban on sara is lifted.".into())));
        s.lifting = Some(other.clone());
        s.lifted(Err("you are not allowed to do that".into()));
        assert!(s.said.as_ref().unwrap().is_err() && s.lifting.is_none());
        s.listed(Err("the server did not answer".into()));
        assert!(matches!(&s.list, Some(Ok(l)) if l.len() == 2), "keeps what it has");

        for (filter, want) in [("", 2), ("SARA", 1), ("0.2", 1), ("علي", 2), ("x", 0)] {
            s.filter = filter.into();
            assert_eq!(s.found().len(), want, "{filter}");
        }
    }
}
