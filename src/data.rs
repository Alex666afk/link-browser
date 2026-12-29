//! Passwords, extensions, importing and clearing: everything around your own data.
use std::path::PathBuf;

use crate::app::{App, Job, NoticeKind, Open, Popup};
use crate::block::host;
use crate::engine::{Download, DownloadState, EXTENSION_PAGE, Event, Page, Snapshot, Stop};
use crate::extensions::{self, Extension};
use crate::import::{self, Found, Kind, Source, Want};
use crate::install::{self, Update};
use crate::store::{HISTORY, SESSION, SETTINGS, Store, Vpn};
use crate::video;
use crate::vpn::{self, Route};
use crate::system;
use crate::vault::{self, Login};

/// A browser found on this computer, what to bring over, and how that went.
pub struct Import { pub source: Source, pub want: Want, pub busy: bool, pub report: Vec<(bool, String)> }
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum File { Bookmarks, Passwords, Cookies, Extension }
/// What you're typing in the settings.
#[derive(Default)]
pub struct Form {
    pub logins: String, pub site: String, pub user: String, pub pass: String, pub adding: bool, pub shown: Option<(String, String)>, pub extension: String,
    pub vpn: Option<Vpn>, pub to_clear: bool, pub engine: Option<crate::store::Engine>, pub engine_error: String, pub homepage: Option<String>, pub forget: [bool; 3], pub remove: Option<String>,
}
/// Sends the VPN where the settings say.
pub fn steer_vpn(store: &Store, ctx: &egui::Context) {
    let v = &store.settings.vpn;
    if !v.enabled && vpn::port().is_none() { return; }
    let ctx = ctx.clone();
    // If the relay can't start, pages are sent to a port where nobody answers rather than out directly.
    let _ = vpn::start(store.dir.clone(), move || ctx.request_repaint());
    vpn::set(route(v), v.bypass.clone());
}
fn route(v: &Vpn) -> Route {
    if !v.enabled { return Route::Direct; }
    match v.mode.as_str() {
        "tor" => Route::Tor { country: v.country.clone() },
        "custom" => {
            let kind = match v.kind.as_str() { "http" => vpn::Kind::Http, "https" => vpn::Kind::Https, _ => vpn::Kind::Socks5 };
            let (host, Ok(port)) = (v.host.trim().to_owned(), v.port.trim().parse()) else { return Route::Blocked("Your server needs an address and a port.".into()) };
            if host.is_empty() { return Route::Blocked("Your server needs an address and a port.".into()); }
            let Some(password) = vault::unlock_text(&v.password) else { return Route::Blocked("Type your server’s password again.".into()) };
            Route::Server(vpn::Server { kind, host, port, user: v.username.clone(), password })
        }
        _ => Route::Blocked("This version of Link can’t use a PAC script. Choose another route.".into()),
    }
}

/// "1 tab" or "3 tabs".
pub fn many(n: usize, one: &str, more: &str) -> String { format!("{n} {}", if n == 1 { one } else { more }) }

/// Not one of the listed browsers: the first start after the Electron version.
const FIRST_START: usize = usize::MAX;

const FILL: &str = r#"((user, password) => {
  const usable = (e) => { const r = e.getBoundingClientRect(); return r.width > 0 && r.height > 0 && !e.disabled && !e.readOnly; };
  const set = (e, v) => { e.focus(); Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value').set.call(e, v); for (const t of ['input', 'change']) e.dispatchEvent(new Event(t, { bubbles: true })); };
  const all = [...document.querySelectorAll('input')].filter(usable);
  const pass = all.find((e) => e.type === 'password');
  const text = (e) => /^(text|email|tel)$/.test(e.type);
  const name = pass ? all.slice(0, all.indexOf(pass)).reverse().find(text) : all.find((e) => text(e) && /user|email|login|account|identifier/i.test([e.name, e.id, e.autocomplete, e.type].join(' ')));
  if (name && user) set(name, user);
  if (pass) set(pass, password);
  return !!(name || pass);
})"#;

impl App {
    // ---------- VPN ----------
    pub fn change_vpn(&mut self, change: impl FnOnce(&mut Vpn)) {
        let before = self.store.settings.vpn.clone();
        change(&mut self.store.settings.vpn);
        if before == self.store.settings.vpn { return; }
        self.store.touch(SETTINGS);
        steer_vpn(&self.store, &self.ctx);
        // The web engine only learns where to send its traffic when it starts.
        if self.store.settings.vpn.enabled && self.running.proxy.is_none() { self.restart_engine(); }
    }

    // ---------- passwords ----------
    pub fn logins(&mut self) -> &Result<Vec<Login>, String> { if self.logins.is_none() { self.logins = Some(self.vault.list()); } self.logins.as_ref().unwrap() }
    /// Logins saved for the page in front. Not in private tabs.
    pub fn logins_here(&mut self) -> Vec<Login> {
        let Some(url) = self.current().filter(|t| !t.private && t.page.is_some() && t.url.starts_with("http")).map(|t| t.url.clone()) else { return vec![] };
        let site = vault::site(&url);
        match self.logins() { Ok(all) => all.iter().filter(|l| vault::site(&l.url) == site).cloned().collect(), Err(_) => vec![] }
    }
    pub fn fill(&mut self, login: &Login) {
        let id = self.active;
        let Some(t) = self.current() else { return };
        // Only on the site it belongs to, and never over an open connection if it was saved for a secure one.
        if vault::site(&t.url) != vault::site(&login.url) || (login.url.starts_with("https:") && t.url.starts_with("http:")) { return self.notice("This page isn’t secure, so Link won’t fill the password in.", NoticeKind::Plain, 6); }
        let password = match self.vault.password(&login.id) { Ok(p) => p, Err(e) => return self.notice(e, NoticeKind::Plain, 6) };
        let script = format!("{FILL}({}, {})", serde_json::Value::from(login.username.as_str()), serde_json::Value::from(password));
        let events = self.events.clone();
        if let Some(p) = self.current().and_then(|t| t.page.as_ref()) { p.run(&script, move |r| events.push(id, Event::Filled(r == "true"))); }
    }
    pub fn save_login(&mut self) {
        let site = self.form.site.trim().to_owned();
        if site.is_empty() || self.form.pass.is_empty() { return self.notice("A website and a password are needed.", NoticeKind::Plain, 4); }
        let url = if site.contains("://") { site } else { format!("https://{site}") };
        match self.vault.add(&url, self.form.user.trim(), &self.form.pass) { Ok(()) => { self.form.site.clear(); self.form.user.clear(); self.form.pass.clear(); self.form.adding = false; } Err(e) => self.notice(e, NoticeKind::Plain, 8) }
        self.logins = None;
    }

    // ---------- extensions ----------
    pub fn extension_dir(&self) -> PathBuf { self.store.dir.join("extensions") }
    pub fn add_from_store(&mut self, text: &str) {
        let Some(id) = extensions::store_id(text).map(str::to_owned) else { return self.notice("That isn’t a Chrome Web Store link.", NoticeKind::Plain, 5) };
        if self.installing { return; }
        self.installing = true;
        let dir = self.extension_dir();
        self.job(move || Job::Extension(extensions::download(&id, &dir, "146.0.0.0")));
    }
    pub fn keep_extension(&mut self, e: Extension) {
        let id = e.id.clone();
        let list = &mut self.store.settings.extensions;
        list.retain(|x| x.id != e.id && x.path != e.path);
        list.push(e);
        self.store.touch(SETTINGS);
        self.sync_extensions(Some(id), None);
    }
    pub fn sync_extensions(&mut self, again: Option<String>, gone: Option<String>) {
        self.synced = true;
        // They're off then, and catch up once the engine runs without Ultra RAM Saver.
        if self.running.low_memory { return; }
        self.engine.sync_extensions(self.store.settings.extensions.iter().map(|e| (e.path.clone(), e.id.clone(), e.enabled)).collect(), again, gone);
    }
    pub fn remove_extension(&mut self, id: &str) {
        let Some(i) = self.store.settings.extensions.iter().position(|e| e.id == id) else { return };
        let e = self.store.settings.extensions.remove(i);
        self.store.touch(SETTINGS);
        self.sync_extensions(None, Some(e.id));
        // A folder you loaded yourself is yours; only Link's own copy goes.
        if e.path.starts_with(self.extension_dir()) { let _ = std::fs::remove_dir_all(e.path); }
    }
    pub(crate) fn extension_loaded(&mut self, path: PathBuf, result: Result<String, String>) {
        let Some(e) = self.store.settings.extensions.iter_mut().find(|e| e.path == path) else { return };
        let text = match result { Ok(id) => { e.id = id; format!("“{}” is ready", e.name) } Err(why) => { e.enabled = false; format!("“{}” doesn’t work in Link: {why}", e.name) } };
        self.store.touch(SETTINGS);
        self.notice(text, NoticeKind::Plain, 5);
    }
    /// Shows what the extension's own button opens, or its settings in a tab if it has no window.
    pub fn open_extension(&mut self, id: &str, at: egui::Pos2) {
        let Some(e) = self.store.settings.extensions.iter().find(|e| e.id == id).cloned() else { return };
        self.popup = None;
        if e.popup.is_empty() { if !e.options.is_empty() { self.open(Open::url(format!("chrome-extension://{id}/{}", e.options))); } return; }
        let page = self.engine.open(EXTENSION_PAGE, &format!("chrome-extension://{id}/{}", e.popup), false, [380, 200], Snapshot::default(), None);
        self.extension_page = Some((page, [380.0, 200.0]));
        self.popup = Some((Popup::Extension, at));
    }
    /// Events of an extension's little window.
    pub(crate) fn extension_event(&mut self, event: Event) {
        match event {
            Event::Loaded(_) => for wait in [0, 150, 500, 1500] { self.measure_at.push(std::time::Instant::now() + std::time::Duration::from_millis(wait)); },
            Event::Size(w, h) => if let Some((_, size)) = &mut self.extension_page { *size = [w.clamp(60.0, 800.0).ceil(), h.clamp(40.0, 600.0).ceil()]; }
            Event::NewTab { url, background, opener } => { drop(opener); self.open(Open { url, background, ..Default::default() }); }
            Event::Close | Event::Failed(_) | Event::Crashed => self.popup = None,
            _ => {}
        }
    }

    // ---------- updates ----------
    pub fn look_for_update(&mut self) {
        if matches!(self.update, Update::Looking | Update::Getting(_) | Update::Ready(..)) { return; }
        self.update = Update::Looking;
        let (dir, send, ctx) = (self.store.dir.clone(), self.jobs.0.clone(), self.ctx.clone());
        std::thread::spawn(move || install::look(&dir, |u| { let _ = send.send(Job::Update(u)); ctx.request_repaint(); }));
    }
    pub fn update_now(&mut self) { self.restart = true; self.ctx.send_viewport_cmd(egui::ViewportCommand::Close); }

    // ---------- videos ----------
    pub fn save_video(&mut self) {
        let Some(url) = self.current().filter(|t| t.url.starts_with("http")).map(|t| t.url.clone()) else { return self.notice("Open a page with a video first.", NoticeKind::Plain, 4) };
        let running = video::Running::default();
        // The engine counts its downloads up from 1; these come from the other end.
        let id = u64::MAX - self.videos;
        self.videos += 1;
        let (tools, folder, send, ctx, r) = (self.store.dir.join("tools"), self.engine.downloads_dir.borrow().clone(), self.jobs.0.clone(), self.ctx.clone(), running.clone());
        self.downloads.insert(0, Download { id, path: folder.join("Video"), received: 0, total: 0, state: DownloadState::Running, stop: Some(Stop(std::rc::Rc::new(move || video::stop(&running)))) });
        self.notice("Saving the video. You can follow it under Downloads.", NoticeKind::Plain, 5);
        std::thread::spawn(move || {
            let mut told = std::time::Instant::now();
            let result = video::save(&url, &tools, &folder, &r, |file, done, all| if told.elapsed().as_millis() > 200 { told = std::time::Instant::now(); let _ = send.send(Job::Video(id, file.to_owned(), done, all, None)); ctx.request_repaint(); });
            let (path, end) = match result { Ok(p) => (p, Ok(())), Err(e) => (PathBuf::new(), Err(e)) };
            let size = std::fs::metadata(&path).map_or(0, |m| m.len() as i64);
            let _ = send.send(Job::Video(id, path, size, size, Some(end)));
            ctx.request_repaint();
        });
    }
    pub(crate) fn video_at(&mut self, id: u64, path: PathBuf, received: i64, total: i64, end: Option<Result<(), String>>) {
        let Some(d) = self.downloads.iter_mut().find(|d| d.id == id) else { return }; // cancelled
        if !path.as_os_str().is_empty() { d.path = path; }
        (d.received, d.total) = (received, total);
        let Some(end) = end else { return };
        d.stop = None;
        d.state = if end.is_ok() { DownloadState::Done } else { DownloadState::Failed };
        let path = d.path.clone();
        match end { Ok(()) => self.notice(format!("Saved {}", path.file_name().unwrap_or_default().to_string_lossy()), NoticeKind::Show(path), 8), Err(e) => self.notice(e, NoticeKind::Plain, 8) }
    }

    // ---------- importing ----------
    pub fn find_browsers(&mut self) { if self.imports.is_none() { self.imports = Some(vec![]); self.job(|| Job::Sources(import::here())); } }
    pub fn import(&mut self, i: usize) {
        let Some(list) = &mut self.imports else { return };
        let Some(m) = list.get_mut(i).filter(|m| !m.busy) else { return };
        (m.busy, m.report) = (true, vec![]);
        let (source, want) = (m.source.clone(), m.want);
        self.read_from(i, source, want);
    }
    fn read_from(&self, i: usize, source: Source, want: Want) {
        let dir = self.extension_dir();
        self.job(move || {
            let mut found = import::read(&source, want);
            let copied: Vec<Extension> = std::mem::take(&mut found.extensions).iter().filter_map(|p| extensions::copy(p, &dir, &source.name).ok()).collect();
            Job::Imported(i, found, copied)
        });
    }
    pub(crate) fn imported(&mut self, i: usize, found: Found, copied: Vec<Extension>) {
        let mut marks = 0;
        fn count(n: &[crate::store::Node]) -> usize { n.iter().map(|n| if n.is_folder() { count(n.kids()) } else { 1 }).sum() }
        if !found.bookmarks.is_empty() { marks = count(&found.bookmarks); self.store.add_tree(&found.label, found.bookmarks); }
        let visits = found.history.len();
        self.store.merge_history(found.history);
        let extensions = copied.len();
        for e in copied { self.keep_extension(e); }
        let now = crate::store::now() as f64 / 1000.0;
        let cookies: Vec<_> = found.cookies.iter().filter_map(|c| c.params(now)).collect();
        let want = self.imports.as_mut().and_then(|l| l.get_mut(i)).map(|m| m.want);
        if i == FIRST_START { for p in &found.problems { self.notice(format!("{p} You can also do this later under Settings, Import."), NoticeKind::Plain, 15); } }
        if let Some(m) = self.imports.as_mut().and_then(|l| l.get_mut(i)) {
            m.busy = false;
            let w = want.unwrap();
            if w.bookmarks { m.report.push((true, many(marks, "bookmark", "bookmarks"))); }
            if w.history { m.report.push((true, many(visits, "page of history", "pages of history"))); }
            if w.extensions { m.report.push((true, many(extensions, "extension", "extensions"))); }
            m.report.extend(found.problems.into_iter().map(|p| (false, p)));
        }
        if want.is_none_or(|w| w.cookies) { self.cookies_for.push_back(i); self.engine.store_cookies(cookies); }
    }
    pub(crate) fn cookies_stored(&mut self, n: usize) {
        match self.cookies_for.pop_front() {
            // The pages opened before you were signed in.
            Some(FIRST_START) => if n > 0 { self.notice("Your bookmarks, history, passwords and sign-ins came over from the old Link.", NoticeKind::Plain, 10); self.reload(false); },
            Some(i) => if let Some(m) = self.imports.as_mut().and_then(|l| l.get_mut(i)) { m.report.insert(0, (true, format!("{}, so you stay signed in there", many(n, "cookie", "cookies")))); },
            None => self.notice(format!("{} imported. Reload those sites to be signed in.", many(n, "cookie", "cookies")), NoticeKind::Plain, 6),
        }
    }
    pub fn choose(&mut self, what: File) {
        let window = self.window.0 as isize;
        self.job(move || Job::Chosen(what, match what {
            File::Bookmarks => system::choose(window, "Choose a bookmarks file", Some(("Bookmarks", "*.html;*.htm"))),
            File::Passwords => system::choose(window, "Choose a passwords file", Some(("Passwords", "*.csv"))),
            File::Cookies => system::choose(window, "Choose a cookies file", Some(("Cookies", "*.txt;*.json"))),
            File::Extension => system::choose(window, "Choose the extension’s folder", None),
        }));
    }
    pub fn read_file(&mut self, what: File, path: PathBuf) {
        let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let text = || std::fs::read(&path).map(|b| String::from_utf8_lossy(&b).into_owned()).map_err(|e| e.to_string());
        let result = match what {
            File::Bookmarks => text().map(|t| { let b = import::bookmarks_file(&t); if b.is_empty() { "No bookmarks were found in that file.".into() } else { self.store.add_tree(&format!("Imported from {name}"), b); "Bookmarks imported".to_owned() } }),
            File::Passwords => text().and_then(|t| self.vault.import_csv(&t)).map(|n| { self.logins = None; format!("{n} passwords imported. Delete “{name}” now: anyone can read it.") }),
            File::Cookies => match text().and_then(|t| import::cookies_file(&t)) {
                Ok(c) => {
                    let now = crate::store::now() as f64 / 1000.0;
                    let good: Vec<_> = c.iter().filter_map(|c| c.params(now)).collect();
                    if good.is_empty() { Err("The cookies in that file have run out, or only counted until that browser closed.".into()) } else { return self.engine.store_cookies(good); }
                }
                Err(e) => Err(e),
            },
            File::Extension => return match extensions::describe(&path, "", "Folder") { Ok(e) => self.keep_extension(e), Err(e) => self.notice(e, NoticeKind::Plain, 6) },
        };
        self.notice(result.unwrap_or_else(|e| e), NoticeKind::Plain, 10);
    }

    /// The first start after the Electron version: settings, bookmarks and history are copied already.
    pub(crate) fn move_in(&mut self) {
        let Some(old) = self.store.came_from.clone() else { return };
        let locked = self.store.settings.vpn.password.clone();
        if !locked.is_empty() { let v = vault::bring_over_text(&old, &locked).and_then(|p| vault::lock_text(&p)).unwrap_or_default(); self.change_vpn(|s| s.password = v); }
        if let Err(e) = self.vault.bring_over(&old) { self.notice(format!("Your saved passwords couldn’t be copied: {e}"), NoticeKind::Plain, 12); }
        let list = std::mem::take(&mut self.store.settings.extensions);
        self.store.touch(SETTINGS);
        let dir = self.extension_dir();
        let source = Source { name: "Link".into(), profile: "older version".into(), kind: Kind::OldLink, path: old };
        self.job(move || {
            let copied = list.into_iter().filter_map(|e| if e.path.starts_with(&source.path) { extensions::copy(&e.path, &dir, &e.source).ok().map(|n| Extension { enabled: e.enabled, id: if e.id.is_empty() { n.id.clone() } else { e.id }, ..n }) } else { Some(e) }).collect();
            Job::Imported(FIRST_START, import::read(&source, Want { bookmarks: false, history: false, cookies: true, extensions: false }), copied)
        });
    }

    // ---------- forgetting ----------
    /// [history, cookies and site data, cache]
    pub fn forget(&mut self, what: [bool; 3]) {
        if what[0] { self.site_icons.clear(); let _ = std::fs::remove_dir_all(self.store.dir.join("icons")); self.store.history.clear(); self.closed.clear(); self.store.touch(HISTORY); self.store.touch(SESSION); }
        if what[1] || what[2] { self.engine.clear(what[1], what[2]); } else if what[0] { self.notice("History cleared", NoticeKind::Plain, 3); }
    }

    /// The picture of an extension.
    pub fn picture(&mut self, e: &Extension) -> Option<egui::TextureId> {
        let file = e.path.join(&e.icon);
        if !self.pictures.contains_key(&file) {
            let t = std::fs::read(&file).ok().and_then(|b| image::load_from_memory(&b).ok()).map(|i| self.ctx.load_texture(format!("ext-{}", e.id), crate::app::to_image(i), egui::TextureOptions::LINEAR));
            self.pictures.insert(file.clone(), t);
        }
        self.pictures[&file].as_ref().map(|t| t.id())
    }
    /// The extension the Chrome Web Store page in front is about, if you don't have it yet.
    pub fn offered_extension(&self) -> Option<String> {
        let url = &self.current()?.url;
        if !matches!(host(url).as_str(), "chromewebstore.google.com" | "chrome.google.com") || !url.contains("/detail/") { return None; }
        extensions::store_id(url).filter(|id| !self.store.settings.extensions.iter().any(|e| e.id == *id)).map(str::to_owned)
    }
    pub fn page_of_extension(&self) -> Option<&Page> { self.extension_page.as_ref().map(|(p, _)| p) }
}
