#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
//! Link, a web browser. Written in Rust; pages are drawn by the web engine that comes with Windows.
mod app;
mod block;
mod cap;
mod cards;
#[cfg(feature = "testing")]
mod control;
mod data;
mod engine;
mod extensions;
mod frame;
mod icons;
mod import;
mod install;
mod light;
mod net;
mod palette;
mod ram;
mod search;
mod settings;
mod shortcuts;
mod store;
mod system;
mod theme;
mod vault;
mod video;
mod view;
mod vpn;

use std::path::PathBuf;

use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use windows::Win32::Foundation::HWND;

struct Shell {
    app: app::App,
    #[cfg(feature = "testing")]
    control: Option<control::Control>,
}

impl eframe::App for Shell {
    fn logic(&mut self, _ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.app.tick();
        #[cfg(feature = "testing")]
        if let Some(c) = &mut self.control { c.tick(&mut self.app); }
    }
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) { self.app.draw(ui); }
    #[cfg(feature = "testing")]
    fn raw_input_hook(&mut self, _ctx: &egui::Context, input: &mut egui::RawInput) { if let Some(c) = &mut self.control { c.input(input); } }
    /// Puts the page where the window has room for it, with holes for the menus in front of it.
    fn output_hook(&mut self, ctx: &egui::Context, output: &mut egui::FullOutput) {
        let Some(page) = self.app.current().and_then(|t| t.page.as_ref()) else { return };
        let Some(view) = output.platform_output.embedded_views.iter().find(|v| v.id == view::page_id()) else { return page.hide() };
        let k = ctx.pixels_per_point();
        let px = |r: &egui::Rect| { let (a, b) = ((r.min * k).round(), (r.max * k).round()); [a.x as i32, a.y as i32, (b.x - a.x) as i32, (b.y - a.y) as i32] };
        page.show(px(&view.visible), view.egui_paint_areas.iter().map(px).collect());
        if let (Some(page), Some(r)) = (self.app.page_of_extension(), &self.app.extension_rect) { if page.show(px(r), vec![]) { page.raise(); } }
    }
    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.app.finish();
        if self.app.restart && let Ok(exe) = std::env::current_exe() {
            let _ = std::process::Command::new(exe).args(std::env::args_os().skip(1).filter(|a| frame::to_link(&a.to_string_lossy()).is_none())).arg("--after").arg(std::process::id().to_string()).spawn();
        }
    }
}

fn main() -> eframe::Result {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().is_some_and(|a| a == "--forget") { wait_for(args.get(2)); system::forget(std::path::Path::new(args.get(1).map_or("", |a| a))); return Ok(()); }
    if std::env::current_exe().is_ok_and(|e| install::wanted(&e, &args)) { install::install(&args); return Ok(()); }
    let links: Vec<String> = args.iter().filter_map(|a| frame::to_link(a)).collect();
    let roaming = std::env::var_os("APPDATA").map(PathBuf::from).unwrap_or_default();
    let given = args.iter().find_map(|a| a.strip_prefix("--data=")).map(PathBuf::from);
    let old = if given.is_some() { std::env::var_os("LINK_OLD_DATA").map(PathBuf::from) } else { Some(roaming.join("Link")) };
    let dir = given.unwrap_or_else(|| std::env::var_os("LOCALAPPDATA").map(PathBuf::from).unwrap_or(roaming).join("Link Browser"));
    if args.iter().any(|a| a == "--uninstall") { install::uninstall(&args, &dir); return Ok(()); }
    if let Some(i) = args.iter().position(|a| a == "--after") { wait_for(args.get(i + 1)); }
    else if frame::hand_over(&dir, &links) { return Ok(()); }
    // In case the computer was turned off before "forget everything" was done.
    system::forget(&dir);

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default().with_title("Link").with_app_id("Link").with_inner_size([1280.0, 820.0]).with_min_inner_size([640.0, 400.0]).with_icon(icon()),
        renderer: eframe::Renderer::Glow,
        ..Default::default()
    };
    // Test windows stay behind whatever you're doing.
    #[cfg(feature = "testing")]
    let options = eframe::NativeOptions { viewport: options.viewport.with_active(false), ..options };
    eframe::run_native("Link", options, Box::new(move |cc| {
        let RawWindowHandle::Win32(h) = cc.window_handle()?.as_raw() else { return Err("Link needs Windows".into()) };
        let window = HWND(h.hwnd.get() as *mut _);
        let store = store::Store::open(dir.clone(), old);
        frame::remember(&dir, window);
        #[cfg(feature = "testing")]
        unsafe { use windows::Win32::UI::WindowsAndMessaging::*; let _ = SetWindowPos(window, Some(HWND_BOTTOM), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE); }
        Ok(Box::new(Shell {
            app: app::App::new(cc.egui_ctx.clone(), window, store, links),
            #[cfg(feature = "testing")]
            control: control::Control::start(cc.egui_ctx.clone()),
        }))
    }))
}

/// Restarting: the web engine of the old Link has to be gone first, or its settings would stay.
fn wait_for(pid: Option<&String>) {
    use windows::Win32::System::Threading::{OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject};
    let Some(pid) = pid.and_then(|p| p.parse().ok()) else { return };
    unsafe { if let Ok(p) = OpenProcess(PROCESS_SYNCHRONIZE, false, pid) { WaitForSingleObject(p, 10_000); let _ = windows::Win32::Foundation::CloseHandle(p); } }
    std::thread::sleep(std::time::Duration::from_millis(1500));
}

fn icon() -> egui::IconData {
    let i = image::load_from_memory(include_bytes!("../assets/icon.png")).map(|i| i.resize(256, 256, image::imageops::FilterType::Lanczos3).to_rgba8()).unwrap_or_default();
    egui::IconData { width: i.width(), height: i.height(), rgba: i.into_raw() }
}
