//! Link Protect: blocks ads and trackers, and asks sites for their secure (https) version.
use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::time::{Duration, SystemTime};

use adblock::lists::{FilterSet, ParseOptions};
use adblock::request::Request;
use adblock::resources::Resource;
use adblock::Engine;
use base64::Engine as _;

use crate::net;

const LISTS: &[(&str, &str)] = &[
    ("ads", "https://easylist.to/easylist/easylist.txt"),
    ("ads", "https://ublockorigin.github.io/uAssets/filters/filters.min.txt"),
    ("ads", "https://ublockorigin.github.io/uAssets/filters/quick-fixes.min.txt"),
    ("ads", "https://ublockorigin.github.io/uAssets/filters/unbreak.min.txt"),
    ("ads", "https://ublockorigin.github.io/uAssets/filters/badware.min.txt"),
    ("adsAndTracking", "https://easylist.to/easylist/easyprivacy.txt"),
    ("adsAndTracking", "https://ublockorigin.github.io/uAssets/filters/privacy.min.txt"),
    ("full", "https://ublockorigin.github.io/uAssets/thirdparties/easylist-cookies.txt"),
    ("full", "https://ublockorigin.github.io/uAssets/filters/annoyances-cookies.txt"),
    ("full", "https://ublockorigin.github.io/uAssets/filters/annoyances-others.txt"),
];
const RESOURCES: &str = "https://raw.githubusercontent.com/brave/adblock-resources/master/dist/resources.json";
const WEEK: Duration = Duration::from_secs(7 * 86400);

/// The compiled lists and the scripts they use, made on another thread.
type Built = (Vec<u8>, String);

pub struct Blocker {
    engine: RefCell<Option<Engine>>,
    building: RefCell<Option<Receiver<Result<Built, String>>>>,
    /// Lists from last time are on the disk and still to be read.
    saved: Cell<bool>,
    dir: PathBuf,
    pub enabled: Cell<bool>,
    /// Goes up when other lists are loaded.
    pub version: Cell<u32>,
    pub gpc: Cell<bool>,
    pub https_only: Cell<bool>,
    pub total: Cell<u64>,
    pub error: RefCell<Option<String>>,
    /// Sites you turned blocking off for.
    pub allowed: RefCell<HashSet<String>>,
    upgraded: RefCell<HashSet<String>>,
    insecure: RefCell<HashSet<String>>,
    /// The page last asked about in `hide_more`, and which general rules don't apply to it.
    except: RefCell<(String, Option<HashSet<String>>)>,
}

/// Tells Link which classes and ids a page uses, as they appear, so only the hiding rules it needs are looked up (there are over 10,000).
const COLLECT: &str = r"if (top === window) {
  const post = window.chrome?.webview?.postMessage?.bind(window.chrome.webview), seen = new Set(), found = [];
  let waiting = [], due = false;
  const note = (e) => {
    if (seen.size > 6000) return;
    if (e.id && typeof e.id === 'string' && !seen.has('#' + e.id)) { seen.add('#' + e.id); found.push('#' + e.id); }
    for (const c of e.classList || []) if (!seen.has('.' + c)) { seen.add('.' + c); found.push('.' + c); }
  };
  const look = () => {
    due = false;
    const roots = waiting; waiting = [];
    for (const r of roots) if (r.isConnected) { note(r); for (const e of r.querySelectorAll('[class],[id]')) note(e); }
    if (found.length) post?.('names:' + JSON.stringify(found.splice(0)));
  };
  new MutationObserver((all) => {
    for (const m of all) for (const n of m.addedNodes) if (n.nodeType === 1) waiting.push(n);
    if (!due && waiting.length) { due = true; setTimeout(look, 250); }
  }).observe(document, { childList: true, subtree: true });
}
";

/// `early` ones only work if they run before the page's own scripts.
pub struct PageScript { pub text: String, pub early: bool }

pub type Verdict = Option<Option<(String, Vec<u8>)>>;

impl Blocker {
    pub fn new(dir: PathBuf) -> Self {
        Self {
            engine: RefCell::new(None), building: RefCell::new(None), saved: Cell::new(false), dir, enabled: Cell::new(true), version: Cell::new(0), gpc: Cell::new(true), https_only: Cell::new(true),
            total: Cell::new(0), error: RefCell::new(None), allowed: Default::default(), upgraded: Default::default(), insecure: Default::default(), except: Default::default(),
        }
    }

    /// Loads the lists for `level`, from disk if they are less than a week old.
    pub fn load(&self, level: &str, ctx: egui::Context) {
        let (send, receive) = channel();
        *self.building.borrow_mut() = Some(receive);
        let (cache, scripts) = (self.dir.join(format!("filters-{level}.bin")), self.dir.join("filter-scripts.json"));
        let level = level.to_owned();
        self.saved.set(cache.exists() && scripts.exists());
        std::thread::spawn(move || {
            let fresh = cache.metadata().and_then(|m| m.modified()).ok().and_then(|t| SystemTime::now().duration_since(t).ok()).is_some_and(|age| age < WEEK);
            let saved = std::fs::read(&cache).ok().zip(std::fs::read_to_string(&scripts).ok());
            let had = saved.is_some();
            // Old lists are better than none while the new ones download.
            if let Some(built) = saved { let _ = send.send(Ok(built)); ctx.request_repaint(); if fresh { return; } }
            match build(&level) {
                Ok((list, js)) => { let _ = std::fs::write(&cache, &list); let _ = std::fs::write(&scripts, &js); let _ = send.send(Ok((list, js))); }
                Err(e) => if !had { let _ = send.send(Err(e)); }
            }
            ctx.request_repaint();
        });
    }
    /// The first pages after a start wait for the saved lists. That takes a few hundredths of a second.
    pub fn wait(&self) {
        if !self.enabled.get() || self.is_loaded() || !self.saved.replace(false) { return; }
        let got = self.building.borrow().as_ref().and_then(|r| r.recv_timeout(Duration::from_millis(1500)).ok());
        if let Some(result) = got { self.take(result); }
    }

    /// Picks up lists that finished loading. Called once per frame.
    pub fn poll(&self) {
        let done = self.building.borrow().as_ref().map(|r| r.try_recv());
        match done {
            Some(Ok(result)) => self.take(result),
            Some(Err(TryRecvError::Disconnected)) => *self.building.borrow_mut() = None,
            _ => {}
        }
    }
    fn take(&self, result: Result<Built, String>) {
        match result {
            Ok((list, scripts)) => {
                let mut engine = Engine::new_with_filter_set(FilterSet::new(false));
                if engine.deserialize(&list).is_ok() {
                    if let Ok(resources) = serde_json::from_str::<Vec<Resource>>(&scripts) { engine.use_resources(resources); }
                    *self.engine.borrow_mut() = Some(engine);
                    self.version.set(self.version.get() + 1);
                    *self.except.borrow_mut() = Default::default();
                    *self.error.borrow_mut() = None;
                }
            }
            Err(e) => *self.error.borrow_mut() = Some(e),
        }
    }
    pub fn is_loaded(&self) -> bool { self.engine.borrow().is_some() }

    fn is_on_for(&self, page: &str) -> bool { self.enabled.get() && !self.allowed.borrow().contains(&host(page)) }

    /// Whether to block a request; if so, possibly with something harmless to answer instead.
    pub fn check(&self, url: &str, page: &str, kind: &str) -> Verdict {
        if !url.starts_with("http") && !url.starts_with("ws") { return None; }
        if !self.is_on_for(page) { return None; }
        // The page itself always loads; what it embeds can be blocked.
        let kind = if kind != "document" { kind } else if url == page || !page.starts_with("http") { return None } else { "subdocument" };
        let engine = self.engine.borrow();
        let request = Request::new(url, page, kind, "GET").ok()?;
        let result = engine.as_ref()?.check_network_request(&request);
        if !result.should_block() { return None; }
        self.total.set(self.total.get() + 1);
        // "data:<type>;base64,<body>"
        Some(result.redirect.and_then(|r| {
            let (mime, body) = r.strip_prefix("data:")?.split_once(";base64,")?;
            Some((mime.to_owned(), base64::engine::general_purpose::STANDARD.decode(body).ok()?))
        }))
    }

    /// What the lists add to this site: a style that hides ads, and scripts that keep them from loading.
    pub fn page_script(&self, url: &str) -> Option<PageScript> {
        if !url.starts_with("http") || !self.is_on_for(url) { return None; }
        let engine = self.engine.borrow();
        let found = engine.as_ref()?.url_cosmetic_resources(url);
        let host = serde_json::to_string(&host(url)).ok()?;
        let mut out = format!("(() => {{ if (location.hostname !== {host}) return;\n");
        if !found.hide_selectors.is_empty() {
            // One rule each, so one selector the engine doesn't know can't undo the others.
            let css: String = found.hide_selectors.iter().map(|s| format!("{s}{{display:none!important}}\n")).collect();
            out += &format!("try {{ const s = new CSSStyleSheet(); s.replaceSync({}); document.adoptedStyleSheets.push(s); }} catch {{}}\n", serde_json::to_string(&css).ok()?);
        }
        if !found.generichide { out += COLLECT; }
        if !found.injected_script.is_empty() {
            out += "const scriptletGlobals = (() => { const own = ['has','get','set']; return new Proxy(new Map([['canDebug', false]]), { get(t, p) { return own.includes(p) ? Map.prototype[p].bind(t) : t.get(p); }, set(t, p, v) { if (!own.includes(p)) t.set(p, v); return true; } }); })();\nlet deAmpEnabled = false;\n";
            out += &found.injected_script;
        }
        #[cfg(feature = "testing")]
        let found = { let mut f = found; if let Ok(js) = std::env::var("LINK_PAGE_SCRIPT") && self::host(url).starts_with("127.0.0.") { out += &js; f.injected_script = js; } f };
        out += "\n})()";
        Some(PageScript { text: out, early: !found.injected_script.is_empty() })
    }

    /// `names` are classes and ids a page says it uses, as a JSON list of ".a" and "#b". Gives the script that hides those that are ads.
    pub fn hide_more(&self, page: &str, names: &str) -> Option<String> {
        if names.len() > 1 << 20 || !page.starts_with("http") || !self.is_on_for(page) { return None; }
        let names: Vec<String> = serde_json::from_str(names).ok()?;
        let engine = self.engine.borrow();
        let engine = engine.as_ref()?;
        let mut except = self.except.borrow_mut();
        if except.0 != page {
            let found = engine.url_cosmetic_resources(page);
            *except = (page.to_owned(), (!found.generichide).then_some(found.exceptions));
        }
        let hide = engine.hidden_class_id_selectors(names.iter().filter_map(|n| n.strip_prefix('.')), names.iter().filter_map(|n| n.strip_prefix('#')), except.1.as_ref()?);
        if hide.is_empty() { return None; }
        let css: String = hide.iter().map(|s| format!("{s}{{display:none!important}}\n")).collect();
        Some(format!("(() => {{ const s = new CSSStyleSheet(); s.replaceSync({}); document.adoptedStyleSheets.push(s); }})()", serde_json::to_string(&css).ok()?))
    }

    /// The https address to use instead, for sites that may have one.
    pub fn upgrade(&self, url: &str) -> Option<String> {
        if !self.https_only.get() { return None; }
        let rest = url.strip_prefix("http://")?;
        let host = host(url);
        let local = host == "localhost" || host.ends_with(".localhost") || host.ends_with(".local") || !host.contains('.') || host.starts_with('[') || host.chars().all(|c| c.is_ascii_digit() || c == '.');
        if local || url::Url::parse(url).ok()?.port().is_some() || self.insecure.borrow().contains(&host) { return None; }
        self.upgraded.borrow_mut().insert(host);
        Some(format!("https://{rest}"))
    }
    /// The page didn't load over https: gives the http address back if we were the ones who changed it.
    pub fn downgrade(&self, url: &str) -> Option<String> {
        let (host, rest) = (host(url), url.strip_prefix("https://")?);
        if !self.upgraded.borrow_mut().remove(&host) { return None; }
        self.insecure.borrow_mut().insert(host);
        Some(format!("http://{rest}"))
    }
}

fn build(level: &str) -> Result<Built, String> {
    let wanted = LISTS.iter().filter(|(l, _)| match level { "ads" => *l == "ads", "full" => true, _ => *l != "full" });
    let downloads: Vec<_> = wanted.map(|(_, url)| std::thread::spawn(move || net::get(url, Duration::from_secs(40)))).collect();
    let scripts = net::get(RESOURCES, Duration::from_secs(40))?;
    let mut set = FilterSet::new(false);
    let mut got = 0;
    for d in downloads {
        if let Ok(Ok(text)) = d.join() { set.add_filter_list(text, ParseOptions::default()); got += 1; }
    }
    if got < 3 { return Err("The filter lists could not be downloaded".into()); }
    Ok((Engine::new_with_filter_set(set).serialize(), scripts))
}

pub fn host(url: &str) -> String { url::Url::parse(url).ok().and_then(|u| u.host_str().map(str::to_owned)).unwrap_or_default() }

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn hides_ads_by_their_names() {
        let b = Blocker::new(PathBuf::new());
        let mut set = FilterSet::new(false);
        set.add_filter_list(["##.ad-banner", "###sponsor", "##.ad-box > .inner", "fair.test#@#.ad-banner", "@@||plain.test^$generichide", "||ads.test^"].join("\n"), ParseOptions::default());
        *b.engine.borrow_mut() = Some(Engine::new_with_filter_set(set));
        let names = r##"[".ad-banner","#sponsor",".story"]"##;
        let hidden = b.hide_more("https://news.test/", names).unwrap();
        assert!(hidden.contains(".ad-banner{") && hidden.contains("#sponsor{") && !hidden.contains("story"));
        let fair = b.hide_more("https://fair.test/", names).unwrap();
        assert!(!fair.contains(".ad-banner") && fair.contains("#sponsor{"));
        assert!(b.hide_more("https://plain.test/", names).is_none());
        assert!(b.page_script("https://news.test/").unwrap().text.contains("MutationObserver") && !b.page_script("https://plain.test/").unwrap().text.contains("MutationObserver"));
        assert!(b.hide_more("https://news.test/", "not a list").is_none() && b.hide_more("https://news.test/", r#"[".story"]"#).is_none());
        b.allowed.borrow_mut().insert("news.test".into());
        assert!(b.hide_more("https://news.test/", names).is_none());
        assert!(b.check("https://ads.test/a.js", "https://news.test/", "script").is_none() && b.check("https://ads.test/a.js", "https://other.test/", "script").is_some());
    }
}
