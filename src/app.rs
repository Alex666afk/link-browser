//! Link itself: the tabs and everything you can do with them. Drawing is in `view.rs`.
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

use egui::{Context, TextureHandle};
use windows::Win32::Foundation::HWND;

use crate::block::{Blocker, host};
use crate::engine::{self, Ask, Download, DownloadState, Engine, Event, Events, Need, Opener, Page, PageMenu, Snapshot, TabId};
use crate::data::{File, Form, Import};
use crate::extensions::Extension;
use crate::icons::Icons;
use crate::install::Update;
use crate::import::{Found, Source, Want};
use crate::vault::{Login, Vault};
use crate::ram::{self, Ram};
use crate::search::{self, Results};
use crate::shortcuts::Action;
use crate::store::{self, BOOKMARKS, NEWTAB, SESSION, SETTINGS, SavedTab, Store};
use crate::theme::Colors;
use crate::palette::Palette;
use crate::{frame, net, vpn};

/// Loading a pile of pages at once keeps the whole computer busy. When more than a few tabs open
/// together, the rest wait and load when you go to them.
const FEW_TABS: usize = 3;
const PILE_TIME: Duration = Duration::from_secs(2);
const SLEEP_AFTER: Duration = Duration::from_secs(15 * 60);
const SONG_GAP: Duration = Duration::from_secs(180);
const ULTRA_SLEEP_AFTER: Duration = Duration::from_secs(3);
/// Ultra RAM Saver freezes tabs. They hardly use memory then, but Windows still keeps room for them on the disk.
/// The ones you left longest ago are closed when there are more than this, or when Windows has less left than this (MB).
const MOST_FROZEN: usize = 30;
const KEEP_LEFT: u64 = 1500;
const MINIMIZED_SLEEP_AFTER: Duration = Duration::from_secs(30);
/// How long a page stays awake for one it opened in a new tab. Sign-in windows can take as long as they need.
const CONNECTED: Duration = Duration::from_secs(3 * 60);
const TIP_AGAIN: u64 = 3_600_000;
pub const TIP_NOT_NOW: u64 = 86_400_000;

/// Ultra RAM Saver also gets the tabs ready that you had open before, one by one: they load out of sight and are frozen.
/// Not more than this many, not while there's little room, and not while a game or film fills the screen.
const MOST_READY: usize = 12;
const ROOM_TO_READY: u64 = 700;
const READY_PAUSE: Duration = Duration::from_secs(4);
/// A page that's just loaded still puts itself together for a moment.
const SETTLE: Duration = Duration::from_secs(3);
fn keep_left() -> u64 {
    #[cfg(feature = "testing")]
    if let Some(mb) = std::env::var("LINK_KEEP_LEFT").ok().and_then(|v| v.parse().ok()) { return mb; }
    KEEP_LEFT
}

pub struct Tab {
    pub id: TabId,
    pub url: String,
    pub title: String,
    pub private: bool,
    pub page: Option<Page>,
    pub loading: bool,
    /// The page couldn't be loaded; it shows why.
    failed: bool,
    pub audible: bool,
    /// When its sound stopped. There's silence between two songs, too.
    quiet_since: Option<Instant>,
    pub muted: bool,
    pub keep_awake: bool,
    pub zoom: f64,
    pub blocked: u32,
    pub problem: Option<String>,
    pub search: Option<SearchTab>,
    can_back: bool,
    can_forward: bool,
    /// Pages from before the engine's own history: before the tab slept, or Link's own pages.
    older: Vec<String>,
    newer: Vec<String>,
    scroll: f64,
    /// Its page is stopped as it is; `put_away` is what's needed to load it again, should it have to close.
    pub frozen: bool,
    put_away: Option<Snapshot>,
    /// It had a page since Link started, or at least tried to.
    tried: bool,
    /// Link loads it by itself, so it's ready when you go to it.
    by_itself: bool,
    loaded_at: Option<Instant>,
    fresh: bool,
    pub last_active: Instant,
    /// The tab this one was opened from, if they may still talk to each other: until when.
    opened_by: Option<(TabId, Option<Instant>)>,
    asked: Option<Instant>,
    icon: Option<TextureHandle>,
}
#[derive(Default)]
pub struct SearchTab { pub card: Option<crate::cards::Card>, pub query: String, pub state: Option<Result<Results, String>>, pub loading_more: bool }

impl Tab {
    pub fn is_new(&self) -> bool { self.url.starts_with(NEWTAB) }
    pub fn is_internal(&self) -> bool { self.url.starts_with("link://") }
    pub fn can_back(&self) -> bool { self.can_back || !self.older.is_empty() }
    pub fn can_forward(&self) -> bool { self.can_forward || !self.newer.is_empty() }
    pub fn waits(&self) -> bool { self.page.is_none() && !self.is_internal() }
    /// Closes the page. The tab stays, and loads it again when you go back to it.
    fn sleep(&mut self, snap: Snapshot) {
        self.older.extend(snap.older);
        self.newer.splice(0..0, snap.newer);
        self.scroll = snap.scroll;
        self.page = None;
        self.frozen = false;
        self.can_back = false;
        self.can_forward = false;
    }
    fn plays(&self) -> bool { self.audible || self.quiet_since.is_some_and(|t| t.elapsed() < SONG_GAP) }
}

#[derive(Default)]
pub struct Open { pub url: String, pub private: bool, pub background: bool, pub lazy: bool, pub title: Option<String>, pub index: Option<usize>, pub opener: Option<Opener>, pub from: Option<TabId> }
impl Open { pub fn url(url: impl Into<String>) -> Self { Self { url: url.into(), ..Default::default() } } }

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Popup { Shield, Menu, Engines, Tab(TabId), Page, Logins, Extensions, Extension, Vpn, Countries, Palette }
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Overlay { None, Settings, Help, Welcome }

pub struct Notice { pub text: String, pub kind: NoticeKind, pub until: Instant }
#[derive(Clone, PartialEq, Debug)]
pub enum NoticeKind { Plain, Restart, Update, Show(PathBuf), RamTip }

#[derive(Clone, Debug, PartialEq)]
pub struct Suggestion { pub icon: &'static str, pub text: String, pub detail: String, pub go: String }

pub enum Job { Extension(Result<Extension, String>), Sources(Vec<Source>), Imported(usize, Found, Vec<Extension>), Chosen(File, Option<PathBuf>), Update(Update), Video(u64, PathBuf, i64, i64, Option<Result<(), String>>), Suggestions(String, Vec<String>), Search(TabId, String, bool, Result<Results, String>) }

#[derive(Default)]
pub struct Find { pub text: String, pub sent: String, pub current: i32, pub total: i32, pub focus: bool }

pub struct App {
    pub ctx: Context,
    pub window: HWND,
    pub store: Store,
    pub engine: Engine,
    pub events: Events,
    pub blocker: Rc<Blocker>,
    pub colors: Colors,
    pub icons: Icons,
    pub logo: Option<TextureHandle>,
    pub site_icons: HashMap<String, Option<TextureHandle>>,
    pub tabs: Vec<Tab>,
    pub active: TabId,
    pub closed: Vec<(String, String, usize)>,
    pub address: String,
    pub editing: bool,
    pub focus_address: bool,
    pub suggestions: Vec<Suggestion>,
    pub selected: Option<usize>,
    pub popup: Option<(Popup, egui::Pos2)>,
    /// The button that opened the menu: clicking it again closes the menu.
    pub popup_anchor: egui::Rect,
    pub page_menu: Option<PageMenu>,
    pub page_rect: egui::Rect,
    pub vault: Vault,
    pub logins: Option<Result<Vec<Login>, String>>,
    pub form: Form,
    pub imports: Option<Vec<Import>>,
    pub cookies_for: std::collections::VecDeque<usize>,
    pub installing: bool,
    pub synced: bool,
    pub extension_page: Option<(Page, [f32; 2])>,
    pub extension_rect: Option<egui::Rect>,
    pub measure_at: Vec<Instant>,
    pub pictures: HashMap<PathBuf, Option<TextureHandle>>,
    pub overlay: Overlay,
    pub update: Update,
    /// When to look for a new version, if this Link is installed.
    pub look_at: Option<Instant>,
    pub vpn: (vpn::State, Option<vpn::Place>),
    pub palette: Palette,
    pub notices: Vec<Notice>,
    pub find: Option<Find>,
    /// Sites waiting for an answer, and what you answered before (until Link closes).
    pub asks: Vec<(TabId, Ask)>,
    pub answers: HashMap<(String, Need), bool>,
    pub downloads: Vec<Download>,
    /// Downloads you cancelled.
    pub stopped: std::collections::HashSet<u64>,
    pub videos: u64,
    pub query: String,
    pub renaming: Option<(String, String)>,
    /// Asking whether to turn Ultra RAM Saver on or off.
    pub ultra_question: Option<bool>,
    pub collapsed: std::collections::HashSet<String>,
    pub hover: String,
    pub fullscreen: bool,
    pub ram: Ram,
    pub tab_scroll: f32,
    pub shown_tab: TabId,
    pub start_query: String,
    pub settings_page: usize,
    pub page_size: [i32; 2],
    /// What the engine was started with, and since when it is being restarted.
    pub running: engine::Options,
    restarting: Option<Instant>,
    pub restart: bool,
    pub jobs: (Sender<Job>, Receiver<Job>),
    next: TabId,
    opened: Vec<Instant>,
    last_opened: (TabId, TabId),
    waiting: usize,
    waiting_since: Option<Instant>,
    show_last: Option<(TabId, Instant)>,
    minimized: Option<Instant>,
    /// When Link last loaded a tab by itself.
    readied: Instant,
    checked: Instant,
    checked_ram: Instant,
    high_ram: u8,
    page_focus: bool,
    /// When Link last gave a page the keyboard itself, as opposed to you clicking in the page.
    gave_focus: Option<Instant>,
    pub popup_shown: Option<Popup>,
    window_title: String,
}

impl App {
    pub fn new(ctx: Context, window: HWND, mut store: Store, links: Vec<String>) -> Self {
        let dark = store.settings.theme != "light" && (store.settings.theme != "system" || ctx.system_theme() != Some(egui::Theme::Light));
        let colors = Colors::new(dark);
        crate::theme::fonts(&ctx);
        colors.apply(&ctx);
        frame::install(window, ctx.clone(), dark);
        let blocker = Rc::new(Blocker::new(store.dir.clone()));
        blocker.enabled.set(store.settings.adblock.enabled);
        blocker.gpc.set(store.settings.gpc);
        blocker.https_only.set(store.settings.https_only);
        *blocker.allowed.borrow_mut() = store.settings.allowed_sites.iter().cloned().collect();
        if store.settings.adblock.enabled { blocker.load(&store.settings.adblock.level, ctx.clone()); }
        let events = Events::new(ctx.clone());
        // Before anything is loaded: with the VPN on, nothing may go out without it.
        crate::data::steer_vpn(&store, &ctx);
        let downloads = std::env::var_os("LINK_DOWNLOADS").map(PathBuf::from).or_else(|| dirs().map(|d| d.join("Downloads"))).unwrap_or_else(|| store.dir.clone());
        let running = engine_options(&store, dark);
        let engine = Engine::start(window, &store.dir.join("web"), running.clone(), events.clone(), blocker.clone(), downloads);
        let logo = image::load_from_memory(include_bytes!("../assets/icon.png")).ok().map(|i| {
            let i = i.resize(96, 96, image::imageops::FilterType::Lanczos3).to_rgba8();
            ctx.load_texture("logo", egui::ColorImage::from_rgba_unmultiplied([i.width() as usize, i.height() as usize], &i), egui::TextureOptions::LINEAR)
        });
        let saved: Vec<SavedTab> = if store.settings.restore_tabs { std::mem::take(&mut store.session) } else { vec![] };
        let now = Instant::now();
        let dir = store.dir.clone();
        let mut app = Self {
            window, store, engine, events, blocker, colors, icons: Icons::default(), logo, site_icons: HashMap::new(), tabs: vec![], active: 0, closed: vec![],
            address: String::new(), editing: false, focus_address: false, suggestions: vec![], selected: None, popup: None, popup_anchor: egui::Rect::NOTHING, page_menu: None, page_rect: egui::Rect::NOTHING, vault: Vault::new(dir), logins: None, form: Form { forget: [true, false, true], ..Default::default() }, imports: None, cookies_for: Default::default(),
            installing: false, synced: false, extension_page: None, extension_rect: None, measure_at: vec![], pictures: HashMap::new(), overlay: Overlay::None, update: Update::Unknown, look_at: crate::install::installed().map(|_| now + Duration::from_secs(12)), vpn: vpn::state(), palette: Palette::default(), notices: vec![], find: None, asks: vec![], answers: HashMap::new(), window_title: String::new(),
            downloads: vec![], stopped: Default::default(), videos: 0, query: String::new(), renaming: None, ultra_question: None, collapsed: Default::default(), hover: String::new(), fullscreen: false, ram: Ram::default(), tab_scroll: 0.0, shown_tab: 0,
            start_query: String::new(), settings_page: 0, page_size: [1000, 700], running, restarting: None, restart: false, jobs: channel(), next: 1, opened: vec![], last_opened: (0, 0), waiting: 0,
            waiting_since: None, show_last: None, minimized: None, readied: now, checked: now, checked_ram: now, high_ram: 0, page_focus: false, gave_focus: None, popup_shown: None, ctx,
        };
        let saved: Vec<_> = saved.into_iter().filter(|t| !t.url.is_empty()).collect();
        if saved.is_empty() || (saved.len() == 1 && saved[0].url.starts_with(NEWTAB)) {
            if links.is_empty() { app.open(Open::url(app.store.settings.homepage.clone())); }
        } else {
            let at = saved.iter().position(|t| t.active).unwrap_or(0);
            for (i, t) in saved.into_iter().enumerate() { app.open(Open { url: t.url, title: Some(t.title), background: true, lazy: true, index: Some(i), ..Default::default() }); }
            let id = app.tabs[at].id;
            app.activate(id);
        }
        let to_open = !links.is_empty();
        app.open_links(links);
        app.move_in();
        if !app.store.settings.onboarded {
            // Someone who used Link before has already chosen.
            if app.store.came_from.is_none() && app.store.is_new && !to_open { app.overlay = Overlay::Welcome; } else { app.store.settings.onboarded = true; app.store.touch(SETTINGS); }
        }
        app
    }

    // ---------- tabs ----------
    pub fn tab(&self, id: TabId) -> Option<&Tab> { self.tabs.iter().find(|t| t.id == id) }
    pub fn tab_mut(&mut self, id: TabId) -> Option<&mut Tab> { self.tabs.iter_mut().find(|t| t.id == id) }
    pub fn current(&self) -> Option<&Tab> { self.tab(self.active) }
    fn index_of(&self, id: TabId) -> Option<usize> { self.tabs.iter().position(|t| t.id == id) }

    fn is_pile(&mut self) -> bool {
        self.opened.retain(|t| t.elapsed() < PILE_TIME);
        self.opened.push(Instant::now());
        self.opened.len() > FEW_TABS
    }
    fn tell_waiting(&mut self, count: usize) { self.waiting += count; self.waiting_since = Some(Instant::now()); }

    pub fn open(&mut self, o: Open) -> TabId {
        let id = self.next;
        self.next += 1;
        let internal = o.url.starts_with("link://");
        let pile = !o.lazy && !internal && self.is_pile();
        let waits = o.lazy || pile;
        let title = o.title.filter(|t| !t.is_empty()).unwrap_or_else(|| title_for(&o.url));
        // Tabs opened behind the current one line up in the order they were opened.
        let behind = o.background || pile;
        let after = if behind && self.last_opened.0 == self.active { self.index_of(self.last_opened.1) } else { None }.or_else(|| self.index_of(self.active));
        let at = o.index.unwrap_or_else(|| after.map_or(self.tabs.len(), |i| i + 1)).min(self.tabs.len());
        self.tabs.insert(at, Tab {
            id, title, private: o.private, page: None, loading: false, failed: false, audible: false, quiet_since: None, muted: false, keep_awake: false, zoom: 1.0, blocked: 0, problem: None, search: None, can_back: false,
            can_forward: false, older: vec![], newer: vec![], scroll: 0.0, frozen: false, put_away: None, tried: false, by_itself: false, loaded_at: None, fresh: true, last_active: Instant::now(), asked: None, icon: None, url: o.url,
            opened_by: o.from.map(|t| (t, (!o.opener.as_ref().is_some_and(|w| w.is_window)).then(|| Instant::now() + CONNECTED))),
        });
        if behind { self.last_opened = (self.active, id); }
        if pile { self.tell_waiting(1); }
        if !waits { self.wake_from(id, o.opener); }
        if !behind { self.activate(id); }
        // Of a pile that should open in front, only the last tab is shown.
        if pile && !o.background { self.show_last = Some((id, Instant::now() + Duration::from_millis(300))); }
        self.save_session();
        id
    }

    /// Opens a list of pages, such as a bookmark folder. The last one is shown, unless they open in the background.
    pub fn open_all(&mut self, pages: Vec<(String, Option<String>)>, background: bool) {
        let lazy = pages.len() > FEW_TABS;
        let count = pages.len();
        let mut last = None;
        for (url, title) in pages { last = Some(self.open(Open { url, title, background: true, lazy, ..Default::default() })); }
        if lazy { self.tell_waiting(count - usize::from(!background)); }
        if let (false, Some(id)) = (background, last) { self.activate(id); }
    }
    pub fn open_links(&mut self, links: Vec<String>) {
        match links.len() { 0 => {} 1 => { self.open(Open::url(links.into_iter().next().unwrap())); } _ => self.open_all(links.into_iter().map(|u| (u, None)).collect(), false) }
    }

    /// Loads a tab that has no page yet.
    fn wake(&mut self, id: TabId) { self.wake_from(id, None); }
    fn wake_from(&mut self, id: TabId, opener: Option<Opener>) {
        let size = self.page_size;
        let restarting = self.restarting.is_some();
        let Some(i) = self.index_of(id) else { return };
        let tab = &mut self.tabs[i];
        if let Some(p) = &tab.page {
            if std::mem::take(&mut tab.frozen) { tab.put_away = None; self.engine.cap.hurry(); p.thaw(); }
            return;
        }
        tab.problem = None;
        if tab.is_internal() {
            if let Some(q) = search_query(&tab.url) && tab.search.as_ref().is_none_or(|s| s.query != q) {
                tab.title = format!("{q} — Link Search");
                tab.search = Some(SearchTab { query: q.clone(), card: crate::cards::card(&q, &self.ctx), ..Default::default() });
                self.job(move || Job::Search(id, q.clone(), false, search::search(&q)));
            }
            return;
        }
        if restarting { return; }
        let page = self.engine.open(id, &tab.url, tab.private, size, Snapshot { scroll: tab.scroll, ..Default::default() }, opener);
        tab.scroll = 0.0;
        tab.fresh = true;
        tab.tried = true;
        tab.loaded_at = None;
        tab.loading = true;
        tab.page = Some(page);
    }

    pub fn activate(&mut self, id: TabId) {
        if self.index_of(id).is_none() { return; }
        self.show_last = None;
        if let Some(old) = self.tab_mut(self.active) { old.last_active = Instant::now(); }
        if let Some(old) = self.current() && let Some(p) = &old.page && self.active != id { p.hide(); }
        if self.find.take().is_some() && let Some(p) = self.current().and_then(|t| t.page.as_ref()) { p.stop_find(); }
        self.active = id;
        self.overlay = Overlay::None;
        self.popup = None;
        self.editing = false;
        self.hover.clear();
        self.wake(id);
        let tab = self.tab_mut(id).unwrap();
        tab.last_active = Instant::now();
        if std::mem::take(&mut tab.by_itself) && let Some(p) = &tab.page { p.seen(tab.muted); }
        if tab.is_new() { self.focus_address = true; } else { self.focus_page(); }
        self.save_session();
        self.ctx.request_repaint();
    }
    pub fn focus_page(&mut self) { self.focus_address = false; self.page_focus = true; }

    pub fn close(&mut self, id: TabId) {
        let Some(i) = self.index_of(id) else { return };
        let tab = self.tabs.remove(i);
        self.asks.retain(|(t, _)| *t != id);
        if !tab.private { self.closed.push((tab.url.clone(), tab.title.clone(), i)); }
        let from = tab.opened_by;
        drop(tab);
        if self.tabs.is_empty() { self.open(Open::url(NEWTAB)); }
        else if self.active == id {
            // Back to the tab it was opened from, or else the one next to it.
            let next = from.map(|(t, _)| t).filter(|t| self.index_of(*t).is_some()).unwrap_or(self.tabs[i.min(self.tabs.len() - 1)].id);
            self.activate(next);
        }
        self.save_session();
    }
    pub fn reopen(&mut self) {
        if let Some((url, title, i)) = self.closed.pop() { self.open(Open { url, title: Some(title), index: Some(i), ..Default::default() }); }
    }
    pub fn move_tab(&mut self, from: usize, to: usize) { let t = self.tabs.remove(from); self.tabs.insert(to.min(self.tabs.len()), t); self.save_session(); }

    fn save_session(&mut self) {
        let active = self.active;
        self.store.session = self.tabs.iter().filter(|t| !t.private).map(|t| SavedTab { url: t.url.clone(), title: t.title.clone(), active: t.id == active }).collect();
        self.store.touch(SESSION);
    }

    // ---------- going places ----------
    pub fn go(&mut self, url: &str) { let id = self.active; self.go_in(id, url, true); }
    fn go_in(&mut self, id: TabId, url: &str, remember: bool) {
        let Some(tab) = self.tab_mut(id) else { return };
        if remember { tab.newer.clear(); }
        let to_internal = url.starts_with("link://");
        if to_internal || tab.page.is_none() {
            if remember && tab.url != url && !(tab.is_new() && to_internal && url.starts_with(NEWTAB)) { let from = tab.url.clone(); tab.older.push(from); }
            tab.page = None;
            tab.frozen = false;
            tab.put_away = None;
            tab.can_back = false;
            tab.can_forward = false;
            tab.search = None;
            tab.loading = false;
            tab.blocked = 0;
            tab.icon = None;
            tab.url = url.to_owned();
            tab.title = title_for(url);
            self.wake(id);
        } else if let Some(p) = &tab.page { tab.url = url.to_owned(); p.go(url); }
        self.overlay = Overlay::None;
        self.editing = false;
        self.popup = None;
        if id == self.active { if url.starts_with(NEWTAB) { self.focus_address = true; } else { self.focus_page(); } }
        self.save_session();
    }
    pub fn back(&mut self) { self.travel(true); }
    pub fn forward(&mut self) { self.travel(false); }
    fn travel(&mut self, back: bool) {
        let id = self.active;
        let Some(tab) = self.tab_mut(id) else { return };
        if if back { tab.can_back } else { tab.can_forward } { if let Some(p) = &tab.page { if back { p.back() } else { p.forward() } } return; }
        let Some(to) = (if back { tab.older.pop() } else if tab.newer.is_empty() { None } else { Some(tab.newer.remove(0)) }) else { return };
        let from = tab.url.clone();
        if back { tab.newer.insert(0, from) } else { tab.older.push(from) }
        tab.page = None;
        self.go_in(id, &to, false);
    }
    /// What you typed: an address, a search, or a search somewhere else ("yt cats").
    pub fn resolve(&self, raw: &str) -> Option<String> {
        let text = raw.trim();
        if text.is_empty() { return None; }
        let lower = text.to_ascii_lowercase();
        if let Some((word, rest)) = text.split_once(' ') && let Some(e) = self.store.engines().into_iter().find(|e| e.keyword.eq_ignore_ascii_case(word)) && !rest.trim().is_empty() { return Some(e.url.replace("%s", &net::encode(rest.trim()))); }
        if ["http://", "https://", "link://", "file://", "view-source:", "data:"].iter().any(|p| lower.starts_with(p)) { return Some(text.to_owned()); }
        if !text.contains(char::is_whitespace) && looks_like_address(text) {
            let local = lower.starts_with("localhost") || lower.starts_with('[') || lower.split(['/', ':']).next().is_some_and(|h| h.split('.').count() == 4 && h.split('.').all(|p| p.parse::<u8>().is_ok()));
            return Some(format!("{}{text}", if local { "http://" } else { "https://" }));
        }
        Some(self.store.engine().url.replace("%s", &net::encode(text)))
    }
    pub fn enter(&mut self, raw: &str, new_tab: bool) {
        let Some(url) = self.resolve(raw) else { return };
        if new_tab { self.open(Open::url(url)); } else { self.go(&url); }
    }

    pub fn suggest(&mut self) {
        let q = self.address.trim().to_owned();
        self.selected = None;
        self.suggestions.clear();
        if q.is_empty() { return; }
        let engine = self.store.engine();
        let direct = self.resolve(&q).filter(|u| looks_like_address(&q) || !u.contains(&net::encode(&q)));
        self.suggestions.push(match direct {
            Some(url) => Suggestion { icon: "globe", text: q.clone(), detail: "Open".into(), go: url },
            None => Suggestion { icon: "search", text: q.clone(), detail: format!("Search with {}", engine.name), go: q.clone() },
        });
        let low = q.to_lowercase();
        for t in self.tabs.iter().filter(|t| t.id != self.active && !t.is_internal() && t.title.to_lowercase().contains(&low)).take(2) {
            self.suggestions.push(Suggestion { icon: "tabs", text: t.title.clone(), detail: "Go to tab".into(), go: format!("tab:{}", t.id) });
        }
        let mut marks = vec![];
        self.store.bookmarks.links(&mut marks);
        for b in marks.iter().filter(|b| b.title.to_lowercase().contains(&low) || b.url.as_deref().unwrap_or("").contains(&low)).take(3) {
            self.suggestions.push(Suggestion { icon: "star", text: b.title.clone(), detail: host(b.url.as_deref().unwrap_or("")), go: b.url.clone().unwrap_or_default() });
        }
        for h in self.store.search_history(&q, 4) {
            if !self.suggestions.iter().any(|s| s.go == h.url) { self.suggestions.push(Suggestion { icon: "history", text: h.title.clone(), detail: host(&h.url), go: h.url.clone() }); }
        }
        // What you type in a private tab isn't sent anywhere until you press Enter.
        let private = self.current().is_some_and(|t| t.private);
        if self.store.settings.suggestions && !private && !looks_like_address(&q) {
            let url = if engine.suggest.is_empty() { search::SUGGEST.to_owned() } else { engine.suggest };
            self.job(move || Job::Suggestions(q.clone(), search::suggest(&url, &q)));
        }
    }
    pub fn pick(&mut self, go: &str, new_tab: bool) {
        if let Some(id) = go.strip_prefix("tab:").and_then(|s| s.parse().ok()) { return self.activate(id); }
        self.enter(go, new_tab);
    }
    pub fn job(&self, work: impl FnOnce() -> Job + Send + 'static) {
        let (send, ctx) = (self.jobs.0.clone(), self.ctx.clone());
        std::thread::spawn(move || { let _ = send.send(work()); ctx.request_repaint(); });
    }
    pub fn more_results(&mut self) {
        let id = self.active;
        let Some(s) = self.tab_mut(id).and_then(|t| t.search.as_mut()) else { return };
        let Some(fields) = s.state.as_ref().and_then(|r| r.as_ref().ok()).and_then(|r| r.next.clone()) else { return };
        if std::mem::replace(&mut s.loading_more, true) { return; }
        let q = s.query.clone();
        self.job(move || Job::Search(id, q, true, search::more(&fields)));
    }

    // ---------- every frame ----------
    pub fn tick(&mut self) {
        self.blocker.poll();
        let links = frame::take_links();
        self.open_links(links);
        for (id, event) in self.events.take() { self.on_event(id, event); }
        let now = Instant::now();
        while let Ok(job) = self.jobs.1.try_recv() { self.on_job(job); }
        if self.popup.is_none_or(|(p, _)| p != Popup::Extension) { self.extension_page = None; self.measure_at.clear(); }
        if self.measure_at.first().is_some_and(|t| *t <= now) { self.measure_at.remove(0); if let Some(p) = self.page_of_extension() { p.measure(&self.events); } }
        if let Some(t) = self.measure_at.first() { self.ctx.request_repaint_after(*t - now); }
        self.finish_restart();
        if self.look_at.is_some_and(|t| t <= now) { self.look_at = Some(now + Duration::from_secs(6 * 3600)); self.look_for_update(); }
        self.watch_vpn();
        self.tick_cards();
        self.engine.tidy();
        self.engine.escape.set(self.popup.is_some() || self.find.is_some());
        if let Some((id, at)) = self.show_last {
            if now >= at { self.waiting = self.waiting.saturating_sub(1); self.activate(id); } else { self.ctx.request_repaint_after(at - now); }
        }
        if let Some(t) = self.waiting_since {
            if t.elapsed() > Duration::from_millis(700) {
                self.waiting_since = None;
                let n = std::mem::take(&mut self.waiting);
                if n > 0 { self.notice(format!("{n} new {} waiting. Each one loads when you go to it.", if n == 1 { "tab is" } else { "tabs are" }), NoticeKind::Plain, 6); }
            } else { self.ctx.request_repaint_after(Duration::from_millis(100)); }
        }
        let minimized = self.ctx.input(|i| i.viewport().minimized).unwrap_or(false);
        match (minimized, self.minimized) {
            (true, None) => self.minimized = Some(now),
            (false, Some(_)) => { self.minimized = None; let id = self.active; self.wake(id); }
            _ => {}
        }
        let ultra = self.store.settings.ultra_saver;
        if self.checked.elapsed() > Duration::from_secs(if ultra { 1 } else { 30 }) { self.checked = now; self.sleep_idle(); }
        if self.checked_ram.elapsed() > Duration::from_secs(if ultra { 10 } else { 30 }) { self.checked_ram = now; if !minimized { self.ram = ram::status(); self.check_ram(); } }
        let title = self.current().map_or("Link".into(), |t| format!("{} — Link", t.title));
        if title != self.window_title { self.ctx.send_viewport_cmd(egui::ViewportCommand::Title(title.clone())); self.window_title = title; }
        self.notices.retain(|n| n.until > now);
        if let Some(n) = self.notices.iter().map(|n| n.until).min() { self.ctx.request_repaint_after(n - now); }
        self.store.save(false);
        if self.store.unsaved() { self.ctx.request_repaint_after(Duration::from_millis(450)); }
        let (awake, frozen) = (self.tabs.iter().filter(|t| t.page.is_some() && !t.frozen).count(), self.tabs.iter().any(|t| t.frozen));
        self.ctx.request_repaint_after(Duration::from_secs(if ultra && awake > 1 { 2 } else if ultra && self.next_to_ready().is_some() { 3 } else if frozen { 10 } else { 30 }));
    }

    fn on_job(&mut self, job: Job) {
        match job {
            Job::Extension(result) => { self.installing = false; match result { Ok(e) => self.keep_extension(e), Err(e) => self.notice(format!("Couldn’t add the extension: {e}"), NoticeKind::Plain, 8) } }
            Job::Sources(list) => self.imports = Some(list.into_iter().map(|source| Import { want: Want { bookmarks: true, history: true, cookies: true, extensions: source.kind == crate::import::Kind::Chromium }, source, busy: false, report: vec![] }).collect()),
            Job::Imported(i, found, copied) => self.imported(i, found, copied),
            Job::Update(u) => {
                if let Update::Ready(v, _) = &u && !matches!(&self.update, Update::Ready(old, _) if old == v) { self.notice(format!("Link {v} is ready. It installs itself when you close Link."), NoticeKind::Update, 20); }
                self.update = u;
            }
            Job::Video(id, path, received, total, end) => self.video_at(id, path, received, total, end),
            Job::Chosen(what, path) => if let Some(p) = path { self.read_file(what, p); },
            Job::Suggestions(q, list) if q == self.address.trim() => for s in list.into_iter().take(6) {
                if !s.eq_ignore_ascii_case(&q) && self.suggestions.len() < 10 { self.suggestions.push(Suggestion { icon: "search", detail: String::new(), go: s.clone(), text: s }); }
            },
            Job::Suggestions(..) => {}
            Job::Search(id, q, more, result) => {
                let Some(s) = self.tab_mut(id).and_then(|t| t.search.as_mut()).filter(|s| s.query == q) else { return };
                s.loading_more = false;
                match (more, result, &mut s.state) {
                    (true, Ok(new), Some(Ok(all))) => { for h in new.hits { if !all.hits.iter().any(|x| x.url == h.url) { all.hits.push(h); } } all.next = new.next; }
                    (true, Err(_), Some(Ok(all))) => all.next = None,
                    (_, result, state) => *state = Some(result),
                }
            }
        }
    }

    fn on_event(&mut self, id: TabId, event: Event) {
        if id == engine::EXTENSION_PAGE { return self.extension_event(event); }
        let active = id == self.active;
        // These don't need the tab to exist any more.
        match event {
            Event::Download(d) => {
                let is_new = !self.downloads.iter().any(|x| x.id == d.id);
                let name = d.path.file_name().unwrap_or_default().to_string_lossy().into_owned();
                if self.stopped.contains(&d.id) { self.downloads.retain(|x| x.id != d.id); return; }
                if is_new { self.notice(format!("Downloading {name}"), NoticeKind::Plain, 4); }
                if d.state != DownloadState::Running { let started = format!("Downloading {name}"); self.notices.retain(|n| n.text != started); }
                match d.state {
                    DownloadState::Done => self.notice(format!("Downloaded {name}"), NoticeKind::Show(d.path.clone()), 8),
                    DownloadState::Failed => self.notice(format!("Couldn’t download {name}"), NoticeKind::Plain, 8),
                    _ => {}
                }
                match self.downloads.iter_mut().find(|x| x.id == d.id) { Some(x) => *x = d, None => self.downloads.insert(0, d) }
                return;
            }
            Event::Action(a) if active => return self.act(a),
            Event::CookiesStored(n) => return self.cookies_stored(n),
            Event::Cleared => return self.notice("Browsing data cleared", NoticeKind::Plain, 3),
            Event::Extension(path, result) => return self.extension_loaded(path, result),
            Event::Filled(ok) => { if !ok { self.notice("There’s no sign-in form on this page.", NoticeKind::Plain, 4); } return; }
            // A page that finishes loading mustn't close the menu you just opened.
            Event::Focused if active && self.gave_focus.take().is_some_and(|t| t.elapsed().as_secs() < 3) && (self.popup.is_some() || self.editing) => { crate::frame::focus(self.window); return; }
            // A click beside a menu closes it, and the menu sees that itself.
            Event::Focused if self.popup.is_some() => return,
            Event::Focused => { if active { self.editing = false; self.suggestions.clear(); self.ctx.memory_mut(|m| if let Some(f) = m.focused() { m.surrender_focus(f) }); } return; }
            Event::Close => return self.close(id),
            _ => {}
        }
        let Some(i) = self.index_of(id) else { return };
        if matches!(event, Event::Ready) && !self.tabs[i].private && !self.synced && !self.store.settings.extensions.is_empty() { self.sync_extensions(None, None); }
        if self.tabs[i].page.is_none() { return; } // from a page that has just gone to sleep
        let tab = &mut self.tabs[i];
        match event {
            Event::Ready => { if let Some(p) = &tab.page { if tab.zoom != 1.0 { p.zoom(tab.zoom); } if tab.muted { p.mute(true); } } if active && self.page_focus && !self.focus_address { self.focus_page(); } }
            Event::Failed(e) => { tab.problem = Some(e); tab.loading = false; tab.page = None; }
            Event::Crashed => { tab.problem = Some("The page stopped working.".into()); tab.loading = false; tab.audible = false; tab.page = None; }
            Event::Title(t) => {
                if !t.is_empty() && t != "about:blank" { tab.title = t.clone(); }
                if !tab.private { let url = tab.url.clone(); self.store.retitle(&url, &t); }
                self.save_session();
            }
            Event::Url(url) => {
                if url == "about:blank" && tab.fresh { return; }
                if host(&url) != host(&tab.url) { tab.icon = None; self.asks.retain(|(t, _)| *t != id); }
                if !std::mem::replace(&mut tab.fresh, false) && url != tab.url { tab.newer.clear(); }
                tab.url = url.clone();
                if !tab.private && !tab.by_itself && url.starts_with("http") { let title = if tab.title == title_for(&url) { String::new() } else { tab.title.clone() }; self.store.visited(&url, &title); }
                self.save_session();
            }
            Event::Loading(on) => tab.loading = on,
            Event::Loaded(ok) => {
                tab.failed = !ok;
                tab.loaded_at = Some(Instant::now());
                let url = tab.url.clone();
                if !ok && let (Some(plain), Some(p)) = (self.blocker.downgrade(&url), &tab.page) { p.go(&plain); }
            }
            Event::History { back, forward } => { tab.can_back = back; tab.can_forward = forward; }
            Event::Favicon(png) => {
                let h = host(&tab.url);
                let texture = image::load_from_memory(&png).ok().map(|i| self.ctx.load_texture(format!("site-{h}"), to_image(i), egui::TextureOptions::LINEAR));
                tab.icon = texture.clone();
                if !tab.private && !h.is_empty() && let Some(t) = texture {
                    let dir = self.store.dir.join("icons");
                    let _ = std::fs::create_dir_all(&dir);
                    let _ = std::fs::write(dir.join(format!("{h}.png")), &png);
                    self.site_icons.insert(h, Some(t));
                }
            }
            Event::NewTab { url, background, opener } => { let private = tab.private; self.open(Open { url, background, private, opener: Some(opener), from: Some(id), ..Default::default() }); }
            Event::Menu(m) => if active {
                let k = self.ctx.pixels_per_point();
                self.popup = Some((Popup::Page, self.page_rect.min + egui::vec2(m.at[0] as f32, m.at[1] as f32) / k));
                self.popup_anchor = egui::Rect::NOTHING;
                self.page_menu = Some(m);
            }
            Event::PopupBlocked(url) => if active { self.notice(format!("Blocked a pop-up from {}", host(&url)), NoticeKind::Plain, 5); }
            Event::Permission(ask) => self.permission(id, ask),
            Event::Audible(on) => { if tab.audible && !on { tab.quiet_since = Some(Instant::now()); } tab.audible = on; }
            Event::Fullscreen(on) => if active { self.set_fullscreen(on); }
            Event::Hover(t) => if active { self.hover = t; }
            Event::Blocked(n) => tab.blocked = n,
            Event::Found { current, total } => if active && let Some(f) = &mut self.find { f.current = current; f.total = total; }
            Event::CanSleep(answer) => {
                tab.asked = None;
                let Some(snap) = answer else { return };
                if self.restarting.is_some() { return self.tabs[i].sleep(snap); }
                if !self.can_sleep(i) { return; } // you came back to it in the meantime
                let ultra = self.store.settings.ultra_saver;
                let tab = &mut self.tabs[i];
                match &tab.page {
                    Some(p) if ultra => { p.freeze(); tab.frozen = true; tab.put_away = Some(snap); }
                    _ => tab.sleep(snap),
                }
            }
            _ => {}
        }
    }

    // ---------- what sites may do ----------
    fn permission(&mut self, tab: TabId, ask: Ask) {
        let s = &self.store.settings;
        let known = match ask.what {
            // These are refused without a question unless you want to be asked.
            // Where you really are would give the VPN away.
            Need::Location if !s.allow_location_prompts || s.vpn.enabled => Some(false),
            Need::Notifications if !s.allow_notification_prompts => Some(false),
            _ if !s.ask_permissions => Some(true),
            _ => self.answers.get(&(ask.site.clone(), ask.what)).copied(),
        };
        match known { Some(yes) => ask.answer(yes), None => self.asks.push((tab, ask)) }
    }
    /// Answers the question at `i`, and the same one from other tabs of that site.
    pub fn answer(&mut self, i: usize, yes: bool) {
        let (_, ask) = self.asks.remove(i);
        let key = (ask.site.clone(), ask.what);
        ask.answer(yes);
        for (_, same) in self.asks.extract_if(.., |(_, a)| a.site == key.0 && a.what == key.1) { same.answer(yes); }
        self.answers.insert(key, yes);
    }

    // ---------- memory ----------
    /// Tabs you aren't looking at give their memory back. Not while they load, play sound or hold
    /// text you haven't sent. Private ones only when they're frozen: closed, their page would be lost for good.
    fn can_sleep(&self, i: usize) -> bool {
        let t = &self.tabs[i];
        let ultra = self.store.settings.ultra_saver;
        if (!ultra && !self.store.settings.memory_saver) || !t.page.as_ref().is_some_and(Page::is_ready) || t.frozen || (t.private && !ultra) || t.plays() || t.loading || t.keep_awake || (ultra && t.loaded_at.is_some_and(|l| l.elapsed() < SETTLE)) { return false; }
        // A sign-in window still has to tell this page how it went.
        if self.tabs.iter().any(|c| c.page.is_some() && c.opened_by.is_some_and(|(by, until)| by == t.id && until.is_none_or(|u| u > Instant::now()))) { return false; }
        if t.id == self.active { return ultra && self.minimized.is_some_and(|m| m.elapsed() >= MINIMIZED_SLEEP_AFTER); }
        t.last_active.elapsed() >= if ultra { ULTRA_SLEEP_AFTER } else { SLEEP_AFTER }
    }
    fn sleep_idle(&mut self) {
        for i in 0..self.tabs.len() {
            if !self.can_sleep(i) || self.tabs[i].asked.is_some_and(|t| t.elapsed().as_secs() < 10) { continue; }
            self.tabs[i].asked = Some(Instant::now());
            if let Some(p) = &self.tabs[i].page { p.ask_to_sleep(&self.events, false); }
        }
        // One at a time, as it takes a moment until Windows has the memory back.
        let frozen = self.tabs.iter().filter(|t| t.frozen).count();
        if frozen > 0 && (frozen > MOST_FROZEN || ram::left() < keep_left()) && let Some(t) = self.tabs.iter_mut().filter(|t| t.frozen && !t.private && t.id != self.active).min_by_key(|t| t.last_active) && let Some(snap) = t.put_away.take() { t.sleep(snap); }
        self.get_ready();
        let limit = Duration::from_secs(self.store.settings.close_idle_after * 60);
        if !limit.is_zero() {
            let old: Vec<TabId> = self.tabs.iter().filter(|t| t.id != self.active && !t.private && !t.plays() && !t.keep_awake && t.last_active.elapsed() > limit).map(|t| t.id).collect();
            for id in old { self.close(id); }
        }
    }
    /// The tab nearest to the one you're in that hasn't loaded yet.
    fn next_to_ready(&self) -> Option<TabId> {
        if !self.store.settings.ultra_saver || self.restarting.is_some() || self.tabs.iter().filter(|t| t.frozen).count() >= MOST_READY { return None; }
        let at = self.index_of(self.active).unwrap_or(0);
        self.tabs.iter().enumerate().filter(|(_, t)| t.waits() && !t.tried && t.id != self.active).min_by_key(|(i, _)| i.abs_diff(at)).map(|(_, t)| t.id)
    }
    fn get_ready(&mut self) {
        if self.readied.elapsed() < READY_PAUSE || self.minimized.is_some() || self.tabs.iter().any(|t| t.loading) { return; }
        let Some(id) = self.next_to_ready() else { return };
        if ram::left() < keep_left() + ROOM_TO_READY || crate::system::screen_is_taken() { return; }
        self.readied = Instant::now();
        if let Some(t) = self.tab_mut(id) { t.by_itself = true; }
        self.wake(id);
        if let Some(p) = self.tab_mut(id).and_then(|t| t.page.as_ref()) { p.rehearse(); }
    }
    /// Starts the web engine again with the current settings. Tabs come back where they were, private ones
    /// too, though they're signed out: that is only ever kept in the engine's memory.
    pub fn restart_engine(&mut self) {
        self.restarting = Some(Instant::now());
        for t in &mut self.tabs { if let Some(snap) = t.put_away.take() { t.sleep(snap); } else if let Some(p) = &t.page { p.ask_to_sleep(&self.events, true); } }
        self.ctx.request_repaint();
    }
    fn finish_restart(&mut self) {
        let Some(since) = self.restarting else { return };
        let waiting = self.tabs.iter().any(|t| t.page.as_ref().is_some_and(Page::is_ready));
        if waiting && since.elapsed() < Duration::from_millis(1500) { return self.ctx.request_repaint_after(Duration::from_millis(50)); }
        for t in &mut self.tabs { t.page = None; t.frozen = false; t.tried = false; t.loading = false; t.can_back = false; t.can_forward = false; t.audible = false; }
        self.extension_page = None;
        self.synced = false;
        self.running = engine_options(&self.store, self.colors.dark);
        self.engine.restart(self.running.clone());
        self.restarting = None;
        let id = self.active;
        self.wake(id);
    }
    /// Asks first: a lot of features go off, and the web engine restarts.
    pub fn toggle_ultra(&mut self) {
        self.popup = None;
        self.notices.retain(|n| n.kind != NoticeKind::RamTip);
        self.ultra_question = Some(!self.store.settings.ultra_saver);
        self.ctx.request_repaint();
    }
    pub fn turn_ultra(&mut self, on: bool) {
        self.ultra_question = None;
        self.store.settings.ultra_saver = on;
        self.store.touch(SETTINGS);
        self.store.save(true);
        self.notices.retain(|n| n.kind != NoticeKind::Restart);
        self.notice(if on { format!("Ultra RAM Saver is on. Link stays under {} MB.", crate::cap::LIMIT) } else { "Ultra RAM Saver is off. Everything is back on.".into() }, NoticeKind::Plain, 8);
        self.restart_engine();
    }
    /// Suggests Ultra RAM Saver when Link uses a lot, twice in a row, and there are tabs that could sleep.
    fn check_ram(&mut self) {
        let could = self.tabs.iter().filter(|t| t.page.is_some() && t.id != self.active && !t.private && !t.audible && !t.keep_awake).count();
        let s = &self.store.settings;
        if s.ultra_saver || !s.ram_tips || store::now() < s.ram_tip_after || could < 3 || self.fullscreen || self.notices.iter().any(|n| n.kind == NoticeKind::RamTip) { self.high_ram = 0; return; }
        self.high_ram = if ram::is_a_lot(self.ram) { self.high_ram + 1 } else { 0 };
        if self.high_ram >= 2 { self.high_ram = 0; self.suggest_ultra(); }
    }
    pub fn suggest_ultra(&mut self) {
        self.snooze_tip(TIP_AGAIN);
        self.notice(format!("Link is using {} of memory. Ultra RAM Saver keeps it under {} MB, with a lot of features off.", size(self.ram.used << 20), crate::cap::LIMIT), NoticeKind::RamTip, 45);
    }
    pub fn snooze_tip(&mut self, ms: u64) { self.store.settings.ram_tip_after = store::now() + ms; self.store.touch(SETTINGS); }

    // ---------- everything else ----------
    pub fn notice(&mut self, text: impl Into<String>, kind: NoticeKind, seconds: u64) {
        if self.notices.len() > 4 { self.notices.remove(0); }
        self.notices.push(Notice { text: text.into(), kind, until: Instant::now() + Duration::from_secs(seconds) });
        self.ctx.request_repaint();
    }
    pub fn set_fullscreen(&mut self, on: bool) { self.fullscreen = on; self.ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(on)); }
    pub fn set_theme(&mut self, theme: &str) {
        self.store.settings.theme = theme.into();
        self.store.touch(SETTINGS);
        let dark = theme != "light" && (theme != "system" || self.ctx.system_theme() != Some(egui::Theme::Light));
        self.colors = Colors::new(dark);
        self.colors.apply(&self.ctx);
        self.engine.set_dark(dark);
    }
    pub fn set_blocking(&mut self, on: bool) {
        self.store.settings.adblock.enabled = on;
        self.store.touch(SETTINGS);
        self.blocker.enabled.set(on);
        if on && !self.blocker.is_loaded() { self.blocker.load(&self.store.settings.adblock.level, self.ctx.clone()); }
        self.drop_scripts();
        self.reload(false);
    }
    fn drop_scripts(&self) { for p in self.tabs.iter().filter_map(|t| t.page.as_ref()) { p.drop_scripts(); } }
    pub fn set_level(&mut self, level: &str) {
        self.store.settings.adblock.level = level.into();
        self.store.touch(SETTINGS);
        if self.store.settings.adblock.enabled { self.blocker.load(level, self.ctx.clone()); }
    }
    pub fn allow_site(&mut self, site: &str, allow: bool) {
        self.store.settings.allowed_sites.retain(|s| s != site);
        if allow { self.store.settings.allowed_sites.push(site.into()); }
        self.store.touch(SETTINGS);
        *self.blocker.allowed.borrow_mut() = self.store.settings.allowed_sites.iter().cloned().collect();
        self.drop_scripts();
        self.reload(false);
    }
    pub fn reload(&mut self, hard: bool) {
        let id = self.active;
        let Some(tab) = self.tab_mut(id) else { return };
        if let Some(p) = &tab.page { p.reload(hard); } else { tab.search = None; self.wake(id); }
    }
    pub fn star(&mut self) {
        let Some(t) = self.current().filter(|t| !t.is_internal()) else { return };
        let (url, title) = (t.url.clone(), t.title.clone());
        match self.store.bookmark_of(&url) {
            Some(id) => { self.store.remove_bookmark(&id); self.notice("Bookmark removed", NoticeKind::Plain, 3); }
            None => { self.store.add_bookmark(&title, &url, "root"); self.notice("Bookmark added", NoticeKind::Plain, 3); }
        }
        self.store.touch(BOOKMARKS);
    }
    pub fn show_side(&mut self, view: &str) {
        let s = &mut self.store.settings;
        s.sidebar_open = !(s.sidebar_open && s.sidebar_view == view);
        s.sidebar_view = view.into();
        self.query.clear();
        self.store.touch(SETTINGS);
    }
    fn set_zoom(&mut self, change: impl Fn(f64) -> f64) {
        let id = self.active;
        let Some(t) = self.tab_mut(id) else { return };
        t.zoom = (change(t.zoom).clamp(0.3, 4.0) * 100.0).round() / 100.0;
        if let Some(p) = &t.page { p.zoom(t.zoom); }
        let z = (t.zoom * 100.0).round();
        self.notices.retain(|n| !n.text.starts_with("Zoom "));
        self.notice(format!("Zoom {z}%"), NoticeKind::Plain, 2);
    }
    /// Closes the front-most thing.
    pub fn escape(&mut self) {
        if self.ultra_question.take().is_some() || self.renaming.take().is_some() {}
        else if self.popup.take().is_some() { self.focus_page(); }
        else if self.find.is_some() { self.close_find(); }
        else if self.editing { self.editing = false; self.suggestions.clear(); self.ctx.memory_mut(|m| m.surrender_focus(crate::view::address_id())); self.focus_page(); }
        else if self.overlay != Overlay::None { self.overlay = Overlay::None; self.focus_page(); }
        else if self.fullscreen { self.set_fullscreen(false); }
    }
    /// A page that gave up while the VPN was starting gets another chance.
    fn watch_vpn(&mut self) {
        let now = vpn::state();
        if now == self.vpn { return; }
        let was = std::mem::replace(&mut self.vpn, now.clone());
        match now {
            (vpn::State::On, Some(place)) if was.1.is_none() => {
                self.notice(if place.code.is_empty() { "VPN connected".into() } else { format!("VPN connected. Sites see you in {}.", vpn::the_country(&place.code)) }, NoticeKind::Plain, 5);
                if self.current().is_some_and(|t| t.failed) { self.reload(false); }
            }
            (vpn::State::Failed(why), _) if !matches!(was.0, vpn::State::Failed(_)) => self.notice(format!("{why} Pages stay blocked until the VPN works or you turn it off."), NoticeKind::Plain, 12),
            (vpn::State::Off, _) => self.notice("VPN off. Sites see your real address again.", NoticeKind::Plain, 5),
            _ => {}
        }
    }
    pub fn act(&mut self, a: Action) {
        let page = |app: &Self, f: &dyn Fn(&Page)| if let Some(p) = app.current().and_then(|t| t.page.as_ref()) { f(p) };
        match a {
            Action::NewTab => { self.open(Open::url(NEWTAB)); }
            Action::PrivateTab => { self.open(Open { url: NEWTAB.into(), private: true, ..Default::default() }); }
            Action::CloseTab => { let id = self.active; self.close(id); }
            Action::ReopenTab => self.reopen(),
            Action::NextTab | Action::PrevTab => {
                let n = self.tabs.len();
                let i = self.index_of(self.active).unwrap_or(0);
                let id = self.tabs[(i + if a == Action::NextTab { 1 } else { n - 1 }) % n].id;
                self.activate(id);
            }
            Action::GoToTab(n) => if let Some(t) = if n == 9 { self.tabs.last() } else { self.tabs.get(n as usize - 1) } { let id = t.id; self.activate(id); }
            Action::Address => { self.overlay = Overlay::None; self.focus_address = true; }
            Action::Reload => self.reload(false),
            Action::HardReload => self.reload(true),
            Action::Back => self.back(),
            Action::Forward => self.forward(),
            Action::Home => { let home = self.store.settings.homepage.clone(); self.go(&home); }
            Action::Find => if self.current().is_some_and(|t| t.page.is_some()) { self.find.get_or_insert_default().focus = true; }
            Action::Print => page(self, &|p| p.print()),
            Action::SavePage => page(self, &|p| p.save_as()),
            Action::ZoomIn => self.set_zoom(|z| z * 1.1),
            Action::ZoomOut => self.set_zoom(|z| z / 1.1),
            Action::ZoomReset => self.set_zoom(|_| 1.0),
            Action::Bookmark => self.star(),
            Action::Sidebar => { self.store.settings.sidebar_open ^= true; self.store.touch(SETTINGS); }
            Action::Bookmarks => self.show_side("bookmarks"),
            Action::History => self.show_side("history"),
            Action::Downloads => self.show_side("downloads"),
            Action::Settings => self.overlay = if self.overlay == Overlay::Settings { Overlay::None } else { Overlay::Settings },
            Action::DevTools => page(self, &|p| p.open_devtools()),
            Action::Fullscreen => { let on = !self.fullscreen; self.set_fullscreen(on); }
            Action::Palette => self.open_palette(),
            Action::Source => if let Some(t) = self.current().filter(|t| t.url.starts_with("http")) { let (url, private) = (format!("view-source:{}", t.url), t.private); self.open(Open { url, private, ..Default::default() }); }
            Action::ClearData => { self.show_settings(2); self.form.to_clear = true; }
            Action::Vpn => { let on = !self.store.settings.vpn.enabled; self.change_vpn(|v| v.enabled = on); }
            Action::NewExit => vpn::new_exit(),
            Action::Ultra => self.toggle_ultra(),
            Action::Passwords => self.show_settings(5),
            Action::Extensions => self.show_settings(6),
            Action::Import => self.show_settings(7),
            Action::Help => self.overlay = Overlay::Help,
            Action::Theme => { let t = if self.colors.dark { "light" } else { "dark" }; self.set_theme(t); }
            Action::Duplicate => if let Some(t) = self.current() { let (url, private) = (t.url.clone(), t.private); self.open(Open { url, private, ..Default::default() }); }
            Action::SaveVideo => self.save_video(),
            Action::Mute => if let Some(t) = self.tabs.iter_mut().find(|t| t.id == self.active) { t.muted ^= true; if let Some(p) = &t.page { p.mute(t.muted); } }
            Action::CloseOthers => for id in self.tabs.iter().map(|t| t.id).filter(|t| *t != self.active).collect::<Vec<_>>() { self.close(id); },
            Action::Escape => self.escape(),
        }
        self.ctx.request_repaint();
    }

    pub fn site_icon(&mut self, url: &str) -> Option<egui::TextureId> {
        let h = host(url);
        if h.is_empty() { return None; }
        if !self.site_icons.contains_key(&h) {
            let t = std::fs::read(self.store.dir.join("icons").join(format!("{h}.png"))).ok().and_then(|b| image::load_from_memory(&b).ok());
            let t = t.map(|i| self.ctx.load_texture(format!("site-{h}"), to_image(i), egui::TextureOptions::LINEAR));
            self.site_icons.insert(h.clone(), t);
        }
        self.site_icons[&h].as_ref().map(|t| t.id())
    }
    pub fn tab_icon(&mut self, i: usize) -> Option<egui::TextureId> {
        if let Some(t) = &self.tabs[i].icon { return Some(t.id()); }
        let url = self.tabs[i].url.clone();
        self.site_icon(&url)
    }
    /// Gives the page the keyboard if it should have it. After drawing, when nothing in Link has the focus.
    pub fn settle_focus(&mut self) {
        if !std::mem::take(&mut self.page_focus) || self.editing || self.popup.is_some() { return; }
        let Some(p) = self.current().and_then(|t| t.page.as_ref()) else { return };
        if p.is_ready() { p.focus(); self.gave_focus = Some(Instant::now()); } else { self.page_focus = true; }
    }
    pub fn finish(&mut self) {
        self.save_session();
        self.store.save(true);
        let _ = std::fs::remove_file(self.store.dir.join("window"));
        if let Update::Ready(_, setup) = &self.update { crate::install::apply(setup, self.restart); self.restart = false; }
        self.tabs.clear();
        if self.store.settings.clear_on_exit {
            crate::system::forget_later(&self.store.dir); self.store.history.clear(); self.store.session.clear(); self.store.touch(store::HISTORY); self.store.touch(SESSION); self.store.save(true); }
    }
}

fn engine_options(store: &Store, dark: bool) -> engine::Options {
    engine::Options { low_memory: store.settings.ultra_saver, dark, hide_ip: store.settings.webrtc_protect || store.settings.vpn.enabled, proxy: store.settings.vpn.enabled.then(|| format!("socks5://127.0.0.1:{}", vpn::port().unwrap_or(1))) }
}
fn dirs() -> Option<PathBuf> { std::env::var_os("USERPROFILE").map(PathBuf::from) }
pub fn to_image(i: image::DynamicImage) -> egui::ColorImage {
    let i = if i.width() > 64 { i.resize(64, 64, image::imageops::FilterType::Triangle) } else { i }.to_rgba8();
    egui::ColorImage::from_rgba_unmultiplied([i.width() as usize, i.height() as usize], &i)
}
pub fn title_for(url: &str) -> String {
    if url.starts_with(NEWTAB) { return "New tab".into(); }
    let h = host(url);
    if h.is_empty() { url.to_owned() } else { h.trim_start_matches("www.").to_owned() }
}
pub fn search_query(url: &str) -> Option<String> {
    if !url.starts_with("link://search") { return None; }
    url::Url::parse(url).ok()?.query_pairs().find(|(k, _)| k == "q").map(|(_, v)| v.into_owned())
}
pub fn looks_like_address(text: &str) -> bool {
    let t = text.trim();
    if t.is_empty() || t.contains(char::is_whitespace) { return false; }
    let low = t.to_ascii_lowercase();
    if low.starts_with("http://") || low.starts_with("https://") || low.starts_with("localhost") { return true; }
    let host = t.split(['/', '?', '#']).next().unwrap_or("");
    let (name, port) = host.rsplit_once(':').map_or((host, None), |(n, p)| (n, Some(p)));
    if port.is_some_and(|p| p.parse::<u16>().is_err()) { return false; }
    let parts: Vec<&str> = name.split('.').collect();
    parts.len() > 1 && parts.iter().all(|p| !p.is_empty()) && (parts.iter().all(|p| p.parse::<u8>().is_ok()) && parts.len() == 4 || parts.last().unwrap().len() > 1 && parts.last().unwrap().chars().all(|c| c.is_ascii_alphabetic()) || parts.last().unwrap().starts_with("xn--"))
}
pub fn size(bytes: u64) -> String {
    let mb = bytes as f64 / 1048576.0;
    if mb >= 1024.0 { format!("{:.1} GB", mb / 1024.0) } else if mb >= 1.0 { format!("{mb:.0} MB") } else { format!("{:.0} KB", bytes as f64 / 1024.0) }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn tells_addresses_from_searches() {
        for a in ["example.com", "example.com/a b".split(' ').next().unwrap(), "localhost:3000", "192.168.0.1", "http://x", "a.co.uk:8080/x?y", "münchen.de"] { assert!(looks_like_address(a), "{a}"); }
        for s in ["cats", "what is 1.5", "3.14", "node.js tutorial", "a:b", "hello.", "1.2.3"] { assert!(!looks_like_address(s), "{s}"); }
        assert_eq!(search_query("link://search/?q=a%20b%26c").unwrap(), "a b&c");
        assert_eq!((title_for("https://www.bbc.co.uk/x"), title_for(NEWTAB)), ("bbc.co.uk".into(), "New tab".into()));
        assert_eq!((size(500 << 10), size(700 << 20), size(4096 << 20)), ("500 KB".into(), "700 MB".into(), "4.0 GB".into()));
    }
}
