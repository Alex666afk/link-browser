//! Brings bookmarks, history, cookies and extensions over from other browsers and from exported files.
use std::path::{Path, PathBuf};

use rusqlite::{Connection, OpenFlags};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::store::{Node, Visit, uid};
use crate::vault::{os_key, os_open};

const LIMIT: usize = 20000;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind { Chromium, Firefox, OldLink }
#[derive(Clone, Debug)]
pub struct Source { pub name: String, pub profile: String, pub kind: Kind, pub path: PathBuf }
#[derive(Clone, Copy, Debug)]
pub struct Want { pub bookmarks: bool, pub history: bool, pub cookies: bool, pub extensions: bool }
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Cookie { pub domain: String, pub name: String, pub value: String, pub path: String, pub secure: bool, pub http_only: bool, pub same_site: &'static str, pub expires: f64 }
#[derive(Debug, Default)]
pub struct Found { pub label: String, pub bookmarks: Vec<Node>, pub history: Vec<Visit>, pub cookies: Vec<Cookie>, pub extensions: Vec<PathBuf>, pub problems: Vec<String> }

fn env(name: &str) -> PathBuf { std::env::var_os(name).map(PathBuf::from).unwrap_or_default() }

/// Every browser profile on this computer Link can read.
pub fn sources(local: &Path, roaming: &Path) -> Vec<Source> {
    let mut out = vec![];
    let several = [
        ("Google Chrome", local.join("Google/Chrome/User Data")), ("Microsoft Edge", local.join("Microsoft/Edge/User Data")), ("Brave", local.join("BraveSoftware/Brave-Browser/User Data")),
        ("Vivaldi", local.join("Vivaldi/User Data")), ("Chromium", local.join("Chromium/User Data")), ("Arc", local.join("Packages/TheBrowserCompany.Arc_ttt1ap7aakyb4/LocalCache/Local/Arc/User Data")),
    ];
    for (name, root) in several {
        let state: Value = read_json(&root.join("Local State")).unwrap_or_default();
        let mut found: Vec<Source> = folders(&root).into_iter().filter(|p| p.join("Preferences").exists()).filter_map(|p| {
            let d = p.file_name()?.to_str()?.to_owned();
            (d == "Default" || d.starts_with("Profile ")).then(|| Source { name: name.into(), profile: state["profile"]["info_cache"][&d]["name"].as_str().unwrap_or(&d).to_owned(), kind: Kind::Chromium, path: p })
        }).collect();
        // Two profiles can have the same name; the folder tells them apart.
        for i in 0..found.len() {
            if found.iter().enumerate().any(|(j, s)| j != i && s.profile == found[i].profile) { let d = found[i].path.file_name().unwrap_or_default().to_string_lossy().into_owned(); found[i].profile += &format!(" · {d}"); }
        }
        out.extend(found);
    }
    for (name, path) in [("Opera", roaming.join("Opera Software/Opera Stable")), ("Opera GX", roaming.join("Opera Software/Opera GX Stable"))] {
        // Newer versions of Opera have a folder per profile, older ones don't.
        for p in [path.join("Default"), path] { if p.join("Preferences").exists() { out.push(Source { name: name.into(), profile: String::new(), kind: Kind::Chromium, path: p }); break; } }
    }
    for p in folders(&roaming.join("Mozilla/Firefox/Profiles")) {
        if !p.join("places.sqlite").exists() { continue; }
        let d = p.file_name().unwrap_or_default().to_string_lossy().into_owned();
        out.push(Source { name: "Firefox".into(), profile: d.split_once('.').map_or(d.clone(), |(_, n)| n.into()), kind: Kind::Firefox, path: p });
    }
    let old = roaming.join("Link");
    if old.join("settings.json").exists() { out.push(Source { name: "Link".into(), profile: "older version".into(), kind: Kind::OldLink, path: old }); }
    out
}
pub fn here() -> Vec<Source> { sources(&env("LOCALAPPDATA"), &env("APPDATA")) }

fn folders(p: &Path) -> Vec<PathBuf> { let mut v: Vec<PathBuf> = std::fs::read_dir(p).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect(); v.sort(); v }
fn read_json(p: &Path) -> Option<Value> { serde_json::from_slice(&std::fs::read(p).ok()?).ok() }

/// Reads everything asked for. Takes a while, so it belongs on another thread. Changes nothing.
pub fn read(s: &Source, want: Want) -> Found {
    let mut f = Found { label: format!("Imported from {}{}", s.name, if s.profile.is_empty() || s.profile == "Default" { String::new() } else { format!(" ({})", s.profile) }), ..Default::default() };
    let mut problem = |what: &str, e: String| f.problems.push(if e.contains("os error 32") || e.contains("os error 33") || e.contains("locked") { format!("{} is using its {what} right now. Close {} completely and try again.", s.name, s.name) } else { format!("{what}: {e}") });
    match s.kind {
        Kind::Chromium => {
            if want.bookmarks { f.bookmarks = chromium_bookmarks(&s.path); }
            if want.history { match chromium_history(&s.path) { Ok(h) => f.history = h, Err(e) => problem("history", e) } }
            if want.extensions { f.extensions = chromium_extensions(&s.path); }
        }
        Kind::Firefox => if want.bookmarks || want.history {
            match firefox(&s.path) { Ok((h, b)) => { if want.history { f.history = h; } if want.bookmarks { f.bookmarks = b; } } Err(e) => problem("history", e) }
        },
        Kind::OldLink => {
            if want.bookmarks { f.bookmarks = read_json(&s.path.join("bookmarks.json")).and_then(|v| serde_json::from_value::<Node>(v).ok()).and_then(|n| n.children).unwrap_or_default(); }
            if want.history { f.history = read_json(&s.path.join("history.json")).and_then(|v| serde_json::from_value(v).ok()).unwrap_or_default(); }
        }
    }
    if want.cookies {
        let folder = if s.kind == Kind::OldLink { s.path.join("Partitions/link") } else { s.path.clone() };
        match if s.kind == Kind::Firefox { firefox_cookies(&folder).map(|c| (c, 0)) } else { chromium_cookies(&folder, &s.path) } {
            Ok((c, kept_back)) => {
                f.cookies = c;
                if kept_back > 0 { f.problems.push(format!("{} only lets itself read {kept_back} of its cookies, so you need to sign in to those sites again.", s.name)); }
            }
            Err(e) => problem("cookies", e),
        }
    }
    f
}

/// Opens a copy, because the other browser may be using the file.
fn with_db<T>(file: &Path, read: impl FnOnce(&Connection) -> rusqlite::Result<T>) -> Result<T, String> {
    let dir = std::env::temp_dir().join(format!("link-import-{}", uid()));
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let copy = dir.join("db");
    let result = std::fs::copy(file, &copy).map_err(|e| e.to_string()).and_then(|_| {
        // The newest entries can still be in the file next to it.
        let _ = std::fs::copy(file.with_file_name(format!("{}-wal", file.file_name().unwrap_or_default().to_string_lossy())), dir.join("db-wal"));
        Connection::open_with_flags(&copy, OpenFlags::SQLITE_OPEN_READ_WRITE).and_then(|db| read(&db)).map_err(|e| e.to_string())
    });
    let _ = std::fs::remove_dir_all(&dir);
    result
}

fn folder(title: &str, children: Vec<Node>) -> Node { Node { id: uid(), kind: "folder".into(), title: title.into(), url: None, children: Some(children) } }
fn link(title: &str, url: &str) -> Node { Node { id: uid(), kind: "url".into(), title: if title.is_empty() { url.into() } else { title.into() }, url: Some(url.into()), children: None } }

fn chromium_bookmarks(profile: &Path) -> Vec<Node> {
    fn convert(n: &Value) -> Node {
        let title = n["name"].as_str().unwrap_or("");
        if n["type"] == "folder" { folder(title, n["children"].as_array().into_iter().flatten().map(convert).collect()) } else { link(title, n["url"].as_str().unwrap_or("")) }
    }
    let data = read_json(&profile.join("Bookmarks")).unwrap_or_default();
    ["bookmark_bar", "other", "synced"].iter().map(|k| convert(&data["roots"][k])).filter(|n| !n.kids().is_empty()).collect()
}
fn chromium_history(profile: &Path) -> Result<Vec<Visit>, String> {
    let file = profile.join("History");
    if !file.exists() { return Ok(vec![]); }
    with_db(&file, |db| db.prepare("SELECT url, title, visit_count, last_visit_time FROM urls WHERE hidden = 0 ORDER BY last_visit_time DESC LIMIT ?1")?
        .query_map([LIMIT as i64], |r| Ok(Visit { url: r.get(0)?, title: r.get(1)?, visits: r.get::<_, i64>(2)?.max(1) as u32, last_visit: chrome_time(r.get(3)?) }))?.collect())
}
/// Microseconds since 1601 to milliseconds since 1970.
fn chrome_time(t: i64) -> u64 { (t / 1000 - 11_644_473_600_000).max(0) as u64 }

fn chromium_extensions(profile: &Path) -> Vec<PathBuf> {
    folders(&profile.join("Extensions")).into_iter().filter(|p| p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.len() == 32 && n.bytes().all(|b| (b'a'..=b'p').contains(&b)))).filter_map(|p| {
        let newest = folders(&p).into_iter().filter(|v| v.join("manifest.json").exists()).next_back()?;
        let m = crate::extensions::manifest(&newest)?;
        // Not themes, and not the browser's own hidden parts.
        (m["theme"].is_null() && m["app"].is_null() && m["manifest_version"].is_number()).then_some(newest)
    }).collect()
}

/// (cookies, how many only that browser itself can read). Current Chrome, Edge and Brave tie cookies
/// to their own program to keep other programs out. Link doesn't try to get around that.
fn chromium_cookies(profile: &Path, root: &Path) -> Result<(Vec<Cookie>, usize), String> {
    let Some(file) = [profile.join("Network/Cookies"), profile.join("Cookies")].into_iter().find(|f| f.exists()) else { return Ok((vec![], 0)) };
    let key = [Some(root), root.parent(), profile.parent()].into_iter().flatten().map(|p| p.join("Local State")).find(|p| p.exists()).and_then(|p| os_key(&p));
    with_db(&file, |db| {
        let version: i64 = db.query_row("SELECT value FROM meta WHERE key = 'version'", [], |r| r.get::<_, String>(0)).ok().and_then(|v| v.parse().ok()).unwrap_or(0);
        let (mut out, mut kept_back) = (vec![], 0);
        let mut q = db.prepare("SELECT host_key, name, encrypted_value, value, path, expires_utc, is_secure, is_httponly, samesite FROM cookies")?;
        let mut rows = q.query([])?;
        while let Some(r) = rows.next()? {
            let (domain, locked): (String, Vec<u8>) = (r.get(0)?, r.get(2)?);
            let value = if locked.is_empty() { r.get::<_, String>(3)? } else {
                if locked.starts_with(b"v20") { kept_back += 1; continue; }
                let Some(mut plain) = key.as_ref().and_then(|k| os_open(k, &locked)) else { continue };
                // Newer files put a hash of the site in front of the value.
                if version >= 24 && plain.len() >= 32 && plain[..32] == Sha256::digest(&domain)[..] { plain.drain(..32); }
                let Ok(v) = String::from_utf8(plain) else { continue };
                v
            };
            out.push(Cookie {
                domain, name: r.get(1)?, value, path: r.get(4)?, expires: r.get::<_, i64>(5)? as f64 / 1e6 - 11_644_473_600.0, secure: r.get(6)?, http_only: r.get(7)?,
                same_site: match r.get::<_, i64>(8)? { 0 => "None", 1 => "Lax", 2 => "Strict", _ => "" },
            });
        }
        Ok((out, kept_back))
    })
}

fn firefox_cookies(profile: &Path) -> Result<Vec<Cookie>, String> {
    let file = profile.join("cookies.sqlite");
    if !file.exists() { return Ok(vec![]); }
    with_db(&file, |db| db.prepare("SELECT host, name, value, path, expiry, isSecure, isHttpOnly, sameSite FROM moz_cookies")?.query_map([], |r| Ok(Cookie {
        domain: r.get(0)?, name: r.get(1)?, value: r.get(2)?, path: r.get(3)?, expires: seconds(r.get::<_, i64>(4)? as f64), secure: r.get(5)?, http_only: r.get(6)?,
        same_site: match r.get::<_, i64>(7)? { 0 => "None", 1 => "Lax", 2 => "Strict", _ => "" },
    }))?.collect())
}
fn firefox(profile: &Path) -> Result<(Vec<Visit>, Vec<Node>), String> {
    type Mark = (i64, i64, i64, String, Option<String>, String);
    let (history, marks): (Vec<Visit>, Vec<Mark>) = with_db(&profile.join("places.sqlite"), |db| Ok((
        db.prepare("SELECT url, title, visit_count, last_visit_date FROM moz_places WHERE visit_count > 0 AND hidden = 0 ORDER BY last_visit_date DESC LIMIT ?1")?
            .query_map([LIMIT as i64], |r| { let url: String = r.get(0)?; Ok(Visit { title: r.get::<_, Option<String>>(1)?.unwrap_or(url.clone()), url, visits: r.get(2)?, last_visit: r.get::<_, Option<i64>>(3)?.unwrap_or(0) as u64 / 1000 }) })?.collect::<rusqlite::Result<_>>()?,
        db.prepare("SELECT b.id, b.type, b.parent, COALESCE(b.title, ''), p.url, b.guid FROM moz_bookmarks b LEFT JOIN moz_places p ON b.fk = p.id ORDER BY b.parent, b.position")?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?)))?.collect::<rusqlite::Result<_>>()?,
    )))?;
    fn build(marks: &[Mark], parent: i64) -> Vec<Node> {
        marks.iter().filter(|m| m.2 == parent && m.5 != "tags________" && m.0 != parent).filter_map(|m| match (m.1, &m.4) {
            (2, _) => Some(folder(if m.3.is_empty() { "Folder" } else { &m.3 }, build(marks, m.0))),
            (1, Some(url)) if !url.starts_with("place:") => Some(link(&m.3, url)),
            _ => None,
        }).collect()
    }
    let names = [("menu________", "Bookmarks Menu"), ("toolbar_____", "Bookmarks Toolbar"), ("unfiled_____", "Other Bookmarks"), ("mobile______", "Mobile Bookmarks")];
    let top = marks.iter().filter_map(|m| { let (_, title) = names.iter().find(|(g, _)| *g == m.5)?; Some(folder(title, build(&marks, m.0))) }).filter(|f| !f.kids().is_empty()).collect();
    Ok((history, top))
}

// ---------- exported files ----------
/// The bookmarks file every browser can export.
pub fn bookmarks_file(html: &str) -> Vec<Node> {
    let re = regex::Regex::new(r#"(?is)<DT><H3[^>]*>(.*?)</H3>|<DT><A\s[^>]*HREF="([^"]*)"[^>]*>(.*?)</A>|<DL>|</DL>"#).unwrap();
    let clean = |s: &str| regex::Regex::new("<[^>]+>").unwrap().replace_all(s, "").replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&#39;", "'").replace("&amp;", "&").trim().to_owned();
    let mut stack = vec![folder("", vec![])];
    let mut opened: Option<Node> = None;
    let close = |stack: &mut Vec<Node>| if stack.len() > 1 { let done = stack.pop().unwrap(); stack.last_mut().unwrap().children.as_mut().unwrap().push(done); };
    for m in re.captures_iter(html) {
        if let Some(t) = m.get(1) { if let Some(empty) = opened.take() { stack.last_mut().unwrap().children.as_mut().unwrap().push(empty); } opened = Some(folder(&clean(t.as_str()), vec![])); }
        else if let Some(u) = m.get(2) { let url = clean(u.as_str()); if url.contains(':') && !url.starts_with("javascript:") && !url.starts_with("place:") { stack.last_mut().unwrap().children.as_mut().unwrap().push(link(&clean(&m[3]), &url)); } }
        else if m[0].eq_ignore_ascii_case("<DL>") { if let Some(f) = opened.take() { stack.push(f); } }
        else { close(&mut stack); }
    }
    while stack.len() > 1 { close(&mut stack); }
    stack.pop().and_then(|n| n.children).unwrap_or_default()
}

/// Expiry times come as seconds or milliseconds.
fn seconds(n: f64) -> f64 { if n > 1e12 { n / 1000.0 } else { n } }
/// A cookies.txt or JSON file made by a cookie exporter.
pub fn cookies_file(text: &str) -> Result<Vec<Cookie>, String> {
    let text = text.trim_start_matches('\u{feff}').trim();
    let mut out = vec![];
    if text.starts_with(['[', '{']) {
        let v: Value = serde_json::from_str(text).map_err(|_| "That isn’t a cookies file Link understands.")?;
        let list: Vec<&Value> = match &v {
            Value::Array(a) => a.iter().collect(),
            Value::Object(o) => match ["cookies", "data", "result", "results"].iter().find_map(|k| o.get(*k)?.as_array()) { Some(a) => a.iter().collect(), None if o.contains_key("name") => vec![&v], None => o.values().filter_map(Value::as_array).flatten().collect() },
            _ => vec![],
        };
        let get = |c: &Value, names: &[&str]| c.as_object().and_then(|o| o.iter().find(|(k, _)| names.contains(&k.to_lowercase().as_str())).map(|(_, v)| v.clone())).unwrap_or_default();
        let text = |v: Value| match v { Value::String(s) => s, Value::Null => String::new(), v => v.to_string() };
        for c in list {
            let expires = get(c, &["expirationdate", "expires", "expiry", "expires_utc"]);
            out.push(Cookie {
                domain: text(get(c, &["domain", "host", "hostkey"])), name: text(get(c, &["name"])), value: text(get(c, &["value"])), path: Some(text(get(c, &["path"]))).filter(|p| !p.is_empty()).unwrap_or("/".into()),
                secure: get(c, &["secure", "issecure"]) == true, http_only: get(c, &["httponly", "ishttponly"]) == true, expires: seconds(expires.as_f64().or_else(|| expires.as_str()?.parse().ok()).unwrap_or(0.0)),
                same_site: match text(get(c, &["samesite", "samesitestatus"])).to_lowercase().replace(['-', '_', ' '], "").as_str() { "none" | "norestriction" => "None", "lax" => "Lax", "strict" => "Strict", _ => "" },
            });
        }
    } else {
        for line in text.lines() {
            let (line, http_only) = match line.strip_prefix("#HttpOnly_") { Some(l) => (l, true), None if line.starts_with('#') || line.trim().is_empty() => continue, None => (line, false) };
            let mut f: Vec<&str> = line.split('\t').collect();
            if f.len() < 7 { f = line.split_whitespace().collect(); }
            if f.len() < 7 { continue; }
            let secure = f[3].eq_ignore_ascii_case("true");
            // These files don't say which cookies may be sent from other sites; secure ones usually were.
            out.push(Cookie { domain: f[0].into(), http_only, secure, path: f[2].into(), same_site: if secure { "None" } else { "" }, expires: seconds(f[4].parse().unwrap_or(0.0)), name: f[5].into(), value: f[6..].join("\t") });
        }
    }
    out.retain(|c| !c.domain.is_empty() && !c.name.is_empty());
    if out.is_empty() { return Err("No cookies were found in that file.".into()); }
    Ok(out)
}
impl Cookie {
    /// What the engine needs to store this cookie. None if it has run out or was only for one session.
    pub fn params(&self, now: f64) -> Option<Value> {
        if self.expires <= now || self.name.is_empty() { return None; }
        let secure = self.secure || self.same_site == "None"; // the engine refuses the one without the other
        let mut v = serde_json::json!({ "name": self.name, "value": self.value, "path": self.path, "secure": secure, "httpOnly": self.http_only, "expires": self.expires,
            "url": format!("http{}://{}{}", if secure { "s" } else { "" }, self.domain.trim_start_matches('.'), self.path) });
        if self.domain.starts_with('.') { v["domain"] = self.domain.clone().into(); } // otherwise only that exact host gets it
        if !self.same_site.is_empty() { v["sameSite"] = self.same_site.into(); }
        Some(v)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn temp() -> PathBuf { let d = std::env::temp_dir().join(format!("link-import-test-{}", uid())); std::fs::create_dir_all(&d).unwrap(); d }
    const ALL: Want = Want { bookmarks: true, history: true, cookies: true, extensions: true };

    #[test]
    fn reads_a_chrome_profile() {
        let local = temp();
        let p = local.join("Google/Chrome/User Data/Default");
        std::fs::create_dir_all(p.join("Network")).unwrap();
        std::fs::write(p.join("Preferences"), "{}").unwrap();
        std::fs::write(local.join("Google/Chrome/User Data/Local State"), r#"{"profile":{"info_cache":{"Default":{"name":"Me"}}}}"#).unwrap();
        std::fs::write(p.join("Bookmarks"), r#"{"roots":{"bookmark_bar":{"type":"folder","name":"Bar","children":[{"type":"url","name":"A","url":"https://a.test/"},{"type":"folder","name":"In","children":[]}]},"other":{"type":"folder","name":"Other","children":[]}}}"#).unwrap();
        let db = Connection::open(p.join("History")).unwrap();
        db.execute_batch("CREATE TABLE urls(url TEXT, title TEXT, visit_count INT, last_visit_time INT, hidden INT); INSERT INTO urls VALUES('https://a.test/','A',3,13400000000000000,0),('https://h.test/','H',1,1,1);").unwrap();
        let db = Connection::open(p.join("Network/Cookies")).unwrap();
        db.execute_batch("CREATE TABLE cookies(host_key TEXT, name TEXT, encrypted_value BLOB, value TEXT, path TEXT, expires_utc INT, is_secure INT, is_httponly INT, samesite INT); INSERT INTO cookies VALUES('.a.test','sid',X'','v1','/',13500000000000000,1,1,0),('a.test','app',X'763230AA','','/',13500000000000000,1,1,0);").unwrap();
        let s = sources(&local, &temp());
        assert_eq!((s.len(), s[0].profile.as_str()), (1, "Me"));
        let f = read(&s[0], ALL);
        assert_eq!((f.label.as_str(), f.bookmarks[0].kids().len(), f.history.len(), f.history[0].visits), ("Imported from Google Chrome (Me)", 2, 1, 3));
        assert_eq!(f.history[0].last_visit / 1000, 1_755_526_400);
        assert_eq!((f.cookies.len(), f.cookies[0].value.as_str(), f.problems.len()), (1, "v1", 1));
        let v = f.cookies[0].params(0.0).unwrap();
        assert_eq!((v["domain"].as_str(), v["url"].as_str(), v["sameSite"].as_str()), (Some(".a.test"), Some("https://a.test/"), Some("None")));
        assert!(f.cookies[0].params(4e9).is_none());
    }
    #[test]
    fn reads_a_firefox_profile() {
        let roaming = temp();
        let p = roaming.join("Mozilla/Firefox/Profiles/abc.default-release");
        std::fs::create_dir_all(&p).unwrap();
        let db = Connection::open(p.join("places.sqlite")).unwrap();
        db.execute_batch("CREATE TABLE moz_places(id INT, url TEXT, title TEXT, visit_count INT, last_visit_date INT, hidden INT); CREATE TABLE moz_bookmarks(id INT, type INT, fk INT, parent INT, position INT, title TEXT, guid TEXT);
            INSERT INTO moz_places VALUES(1,'https://a.test/',NULL,2,1700000000000000,0),(2,'place:x','',0,0,0);
            INSERT INTO moz_bookmarks VALUES(1,2,NULL,0,0,'','root________'),(2,2,NULL,1,0,'menu','menu________'),(3,2,NULL,1,1,'bar','toolbar_____'),(4,1,1,3,0,'A','x'),(5,1,2,3,1,'recent','y');").unwrap();
        let db = Connection::open(p.join("cookies.sqlite")).unwrap();
        db.execute_batch("CREATE TABLE moz_cookies(host TEXT, name TEXT, value TEXT, path TEXT, expiry INT, isSecure INT, isHttpOnly INT, sameSite INT); INSERT INTO moz_cookies VALUES('a.test','n','v','/',2000000000000,0,0,1);").unwrap();
        let s = sources(&temp(), &roaming);
        assert_eq!(s[0].profile, "default-release");
        let f = read(&s[0], ALL);
        assert_eq!((f.history[0].title.as_str(), f.history[0].last_visit), ("https://a.test/", 1_700_000_000_000));
        assert_eq!((f.bookmarks.len(), f.bookmarks[0].title.as_str(), f.bookmarks[0].kids().len()), (1, "Bookmarks Toolbar", 1));
        assert_eq!(f.cookies[0].expires, 2e9);
        assert!(f.cookies[0].params(0.0).unwrap()["domain"].is_null());
    }
    #[test]
    fn reads_exported_files() {
        let b = bookmarks_file("<DL><p><DT><H3 A=1>Empty</H3><DL><p></DL><p><DT><H3>One &amp; two</H3>\n<DL><p><DT><A HREF=\"https://a.test/?x&amp;y\" ICON=\"z\">A <b>b</b></A><DT><H3>In</H3><DL><p><DT><A HREF=\"https://c.test/\"></A></DL></DL><p><DT><A HREF=\"https://b.test/\">B</A><DT><A HREF=\"javascript:alert(1)\">J</A></DL>");
        assert_eq!(b.iter().map(|n| n.title.as_str()).collect::<Vec<_>>(), ["Empty", "One & two", "B"]);
        assert_eq!((b[1].kids()[0].url.as_deref(), b[1].kids()[0].title.as_str(), b[1].kids()[1].kids()[0].title.as_str()), (Some("https://a.test/?x&y"), "A b", "https://c.test/"));
        let c = cookies_file("# Netscape\n#HttpOnly_.a.test\tTRUE\t/\tTRUE\t2000000000\tsid\tv=1\nb.test FALSE / FALSE 0 x y\n").unwrap();
        assert_eq!((c.len(), c[0].http_only, c[0].value.as_str(), c[0].same_site, c[1].expires), (2, true, "v=1", "None", 0.0));
        let j = cookies_file(r#"{"cookies":[{"domain":".a.test","name":"n","value":"v","expirationDate":2000000000000,"sameSite":"no_restriction","httpOnly":true}]}"#).unwrap();
        assert_eq!((j[0].expires, j[0].same_site, j[0].path.as_str()), (2e9, "None", "/"));
        assert!(cookies_file("hello").is_err());
    }
}
