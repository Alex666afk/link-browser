//! Lets the tests look at Link and use it like a person would. Only built with `--features testing`.
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::sync::mpsc::{Receiver, Sender, channel};

use serde_json::{Value, json};

use crate::app::App;

pub struct Control { asked: Receiver<(Value, Sender<Value>)>, events: Vec<Vec<egui::Event>> }

impl Control {
    pub fn start(ctx: egui::Context) -> Option<Self> {
        let port: u16 = std::env::var("LINK_CONTROL").ok()?.parse().ok()?;
        let (send, asked) = channel();
        let listener = TcpListener::bind(("127.0.0.1", port)).ok()?;
        std::thread::spawn(move || for s in listener.incoming().flatten() {
            let (send, ctx) = (send.clone(), ctx.clone());
            std::thread::spawn(move || {
                let Ok(copy) = s.try_clone() else { return };
                let mut out = copy;
                for l in BufReader::new(s).lines().map_while(Result::ok) {
                    let Ok(v) = serde_json::from_str(&l) else { continue };
                    let (reply, answer) = channel();
                    if send.send((v, reply)).is_err() { return; }
                    ctx.request_repaint();
                    if let Ok(v) = answer.recv() { let _ = writeln!(out, "{v}"); }
                }
            });
        });
        Some(Self { asked, events: vec![] })
    }

    pub fn input(&mut self, input: &mut egui::RawInput) {
        if !self.events.is_empty() { input.focused = true; input.events.extend(self.events.remove(0)); }
    }

    pub fn tick(&mut self, app: &mut App) {
        if !self.events.is_empty() { app.ctx.request_repaint(); }
        while let Ok((v, reply)) = self.asked.try_recv() {
            let none = egui::Modifiers::NONE;
            let answer = match v["do"].as_str().unwrap_or("") {
                "click" => {
                    let pos = egui::pos2(v["x"].as_f64().unwrap_or(0.0) as f32, v["y"].as_f64().unwrap_or(0.0) as f32);
                    let button = match v["button"].as_str() { Some("right") => egui::PointerButton::Secondary, Some("middle") => egui::PointerButton::Middle, _ => egui::PointerButton::Primary };
                    let m = |pressed| egui::Event::PointerButton { pos, button, pressed, modifiers: none };
                    self.events.extend([vec![egui::Event::PointerMoved(pos)], vec![m(true)], vec![m(false)], vec![]]);
                    Value::Null
                }
                // Clicks the n-th thing with this name.
                "press" => {
                    let marks: Vec<(String, egui::Rect)> = app.ctx.data(|d| d.get_temp(egui::Id::unique("marks"))).unwrap_or_default();
                    let name = v["name"].as_str().unwrap_or("");
                    match marks.iter().filter(|(l, _)| l == name).nth(v["n"].as_u64().unwrap_or(0) as usize) {
                        Some((_, r)) => {
                            let (pos, button) = (r.center(), if v["button"] == "right" { egui::PointerButton::Secondary } else { egui::PointerButton::Primary });
                            let m = |pressed| egui::Event::PointerButton { pos, button, pressed, modifiers: none };
                            self.events.extend([vec![egui::Event::PointerMoved(pos)], vec![m(true)], vec![m(false)], vec![]]);
                            json!(true)
                        }
                        None => json!(marks.into_iter().map(|(l, _)| l).collect::<Vec<_>>()),
                    }
                }
                "see" => json!(app.ctx.data(|d| d.get_temp::<Vec<(String, egui::Rect)>>(egui::Id::unique("marks"))).unwrap_or_default().into_iter().map(|(l, _)| l).collect::<Vec<_>>()),
                "drag" => {
                    let at = |k: &str| egui::pos2(v[k][0].as_f64().unwrap_or(0.0) as f32, v[k][1].as_f64().unwrap_or(0.0) as f32);
                    let (from, to) = (at("from"), at("to"));
                    let button = |pos, pressed| egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: none };
                    self.events.extend([vec![egui::Event::PointerMoved(from)], vec![button(from, true)]]);
                    self.events.extend((1..=10).map(|i| vec![egui::Event::PointerMoved(from + (to - from) * (i as f32 / 10.0))]));
                    self.events.extend([vec![], vec![button(to, false)], vec![]]);
                    Value::Null
                }
                "scroll" => { self.events.push(vec![egui::Event::PointerMoved(egui::pos2(800.0, 500.0)), egui::Event::MouseWheel { unit: egui::MouseWheelUnit::Point, delta: egui::vec2(0.0, -v["by"].as_f64().unwrap_or(0.0) as f32), modifiers: none, phase: egui::TouchPhase::Move, source: egui::MouseWheelSource::Unknown }]); Value::Null }
                "read" => { app.read_file(match v["what"].as_str() { Some("Bookmarks") => crate::data::File::Bookmarks, Some("Cookies") => crate::data::File::Cookies, Some("Extension") => crate::data::File::Extension, _ => crate::data::File::Passwords }, v["path"].as_str().unwrap_or("").into()); Value::Null }
                "vpn" => { let new: crate::store::Vpn = serde_json::from_value(v["vpn"].clone()).unwrap_or_default(); app.change_vpn(|s| *s = new); Value::Null }
                "move" => { self.events.push(vec![egui::Event::PointerMoved(egui::pos2(v["x"].as_f64().unwrap_or(0.0) as f32, v["y"].as_f64().unwrap_or(0.0) as f32))]); Value::Null }
                "type" => { self.events.push(vec![egui::Event::Text(v["text"].as_str().unwrap_or("").into())]); Value::Null }
                "key" => {
                    let modifiers = egui::Modifiers { ctrl: v["ctrl"] == true, shift: v["shift"] == true, alt: v["alt"] == true, command: v["ctrl"] == true, mac_cmd: false };
                    if let Some(key) = egui::Key::from_name(v["key"].as_str().unwrap_or("")) {
                        let e = |pressed| egui::Event::Key { key, physical_key: None, pressed, repeat: false, modifiers };
                        self.events.extend([vec![e(true)], vec![e(false)]]);
                    }
                    Value::Null
                }
                "open" => { let list: Vec<String> = serde_json::from_value(v["urls"].clone()).unwrap_or_default(); if v["background"] == true { app.open_all(list.into_iter().map(|u| (u, None)).collect(), true); } else { app.open_links(list); } Value::Null }
                "one" => { app.open(crate::app::Open { url: v["url"].as_str().unwrap_or("").into(), background: v["background"] == true, private: v["private"] == true, ..Default::default() }); Value::Null }
                "go" => { app.go(v["url"].as_str().unwrap_or("")); Value::Null }
                "tab" => { if let Some(t) = app.tabs.get(v["n"].as_u64().unwrap_or(0) as usize) { let id = t.id; app.activate(id); } Value::Null }
                "back" => { app.back(); Value::Null }
                "forward" => { app.forward(); Value::Null }
                "answer" => { if !app.asks.is_empty() { app.answer(0, v["yes"] == true); } Value::Null }
                "cdp" => {
                    let i = v["n"].as_u64().unwrap_or(0) as usize;
                    if let Some(p) = app.tabs.get(i).and_then(|t| t.page.as_ref()) {
                        p.devtools(v["method"].as_str().unwrap_or(""), &v["params"].to_string(), move |j| { let _ = reply.send(serde_json::from_str(&j).unwrap_or(Value::String(j))); });
                        continue;
                    }
                    json!("asleep")
                }
                // Link's own part of the window, as it draws it.
                "picture" => { let path = v["path"].as_str().unwrap_or("").to_owned(); app.ctx.request_screenshot(move |i| { let _ = image::save_buffer(path, i.as_raw(), i.width() as u32, i.height() as u32, image::ColorType::Rgba8); }); app.ctx.request_repaint(); Value::Null }
                "reengine" => { app.restart_engine(); Value::Null }
                "awake" => { let n = v["n"].as_u64().unwrap_or(0) as usize; app.tabs[n].keep_awake = true; Value::Null }
                "ultra" => { app.toggle_ultra(); Value::Null }
                "tip" => { app.ram = crate::ram::status(); app.suggest_ultra(); Value::Null }
                "settings" => { app.overlay = crate::app::Overlay::Settings; app.settings_page = v["n"].as_u64().unwrap_or(0) as usize; Value::Null }
                "js" => {
                    if let Some(p) = app.tabs.get(v["n"].as_u64().unwrap_or(0) as usize).and_then(|t| t.page.as_ref()) {
                        p.run(v["code"].as_str().unwrap_or(""), move |j| { let _ = reply.send(serde_json::from_str(&j).unwrap_or(Value::String(j))); });
                        continue;
                    }
                    json!("asleep")
                }
                "ram" => { let r = crate::ram::status(); json!({ "used": r.used, "free": r.free, "processes": r.processes }) }
                _ => json!({
                    "active": app.tabs.iter().position(|t| t.id == app.active), "popup": app.popup.map(|p| format!("{:?}", p.0)), "overlay": format!("{:?}", app.overlay), "editing": app.editing, "address": app.address,
                    "window": app.window.0 as isize, "vpn": format!("{:?}", app.vpn), "logins": app.logins_here().len(), "extensions": app.store.settings.extensions, "imports": app.imports.as_ref().map(|l| l.iter().map(|i| json!([i.source.name, i.source.profile, i.busy, i.report])).collect::<Vec<_>>()), "extension_rect": app.extension_rect.map(|r| [r.min.x, r.min.y, r.width(), r.height()]), "palette": app.palette.text, "asks": app.asks.iter().map(|(_, a)| format!("{} {:?}", a.site, a.what)).collect::<Vec<_>>(), "blocker": app.blocker.is_loaded(), "blocker_error": *app.blocker.error.borrow(), "notices": app.notices.iter().map(|n| n.text.clone()).collect::<Vec<_>>(),
                    "suggestions": app.suggestions.iter().map(|s| s.text.clone()).collect::<Vec<_>>(), "fullscreen": app.fullscreen, "hover": app.hover, "ultra": app.store.settings.ultra_saver,
                    "menu": app.page_menu.as_ref().map(|m| json!({ "names": m.items.iter().map(|i| format!("{}={}", i.name, i.label)).collect::<Vec<_>>(), "link": m.link, "image": m.image, "selection": m.selection, "at": m.at })), "find": app.find.as_ref().map(|f| json!([f.current, f.total])), "downloads": app.downloads.iter().map(|d| json!([d.path, d.received, format!("{:?}", d.state)])).collect::<Vec<_>>(),
                    "tabs": app.tabs.iter().map(|t| json!({ "url": t.url, "title": t.title, "loaded": t.page.is_some(), "frozen": t.frozen, "loading": t.loading, "private": t.private, "blocked": t.blocked, "audible": t.audible, "back": t.can_back(), "forward": t.can_forward(), "problem": t.problem, "hits": t.search.as_ref().and_then(|s| s.state.as_ref()).map(|r| r.as_ref().map(|r| r.hits.len() as i64).unwrap_or(-1)) })).collect::<Vec<_>>(),
                }),
            };
            let _ = reply.send(answer);
        }
    }
}
