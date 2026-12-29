//! What Link remembers: settings, bookmarks, history and open tabs. Plain JSON files, in the same
//! format as older versions of Link, so they can be brought over.
use std::path::{Path, PathBuf};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};

use crate::extensions::Extension;

pub const NEWTAB: &str = "link://newtab";
const HISTORY_LIMIT: usize = 20000;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Settings {
    pub onboarded: bool,
    pub theme: String,
    pub search_engine: String,
    pub custom_engines: Vec<Engine>,
    pub suggestions: bool,
    pub homepage: String,
    pub sidebar_open: bool,
    pub sidebar_view: String,
    pub restore_tabs: bool,
    pub memory_saver: bool,
    pub ultra_saver: bool,
    pub ram_tips: bool,
    pub ram_tip_after: u64,
    pub adblock: Adblock,
    pub https_only: bool,
    pub gpc: bool,
    pub clear_on_exit: bool,
    pub allowed_sites: Vec<String>,
    pub ask_permissions: bool,
    pub allow_location_prompts: bool,
    pub allow_notification_prompts: bool,
    pub webrtc_protect: bool,
    /// Minutes until a tab you don't use closes; 0 is never.
    pub close_idle_after: u64,
    pub extensions: Vec<Extension>,
    pub vpn: Vpn,
    /// Settings this version doesn't know are kept as they are.
    #[serde(flatten)]
    pub other: serde_json::Map<String, Value>,
}
/// `mode` is "tor" (built in) or "custom" (your own server).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Vpn { pub enabled: bool, pub mode: String, pub country: String, #[serde(rename = "type")] pub kind: String, pub host: String, pub port: String, pub username: String, pub password: String, pub bypass: Vec<String> }
impl Default for Vpn { fn default() -> Self { Self { enabled: false, mode: "tor".into(), country: String::new(), kind: "socks5".into(), host: String::new(), port: String::new(), username: String::new(), password: String::new(), bypass: vec![] } } }
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Adblock { pub enabled: bool, pub level: String }
impl Default for Adblock { fn default() -> Self { Self { enabled: true, level: "adsAndTracking".into() } } }
impl Default for Settings {
    fn default() -> Self {
        Self {
            onboarded: false, theme: "dark".into(), search_engine: "link".into(), custom_engines: vec![], suggestions: true, homepage: NEWTAB.into(),
            sidebar_open: true, sidebar_view: "bookmarks".into(), restore_tabs: true, memory_saver: true, ultra_saver: false, ram_tips: true, ram_tip_after: 0,
            adblock: Adblock::default(), https_only: true, gpc: true, clear_on_exit: false, allowed_sites: vec![],
            ask_permissions: true, allow_location_prompts: false, allow_notification_prompts: false, webrtc_protect: true, close_idle_after: 0, extensions: vec![], vpn: Vpn::default(), other: Default::default(),
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Engine { pub id: String, pub name: String, pub keyword: String, pub url: String, pub suggest: String }
pub fn builtin_engines() -> Vec<Engine> {
    [
        ("link", "Link Search", "l", "link://search/?q=%s", ""),
        ("duckduckgo", "DuckDuckGo", "ddg", "https://duckduckgo.com/?q=%s", "https://duckduckgo.com/ac/?q=%s&type=list"),
        ("google", "Google", "g", "https://www.google.com/search?q=%s", "https://suggestqueries.google.com/complete/search?client=firefox&q=%s"),
        ("brave", "Brave Search", "br", "https://search.brave.com/search?q=%s", "https://search.brave.com/api/suggest?q=%s"),
        ("bing", "Bing", "b", "https://www.bing.com/search?q=%s", "https://api.bing.com/osjson.aspx?query=%s"),
        ("startpage", "Startpage", "sp", "https://www.startpage.com/do/search?q=%s", "https://www.startpage.com/suggestions?q=%s&format=opensearch"),
        ("ecosia", "Ecosia", "eco", "https://www.ecosia.org/search?q=%s", "https://ac.ecosia.org/autocomplete?q=%s&type=list"),
        ("qwant", "Qwant", "qw", "https://www.qwant.com/?q=%s", ""),
        ("mojeek", "Mojeek", "mj", "https://www.mojeek.com/search?q=%s", ""),
        ("yahoo", "Yahoo", "y", "https://search.yahoo.com/search?p=%s", ""),
        ("youtube", "YouTube", "yt", "https://www.youtube.com/results?search_query=%s", ""),
        ("wikipedia", "Wikipedia", "w", "https://en.wikipedia.org/wiki/Special:Search?search=%s", ""),
        ("github", "GitHub", "gh", "https://github.com/search?q=%s", ""),
    ].map(|(id, name, keyword, url, suggest)| Engine { id: id.into(), name: name.into(), keyword: keyword.into(), url: url.into(), suggest: suggest.into() }).into()
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Node {
    pub id: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub children: Option<Vec<Node>>,
}
impl Node {
    pub fn is_folder(&self) -> bool { self.kind == "folder" }
    pub fn kids(&self) -> &[Node] { self.children.as_deref().unwrap_or_default() }
    pub fn links<'a>(&'a self, out: &mut Vec<&'a Node>) { for c in self.kids() { if c.is_folder() { c.links(out) } else { out.push(c) } } }
    fn find_mut(&mut self, id: &str) -> Option<&mut Node> {
        if self.id == id { return Some(self); }
        self.children.iter_mut().flatten().find_map(|c| c.find_mut(id))
    }
    fn remove(&mut self, id: &str) -> Option<Node> {
        let kids = self.children.as_mut()?;
        if let Some(i) = kids.iter().position(|c| c.id == id) { return Some(kids.remove(i)); }
        kids.iter_mut().find_map(|c| c.remove(id))
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Visit { pub url: String, pub title: String, pub visits: u32, pub last_visit: u64 }

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct SavedTab { pub url: String, pub title: String, pub active: bool }

pub struct Store {
    pub dir: PathBuf,
    pub settings: Settings,
    pub bookmarks: Node,
    pub history: Vec<Visit>,
    pub session: Vec<SavedTab>,
    pub came_from: Option<PathBuf>,
    /// There were no settings yet: this is the first start.
    pub is_new: bool,
    changed: [Option<Instant>; 4],
}
const NAMES: [&str; 4] = ["settings", "bookmarks", "history", "session"];
pub const SETTINGS: usize = 0;
pub const BOOKMARKS: usize = 1;
pub const HISTORY: usize = 2;
pub const SESSION: usize = 3;

pub fn now() -> u64 { SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0) }
pub fn uid() -> String {
    thread_local!(static N: std::cell::Cell<u64> = const { std::cell::Cell::new(0) });
    N.with(|n| n.set(n.get() + 1));
    format!("{:x}-{:x}", now(), N.with(|n| n.get()))
}
fn read<T: DeserializeOwned>(dir: &Path, name: &str) -> Option<T> { serde_json::from_slice(&std::fs::read(dir.join(format!("{name}.json"))).ok()?).ok() }

impl Store {
    /// `old`: the folder of the Electron version of Link. Its data is copied (never changed) on the first start.
    pub fn open(dir: PathBuf, old: Option<PathBuf>) -> Self {
        let _ = std::fs::create_dir_all(&dir);
        // Where the old version is, if this is the first start.
        let old = old.filter(|o| !dir.join("settings.json").exists() && o.join("settings.json").exists());
        if let Some(old) = &old { for name in NAMES { let _ = std::fs::copy(old.join(format!("{name}.json")), dir.join(format!("{name}.json"))); } }
        let bookmarks = read::<Node>(&dir, "bookmarks").filter(|n| n.children.is_some()).unwrap_or_else(|| Node { id: "root".into(), kind: "folder".into(), title: "Bookmarks".into(), url: None, children: Some(vec![]) });
        let session = read::<Value>(&dir, "session").and_then(|v| serde_json::from_value(v["tabs"].clone()).ok()).unwrap_or_default();
        Self { is_new: !dir.join("settings.json").exists(), settings: read(&dir, "settings").unwrap_or_default(), bookmarks, history: read(&dir, "history").unwrap_or_default(), session, changed: [None; 4], dir, came_from: old }
    }
    pub fn touch(&mut self, what: usize) { self.changed[what].get_or_insert_with(Instant::now); }
    /// Writes what changed. Through a temporary file, so a crash never leaves half a file.
    pub fn save(&mut self, all: bool) {
        for i in 0..4 {
            if !self.changed[i].is_some_and(|t| all || t.elapsed().as_millis() > 400) { continue; }
            self.changed[i] = None;
            let data = match i {
                SETTINGS => serde_json::to_vec(&self.settings),
                BOOKMARKS => serde_json::to_vec(&self.bookmarks),
                HISTORY => serde_json::to_vec(&self.history),
                _ => serde_json::to_vec(&json!({ "tabs": self.session })),
            };
            let (tmp, to) = (self.dir.join(format!("{}.json.tmp", NAMES[i])), self.dir.join(format!("{}.json", NAMES[i])));
            if let Ok(data) = data && std::fs::write(&tmp, data).is_ok() { let _ = std::fs::rename(tmp, to); }
        }
    }
    pub fn unsaved(&self) -> bool { self.changed.iter().any(Option::is_some) }

    pub fn engines(&self) -> Vec<Engine> { builtin_engines().into_iter().chain(self.settings.custom_engines.iter().cloned()).collect() }
    pub fn engine(&self) -> Engine { let all = self.engines(); all.iter().find(|e| e.id == self.settings.search_engine).unwrap_or(&all[0]).clone() }

    pub fn bookmark_of(&self, url: &str) -> Option<String> { let mut all = vec![]; self.bookmarks.links(&mut all); all.iter().find(|b| b.url.as_deref() == Some(url)).map(|b| b.id.clone()) }
    pub fn add_bookmark(&mut self, title: &str, url: &str, folder: &str) {
        let node = Node { id: uid(), kind: "url".into(), title: title.into(), url: Some(url.into()), children: None };
        self.put(node, folder);
    }
    pub fn add_folder(&mut self, title: &str, parent: &str) { self.put(Node { id: uid(), kind: "folder".into(), title: title.into(), url: None, children: Some(vec![]) }, parent); }
    fn put(&mut self, node: Node, folder: &str) {
        let at = if self.bookmarks.find_mut(folder).is_some_and(|n| n.is_folder()) { folder.to_owned() } else { self.bookmarks.id.clone() };
        if let Some(kids) = self.bookmarks.find_mut(&at).and_then(|n| n.children.as_mut()) { kids.push(node); }
        self.touch(BOOKMARKS);
    }
    /// Adds imported bookmarks as one folder.
    pub fn add_tree(&mut self, title: &str, children: Vec<Node>) {
        fn fresh(n: &mut Node) { n.id = uid(); n.children.iter_mut().flatten().for_each(fresh); }
        let mut top = Node { id: String::new(), kind: "folder".into(), title: title.into(), url: None, children: Some(children) };
        fresh(&mut top);
        let root = self.bookmarks.id.clone();
        self.put(top, &root);
    }
    /// Adds imported history. Pages both know keep the newer date and the higher count.
    pub fn merge_history(&mut self, list: Vec<Visit>) {
        let mut at: std::collections::HashMap<String, usize> = self.history.iter().enumerate().map(|(i, h)| (h.url.clone(), i)).collect();
        for v in list {
            if !v.url.starts_with("http") { continue; }
            match at.get(&v.url) {
                Some(i) => { let h = &mut self.history[*i]; h.visits = h.visits.max(v.visits); h.last_visit = h.last_visit.max(v.last_visit); }
                None => { at.insert(v.url.clone(), self.history.len()); self.history.push(v); }
            }
        }
        self.history.sort_by_key(|h| std::cmp::Reverse(h.last_visit));
        self.history.truncate(HISTORY_LIMIT);
        self.touch(HISTORY);
    }
    pub fn rename_bookmark(&mut self, id: &str, title: &str) { if let Some(n) = self.bookmarks.find_mut(id) { n.title = title.into(); } self.touch(BOOKMARKS); }
    pub fn remove_bookmark(&mut self, id: &str) { self.bookmarks.remove(id); self.touch(BOOKMARKS); }
    /// Moves a bookmark or folder into `folder`, but never into itself.
    pub fn move_bookmark(&mut self, id: &str, folder: &str) {
        if id == folder || self.bookmarks.find_mut(id).is_some_and(|n| n.find_mut(folder).is_some()) { return; }
        if let Some(node) = self.bookmarks.remove(id) { self.put(node, folder); }
    }

    pub fn visited(&mut self, url: &str, title: &str) {
        let mut v = match self.history.iter().position(|h| h.url == url) { Some(i) => self.history.remove(i), None => Visit { url: url.into(), title: url.into(), ..Default::default() } };
        v.visits += 1;
        v.last_visit = now();
        if !title.is_empty() { v.title = title.into(); }
        self.history.insert(0, v);
        self.history.truncate(HISTORY_LIMIT);
        self.touch(HISTORY);
    }
    pub fn retitle(&mut self, url: &str, title: &str) {
        if let Some(h) = self.history.iter_mut().take(50).find(|h| h.url == url) && !title.is_empty() && h.title != title { h.title = title.into(); self.touch(HISTORY); }
    }
    pub fn search_history(&self, query: &str, limit: usize) -> Vec<&Visit> {
        let q = query.trim().to_lowercase();
        self.history.iter().filter(|h| q.is_empty() || h.url.to_lowercase().contains(&q) || h.title.to_lowercase().contains(&q)).take(limit).collect()
    }
    pub fn top_sites(&self, limit: usize) -> Vec<(String, String)> {
        let mut seen = std::collections::HashSet::new();
        let mut all: Vec<&Visit> = self.history.iter().filter(|h| h.url.starts_with("http")).collect();
        all.sort_by_key(|h| std::cmp::Reverse(h.visits));
        all.into_iter().filter_map(|h| { let u = url::Url::parse(&h.url).ok()?; seen.insert(u.host_str()?.to_owned()).then(|| (u.origin().ascii_serialization() + "/", h.title.clone())) }).take(limit).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn temp() -> Store { Store::open(std::env::temp_dir().join(format!("link-test-{}", uid())), None) }

    #[test]
    fn bookmarks_move_but_never_into_themselves() {
        let mut s = temp();
        s.add_folder("a", "root");
        let a = s.bookmarks.kids()[0].id.clone();
        s.add_folder("b", &a);
        let b = s.bookmarks.kids()[0].kids()[0].id.clone();
        s.move_bookmark(&a, &b);
        assert_eq!(s.bookmarks.kids()[0].id, a);
        s.add_bookmark("x", "https://x.test/", "root");
        let x = s.bookmark_of("https://x.test/").unwrap();
        s.move_bookmark(&x, &b);
        assert_eq!(s.bookmarks.kids()[0].kids()[0].kids()[0].id, x);
    }
    #[test]
    fn everything_survives_a_restart_and_unknown_settings_are_kept() {
        let mut s = temp();
        std::fs::write(s.dir.join("settings.json"), r##"{"theme":"light","accent":"#123456","adblock":{"enabled":false}}"##).unwrap();
        s = Store::open(s.dir.clone(), None);
        assert_eq!((s.settings.theme.as_str(), s.settings.adblock.enabled, s.settings.adblock.level.as_str()), ("light", false, "adsAndTracking"));
        s.visited("https://a.test/", "A"); s.visited("https://b.test/", "B"); s.visited("https://a.test/", "");
        s.touch(SETTINGS);
        s.save(true);
        let s = Store::open(s.dir.clone(), None);
        assert_eq!(s.settings.other["accent"], "#123456");
        assert_eq!((s.history[0].url.as_str(), s.history[0].title.as_str(), s.history[0].visits), ("https://a.test/", "A", 2));
    }
}
