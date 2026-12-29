//! Chrome extensions: from the Chrome Web Store, a folder, or another browser.
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::Duration;

use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::net;

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct Extension {
    pub id: String, pub path: PathBuf, pub enabled: bool, pub name: String, pub description: String, pub version: String, pub source: String,
    /// Pages of the extension: what its button opens, and its settings.
    pub popup: String, pub options: String, pub icon: String,
}

pub fn manifest(dir: &Path) -> Option<Value> { serde_json::from_str(std::fs::read_to_string(dir.join("manifest.json")).ok()?.trim_start_matches('\u{feff}')).ok() }

/// "__MSG_name__" stands for a text in the extension's language files.
fn message(dir: &Path, m: &Value, value: &Value) -> String {
    let text = value.as_str().unwrap_or_default();
    let Some(key) = text.strip_prefix("__MSG_").and_then(|t| t.strip_suffix("__")) else { return text.into() };
    for l in ["en", "en_US", "en_GB", m["default_locale"].as_str().unwrap_or("en")] {
        let file: Option<Value> = std::fs::read_to_string(dir.join("_locales").join(l).join("messages.json")).ok().and_then(|t| serde_json::from_str(t.trim_start_matches('\u{feff}')).ok());
        if let Some(t) = file.as_ref().and_then(|v| v.as_object()).and_then(|o| o.iter().find(|(k, _)| k.eq_ignore_ascii_case(key))).and_then(|(_, v)| v["message"].as_str()) { return t.into(); }
    }
    text.into()
}

/// What Link shows about the extension in `dir`.
pub fn describe(dir: &Path, id: &str, source: &str) -> Result<Extension, String> {
    let m = manifest(dir).ok_or("That folder has no working manifest.json.")?;
    if !m["manifest_version"].is_number() { return Err("That folder has no working manifest.json.".into()); }
    let button = ["action", "browser_action", "page_action"].iter().map(|k| &m[*k]).find(|v| v.is_object()).unwrap_or(&Value::Null);
    let clean = |v: &Value| v.as_str().unwrap_or_default().trim_start_matches('/').to_owned();
    let icons = if m["icons"].is_object() { &m["icons"] } else { &button["default_icon"] };
    let icon = icons.as_object().and_then(|o| o.iter().min_by_key(|(k, _)| (k.parse::<i32>().unwrap_or(999) - 32).abs())).map_or_else(|| clean(icons), |(_, v)| clean(v));
    Ok(Extension {
        id: id.into(), path: dir.into(), enabled: true, name: message(dir, &m, &m["name"]), description: message(dir, &m, &m["description"]), version: clean(&m["version"]), source: source.into(),
        popup: clean(&button["default_popup"]), options: Some(clean(&m["options_ui"]["page"])).filter(|s| !s.is_empty()).unwrap_or_else(|| clean(&m["options_page"])), icon,
    })
}

pub fn store_id(text: &str) -> Option<&str> { text.split(|c: char| !c.is_ascii_alphanumeric()).find(|w| w.len() == 32 && w.bytes().all(|b| (b'a'..=b'p').contains(&b))) }
fn id_of(key: &[u8]) -> String { Sha256::digest(key)[..16].iter().flat_map(|b| [b >> 4, b & 15]).map(|n| (b'a' + n) as char).collect() }

/// Length-delimited fields of a protobuf message.
fn fields(mut buf: &[u8]) -> Vec<(u64, &[u8])> {
    fn number(buf: &mut &[u8]) -> Option<u64> {
        let (mut n, mut shift) = (0u64, 0);
        loop { let (b, rest) = buf.split_first()?; *buf = rest; n |= u64::from(b & 127) << shift; shift += 7; if b & 128 == 0 { return Some(n); } if shift > 63 { return None; } }
    }
    let mut out = vec![];
    while !buf.is_empty() {
        let Some(tag) = number(&mut buf) else { break };
        match tag & 7 { 0 => { if number(&mut buf).is_none() { break } } 2 => { let Some(n) = number(&mut buf).map(|n| n as usize).filter(|n| *n <= buf.len()) else { break }; out.push((tag >> 3, &buf[..n])); buf = &buf[n..]; } _ => break }
    }
    out
}
/// Splits a .crx file into the zip and the key that belongs to `id`.
fn unpack(b: &[u8], id: &str) -> Result<(Vec<u8>, Option<Vec<u8>>), String> {
    let bad = || "The Chrome Web Store didn’t send an extension.".to_owned();
    if b.starts_with(b"PK") { return Ok((b.to_vec(), None)); }
    if !b.starts_with(b"Cr24") || b.len() < 16 { return Err(bad()); }
    let n = |i: usize| u32::from_le_bytes(b[i..i + 4].try_into().unwrap()) as usize;
    if n(4) == 2 { let (k, s) = (n(8), n(12)); return Ok((b.get(16 + k + s..).ok_or_else(bad)?.to_vec(), b.get(16..16 + k).map(<[u8]>::to_vec))); }
    let head = b.get(12..12 + n(8)).ok_or_else(bad)?;
    let key = fields(head).into_iter().filter(|(f, _)| *f == 2 || *f == 3).flat_map(|(_, proof)| fields(proof)).find(|(f, k)| *f == 1 && id_of(k) == id).map(|(_, k)| k.to_vec());
    // Without the extension's own key in it, this isn't the extension that was asked for.
    if key.is_none() { return Err(bad()); }
    Ok((b[12 + n(8)..].to_vec(), key))
}

/// Downloads an extension and unpacks it. On another thread; the engine still has to load it.
pub fn download(id: &str, dir: &Path, chrome: &str) -> Result<Extension, String> {
    let url = format!("https://clients2.google.com/service/update2/crx?response=redirect&prodversion={chrome}&acceptformat=crx2,crx3&x=id%3D{id}%26uc");
    let (zip, key) = unpack(&net::get_bytes(&url, Duration::from_secs(60), 200)?, id)?;
    let to = dir.join(id);
    let fresh = dir.join(format!("{id}.new"));
    let _ = std::fs::remove_dir_all(&fresh);
    extract(&zip, &fresh)?;
    // With the store's key the extension keeps the same id as in Chrome.
    if let (Some(k), Some(mut m)) = (key, manifest(&fresh)) { m["key"] = STANDARD.encode(k).into(); std::fs::write(fresh.join("manifest.json"), serde_json::to_vec_pretty(&m).unwrap_or_default()).map_err(|e| e.to_string())?; }
    settle(&fresh, &to)?;
    describe(&to, id, "Chrome Web Store")
}
fn extract(zip: &[u8], to: &Path) -> Result<(), String> {
    let mut z = zip::ZipArchive::new(std::io::Cursor::new(zip)).map_err(|e| e.to_string())?;
    for i in 0..z.len() {
        let mut f = z.by_index(i).map_err(|e| e.to_string())?;
        let Some(name) = f.enclosed_name() else { continue }; // never outside the folder
        if name.starts_with("_metadata") { continue; } // the store's signatures, which the engine refuses in a folder
        let path = to.join(name);
        if f.is_dir() { std::fs::create_dir_all(&path).map_err(|e| e.to_string())?; continue; }
        if let Some(p) = path.parent() { std::fs::create_dir_all(p).map_err(|e| e.to_string())?; }
        let mut data = vec![];
        f.read_to_end(&mut data).map_err(|e| e.to_string())?;
        std::fs::write(&path, data).map_err(|e| e.to_string())?;
    }
    Ok(())
}
fn settle(from: &Path, to: &Path) -> Result<(), String> { let _ = std::fs::remove_dir_all(to); std::fs::rename(from, to).map_err(|e| e.to_string()) }

/// Copies an extension another browser has installed.
pub fn copy(from: &Path, dir: &Path, source: &str) -> Result<Extension, String> {
    let id = from.parent().and_then(Path::file_name).and_then(|n| n.to_str()).and_then(store_id).map(str::to_owned).unwrap_or_else(crate::store::uid);
    fn all(from: &Path, to: &Path) -> std::io::Result<()> {
        std::fs::create_dir_all(to)?;
        for e in std::fs::read_dir(from)?.flatten() {
            let (p, t) = (e.path(), to.join(e.file_name()));
            if e.file_name() == "_metadata" { continue; }
            if e.file_type()?.is_dir() { all(&p, &t)?; } else { std::fs::copy(&p, &t)?; }
        }
        Ok(())
    }
    let to = dir.join(&id);
    let fresh = dir.join(format!("{id}.new"));
    let _ = std::fs::remove_dir_all(&fresh);
    all(from, &fresh).map_err(|e| e.to_string())?;
    settle(&fresh, &to)?;
    describe(&to, &id, source)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn unpacks_store_files_only_for_the_right_extension() {
        let key = b"the public key";
        let id = id_of(key);
        assert!(store_id(&format!("https://chromewebstore.google.com/detail/some-name/{id}?hl=en")) == Some(id.as_str()) && store_id("https://example.com/short").is_none());
        let field = |n: u8, v: &[u8]| [&[n << 3 | 2, v.len() as u8], v].concat();
        let head = [field(2, &[field(1, b"another key"), field(2, b"sig")].concat()), field(2, &[field(1, key), field(2, b"sig")].concat())].concat();
        let crx = [b"Cr24", &3u32.to_le_bytes()[..], &(head.len() as u32).to_le_bytes(), &head, b"PKzip"].concat();
        assert_eq!(unpack(&crx, &id).unwrap(), (b"PKzip".to_vec(), Some(key.to_vec())));
        assert!(unpack(&crx, &"a".repeat(32)).is_err() && unpack(b"<html>", &id).is_err() && unpack(&crx[..20], &id).is_err());
    }
    #[test]
    fn describes_and_copies() {
        let dir = std::env::temp_dir().join(format!("link-ext-{}", crate::store::uid()));
        let from = dir.join("a".repeat(32)).join("1.0_0");
        std::fs::create_dir_all(from.join("_locales/en")).unwrap();
        std::fs::create_dir_all(from.join("_metadata")).unwrap();
        std::fs::write(from.join("manifest.json"), r#"{"manifest_version":3,"name":"__MSG_AppName__","version":"1.0","default_locale":"en","icons":{"16":"i/16.png","48":"/i/48.png"},"action":{"default_popup":"p.html"},"options_ui":{"page":"o.html"}}"#).unwrap();
        std::fs::write(from.join("_locales/en/messages.json"), r#"{"appname":{"message":"Nice"}}"#).unwrap();
        let e = copy(&from, &dir.join("own"), "Brave").unwrap();
        assert_eq!((e.name.as_str(), e.popup.as_str(), e.options.as_str(), e.icon.as_str(), e.id.len()), ("Nice", "p.html", "o.html", "i/16.png", 32));
        assert!(e.path.join("_locales").exists() && !e.path.join("_metadata").exists());
    }
}
