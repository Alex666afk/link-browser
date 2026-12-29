//! Things Link asks Windows for: choosing files, and being the default browser.
use std::path::{Path, PathBuf};

use windows::Win32::Foundation::HWND;
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize};
use windows::Win32::System::Registry::{HKEY, HKEY_CURRENT_USER, KEY_WRITE, REG_OPTION_NON_VOLATILE, REG_SZ, RegCloseKey, RegCreateKeyExW, RegSetValueExW};
use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
use windows::Win32::UI::Shell::{FOS_FORCEFILESYSTEM, FOS_PICKFOLDERS, FileOpenDialog, IFileOpenDialog, SHCNE_ASSOCCHANGED, SHCNF_IDLIST, SHChangeNotify, SIGDN_FILESYSPATH, ShellExecuteW};
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
use windows::core::{HSTRING, PCWSTR, w};

/// Asks for a file, or for a folder if there is no filter ("*.html;*.htm"). Waits, so not on the main thread.
pub fn choose(window: isize, title: &str, filter: Option<(&str, &str)>) -> Option<PathBuf> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let result = (|| -> windows::core::Result<PathBuf> {
            let d: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)?;
            d.SetTitle(&HSTRING::from(title))?;
            let options = d.GetOptions()? | FOS_FORCEFILESYSTEM;
            if let Some((name, pattern)) = filter {
                let (name, pattern) = (HSTRING::from(name), HSTRING::from(pattern));
                d.SetFileTypes(&[COMDLG_FILTERSPEC { pszName: PCWSTR(name.as_ptr()), pszSpec: PCWSTR(pattern.as_ptr()) }, COMDLG_FILTERSPEC { pszName: w!("All files"), pszSpec: w!("*.*") }])?;
                d.SetOptions(options)?;
            } else { d.SetOptions(options | FOS_PICKFOLDERS)?; }
            d.Show(Some(HWND(window as *mut _)))?;
            let p = d.GetResult()?.GetDisplayName(SIGDN_FILESYSPATH)?;
            let path = PathBuf::from(p.to_string().unwrap_or_default());
            CoTaskMemFree(Some(p.0.cast()));
            Ok(path)
        })();
        CoUninitialize();
        result.ok()
    }
}

/// Opens a file, folder or settings page the way Windows does.
pub fn open(what: &str) { unsafe { ShellExecuteW(None, w!("open"), &HSTRING::from(what), None, None, SW_SHOWNORMAL); } }

/// "Forget everything when Link closes": the web engine still uses its files at that moment, so a copy of
/// Link without a window waits for it and deletes them. A note says it still has to happen.
pub fn forget_later(dir: &Path) {
    let _ = std::fs::write(dir.join("forget"), "");
    if let Ok(exe) = std::env::current_exe() { let _ = std::process::Command::new(exe).arg("--forget").arg(dir).arg(std::process::id().to_string()).spawn(); }
}
pub fn forget(dir: &Path) {
    if !dir.join("forget").exists() { return; }
    let _ = std::fs::remove_dir_all(dir.join("icons"));
    let (web, gone) = (dir.join("web"), dir.join(format!("web-gone-{}", crate::store::uid())));
    for _ in 0..40 {
        // Moving it first means a Link you start right away never sees half of it.
        if !web.exists() || std::fs::rename(&web, &gone).is_ok() { let _ = std::fs::remove_file(dir.join("forget")); break; }
        std::thread::sleep(std::time::Duration::from_millis(250));
    }
    for old in std::fs::read_dir(dir).into_iter().flatten().flatten().filter(|e| e.file_name().to_string_lossy().starts_with("web-gone-")) { let _ = std::fs::remove_dir_all(old.path()); }
}

/// Writes one text value for this user account.
pub fn set_value(key: &str, name: &str, value: &str) -> bool {
    unsafe {
        let mut h = HKEY::default();
        if RegCreateKeyExW(HKEY_CURRENT_USER, &HSTRING::from(key), None, None, REG_OPTION_NON_VOLATILE, KEY_WRITE, None, &mut h, None).is_err() { return false; }
        let bytes: Vec<u8> = value.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect();
        let ok = RegSetValueExW(h, &HSTRING::from(name), None, REG_SZ, Some(&bytes)).is_ok();
        let _ = RegCloseKey(h);
        ok
    }
}

/// What Windows needs to know to offer Link under "Default apps": (key, name, value).
fn browser_entries(exe: &Path) -> Vec<(String, &'static str, String)> {
    let (exe, class, client) = (exe.display().to_string(), r"Software\Classes\LinkHTML", r"Software\Clients\StartMenuInternet\LinkBrowser");
    let (run, icon) = (format!("\"{exe}\" \"%1\""), format!("{exe},0"));
    let mut v = vec![
        (class.to_owned(), "", "Web page".to_owned()), (format!(r"{class}\DefaultIcon"), "", icon.clone()), (format!(r"{class}\shell\open\command"), "", run),
        (client.to_owned(), "", "Link".to_owned()), (format!(r"{client}\DefaultIcon"), "", icon.clone()), (format!(r"{client}\shell\open\command"), "", format!("\"{exe}\"")),
        (format!(r"{client}\Capabilities"), "ApplicationName", "Link".to_owned()), (format!(r"{client}\Capabilities"), "ApplicationDescription", "A fast, private web browser.".to_owned()), (format!(r"{client}\Capabilities"), "ApplicationIcon", icon),
        (r"Software\RegisteredApplications".to_owned(), "Link Browser", format!(r"{client}\Capabilities")),
    ];
    for k in ["http", "https"] { v.push((format!(r"{client}\Capabilities\URLAssociations"), k, "LinkHTML".into())); }
    for k in [".htm", ".html"] { v.push((format!(r"{client}\Capabilities\FileAssociations"), k, "LinkHTML".into())); }
    v
}
/// Takes that back when Link is removed.
pub fn forget_default() {
    use windows::Win32::System::Registry::{RegDeleteKeyValueW, RegDeleteTreeW};
    unsafe {
        for k in [r"Software\Classes\LinkHTML", r"Software\Clients\StartMenuInternet\LinkBrowser"] { let _ = RegDeleteTreeW(HKEY_CURRENT_USER, &HSTRING::from(k)); }
        let _ = RegDeleteKeyValueW(HKEY_CURRENT_USER, w!(r"Software\RegisteredApplications"), w!("Link Browser"));
    }
}
/// Tells Windows Link is a browser and opens the page where you choose it. Only you can do the last step.
pub fn offer_as_default() -> bool {
    let Ok(exe) = std::env::current_exe() else { return false };
    let ok = browser_entries(&exe).iter().all(|(key, name, value)| set_value(key, name, value));
    unsafe { SHChangeNotify(SHCNE_ASSOCCHANGED, SHCNF_IDLIST, None, None); }
    open("ms-settings:defaultapps");
    ok
}

/// Is a game, film or presentation filling the screen right now?
pub fn screen_is_taken() -> bool {
    use windows::Win32::UI::Shell::{QUNS_BUSY, QUNS_PRESENTATION_MODE, QUNS_RUNNING_D3D_FULL_SCREEN, SHQueryUserNotificationState};
    #[cfg(feature = "testing")]
    if let Ok(s) = std::env::var("LINK_SCREEN") { return s == "taken"; }
    unsafe { SHQueryUserNotificationState() }.is_ok_and(|s| [QUNS_BUSY, QUNS_PRESENTATION_MODE, QUNS_RUNNING_D3D_FULL_SCREEN].contains(&s))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn forgets_only_when_asked() {
        let d = std::env::temp_dir().join(format!("link-forget-{}", crate::store::uid()));
        for f in ["web/Cookies", "web-gone-1/x", "icons/a.png", "bookmarks.json"] { let f = d.join(f); std::fs::create_dir_all(f.parent().unwrap()).unwrap(); std::fs::write(f, "x").unwrap(); }
        forget(&d);
        assert!(d.join("web/Cookies").exists());
        std::fs::write(d.join("forget"), "").unwrap();
        forget(&d);
        let left: Vec<_> = std::fs::read_dir(&d).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
        assert_eq!(left, ["bookmarks.json"]);
        std::fs::remove_dir_all(d).unwrap();
    }
    #[test]
    fn registers_only_its_own_keys() {
        let v = browser_entries(Path::new(r"C:\x y\link.exe"));
        assert!(v.iter().all(|(k, n, _)| k.contains("LinkHTML") || k.contains("LinkBrowser") || (k.ends_with("RegisteredApplications") && *n == "Link Browser")));
        assert!(v.iter().any(|(k, _, d)| k.ends_with(r"LinkHTML\shell\open\command") && d == "\"C:\\x y\\link.exe\" \"%1\""));
    }
}
