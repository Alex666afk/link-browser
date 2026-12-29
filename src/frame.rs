//! The window: Link draws its own title bar, while Windows keeps handling the edges, snapping and the
//! shadow. Also passes on links from a second start of Link.
use std::cell::RefCell;
use std::path::Path;

use windows::Win32::Foundation::{HANDLE, HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::Graphics::Dwm::{DWMWA_USE_IMMERSIVE_DARK_MODE, DwmSetWindowAttribute};
use windows::Win32::Graphics::Gdi::ScreenToClient;
use windows::Win32::System::DataExchange::COPYDATASTRUCT;
use windows::Win32::UI::HiDpi::{GetDpiForWindow, GetSystemMetricsForDpi};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, SetFocus, VK_LBUTTON};
use windows::Win32::UI::Shell::{DefSubclassProc, SetWindowSubclass};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{BOOL, PCWSTR, w};

thread_local!(static LINKS: RefCell<(Vec<String>, Option<egui::Context>)> = const { RefCell::new((vec![], None)) });

pub fn install(window: HWND, ctx: egui::Context, dark: bool) {
    LINKS.with(|l| l.borrow_mut().1 = Some(ctx));
    unsafe {
        let _ = SetWindowSubclass(window, Some(proc), 1, 0);
        let _ = SetPropW(window, MARK, Some(HANDLE(MAGIC as *mut _)));
        let on = BOOL::from(dark);
        let _ = DwmSetWindowAttribute(window, DWMWA_USE_IMMERSIVE_DARK_MODE, (&raw const on).cast(), 4);
        let _ = SetWindowPos(window, None, 0, 0, 0, 0, SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
    }
}
/// Links another start of Link sent here.
pub fn take_links() -> Vec<String> { LINKS.with(|l| std::mem::take(&mut l.borrow_mut().0)) }
/// Gives the keyboard back to Link's own controls after a page had it.
pub fn focus(window: HWND) { unsafe { let _ = SetFocus(Some(window)); } }

/// Where the left mouse button is held down, or was pressed since the last time this was asked, if
/// that's inside Link's window. Pages don't tell Link about clicks, so this is how an open menu
/// finds out you clicked beside it.
pub fn pressed_at(window: HWND) -> Option<[i32; 2]> { unsafe {
    if GetAsyncKeyState(VK_LBUTTON.0 as i32) == 0 { return None; }
    let mut p = POINT::default();
    GetCursorPos(&mut p).ok()?;
    if GetAncestor(WindowFromPoint(p), GA_ROOT) != window { return None; }
    let _ = ScreenToClient(window, &mut p);
    Some([p.x, p.y])
} }

unsafe extern "system" fn proc(h: HWND, m: u32, w: WPARAM, l: LPARAM, _: usize, _: usize) -> LRESULT { unsafe {
    let edge = || { let d = GetDpiForWindow(h); GetSystemMetricsForDpi(SM_CYSIZEFRAME, d) + GetSystemMetricsForDpi(SM_CXPADDEDBORDER, d) };
    match m {
        // The page starts at the very top of the window; the other three edges stay as Windows has them.
        WM_NCCALCSIZE if w.0 != 0 => {
            let rect = &mut (*(l.0 as *mut NCCALCSIZE_PARAMS)).rgrc[0];
            let top = rect.top;
            let result = DefSubclassProc(h, m, w, l);
            rect.top = top + if IsZoomed(h).as_bool() { edge() } else { 0 };
            result
        }
        WM_NCHITTEST => {
            let result = DefSubclassProc(h, m, w, l);
            if result.0 != HTCLIENT as isize || IsZoomed(h).as_bool() { return result; }
            let mut p = POINT { x: (l.0 & 0xffff) as i16 as i32, y: ((l.0 >> 16) & 0xffff) as i16 as i32 };
            let _ = ScreenToClient(h, &mut p);
            if p.y < edge() / 2 { LRESULT(HTTOP as isize) } else { result }
        }
        WM_COPYDATA => {
            let data = &*(l.0 as *const COPYDATASTRUCT);
            if data.dwData != MAGIC || data.lpData.is_null() { return DefSubclassProc(h, m, w, l); }
            let bytes = std::slice::from_raw_parts(data.lpData.cast::<u8>(), data.cbData as usize);
            let links: Vec<String> = String::from_utf8_lossy(bytes).lines().filter_map(to_link).collect();
            LINKS.with(|q| { let q = &mut *q.borrow_mut(); q.0.extend(links); if let Some(c) = &q.1 { c.request_repaint(); } });
            if IsIconic(h).as_bool() { let _ = ShowWindow(h, SW_RESTORE); }
            let _ = SetForegroundWindow(h);
            LRESULT(1)
        }
        _ => DefSubclassProc(h, m, w, l),
    }
} }

const MAGIC: usize = 0x4c49_4e4b;
/// Marks Link's window, so nothing is sent to another program that got the same window number.
const MARK: PCWSTR = w!("LinkBrowser");
/// What Link was asked to open: a web address, or a file that a page can show.
pub fn to_link(s: &str) -> Option<String> {
    let low = s.to_ascii_lowercase();
    if ["https://", "http://", "file:///"].iter().any(|p| low.starts_with(p)) { return Some(s.to_owned()); }
    let path = Path::new(s);
    let shown = path.extension().and_then(|e| e.to_str()).is_some_and(|e| ["html", "htm", "xhtml", "mhtml", "pdf", "svg", "txt", "png", "jpg", "jpeg", "gif", "webp"].contains(&e.to_ascii_lowercase().as_str()));
    if !shown || !path.is_file() { return None; }
    url::Url::from_file_path(std::path::absolute(path).ok()?).ok().map(String::from)
}

/// If Link already runs with this data, hands it the links and returns true.
pub fn hand_over(dir: &Path, links: &[String]) -> bool {
    let Some(h) = std::fs::read_to_string(dir.join("window")).ok().and_then(|s| s.trim().parse::<isize>().ok()) else { return false };
    let window = HWND(h as *mut _);
    unsafe {
        if !IsWindow(Some(window)).as_bool() || GetPropW(window, MARK).0 as usize != MAGIC { return false; }
        let mut pid = 0;
        GetWindowThreadProcessId(window, Some(&mut pid));
        let _ = AllowSetForegroundWindow(pid);
        let text = links.join("\n");
        let data = COPYDATASTRUCT { dwData: MAGIC, cbData: text.len() as u32, lpData: text.as_ptr() as *mut _ };
        SendMessageTimeoutW(window, WM_COPYDATA, WPARAM(0), LPARAM(&raw const data as isize), SMTO_ABORTIFHUNG, 3000, None).0 == 1
    }
}
pub fn remember(dir: &Path, window: HWND) { let _ = std::fs::write(dir.join("window"), (window.0 as isize).to_string()); }
