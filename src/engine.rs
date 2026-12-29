//! The web engine built into Windows (WebView2). Every loaded tab has one [`Page`]; what happens in
//! it comes back as [`Event`]s, which the app reads once per frame.
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::time::Instant;

use webview2_com::{Microsoft::Web::WebView2::Win32::*, *};
use windows::Win32::Foundation::{E_POINTER, ERROR_FILE_NOT_FOUND, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{CombineRgn, CreateRectRgn, CreateSolidBrush, DeleteObject, HBRUSH, RGN_DIFF, SetWindowRgn};
use windows::Win32::System::Com::IStream;
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress, LoadLibraryW};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetKeyState, VK_CONTROL, VK_MENU, VK_SHIFT};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{BOOL, HRESULT, HSTRING, Interface, PCWSTR, PWSTR, s, w};

use crate::block::{self, Blocker};
use crate::cap::Cap;
use crate::shortcuts::{self, Action};

pub type TabId = u64;

#[derive(Debug, Clone)]
pub struct Download {
    pub id: u64,
    pub path: PathBuf,
    pub received: i64,
    pub total: i64,
    pub state: DownloadState,
    pub stop: Option<Stop>,
}
/// Stops a running download.
#[derive(Clone)]
pub struct Stop(pub Rc<dyn Fn()>);
impl Stop { pub fn now(&self) { (self.0)() } }
impl std::fmt::Debug for Stop { fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result { f.write_str("Stop") } }
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DownloadState { Running, Done, Failed }

#[derive(Debug)]
pub enum Event {
    Ready,
    Failed(String),
    Title(String),
    Url(String),
    Loading(bool),
    /// The page finished loading; true if it worked.
    Loaded(bool),
    History { back: bool, forward: bool },
    Favicon(Vec<u8>),
    NewTab { url: String, background: bool, opener: Opener },
    Menu(PageMenu),
    PopupBlocked(String),
    Audible(bool),
    Fullscreen(bool),
    Action(Action),
    Focused,
    Hover(String),
    Download(Download),
    /// How many requests were blocked on the current page.
    Blocked(u32),
    Close,
    Crashed,
    /// Answer to [`Page::ask_to_sleep`].
    CanSleep(Option<Snapshot>),
    /// Answer to [`Page::find`].
    Found { current: i32, total: i32 },
    Permission(Ask),
    /// How many imported cookies the engine accepted.
    CookiesStored(usize),
    Cleared,
    /// Whether the page had a sign-in form to fill.
    Filled(bool),
    /// The engine loaded the extension in this folder, under this id, or says why not.
    Extension(PathBuf, std::result::Result<String, String>),
    /// How big an extension's little window wants to be.
    Size(f32, f32),
}
/// Not a tab: the little window of an extension.
pub const EXTENSION_PAGE: TabId = TabId::MAX;

/// A site asks for something, such as the camera. It waits until this is answered or dropped (which means no).
#[derive(Debug)]
pub struct Ask { pub site: String, pub what: Need, args: ICoreWebView2PermissionRequestedEventArgs, wait: Option<ICoreWebView2Deferral> }
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Need { Microphone, Camera, Location, Notifications, Sensors, Clipboard, ManyDownloads, Files, Fonts, Midi, Other }
impl Need {
    pub fn text(self) -> &'static str {
        match self {
            Need::Microphone => "use your microphone", Need::Camera => "use your camera", Need::Location => "know your location", Need::Notifications => "show notifications",
            Need::Sensors => "use this device’s motion and light sensors", Need::Clipboard => "read what you copied", Need::ManyDownloads => "download several files", Need::Files => "change files on this computer",
            Need::Fonts => "see the fonts on this computer", Need::Midi => "use MIDI devices", Need::Other => "use something that needs your permission",
        }
    }
}
impl Ask {
    pub fn answer(mut self, yes: bool) { self.set(yes); }
    fn set(&mut self, yes: bool) {
        let Some(wait) = self.wait.take() else { return };
        unsafe { let _ = self.args.SetState(if yes { COREWEBVIEW2_PERMISSION_STATE_ALLOW } else { COREWEBVIEW2_PERMISSION_STATE_DENY }); let _ = wait.Complete(); }
    }
}
impl Drop for Ask { fn drop(&mut self) { self.set(false); } }

/// A page opened a window. The new tab stays connected to it, which sign-in windows need.
#[derive(Debug)]
pub struct Opener { pub is_window: bool, args: ICoreWebView2NewWindowRequestedEventArgs, wait: Option<ICoreWebView2Deferral> }
impl Opener {
    fn connect(mut self, view: &ICoreWebView2) { unsafe { let _ = self.args.SetNewWindow(view); } self.finish(); }
    fn finish(&mut self) { if let Some(w) = self.wait.take() { unsafe { let _ = self.args.SetHandled(true); let _ = w.Complete(); } } }
}
impl Drop for Opener { fn drop(&mut self) { self.finish(); } }

/// Right-click on a page: what was clicked, and what the engine offers to do.
#[derive(Debug)]
pub struct PageMenu {
    pub at: [i32; 2], pub items: Vec<MenuItem>, pub link: String, pub image: String, pub media: bool, pub selection: String, pub editable: bool,
    args: ICoreWebView2ContextMenuRequestedEventArgs, wait: Option<ICoreWebView2Deferral>,
}
#[derive(Debug, Clone)]
pub struct MenuItem { pub id: i32, pub name: String, pub label: String, pub enabled: bool }
impl PageMenu {
    pub fn choose(self, id: i32) { unsafe { let _ = self.args.SetSelectedCommandId(id); } }
}
impl Drop for PageMenu { fn drop(&mut self) { if let Some(w) = self.wait.take() { unsafe { let _ = w.Complete(); } } } }

/// What a sleeping tab needs to come back where it was.
#[derive(Debug, Clone, Default)]
pub struct Snapshot { pub scroll: f64, pub older: Vec<String>, pub newer: Vec<String> }

#[derive(Clone)]
pub struct Events { queue: Rc<RefCell<VecDeque<(TabId, Event)>>>, ctx: egui::Context }
impl Events {
    pub fn new(ctx: egui::Context) -> Self { Self { queue: Default::default(), ctx } }
    pub fn push(&self, tab: TabId, event: Event) {
        self.queue.borrow_mut().push_back((tab, event));
        self.ctx.request_repaint();
    }
    pub fn take(&self) -> Vec<(TabId, Event)> { self.queue.borrow_mut().drain(..).collect() }
}

/// How the engine should behave. Everything except `dark` takes effect when the engine (re)starts.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Options { pub low_memory: bool, pub dark: bool, pub hide_ip: bool, pub proxy: Option<String> }

type Job = Box<dyn FnOnce(std::result::Result<&ICoreWebView2Environment, String>)>;
type ViewJob = Box<dyn FnOnce(&ICoreWebView2)>;
enum Env { Starting(Vec<Job>), Ready(ICoreWebView2Environment), Failed(String) }

pub struct Engine {
    parent: HWND,
    env: Rc<RefCell<Env>>,
    pub events: Events,
    pub blocker: Rc<Blocker>,
    pub downloads_dir: Rc<RefCell<PathBuf>>,
    dark: Rc<Cell<bool>>,
    data: PathBuf,
    /// Normal (not private) pages, for work that needs any page. `helper` is made when there is none.
    pages: Rc<RefCell<Vec<Weak<Shared>>>>,
    helper: RefCell<Option<(Page, Instant)>>,
    /// While a menu is open, Escape in the page closes it.
    pub escape: Rc<Cell<bool>>,
    /// Ultra RAM Saver's limit, and whether pages are asked to be light.
    pub cap: Arc<Cap>,
    low: Rc<Cell<bool>>,
}

impl Engine {
    pub fn start(parent: HWND, data: &Path, options: Options, events: Events, blocker: Rc<Blocker>, downloads: PathBuf) -> Self {
        register_host_class();
        let engine = Self {
            parent, env: Rc::new(RefCell::new(Env::Starting(vec![]))), events, blocker, downloads_dir: Rc::new(RefCell::new(downloads)), dark: Rc::new(Cell::new(options.dark)),
            data: data.to_owned(), pages: Default::default(), helper: Default::default(), escape: Default::default(), cap: Cap::new(), low: Default::default(),
        };
        engine.limit(&options);
        launch(engine.env.clone(), &engine.data, &options);
        engine
    }

    /// Starts the engine again with other options. All pages have to be gone; the old engine closes first.
    pub fn restart(&self, options: Options) {
        self.helper.borrow_mut().take();
        self.dark.set(options.dark);
        self.limit(&options);
        let old = self.env.replace(Env::Starting(vec![]));
        let (env, data) = (self.env.clone(), self.data.clone());
        let Env::Ready(old) = old else { return launch(env, &data, &options) };
        let next = RefCell::new(Some((env, data, options)));
        let keep = RefCell::new(Some(old.clone()));
        let exited = BrowserProcessExitedEventHandler::create(Box::new(move |_, _| {
            if let Some((env, data, options)) = next.borrow_mut().take() { launch(env, &data, &options); }
            keep.borrow_mut().take();
            Ok(())
        }));
        unsafe { if let Ok(e) = old.cast::<ICoreWebView2Environment5>() { let mut token = 0; let _ = e.add_BrowserProcessExited(&exited, &mut token); } }
    }

    fn limit(&self, options: &Options) { self.low.set(options.low_memory); self.cap.set(options.low_memory, options.proxy.is_some()); }

    /// Runs `job` with a normal page, any one. For things that belong to the whole browser, such as cookies.
    pub fn with_view(&self, job: impl FnOnce(&ICoreWebView2) + 'static) {
        self.pages.borrow_mut().retain(|p| p.upgrade().is_some_and(|p| !p.closed.get()));
        let live = self.pages.borrow().iter().filter_map(Weak::upgrade).filter(|p| !p.frozen.get()).find_map(|p| p.live.borrow().as_ref().map(|l| l.view.clone()));
        if let Some(v) = live { return job(&v); }
        let mut helper = self.helper.borrow_mut();
        let (page, since) = helper.get_or_insert_with(|| (self.open(0, "about:blank", false, [1, 1], Snapshot::default(), None), Instant::now()));
        *since = Instant::now();
        page.shared.ready.borrow_mut().push(Box::new(job));
    }
    /// Stores cookies from another browser. Each is given as the engine's own tools describe it.
    pub fn store_cookies(&self, cookies: Vec<serde_json::Value>) {
        let events = self.events.clone();
        if cookies.is_empty() { return events.push(0, Event::CookiesStored(0)); }
        self.with_view(move |v| {
            let (left, good) = (Rc::new(Cell::new(cookies.len())), Rc::new(Cell::new(0)));
            for c in cookies {
                let (left, good, events) = (left.clone(), good.clone(), events.clone());
                let done = CallDevToolsProtocolMethodCompletedHandler::create(Box::new(move |result, json: String| {
                    if result.is_ok() && !json.contains("false") { good.set(good.get() + 1); }
                    left.set(left.get() - 1);
                    if left.get() == 0 { events.push(0, Event::CookiesStored(good.get())); }
                    Ok(())
                }));
                unsafe { let _ = v.CallDevToolsProtocolMethod(w!("Network.setCookie"), &HSTRING::from(c.to_string()), &done); }
            }
        });
    }
    /// Forgets cookies and what sites stored, the cache, or both.
    pub fn clear(&self, sites: bool, cache: bool) {
        let events = self.events.clone();
        self.with_view(move |v| unsafe {
            let kinds = COREWEBVIEW2_BROWSING_DATA_KINDS(if sites { COREWEBVIEW2_BROWSING_DATA_KINDS_ALL_SITE.0 } else { 0 } | if cache { COREWEBVIEW2_BROWSING_DATA_KINDS_DISK_CACHE.0 } else { 0 });
            let done = ClearBrowsingDataCompletedHandler::create(Box::new(move |_| { events.push(0, Event::Cleared); Ok(()) }));
            if let Ok(p) = profile(v) { let _ = p.cast::<ICoreWebView2Profile2>().and_then(|p| p.ClearBrowsingData(kinds, &done)); }
        });
    }
    /// Makes the engine's extensions match `want`: (folder, id, on). `again` is one whose files changed.
    pub fn sync_extensions(&self, want: Vec<(PathBuf, String, bool)>, again: Option<String>, gone: Option<String>) {
        let events = self.events.clone();
        self.with_view(move |v| unsafe {
            let Some(p) = profile(v).ok().and_then(|p| p.cast::<ICoreWebView2Profile7>().ok()) else {
                for (path, _, on) in want { if on { events.push(0, Event::Extension(path, Err("Update WebView2 (Windows Update) to use extensions.".into()))); } }
                return;
            };
            let profile = p.clone();
            let _ = p.GetBrowserExtensions(&ProfileGetBrowserExtensionsCompletedHandler::create(Box::new(move |_, list| {
                let mut have = vec![];
                if let Some(l) = list { let mut n = 0; l.Count(&mut n)?; for i in 0..n { let e = l.GetValueAtIndex(i)?; have.push((text(|p| e.Id(p)), e)); } }
                let nothing = || BrowserExtensionRemoveCompletedHandler::create(Box::new(|_| Ok(())));
                for (id, e) in &have { if Some(id) == gone.as_ref() { let _ = e.Remove(&nothing()); } }
                for (path, id, on) in want {
                    let old = have.iter().find(|(h, _)| *h == id).map(|(_, e)| e.clone());
                    let (events, to, profile) = (events.clone(), path.clone(), profile.clone());
                    let add = move || {
                        let from = to.clone();
                        let done = ProfileAddBrowserExtensionCompletedHandler::create(Box::new(move |result, e| {
                            let id = match (result, e) { (Ok(()), Some(e)) => Ok(text(|p| e.Id(p))), (Err(e), _) => Err(e.message()), _ => Err("The engine refused it.".into()) };
                            events.push(0, Event::Extension(from, id));
                            Ok(())
                        }));
                        let _ = profile.AddBrowserExtension(&HSTRING::from(to.as_path()), &done);
                    };
                    match old {
                        None => if on { add(); },
                        Some(e) if again.as_ref() == Some(&id) => { let _ = e.Remove(&BrowserExtensionRemoveCompletedHandler::create(Box::new(move |_| { add(); Ok(()) }))); }
                        Some(e) => if flag(|p| e.IsEnabled(p)) != on { let _ = e.Enable(on, &BrowserExtensionEnableCompletedHandler::create(Box::new(|_| Ok(())))); },
                    }
                }
                Ok(())
            })));
        });
    }
    /// Lets the helper page go once it has had time to do its work.
    pub fn tidy(&self) {
        let old = self.helper.borrow().as_ref().is_some_and(|(_, t)| t.elapsed().as_secs() > 60);
        if old { self.helper.borrow_mut().take(); }
    }
}

fn launch(env: Rc<RefCell<Env>>, data: &Path, options: &Options) {
    let settings = CoreWebView2EnvironmentOptions::default();
    let mut args = String::from("--autoplay-policy=document-user-activation-required --disable-features=msSmartScreenProtection,msEdgeSidebarV2,msWebOOUI,msPdfOOUI,msExperimentalScrolling");
    if options.low_memory {
        // As few programs as possible, and little kept ready for later. The graphics card draws, as that takes far less of
        // the processor than drawing without it.
        args += ",SpareRendererForSitePerProcess --enable-features=NetworkServiceInProcess2 --enable-low-end-device-mode --process-per-site --renderer-process-limit=1 --js-flags=--optimize-for-size";
        args += " --disable-3d-apis --disable-software-rasterizer --disable-breakpad --disable-crash-reporter --disable-background-networking --disable-smooth-scrolling --force-prefers-reduced-motion";
        args += " --mse-video-buffer-size-limit-mb=12 --mse-audio-buffer-size-limit-mb=2";
    }
    #[cfg(feature = "testing")]
    if std::env::var_os("LINK_SOUND").is_none() { args += " --mute-audio"; }
    if options.hide_ip { args += " --force-webrtc-ip-handling-policy=disable_non_proxied_udp"; }
    // Everything goes through the proxy, also addresses on this computer's network, and names are looked up there too.
    if let Some(p) = &options.proxy { args = args + " --proxy-server=" + p + " --proxy-bypass-list=<-loopback> --host-resolver-rules=\"MAP * ~NOTFOUND , EXCLUDE 127.0.0.1\""; }
    // To compare: takes settings away again.
    #[cfg(feature = "testing")]
    for no in std::env::var("LINK_WITHOUT").unwrap_or_default().split_whitespace() { args = args.replace(&format!(" {no}"), ""); }
    #[cfg(feature = "testing")]
    if let Ok(extra) = std::env::var("LINK_ENGINE_ARGS") { args = args + " " + &extra; }
    unsafe {
        settings.set_additional_browser_arguments(args);
        settings.set_are_browser_extensions_enabled(!options.low_memory);
    }
    let made = env.clone();
    let done = CreateCoreWebView2EnvironmentCompletedHandler::create(Box::new(move |result, created| {
        let next = match result.and_then(|_| created.ok_or_else(|| E_POINTER.into())) {
            Ok(e) => Env::Ready(e),
            Err(e) => Env::Failed(e.message()),
        };
        let old = made.replace(next);
        let ready = match &*made.borrow() { Env::Ready(e) => Ok(e.clone()), Env::Failed(e) => Err(e.clone()), Env::Starting(_) => return Ok(()) };
        if let Env::Starting(jobs) = old { jobs.into_iter().for_each(|job| job(ready.as_ref().map_err(Clone::clone))); }
        Ok(())
    }));
    let settings: ICoreWebView2EnvironmentOptions = settings.into();
    let started = loader(data.parent().unwrap_or(data)).and_then(|create| unsafe { create(PCWSTR::null(), PCWSTR(HSTRING::from(data).as_ptr()), settings.as_raw(), done.as_raw()).ok() });
    if let Err(e) = started { *env.borrow_mut() = Env::Failed(if e.code() == ERROR_FILE_NOT_FOUND.to_hresult() { MISSING.into() } else { e.message() }); }
}
/// What a page says if Windows has no web engine to show it with.
pub const MISSING: &str = "Link needs Microsoft Edge WebView2 to show pages. It comes with Windows 11 and most Windows 10 computers, but it’s missing here. Microsoft has it for free.";
pub const GET_IT: &str = "https://go.microsoft.com/fwlink/p/?LinkId=2124703";

type Create = unsafe extern "system" fn(PCWSTR, PCWSTR, *mut std::ffi::c_void, *mut std::ffi::c_void) -> HRESULT;
/// Microsoft's small library that finds the web engine. It travels inside link.exe and is only put on
/// the disk because Windows can't load it from memory.
fn loader(dir: &Path) -> windows::core::Result<Create> {
    static BYTES: &[u8] = include_bytes!("../assets/WebView2Loader.dll");
    let file = dir.join("WebView2Loader.dll");
    if std::fs::read(&file).ok().as_deref() != Some(BYTES) { let _ = std::fs::create_dir_all(dir); std::fs::write(&file, BYTES)?; }
    unsafe {
        let library = LoadLibraryW(&HSTRING::from(file.as_path()))?;
        let f = GetProcAddress(library, s!("CreateCoreWebView2EnvironmentWithOptions")).ok_or_else(windows::core::Error::from_thread)?;
        Ok(std::mem::transmute::<unsafe extern "system" fn() -> isize, Create>(f))
    }
}

impl Engine {
    fn with_env(&self, job: Job) -> std::result::Result<(), String> {
        match &mut *self.env.borrow_mut() {
            Env::Starting(jobs) => { jobs.push(job); return Ok(()); }
            Env::Failed(e) => return Err(e.clone()),
            Env::Ready(_) => {}
        }
        let env = match &*self.env.borrow() { Env::Ready(e) => e.clone(), _ => return Ok(()) };
        job(Ok(&env));
        Ok(())
    }

    pub fn set_dark(&self, dark: bool) { self.dark.set(dark); }

    pub fn open(&self, id: TabId, url: &str, private: bool, size: [i32; 2], back_to: Snapshot, opener: Option<Opener>) -> Page {
        if url.starts_with("http") { self.blocker.wait(); }
        let host = unsafe {
            CreateWindowExW(WINDOW_EX_STYLE(0), HOST_CLASS, w!(""), WS_CHILD | WS_CLIPCHILDREN | WS_CLIPSIBLINGS, 0, 0, size[0].max(1), size[1].max(1), Some(self.parent), None, None, None)
        }.unwrap_or_default();
        let shared = Rc::new(Shared {
            id, host, private, live: RefCell::new(None), closed: Cell::new(false), visible: Cell::new(false), blocked: Cell::new(0),
            url: RefCell::new(url.to_owned()), wanted: RefCell::new(Some(url.to_owned())), middle: RefCell::new(None), scroll: Cell::new(back_to.scroll),
            scripts: Default::default(), late: Default::default(), turn: Cell::new(0), stopped: Cell::new(false), is_window: opener.as_ref().is_some_and(|o| o.is_window), replaced: Cell::new(0), own: Cell::new(false), unsent: Default::default(), players: Default::default(), started: Cell::new(false), rehearsing: Cell::new(false), alone: Cell::new(false), alone_script: Default::default(), frozen: Cell::new(false), find: RefCell::new(None), opener: RefCell::new(opener), ready: Default::default(), escape: self.escape.clone(),
        });
        if !private && id != 0 && id != EXTENSION_PAGE { self.pages.borrow_mut().push(Rc::downgrade(&shared)); }
        let (events, blocker, dark, downloads) = (self.events.clone(), self.blocker.clone(), self.dark.clone(), self.downloads_dir.clone());
        let for_job = shared.clone();
        let (cap, low) = (self.cap.clone(), self.low.clone());
        let job: Job = Box::new(move |env| {
            let made = env.and_then(|env| create(env, for_job.clone(), events.clone(), blocker, dark.get(), downloads, low.get().then_some(cap)).map_err(|e| e.message()));
            if let Err(e) = made { events.push(for_job.id, Event::Failed(e)); }
        });
        if let Err(e) = self.with_env(job) { self.events.push(id, Event::Failed(e)); }
        Page { shared, placed: Cell::new(None), holes: RefCell::new(vec![]) }
    }
}

struct Live { controller: ICoreWebView2Controller, view: ICoreWebView2 }

struct Shared {
    id: TabId,
    host: HWND,
    private: bool,
    live: RefCell<Option<Live>>,
    closed: Cell<bool>,
    visible: Cell<bool>,
    blocked: Cell<u32>,
    url: RefCell<String>,
    /// Where to go as soon as the page exists.
    wanted: RefCell<Option<String>>,
    /// The link that was just middle-clicked: the window it asks for opens in the background.
    middle: RefCell<Option<std::time::Instant>>,
    scroll: Cell<f64>,
    /// The site's ad-blocking script, replaced on every navigation.
    /// The ad blocker's scripts for the last few sites.
    scripts: RefCell<Vec<SiteScript>>,
    /// The one for the page that's loading, if it couldn't be put in place before that.
    late: RefCell<Option<String>>,
    /// Goes up with every page, so a page that waited for its script can tell you've moved on.
    turn: Cell<u64>,
    /// The next page is one that was stopped for its script. It's never stopped again.
    stopped: Cell<bool>,
    /// A small window another page opened. Those are often sign-ins that both pages take part in.
    is_window: bool,
    /// The navigation Link stopped itself to use https instead. It ends as a failure, but isn't one.
    replaced: Cell<u64>,
    /// The next page is one Link opens itself.
    own: Cell<bool>,
    /// Its address, until the engine asks for it: that request isn't sent.
    unsent: RefCell<Option<String>>,
    /// Videos inside this page that you clicked, with Ultra RAM Saver on.
    players: RefCell<Vec<String>>,
    /// Its first page is on its way. Until then `wanted` can still change.
    started: Cell<bool>,
    /// It draws itself as if you saw it, while its window is hidden.
    rehearsing: Cell<bool>,
    /// Link loaded it by itself and you haven't seen it: it makes no sound and plays nothing. The engine's name for the script.
    alone: Cell<bool>,
    alone_script: RefCell<String>,
    /// Stopped as it is, until you go back to it.
    frozen: Cell<bool>,
    find: RefCell<Option<ICoreWebView2Find>>,
    opener: RefCell<Option<Opener>>,
    ready: RefCell<Vec<ViewJob>>,
    escape: Rc<Cell<bool>>,
}

pub struct Page { shared: Rc<Shared>, placed: Cell<Option<[i32; 4]>>, holes: RefCell<Vec<[i32; 4]>> }

impl Drop for Page {
    fn drop(&mut self) {
        self.shared.closed.set(true);
        let live = self.shared.live.borrow_mut().take();
        unsafe {
            if let Some(live) = live { let _ = live.controller.Close(); }
            let _ = DestroyWindow(self.shared.host);
        }
    }
}

impl Page {
    fn view(&self) -> Option<ICoreWebView2> { self.shared.live.borrow().as_ref().map(|l| l.view.clone()) }
    fn controller(&self) -> Option<ICoreWebView2Controller> { self.shared.live.borrow().as_ref().map(|l| l.controller.clone()) }
    pub fn is_ready(&self) -> bool { self.shared.live.borrow().is_some() }

    /// Puts the page at `rect` (x, y, width, height in pixels), leaving `holes` for menus in front of it.
    /// Returns true if it wasn't visible before.
    pub fn show(&self, rect: [i32; 4], holes: Vec<[i32; 4]>) -> bool {
        if self.shared.frozen.get() { return false; }
        let [x, y, w, h] = rect;
        if self.placed.get() != Some(rect) {
            self.placed.set(Some(rect));
            unsafe { let _ = SetWindowPos(self.shared.host, None, x, y, w, h, SWP_NOZORDER | SWP_NOACTIVATE); }
            self.fit(w, h);
            self.holes.borrow_mut().clear();
            unsafe { SetWindowRgn(self.shared.host, None, true); }
        }
        if *self.holes.borrow() != holes {
            unsafe {
                if holes.is_empty() { SetWindowRgn(self.shared.host, None, true); }
                else {
                    let region = CreateRectRgn(0, 0, w, h);
                    for [hx, hy, hw, hh] in &holes {
                        let hole = CreateRectRgn(hx - x, hy - y, hx - x + hw, hy - y + hh);
                        CombineRgn(Some(region), Some(region), Some(hole), RGN_DIFF);
                        let _ = DeleteObject(hole.into());
                    }
                    SetWindowRgn(self.shared.host, Some(region), true); // Windows owns the region from here
                }
            }
            *self.holes.borrow_mut() = holes;
        }
        let was = self.shared.visible.replace(true);
        self.shared.rehearsing.set(false);
        if !was {
            unsafe {
                let _ = ShowWindow(self.shared.host, SW_SHOWNA);
                if let Some(c) = self.controller() { let _ = c.SetIsVisible(true); }
            }
        }
        !was
    }
    fn fit(&self, w: i32, h: i32) {
        if let Some(c) = self.controller() { unsafe { let _ = c.SetBounds(RECT { left: 0, top: 0, right: w, bottom: h }); } }
    }
    /// Lets the page believe you see it. Many only put themselves together, or fade in, once they're visible.
    pub fn rehearse(&self) {
        self.shared.rehearsing.set(true);
        self.shared.alone.set(true);
        if let Some(c) = self.controller() { unsafe { let _ = c.SetIsVisible(true); } }
    }
    /// You go to a page Link loaded by itself: from now on it may play and make sounds.
    pub fn seen(&self, muted: bool) {
        if !self.shared.alone.replace(false) { return; }
        let key = self.shared.alone_script.take();
        if let Some(v) = self.view() && !key.is_empty() { unsafe { let _ = v.RemoveScriptToExecuteOnDocumentCreated(&HSTRING::from(key)); } }
        self.run("window.__linkSeen = 1", |_| {});
        self.mute(muted);
    }
    pub fn hide(&self) {
        if self.shared.rehearsing.replace(false) | self.shared.visible.replace(false) {
            unsafe {
                if let Some(c) = self.controller() { let _ = c.SetIsVisible(false); }
                let _ = ShowWindow(self.shared.host, SW_HIDE);
            }
        }
    }
    /// Stops everything the page does. It stays as it is, and its memory can go to the disk until you come back.
    pub fn freeze(&self) {
        self.hide();
        let Some(v) = self.view().and_then(|v| v.cast::<ICoreWebView2_3>().ok()) else { return };
        self.shared.frozen.set(true);
        let id = self.shared.id;
        unsafe { let _ = v.TrySuspend(&TrySuspendCompletedHandler::create(Box::new(move |result, ok| {
            #[cfg(feature = "testing")]
            if std::env::var_os("LINK_TELL").is_some() { eprintln!("froze {id} {result:?} {ok}"); }
            let _ = (id, result, ok);
            Ok(())
        }))); }
    }
    /// Goes on where it was.
    pub fn thaw(&self) {
        if self.shared.frozen.replace(false) && let Some(v) = self.view().and_then(|v| v.cast::<ICoreWebView2_3>().ok()) { unsafe { let _ = v.Resume(); } }
    }
    pub fn focus(&self) { if let Some(c) = self.controller() { unsafe { let _ = c.MoveFocus(COREWEBVIEW2_MOVE_FOCUS_REASON_PROGRAMMATIC); } } }

    pub fn go(&self, url: &str) {
        *self.shared.url.borrow_mut() = url.to_owned();
        match self.view().filter(|_| self.shared.started.get()) {
            Some(v) => { self.shared.own.set(true); unsafe { let _ = v.Navigate(&HSTRING::from(url)); } }
            None => *self.shared.wanted.borrow_mut() = Some(url.to_owned()),
        }
    }
    pub fn back(&self) { if let Some(v) = self.view() { unsafe { let _ = v.GoBack(); } } }
    pub fn forward(&self) { if let Some(v) = self.view() { unsafe { let _ = v.GoForward(); } } }
    pub fn stop(&self) { if let Some(v) = self.view() { unsafe { let _ = v.Stop(); } } }
    pub fn reload(&self, skip_cache: bool) {
        // Reloading a page that's only just on its way would load the empty page before it again.
        let url = self.shared.url.borrow().clone();
        if self.view().is_some_and(|v| unsafe { text(|p| v.Source(p)) } == "about:blank") && !url.is_empty() && url != "about:blank" { return self.go(&url); }
        if skip_cache { self.devtools("Page.reload", r#"{"ignoreCache":true}"#, |_| {}); }
        else if let Some(v) = self.view() { unsafe { let _ = v.Reload(); } }
    }
    /// Forgets the ad blocker's scripts, after you changed what it does.
    pub fn drop_scripts(&self) {
        let Some(v) = self.view() else { return };
        for x in self.shared.scripts.take() { if !x.key.is_empty() { unsafe { let _ = v.RemoveScriptToExecuteOnDocumentCreated(&HSTRING::from(x.key)); } } }
    }
    pub fn mute(&self, muted: bool) { if let Some(v) = self.view().and_then(|v| v.cast::<ICoreWebView2_8>().ok()) { unsafe { let _ = v.SetIsMuted(muted); } } }
    pub fn zoom(&self, factor: f64) { if let Some(c) = self.controller() { unsafe { let _ = c.SetZoomFactor(factor); } } }
    pub fn open_devtools(&self) { if let Some(v) = self.view() { unsafe { let _ = v.OpenDevToolsWindow(); } } }
    pub fn print(&self) { if let Some(v) = self.view().and_then(|v| v.cast::<ICoreWebView2_16>().ok()) { unsafe { let _ = v.ShowPrintUI(COREWEBVIEW2_PRINT_DIALOG_KIND_BROWSER); } } }
    pub fn save_as(&self) { if let Some(v) = self.view().and_then(|v| v.cast::<ICoreWebView2_25>().ok()) { unsafe { let _ = v.ShowSaveAsUI(&ShowSaveAsUICompletedHandler::create(Box::new(|_, _| Ok(())))); } } }

    /// Asks how big the page's content is, for an extension's window. Comes as [`Event::Size`].
    pub fn measure(&self, events: &Events) {
        let (id, events) = (self.shared.id, events.clone());
        self.run("(() => { const b = document.body, r = b?.getBoundingClientRect(), s = b && getComputedStyle(b); return b ? [Math.max(r.right + scrollX + parseFloat(s.marginRight), b.scrollWidth), Math.max(r.bottom + scrollY + parseFloat(s.marginBottom), b.scrollHeight)] : null })()", move |json| {
            if let Ok((w, h)) = serde_json::from_str(&json) { events.push(id, Event::Size(w, h)); }
        });
    }
    /// Brings the page in front of other pages.
    pub fn raise(&self) { unsafe { let _ = SetWindowPos(self.shared.host, Some(HWND_TOP), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE); } }
    pub fn run(&self, script: &str, done: impl FnOnce(String) + 'static) {
        let Some(v) = self.view() else { return done(String::new()) };
        let done = ExecuteScriptCompletedHandler::create(Box::new(move |result, json| { done(if result.is_ok() { json } else { String::new() }); Ok(()) }));
        unsafe { let _ = v.ExecuteScript(&HSTRING::from(script), &done); }
    }
    pub fn devtools(&self, method: &str, params: &str, done: impl FnOnce(String) + 'static) {
        let Some(v) = self.view() else { return done(String::new()) };
        let done = CallDevToolsProtocolMethodCompletedHandler::create(Box::new(move |result, json| { done(if result.is_ok() { json } else { String::new() }); Ok(()) }));
        unsafe { let _ = v.CallDevToolsProtocolMethod(&HSTRING::from(method), &HSTRING::from(params), &done); }
    }

    /// Asks the page whether it can sleep: not with text you typed and haven't sent. The answer
    /// comes as [`Event::CanSleep`].
    pub fn ask_to_sleep(&self, events: &Events, force: bool) {
        let (id, events, shared) = (self.shared.id, events.clone(), self.shared.clone());
        let Some(view) = self.view() else { return };
        self.run(SLEEP_CHECK, move |json| {
            let answer: Option<(bool, f64)> = serde_json::from_str(&json).ok();
            let scroll = match answer { Some((typed, scroll)) if !typed || force => scroll, None if force => 0.0, _ => return events.push(id, Event::CanSleep(None)) };
            let _ = &shared;
            let done = CallDevToolsProtocolMethodCompletedHandler::create(Box::new(move |_, json: String| {
                let mut snap = Snapshot { scroll, ..Default::default() };
                if let Ok(v) = serde_json::from_str::<serde_json::Value>(&json) {
                    let at = v["currentIndex"].as_u64().unwrap_or(0) as usize;
                    let urls: Vec<String> = v["entries"].as_array().into_iter().flatten().filter_map(|e| e["url"].as_str().map(str::to_owned)).collect();
                    if at < urls.len() { snap.older = urls[..at].to_vec(); snap.newer = urls[at + 1..].to_vec(); }
                }
                snap.older.retain(|u| u != "about:blank");
                events.push(id, Event::CanSleep(Some(snap)));
                Ok(())
            }));
            unsafe { let _ = view.CallDevToolsProtocolMethod(w!("Page.getNavigationHistory"), w!("{}"), &done); }
        });
    }

    pub fn find(&self, text: &str, forward: bool, events: &Events) {
        let Some(view) = self.view() else { return };
        let _ = (|| -> windows::core::Result<()> { unsafe {
            let find = view.cast::<ICoreWebView2_28>()?.Find()?;
            let known = self.shared.find.borrow().is_some();
            if known && text.is_empty() { return if forward { find.FindNext() } else { find.FindPrevious() }; }
            let env = view.cast::<ICoreWebView2_2>()?.Environment()?.cast::<ICoreWebView2Environment15>()?;
            let options = env.CreateFindOptions()?;
            options.SetFindTerm(&HSTRING::from(text))?;
            options.SetSuppressDefaultFindDialog(true)?;
            options.SetShouldHighlightAllMatches(true)?;
            if !known {
                let (id, events) = (self.shared.id, events.clone());
                let report = move |f: &ICoreWebView2Find| {
                    let (mut current, mut total) = (0, 0);
                    let _ = f.ActiveMatchIndex(&mut current);
                    let _ = f.MatchCount(&mut total);
                    events.push(id, Event::Found { current, total });
                };
                let report = Rc::new(report);
                let (r1, r2, mut token) = (report.clone(), report, 0);
                find.add_MatchCountChanged(&FindMatchCountChangedEventHandler::create(Box::new(move |f, _| { if let Some(f) = f { r1(&f); } Ok(()) })), &mut token)?;
                find.add_ActiveMatchIndexChanged(&FindActiveMatchIndexChangedEventHandler::create(Box::new(move |f, _| { if let Some(f) = f { r2(&f); } Ok(()) })), &mut token)?;
                *self.shared.find.borrow_mut() = Some(find.clone());
            }
            find.Start(&options, &FindStartCompletedHandler::create(Box::new(|_| Ok(()))))
        } })();
    }
    pub fn stop_find(&self) { if let Some(f) = self.shared.find.borrow_mut().take() { unsafe { let _ = f.Stop(); } } }
}

/// [has unsent text, scroll position]. Search boxes don't count as unsent text.
const SLEEP_CHECK: &str = r#"(() => {
  const search = (el) => el.type === 'search' || /search|combobox/.test(el.getAttribute('role') || '') || /^(q|query|search|s|p)$/i.test(el.name || '') || !!el.closest('[role=search]');
  const typed = !!window.__linkTyped && [...document.querySelectorAll('textarea, input, [contenteditable=""], [contenteditable=true], [contenteditable=plaintext-only]')].some((el) => {
    if (el.type === 'file') return el.files.length > 0;
    if (el.tagName === 'INPUT' && !/^(text|email|tel|url|number|password|date|datetime-local|month|time|week)$/.test(el.type)) return false;
    return !search(el) && !el.disabled && !el.readOnly && (el.value ?? el.innerText).trim() !== '';
  });
  return [typed, scrollY];
})()"#;

/// Runs in every page before its own scripts. Tells Link about middle-clicked links and notices typing.
const PAGE_SCRIPT: &str = r#"(() => {
  const post = window.chrome?.webview?.postMessage?.bind(window.chrome.webview);
  addEventListener('auxclick', (e) => { if (e.isTrusted && e.button === 1) post?.('middle'); }, true);
  addEventListener('mousedown', (e) => { if (e.isTrusted && (e.button === 3 || e.button === 4)) { e.preventDefault(); } }, true);
  let typed = false;
  addEventListener('keydown', (e) => { if (e.isTrusted && e.key.length === 1) typed = true; }, true);
  addEventListener('paste', (e) => { if (e.isTrusted) typed = true; }, true);
  Object.defineProperty(window, '__linkTyped', { get: () => typed, enumerable: false });
})()"#;

/// In pages Link loads by itself: videos stay paused at the start until you see the page, then the ones it wanted to play go on.
const ALONE_SCRIPT: &str = r#"(() => {
  let seen = false, hid = false;
  const held = new Set();
  const see = () => { if (seen) return; seen = true; for (const m of held) m.play().catch(() => {}); held.clear(); };
  Object.defineProperty(window, '__linkSeen', { set: see, enumerable: false });
  document.addEventListener('visibilitychange', () => { if (document.hidden) hid = true; else if (hid) see(); });
  addEventListener('play', (e) => { const m = e.target; if (!seen && m instanceof HTMLMediaElement) { held.add(m); m.pause(); } }, true);
})()"#;

fn profile(v: &ICoreWebView2) -> windows::core::Result<ICoreWebView2Profile> { unsafe { v.cast::<ICoreWebView2_13>()?.Profile() } }
fn text(read: impl FnOnce(*mut PWSTR) -> windows::core::Result<()>) -> String {
    let mut p = PWSTR::null();
    if read(&mut p).is_err() || p.is_null() { return String::new(); }
    CoTaskMemPWSTR::from(p).to_string()
}
fn flag(read: impl FnOnce(*mut BOOL) -> windows::core::Result<()>) -> bool {
    let mut b = BOOL(0);
    read(&mut b).is_ok() && b.as_bool()
}
fn no_hash(url: &str) -> &str { url.split('#').next().unwrap_or(url) }
fn number(read: impl FnOnce(*mut u64) -> windows::core::Result<()>) -> u64 { let mut n = 0; let _ = read(&mut n); n }
fn held(key: windows::Win32::UI::Input::KeyboardAndMouse::VIRTUAL_KEY) -> bool { unsafe { GetKeyState(key.0 as i32) < 0 } }

fn create(env: &ICoreWebView2Environment, shared: Rc<Shared>, events: Events, blocker: Rc<Blocker>, dark: bool, downloads: Rc<RefCell<PathBuf>>, cap: Option<Arc<Cap>>) -> windows::core::Result<()> {
    if shared.closed.get() { return Ok(()); }
    let env10: ICoreWebView2Environment10 = env.cast()?;
    let env2 = env.clone();
    let host = shared.host;
    unsafe {
        let options = env10.CreateCoreWebView2ControllerOptions()?;
        options.SetIsInPrivateModeEnabled(shared.private)?;
        let done = CreateCoreWebView2ControllerCompletedHandler::create(Box::new(move |result, controller| {
            let made = result.and_then(|_| controller.ok_or_else(|| E_POINTER.into()));
            let controller = match made { Ok(c) => c, Err(e) => { events.push(shared.id, Event::Failed(e.message())); return Ok(()); } };
            if shared.closed.get() { let _ = controller.Close(); return Ok(()); }
            if let Err(e) = connect(&env2, &controller, &shared, &events, &blocker, dark, &downloads, cap.as_deref()) { events.push(shared.id, Event::Failed(e.message())); }
            Ok(())
        }));
        env10.CreateCoreWebView2ControllerWithOptions(host, &options, &done)
    }
}

/// Goes to an address. Links are followed from their page, so the site sees where you came from as usual, unless the link asks not to tell.
unsafe fn follow(v: &ICoreWebView2, s: &Shared, to: &str, from_page: bool) { unsafe {
    if !from_page { s.own.set(true); let _ = v.Navigate(&HSTRING::from(to)); return; }
    let script = format!("((to, was) => {{ const l = [...document.links].find((l) => l.href === to || l.href === was); if (l && (l.relList.contains('noreferrer') || l.referrerPolicy)) {{ const a = document.createElement('a'); a.href = to; a.rel = l.rel; a.referrerPolicy = l.referrerPolicy; a.click(); }} else location.assign(to); }})({0}, {0}.replace(/^https:/, 'http:'))", serde_json::to_string(to).unwrap_or_default());
    let _ = v.ExecuteScript(&HSTRING::from(script), None);
} }

/// A script of the ad blocker, and the engine's name for it once it's in place.
struct SiteScript { host: String, version: u32, key: String }
/// Puts a site's script in place for every page of that site from now on, then does `then`.
unsafe fn add_script(v: &ICoreWebView2, s: &Rc<Shared>, host: String, version: u32, text: String, then: impl FnOnce() + 'static) -> windows::core::Result<()> { unsafe {
    let (v2, s2, mine) = (v.clone(), s.clone(), host.clone());
    v.AddScriptToExecuteOnDocumentCreated(&HSTRING::from(&text), &AddScriptToExecuteOnDocumentCreatedCompletedHandler::create(Box::new(move |_, key| {
        let left = match s2.scripts.borrow_mut().iter_mut().find(|x| x.host == mine && x.version == version && x.key.is_empty()) { Some(x) => { x.key = key; None } None => Some(key) };
        if let Some(key) = left { let _ = v2.RemoveScriptToExecuteOnDocumentCreated(&HSTRING::from(key)); }
        then();
        Ok(())
    })))?;
    let mut all = s.scripts.borrow_mut();
    let old = all.iter().position(|x| x.host == host).or((all.len() >= 12).then_some(0));
    if let Some(i) = old { let x = all.remove(i); if !x.key.is_empty() { let _ = v.RemoveScriptToExecuteOnDocumentCreated(&HSTRING::from(x.key)); } }
    all.push(SiteScript { host, version, key: String::new() });
    Ok(())
} }

/// Settings and event handlers of a new page. With `cap`, the page is asked to be light.
#[allow(clippy::too_many_arguments)]
unsafe fn connect(env: &ICoreWebView2Environment, controller: &ICoreWebView2Controller, shared: &Rc<Shared>, events: &Events, blocker: &Rc<Blocker>, dark: bool, downloads: &Rc<RefCell<PathBuf>>, cap: Option<&Cap>) -> windows::core::Result<()> { unsafe {
    let view = controller.CoreWebView2()?;
    let id = shared.id;
    let mut token = 0i64;
    let low = cap.is_some();
    #[cfg(feature = "testing")]
    if let Ok(js) = std::env::var("LINK_EARLY") { view.AddScriptToExecuteOnDocumentCreated(&HSTRING::from(js), &AddScriptToExecuteOnDocumentCreatedCompletedHandler::create(Box::new(|_, _| Ok(()))))?; }
    if let Some(cap) = cap {
        let mut pid = 0;
        if view.BrowserProcessId(&mut pid).is_ok() { cap.adopt(pid); }
    }
    view.AddScriptToExecuteOnDocumentCreated(&HSTRING::from(if low { crate::light::SCRIPT } else { crate::light::SMOOTH }), &AddScriptToExecuteOnDocumentCreatedCompletedHandler::create(Box::new(|_, _| Ok(()))))?;

    let settings = view.Settings()?;
    settings.SetIsStatusBarEnabled(false)?;
    settings.SetIsZoomControlEnabled(true)?;
    if let Ok(s) = settings.cast::<ICoreWebView2Settings3>() { s.SetAreBrowserAcceleratorKeysEnabled(false)?; }
    // Link has its own password manager, and saves nothing you type unless you ask it to.
    if let Ok(s) = settings.cast::<ICoreWebView2Settings4>() { s.SetIsPasswordAutosaveEnabled(false)?; s.SetIsGeneralAutofillEnabled(false)?; }
    if let Ok(s) = settings.cast::<ICoreWebView2Settings6>() { s.SetIsSwipeNavigationEnabled(false)?; }
    // Microsoft's address checking would send the pages you visit to Microsoft.
    if let Ok(s) = settings.cast::<ICoreWebView2Settings8>() { s.SetIsReputationCheckingRequired(false)?; }
    if let Ok(v) = view.cast::<ICoreWebView2_13>() {
        let profile = v.Profile()?;
        profile.SetPreferredColorScheme(if dark { COREWEBVIEW2_PREFERRED_COLOR_SCHEME_DARK } else { COREWEBVIEW2_PREFERRED_COLOR_SCHEME_LIGHT })?;
    }
    if let Ok(c) = controller.cast::<ICoreWebView2Controller2>() {
        // Dark until something loads, so there's no white flash. Pages without a background are white.
        let shade = |v: u8| COREWEBVIEW2_COLOR { A: 255, R: v, G: v, B: v };
        c.SetDefaultBackgroundColor(shade(if dark { 0x1e } else { 0xff }))?;
        view.add_ContentLoading(&ContentLoadingEventHandler::create(Box::new(move |_, _| c.SetDefaultBackgroundColor(shade(0xff)))), &mut token)?;
    }

    // ---- what the tab shows ----
    let e = events.clone();
    view.add_DocumentTitleChanged(&DocumentTitleChangedEventHandler::create(Box::new(move |v, _| {
        if let Some(v) = v { e.push(id, Event::Title(text(|p| v.DocumentTitle(p)))); }
        Ok(())
    })), &mut token)?;
    let (e, s) = (events.clone(), shared.clone());
    view.add_SourceChanged(&SourceChangedEventHandler::create(Box::new(move |v, _| {
        if let Some(v) = v { let url = text(|p| v.Source(p)); *s.url.borrow_mut() = url.clone(); e.push(id, Event::Url(url)); }
        Ok(())
    })), &mut token)?;
    let e = events.clone();
    view.add_HistoryChanged(&HistoryChangedEventHandler::create(Box::new(move |v, _| {
        if let Some(v) = v { e.push(id, Event::History { back: flag(|p| v.CanGoBack(p)), forward: flag(|p| v.CanGoForward(p)) }); }
        Ok(())
    })), &mut token)?;
    let (e, s, b) = (events.clone(), shared.clone(), blocker.clone());
    view.add_NavigationStarting(&NavigationStartingEventHandler::create(Box::new(move |v, args| {
        let (Some(v), Some(args)) = (v, args) else { return Ok(()) };
        let url = text(|p| args.Uri(p));
        // Cancelling alone comes too late: the request is on its way by then. So it's also answered here.
        let stop = || -> windows::core::Result<()> { args.SetCancel(true)?; s.replaced.set(number(|p| args.NavigationId(p))); *s.unsent.borrow_mut() = Some(no_hash(&url).to_owned()); Ok(()) };
        *s.unsent.borrow_mut() = None;
        let mut kind = COREWEBVIEW2_NAVIGATION_KIND::default();
        let _ = args.cast::<ICoreWebView2NavigationStartingEventArgs3>().and_then(|a| a.NavigationKind(&mut kind));
        // Followed from a page, as opposed to opened by Link or sent on by another site.
        let from_page = !s.own.replace(false) && kind == COREWEBVIEW2_NAVIGATION_KIND_NEW_DOCUMENT && !flag(|p| args.IsRedirected(p));
        if let Some(better) = b.upgrade(&url) { stop()?; follow(&v, &s, &better, from_page); return Ok(()); }
        s.blocked.set(0);
        s.players.borrow_mut().clear();
        *s.url.borrow_mut() = url.clone();
        e.push(id, Event::Blocked(0));
        e.push(id, Event::Loading(true));
        // The ad blocker's scripts for this site have to be in place before the page's own.
        // The engine only takes new ones while no page is on its way. So the first time you visit a
        // site that needs one, the page is stopped before anything is sent, and started again after.
        let turn = s.turn.get() + 1;
        s.turn.set(turn);
        *s.late.borrow_mut() = None;
        let stopped_before = s.stopped.replace(false);
        let (host, version) = (block::host(&url), b.version.get());
        if s.scripts.borrow().iter().any(|x| x.host == host && x.version == version && !x.key.is_empty()) { return Ok(()); }
        let Some(script) = b.page_script(&url) else { return Ok(()) };
        let headers = args.RequestHeaders()?;
        let has = |name: PCWSTR| flag(|p| headers.Contains(name, p));
        let is_back = kind == COREWEBVIEW2_NAVIGATION_KIND_BACK_OR_FORWARD;
        // Not for forms that were sent, or they'd arrive empty.
        if !script.early || stopped_before || is_back || s.is_window || has(w!("Content-Type")) || has(w!("Origin")) {
            *s.late.borrow_mut() = Some(script.text.clone());
            return add_script(&v, &s, host, version, script.text, || ());
        }
        let (v2, s2, to) = (v.clone(), s.clone(), url.clone());
        add_script(&v, &s, host, version, script.text, move || {
            if s2.turn.get() != turn { return; }
            s2.stopped.set(true);
            follow(&v2, &s2, &to, from_page);
        })?;
        stop()
    })), &mut token)?;
    let s = shared.clone();
    view.add_ContentLoading(&ContentLoadingEventHandler::create(Box::new(move |v, _| {
        if let (Some(v), Some(script)) = (v, s.late.borrow_mut().take()) { v.ExecuteScript(&HSTRING::from(script), None)?; }
        Ok(())
    })), &mut token)?;
    let (e, s) = (events.clone(), shared.clone());
    view.add_NavigationCompleted(&NavigationCompletedEventHandler::create(Box::new(move |v, args| {
        if let Some(a) = &args { let n = number(|p| a.NavigationId(p)); if n != 0 && n == s.replaced.get() { return Ok(()); } }
        let ok = args.map(|a| flag(|p| a.IsSuccess(p))).unwrap_or(false);
        let y = s.scroll.replace(0.0);
        if let (true, Some(v)) = (y > 0.0, v) {
            let _ = v.ExecuteScript(&HSTRING::from(format!("scrollTo(0,{y})")), None);
        }
        e.push(id, Event::Loading(false));
        e.push(id, Event::Loaded(ok));
        Ok(())
    })), &mut token)?;
    if let Ok(v15) = view.cast::<ICoreWebView2_15>() {
        let e = events.clone();
        v15.add_FaviconChanged(&FaviconChangedEventHandler::create(Box::new(move |v, _| {
            let Some(v) = v.and_then(|v| v.cast::<ICoreWebView2_15>().ok()) else { return Ok(()) };
            let e = e.clone();
            v.GetFavicon(COREWEBVIEW2_FAVICON_IMAGE_FORMAT_PNG, &GetFaviconCompletedHandler::create(Box::new(move |_, stream| {
                let bytes = stream.map(|s| read_all(&s)).unwrap_or_default();
                e.push(id, Event::Favicon(bytes));
                Ok(())
            })))
        })), &mut token)?;
    }
    if let Ok(v8) = view.cast::<ICoreWebView2_8>() {
        let e = events.clone();
        v8.add_IsDocumentPlayingAudioChanged(&IsDocumentPlayingAudioChangedEventHandler::create(Box::new(move |v, _| {
            if let Some(v) = v.and_then(|v| v.cast::<ICoreWebView2_8>().ok()) { e.push(id, Event::Audible(flag(|p| v.IsDocumentPlayingAudio(p)))); }
            Ok(())
        })), &mut token)?;
    }
    if let Ok(v12) = view.cast::<ICoreWebView2_12>() {
        let e = events.clone();
        v12.add_StatusBarTextChanged(&StatusBarTextChangedEventHandler::create(Box::new(move |v, _| {
            if let Some(v) = v.and_then(|v| v.cast::<ICoreWebView2_12>().ok()) { e.push(id, Event::Hover(text(|p| v.StatusBarText(p)))); }
            Ok(())
        })), &mut token)?;
    }
    let e = events.clone();
    view.add_ContainsFullScreenElementChanged(&ContainsFullScreenElementChangedEventHandler::create(Box::new(move |v, _| {
        if let Some(v) = v { e.push(id, Event::Fullscreen(flag(|p| v.ContainsFullScreenElement(p)))); }
        Ok(())
    })), &mut token)?;
    let e = events.clone();
    view.add_WindowCloseRequested(&WindowCloseRequestedEventHandler::create(Box::new(move |_, _| { e.push(id, Event::Close); Ok(()) })), &mut token)?;
    let e = events.clone();
    view.add_ProcessFailed(&ProcessFailedEventHandler::create(Box::new(move |_, args| {
        let mut kind = COREWEBVIEW2_PROCESS_FAILED_KIND::default();
        if let Some(a) = args { a.ProcessFailedKind(&mut kind)?; }
        if kind == COREWEBVIEW2_PROCESS_FAILED_KIND_BROWSER_PROCESS_EXITED || kind == COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_EXITED { e.push(id, Event::Crashed); }
        Ok(())
    })), &mut token)?;

    let e = events.clone();
    view.add_PermissionRequested(&PermissionRequestedEventHandler::create(Box::new(move |_, args| {
        let Some(args) = args else { return Ok(()) };
        let mut kind = COREWEBVIEW2_PERMISSION_KIND::default();
        args.PermissionKind(&mut kind)?;
        // Link remembers the answers itself, so there's one place to look.
        if let Ok(a) = args.cast::<ICoreWebView2PermissionRequestedEventArgs3>() { a.SetSavesInProfile(false)?; }
        let what = match kind {
            COREWEBVIEW2_PERMISSION_KIND_MICROPHONE => Need::Microphone,
            COREWEBVIEW2_PERMISSION_KIND_CAMERA => Need::Camera,
            COREWEBVIEW2_PERMISSION_KIND_GEOLOCATION => Need::Location,
            COREWEBVIEW2_PERMISSION_KIND_NOTIFICATIONS => Need::Notifications,
            COREWEBVIEW2_PERMISSION_KIND_OTHER_SENSORS => Need::Sensors,
            COREWEBVIEW2_PERMISSION_KIND_CLIPBOARD_READ => Need::Clipboard,
            COREWEBVIEW2_PERMISSION_KIND_MULTIPLE_AUTOMATIC_DOWNLOADS => Need::ManyDownloads,
            COREWEBVIEW2_PERMISSION_KIND_FILE_READ_WRITE => Need::Files,
            COREWEBVIEW2_PERMISSION_KIND_LOCAL_FONTS => Need::Fonts,
            COREWEBVIEW2_PERMISSION_KIND(11) => Need::Midi,
            COREWEBVIEW2_PERMISSION_KIND_WINDOW_MANAGEMENT => return args.SetState(COREWEBVIEW2_PERMISSION_STATE_ALLOW),
            COREWEBVIEW2_PERMISSION_KIND_AUTOPLAY => return Ok(()),
            _ => Need::Other,
        };
        let site = url::Url::parse(&text(|p| args.Uri(p))).map(|u| u.origin().ascii_serialization()).unwrap_or_default();
        e.push(id, Event::Permission(Ask { site, what, wait: Some(args.GetDeferral()?), args }));
        Ok(())
    })), &mut token)?;

    // ---- keyboard and focus ----
    let e = events.clone();
    controller.add_GotFocus(&FocusChangedEventHandler::create(Box::new(move |_, _| { e.push(id, Event::Focused); Ok(()) })), &mut token)?;
    let (e, escape) = (events.clone(), shared.escape.clone());
    controller.add_AcceleratorKeyPressed(&AcceleratorKeyPressedEventHandler::create(Box::new(move |_, args| {
        let Some(args) = args else { return Ok(()) };
        let mut kind = COREWEBVIEW2_KEY_EVENT_KIND::default();
        args.KeyEventKind(&mut kind)?;
        if kind != COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN && kind != COREWEBVIEW2_KEY_EVENT_KIND_SYSTEM_KEY_DOWN { return Ok(()); }
        let mut key = 0u32;
        args.VirtualKey(&mut key)?;
        let action = if key == 0x1b && escape.get() { Some(Action::Escape) } else { shortcuts::from_vk(key, held(VK_CONTROL), held(VK_SHIFT), held(VK_MENU)) };
        if let Some(action) = action {
            args.SetHandled(true)?;
            e.push(id, Event::Action(action));
        }
        Ok(())
    })), &mut token)?;

    // ---- links that open somewhere else ----
    let (s, b) = (shared.clone(), blocker.clone());
    view.add_WebMessageReceived(&WebMessageReceivedEventHandler::create(Box::new(move |v, args| {
        let (Some(v), Some(a)) = (v, args) else { return Ok(()) };
        let message = text(|p| a.TryGetWebMessageAsString(p));
        if message == "middle" { *s.middle.borrow_mut() = Some(std::time::Instant::now()); }
        else if low && let Some(player) = message.strip_prefix("player:") {
            if crate::light::is_player(player) && !s.players.borrow().iter().any(|p| p == player) { s.players.borrow_mut().push(player.to_owned()); v.ExecuteScript(&HSTRING::from(crate::light::show(player)), None)?; }
        }
        else if let Some(names) = message.strip_prefix("names:") && let Some(script) = b.hide_more(&text(|p| a.Source(p)), names) { v.ExecuteScript(&HSTRING::from(script), None)?; }
        Ok(())
    })), &mut token)?;
    let (e, s) = (events.clone(), shared.clone());
    view.add_NewWindowRequested(&NewWindowRequestedEventHandler::create(Box::new(move |_, args| {
        let Some(args) = args else { return Ok(()) };
        let url = text(|p| args.Uri(p));
        if !flag(|p| args.IsUserInitiated(p)) { args.SetHandled(true)?; e.push(id, Event::PopupBlocked(url)); return Ok(()); }
        let middle = s.middle.borrow_mut().take().is_some_and(|t| t.elapsed().as_millis() < 1500);
        let is_window = args.WindowFeatures().is_ok_and(|f| flag(|p| f.HasSize(p)));
        let opener = Opener { is_window, wait: Some(args.GetDeferral()?), args };
        e.push(id, Event::NewTab { url, background: middle || (held(VK_CONTROL) && !held(VK_SHIFT)), opener });
        Ok(())
    })), &mut token)?;
    if let Ok(v11) = view.cast::<ICoreWebView2_11>() {
        let e = events.clone();
        v11.add_ContextMenuRequested(&ContextMenuRequestedEventHandler::create(Box::new(move |_, args| {
            let Some(args) = args else { return Ok(()) };
            let (target, list) = (args.ContextMenuTarget()?, args.MenuItems()?);
            let (mut at, mut n, mut kind) = (windows::Win32::Foundation::POINT::default(), 0, COREWEBVIEW2_CONTEXT_MENU_TARGET_KIND::default());
            args.Location(&mut at)?;
            list.Count(&mut n)?;
            target.Kind(&mut kind)?;
            let items = (0..n).filter_map(|i| {
                let m = list.GetValueAtIndex(i).ok()?;
                let mut id = 0;
                m.CommandId(&mut id).ok()?;
                Some(MenuItem { id, name: text(|p| m.Name(p)), label: text(|p| m.Label(p)).replace('&', ""), enabled: flag(|p| m.IsEnabled(p)) })
            }).collect();
            args.SetHandled(true)?;
            e.push(id, Event::Menu(PageMenu {
                at: [at.x, at.y], items, link: if flag(|p| target.HasLinkUri(p)) { text(|p| target.LinkUri(p)) } else { String::new() },
                image: if kind == COREWEBVIEW2_CONTEXT_MENU_TARGET_KIND_IMAGE { text(|p| target.SourceUri(p)) } else { String::new() },
                media: kind == COREWEBVIEW2_CONTEXT_MENU_TARGET_KIND_VIDEO || kind == COREWEBVIEW2_CONTEXT_MENU_TARGET_KIND_AUDIO,
                selection: if flag(|p| target.HasSelection(p)) { text(|p| target.SelectionText(p)) } else { String::new() }, editable: flag(|p| target.IsEditable(p)),
                wait: Some(args.GetDeferral()?), args,
            }));
            Ok(())
        })), &mut token)?;
    }

    // ---- ads, trackers and downloads ----
    view.AddWebResourceRequestedFilter(w!("*"), COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL)?;
    let (e, s, b, env2) = (events.clone(), shared.clone(), blocker.clone(), env.clone());
    view.add_WebResourceRequested(&WebResourceRequestedEventHandler::create(Box::new(move |_, args| {
        let Some(args) = args else { return Ok(()) };
        let mut kind = COREWEBVIEW2_WEB_RESOURCE_CONTEXT::default();
        args.ResourceContext(&mut kind)?;
        let request = args.Request()?;
        let url = text(|p| request.Uri(p));
        if kind == COREWEBVIEW2_WEB_RESOURCE_CONTEXT_DOCUMENT && s.unsent.borrow_mut().take_if(|u| *u == no_hash(&url)).is_some() {
            return args.SetResponse(&env2.CreateWebResourceResponse(None, 204, w!("No Content"), w!(""))?);
        }
        let verdict = b.check(&url, &s.url.borrow(), kind_name(kind));

        if low && kind == COREWEBVIEW2_WEB_RESOURCE_CONTEXT_DOCUMENT && url != *s.url.borrow() && crate::light::is_player(&url) && !s.players.borrow().contains(&url) {
            let page = windows::Win32::UI::Shell::SHCreateMemStream(Some(crate::light::placeholder(&url).as_bytes()));
            return args.SetResponse(&env2.CreateWebResourceResponse(page.as_ref(), 200, w!("OK"), w!("Content-Type: text/html; charset=utf-8"))?);
        }
        if let Some(answer) = verdict {
            let (code, reason, headers, body) = match &answer {
                Some((mime, body)) => (200, w!("OK"), format!("Content-Type: {mime}\nAccess-Control-Allow-Origin: *"), Some(body)),
                None => (403, w!("Blocked by Link"), String::new(), None),
            };
            let stream = body.and_then(|b| windows::Win32::UI::Shell::SHCreateMemStream(Some(b)));
            let response = env2.CreateWebResourceResponse(stream.as_ref(), code, reason, &HSTRING::from(headers))?;
            args.SetResponse(&response)?;
            s.blocked.set(s.blocked.get() + 1);
            e.push(id, Event::Blocked(s.blocked.get()));
        } else {
            let headers = request.Headers()?;
            if b.gpc.get() { let _ = headers.SetHeader(w!("Sec-GPC"), w!("1")); }
        }
        Ok(())
    })), &mut token)?;
    if let Ok(v4) = view.cast::<ICoreWebView2_4>() {
        let (e, dir) = (events.clone(), downloads.clone());
        v4.add_DownloadStarting(&DownloadStartingEventHandler::create(Box::new(move |_, args| {
            let Some(args) = args else { return Ok(()) };
            args.SetHandled(true)?;
            let suggested = PathBuf::from(text(|p| args.ResultFilePath(p)));
            let path = free_name(&dir.borrow(), suggested.file_name().and_then(|n| n.to_str()).unwrap_or("download"));
            args.SetResultFilePath(&HSTRING::from(path.as_path()))?;
            track(id, args.DownloadOperation()?, path, &e)
        })), &mut token)?;
    }

    *shared.live.borrow_mut() = Some(Live { controller: controller.clone(), view: view.clone() });
    let mut rect = RECT::default();
    GetClientRect(shared.host, &mut rect)?;
    controller.SetBounds(rect)?;
    controller.SetIsVisible(shared.visible.get() || shared.rehearsing.get())?;
    events.push(id, Event::Ready);
    let jobs = std::mem::take(&mut *shared.ready.borrow_mut());
    jobs.into_iter().for_each(|job| job(&view));
    if shared.alone.get() {
        if let Ok(v) = view.cast::<ICoreWebView2_8>() { v.SetIsMuted(true)?; }
        let (v, s) = (view.clone(), shared.clone());
        view.AddScriptToExecuteOnDocumentCreated(&HSTRING::from(ALONE_SCRIPT), &AddScriptToExecuteOnDocumentCreatedCompletedHandler::create(Box::new(move |_, key| {
            if s.alone.get() { *s.alone_script.borrow_mut() = key; } else { let _ = v.RemoveScriptToExecuteOnDocumentCreated(&HSTRING::from(key)); }
            Ok(())
        })))?;
    }
    // The first page waits until Link's own scripts are in place. A quick one would be there before them.
    let (v, s, b, e) = (view.clone(), shared.clone(), blocker.clone(), events.clone());
    view.AddScriptToExecuteOnDocumentCreated(&HSTRING::from(PAGE_SCRIPT), &AddScriptToExecuteOnDocumentCreatedCompletedHandler::create(Box::new(move |_, _| {
        if !s.closed.get() && let Err(why) = first_page(&v, &s, &b) { e.push(id, Event::Failed(why.message())); }
        Ok(())
    })))
} }

unsafe fn first_page(view: &ICoreWebView2, shared: &Rc<Shared>, blocker: &Rc<Blocker>) -> windows::core::Result<()> { unsafe {
    shared.started.set(true);
    let (wanted, opener) = (shared.wanted.borrow_mut().take(), shared.opener.borrow_mut().take());
    if let Some(o) = opener {
        let url = shared.url.borrow().clone();
        match blocker.page_script(&url).filter(|s| s.early) {
            Some(script) => { let v = view.clone(); add_script(view, shared, block::host(&url), blocker.version.get(), script.text, move || o.connect(&v))?; }
            None => o.connect(view),
        }
    } else if let Some(url) = wanted { shared.own.set(true); view.Navigate(&HSTRING::from(url))?; }
    Ok(())
} }

fn track(tab: TabId, op: ICoreWebView2DownloadOperation, path: PathBuf, events: &Events) -> windows::core::Result<()> {
    thread_local!(static NEXT: Cell<u64> = const { Cell::new(1) });
    let id = NEXT.with(|n| n.replace(n.get() + 1));
    let (events, seen) = (events.clone(), Cell::new(std::time::Instant::now()));
    let report = Rc::new(move |op: &ICoreWebView2DownloadOperation, always: bool| unsafe {
        if !always && seen.get().elapsed().as_millis() < 200 { return; }
        seen.set(std::time::Instant::now());
        let (mut received, mut total, mut state) = (0, 0, COREWEBVIEW2_DOWNLOAD_STATE::default());
        let _ = op.BytesReceived(&mut received);
        let _ = op.TotalBytesToReceive(&mut total);
        let _ = op.State(&mut state);
        let state = match state { COREWEBVIEW2_DOWNLOAD_STATE_COMPLETED => DownloadState::Done, COREWEBVIEW2_DOWNLOAD_STATE_INTERRUPTED => DownloadState::Failed, _ => DownloadState::Running };
        let stop = (state == DownloadState::Running).then(|| { let op = op.clone(); Stop(Rc::new(move || { let _ = op.Cancel(); })) });
        events.push(tab, Event::Download(Download { id, path: path.clone(), received, total, state, stop }));
    });
    let (r1, r2, mut token) = (report.clone(), report.clone(), 0);
    unsafe {
        op.add_BytesReceivedChanged(&BytesReceivedChangedEventHandler::create(Box::new(move |op, _| { if let Some(op) = op { r1(&op, false); } Ok(()) })), &mut token)?;
        op.add_StateChanged(&StateChangedEventHandler::create(Box::new(move |op, _| { if let Some(op) = op { r2(&op, true); } Ok(()) })), &mut token)?;
    }
    report(&op, true);
    Ok(())
}

/// "file.zip", or "file (1).zip" if that exists already.
fn free_name(dir: &Path, name: &str) -> PathBuf {
    let first = dir.join(name);
    let (stem, ext) = (first.file_stem().and_then(|s| s.to_str()).unwrap_or("download").to_owned(), first.extension().and_then(|s| s.to_str()).map(|e| format!(".{e}")).unwrap_or_default());
    std::iter::once(first).chain((1..).map(|i| dir.join(format!("{stem} ({i}){ext}")))).find(|p| !p.exists()).unwrap()
}

fn read_all(stream: &IStream) -> Vec<u8> {
    let (mut all, mut buf) = (vec![], [0u8; 8192]);
    loop {
        let mut n = 0;
        let result = unsafe { stream.Read(buf.as_mut_ptr().cast(), buf.len() as u32, Some(&mut n)) };
        if n == 0 || result.is_err() { return all; }
        all.extend_from_slice(&buf[..n as usize]);
    }
}

fn kind_name(kind: COREWEBVIEW2_WEB_RESOURCE_CONTEXT) -> &'static str {
    match kind {
        COREWEBVIEW2_WEB_RESOURCE_CONTEXT_DOCUMENT => "document",
        COREWEBVIEW2_WEB_RESOURCE_CONTEXT_STYLESHEET => "stylesheet",
        COREWEBVIEW2_WEB_RESOURCE_CONTEXT_IMAGE => "image",
        COREWEBVIEW2_WEB_RESOURCE_CONTEXT_MEDIA => "media",
        COREWEBVIEW2_WEB_RESOURCE_CONTEXT_FONT => "font",
        COREWEBVIEW2_WEB_RESOURCE_CONTEXT_SCRIPT => "script",
        COREWEBVIEW2_WEB_RESOURCE_CONTEXT_XML_HTTP_REQUEST | COREWEBVIEW2_WEB_RESOURCE_CONTEXT_FETCH => "xmlhttprequest",
        COREWEBVIEW2_WEB_RESOURCE_CONTEXT_WEBSOCKET => "websocket",
        COREWEBVIEW2_WEB_RESOURCE_CONTEXT_PING => "ping",
        _ => "other",
    }
}

const HOST_CLASS: PCWSTR = w!("LinkPage");
fn register_host_class() {
    unsafe extern "system" fn proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT { unsafe { DefWindowProcW(h, m, w, l) } }
    unsafe {
        let class = WNDCLASSW {
            lpfnWndProc: Some(proc),
            hInstance: GetModuleHandleW(None).unwrap_or_default().into(),
            lpszClassName: HOST_CLASS,
            hbrBackground: HBRUSH(CreateSolidBrush(windows::Win32::Foundation::COLORREF(0x1e1e1e)).0),
            ..Default::default()
        };
        RegisterClassW(&class);
    }
}
