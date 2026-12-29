//! Everything Link draws: the bars, the sidebar, the start page, search results, settings and menus.
use egui::text::{CCursor, CCursorRange, LayoutJob, TextWrapping};
use egui::{Align2, Area, Color32, CornerRadius, CursorIcon, EmbeddedView, Frame, Id, Key, Margin, Modifiers, Order, Pos2, Rect, Response, ScrollArea, Sense, Stroke, StrokeKind, TextEdit, Ui, UiBuilder, Vec2, ViewportCommand, pos2, vec2};

use crate::app::{App, NoticeKind, Open, Overlay, Popup, TIP_NOT_NOW, search_query, size};
use crate::block::host;
use crate::engine::DownloadState;
use crate::shortcuts::Action;
use crate::store::{NEWTAB, Node, SETTINGS};
use crate::theme::{bold, font};
use crate::vpn;

const BAR: f32 = 40.0;
const RIBBON: f32 = 44.0;
const SIDE: f32 = 260.0;
const WINDOW_BUTTON: f32 = 46.0;
pub fn page_id() -> Id { Id::unique("page") }
pub fn address_id() -> Id { Id::unique("address") }
fn find_id() -> Id { Id::unique("find") }

/// Tells the tests where something is, so they can click it by name.
#[cfg(feature = "testing")]
pub(crate) fn mark(ui: &Ui, name: &str, rect: Rect) { if ui.clip_rect().contains(rect.center()) { ui.data_mut(|d| d.get_temp_mut_or_default::<Vec<(String, Rect)>>(Id::unique("marks")).push((name.to_owned(), rect))); } }
#[cfg(not(feature = "testing"))]
pub(crate) fn mark(_: &Ui, _: &str, _: Rect) {}
/// One line of text, cut off with "…" where the space ends.
pub(crate) fn line(ui: &Ui, rect: Rect, text: &str, f: egui::FontId, color: Color32, align: Align2) -> Rect {
    let mut job = LayoutJob::simple_singleline(text.replace('\n', " "), f, color);
    job.wrap = TextWrapping::truncate_at_width(rect.width().max(0.0));
    let g = ui.painter().layout_job(job);
    let at = align.align_size_within_rect(g.size(), rect);
    ui.painter().galley(at.min, g, color);
    at
}
pub(crate) fn inner(ui: &mut Ui, rect: Rect, salt: &str, add: impl FnOnce(&mut Ui)) {
    let mut child = ui.new_child(UiBuilder::new().id_salt(salt).max_rect(rect));
    child.set_clip_rect(rect.intersect(ui.clip_rect()));
    add(&mut child);
}

impl App {
    pub fn draw(&mut self, ui: &mut Ui) {
        let c = self.colors;
        let all = ui.max_rect();
        #[cfg(feature = "testing")]
        ui.data_mut(|d| d.remove_temp::<Vec<(String, Rect)>>(Id::unique("marks")));
        ui.painter().rect_filled(all, 0.0, c.bg);
        if ui.input(|i| i.pointer.any_pressed()) { crate::frame::focus(self.window); }
        if ui.input(|i| !i.events.is_empty()) { self.engine.cap.drawn(); }
        self.keys(ui);

        let mut page = all;
        if !self.fullscreen {
            let ribbon = Rect::from_min_size(all.min, vec2(RIBBON, all.height()));
            self.ribbon(ui, ribbon);
            let mut left = ribbon.right();
            if self.store.settings.sidebar_open {
                let side = Rect::from_min_size(pos2(left, all.top()), vec2(SIDE, all.height()));
                self.sidebar(ui, side);
                left = side.right();
            }
            let strip = Rect::from_min_max(pos2(left, all.top()), pos2(all.right(), all.top() + BAR));
            let header = strip.translate(vec2(0.0, BAR));
            self.strip(ui, strip);
            self.header(ui, header);
            page = Rect::from_min_max(pos2(left, header.bottom()), all.max);
        }
        if let Some(f) = self.find.take() { self.find = Some(f); page = self.find_bar(ui, page); }
        let ppp = ui.ctx().pixels_per_point();
        self.page_size = [(page.width() * ppp) as i32, (page.height() * ppp) as i32];
        self.content(ui, page);
        self.popups(ui);
        self.status(ui, all);
        self.show_notices(ui, all);
        self.rename_box(ui, all);
        self.ultra_box(ui, all);
        if ui.memory(|m| m.focused()).is_none() { self.settle_focus(); }
    }

    fn keys(&mut self, ui: &mut Ui) {
        if ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) { self.escape(); }
        let actions = ui.input_mut(crate::shortcuts::from_input);
        for a in actions { self.act(a); }
    }

    // ---------- small parts ----------
    pub(crate) fn icon(&mut self, ui: &Ui, center: Pos2, name: &str, size: f32, color: Color32) {
        if let Some(t) = self.icons.get(ui.ctx(), name, size) {
            let ppp = ui.ctx().pixels_per_point();
            let min = center - Vec2::splat(size / 2.0);
            let min = pos2((min.x * ppp).round() / ppp, (min.y * ppp).round() / ppp);
            ui.painter().image(t, Rect::from_min_size(min, Vec2::splat(size)), Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0)), color);
        }
    }
    pub(crate) fn image(&self, ui: &Ui, center: Pos2, size: f32, texture: egui::TextureId, tint: Color32) {
        ui.painter().image(texture, Rect::from_center_size(center, Vec2::splat(size)), Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0)), tint);
    }
    pub(crate) fn button(&mut self, ui: &Ui, id: impl std::hash::Hash + std::fmt::Debug, rect: Rect, icon: &str, size: f32, tip: &str, on: bool, enabled: bool) -> Response {
        let c = self.colors;
        let r = ui.interact(rect, ui.scope_id().with(("button", id)), if enabled { Sense::click() } else { Sense::hover() });
        r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, tip));
        mark(ui, tip, rect);
        if on { ui.painter().rect_filled(rect, 4.0, c.active); }
        if r.hovered() && enabled { ui.painter().rect_filled(rect, 4.0, c.hover); }
        let color = if !enabled { c.icon.gamma_multiply(0.35) } else if r.hovered() || on { c.text } else { c.icon };
        self.icon(ui, rect.center(), icon, size, color);
        if tip.is_empty() || self.popup.is_some() { r } else { r.on_hover_text(tip) }
    }
    pub(crate) fn text_button(&mut self, ui: &mut Ui, label: &str, primary: bool) -> Response {
        let c = self.colors;
        let g = ui.painter().layout_no_wrap(label.to_owned(), font(13.0), if primary { c.on_accent } else { c.text });
        let (rect, r) = ui.allocate_exact_size(g.size() + vec2(24.0, 12.0), Sense::click());
        r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, label));
        mark(ui, label, rect);
        let fill = if primary { if r.hovered() { c.accent.gamma_multiply(0.88) } else { c.accent } } else if r.hovered() { c.button_hover } else { c.button };
        ui.painter().rect(rect, 4.0, fill, if primary { Stroke::NONE } else { Stroke::new(1.0, c.border_strong) }, StrokeKind::Inside);
        ui.painter().galley(rect.center() - g.size() / 2.0, g, c.text);
        r
    }
    pub(crate) fn switch(&mut self, ui: &Ui, rect: Rect, name: &str, on: bool) -> bool {
        let c = self.colors;
        let r = ui.interact(rect, ui.scope_id().with(("switch", name)), Sense::click());
        r.widget_info(|| egui::WidgetInfo::selected(egui::Role::CheckBox, true, on, name));
        mark(ui, name, rect);
        ui.painter().rect_filled(rect, rect.height() / 2.0, if on { c.accent } else { c.border_strong });
        let x = if on { rect.right() - 11.0 } else { rect.left() + 11.0 };
        ui.painter().circle_filled(pos2(x, rect.center().y), 8.0, if on { c.on_accent } else { Color32::WHITE });
        r.on_hover_cursor(CursorIcon::PointingHand).clicked()
    }
    /// A row in a menu. Returns true when clicked.
    pub(crate) fn row(&mut self, ui: &mut Ui, icon: &str, label: &str, hint: &str, chosen: bool) -> bool {
        let c = self.colors;
        let (rect, r) = ui.allocate_exact_size(vec2(ui.available_width(), 30.0), Sense::click());
        r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, label));
        mark(ui, label, rect);
        if r.hovered() || chosen { ui.painter().rect_filled(rect, 4.0, if chosen { c.active } else { c.hover }); }
        if !icon.is_empty() { self.icon(ui, pos2(rect.left() + 17.0, rect.center().y), icon, 15.0, c.icon); }
        let hint_at = line(ui, rect.shrink2(vec2(10.0, 0.0)), hint, font(11.5), c.faint, Align2::RIGHT_CENTER);
        line(ui, Rect::from_min_max(pos2(rect.left() + if icon.is_empty() { 10.0 } else { 34.0 }, rect.top()), pos2(hint_at.left() - 8.0, rect.bottom())), label, font(13.0), c.text, Align2::LEFT_CENTER);
        r.clicked()
    }
    pub(crate) fn separator(&self, ui: &mut Ui) {
        let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 9.0), Sense::hover());
        ui.painter().hline(r.x_range(), r.center().y, Stroke::new(1.0, self.colors.border));
    }

    // ---------- left bar ----------
    fn ribbon(&mut self, ui: &mut Ui, rect: Rect) {
        let c = self.colors;
        ui.painter().rect_filled(rect, 0.0, c.side);
        ui.painter().vline(rect.right() - 0.5, rect.y_range(), Stroke::new(1.0, c.border));
        let slot = |y: f32| Rect::from_center_size(pos2(rect.center().x - 0.5, y), Vec2::splat(32.0));
        if self.button(ui, "side", slot(rect.top() + 20.0), "panel-left", 18.0, "Sidebar (Ctrl+B)", false, true).clicked() { self.act(Action::Sidebar); }
        let ultra = self.store.settings.ultra_saver;
        let top: [(&str, &str, Action, bool); 7] = [
            ("plus", "New tab (Ctrl+T)", Action::NewTab, false),
            ("incognito", "New private tab (Ctrl+Shift+N)", Action::PrivateTab, false),
            ("search", "Search your tabs (Ctrl+E)", Action::Palette, false),
            ("bookmark", "Bookmarks (Ctrl+Shift+O)", Action::Bookmarks, false),
            ("history", "History (Ctrl+H)", Action::History, false),
            ("download", "Downloads (Ctrl+J)", Action::Downloads, false),
            ("ram", if ultra { "Ultra RAM Saver is on" } else { "Ultra RAM Saver" }, Action::Escape, ultra),
        ];
        for (i, (icon, tip, action, on)) in top.into_iter().enumerate() {
            if self.button(ui, icon, slot(rect.top() + 64.0 + i as f32 * 36.0), icon, 18.0, tip, on, true).clicked() { if icon == "ram" { self.toggle_ultra(); } else { self.act(action); } }
        }
        if self.button(ui, "help", slot(rect.bottom() - 60.0), "help", 18.0, "Keyboard shortcuts", self.overlay == Overlay::Help, true).clicked() { self.overlay = if self.overlay == Overlay::Help { Overlay::None } else { Overlay::Help }; }
        if self.button(ui, "settings", slot(rect.bottom() - 24.0), "settings", 18.0, "Settings (Ctrl+,)", self.overlay == Overlay::Settings, true).clicked() { self.act(Action::Settings); }
    }

    // ---------- tabs ----------
    fn strip(&mut self, ui: &mut Ui, rect: Rect) {
        let c = self.colors;
        ui.painter().rect_filled(rect, 0.0, c.side);
        ui.painter().hline(rect.x_range(), rect.bottom() - 0.5, Stroke::new(1.0, c.border));
        // The free part of the bar moves the window.
        let drag = ui.interact(rect, Id::unique("titlebar"), Sense::click_and_drag());
        if drag.double_clicked() { let max = ui.input(|i| i.viewport().maximized).unwrap_or(false); ui.ctx().send_viewport_cmd(ViewportCommand::Maximized(!max)); }
        else if drag.drag_started() { ui.ctx().send_viewport_cmd(ViewportCommand::StartDrag); }
        self.window_buttons(ui, Rect::from_min_max(pos2(rect.right() - 3.0 * WINDOW_BUTTON, rect.top()), pos2(rect.right(), rect.bottom() - 1.0)));

        let room = Rect::from_min_max(pos2(rect.left() + 10.0, rect.top()), pos2(rect.right() - 3.0 * WINDOW_BUTTON - 46.0, rect.bottom()));
        let n = self.tabs.len().max(1) as f32;
        let share = (room.width() / n).floor();
        let compact = share < 100.0;
        let (wide, narrow) = if compact { (180.0f32.min(room.width()), 36.0) } else { (share.min(220.0), share.min(220.0)) };
        let at = self.tabs.iter().position(|t| t.id == self.active).unwrap_or(0);
        let total = wide + narrow * (n - 1.0);
        let left_of = |i: usize| i as f32 * narrow + if i > at { wide - narrow } else { 0.0 };
        let max_scroll = (total - room.width()).max(0.0);
        if ui.rect_contains_pointer(room) { let d = ui.input(|i| i.smooth_scroll_delta()); self.tab_scroll -= d.x + d.y; }
        if self.shown_tab != self.active { self.shown_tab = self.active; self.tab_scroll = self.tab_scroll.clamp(left_of(at) + wide - room.width(), left_of(at)); }
        self.tab_scroll = self.tab_scroll.clamp(0.0, max_scroll);

        let (mut activate, mut close, mut menu, mut mute, mut moved) = (None, None, None, None, None);
        let clip = ui.clip_rect();
        ui.set_clip_rect(room.expand2(vec2(1.0, 0.0)).intersect(clip));
        for i in 0..self.tabs.len() {
            let x = room.left() - self.tab_scroll + left_of(i);
            let w = if i == at { wide } else { narrow };
            if x + w < room.left() || x > room.right() { continue; }
            let tab = Rect::from_min_size(pos2(x, rect.bottom() - 32.0), vec2(w, 32.0));
            let t = &self.tabs[i];
            let (id, active, waits, audible, muted, loading, private) = (t.id, i == at, t.waits(), t.audible, t.muted, t.loading, t.private);
            let (title, url, is_new) = (t.title.clone(), t.url.clone(), t.is_internal());
            let r = ui.interact(tab, Id::unique(("tab", id)), Sense::click_and_drag());
            r.widget_info(|| egui::WidgetInfo::selected(egui::Role::Tab, true, active, &title));
            if active {
                let shape = CornerRadius { nw: 8, ne: 8, sw: 0, se: 0 };
                ui.painter().rect(tab, shape, c.bg, Stroke::new(1.0, c.border), StrokeKind::Inside);
                ui.painter().rect_filled(Rect::from_min_max(pos2(tab.left() + 1.0, tab.bottom() - 2.0), pos2(tab.right() - 1.0, tab.bottom())), 0.0, c.bg);
            } else {
                if r.hovered() { ui.painter().rect_filled(Rect::from_min_max(tab.min + vec2(2.0, 3.0), tab.max - vec2(2.0, 4.0)), 4.0, c.hover); }
                if i + 1 != at { ui.painter().vline(tab.right(), tab.center().y - 7.0..=tab.center().y + 7.0, Stroke::new(1.0, c.border)); }
            }
            let fade = if waits && !active { 0.6 } else { 1.0 };
            let small = w < 60.0;
            let icon_at = if small { tab.center() } else { pos2(tab.left() + 19.0, tab.center().y) };
            if loading { self.spinner(ui, icon_at); }
            else if private { self.icon(ui, icon_at, "incognito", 15.0, c.text.gamma_multiply(fade)); }
            else if let (true, Some(l)) = (is_new, &self.logo) { self.image(ui, icon_at, 15.0, l.id(), Color32::WHITE); }
            else if let Some(tex) = self.tab_icon(i) { self.image(ui, icon_at, 16.0, tex, Color32::WHITE.gamma_multiply(fade)); }
            else { self.icon(ui, icon_at, "globe", 14.0, c.faint.gamma_multiply(fade)); }
            if !small {
                let mut right = tab.right() - 8.0;
                if active || r.hovered() || ui.rect_contains_pointer(tab) {
                    let b = Rect::from_center_size(pos2(right - 9.0, tab.center().y), Vec2::splat(18.0));
                    if self.button(ui, ("close", id), b, "x", 14.0, "", false, true).clicked() { close = Some(id); }
                    right -= 22.0;
                }
                if audible || muted {
                    let b = Rect::from_center_size(pos2(right - 9.0, tab.center().y), Vec2::splat(18.0));
                    if self.button(ui, ("sound", id), b, if muted { "volume-x" } else { "volume-2" }, 13.0, "", false, true).clicked() { mute = Some(id); }
                    right -= 22.0;
                }
                line(ui, Rect::from_min_max(pos2(tab.left() + 34.0, tab.top()), pos2(right, tab.bottom())), &title, font(13.0), if active { c.text } else { c.muted.gamma_multiply(fade) }, Align2::LEFT_CENTER);
            }
            if r.is_pointer_button_down_on() && ui.input(|i| i.pointer.primary_pressed()) { activate = Some(id); }
            if r.middle_clicked() { close = Some(id); }
            if r.secondary_clicked() { menu = Some((id, r.interact_pointer_pos().unwrap_or(tab.left_bottom()))); }
            if r.dragged() && let Some(p) = ui.input(|i| i.pointer.interact_pos()) {
                let slot = (p.x - room.left() + self.tab_scroll).max(0.0);
                let to = (0..self.tabs.len()).rev().find(|k| slot >= left_of(*k)).unwrap_or(0);
                // Only once the pointer is past the middle of where the tab would land, so it can't flip back and forth.
                let past = slot > left_of(to) + narrow / 2.0;
                let to = if to > i && !past { to - 1 } else if to < i && past { to + 1 } else { to };
                if to != i { moved = Some((i, to)); }
            }
            if !r.dragged() && self.popup.is_none() { r.on_hover_text(format!("{title}\n{url}")); }
        }
        ui.set_clip_rect(clip);
        let plus = Rect::from_center_size(pos2((room.left() + total - self.tab_scroll).min(room.right()) + 20.0, rect.center().y + 2.0), Vec2::splat(28.0));
        if self.button(ui, "strip-plus", plus, "plus", 16.0, "New tab (Ctrl+T)", false, true).clicked() { self.act(Action::NewTab); }
        if let Some((from, to)) = moved { self.move_tab(from, to); }
        if let Some(id) = mute && let Some(t) = self.tab_mut(id) { t.muted ^= true; if let Some(p) = &t.page { p.mute(t.muted); } }
        if let Some((id, p)) = menu { self.popup = Some((Popup::Tab(id), p)); self.popup_anchor = Rect::NOTHING; }
        if let Some(id) = close { self.close(id); } else if let Some(id) = activate { if id != self.active || self.overlay != Overlay::None { self.activate(id); } }
    }
    fn spinner(&mut self, ui: &Ui, center: Pos2) {
        let t = ui.input(|i| i.time);
        let start = (t * 8.0).floor() as f32 * std::f32::consts::TAU / 12.0;
        let points: Vec<Pos2> = (0..=18).map(|i| center + 6.0 * Vec2::angled(start + i as f32 * 0.25)).collect();
        ui.painter().add(egui::Shape::line(points, Stroke::new(1.75, self.colors.muted)));
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(125)); // a few steps a second costs next to nothing
    }
    fn window_buttons(&mut self, ui: &mut Ui, rect: Rect) {
        let c = self.colors;
        let maximized = ui.input(|i| i.viewport().maximized).unwrap_or(false);
        for (i, name) in ["Minimize", if maximized { "Restore" } else { "Maximize" }, "Close"].into_iter().enumerate() {
            let b = Rect::from_min_size(rect.min + vec2(i as f32 * WINDOW_BUTTON, 0.0), vec2(WINDOW_BUTTON, rect.height()));
            let r = ui.interact(b, Id::unique(("window", i)), Sense::click());
            r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, name));
            if r.hovered() { ui.painter().rect_filled(b, 0.0, if i == 2 { Color32::from_rgb(0xc4, 0x2b, 0x1c) } else { c.hover }); }
            let s = Stroke::new(1.0, if i == 2 && r.hovered() { Color32::WHITE } else { c.text });
            let m = Rect::from_center_size(b.center().round(), Vec2::splat(10.0));
            match i {
                0 => { ui.painter().hline(m.x_range(), m.center().y, s); }
                1 if maximized => {
                    ui.painter().rect_stroke(Rect::from_min_max(m.min + vec2(0.0, 2.0), m.max - vec2(2.0, 0.0)), 1.0, s, StrokeKind::Middle);
                    ui.painter().add(egui::Shape::line(vec![m.min + vec2(2.0, 2.0), m.min + vec2(2.0, 0.0), m.right_top(), m.right_bottom() - vec2(0.0, 2.0), m.right_bottom() - vec2(2.0, 2.0)], s));
                }
                1 => { ui.painter().rect_stroke(m, 1.0, s, StrokeKind::Middle); }
                _ => { ui.painter().line_segment([m.left_top(), m.right_bottom()], s); ui.painter().line_segment([m.right_top(), m.left_bottom()], s); }
            }
            if r.clicked() { ui.ctx().send_viewport_cmd(match i { 0 => ViewportCommand::Minimized(true), 1 => ViewportCommand::Maximized(!maximized), _ => ViewportCommand::Close }); }
        }
    }

    // ---------- address bar ----------
    fn header(&mut self, ui: &mut Ui, rect: Rect) {
        let c = self.colors;
        ui.painter().rect_filled(rect, 0.0, c.bg);
        ui.painter().hline(rect.x_range(), rect.bottom() - 0.5, Stroke::new(1.0, c.border));
        let y = rect.center().y;
        let slot = |x: f32| Rect::from_center_size(pos2(x, y), Vec2::splat(28.0));
        let Some(t) = self.current() else { return };
        let (back, forward, loading, internal, url, blocked, private) = (t.can_back(), t.can_forward(), t.loading, t.is_internal(), t.url.clone(), t.blocked, t.private);
        if self.button(ui, "back", slot(rect.left() + 22.0), "arrow-left", 17.0, "Back (Alt+←)", false, back).clicked() { self.back(); }
        if self.button(ui, "forward", slot(rect.left() + 54.0), "arrow-right", 17.0, "Forward (Alt+→)", false, forward).clicked() { self.forward(); }
        if self.button(ui, "reload", slot(rect.left() + 86.0), if loading { "x" } else { "rotate-cw" }, 16.0, if loading { "Stop" } else { "Reload (Ctrl+R)" }, false, true).clicked() {
            if loading { if let Some(p) = self.current().and_then(|t| t.page.as_ref()) { p.stop(); } } else { self.reload(false); }
        }
        let menu = slot(rect.right() - 22.0);
        if self.button(ui, "menu", menu, "more-vertical", 17.0, "Menu", self.is_open(Popup::Menu), true).clicked() { self.toggle(Popup::Menu, menu); }
        let shield = slot(rect.right() - 54.0);
        let on = self.store.settings.adblock.enabled && !self.store.settings.allowed_sites.contains(&host(&url));
        if self.button(ui, "shield", shield, if on { "shield" } else { "shield-off" }, 17.0, "Link Protect", self.is_open(Popup::Shield), true).clicked() { self.toggle(Popup::Shield, shield); }
        if blocked > 0 && on {
            let text = if blocked > 99 { "99+".into() } else { blocked.to_string() };
            let g = ui.painter().layout_no_wrap(text, bold(9.0), c.on_accent);
            let b = Rect::from_center_size(shield.center() + vec2(9.0, -8.0), vec2((g.size().x + 6.0).max(13.0), 13.0));
            ui.painter().rect_filled(b, 6.5, c.accent);
            ui.painter().galley(b.center() - g.size() / 2.0, g, c.on_accent);
        }

        let b = slot(rect.right() - 86.0);
        if self.button(ui, "vpn", b, "globe-lock", 17.0, "VPN", self.is_open(Popup::Vpn), true).clicked() { self.toggle(Popup::Vpn, b); }
        let dot = match self.vpn.0 { vpn::State::Off => None, vpn::State::On => Some(c.green), vpn::State::Connecting(_) => Some(c.faint), vpn::State::Failed(_) => Some(c.red) };
        if let Some(d) = dot { ui.painter().circle(b.center() + vec2(8.0, -7.0), 4.5, d, Stroke::new(1.5, c.bg)); }
        let mut end = rect.right() - 110.0;
        if !self.running.low_memory && self.store.settings.extensions.iter().any(|e| e.enabled) {
            let b = slot(rect.right() - 118.0);
            if self.button(ui, "extensions", b, "puzzle", 17.0, "Extensions", self.is_open(Popup::Extensions), true).clicked() { self.toggle(Popup::Extensions, b); }
            end -= 32.0;
        }
        if let Some(id) = self.offered_extension() {
            let b = Rect::from_min_max(pos2(end - 96.0, y - 14.0), pos2(end, y + 14.0));
            inner(ui, b, "offer", |ui| if self.text_button(ui, if self.installing { "Adding…" } else { "Add to Link" }, true).clicked() { self.add_from_store(&id); });
            end -= 104.0;
        }
        let field = Rect::from_min_max(pos2(rect.left() + 110.0, y - 14.0), pos2(end, y + 14.0));
        ui.painter().rect(field, 6.0, c.field, Stroke::new(1.0, if self.editing { c.border_strong } else { c.border }), StrokeKind::Inside);
        let first = Rect::from_center_size(pos2(field.left() + 16.0, y), Vec2::splat(22.0));
        let kind = if private { ("incognito", "Private tab") } else if self.editing || internal { ("search", "Choose the search engine") } else if url.starts_with("https:") { ("lock", "The connection is encrypted") } else { ("lock-open", "Not secure") };
        if self.button(ui, "engine", first, kind.0, 14.0, kind.1, false, true).clicked() { self.toggle(Popup::Engines, first); }
        let mut right = field.right() - 8.0;
        if !internal {
            let star = Rect::from_center_size(pos2(field.right() - 16.0, y), Vec2::splat(22.0));
            let marked = self.store.bookmark_of(&url).is_some();
            if self.button(ui, "star", star, "star", 14.0, if marked { "Remove the bookmark (Ctrl+D)" } else { "Bookmark this page (Ctrl+D)" }, marked, true).clicked() { self.star(); }
            right -= 24.0;
        }
        if !self.logins_here().is_empty() {
            let b = Rect::from_center_size(pos2(right - 10.0, y), Vec2::splat(22.0));
            if self.button(ui, "logins", b, "key", 14.0, "Fill in your saved login", self.is_open(Popup::Logins), true).clicked() { self.toggle(Popup::Logins, b); }
            right -= 24.0;
        }
        self.address_field(ui, Rect::from_min_max(pos2(field.left() + 30.0, field.top()), pos2(right, field.bottom())), field, &url);
    }

    fn address_field(&mut self, ui: &mut Ui, rect: Rect, field: Rect, url: &str) {
        let c = self.colors;
        let id = address_id();
        if !self.editing {
            self.address = if url.starts_with(NEWTAB) { String::new() } else if let Some(q) = search_query(url) { q } else { url.trim_start_matches("https://").trim_end_matches('/').to_owned() };
        }
        let mut step = 0i32;
        if self.editing && !self.suggestions.is_empty() {
            ui.input_mut(|i| { if i.consume_key(Modifiers::NONE, Key::ArrowDown) { step = 1; } if i.consume_key(Modifiers::NONE, Key::ArrowUp) { step = -1; } });
        }
        let hint = format!("Search with {} or type an address", self.store.engine().name);
        let r = ui.put(rect, TextEdit::singleline(&mut self.address).id(id).font(font(13.5)).text_color(if self.editing { c.text } else { c.muted }).hint_text(egui::RichText::new(hint).color(c.faint)).frame(Frame::NONE).margin(Margin::symmetric(2, 0)).align(Align2::LEFT_CENTER).desired_width(rect.width()));
        if std::mem::take(&mut self.focus_address) { crate::frame::focus(self.window); r.request_focus(); self.editing = true; self.select_address(ui, url); }
        else if r.gained_focus() { self.editing = true; self.popup = None; self.select_address(ui, url); }
        if r.changed() { self.suggest(); }
        if step != 0 {
            let n = self.suggestions.len() as i32;
            let next = (self.selected.map_or(if step > 0 { -1 } else { n }, |s| s as i32) + step).rem_euclid(n) as usize;
            self.selected = Some(next);
            let s = &self.suggestions[next];
            self.address = if s.go.starts_with("tab:") { s.text.clone() } else { s.go.clone() };
            if let Some(mut st) = TextEdit::load_state(ui.ctx(), id) { st.cursor.set_char_range(Some(CCursorRange::one(CCursor::new(self.address.chars().count())))); TextEdit::store_state(ui.ctx(), id, st); }
        }
        if r.lost_focus() && self.editing {
            if ui.input(|i| i.key_pressed(Key::Enter)) {
                let new_tab = ui.input(|i| i.modifiers.alt);
                let go = self.selected.and_then(|i| self.suggestions.get(i)).map(|s| s.go.clone()).unwrap_or_else(|| self.address.clone());
                self.suggestions.clear();
                self.editing = false;
                if go.trim().is_empty() { self.focus_page(); } else { self.pick(&go, new_tab); }
            } else if !ui.rect_contains_pointer(Rect::from_min_size(field.min, vec2(field.width(), 400.0))) || self.suggestions.is_empty() { self.editing = false; self.suggestions.clear(); }
        }
        if self.editing && !self.suggestions.is_empty() { self.suggestion_list(ui, field); }
    }
    fn select_address(&mut self, ui: &Ui, url: &str) {
        self.address = if url.starts_with(NEWTAB) { String::new() } else { search_query(url).unwrap_or_else(|| url.to_owned()) };
        let mut st = TextEdit::load_state(ui.ctx(), address_id()).unwrap_or_default();
        st.cursor.set_char_range(Some(CCursorRange::two(CCursor::new(0), CCursor::new(self.address.chars().count()))));
        TextEdit::store_state(ui.ctx(), address_id(), st);
        self.suggestions.clear();
        self.selected = None;
    }
    fn suggestion_list(&mut self, ui: &mut Ui, field: Rect) {
        let mut picked = None;
        let shown = self.card(ui, "suggestions", field.left_bottom() + vec2(0.0, 4.0), field.width(), |app, ui| {
            ui.spacing_mut().item_spacing.y = 1.0;
            for (i, s) in app.suggestions.clone().into_iter().enumerate() { if app.row(ui, s.icon, &s.text, &s.detail, app.selected == Some(i)) { picked = Some(s.go); } }
        });
        if let Some(go) = picked {
            let new_tab = ui.input(|i| i.modifiers.ctrl);
            self.editing = false;
            self.suggestions.clear();
            ui.memory_mut(|m| m.surrender_focus(address_id()));
            self.pick(&go, new_tab);
        } else if ui.input(|i| i.pointer.any_pressed()) && ui.input(|i| i.pointer.interact_pos()).is_some_and(|p| !shown.contains(p) && !field.contains(p)) { self.editing = false; self.suggestions.clear(); }
    }

    // ---------- find ----------
    pub fn close_find(&mut self) { self.find = None; if let Some(p) = self.current().and_then(|t| t.page.as_ref()) { p.stop_find(); } self.focus_page(); }
    fn find_bar(&mut self, ui: &mut Ui, page: Rect) -> Rect {
        let c = self.colors;
        let bar = Rect::from_min_size(page.min, vec2(page.width(), 38.0));
        ui.painter().rect_filled(bar, 0.0, c.side);
        ui.painter().hline(bar.x_range(), bar.bottom() - 0.5, Stroke::new(1.0, c.border));
        let mut f = self.find.take().unwrap_or_default();
        let r = ui.put(Rect::from_min_size(bar.min + vec2(12.0, 7.0), vec2(240.0, 24.0)), TextEdit::singleline(&mut f.text).id(find_id()).hint_text("Find in page").font(font(13.0)).margin(Margin::symmetric(8, 3)));
        if std::mem::take(&mut f.focus) { crate::frame::focus(self.window); r.request_focus(); }
        let enter = r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
        let slot = |x: f32| Rect::from_center_size(pos2(bar.left() + x, bar.center().y), Vec2::splat(26.0));
        let up = self.button(ui, "find-up", slot(276.0), "chevron-up", 15.0, "Previous", false, true).clicked() || (enter && ui.input(|i| i.modifiers.shift));
        let down = self.button(ui, "find-down", slot(304.0), "chevron-down", 15.0, "Next", false, true).clicked() || (enter && !ui.input(|i| i.modifiers.shift));
        let text = if f.sent.is_empty() { String::new() } else if f.total == 0 { "No results".into() } else { format!("{} of {}", f.current.max(1), f.total) };
        line(ui, Rect::from_min_size(pos2(bar.left() + 326.0, bar.top()), vec2(140.0, 38.0)), &text, font(12.5), c.muted, Align2::LEFT_CENTER);
        let close = self.button(ui, "find-close", Rect::from_center_size(pos2(bar.right() - 20.0, bar.center().y), Vec2::splat(26.0)), "x", 15.0, "Close (Esc)", false, true).clicked();
        if enter { r.request_focus(); }
        if let Some(p) = self.current().and_then(|t| t.page.as_ref()) {
            if f.text != f.sent { if f.text.is_empty() { p.stop_find(); } else { p.find(&f.text, true, &self.events); } f.sent = f.text.clone(); f.total = 0; }
            else if (up || down) && !f.text.is_empty() { p.find("", down, &self.events); }
        }
        self.find = Some(f);
        if close { self.close_find(); }
        Rect::from_min_max(pos2(page.left(), bar.bottom()), page.max)
    }

    // ---------- the page ----------
    fn content(&mut self, ui: &mut Ui, rect: Rect) {
        match self.overlay { Overlay::Welcome => return self.welcome(ui, rect), Overlay::Settings => return self.settings(ui, rect), Overlay::Help => return self.help(ui, rect), Overlay::None => {} }
        self.page_rect = rect;
        let Some(t) = self.current() else { return };
        if t.page.is_some() { ui.put(rect, EmbeddedView::new(page_id()).above()); }
        else if t.is_new() { self.start_page(ui, rect); }
        else if t.search.is_some() { self.results(ui, rect); }
        else {
            let text = t.problem.clone().unwrap_or_else(|| "This tab hasn’t loaded yet.".into());
            let (mut again, missing) = (false, text == crate::engine::MISSING);
            inner(ui, Rect::from_center_size(rect.center(), vec2(420.0, 160.0)), "problem", |ui| ui.vertical_centered(|ui| {
                ui.label(egui::RichText::new("This page can’t be shown").font(bold(18.0)));
                ui.label(egui::RichText::new(text).color(self.colors.muted));
                ui.add_space(8.0);
                if missing && self.text_button(ui, "Get it from Microsoft", true).clicked() { crate::system::open(crate::engine::GET_IT); }
                again = self.text_button(ui, "Try again", !missing).clicked();
            }).inner);
            if again { self.reload(false); }
        }
    }

    fn start_page(&mut self, ui: &mut Ui, rect: Rect) {
        let c = self.colors;
        let top = rect.top() + (rect.height() * 0.2).max(30.0);
        let mid = rect.center().x;
        let g = ui.painter().layout_no_wrap("Link".into(), bold(30.0), c.text);
        let w = g.size().x + 48.0;
        if let Some(l) = &self.logo { self.image(ui, pos2(mid - w / 2.0 + 18.0, top + 20.0), 36.0, l.id(), Color32::WHITE); }
        ui.painter().galley(pos2(mid - w / 2.0 + 48.0, top + 20.0 - g.size().y / 2.0), g, c.text);
        let private = self.current().is_some_and(|t| t.private);
        if private { line(ui, Rect::from_center_size(pos2(mid, top + 54.0), vec2(rect.width() - 40.0, 20.0)), "Private tab. Nothing you do here is kept once you close your private tabs.", font(13.0), c.muted, Align2::CENTER_CENTER); }
        let field = Rect::from_center_size(pos2(mid, top + 96.0), vec2(560.0f32.min(rect.width() - 40.0), 44.0));
        ui.painter().rect(field, 8.0, c.field, Stroke::new(1.0, c.border_strong), StrokeKind::Inside);
        self.icon(ui, pos2(field.left() + 22.0, field.center().y), "search", 17.0, c.icon);
        let hint = format!("Search with {} or type an address", self.store.engine().name);
        let r = ui.put(Rect::from_min_max(field.min + vec2(40.0, 0.0), field.max - vec2(12.0, 0.0)), TextEdit::singleline(&mut self.start_query).id(Id::unique("start")).font(font(15.0)).hint_text(egui::RichText::new(hint).color(c.faint)).frame(Frame::NONE).align(Align2::LEFT_CENTER).desired_width(field.width() - 52.0));
        if r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) && !self.start_query.trim().is_empty() { let q = std::mem::take(&mut self.start_query); self.enter(&q, false); return; }

        let mut sites = if private { vec![] } else { self.store.top_sites(8) };
        if !private {
            let mut marks = vec![];
            self.store.bookmarks.links(&mut marks);
            for b in marks { let u = b.url.clone().unwrap_or_default(); if sites.len() < 8 && u.starts_with("http") && !sites.iter().any(|(s, _)| host(s) == host(&u)) { sites.push((u, b.title.clone())); } }
        }
        let cols = ((field.width() + 12.0) / 140.0).floor().max(1.0) as usize;
        let cell = vec2((field.width() - (cols - 1) as f32 * 12.0) / cols as f32, 76.0);
        for (i, (url, _)) in sites.into_iter().enumerate() {
            let min = pos2(field.left() + (i % cols) as f32 * (cell.x + 12.0), field.bottom() + 28.0 + (i / cols) as f32 * (cell.y + 12.0));
            let b = Rect::from_min_size(min, cell);
            let r = ui.interact(b, Id::unique(("site", i)), Sense::click()).on_hover_cursor(CursorIcon::PointingHand);
            ui.painter().rect(b, 8.0, if r.hovered() { c.button_hover } else { c.side }, Stroke::new(1.0, c.border), StrokeKind::Inside);
            let at = pos2(b.center().x, b.top() + 28.0);
            match self.site_icon(&url) { Some(t) => self.image(ui, at, 22.0, t, Color32::WHITE), None => self.icon(ui, at, "globe", 20.0, c.icon) }
            line(ui, Rect::from_min_max(pos2(b.left() + 8.0, b.bottom() - 28.0), b.max - vec2(8.0, 8.0)), host(&url).trim_start_matches("www."), font(12.5), c.muted, Align2::CENTER_CENTER);
            if r.clicked() { if ui.input(|i| i.modifiers.ctrl) { self.open(Open { url, background: true, ..Default::default() }); } else { self.go(&url); } }
            else if r.middle_clicked() { self.open(Open { url, background: true, ..Default::default() }); }
        }
    }

    fn results(&mut self, ui: &mut Ui, rect: Rect) {
        let c = self.colors;
        let id = self.active;
        let Some(mut s) = self.tab_mut(id).and_then(|t| t.search.take()) else { return };
        let (mut go, mut again, mut more) = (None, false, false);
        inner(ui, rect, "results", |ui| { ScrollArea::vertical().id_salt(("results", id, &s.query)).auto_shrink(false).show(ui, |ui| {
            let width = 640.0f32.min(rect.width() - 60.0);
            ui.horizontal_top(|ui| {
                ui.add_space(30.0);
                ui.vertical(|ui| {
                    ui.set_width(width);
                    ui.add_space(24.0);
                    if let Some(card) = &mut s.card {
                        let (to, shown) = self.draw_card(ui, card, width);
                        if let Some(q) = to { go = Some((q, false)); }
                        if shown { ui.add_space(18.0); }
                    }
                    match &s.state {
                        None => { ui.add_space(20.0); let (r, _) = ui.allocate_exact_size(vec2(width, 30.0), Sense::hover()); self.spinner(ui, r.left_center() + vec2(8.0, 0.0)); line(ui, r.translate(vec2(28.0, 0.0)), "Searching…", font(14.0), c.muted, Align2::LEFT_CENTER); }
                        Some(Err(e)) => {
                            ui.label(egui::RichText::new("Search isn’t available right now").font(bold(18.0)));
                            ui.label(egui::RichText::new(e).color(c.muted));
                            ui.add_space(6.0);
                            again = self.text_button(ui, "Try again", true).clicked();
                        }
                        Some(Ok(all)) => {
                            if let Some(a) = &all.article {
                                Frame::NONE.fill(c.side).stroke(Stroke::new(1.0, c.border)).corner_radius(8.0).inner_margin(16.0).show(ui, |ui| {
                                    ui.set_width(width - 34.0);
                                    ui.label(egui::RichText::new(&a.title).font(bold(18.0)));
                                    if !a.about.is_empty() { ui.label(egui::RichText::new(&a.about).color(c.muted)); }
                                    ui.label(egui::RichText::new(&a.text).size(13.5));
                                    if ui.link(egui::RichText::new("Wikipedia").color(c.text).underline()).clicked() { go = Some((a.url.clone(), false)); }
                                });
                                ui.add_space(18.0);
                            }
                            if all.hits.is_empty() && all.question {
                                ui.label(egui::RichText::new("DuckDuckGo wants to check that you’re a person").font(bold(18.0)));
                                ui.label(egui::RichText::new("Link’s results come from there, and it got many searches from your connection. Try again in a while, or search on its own page.").color(c.muted));
                                ui.add_space(6.0);
                                if self.text_button(ui, "Open in DuckDuckGo", true).clicked() { go = Some((format!("https://duckduckgo.com/?q={}", crate::net::encode(&s.query)), false)); }
                                ui.add_space(10.0);
                            } else if all.hits.is_empty() { ui.label(egui::RichText::new("Nothing found").font(bold(18.0))); }
                            for h in &all.hits {
                                let site = host(&h.url);
                                let (r, _) = ui.allocate_exact_size(vec2(width, 18.0), Sense::hover());
                                match self.site_icon(&h.url) { Some(t) => self.image(ui, r.left_center() + vec2(8.0, 0.0), 14.0, t, Color32::WHITE), None => self.icon(ui, r.left_center() + vec2(8.0, 0.0), "globe", 13.0, c.faint) }
                                line(ui, Rect::from_min_max(r.min + vec2(24.0, 0.0), r.max), site.trim_start_matches("www."), font(12.5), c.muted, Align2::LEFT_CENTER);
                                let title = ui.add(egui::Label::new(egui::RichText::new(&h.title).font(bold(16.5)).color(c.text)).sense(Sense::click())).on_hover_cursor(CursorIcon::PointingHand);
                                if title.hovered() { ui.painter().hline(title.rect.x_range(), title.rect.bottom() - 1.0, Stroke::new(1.0, c.text)); }
                                if title.clicked() { go = Some((h.url.clone(), ui.input(|i| i.modifiers.ctrl))); }
                                if title.middle_clicked() { go = Some((h.url.clone(), true)); }
                                if !h.text.is_empty() { ui.label(egui::RichText::new(&h.text).size(13.5).color(c.muted)); }
                                ui.add_space(16.0);
                            }
                            if all.next.is_some() { more = self.text_button(ui, if s.loading_more { "Loading…" } else { "More results" }, false).clicked(); ui.add_space(16.0); }
                            if !all.related.is_empty() {
                                ui.label(egui::RichText::new("Related searches").font(bold(14.0)));
                                ui.horizontal_wrapped(|ui| for q in &all.related { if self.text_button(ui, q, false).clicked() { go = Some((q.clone(), false)); } });
                            }
                            ui.add_space(40.0);
                        }
                    }
                });
            });
        }); });
        if let Some(t) = self.tab_mut(id) { t.search = Some(s); }
        if again { self.reload(false); }
        if more { self.more_results(); }
        if let Some((url, new)) = go {
            if new { self.open(Open { url, background: true, ..Default::default() }); }
            else if url.starts_with("http") { self.go(&url); }
            else { let e = format!("link://search/?q={}", crate::net::encode(&url)); self.go(&e); }
        }
    }

    // ---------- sidebar ----------
    fn sidebar(&mut self, ui: &mut Ui, rect: Rect) {
        let c = self.colors;
        ui.painter().rect_filled(rect, 0.0, c.side);
        ui.painter().vline(rect.right() - 0.5, rect.y_range(), Stroke::new(1.0, c.border));
        ui.painter().hline(rect.x_range(), rect.top() + BAR - 0.5, Stroke::new(1.0, c.border));
        for (i, (view, icon, tip)) in [("bookmarks", "bookmark", "Bookmarks"), ("tabs", "tabs", "Open tabs"), ("history", "history", "History"), ("downloads", "download", "Downloads")].into_iter().enumerate() {
            let b = Rect::from_center_size(pos2(rect.left() + 24.0 + i as f32 * 34.0, rect.top() + 20.0), Vec2::splat(28.0));
            let on = self.store.settings.sidebar_view == view;
            if self.button(ui, ("side", view), b, icon, 16.0, tip, on, true).clicked() && !on { self.store.settings.sidebar_view = view.into(); self.query.clear(); self.store.touch(SETTINGS); }
        }
        if self.button(ui, "side-close", Rect::from_center_size(pos2(rect.right() - 22.0, rect.top() + 20.0), Vec2::splat(28.0)), "x", 16.0, "Close the sidebar (Ctrl+B)", false, true).clicked() { self.act(Action::Sidebar); }
        let view = self.store.settings.sidebar_view.clone();
        let mut body = Rect::from_min_max(pos2(rect.left() + 8.0, rect.top() + BAR + 8.0), rect.max - vec2(8.0, 0.0));
        if view != "downloads" {
            let hint = match view.as_str() { "tabs" => "Search tabs", "history" => "Search history", _ => "Search bookmarks" };
            let width = if view == "bookmarks" { body.width() - 34.0 } else { body.width() };
            ui.put(Rect::from_min_size(body.min, vec2(width, 28.0)), TextEdit::singleline(&mut self.query).id(Id::unique("side-search")).hint_text(egui::RichText::new(hint).color(c.faint)).font(font(13.0)).margin(Margin::symmetric(8, 5)));
            if view == "bookmarks" && self.button(ui, "new-folder", Rect::from_min_size(pos2(body.right() - 28.0, body.top()), Vec2::splat(28.0)), "folder-plus", 16.0, "New folder", false, true).clicked() { self.renaming = Some(("+root".into(), String::new())); }
            body.min.y += 36.0;
        }
        inner(ui, body, "side-body", |ui| match view.as_str() { "tabs" => self.side_tabs(ui), "history" => self.side_history(ui), "downloads" => self.side_downloads(ui), _ => self.side_bookmarks(ui) });
    }
    fn empty(&self, ui: &mut Ui, text: &str) { ui.add_space(24.0); ui.vertical_centered(|ui| ui.label(egui::RichText::new(text).color(self.colors.faint).size(13.0))); }

    /// A line in the sidebar: (clicked, wants a new tab, right-clicked, small button clicked)
    fn side_row(&mut self, ui: &mut Ui, id: Id, indent: f32, icon: Result<Option<egui::TextureId>, &str>, label: &str, on: bool, small: &str) -> (Response, bool) {
        let c = self.colors;
        let (_, rect) = ui.allocate_space(vec2(ui.available_width(), 28.0));
        let r = ui.interact(rect, id, Sense::click_and_drag());
        r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, label));
        mark(ui, label, rect);
        let over = ui.rect_contains_pointer(rect);
        if on { ui.painter().rect_filled(rect, 4.0, c.active); } else if over { ui.painter().rect_filled(rect, 4.0, c.hover); }
        let at = pos2(rect.left() + 14.0 + indent, rect.center().y);
        match icon { Ok(Some(t)) => self.image(ui, at, 14.0, t, Color32::WHITE), Ok(None) => self.icon(ui, at, "globe", 14.0, c.faint), Err(name) => self.icon(ui, at, name, 15.0, c.icon) }
        let mut right = rect.right() - 6.0;
        let mut hit = false;
        if over && !small.is_empty() { hit = self.button(ui, (id, "small"), Rect::from_center_size(pos2(right - 9.0, rect.center().y), Vec2::splat(20.0)), small, 13.0, "", false, true).clicked(); right -= 24.0; }
        line(ui, Rect::from_min_max(pos2(at.x + 14.0, rect.top()), pos2(right, rect.bottom())), label, font(13.0), c.text, Align2::LEFT_CENTER);
        (r, hit)
    }

    fn side_bookmarks(&mut self, ui: &mut Ui) {
        let mut acts = vec![];
        let root = std::mem::take(&mut self.store.bookmarks);
        let q = self.query.to_lowercase();
        ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            if root.kids().is_empty() { self.empty(ui, "No bookmarks yet.\nPress Ctrl+D to bookmark a page."); }
            if q.is_empty() { for n in root.kids() { self.bookmark(ui, n, 0.0, &mut acts); } }
            else {
                let mut all = vec![];
                root.links(&mut all);
                for n in all.into_iter().filter(|n| n.title.to_lowercase().contains(&q) || n.url.as_deref().unwrap_or("").contains(&q)) { self.bookmark(ui, n, 0.0, &mut acts); }
            }
            ui.add_space(40.0);
        });
        self.store.bookmarks = root;
        for a in acts { match a {
            Mark::Go(url, false) => self.go(&url),
            Mark::Go(url, true) => { self.open(Open { url, background: true, ..Default::default() }); }
            Mark::All(pages) => self.open_all(pages, true),
            Mark::Fold(id) => if !self.collapsed.remove(&id) { self.collapsed.insert(id); },
            Mark::Remove(id) => self.store.remove_bookmark(&id),
            Mark::Rename(id, title) => self.renaming = Some((id, title)),
            Mark::Move(id, to) => self.store.move_bookmark(&id, &to),
            Mark::Private(url) => { self.open(Open { url, private: true, ..Default::default() }); }
        } }
    }
    fn bookmark(&mut self, ui: &mut Ui, n: &Node, indent: f32, acts: &mut Vec<Mark>) {
        let folder = n.is_folder();
        let url = n.url.clone().unwrap_or_default();
        let closed = self.collapsed.contains(&n.id);
        let icon = if folder { Err("folder") } else { Ok(self.site_icon(&url)) };
        let label = if folder && closed { format!("{} ({})", n.title, { let mut v = vec![]; n.links(&mut v); v.len() }) } else { n.title.clone() };
        let (r, _) = self.side_row(ui, Id::unique(("mark", &n.id)), indent, icon, &label, false, "");
        if r.drag_started() { r.dnd_set_drag_payload(n.id.clone()); }
        if folder && let Some(id) = r.dnd_release_payload::<String>() { acts.push(Mark::Move((*id).clone(), n.id.clone())); }
        if r.clicked() { acts.push(if folder { Mark::Fold(n.id.clone()) } else { Mark::Go(url.clone(), ui.input(|i| i.modifiers.ctrl)) }); }
        if r.middle_clicked() && !folder { acts.push(Mark::Go(url.clone(), true)); }
        r.context_menu(|ui| {
            ui.set_width(210.0);
            if folder {
                if self.row(ui, "tabs", "Open all in new tabs", "", false) { let mut v = vec![]; n.links(&mut v); acts.push(Mark::All(v.iter().map(|b| (b.url.clone().unwrap_or_default(), Some(b.title.clone()))).collect())); ui.close(); }
                if self.row(ui, "folder-plus", "New folder inside", "", false) { acts.push(Mark::Rename(format!("+{}", n.id), String::new())); ui.close(); }
            } else {
                if self.row(ui, "plus", "Open in new tab", "", false) { acts.push(Mark::Go(url.clone(), true)); ui.close(); }
                if self.row(ui, "incognito", "Open in private tab", "", false) { acts.push(Mark::Private(url.clone())); ui.close(); }
                if self.row(ui, "link", "Copy link", "", false) { ui.ctx().copy_text(url.clone()); ui.close(); }
            }
            self.separator(ui);
            if self.row(ui, "pencil", "Rename", "", false) { acts.push(Mark::Rename(n.id.clone(), n.title.clone())); ui.close(); }
            if self.row(ui, "trash", if folder { "Delete folder and what’s in it" } else { "Delete" }, "", false) { acts.push(Mark::Remove(n.id.clone())); ui.close(); }
        });
        if folder && !closed { for k in n.kids() { self.bookmark(ui, k, indent + 16.0, acts); } }
    }

    fn side_tabs(&mut self, ui: &mut Ui) {
        let q = self.query.to_lowercase();
        let shown: Vec<usize> = (0..self.tabs.len()).filter(|i| q.is_empty() || self.tabs[*i].title.to_lowercase().contains(&q) || self.tabs[*i].url.contains(&q)).collect();
        let (mut go, mut close) = (None, None);
        ui.spacing_mut().item_spacing.y = 0.0;
        ScrollArea::vertical().auto_shrink(false).show_rows(ui, 28.0, shown.len(), |ui, rows| for i in rows {
            let i = shown[i];
            let (id, title, private, internal) = (self.tabs[i].id, self.tabs[i].title.clone(), self.tabs[i].private, self.tabs[i].is_internal());
            let icon = if private { Err("incognito") } else if internal { Err("home") } else { Ok(self.tab_icon(i)) };
            let (r, x) = self.side_row(ui, Id::unique(("side-tab", id)), 0.0, icon, &title, id == self.active, "x");
            if x || r.middle_clicked() { close = Some(id); } else if r.clicked() { go = Some(id); }
        });
        if let Some(id) = close { self.close(id); } else if let Some(id) = go { self.activate(id); }
    }
    fn side_history(&mut self, ui: &mut Ui) {
        let list: Vec<(String, String)> = self.store.search_history(&self.query, 500).into_iter().map(|h| (h.url.clone(), h.title.clone())).collect();
        if list.is_empty() { return self.empty(ui, "Pages you visit show up here."); }
        let (mut go, mut remove) = (None, None);
        ui.spacing_mut().item_spacing.y = 0.0;
        ScrollArea::vertical().auto_shrink(false).show_rows(ui, 28.0, list.len(), |ui, rows| for i in rows {
            let (url, title) = &list[i];
            let icon = Ok(self.site_icon(url));
            let (r, x) = self.side_row(ui, Id::unique(("visit", url)), 0.0, icon, title, false, "x");
            if x { remove = Some(url.clone()); } else if r.clicked() { go = Some((url.clone(), ui.input(|i| i.modifiers.ctrl))); } else if r.middle_clicked() { go = Some((url.clone(), true)); }
        });
        if let Some(u) = remove { self.store.history.retain(|h| h.url != u); self.store.touch(crate::store::HISTORY); }
        match go { Some((u, false)) => self.go(&u), Some((url, true)) => { self.open(Open { url, background: true, ..Default::default() }); } None => {} }
    }
    fn side_downloads(&mut self, ui: &mut Ui) {
        let c = self.colors;
        if self.downloads.is_empty() { return self.empty(ui, "Files you download show up here."); }
        ScrollArea::vertical().auto_shrink(false).show(ui, |ui| for d in self.downloads.clone() {
            let (rect, r) = ui.allocate_exact_size(vec2(ui.available_width(), 48.0), Sense::click());
            if r.hovered() { ui.painter().rect_filled(rect, 4.0, c.hover); }
            self.icon(ui, pos2(rect.left() + 16.0, rect.center().y), "file", 17.0, c.icon);
            let text = Rect::from_min_max(rect.min + vec2(34.0, 5.0), rect.max - vec2(8.0, 0.0));
            line(ui, Rect::from_min_size(text.min, vec2(text.width(), 18.0)), &d.path.file_name().unwrap_or_default().to_string_lossy(), font(13.0), c.text, Align2::LEFT_CENTER);
            let about = match d.state { DownloadState::Done => size(d.received as u64), DownloadState::Failed => "Failed".into(), DownloadState::Running if d.total > 0 => format!("{} of {}", size(d.received as u64), size(d.total as u64)), DownloadState::Running => size(d.received as u64) };
            line(ui, Rect::from_min_size(text.min + vec2(0.0, 18.0), vec2(text.width(), 16.0)), &about, font(12.0), if d.state == DownloadState::Failed { c.red } else { c.faint }, Align2::LEFT_CENTER);
            if d.state == DownloadState::Running && d.total > 0 {
                let bar = Rect::from_min_size(pos2(text.left(), rect.bottom() - 6.0), vec2(text.width(), 3.0));
                ui.painter().rect_filled(bar, 1.5, c.border);
                ui.painter().rect_filled(Rect::from_min_size(bar.min, vec2(bar.width() * d.received as f32 / d.total as f32, 3.0)), 1.5, c.accent);
            }
            if let Some(stop) = &d.stop { if self.button(ui, ("stop", d.id), Rect::from_center_size(pos2(rect.right() - 16.0, rect.top() + 16.0), Vec2::splat(22.0)), "x", 13.0, "Cancel", false, true).clicked() { self.stopped.insert(d.id); stop.now(); self.downloads.retain(|x| x.id != d.id); } }
            if d.state == DownloadState::Done { if r.clicked() { show_in_folder(&d.path); } r.on_hover_text("Show in folder"); }
        });
    }

    // ---------- menus ----------
    pub fn is_open(&self, p: Popup) -> bool { self.popup.is_some_and(|(q, _)| q == p) }
    fn toggle(&mut self, p: Popup, anchor: Rect) { self.popup = if self.is_open(p) { None } else { Some((p, anchor.left_bottom() + vec2(0.0, 6.0))) }; self.popup_anchor = anchor; }
    /// A flat panel above everything else. It moves left or up to stay inside the window.
    fn card(&mut self, ui: &mut Ui, id: &str, at: Pos2, width: f32, add: impl FnOnce(&mut Self, &mut Ui)) -> Rect {
        let c = self.colors;
        let screen = ui.ctx().content_rect();
        let at = pos2(at.x.min(screen.right() - width - 8.0).max(8.0), at.y);
        Area::new(Id::unique(("card", id))).order(Order::Foreground).fixed_pos(at).constrain_to(screen.shrink(4.0)).fade_in(false).show(ui.ctx(), |ui| {
            Frame::NONE.fill(c.side).stroke(Stroke::new(1.0, c.border_strong)).corner_radius(8.0).inner_margin(6.0).show(ui, |ui| { ui.set_width(width - 14.0); add(self, ui); });
        }).response.rect
    }
    fn popups(&mut self, ui: &mut Ui) {
        let Some((which, at)) = self.popup else { self.page_menu = None; self.popup_shown = None; return };
        self.extension_rect = None;
        let width = match which { Popup::Shield => 300.0, Popup::Engines => 230.0, Popup::Vpn | Popup::Countries => 300.0, Popup::Palette => 560.0, Popup::Extension => self.extension_page.as_ref().map_or(200.0, |(_, s)| s[0]) + 14.0, _ => 250.0 };
        let rect = self.card(ui, "popup", at, width, |app, ui| {
            ui.spacing_mut().item_spacing.y = 1.0;
            match which { Popup::Shield => app.shield(ui), Popup::Menu => app.menu(ui), Popup::Engines => app.engine_menu(ui), Popup::Tab(id) => app.tab_menu(ui, id), Popup::Page => app.page_menu(ui), Popup::Logins => app.login_menu(ui), Popup::Extensions => app.extension_menu(ui, at), Popup::Vpn => app.vpn_menu(ui), Popup::Countries => app.country_menu(ui), Popup::Palette => app.palette(ui),
                Popup::Extension => if let Some((_, s)) = app.extension_page { let (r, _) = ui.allocate_exact_size(vec2(s[0], s[1]), Sense::hover()); app.extension_rect = Some(r); } }
        });
        let outside = ui.input(|i| i.pointer.any_pressed().then(|| i.pointer.interact_pos()).flatten()).is_some_and(|p| !rect.contains(p) && !self.popup_anchor.contains(p));
        let k = ui.ctx().pixels_per_point();
        // What was clicked before the menu opened doesn't count.
        let just_opened = self.popup_shown.replace(which) != Some(which);
        let on_page = crate::frame::pressed_at(self.window).map(|[x, y]| pos2(x as f32, y as f32) / k).is_some_and(|p| !just_opened && self.page_rect.contains(p) && !rect.contains(p));
        if (outside || on_page) && self.popup.is_some_and(|(p, _)| p == which) { self.popup = None; }
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(40));
    }
    /// One sentence about how the VPN is doing, and whether something is wrong.
    pub fn vpn_text(&self) -> (String, bool) {
        match &self.vpn {
            (vpn::State::Off, _) => ("Off. Sites can see your real address.".into(), false),
            (vpn::State::Connecting(n), _) if *n > 0 => (format!("Connecting… {n}%"), false),
            (vpn::State::Connecting(_), _) => ("Connecting…".into(), false),
            (vpn::State::On, Some(p)) => (if p.code.is_empty() { format!("On. Sites see the address {}.", p.ip) } else { format!("On. Sites see you in {} ({}).", vpn::the_country(&p.code), p.ip) }, false),
            (vpn::State::On, None) => ("Moving to another exit…".into(), false),
            (vpn::State::Failed(why), _) => (why.clone(), true),
        }
    }
    fn vpn_menu(&mut self, ui: &mut Ui) {
        let c = self.colors;
        let v = self.store.settings.vpn.clone();
        ui.add_space(6.0);
        let head = ui.allocate_exact_size(vec2(ui.available_width(), 24.0), Sense::hover()).0;
        line(ui, head.shrink2(vec2(8.0, 0.0)), "VPN", bold(15.0), c.text, Align2::LEFT_CENTER);
        let (text, bad) = self.vpn_text();
        let g = ui.painter().layout(text, font(13.0), if bad { c.orange } else { c.muted }, ui.available_width() - 16.0);
        let r = ui.allocate_exact_size(vec2(ui.available_width(), g.size().y + 8.0), Sense::hover()).0;
        ui.painter().galley(r.min + vec2(8.0, 2.0), g, c.muted);
        if self.switch_row(ui, "Use the VPN", v.enabled) { self.change_vpn(|s| s.enabled = !v.enabled); }
        if v.mode == "tor" && self.row(ui, "globe", "Country", vpn::COUNTRIES.iter().find(|(k, _)| *k == v.country).map_or("", |(_, n)| n), false) && let Some((p, _)) = &mut self.popup { *p = Popup::Countries; }
        if v.enabled {
            if v.mode == "tor" && self.vpn.0 == vpn::State::On && self.row(ui, "rotate-cw", "Use another exit", "", false) { vpn::new_exit(); }
            let site = self.current().filter(|t| t.url.starts_with("http")).map(|t| host(&t.url).trim_start_matches("www.").to_owned()).unwrap_or_default();
            if !site.is_empty() && !vpn::is_near(&site) {
                let around = v.bypass.contains(&site);
                if self.row(ui, if around { "globe-lock" } else { "globe" }, &if around { format!("Use the VPN on {site}") } else { format!("Open {site} without the VPN") }, "", false) {
                    self.change_vpn(|s| if around { s.bypass.retain(|h| *h != site) } else { s.bypass.push(site.clone()) });
                    if !around { self.notice(format!("{site} can see your real address now."), NoticeKind::Plain, 6); }
                    self.reload(false);
                }
            }
        }
        self.separator(ui);
        if self.row(ui, "settings", "VPN settings", "", false) { self.popup = None; self.show_settings(4); }
    }
    fn country_menu(&mut self, ui: &mut Ui) {
        ScrollArea::vertical().max_height(380.0).show(ui, |ui| for (code, name) in vpn::COUNTRIES {
            if self.row(ui, "globe", name, "", self.store.settings.vpn.country == code) { self.change_vpn(|s| s.country = code.into()); if let Some((p, _)) = &mut self.popup { *p = Popup::Vpn; } }
        });
    }
    fn login_menu(&mut self, ui: &mut Ui) {
        for l in self.logins_here() { if self.row(ui, "key", if l.username.is_empty() { "No username" } else { &l.username }, "", false) { self.popup = None; self.fill(&l); } }
        self.separator(ui);
        if self.row(ui, "settings", "Manage passwords", "", false) { self.popup = None; self.show_settings(5); }
    }
    fn extension_menu(&mut self, ui: &mut Ui, at: Pos2) {
        for e in self.store.settings.extensions.clone().into_iter().filter(|e| e.enabled) {
            let (rect, r) = ui.allocate_exact_size(vec2(ui.available_width(), 30.0), Sense::click());
            r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &e.name));
            mark(ui, &e.name, rect);
            if r.hovered() { ui.painter().rect_filled(rect, 4.0, self.colors.hover); }
            let c = pos2(rect.left() + 17.0, rect.center().y);
            match self.picture(&e) { Some(t) => self.image(ui, c, 16.0, t, Color32::WHITE), None => self.icon(ui, c, "puzzle", 15.0, self.colors.icon) }
            line(ui, Rect::from_min_max(pos2(rect.left() + 34.0, rect.top()), rect.max), &e.name, font(13.0), self.colors.text, Align2::LEFT_CENTER);
            if r.clicked() { self.open_extension(&e.id, at); }
        }
        self.separator(ui);
        if self.row(ui, "settings", "Manage extensions", "", false) { self.popup = None; self.show_settings(6); }
    }
    pub fn show_settings(&mut self, page: usize) { self.overlay = Overlay::Settings; self.settings_page = page; }
    /// The engine's own entries with these names, if they make sense here. Gives back the chosen one.
    fn engine_rows(&mut self, ui: &mut Ui, m: &crate::engine::PageMenu, names: &[(&str, &str, &str)]) -> Option<i32> {
        let mut out = None;
        for (name, icon, label) in names { if let Some(i) = m.items.iter().find(|i| i.name == *name && i.enabled) && self.row(ui, icon, label, "", false) { out = Some(i.id); } }
        out
    }
    /// The menu of a right-click on a page: Link's own entries and the useful ones from the engine.
    fn page_menu(&mut self, ui: &mut Ui) {
        let Some(m) = self.page_menu.take() else { self.popup = None; return };
        let private = self.current().is_some_and(|t| t.private);
        let on_web = self.current().is_some_and(|t| t.url.starts_with("http"));
        let plain = m.link.is_empty() && m.image.is_empty() && !m.media && !m.editable && m.selection.is_empty();
        let mut native = None;
        let mut chosen = false;
        if !m.link.is_empty() {
            if self.row(ui, "plus", "Open link in new tab", "", false) { self.open(Open { url: m.link.clone(), private, background: true, ..Default::default() }); chosen = true; }
            if !private && self.row(ui, "incognito", "Open link in private tab", "", false) { self.open(Open { url: m.link.clone(), private: true, ..Default::default() }); chosen = true; }
            if self.row(ui, "link", "Copy link", "", false) { ui.ctx().copy_text(m.link.clone()); chosen = true; }
            native = native.or(self.engine_rows(ui, &m, &[("saveLinkAs", "download", "Save link as…")]));
            self.separator(ui);
        }
        if !m.image.is_empty() {
            if self.row(ui, "image", "Open image in new tab", "", false) { self.open(Open { url: m.image.clone(), private, background: true, ..Default::default() }); chosen = true; }
            native = native.or(self.engine_rows(ui, &m, &[("saveImageAs", "download", "Save image as…"), ("copyImage", "copy", "Copy image"), ("copyImageLocation", "link", "Copy image address")]));
            self.separator(ui);
        }
        if m.media {
            native = native.or(self.engine_rows(ui, &m, &[("loopMedia", "rotate-cw", "Loop"), ("showAllControls", "sliders", "Show controls"), ("pictureInPicture", "copy", "Picture in picture"), ("saveMediaAs", "download", "Save as…")]));
            self.separator(ui);
        }
        if m.editable {
            let mut any = false;
            for i in m.items.iter().filter(|i| i.enabled && i.name.to_lowercase().starts_with("spellcheck")) { any = true; if self.row(ui, "", &i.label, "", false) { native = Some(i.id); } }
            if any { self.separator(ui); }
            native = native.or(self.engine_rows(ui, &m, &[("undo", "", "Undo"), ("redo", "", "Redo"), ("cut", "", "Cut"), ("copy", "copy", "Copy"), ("paste", "", "Paste"), ("pasteAndMatchStyle", "", "Paste as plain text"), ("selectAll", "", "Select all")]));
            self.separator(ui);
        } else if !m.selection.trim().is_empty() {
            for i in m.items.iter().filter(|i| i.name == "copy" && i.enabled) { if self.row(ui, "copy", "Copy", "", false) { native = Some(i.id); } }
            let text = m.selection.split_whitespace().collect::<Vec<_>>().join(" ");
            let short: String = if text.chars().count() > 18 { text.chars().take(18).chain(['…']).collect() } else { text.clone() };
            let e = self.store.engine();
            if self.row(ui, "search", &format!("Search {} for “{short}”", e.name), "", false) { self.open(Open { url: e.url.replace("%s", &crate::net::encode(&text)), private, ..Default::default() }); chosen = true; }
            self.separator(ui);
        }
        if plain {
            let (back, forward) = self.current().map_or((false, false), |t| (t.can_back(), t.can_forward()));
            if back && self.row(ui, "arrow-left", "Back", "Alt+←", false) { self.back(); chosen = true; }
            if forward && self.row(ui, "arrow-right", "Forward", "Alt+→", false) { self.forward(); chosen = true; }
            if self.row(ui, "rotate-cw", "Reload", "Ctrl+R", false) { self.reload(false); chosen = true; }
            self.separator(ui);
            if on_web && self.row(ui, "star", "Bookmark this page", "Ctrl+D", false) { self.star(); chosen = true; }
            if self.row(ui, "save", "Save page as…", "Ctrl+S", false) { self.act(Action::SavePage); chosen = true; }
            if self.row(ui, "printer", "Print…", "Ctrl+P", false) { self.act(Action::Print); chosen = true; }
            self.separator(ui);
        }
        for i in m.items.iter().filter(|i| i.name == "inspectElement") { if self.row(ui, "code", "Inspect", "", false) { native = Some(i.id); } }
        if let Some(id) = native { m.choose(id); chosen = true; } else { self.page_menu = Some(m); }
        if chosen { self.popup = None; self.focus_page(); }
    }
    fn menu(&mut self, ui: &mut Ui) {
        let items: [(&str, &str, &str, Option<Action>); 17] = [
            ("plus", "New tab", "Ctrl+T", Some(Action::NewTab)), ("incognito", "New private tab", "Ctrl+Shift+N", Some(Action::PrivateTab)), ("rotate-ccw", "Reopen closed tab", "Ctrl+Shift+T", Some(Action::ReopenTab)), ("", "", "", None),
            ("history", "History", "Ctrl+H", Some(Action::History)), ("download", "Downloads", "Ctrl+J", Some(Action::Downloads)), ("bookmark", "Bookmarks", "Ctrl+Shift+O", Some(Action::Bookmarks)), ("", "", "", None),
            ("search", "Find in page", "Ctrl+F", Some(Action::Find)), ("printer", "Print", "Ctrl+P", Some(Action::Print)), ("save", "Save page", "Ctrl+S", Some(Action::SavePage)), ("download", "Save the video", "", Some(Action::SaveVideo)), ("zoom-in", "Zoom in", "Ctrl++", Some(Action::ZoomIn)), ("zoom-out", "Zoom out", "Ctrl+-", Some(Action::ZoomOut)),
            ("code", "Developer tools", "F12", Some(Action::DevTools)), ("settings", "Settings", "Ctrl+,", Some(Action::Settings)), ("command", "Everything else", "Ctrl+K", Some(Action::Palette)),
        ];
        for (icon, label, hint, action) in items { match action { None => self.separator(ui), Some(a) => if self.row(ui, icon, label, hint, false) { self.popup = None; self.act(a); } } }
    }
    fn engine_menu(&mut self, ui: &mut Ui) {
        for e in self.store.engines() { if self.row(ui, "search", &e.name, &e.keyword, e.id == self.store.settings.search_engine) { self.store.settings.search_engine = e.id; self.store.touch(SETTINGS); self.popup = None; } }
    }
    fn tab_menu(&mut self, ui: &mut Ui, id: u64) {
        let Some(i) = self.tabs.iter().position(|t| t.id == id) else { self.popup = None; return };
        let (url, private, muted, awake) = (self.tabs[i].url.clone(), self.tabs[i].private, self.tabs[i].muted, self.tabs[i].keep_awake);
        let mut done = true;
        if self.row(ui, "plus", "New tab to the right", "", false) { self.open(Open { url: NEWTAB.into(), index: Some(i + 1), ..Default::default() }); }
        else if self.row(ui, "copy", "Duplicate", "", false) { self.open(Open { url, private, index: Some(i + 1), ..Default::default() }); }
        else if self.row(ui, if muted { "volume-2" } else { "volume-x" }, if muted { "Unmute tab" } else { "Mute tab" }, "", false) { let t = &mut self.tabs[i]; t.muted ^= true; if let Some(p) = &t.page { p.mute(t.muted); } }
        else if self.row(ui, "ram", "Keep this tab awake", if awake { "✓" } else { "" }, false) { self.tabs[i].keep_awake ^= true; }
        else { done = false; }
        self.separator(ui);
        if self.row(ui, "x", "Close tab", "Ctrl+W", false) { self.close(id); done = true; }
        if self.tabs.len() > 1 && self.row(ui, "x", "Close other tabs", "", false) { for other in self.tabs.iter().map(|t| t.id).filter(|t| *t != id).collect::<Vec<_>>() { self.close(other); } done = true; }
        if self.row(ui, "rotate-ccw", "Reopen closed tab", "", false) { self.reopen(); done = true; }
        if done { self.popup = None; }
    }
    fn shield(&mut self, ui: &mut Ui) {
        let c = self.colors;
        let Some(t) = self.current() else { return };
        let (site, blocked, internal) = (host(&t.url), t.blocked, t.is_internal());
        let on = self.store.settings.adblock.enabled;
        ui.add_space(6.0);
        let head = ui.allocate_exact_size(vec2(ui.available_width(), 24.0), Sense::hover()).0;
        line(ui, head.shrink2(vec2(8.0, 0.0)), "Link Protect", bold(15.0), c.text, Align2::LEFT_CENTER);
        let about = if !on { "Ad and tracker blocking is off.".into() } else if let Some(e) = &*self.blocker.error.borrow() { e.clone() } else if !self.blocker.is_loaded() { "Getting the filter lists…".into() } else { format!("{blocked} ads and trackers blocked on this page.") };
        let r = ui.allocate_exact_size(vec2(ui.available_width(), 22.0), Sense::hover()).0;
        line(ui, r.shrink2(vec2(8.0, 0.0)), &about, font(13.0), c.muted, Align2::LEFT_CENTER);
        ui.add_space(6.0);
        if self.switch_row(ui, "Block ads and trackers", on) { self.set_blocking(!on); }
        if on && !internal && !site.is_empty() { let allowed = self.store.settings.allowed_sites.contains(&site); if self.switch_row(ui, &format!("Also on {}", site.trim_start_matches("www.")), !allowed) { self.allow_site(&site, !allowed); } }
        let https = self.store.settings.https_only;
        if self.switch_row(ui, "Always use secure connections", https) { self.store.settings.https_only = !https; self.blocker.https_only.set(!https); self.store.touch(SETTINGS); }
        ui.add_space(4.0);
    }
    fn switch_row(&mut self, ui: &mut Ui, label: &str, on: bool) -> bool {
        let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 34.0), Sense::hover());
        line(ui, Rect::from_min_max(r.min + vec2(8.0, 0.0), r.max - vec2(60.0, 0.0)), label, font(13.0), self.colors.text, Align2::LEFT_CENTER);
        self.switch(ui, Rect::from_center_size(pos2(r.right() - 28.0, r.center().y), vec2(40.0, 22.0)), label, on)
    }

    // ---------- corners ----------
    fn status(&mut self, ui: &mut Ui, all: Rect) {
        if self.fullscreen { return; }
        let c = self.colors;
        let ultra = self.store.settings.ultra_saver && self.ram.used > 0;
        let show = |id: &str, text: &str, right: bool| {
            let g = ui.painter().layout_job({ let mut j = LayoutJob::simple_singleline(text.into(), font(12.0), c.muted); j.wrap = TextWrapping::truncate_at_width(all.width() * 0.6); j });
            let s = g.size() + vec2(16.0, 8.0);
            let left = if self.store.settings.sidebar_open { RIBBON + SIDE } else { RIBBON };
            let at = if right { all.max - s } else { pos2(all.left() + left, all.bottom() - s.y) };
            Area::new(Id::unique(("status", id))).order(Order::Middle).fixed_pos(at).interactable(false).fade_in(false).show(ui.ctx(), |ui| {
                let (r, _) = ui.allocate_exact_size(s, Sense::hover());
                ui.painter().rect(r, 0.0, c.side, Stroke::new(1.0, c.border), StrokeKind::Inside);
                ui.painter().galley(r.min + vec2(8.0, 4.0), g, c.muted);
            });
        };
        if !self.hover.is_empty() { show("hover", &self.hover, false); }
        if ultra { show("ram", &format!("{} used", size(self.ram.used << 20)), true); }
    }
    fn show_notices(&mut self, ui: &mut Ui, all: Rect) {
        let c = self.colors;
        let (mut y, mut gone, mut act) = (all.top() + 2.0 * BAR + 12.0, None, None);
        if let Some(i) = self.asks.iter().position(|(t, _)| *t == self.active) {
            let text = format!("{} wants to {}.", self.asks[i].1.site.trim_start_matches("https://"), self.asks[i].1.what.text());
            let width = 360.0f32.min(all.width() - 24.0);
            let mut answer = None;
            let r = Area::new(Id::unique("ask")).order(Order::Foreground).fixed_pos(pos2(all.right() - width - 16.0, y)).fade_in(false).show(ui.ctx(), |ui| {
                Frame::NONE.fill(c.side).stroke(Stroke::new(1.0, c.border_strong)).corner_radius(8.0).inner_margin(12.0).show(ui, |ui| {
                    ui.set_width(width - 26.0);
                    ui.label(egui::RichText::new(&text).size(13.0));
                    ui.horizontal(|ui| {
                        if self.text_button(ui, "Allow", false).clicked() { answer = Some(true); }
                        if self.text_button(ui, "Block", false).clicked() { answer = Some(false); }
                    });
                });
            }).response;
            if let Some(yes) = answer { self.answer(i, yes); }
            y = r.rect.bottom() + 8.0;
        }
        for i in 0..self.notices.len() {
            let (text, kind) = (self.notices[i].text.clone(), self.notices[i].kind.clone());
            let width = 360.0f32.min(all.width() - 24.0);
            let r = Area::new(Id::unique(("notice", i))).order(Order::Foreground).fixed_pos(pos2(all.right() - width - 16.0, y)).fade_in(false).show(ui.ctx(), |ui| {
                Frame::NONE.fill(c.side).stroke(Stroke::new(1.0, c.border_strong)).corner_radius(8.0).inner_margin(12.0).show(ui, |ui| {
                    ui.set_width(width - 26.0);
                    ui.label(egui::RichText::new(&text).size(13.0));
                    match &kind {
                        NoticeKind::Plain => {}
                        NoticeKind::Restart => {
                            if self.tabs.iter().any(|t| t.private) { ui.label(egui::RichText::new("You’ll be signed out in your private tabs.").size(12.0).color(c.muted)); }
                            if self.text_button(ui, "Reload tabs", true).clicked() { act = Some(3); gone = Some(i); }
                        }
                        NoticeKind::Update => if self.text_button(ui, "Restart now", true).clicked() { self.update_now(); gone = Some(i); },
                        NoticeKind::Show(path) => if self.text_button(ui, "Show in folder", false).clicked() { show_in_folder(path); gone = Some(i); },
                        NoticeKind::RamTip => { ui.horizontal(|ui| {
                            if self.text_button(ui, "Turn on", true).clicked() { act = Some(0); gone = Some(i); }
                            if self.text_button(ui, "Not now", false).clicked() { act = Some(1); gone = Some(i); }
                            if self.text_button(ui, "Don’t ask again", false).clicked() { act = Some(2); gone = Some(i); }
                        }); }
                    }
                });
            }).response;
            if gone.is_none() && kind == NoticeKind::Plain && ui.input(|i| i.pointer.primary_clicked() && i.pointer.interact_pos().is_some_and(|p| r.rect.contains(p))) { gone = Some(i); }
            y = r.rect.bottom() + 8.0;
        }
        if let Some(i) = gone { self.notices.remove(i); }
        match act {
            Some(0) => self.toggle_ultra(),
            Some(1) => self.snooze_tip(TIP_NOT_NOW),
            Some(2) => { self.store.settings.ram_tips = false; self.store.touch(SETTINGS); }
            Some(_) => self.restart_engine(),
            None => {}
        }
    }
    fn ultra_box(&mut self, ui: &mut Ui, all: Rect) {
        let Some(on) = self.ultra_question else { return };
        let c = self.colors;
        let (mut yes, mut no) = (false, false);
        let width = 420.0f32.min(all.width() - 24.0);
        self.card(ui, "ultra", pos2(all.center().x - width / 2.0, all.top() + 2.0 * BAR + 24.0), width, |app, ui| {
            Frame::NONE.inner_margin(Margin::symmetric(8, 6)).show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 6.0;
                ui.label(egui::RichText::new(if on { "Turn on Ultra RAM Saver?" } else { "Turn off Ultra RAM Saver?" }).font(bold(16.0)));
                if on {
                    ui.label(egui::RichText::new(format!("Link stays under {} MB of memory. To do that, a lot of features will be off:", crate::cap::LIMIT)).size(13.0));
                    for what in ULTRA_OFF {
                        let g = ui.painter().layout((*what).to_owned(), font(13.0), c.text, ui.available_width() - 14.0);
                        let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), g.size().y), Sense::hover());
                        ui.painter().circle_filled(r.min + vec2(4.0, 9.0), 2.0, c.muted);
                        ui.painter().galley(r.min + vec2(14.0, 0.0), g, c.text);
                    }
                    ui.label(egui::RichText::new("Pages will be slower. You can turn everything back on any time.").size(13.0));
                } else { ui.label(egui::RichText::new("All features come back, and Link uses more memory again.").size(13.0)); }
                ui.label(egui::RichText::new(if app.tabs.iter().any(|t| t.private) { "Your tabs come back after the restart, but you’ll be signed out in the private ones." } else { "Your tabs come back after the restart." }).size(12.5).color(c.muted));
                ui.add_space(2.0);
                ui.horizontal(|ui| {
                    yes = app.text_button(ui, if on { "Turn on and restart" } else { "Turn off and restart" }, true).clicked();
                    no = app.text_button(ui, "Cancel", false).clicked();
                });
            });
        });
        if yes { self.turn_ultra(on); } else if no { self.ultra_question = None; }
    }
    fn rename_box(&mut self, ui: &mut Ui, all: Rect) {
        let Some((id, mut text)) = self.renaming.take() else { return };
        let new = id.starts_with('+');
        let (mut ok, mut cancel) = (false, false);
        self.card(ui, "rename", pos2(all.center().x - 170.0, all.top() + 140.0), 340.0, |app, ui| {
            ui.add_space(6.0);
            ui.label(egui::RichText::new(if new { "New folder" } else { "Rename" }).font(bold(15.0)));
            let r = ui.add(TextEdit::singleline(&mut text).id(Id::unique("rename")).hint_text("Name").desired_width(f32::INFINITY).margin(Margin::symmetric(8, 6)));
            if !r.has_focus() && !r.lost_focus() { r.request_focus(); }
            ok = r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
            ui.horizontal(|ui| { ok |= app.text_button(ui, if new { "Create" } else { "Save" }, true).clicked(); cancel = app.text_button(ui, "Cancel", false).clicked(); });
            ui.add_space(4.0);
        });
        if ok && !text.trim().is_empty() { match id.strip_prefix('+') { Some(p) => self.store.add_folder(text.trim(), p), None => self.store.rename_bookmark(&id, text.trim()) } }
        else if !cancel { self.renaming = Some((id, text)); }
    }

    // ---------- settings ----------
    pub(crate) fn setting(&mut self, ui: &mut Ui, title: &str, about: &str, control: impl FnOnce(&mut Self, &mut Ui, Rect)) {
        let c = self.colors;
        let width = ui.available_width();
        let g = ui.painter().layout(about.to_owned(), font(12.5), c.muted, width - 190.0);
        let (r, _) = ui.allocate_exact_size(vec2(width, g.size().y + 44.0), Sense::hover());
        ui.painter().hline(r.x_range(), r.bottom() - 0.5, Stroke::new(1.0, c.border));
        line(ui, Rect::from_min_size(r.min + vec2(0.0, 11.0), vec2(width - 190.0, 20.0)), title, font(14.0), c.text, Align2::LEFT_CENTER);
        ui.painter().galley(r.min + vec2(0.0, 32.0), g, c.muted);
        control(self, ui, Rect::from_min_max(pos2(r.right() - 170.0, r.top()), r.max));
    }
    pub(crate) fn set_switch(&mut self, ui: &mut Ui, title: &str, about: &str, on: bool) -> bool {
        let mut hit = false;
        self.setting(ui, title, about, |app, ui, r| hit = app.switch(ui, Rect::from_center_size(pos2(r.right() - 20.0, r.center().y), vec2(40.0, 22.0)), title, on));
        hit
    }
    pub(crate) fn choice(&mut self, ui: &mut Ui, title: &str, about: &str, now: &str, options: &[(&str, &str)]) -> Option<String> {
        let mut out = None;
        self.setting(ui, title, about, |_, ui, r| inner(ui, Rect::from_min_max(pos2(r.left(), r.center().y - 14.0), pos2(r.right(), r.center().y + 14.0)), title, |ui| {
            let shown = options.iter().find(|(v, _)| *v == now).map_or(now, |(_, l)| l);
            egui::ComboBox::from_id_salt(title).width(166.0).selected_text(shown).show_ui(ui, |ui| for (v, l) in options { if ui.selectable_label(*v == now, *l).clicked() { out = Some((*v).to_owned()); } });
        }));
        out
    }
    fn help(&mut self, ui: &mut Ui, rect: Rect) {
        let c = self.colors;
        let keys = [("New tab", "Ctrl+T"), ("New private tab", "Ctrl+Shift+N"), ("Close tab", "Ctrl+W"), ("Reopen closed tab", "Ctrl+Shift+T"), ("Next tab", "Ctrl+Tab"), ("Go to tab 1–8, or the last", "Ctrl+1–9"), ("Address bar", "Ctrl+L"), ("Search tabs, pages and commands", "Ctrl+K"), ("View page source", "Ctrl+U"), ("Clear browsing data", "Ctrl+Shift+Del"), ("Reload", "Ctrl+R"), ("Back, forward", "Alt+←, Alt+→"), ("Find in page", "Ctrl+F"), ("Zoom", "Ctrl++, Ctrl+-, Ctrl+0"), ("Bookmark this page", "Ctrl+D"), ("Sidebar", "Ctrl+B"), ("History", "Ctrl+H"), ("Downloads", "Ctrl+J"), ("Print", "Ctrl+P"), ("Full screen", "F11"), ("Developer tools", "F12"), ("Settings", "Ctrl+,")];
        inner(ui, Rect::from_min_max(rect.min + vec2(40.0, 28.0), pos2((rect.left() + 560.0).min(rect.right()), rect.bottom())), "help", |ui| { ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            ui.label(egui::RichText::new("Keyboard shortcuts").font(bold(20.0)));
            for (what, key) in keys {
                let (r, _) = ui.allocate_exact_size(vec2(ui.available_width() - 12.0, 26.0), Sense::hover());
                line(ui, r, what, font(13.5), c.text, Align2::LEFT_CENTER);
                line(ui, r, key, font(13.0), c.muted, Align2::RIGHT_CENTER);
            }
        }); });
        if self.button(ui, "help-close", Rect::from_center_size(rect.right_top() + vec2(-28.0, 28.0), Vec2::splat(30.0)), "x", 18.0, "Close (Esc)", false, true).clicked() { self.overlay = Overlay::None; }
    }
}

/// What the question about Ultra RAM Saver lists.
const ULTRA_OFF: &[&str] = &[
    "Extensions",
    "3D graphics on websites",
    "Animations and smooth scrolling",
    "Tabs in the background: they’re frozen until you go back, unless they play sound",
    "Videos inside other sites, until you click them",
    "High video quality: videos start in 480p at most",
];

enum Mark { Go(String, bool), All(Vec<(String, Option<String>)>), Fold(String), Remove(String), Rename(String, String), Move(String, String), Private(String) }

fn show_in_folder(path: &std::path::Path) {
    use std::os::windows::process::CommandExt;
    let _ = std::process::Command::new("explorer.exe").raw_arg(format!("/select,\"{}\"", path.display())).spawn();
}
