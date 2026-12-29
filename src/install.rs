//! Installing, updating and removing Link. The installer is link.exe itself under another name:
//! "Link-Setup-1.2.3.exe" puts a copy of itself in place, and also takes over from the Electron version.
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use base64::Engine as _;
use sha2::{Digest, Sha512};
use windows::Win32::Foundation::{CloseHandle, HWND, MAX_PATH};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree, IPersistFile};
use windows::Win32::System::Diagnostics::ToolHelp::{CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS};
use windows::Win32::System::Registry::*;
use windows::Win32::System::Threading::{OpenProcess, PROCESS_NAME_FORMAT, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW};
use windows::Win32::UI::Shell::{FOLDERID_Desktop, FOLDERID_Programs, IShellLinkW, KF_FLAG_DEFAULT, SHGetKnownFolderPath, ShellLink};
use windows::Win32::UI::WindowsAndMessaging::{IDCANCEL, IDYES, MB_ICONINFORMATION, MB_ICONWARNING, MB_OK, MB_OKCANCEL, MB_YESNO, MB_DEFBUTTON2, MESSAGEBOX_STYLE, MessageBoxW};
use windows::core::{GUID, HSTRING, Interface, PWSTR, w};

use crate::net;
use crate::system::set_value;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
const RELEASES: &str = "https://github.com/Alex666afk/link-browser/releases";

/// Where things go. The tests use a corner of their own.
struct Places { list: String, name: &'static str, folder: PathBuf, desktop: PathBuf, menu: PathBuf }
fn places() -> Places {
    #[cfg(feature = "testing")]
    if let Some(root) = std::env::var_os("LINK_TEST_ROOT").map(PathBuf::from) {
        return Places { list: r"Software\LinkTest\Uninstall".into(), name: "LinkBrowserTest", folder: root.join("Programs/Link"), desktop: root.join("desktop"), menu: root.join("menu") };
    }
    let known = |id: &GUID| unsafe { SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None).ok().map(|p| { let s = p.to_string().unwrap_or_default(); CoTaskMemFree(Some(p.0.cast())); PathBuf::from(s) }) }.unwrap_or_default();
    let local = std::env::var_os("LOCALAPPDATA").map(PathBuf::from).unwrap_or_default();
    Places { list: r"Software\Microsoft\Windows\CurrentVersion\Uninstall".into(), name: "LinkBrowser", folder: local.join(r"Programs\Link"), desktop: known(&FOLDERID_Desktop), menu: known(&FOLDERID_Programs) }
}

// ---------- the registry ----------
fn read_value(key: &str, name: &str) -> Option<String> {
    let mut buf = [0u16; 1024];
    let mut size = 2048u32;
    unsafe { RegGetValueW(HKEY_CURRENT_USER, &HSTRING::from(key), &HSTRING::from(name), RRF_RT_REG_SZ, None, Some(buf.as_mut_ptr().cast()), Some(&mut size)).ok().ok()?; }
    Some(String::from_utf16_lossy(&buf[..(size as usize / 2).saturating_sub(1)]))
}
fn keys(key: &str) -> Vec<String> {
    let mut out = vec![];
    unsafe {
        let mut h = HKEY::default();
        if RegOpenKeyExW(HKEY_CURRENT_USER, &HSTRING::from(key), None, KEY_READ, &mut h).is_err() { return out; }
        for i in 0.. {
            let mut name = [0u16; 256];
            let mut n = 256;
            if RegEnumKeyExW(h, i, Some(PWSTR(name.as_mut_ptr())), &mut n, None, None, None, None).is_err() { break; }
            out.push(String::from_utf16_lossy(&name[..n as usize]));
        }
        let _ = RegCloseKey(h);
    }
    out
}
fn drop_key(key: &str) { unsafe { let _ = RegDeleteTreeW(HKEY_CURRENT_USER, &HSTRING::from(key)); } }

/// The Electron version of Link: its folder, uninstaller and registry key.
struct Old { dir: PathBuf, uninstaller: PathBuf }
fn electron(p: &Places) -> Option<Old> {
    keys(&p.list).into_iter().filter(|k| k != p.name).find_map(|k| {
        let key = format!(r"{}\{k}", p.list);
        let version = read_value(&key, "DisplayName")?.strip_prefix("Link ")?.to_owned();
        if !version.starts_with(|c: char| c.is_ascii_digit()) { return None; }
        let command = read_value(&key, "UninstallString")?;
        let uninstaller = PathBuf::from(command.strip_prefix('"')?.split('"').next()?);
        (uninstaller.file_name()? == "Uninstall Link.exe" && uninstaller.is_file()).then(|| Old { dir: uninstaller.parent().unwrap().to_owned(), uninstaller })
    })
}
/// The folder this Link was installed to, if it was.
pub fn installed() -> Option<PathBuf> {
    let p = places();
    let dir = PathBuf::from(read_value(&format!(r"{}\{}", p.list, p.name), "InstallLocation")?);
    let me = std::env::current_exe().ok()?;
    same(me.parent()?, &dir).then_some(dir)
}
fn same(a: &Path, b: &Path) -> bool { matches!((a.canonicalize(), b.canonicalize()), (Ok(a), Ok(b)) if a == b) }

// ---------- doing it ----------
fn say(text: &str, style: MESSAGEBOX_STYLE) -> i32 { unsafe { MessageBoxW(Some(HWND::default()), &HSTRING::from(text), w!("Link"), style).0 } }

/// Is a program from this folder running?
fn is_running(dir: &Path) -> bool {
    let Ok(dir) = dir.canonicalize() else { return false };
    unsafe {
        let Ok(all) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else { return false };
        let mut e = PROCESSENTRY32W { dwSize: size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        let mut more = Process32FirstW(all, &mut e).is_ok();
        let mut found = false;
        while more && !found {
            if e.th32ProcessID != std::process::id() && String::from_utf16_lossy(&e.szExeFile).to_ascii_lowercase().starts_with("link.exe\0") && let Ok(p) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, e.th32ProcessID) {
                let mut buf = [0u16; MAX_PATH as usize * 4];
                let mut n = buf.len() as u32;
                if QueryFullProcessImageNameW(p, PROCESS_NAME_FORMAT(0), PWSTR(buf.as_mut_ptr()), &mut n).is_ok() { found = Path::new(&String::from_utf16_lossy(&buf[..n as usize])).parent().and_then(|d| d.canonicalize().ok()).is_some_and(|d| d == dir); }
                let _ = CloseHandle(p);
            }
            more = Process32NextW(all, &mut e).is_ok();
        }
        let _ = CloseHandle(all);
        found
    }
}
/// Waits until Link is closed. Never closes it: there may be private tabs or half-written text in it.
fn wait_until_closed(dir: &Path, quiet: bool) -> bool {
    for _ in 0..if quiet { 240 } else { 8 } { if !is_running(dir) { return true; } std::thread::sleep(Duration::from_millis(250)); }
    while !quiet && is_running(dir) { if say("Link is open. Close it first, then press OK.", MB_OKCANCEL | MB_ICONINFORMATION) == IDCANCEL.0 { return false; } }
    !is_running(dir)
}

fn shortcut(at: &Path, exe: &Path) -> windows::core::Result<()> {
    unsafe {
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
        link.SetPath(&HSTRING::from(exe))?;
        link.SetWorkingDirectory(&HSTRING::from(exe.parent().unwrap_or(exe)))?;
        link.SetDescription(w!("Browse the web"))?;
        link.cast::<IPersistFile>()?.Save(&HSTRING::from(at), true)
    }
}

/// True if this program was started to install Link rather than to use it.
pub fn wanted(exe: &Path, args: &[String]) -> bool { args.iter().any(|a| a == "--install") || exe.file_name().is_some_and(|n| n.to_string_lossy().to_ascii_lowercase().starts_with("link-setup")) }

pub fn install(args: &[String]) {
    let quiet = args.iter().any(|a| a == "/S");
    match put_in_place(quiet) {
        Ok(Some(exe)) => if !quiet || args.iter().any(|a| a == "--force-run") { let _ = Command::new(exe).spawn(); },
        Ok(None) => {}
        Err(e) => if !quiet { say(&format!("Link couldn’t be installed: {e}"), MB_OK | MB_ICONWARNING); },
    }
}
fn put_in_place(quiet: bool) -> Result<Option<PathBuf>, String> {
    unsafe { let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED); }
    let p = places();
    let key = format!(r"{}\{}", p.list, p.name);
    let old = electron(&p);
    let before = read_value(&key, "InstallLocation").map(PathBuf::from).filter(|d| d.is_dir());
    let first = before.is_none() && old.is_none();
    let dir = before.or_else(|| old.as_ref().map(|o| o.dir.clone())).unwrap_or_else(|| p.folder.clone());
    let (desktop, menu, exe) = (p.desktop.join("Link.lnk"), p.menu.join("Link.lnk"), dir.join("Link.exe"));
    if !wait_until_closed(&dir, quiet) { return Ok(None); }
    let had_desktop = desktop.exists();
    let text = |e: std::io::Error| e.to_string();
    // Everything new is on the disk before anything old goes away.
    let me = std::env::current_exe().map_err(text)?;
    let new = std::env::temp_dir().join(format!("Link-{}.exe", std::process::id()));
    std::fs::copy(&me, &new).map_err(text)?;
    if let Some(o) = &old {
        // The same way its own updates replace it: bookmarks, passwords and settings stay.
        let _ = Command::new(&o.uninstaller).args(["/S", "/KEEP_APP_DATA", "/currentuser"]).arg(format!("_?={}", o.dir.display())).status();
        let _ = std::fs::remove_file(&o.uninstaller);
    }
    std::fs::create_dir_all(&dir).map_err(text)?;
    let mut done = std::fs::copy(&new, &exe);
    for _ in 0..20 { if done.is_ok() { break; } std::thread::sleep(Duration::from_millis(250)); done = std::fs::copy(&new, &exe); }
    let size = done.map_err(text)?;
    let _ = std::fs::remove_file(new);
    let _ = std::fs::create_dir_all(&p.menu);
    let _ = shortcut(&menu, &exe);
    // If you deleted the one on your desktop, it stays deleted.
    if first || had_desktop { let _ = shortcut(&desktop, &exe); }
    for (name, value) in [("DisplayName", "Link".to_owned()), ("DisplayVersion", VERSION.into()), ("Publisher", "Link".into()), ("InstallLocation", dir.display().to_string()), ("DisplayIcon", exe.display().to_string()), ("UninstallString", format!("\"{}\" --uninstall", exe.display())), ("QuietUninstallString", format!("\"{}\" --uninstall /S", exe.display()))] {
        if !set_value(&key, name, &value) { return Err("Windows didn’t let it register itself.".into()); }
    }
    unsafe {
        let mut h = HKEY::default();
        if RegOpenKeyExW(HKEY_CURRENT_USER, &HSTRING::from(&key), None, KEY_WRITE, &mut h).is_ok() {
            for (name, v) in [("NoModify", 1u32), ("NoRepair", 1), ("EstimatedSize", (size / 1024) as u32)] { let _ = RegSetValueExW(h, &HSTRING::from(name), None, REG_DWORD, Some(&v.to_le_bytes())); }
            let _ = RegCloseKey(h);
        }
    }
    Ok(Some(exe))
}

pub fn uninstall(args: &[String], data: &Path) {
    let quiet = args.iter().any(|a| a == "/S");
    let p = places();
    let Some(dir) = installed() else { if !quiet { say("This Link isn’t installed, so there’s nothing to remove. You can delete the file.", MB_OK | MB_ICONINFORMATION); } return };
    if !quiet && say("Remove Link from this computer?", MB_YESNO | MB_ICONINFORMATION) != IDYES.0 { return; }
    if !wait_until_closed(&dir, quiet) { return; }
    let all = !quiet && say("Also delete your bookmarks, history, passwords and settings? This can’t be undone.", MB_YESNO | MB_ICONWARNING | MB_DEFBUTTON2) == IDYES.0;
    if all { let _ = std::fs::remove_dir_all(data); }
    for l in [p.desktop.join("Link.lnk"), p.menu.join("Link.lnk")] { let _ = std::fs::remove_file(l); }
    drop_key(&format!(r"{}\{}", p.list, p.name));
    #[cfg(feature = "testing")]
    if std::env::var_os("LINK_TEST_ROOT").is_some() { return remove_self(&dir); }
    crate::system::forget_default();
    remove_self(&dir);
}
/// A program can't delete itself while it runs. The folder only goes if nothing else is in it.
fn remove_self(dir: &Path) {
    use std::os::windows::process::CommandExt;
    let exe = dir.join("Link.exe");
    let _ = Command::new("cmd.exe").raw_arg(format!("/d /c ping 127.0.0.1 -n 4 >nul & del /q \"{}\" & rmdir \"{}\"", exe.display(), dir.display())).current_dir(std::env::temp_dir()).creation_flags(0x0800_0000).spawn();
}

// ---------- updates ----------
#[derive(Clone, Debug, PartialEq)]
pub enum Update { Unknown, Looking, Latest, Getting(String), Ready(String, PathBuf), Failed(String) }

fn numbers(v: &str) -> Option<[u32; 3]> { let v: Vec<u32> = v.trim().split('.').map(|p| p.parse().ok()).collect::<Option<_>>()?; v.try_into().ok() }
/// The version, file and checksum in the list that comes with every release.
fn offer(list: &str) -> Option<(String, String, Vec<u8>)> {
    let get = |k: &str| list.lines().find_map(|l| l.strip_prefix(k)).map(|v| v.trim().trim_matches(['\'', '"']).to_owned());
    let (version, file, sum) = (get("version:")?, get("path:")?, get("sha512:")?);
    // Only ever a file with exactly this name.
    (file == format!("Link-Setup-{version}.exe") && numbers(&version).is_some()).then_some(())?;
    Some((version, file, base64::engine::general_purpose::STANDARD.decode(sum).ok().filter(|s| s.len() == 64)?))
}
/// Looks for a newer Link and gets it. Waits, so not on the main thread.
pub fn look(dir: &Path, tell: impl Fn(Update)) {
    #[cfg(feature = "testing")]
    let base = std::env::var("LINK_RELEASES").unwrap_or_else(|_| RELEASES.into());
    #[cfg(not(feature = "testing"))]
    let base = RELEASES;
    let result = (|| {
        let list = net::get(&format!("{base}/latest/download/latest.yml"), Duration::from_secs(20))?;
        let (version, file, sum) = offer(&list).ok_or("The list of versions can’t be read.")?;
        if numbers(&version) <= numbers(VERSION) { return Ok(Update::Latest); }
        let (folder, target) = (dir.join("update"), dir.join("update").join(&file));
        let good = |b: &[u8]| Sha512::digest(b)[..] == sum[..];
        if !std::fs::read(&target).is_ok_and(|b| good(&b)) {
            tell(Update::Getting(version.clone()));
            let bytes = net::get_bytes(&format!("{base}/download/v{version}/{file}"), Duration::from_secs(900), 300)?;
            if !good(&bytes) { return Err("The new version arrived damaged.".to_owned()); }
            let _ = std::fs::remove_dir_all(&folder);
            std::fs::create_dir_all(&folder).and_then(|_| std::fs::write(&target, bytes)).map_err(|e| e.to_string())?;
        }
        Ok(Update::Ready(version, target))
    })();
    tell(result.unwrap_or_else(Update::Failed));
}
/// Starts the new version's installer. It waits until this Link is closed.
pub fn apply(setup: &Path, again: bool) { let mut c = Command::new(setup); c.args(["/S", "--updated"]); if again { c.arg("--force-run"); } let _ = c.spawn(); }

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reads_the_list_of_versions() {
        let sum = base64::engine::general_purpose::STANDARD.encode([7u8; 64]);
        let list = |v: &str, f: &str| format!("version: {v}\nfiles:\n  - url: {f}\n    sha512: x\n    size: 5\npath: {f}\nsha512: {sum}\nreleaseDate: '2026-12-29'\n");
        assert_eq!(offer(&list("1.2.0", "Link-Setup-1.2.0.exe")), Some(("1.2.0".into(), "Link-Setup-1.2.0.exe".into(), vec![7; 64])));
        assert_eq!(offer(&list("1.2.0", r"..\..\evil.exe")), None);
        assert_eq!(offer(&list("1.2", "Link-Setup-1.2.exe")), None);
        assert_eq!(offer("version: 1.2.0"), None);
        assert!(numbers("1.10.0") > numbers("1.9.9") && numbers("1.0.3") < numbers("1.1.0"));
    }
    #[test]
    fn knows_when_it_is_the_installer() {
        assert!(wanted(Path::new(r"C:\Downloads\Link-Setup-1.1.0.exe"), &[]) && wanted(Path::new(r"C:\Downloads\link-setup-1.1.0 (1).exe"), &[]));
        assert!(!wanted(Path::new(r"D:\Link\Link.exe"), &["https://a.test/Link-Setup".into()]));
    }
}
