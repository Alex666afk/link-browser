//! The settings pages.
use egui::{Align2, Margin, Rect, RichText, ScrollArea, Sense, Stroke, StrokeKind, TextEdit, Ui, Vec2, pos2, vec2};

use crate::app::{App, NoticeKind, Open, Overlay, size};
use crate::data::File;
use crate::install::Update;
use crate::store::{self, Engine, NEWTAB, SETTINGS};
use crate::system;
use crate::theme::{bold, font};
use crate::vault;
use crate::view::{inner, line, mark};
use crate::vpn;

pub const PAGES: [(&str, &str); 9] = [
    ("sliders", "General"), ("ram", "Memory"), ("shield", "Link Protect"), ("search", "Search"), ("globe-lock", "VPN"), ("key", "Passwords"), ("puzzle", "Extensions"), ("import", "Import data"), ("info", "About"),
];

/// A text field in Link's style.
fn field(ui: &mut Ui, text: &mut String, hint: &str, width: f32, secret: bool) -> egui::Response {
    let r = ui.add(TextEdit::singleline(text).hint_text(hint).password(secret).desired_width(width).font(font(13.0)).margin(Margin::symmetric(8, 6)));
    mark(ui, hint, r.rect);
    r
}

impl App {
    pub fn settings(&mut self, ui: &mut Ui, rect: Rect) {
        let nav = Rect::from_min_size(rect.min + vec2(24.0, 24.0), vec2(170.0, rect.height() - 24.0));
        inner(ui, nav, "settings-nav", |ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            for (i, (icon, name)) in PAGES.into_iter().enumerate() { if self.row(ui, icon, name, "", self.settings_page == i) { self.settings_page = i; self.form = crate::data::Form { forget: [true, false, true], ..Default::default() }; } }
        });
        let body = Rect::from_min_max(pos2(nav.right() + 32.0, rect.top()), pos2((nav.right() + 32.0 + 640.0).min(rect.right() - 16.0), rect.bottom()));
        if self.button(ui, "settings-close", Rect::from_center_size(rect.right_top() + vec2(-28.0, 28.0), Vec2::splat(30.0)), "x", 18.0, "Close (Esc)", false, true).clicked() { self.overlay = Overlay::None; }
        inner(ui, body, "settings-body", |ui| { ScrollArea::vertical().id_salt(self.settings_page).auto_shrink(false).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            ui.set_width(body.width() - 14.0);
            ui.add_space(24.0);
            ui.label(RichText::new(PAGES[self.settings_page.min(PAGES.len() - 1)].1).font(bold(20.0)));
            ui.add_space(6.0);
            match self.settings_page { 0 => self.general(ui), 1 => self.memory(ui), 2 => self.protect(ui), 3 => self.engines(ui), 4 => self.vpn_page(ui), 5 => self.passwords(ui), 6 => self.extensions(ui), 7 => self.importing(ui), _ => self.about(ui) }
            ui.add_space(40.0);
            if ui.input(|i| i.pointer.any_released()) { self.store.touch(SETTINGS); }
        }); });
    }
    pub(crate) fn note(&self, ui: &mut Ui, text: &str) { ui.label(RichText::new(text).size(12.5).color(self.colors.muted)); ui.add_space(8.0); }
    fn heading(&self, ui: &mut Ui, text: &str) { ui.add_space(22.0); ui.label(RichText::new(text).font(bold(14.5))); ui.add_space(6.0); }
    /// A setting with a button on the right.
    pub(crate) fn action(&mut self, ui: &mut Ui, title: &str, about: &str, label: &str) -> bool {
        let mut hit = false;
        self.setting(ui, title, about, |app, ui, r| {
            let w = ui.painter().layout_no_wrap(label.to_owned(), font(13.0), app.colors.text).size().x + 24.0;
            inner(ui, Rect::from_min_max(pos2(r.right() - w, r.center().y - 15.0), r.max), title, |ui| hit = app.text_button(ui, label, false).clicked());
        });
        hit
    }

    fn general(&mut self, ui: &mut Ui) {
        let s = self.store.settings.clone();
        if let Some(t) = self.choice(ui, "Theme", "How Link looks. Pages that support it follow along.", &s.theme, &[("dark", "Dark"), ("light", "Light"), ("system", "Same as Windows")]) { self.set_theme(&t); }
        let mut home = self.form.homepage.take().unwrap_or_else(|| if s.homepage == NEWTAB { String::new() } else { s.homepage.clone() });
        self.setting(ui, "Homepage", "Opens when Link starts and with Alt+Home. Leave empty for Link’s start page.", |_, ui, r| inner(ui, Rect::from_center_size(r.center(), vec2(r.width(), 28.0)), "homepage", |ui| { field(ui, &mut home, "Link’s start page", 150.0, false); }));
        let new = if home.trim().is_empty() { NEWTAB.to_owned() } else if home.contains("://") { home.trim().to_owned() } else { format!("https://{}", home.trim()) };
        if new != s.homepage { self.store.settings.homepage = new; self.store.touch(SETTINGS); }
        self.form.homepage = Some(home);
        if self.set_switch(ui, "Restore tabs on startup", "Opens the tabs you had last time. Private tabs are never kept.", s.restore_tabs) { self.store.settings.restore_tabs ^= true; }
        let idle = s.close_idle_after.to_string();
        if let Some(m) = self.choice(ui, "Close unused tabs", "Closes tabs you haven’t opened for a while. The one in front, tabs with sound and private tabs always stay.", &idle, &[("0", "Never"), ("60", "After 1 hour"), ("360", "After 6 hours"), ("720", "After 12 hours"), ("1440", "After 1 day"), ("4320", "After 3 days")]) { self.store.settings.close_idle_after = m.parse().unwrap_or(0); }
        if self.action(ui, "Default browser", "Opens links from other programs in Link. Windows asks you to choose Link in the window that opens.", "Make default") && !system::offer_as_default() { self.notice("Windows didn’t let Link register as a browser.", NoticeKind::Plain, 6); }
        let folder = self.engine.downloads_dir.borrow().display().to_string();
        if self.action(ui, "Downloads", &folder, "Open folder") { system::open(&folder); }
    }

    fn memory(&mut self, ui: &mut Ui) {
        let s = self.store.settings.clone();
        if self.set_switch(ui, "Memory Saver", "Tabs you haven’t opened for 15 minutes free their memory and reload when you go back to them. Tabs playing sound and private tabs stay awake.", s.memory_saver) { self.store.settings.memory_saver ^= true; }
        if self.set_switch(ui, "Ultra RAM Saver", &format!("Keeps Link under {} MB, whatever you open. A lot of features are off while it’s on, such as extensions and 3D graphics, and pages are slower. Link restarts its web engine for it.", crate::cap::LIMIT), s.ultra_saver) { self.toggle_ultra(); }
        if self.set_switch(ui, "Suggest Ultra RAM Saver", "Shows a tip when Link uses a lot of memory and Ultra RAM Saver is off.", s.ram_tips) { self.store.settings.ram_tips ^= true; self.store.settings.ram_tip_after = 0; }
        let r = self.ram;
        let text = if r.total == 0 { "Measuring…".into() } else { format!("Link uses {} across {} processes. This computer has {}, of which {} is free.", size(r.used << 20), r.processes, size(r.total << 20), size(r.free << 20)) };
        self.setting(ui, "Memory in use", &text, |_, _, _| {});
    }

    fn protect(&mut self, ui: &mut Ui) {
        let s = self.store.settings.clone();
        if self.set_switch(ui, "Block ads and trackers", "Removes ads, also on YouTube, and stops companies following you from site to site.", s.adblock.enabled) { self.set_blocking(!s.adblock.enabled); }
        if let Some(l) = self.choice(ui, "What to block", "“Everything” also hides cookie notices and other annoyances.", &s.adblock.level, &[("ads", "Ads"), ("adsAndTracking", "Ads and trackers"), ("full", "Everything")]) { self.set_level(&l); }
        if self.set_switch(ui, "Always use secure connections", "Asks every site for its encrypted version first.", s.https_only) { self.store.settings.https_only ^= true; self.blocker.https_only.set(!s.https_only); }
        if self.set_switch(ui, "Tell sites not to sell your data", "Sends the Global Privacy Control signal.", s.gpc) { self.store.settings.gpc ^= true; self.blocker.gpc.set(!s.gpc); }
        if self.set_switch(ui, "Hide your address in video calls", "Stops sites from finding your real IP address through WebRTC, even with a VPN.", s.webrtc_protect) { self.store.settings.webrtc_protect ^= true; self.notice("Reload your tabs to use this.", NoticeKind::Restart, 10); }
        if self.set_switch(ui, "Ask before sites use your camera or microphone", "Also covers the clipboard, files and similar. Off means every site may.", s.ask_permissions) { self.store.settings.ask_permissions ^= true; }
        if self.set_switch(ui, "Let sites ask for your location", "Off means they are refused without a question.", s.allow_location_prompts) { self.store.settings.allow_location_prompts ^= true; }
        if self.set_switch(ui, "Let sites ask to send notifications", "Off means they are refused without a question.", s.allow_notification_prompts) { self.store.settings.allow_notification_prompts ^= true; }
        if self.set_switch(ui, "Forget everything when Link closes", "Clears history, cookies, cache and open tabs each time. This signs you out everywhere.", s.clear_on_exit) { self.store.settings.clear_on_exit ^= true; }
        if !s.allowed_sites.is_empty() { self.heading(ui, "Ads are allowed on"); for site in s.allowed_sites { if self.action(ui, &site, "", "Block again") { self.allow_site(&site, false); } } }
        self.heading(ui, "Clear browsing data");
        if std::mem::take(&mut self.form.to_clear) { ui.scroll_to_cursor(Some(egui::Align::Min)); }
        for (i, (name, about)) in [("History", format!("{}, and the tabs you closed", crate::data::many(self.store.history.len(), "page", "pages"))), ("Cookies and site data", "Signs you out of every site".into()), ("Cache", "Pictures and files kept to load pages faster".into())].into_iter().enumerate() {
            if self.set_switch(ui, name, &about, self.form.forget[i]) { self.form.forget[i] ^= true; }
        }
        ui.add_space(10.0);
        if self.text_button(ui, "Clear now", true).clicked() { self.forget(self.form.forget); }
    }

    fn engines(&mut self, ui: &mut Ui) {
        let s = self.store.settings.clone();
        let all = self.store.engines();
        let options: Vec<(&str, &str)> = all.iter().map(|e| (e.id.as_str(), e.name.as_str())).collect();
        if let Some(e) = self.choice(ui, "Search engine", "Used when you search from the address bar or the start page.", &s.search_engine, &options) { self.store.settings.search_engine = e; }
        if self.set_switch(ui, "Search suggestions", "Shows suggestions while you type. Never in private tabs.", s.suggestions) { self.store.settings.suggestions ^= true; }
        self.heading(ui, "Shortcuts");
        self.note(ui, "Type one of these and a space before your search to use another engine once, like “yt cats”.");
        for e in all {
            let own = s.custom_engines.iter().any(|c| c.id == e.id);
            let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 30.0), Sense::hover());
            line(ui, r, &e.keyword, bold(13.0), self.colors.text, Align2::LEFT_CENTER);
            line(ui, Rect::from_min_max(r.min + vec2(64.0, 0.0), r.max), &e.name, font(13.0), self.colors.muted, Align2::LEFT_CENTER);
            if own {
                if self.button(ui, ("edit", &e.id), Rect::from_center_size(pos2(r.right() - 44.0, r.center().y), Vec2::splat(26.0)), "pencil", 14.0, "Edit", false, true).clicked() { self.form.engine = Some(e.clone()); }
                if self.button(ui, ("remove", &e.id), Rect::from_center_size(pos2(r.right() - 14.0, r.center().y), Vec2::splat(26.0)), "trash", 14.0, "Remove", false, true).clicked() { self.store.settings.custom_engines.retain(|c| c.id != e.id); self.store.touch(SETTINGS); }
            }
        }
        ui.add_space(12.0);
        let Some(mut e) = self.form.engine.take() else { if self.text_button(ui, "Add an engine", false).clicked() { self.form.engine = Some(Engine::default()); } return };
        self.heading(ui, if e.id.is_empty() { "New engine" } else { "Edit engine" });
        self.note(ui, "Search for “test” on the site, copy the address of the results page and paste it here.");
        let width = ui.available_width() - 4.0;
        field(ui, &mut e.name, "Name", width, false);
        ui.add_space(6.0);
        field(ui, &mut e.url, "https://example.com/search?q=test", width, false);
        ui.add_space(6.0);
        field(ui, &mut e.keyword, "Shortcut, such as ex", 200.0, false);
        if !self.form.engine_error.is_empty() { ui.add_space(6.0); ui.label(RichText::new(&self.form.engine_error).color(self.colors.red).size(12.5)); }
        ui.add_space(10.0);
        let (mut save, mut cancel) = (false, false);
        ui.horizontal(|ui| { save = self.text_button(ui, "Save", true).clicked(); cancel = self.text_button(ui, "Cancel", false).clicked(); });
        if cancel { self.form.engine_error.clear(); return; }
        if save {
            match check_engine(&e, &self.store.engines()) {
                Ok(good) => { let list = &mut self.store.settings.custom_engines; list.retain(|c| c.id != good.id); list.push(good); self.store.touch(SETTINGS); self.form.engine_error.clear(); return; }
                Err(why) => self.form.engine_error = why,
            }
        }
        self.form.engine = Some(e);
    }

    fn passwords(&mut self, ui: &mut Ui) {
        let c = self.colors;
        self.note(ui, "Encrypted, and kept only on this computer. When you’re on a site with a saved login, a key appears in the address bar: click it to fill it in.");
        let all = match self.logins().clone() { Ok(l) => l, Err(e) => { ui.label(RichText::new(e).color(c.red)); return; } };
        ui.horizontal(|ui| {
            field(ui, &mut self.form.logins, "Search your logins", 260.0, false);
            if self.text_button(ui, "Add", false).clicked() { self.form.adding = true; }
            if self.text_button(ui, "Import a CSV file", false).clicked() { self.choose(File::Passwords); }
        });
        ui.add_space(10.0);
        if self.form.adding {
            let width = ui.available_width() - 4.0;
            field(ui, &mut self.form.site, "Website, such as example.com", width, false);
            ui.add_space(6.0);
            ui.horizontal(|ui| { field(ui, &mut self.form.user, "Username or email", width / 2.0 - 20.0, false); field(ui, &mut self.form.pass, "Password", width / 2.0 - 20.0, true); });
            ui.add_space(8.0);
            ui.horizontal(|ui| { if self.text_button(ui, "Save", true).clicked() { self.save_login(); } if self.text_button(ui, "Cancel", false).clicked() { self.form.adding = false; self.form.pass.clear(); } });
            ui.add_space(12.0);
        }
        let q = self.form.logins.trim().to_lowercase();
        let shown: Vec<_> = all.iter().filter(|l| q.is_empty() || l.url.to_lowercase().contains(&q) || l.username.to_lowercase().contains(&q) || l.name.to_lowercase().contains(&q)).collect();
        if shown.is_empty() { ui.add_space(10.0); ui.label(RichText::new(if all.is_empty() { "No saved passwords yet." } else { "Nothing found." }).color(c.faint)); return; }
        self.note(ui, &format!("{} saved", all.len()));
        for l in shown {
            let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 46.0), Sense::hover());
            if !ui.is_rect_visible(r) { continue; }
            ui.painter().hline(r.x_range(), r.bottom() - 0.5, Stroke::new(1.0, c.border));
            match self.site_icon(&l.url) { Some(t) => self.image(ui, pos2(r.left() + 10.0, r.center().y), 16.0, t, egui::Color32::WHITE), None => self.icon(ui, pos2(r.left() + 10.0, r.center().y), "key", 15.0, c.icon) }
            let text = Rect::from_min_max(r.min + vec2(32.0, 6.0), pos2(r.right() - 130.0, r.bottom()));
            line(ui, Rect::from_min_size(text.min, vec2(text.width(), 18.0)), &vault::site(&l.url), font(13.5), c.text, Align2::LEFT_CENTER);
            let open = self.form.shown.as_ref().filter(|(id, _)| *id == l.id).map(|(_, p)| p.clone());
            let below = match &open { Some(p) => format!("{}   {p}", l.username), None if l.username.is_empty() => "No username".into(), None => l.username.clone() };
            line(ui, Rect::from_min_size(text.min + vec2(0.0, 18.0), vec2(text.width(), 16.0)), &below, font(12.0), c.muted, Align2::LEFT_CENTER);
            let slot = |i: f32| Rect::from_center_size(pos2(r.right() - 14.0 - i * 30.0, r.center().y), Vec2::splat(26.0));
            let sure = self.form.remove.as_deref() == Some(&l.id);
            if self.button(ui, ("pw-remove", &l.id), slot(0.0), if sure { "check" } else { "trash" }, 14.0, if sure { "Click again to delete it" } else { "Delete" }, sure, true).clicked() {
                if sure { if let Err(e) = self.vault.remove(&l.id) { self.notice(e, NoticeKind::Plain, 6); } self.logins = None; self.form.remove = None; } else { self.form.remove = Some(l.id.clone()); }
            }
            if self.button(ui, ("pw-copy", &l.id), slot(1.0), "key", 14.0, "Copy password", false, true).clicked() { let ok = self.vault.password(&l.id).is_ok_and(|p| vault::copy_secret(&p)); self.notice(if ok { "Password copied" } else { "Couldn’t copy the password" }, NoticeKind::Plain, 3); }
            if self.button(ui, ("pw-user", &l.id), slot(2.0), "copy", 14.0, "Copy username", false, !l.username.is_empty()).clicked() { ui.ctx().copy_text(l.username.clone()); self.notice("Username copied", NoticeKind::Plain, 3); }
            if self.button(ui, ("pw-show", &l.id), slot(3.0), if open.is_some() { "eye-off" } else { "eye" }, 14.0, if open.is_some() { "Hide" } else { "Show password" }, false, true).clicked() { self.form.shown = if open.is_some() { None } else { self.vault.password(&l.id).ok().map(|p| (l.id.clone(), p)) }; }
        }
    }

    fn extensions(&mut self, ui: &mut Ui) {
        let c = self.colors;
        self.note(ui, "Link runs Chrome extensions. Open one in the Chrome Web Store and press “Add to Link” in the address bar, or paste its address here.");
        if self.running.low_memory { self.note(ui, "Extensions are off while Ultra RAM Saver is on. They come back when you turn it off."); }
        ui.horizontal(|ui| {
            let r = field(ui, &mut self.form.extension, "Chrome Web Store address", 280.0, false);
            let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            if (self.text_button(ui, if self.installing { "Adding…" } else { "Add" }, true).clicked() || enter) && !self.form.extension.trim().is_empty() { let t = std::mem::take(&mut self.form.extension); self.add_from_store(&t); }
            if self.text_button(ui, "Open the store", false).clicked() { self.open(Open::url("https://chromewebstore.google.com/")); }
            if self.text_button(ui, "Load a folder", false).clicked() { self.choose(File::Extension); }
        });
        ui.add_space(14.0);
        let list = self.store.settings.extensions.clone();
        if list.is_empty() { ui.label(RichText::new("No extensions yet.").color(c.faint)); }
        for e in list {
            let g = ui.painter().layout(e.description.clone(), font(12.5), c.muted, ui.available_width() - 170.0);
            let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), g.size().y.min(52.0) + 44.0), Sense::hover());
            ui.painter().hline(r.x_range(), r.bottom() - 0.5, Stroke::new(1.0, c.border));
            match self.picture(&e) { Some(t) => self.image(ui, pos2(r.left() + 14.0, r.top() + 24.0), 24.0, t, egui::Color32::WHITE), None => self.icon(ui, pos2(r.left() + 14.0, r.top() + 24.0), "puzzle", 20.0, c.icon) }
            line(ui, Rect::from_min_size(r.min + vec2(42.0, 11.0), vec2(r.width() - 180.0, 20.0)), &format!("{}  {}", e.name, e.version), font(14.0), c.text, Align2::LEFT_CENTER);
            ui.painter().with_clip_rect(Rect::from_min_size(r.min + vec2(42.0, 32.0), vec2(r.width(), 54.0))).galley(r.min + vec2(42.0, 32.0), g, c.muted);
            let y = r.top() + 26.0;
            if self.switch(ui, Rect::from_center_size(pos2(r.right() - 20.0, y), vec2(40.0, 22.0)), &format!("{} on", e.id), e.enabled) {
                if let Some(x) = self.store.settings.extensions.iter_mut().find(|x| x.id == e.id) { x.enabled ^= true; }
                self.sync_extensions(None, None);
            }
            let sure = self.form.remove.as_deref() == Some(&e.id);
            if self.button(ui, ("ext-remove", &e.id), Rect::from_center_size(pos2(r.right() - 60.0, y), Vec2::splat(26.0)), if sure { "check" } else { "trash" }, 14.0, if sure { "Click again to remove it" } else { "Remove" }, sure, true).clicked() { if sure { self.form.remove = None; self.remove_extension(&e.id); } else { self.form.remove = Some(e.id.clone()); } }
            if !e.options.is_empty() && e.enabled && self.button(ui, ("ext-options", &e.id), Rect::from_center_size(pos2(r.right() - 90.0, y), Vec2::splat(26.0)), "settings", 14.0, "Its settings", false, true).clicked() { self.open(Open::url(format!("chrome-extension://{}/{}", e.id, e.options))); }
        }
    }

    pub fn importing(&mut self, ui: &mut Ui) {
        self.note(ui, "Bring your bookmarks, history, sign-ins and extensions from another browser. Close that browser first.");
        self.browsers(ui);
        self.heading(ui, "From a file");
        if self.action(ui, "Bookmarks", "Every browser can save its bookmarks as an HTML file.", "Choose file") { self.choose(File::Bookmarks); }
        if self.action(ui, "Passwords", "Export them as a CSV file in your other browser’s password settings. Delete that file afterwards: anyone can read it.", "Choose file") { self.choose(File::Passwords); }
        if self.action(ui, "Cookies", "To stay signed in to sites whose cookies a browser won’t hand over. A cookies.txt or JSON file from a cookie export extension. Delete it afterwards.", "Choose file") { self.choose(File::Cookies); }
    }
    /// The browsers on this computer, with what to bring over from each.
    pub fn browsers(&mut self, ui: &mut Ui) {
        let c = self.colors;
        self.find_browsers();
        let list = self.imports.take().unwrap_or_default();
        if list.is_empty() { ui.label(RichText::new("No other browsers found on this computer.").color(c.faint)); }
        let (mut list, mut start) = (list, None);
        for (i, m) in list.iter_mut().enumerate() {
            let lines = m.report.len() as f32;
            let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 70.0 + lines * 18.0), Sense::hover());
            ui.painter().rect(r.shrink2(vec2(0.0, 4.0)), 8.0, c.side, Stroke::new(1.0, c.border), StrokeKind::Inside);
            let name = if m.source.profile.is_empty() || m.source.profile == "Default" { m.source.name.clone() } else { format!("{}, {}", m.source.name, m.source.profile) };
            line(ui, Rect::from_min_size(r.min + vec2(14.0, 12.0), vec2(r.width() - 130.0, 20.0)), &name, font(14.0), c.text, Align2::LEFT_CENTER);
            let mut x = r.left() + 14.0;
            let w = &mut m.want;
            let chromium = m.source.kind == crate::import::Kind::Chromium;
            for (label, on) in [("Bookmarks", Some(&mut w.bookmarks)), ("History", Some(&mut w.history)), ("Cookies", Some(&mut w.cookies)), ("Extensions", chromium.then_some(&mut w.extensions))] {
                let Some(on) = on else { continue };
                let g = ui.painter().layout_no_wrap(label.into(), font(12.5), c.muted);
                let b = Rect::from_min_size(pos2(x, r.top() + 37.0), vec2(g.size().x + 24.0, 18.0));
                let hit = ui.interact(b, ui.scope_id().with(("want", i, label)), Sense::click());
                hit.widget_info(|| egui::WidgetInfo::selected(egui::Role::CheckBox, true, *on, label));
                let k = Rect::from_center_size(pos2(b.left() + 8.0, b.center().y), Vec2::splat(14.0));
                ui.painter().rect(k, 3.0, if *on { c.accent } else { c.field }, Stroke::new(1.0, c.border_strong), StrokeKind::Inside);
                if *on { self.icon(ui, k.center(), "check", 11.0, c.on_accent); }
                ui.painter().galley(pos2(b.left() + 21.0, b.center().y - g.size().y / 2.0), g, c.muted);
                mark(ui, &format!("{label} {i}"), b);
                if hit.clicked() { *on = !*on; }
                x = b.right() + 14.0;
            }
            for (n, (good, text)) in m.report.iter().enumerate() { line(ui, Rect::from_min_size(r.min + vec2(14.0, 60.0 + n as f32 * 18.0), vec2(r.width() - 28.0, 18.0)), text, font(12.5), if *good { c.muted } else { c.orange }, Align2::LEFT_CENTER); }
            let done = !m.report.is_empty();
            inner(ui, Rect::from_min_max(pos2(r.right() - 112.0, r.top() + 14.0), r.max), &format!("import{i}"), |ui| if self.text_button(ui, if m.busy { "Importing…" } else if done { "Import again" } else { "Import" }, !m.busy && !done).clicked() { start = Some(i); });
        }
        self.imports = Some(list);
        if let Some(i) = start { self.import(i); }
    }

    fn vpn_page(&mut self, ui: &mut Ui) {
        let v = self.store.settings.vpn.clone();
        self.note(ui, "Hides your address from sites by sending everything Link loads through other computers. If the VPN stops working, pages stop loading instead of going out without it.");
        let (text, bad) = self.vpn_text();
        if self.set_switch(ui, "Use the VPN", &text, v.enabled) { self.change_vpn(|s| s.enabled = !v.enabled); }
        if bad { ui.add_space(6.0); ui.label(RichText::new("Pages stay blocked until this works or you turn the VPN off.").color(self.colors.orange).size(12.5)); }
        if let Some(m) = self.choice(ui, "Route", "How your traffic leaves this computer.", &v.mode, &[("tor", "Link VPN (free)"), ("custom", "Your own server")]) { self.change_vpn(|s| s.mode = m); }
        if v.mode == "tor" {
            if let Some(c) = self.choice(ui, "Country", "Where sites think you are. “Fastest” lets Link choose.", &v.country, &vpn::COUNTRIES) { self.change_vpn(|s| s.country = c); }
            if v.enabled && self.vpn.0 == vpn::State::On && self.action(ui, "Another exit", "For a site that blocks the address you have now.", "Switch") { vpn::new_exit(); }
            ui.add_space(10.0);
            self.note(ui, "Link VPN uses the Tor network: three computers run by volunteers, so no single one knows both who you are and what you visit. There’s nothing to install or sign up for. It’s slower than a paid VPN, and some sites ask you to prove you’re human.");
        } else {
            ui.add_space(10.0);
            self.note(ui, "Mullvad, NordVPN, Proton VPN and others give you the address of a SOCKS5 or HTTPS proxy on their website. Only Link uses it, not your other programs.");
            let mut f = self.form.vpn.take().unwrap_or_else(|| store::Vpn { password: String::new(), ..v.clone() });
            egui::ComboBox::from_id_salt("server-kind").selected_text(match f.kind.as_str() { "http" => "HTTP", "https" => "HTTPS", _ => "SOCKS5" }).show_ui(ui, |ui| for (k, name) in [("socks5", "SOCKS5"), ("http", "HTTP"), ("https", "HTTPS")] { if ui.selectable_label(f.kind == k, name).clicked() { f.kind = k.into(); } });
            ui.add_space(6.0);
            ui.horizontal(|ui| { field(ui, &mut f.host, "Address, such as nl.example.com", 330.0, false); field(ui, &mut f.port, "Port", 90.0, false); });
            ui.add_space(6.0);
            ui.horizontal(|ui| { field(ui, &mut f.username, "Username, if it needs one", 210.0, false); field(ui, &mut f.password, if v.password.is_empty() { "Password" } else { "Password (saved)" }, 210.0, true); });
            ui.add_space(10.0);
            if self.text_button(ui, "Save", true).clicked() {
                let same = f.host == v.host && f.username == v.username;
                // Leaving the password empty keeps the saved one, unless it belongs to another account.
                let password = if f.password.is_empty() && same { v.password.clone() } else { vault::lock_text(&f.password).unwrap_or_default() };
                self.change_vpn(|s| *s = store::Vpn { kind: f.kind.clone(), host: f.host.trim().into(), port: f.port.trim().into(), username: f.username.trim().into(), password, ..s.clone() });
                self.notice("Saved", NoticeKind::Plain, 2);
            } else { self.form.vpn = Some(f); }
        }
        if !v.bypass.is_empty() {
            self.heading(ui, "Sites that go around the VPN");
            self.note(ui, "These can see your real address.");
            for site in v.bypass { if self.action(ui, &site, "", "Use the VPN") { self.change_vpn(|s| s.bypass.retain(|h| *h != site)); } }
        }
    }

    /// The very first start.
    pub fn welcome(&mut self, ui: &mut Ui, rect: Rect) {
        if !self.store.settings.onboarded { self.store.settings.onboarded = true; self.store.touch(SETTINGS); }
        let body = Rect::from_center_size(rect.center(), vec2(600.0f32.min(rect.width() - 40.0), rect.height()));
        inner(ui, body, "welcome", |ui| { ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            ui.set_width(body.width() - 14.0);
            ui.add_space((rect.height() * 0.08).max(24.0));
            let (r, _) = ui.allocate_exact_size(vec2(48.0, 48.0), Sense::hover());
            if let Some(l) = &self.logo { self.image(ui, r.center(), 48.0, l.id(), egui::Color32::WHITE); }
            ui.add_space(10.0);
            ui.label(RichText::new("Welcome to Link").font(bold(26.0)));
            ui.add_space(4.0);
            self.note(ui, "Ads and trackers are already blocked. Everything below is also in the settings.");
            let s = self.store.settings.clone();
            if let Some(t) = self.choice(ui, "Theme", "", &s.theme, &[("dark", "Dark"), ("light", "Light"), ("system", "Same as Windows")]) { self.set_theme(&t); }
            let all = self.store.engines();
            let options: Vec<(&str, &str)> = all.iter().map(|e| (e.id.as_str(), e.name.as_str())).collect();
            if let Some(e) = self.choice(ui, "Search engine", "Link Search shows results without a web page around them.", &s.search_engine, &options) { self.store.settings.search_engine = e; self.store.touch(SETTINGS); }
            self.heading(ui, "Bring your things over");
            self.note(ui, "Close the other browser first, or it keeps some of its files locked.");
            self.browsers(ui);
            ui.add_space(18.0);
            if self.text_button(ui, "Start browsing", true).clicked() { self.overlay = Overlay::None; self.focus_address = true; }
            ui.add_space(40.0);
        }); });
    }

    fn about(&mut self, ui: &mut Ui) {
        self.setting(ui, &format!("Link {}", env!("CARGO_PKG_VERSION")), "Written in Rust. Pages are drawn by WebView2, the web engine that comes with Windows.", |_, _, _| {});
        if self.look_at.is_some() {
            let (about, label) = match &self.update {
                Update::Unknown => ("Link looks for new versions by itself.".into(), "Check now"), Update::Looking => ("Looking…".into(), "Check now"), Update::Latest => ("This is the newest version.".into(), "Check now"),
                Update::Getting(v) => (format!("Getting Link {v}…"), "Check now"), Update::Ready(v, _) => (format!("Link {v} is ready. It installs itself when you close Link."), "Restart now"), Update::Failed(e) => (format!("That didn’t work: {e}"), "Try again"),
            };
            if self.action(ui, "Updates", &about, label) { if label == "Restart now" { self.update_now(); } else { self.look_for_update(); } }
        } else { self.setting(ui, "Updates", "This copy of Link isn’t installed, so it doesn’t update itself.", |_, _, _| {}); }
        let folder = self.store.dir.display().to_string();
        if self.action(ui, "Your data", "Settings, bookmarks, history and passwords stay on this computer.", "Open folder") { system::open(&folder); }
    }
}

/// Turns the address of a results page into one Link can search with.
fn check_engine(e: &Engine, all: &[Engine]) -> Result<Engine, String> {
    let (name, mut url, keyword) = (e.name.trim().to_owned(), e.url.trim().to_owned(), e.keyword.trim().to_lowercase());
    if name.is_empty() { return Err("Give it a name.".into()); }
    if !url.contains("://") { url = format!("https://{url}"); }
    if !url.contains("%s") {
        // The word you searched for, or else the first thing that looks like a search.
        let at = ["=test", "/test"].iter().find_map(|t| url.find(t).map(|i| (i + 1, 4))).or_else(|| ["?q=", "&q=", "?query=", "?search=", "?s="].iter().find_map(|t| url.find(t).map(|i| { let from = i + t.len(); (from, url[from..].find('&').unwrap_or(url.len() - from)) })));
        let Some((from, len)) = at else { return Err("Link can’t see where the search goes in this address. Put %s there.".into()) };
        url.replace_range(from..from + len, "%s");
    }
    if !(url.starts_with("https://") || url.starts_with("http://")) || crate::block::host(&url.replace("%s", "x")).is_empty() { return Err("That isn’t a web address.".into()); }
    if keyword.contains(char::is_whitespace) { return Err("The shortcut has to be one word.".into()); }
    if !keyword.is_empty() && let Some(other) = all.iter().find(|o| o.id != e.id && o.keyword == keyword) { return Err(format!("{} already uses “{keyword}”.", other.name)); }
    Ok(Engine { id: if e.id.is_empty() { format!("custom-{}", crate::store::uid()) } else { e.id.clone() }, name, keyword, url, suggest: e.suggest.clone() })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn finds_where_the_search_goes() {
        let url = |u: &str| check_engine(&Engine { name: "X".into(), url: u.into(), ..Default::default() }, &[]).map(|e| e.url);
        assert_eq!(url("https://a.test/s?lang=en&q=test&x=1").unwrap(), "https://a.test/s?lang=en&q=%s&x=1");
        assert_eq!(url("a.test/find/test").unwrap(), "https://a.test/find/%s");
        assert_eq!(url("https://a.test/?q=cats+dogs&p=2").unwrap(), "https://a.test/?q=%s&p=2");
        assert_eq!(url("https://a.test/%s").unwrap(), "https://a.test/%s");
        assert!(url("https://a.test/").is_err() && url("javascript://%s").is_err() && url("").is_err());
        let all = crate::store::builtin_engines();
        assert!(check_engine(&Engine { name: "X".into(), url: "https://a.test/%s".into(), keyword: "YT".into(), ..Default::default() }, &all).is_err());
    }
}
