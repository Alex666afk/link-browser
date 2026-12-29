//! The command palette (Ctrl+K): one box for your tabs, bookmarks, history and everything Link can do.
use egui::{Align2, Id, Key, Margin, Modifiers, Sense, TextEdit, Ui, pos2, vec2};

use crate::app::{App, Open, Popup};
use crate::block::host;
use crate::engine::TabId;
use crate::shortcuts::Action;
use crate::theme::font;
use crate::view::line;

const WIDTH: f32 = 560.0;

#[derive(Default)]
pub struct Palette { pub text: String, pub chosen: usize, opened: bool }
#[derive(Clone, PartialEq, Debug)]
enum Pick { Tab(TabId), Go(String), Do(Action) }
struct Entry { icon: &'static str, text: String, detail: String, pick: Pick }

const COMMANDS: [(&str, &str, &str, Action); 31] = [
    ("plus", "New tab", "Ctrl+T", Action::NewTab), ("incognito", "New private tab", "Ctrl+Shift+N", Action::PrivateTab), ("rotate-ccw", "Reopen closed tab", "Ctrl+Shift+T", Action::ReopenTab),
    ("copy", "Duplicate tab", "", Action::Duplicate), ("x", "Close tab", "Ctrl+W", Action::CloseTab), ("x", "Close other tabs", "", Action::CloseOthers), ("volume-x", "Mute or unmute tab", "", Action::Mute),
    ("ram", "Turn Ultra RAM Saver on or off", "", Action::Ultra), ("globe-lock", "Turn the VPN on or off", "", Action::Vpn), ("rotate-cw", "Use another VPN exit", "", Action::NewExit),
    ("star", "Bookmark this page", "Ctrl+D", Action::Bookmark), ("search", "Find in page", "Ctrl+F", Action::Find), ("printer", "Print", "Ctrl+P", Action::Print), ("save", "Save page", "Ctrl+S", Action::SavePage),
    ("download", "Save the video on this page", "", Action::SaveVideo), ("code", "View page source", "Ctrl+U", Action::Source), ("code", "Developer tools", "F12", Action::DevTools), ("zoom-in", "Zoom in", "Ctrl++", Action::ZoomIn), ("zoom-out", "Zoom out", "Ctrl+-", Action::ZoomOut), ("search", "Normal zoom", "Ctrl+0", Action::ZoomReset),
    ("external-link", "Full screen", "F11", Action::Fullscreen), ("panel-left", "Show or hide the sidebar", "Ctrl+B", Action::Sidebar), ("history", "History", "Ctrl+H", Action::History), ("download", "Downloads", "Ctrl+J", Action::Downloads),
    ("trash", "Clear browsing data", "Ctrl+Shift+Del", Action::ClearData), ("palette", "Switch between dark and light", "", Action::Theme), ("key", "Passwords", "", Action::Passwords), ("puzzle", "Extensions", "", Action::Extensions),
    ("import", "Import from another browser", "", Action::Import), ("settings", "Settings", "Ctrl+,", Action::Settings), ("keyboard", "Keyboard shortcuts", "F1", Action::Help),
];

/// Every word you typed is somewhere in the text.
fn fits(query: &str, text: &str) -> bool { let text = text.to_lowercase(); query.split_whitespace().all(|w| text.contains(w)) }

impl App {
    pub fn open_palette(&mut self) {
        crate::frame::focus(self.window);
        self.palette = Palette::default();
        let screen = self.ctx.content_rect();
        self.popup = Some((Popup::Palette, pos2(screen.center().x - WIDTH / 2.0, screen.top() + 90.0)));
        self.popup_anchor = egui::Rect::NOTHING;
    }
    fn entries(&self) -> Vec<Entry> {
        let q = self.palette.text.trim().to_lowercase();
        let mut tabs: Vec<_> = self.tabs.iter().filter(|t| t.id != self.active && fits(&q, &format!("{} {}", t.title, t.url))).collect();
        tabs.sort_by_key(|t| std::cmp::Reverse(t.last_active));
        let mut all: Vec<Entry> = tabs.into_iter().take(if q.is_empty() { 4 } else { 5 }).map(|t| Entry { icon: if t.private { "incognito" } else { "tabs" }, text: t.title.clone(), detail: host(&t.url), pick: Pick::Tab(t.id) }).collect();
        all.extend(COMMANDS.iter().filter(|(_, name, _, _)| fits(&q, name)).take(if q.is_empty() { 8 } else { 6 }).map(|(icon, name, keys, a)| Entry { icon, text: (*name).into(), detail: (*keys).into(), pick: Pick::Do(*a) }));
        if q.is_empty() { return all; }
        let mut marks = vec![];
        self.store.bookmarks.links(&mut marks);
        for b in marks.into_iter().filter(|b| fits(&q, &format!("{} {}", b.title, b.url.as_deref().unwrap_or("")))).take(4) { let url = b.url.clone().unwrap_or_default(); all.push(Entry { icon: "star", text: b.title.clone(), detail: host(&url), pick: Pick::Go(url) }); }
        for h in self.store.search_history(&q, 4) { let pick = Pick::Go(h.url.clone()); if !all.iter().any(|e| e.pick == pick) { all.push(Entry { icon: "history", text: h.title.clone(), detail: host(&h.url), pick }); } }
        all.truncate(12);
        if let Some(url) = self.resolve(&self.palette.text) { all.push(Entry { icon: "search", text: self.palette.text.trim().to_owned(), detail: if crate::app::looks_like_address(&self.palette.text) { "Open".into() } else { format!("Search with {}", self.store.engine().name) }, pick: Pick::Go(url) }); }
        all
    }
    pub fn palette(&mut self, ui: &mut Ui) {
        let c = self.colors;
        // The arrows move through the list instead of the text.
        let (up, down) = ui.input_mut(|i| (i.consume_key(Modifiers::NONE, Key::ArrowUp), i.consume_key(Modifiers::NONE, Key::ArrowDown)));
        let r = ui.add(TextEdit::singleline(&mut self.palette.text).id(Id::unique("palette")).hint_text("Search tabs, pages and commands").font(font(15.0)).desired_width(f32::INFINITY).margin(Margin::symmetric(10, 9)));
        if !std::mem::replace(&mut self.palette.opened, true) { r.request_focus(); }
        if r.changed() { self.palette.chosen = 0; }
        ui.add_space(6.0);
        let list = self.entries();
        let last = list.len().saturating_sub(1);
        if up { self.palette.chosen = if self.palette.chosen == 0 { last } else { self.palette.chosen - 1 }; }
        if down { self.palette.chosen = if self.palette.chosen >= last { 0 } else { self.palette.chosen + 1 }; }
        self.palette.chosen = self.palette.chosen.min(last);
        let mut pick = if r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) { list.get(self.palette.chosen).map(|e| e.pick.clone()) } else { None };
        if list.is_empty() { ui.label(egui::RichText::new("Nothing found.").color(c.faint)); }
        for (i, e) in list.iter().enumerate() {
            let (rect, r) = ui.allocate_exact_size(vec2(ui.available_width(), 32.0), Sense::click());
            r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &e.text));
            if r.hovered() && ui.input(|i| i.pointer.delta() != egui::Vec2::ZERO) { self.palette.chosen = i; }
            if i == self.palette.chosen { ui.painter().rect_filled(rect, 5.0, c.active); }
            self.icon(ui, pos2(rect.left() + 18.0, rect.center().y), e.icon, 15.0, c.icon);
            let g = ui.painter().layout_no_wrap(e.detail.clone(), font(12.0), c.faint);
            let end = rect.right() - 10.0 - g.size().x;
            ui.painter().galley(pos2(end, rect.center().y - g.size().y / 2.0), g, c.faint);
            line(ui, egui::Rect::from_min_max(pos2(rect.left() + 36.0, rect.top()), pos2(end - 10.0, rect.bottom())), &e.text, font(13.5), c.text, Align2::LEFT_CENTER);
            crate::view::mark(ui, &e.text, rect);
            if r.clicked() { pick = Some(e.pick.clone()); }
        }
        let Some(pick) = pick else { return };
        self.popup = None;
        self.focus_page();
        match pick { Pick::Tab(id) => self.activate(id), Pick::Go(url) => { self.open(Open::url(url)); } Pick::Do(a) => self.act(a) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn finds_by_words_in_any_order() {
        assert!(fits("tab new", "New tab") && fits("", "New tab") && !fits("new window", "New tab"));
        let mut names: Vec<_> = COMMANDS.iter().map(|c| c.1).collect();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), COMMANDS.len());
    }
}
