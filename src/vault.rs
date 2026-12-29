//! Saved passwords, kept only on this computer. `vault.bin` is one AES-256-GCM encrypted blob, so any
//! change to it is noticed. Its key is random and stored in `vault.key`, encrypted by Windows for this
//! user account. Passwords are decrypted when needed and not kept in memory.
use std::path::{Path, PathBuf};

use aes_gcm::aead::{Aead, Payload};
use aes_gcm::{Aes256Gcm, KeyInit};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde::{Deserialize, Serialize};
use windows::Win32::Foundation::{HLOCAL, LocalFree};
use windows::Win32::Security::Cryptography::{BCRYPT_USE_SYSTEM_PREFERRED_RNG, BCryptGenRandom, CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData};
use windows::core::PCWSTR;

use crate::block::host;

const MAGIC: &[u8] = b"LINKVAULT1";
/// Marks a key file that Windows encrypted directly. The Electron version had its own wrapping.
const DIRECT: &[u8] = b"DPAPI1";

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Login { pub id: String, pub name: String, pub url: String, pub username: String, pub password: String, pub created: u64 }

pub struct Vault { dir: PathBuf }

impl Vault {
    pub fn new(dir: PathBuf) -> Self { Self { dir } }

    fn key(&self) -> Result<[u8; 32], String> {
        let file = self.dir.join("vault.key");
        if let Ok(b) = std::fs::read(&file) {
            let raw = b.strip_prefix(DIRECT).and_then(|b| windows_crypt(b, false)).ok_or("Windows can’t unlock your saved passwords.")?;
            return raw.try_into().map_err(|_| "The password key is damaged.".into());
        }
        // Never make a new key next to a vault it can't open.
        if self.dir.join("vault.bin").exists() { return Err("The key of your saved passwords is missing.".into()); }
        let key: [u8; 32] = random();
        self.write_key(&key)?;
        Ok(key)
    }
    fn write_key(&self, key: &[u8; 32]) -> Result<(), String> {
        let wrapped = windows_crypt(key, true).ok_or("Windows can’t encrypt passwords on this account.")?;
        replace(&self.dir.join("vault.key"), &[DIRECT, &wrapped].concat())
    }

    pub fn read(&self) -> Result<Vec<Login>, String> {
        let Ok(blob) = std::fs::read(self.dir.join("vault.bin")) else { return Ok(vec![]) };
        open_vault(&blob, &self.key()?)
    }
    fn write(&self, all: &[Login]) -> Result<(), String> {
        let (key, iv): (_, [u8; 12]) = (self.key()?, random());
        let msg = serde_json::to_vec(all).map_err(|e| e.to_string())?;
        let sealed = Aes256Gcm::new(&key.into()).encrypt(&iv.into(), Payload { msg: &msg, aad: MAGIC }).map_err(|_| "Couldn’t encrypt the passwords.")?;
        let (body, tag) = sealed.split_at(sealed.len() - 16);
        replace(&self.dir.join("vault.bin"), &[MAGIC, &iv, tag, body].concat())
    }

    /// Everything except the passwords themselves.
    pub fn list(&self) -> Result<Vec<Login>, String> { let mut all = self.read()?; for l in &mut all { l.password.clear(); } all.sort_by_key(|l| (site(&l.url), l.username.clone())); Ok(all) }
    pub fn password(&self, id: &str) -> Result<String, String> { Ok(self.read()?.into_iter().find(|l| l.id == id).map(|l| l.password).unwrap_or_default()) }
    pub fn add(&self, url: &str, username: &str, password: &str) -> Result<(), String> {
        let mut all = self.read()?;
        all.push(login(url, "", username, password));
        self.write(&all)
    }
    pub fn remove(&self, id: &str) -> Result<(), String> { let mut all = self.read()?; all.retain(|l| l.id != id); self.write(&all) }

    /// Reads the CSV exports of Chrome, Edge, Brave, Opera, Firefox, Safari, Bitwarden and 1Password.
    pub fn import_csv(&self, text: &str) -> Result<usize, String> {
        let mut all = self.read()?;
        let before = all.len();
        for (url, name, username, password) in logins_in_csv(text)? {
            if password.is_empty() || all.iter().any(|l| l.url == url && l.username == username) { continue; }
            all.push(login(&url, &name, &username, &password));
        }
        self.write(&all)?;
        Ok(all.len() - before)
    }

    /// Takes over the vault of the Electron version of Link. That one stays as it is.
    pub fn bring_over(&self, old: &Path) -> Result<usize, String> {
        let Ok(blob) = std::fs::read(old.join("vault.bin")) else { return Ok(0) };
        let wrapped = std::fs::read(old.join("vault.key")).map_err(|e| e.to_string())?;
        let hex = os_key(&old.join("Local State")).and_then(|k| os_open(&k, &wrapped)).ok_or("The old passwords can’t be unlocked.")?;
        let key: Vec<u8> = hex.chunks(2).filter_map(|h| u8::from_str_radix(std::str::from_utf8(h).ok()?, 16).ok()).collect();
        let found = open_vault(&blob, &key.try_into().map_err(|_| "The old password key is damaged.")?)?;
        let mut all = self.read()?;
        let before = all.len();
        for l in found { if !all.iter().any(|a| a.url == l.url && a.username == l.username) { all.push(l); } }
        self.write(&all)?;
        Ok(all.len() - before)
    }
}

fn login(url: &str, name: &str, username: &str, password: &str) -> Login {
    let name = if name.is_empty() { site(url) } else { name.to_owned() };
    Login { id: crate::store::uid(), name, url: url.into(), username: username.into(), password: password.into(), created: crate::store::now() }
}
pub fn site(url: &str) -> String { let h = host(url); if h.is_empty() { host(&format!("https://{url}")) } else { h }.trim_start_matches("www.").to_owned() }

fn open_vault(blob: &[u8], key: &[u8; 32]) -> Result<Vec<Login>, String> {
    let rest = blob.strip_prefix(MAGIC).filter(|r| r.len() >= 28).ok_or("The password vault is damaged.")?;
    let (iv, tag, body): ([u8; 12], _, _) = (rest[..12].try_into().unwrap(), &rest[12..28], &rest[28..]);
    let msg = [body, tag].concat();
    let plain = Aes256Gcm::new(&(*key).into()).decrypt(&iv.into(), Payload { msg: &msg, aad: MAGIC }).map_err(|_| "The password vault is damaged.")?;
    serde_json::from_slice(&plain).map_err(|_| "The password vault is damaged.".into())
}

pub fn random<const N: usize>() -> [u8; N] {
    let mut b = [0; N];
    unsafe { BCryptGenRandom(None, &mut b, BCRYPT_USE_SYSTEM_PREFERRED_RNG).ok().expect("Windows gives random numbers") };
    b
}
fn replace(file: &Path, data: &[u8]) -> Result<(), String> {
    let tmp = file.with_extension("tmp");
    std::fs::write(&tmp, data).and_then(|_| std::fs::rename(&tmp, file)).map_err(|e| e.to_string())
}

/// Encrypts or decrypts with the key Windows keeps for this user account.
fn windows_crypt(data: &[u8], lock: bool) -> Option<Vec<u8>> {
    let input = CRYPT_INTEGER_BLOB { cbData: data.len() as u32, pbData: data.as_ptr() as *mut _ };
    let mut out = CRYPT_INTEGER_BLOB::default();
    unsafe {
        if lock { CryptProtectData(&input, PCWSTR::null(), None, None, None, CRYPTPROTECT_UI_FORBIDDEN, &mut out) } else { CryptUnprotectData(&input, None, None, None, None, CRYPTPROTECT_UI_FORBIDDEN, &mut out) }.ok()?;
        let result = std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec();
        LocalFree(Some(HLOCAL(out.pbData.cast())));
        Some(result)
    }
}
/// A short secret for the settings file, readable only by this Windows account.
pub fn lock_text(text: &str) -> Option<String> { if text.is_empty() { return Some(String::new()); } Some(format!("dpapi:{}", STANDARD.encode(windows_crypt(text.as_bytes(), true)?))) }
pub fn unlock_text(locked: &str) -> Option<String> { if locked.is_empty() { return Some(String::new()); } String::from_utf8(windows_crypt(&STANDARD.decode(locked.strip_prefix("dpapi:")?).ok()?, false)?).ok() }
/// The same from the Electron version of Link.
pub fn bring_over_text(old: &Path, locked: &str) -> Option<String> { String::from_utf8(os_open(&os_key(&old.join("Local State"))?, &STANDARD.decode(locked).ok()?)?).ok() }
/// The key a Chromium-based program uses for its files, from its "Local State" file.
pub fn os_key(local_state: &Path) -> Option<[u8; 32]> {
    let v: serde_json::Value = serde_json::from_slice(&std::fs::read(local_state).ok()?).ok()?;
    let raw = STANDARD.decode(v["os_crypt"]["encrypted_key"].as_str()?).ok()?;
    windows_crypt(raw.strip_prefix(b"DPAPI")?, false)?.try_into().ok()
}
/// Decrypts a value written with that key ("v10").
pub fn os_open(key: &[u8; 32], blob: &[u8]) -> Option<Vec<u8>> {
    let rest = blob.strip_prefix(b"v10").filter(|r| r.len() >= 28)?;
    let iv: [u8; 12] = rest[..12].try_into().ok()?;
    Aes256Gcm::new(&(*key).into()).decrypt(&iv.into(), &rest[12..]).ok()
}

fn csv(text: &str) -> Vec<Vec<String>> {
    let (mut out, mut row, mut field, mut quoted) = (vec![], vec![], String::new(), false);
    let mut it = text.trim_start_matches('\u{feff}').chars().peekable();
    while let Some(c) = it.next() {
        match c {
            '"' if quoted && it.peek() == Some(&'"') => { it.next(); field.push('"'); }
            '"' => quoted = !quoted,
            _ if quoted => field.push(c),
            ',' => row.push(std::mem::take(&mut field)),
            '\r' => {}
            '\n' => { row.push(std::mem::take(&mut field)); out.push(std::mem::take(&mut row)); }
            _ => field.push(c),
        }
    }
    if !field.is_empty() || !row.is_empty() { row.push(field); out.push(row); }
    out.retain(|r| r.iter().any(|f| !f.is_empty()));
    out
}
type Row = (String, String, String, String);
fn logins_in_csv(text: &str) -> Result<Vec<Row>, String> {
    let mut rows = csv(text).into_iter();
    let head: Vec<String> = rows.next().unwrap_or_default().iter().map(|h| h.trim().to_lowercase()).collect();
    let col = |names: &[&str]| head.iter().position(|h| names.contains(&h.as_str()));
    let (Some(url), Some(pass)) = (col(&["url", "login_uri", "website", "origin"]), col(&["password", "login_password"])) else {
        return Err("This file has no “url” and “password” columns. Export your passwords as CSV in your other browser first.".into());
    };
    let (user, name) = (col(&["username", "login_username", "user", "email"]), col(&["name", "title"]));
    let get = |r: &Vec<String>, i: Option<usize>| i.and_then(|i| r.get(i)).cloned().unwrap_or_default();
    Ok(rows.map(|r| (get(&r, Some(url)), get(&r, name), get(&r, user), get(&r, Some(pass)))).collect())
}

/// Copies a password so that Windows' clipboard history and cloud clipboard don't keep it.
pub fn copy_secret(text: &str) -> bool {
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::System::DataExchange::{CloseClipboard, EmptyClipboard, OpenClipboard, RegisterClipboardFormatW, SetClipboardData};
    use windows::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock};
    use windows::core::w;
    let put = |format: u32, bytes: &[u8]| unsafe {
        let Ok(m) = GlobalAlloc(GMEM_MOVEABLE, bytes.len()) else { return false };
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), GlobalLock(m).cast(), bytes.len());
        let _ = GlobalUnlock(m);
        SetClipboardData(format, Some(HANDLE(m.0))).is_ok()
    };
    let wide: Vec<u8> = text.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect();
    unsafe {
        if OpenClipboard(None).is_err() { return false; }
        let _ = EmptyClipboard();
        for name in [w!("ExcludeClipboardContentFromMonitorProcessing"), w!("CanIncludeInClipboardHistory"), w!("CanUploadToCloudClipboard")] { put(RegisterClipboardFormatW(name), &[0; 4]); }
        let ok = put(13, &wide); // CF_UNICODETEXT
        let _ = CloseClipboard();
        ok
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn temp() -> Vault { let d = std::env::temp_dir().join(format!("link-vault-{}", crate::store::uid())); std::fs::create_dir_all(&d).unwrap(); Vault::new(d) }

    #[test]
    fn keeps_passwords_encrypted_and_notices_changes() {
        let v = temp();
        v.add("https://www.a.test/login", "me", "s3cret-pässword").unwrap();
        let l = &v.list().unwrap()[0];
        assert_eq!((l.name.as_str(), l.username.as_str(), l.password.as_str()), ("a.test", "me", ""));
        assert_eq!(v.password(&l.id).unwrap(), "s3cret-pässword");
        let file = v.dir.join("vault.bin");
        let mut b = std::fs::read(&file).unwrap();
        assert!(!b.windows(6).any(|w| w == b"s3cret" || w == b"a.test"));
        *b.last_mut().unwrap() ^= 1;
        std::fs::write(&file, b).unwrap();
        assert!(v.read().is_err() && v.add("https://b.test", "x", "y").is_err());
        std::fs::remove_file(v.dir.join("vault.key")).unwrap();
        assert!(v.read().is_err() && !v.dir.join("vault.key").exists());
    }
    #[test]
    fn reads_csv_exports() {
        let v = temp();
        let text = "\u{feff}name,url,username,password,note\r\nA,https://a.test/,me,\"p,\"\"q\"\"\",\r\n\"x\ny\",https://b.test/,,pw,\r\nA,https://a.test/,me,other,\r\nC,https://c.test/,u,,\r\n";
        assert_eq!(v.import_csv(text).unwrap(), 2);
        let all = v.read().unwrap();
        assert_eq!((all[0].password.as_str(), all[1].name.as_str(), all[1].password.as_str()), ("p,\"q\"", "x\ny", "pw"));
        assert!(v.import_csv("a,b\n1,2").is_err());
        assert_eq!(v.import_csv("\"login_uri\",\"login_username\",\"login_password\"\nc.test,u,p").unwrap(), 1);
        assert_eq!(site("c.test"), "c.test");
    }
    #[test]
    fn takes_over_the_old_vault() {
        // The same files the Electron version writes.
        let (old, new) = (temp().dir, temp());
        let (os, key, iv): ([u8; 32], [u8; 32], [u8; 12]) = (random(), random(), random());
        let state = serde_json::json!({ "os_crypt": { "encrypted_key": STANDARD.encode([b"DPAPI", windows_crypt(&os, true).unwrap().as_slice()].concat()) } });
        std::fs::write(old.join("Local State"), state.to_string()).unwrap();
        let hex: String = key.iter().map(|b| format!("{b:02x}")).collect();
        let sealed = Aes256Gcm::new(&os.into()).encrypt(&iv.into(), hex.as_bytes()).unwrap();
        std::fs::write(old.join("vault.key"), [b"v10", &iv[..], &sealed].concat()).unwrap();
        let body = Aes256Gcm::new(&key.into()).encrypt(&iv.into(), Payload { msg: br#"[{"id":"1","name":"a","url":"https://a.test","username":"me","password":"old","created":5}]"#, aad: MAGIC }).unwrap();
        let (text, tag) = body.split_at(body.len() - 16);
        std::fs::write(old.join("vault.bin"), [MAGIC, &iv, tag, text].concat()).unwrap();
        assert_eq!(new.bring_over(&old).unwrap(), 1);
        assert_eq!(new.password("1").unwrap(), "old");
        assert_eq!(new.bring_over(&old).unwrap(), 0);
    }
}
