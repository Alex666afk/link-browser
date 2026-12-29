//! Keyboard shortcuts. They work the same whether the page or Link itself has the focus.
use egui::Key;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    NewTab, PrivateTab, CloseTab, ReopenTab, NextTab, PrevTab, GoToTab(u8), Address, Reload, HardReload, Back, Forward, Home,
    Find, Print, SavePage, ZoomIn, ZoomOut, ZoomReset, Bookmark, Sidebar, Bookmarks, History, Downloads, Settings, DevTools, Fullscreen, Escape, Palette,
    Source, ClearData, Vpn, NewExit, Ultra, Passwords, Extensions, Import, Help, Theme, Duplicate, Mute, CloseOthers, SaveVideo,
}
use Action::*;

fn pick(key: Key, ctrl: bool, shift: bool, alt: bool) -> Option<Action> {
    Some(match (key, ctrl, shift, alt) {
        (Key::T, true, false, false) => NewTab,
        (Key::T, true, true, false) => ReopenTab,
        (Key::N, true, true, false) => PrivateTab,
        (Key::N, true, false, false) => NewTab,
        (Key::W, true, false, false) | (Key::F4, true, false, false) => CloseTab,
        (Key::Tab, true, false, false) | (Key::PageDown, true, false, false) => NextTab,
        (Key::Tab, true, true, false) | (Key::PageUp, true, false, false) => PrevTab,
        (Key::L, true, false, false) | (Key::F6, false, false, false) | (Key::D, false, false, true) => Address,
        (Key::R, true, false, false) | (Key::F5, false, false, false) => Reload,
        (Key::R, true, true, false) | (Key::F5, true, false, false) | (Key::F5, false, true, false) => HardReload,
        (Key::ArrowLeft, false, false, true) => Back,
        (Key::ArrowRight, false, false, true) => Forward,
        (Key::Home, false, false, true) => Home,
        (Key::F, true, false, false) | (Key::F3, false, false, false) => Find,
        (Key::P, true, false, false) => Print,
        (Key::S, true, false, false) => SavePage,
        (Key::Equals | Key::Plus, true, _, false) => ZoomIn,
        (Key::Minus, true, _, false) => ZoomOut,
        (Key::Num0, true, false, false) => ZoomReset,
        (Key::D, true, false, false) => Bookmark,
        (Key::B, true, false, false) => Sidebar,
        (Key::O, true, true, false) => Bookmarks,
        (Key::H, true, false, false) => History,
        (Key::J, true, false, false) => Downloads,
        (Key::Comma, true, false, false) => Settings,
        (Key::U, true, false, false) => Source,
        (Key::Delete, true, true, false) => ClearData,
        (Key::F1, false, false, false) => Help,
        (Key::I, true, true, false) | (Key::F12, false, false, false) => DevTools,
        (Key::F11, false, false, false) => Fullscreen,
        (Key::E, true, false, false) | (Key::K, true, false, false) => Palette,
        (Key::Num1, true, false, false) => GoToTab(1), (Key::Num2, true, false, false) => GoToTab(2), (Key::Num3, true, false, false) => GoToTab(3),
        (Key::Num4, true, false, false) => GoToTab(4), (Key::Num5, true, false, false) => GoToTab(5), (Key::Num6, true, false, false) => GoToTab(6),
        (Key::Num7, true, false, false) => GoToTab(7), (Key::Num8, true, false, false) => GoToTab(8), (Key::Num9, true, false, false) => GoToTab(9),
        _ => return None,
    })
}

/// From a Windows key code, while a page has the focus.
pub fn from_vk(vk: u32, ctrl: bool, shift: bool, alt: bool) -> Option<Action> {
    if ctrl && alt { return None; } // AltGr types characters
    let key = match vk {
        0x30..=0x39 => [Key::Num0, Key::Num1, Key::Num2, Key::Num3, Key::Num4, Key::Num5, Key::Num6, Key::Num7, Key::Num8, Key::Num9][(vk - 0x30) as usize],
        0x41..=0x5a => Key::from_name(&char::from(vk as u8).to_string())?,
        0x70..=0x7b => [Key::F1, Key::F2, Key::F3, Key::F4, Key::F5, Key::F6, Key::F7, Key::F8, Key::F9, Key::F10, Key::F11, Key::F12][(vk - 0x70) as usize],
        0x09 => Key::Tab, 0x2e => Key::Delete, 0x21 => Key::PageUp, 0x22 => Key::PageDown, 0x24 => Key::Home, 0x25 => Key::ArrowLeft, 0x27 => Key::ArrowRight,
        0xbb | 0x6b => Key::Equals, 0xbd | 0x6d => Key::Minus, 0xbc => Key::Comma,
        _ => return None,
    };
    pick(key, ctrl, shift, alt)
}

/// Takes the shortcuts out of what Link itself received this frame.
pub fn from_input(input: &mut egui::InputState) -> Vec<Action> {
    let mut out = vec![];
    input.events.retain(|e| match e {
        egui::Event::Key { key, pressed: true, modifiers: m, .. } => match pick(*key, m.ctrl, m.shift, m.alt) {
            Some(a) if !(m.ctrl && m.alt) => { out.push(a); false }
            _ => true,
        },
        _ => true,
    });
    out
}
