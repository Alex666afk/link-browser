//! Answers above the results of Link Search: calculator, conversions, weather, maps, clocks, timers and more.
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use egui::{Align2, Color32, ColorImage, Context, Frame, Margin, Pos2, Rect, RichText, Sense, Stroke, StrokeKind, TextEdit, TextureHandle, Ui, Vec2, pos2, vec2};
use regex::Regex;
use serde_json::Value;

use crate::app::{App, NoticeKind};
use crate::net::{self, encode};
use crate::theme::{bold, font};
use crate::vault::random;
use crate::view::line;
use crate::vpn;

macro_rules! rx { ($p:expr) => {{ static R: std::sync::OnceLock<Regex> = std::sync::OnceLock::new(); R.get_or_init(|| Regex::new($p).unwrap()) }}; }

/// Something still on its way from the internet.
pub struct Later<T>(Arc<Mutex<Option<Option<T>>>>);
impl<T: Clone + Send + 'static> Later<T> {
    fn get(ctx: &Context, f: impl FnOnce() -> Option<T> + Send + 'static) -> Self {
        let (cell, ctx) = (Arc::new(Mutex::new(None)), ctx.clone());
        let out = cell.clone();
        std::thread::spawn(move || { let r = f(); *out.lock().unwrap() = Some(r); ctx.request_repaint(); });
        Self(cell)
    }
    /// None while waiting, Some(None) if it didn't work.
    fn now(&self) -> Option<Option<T>> { self.0.lock().unwrap().clone() }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Place { name: String, lat: f64, lon: f64, zoom: u8 }
#[derive(Clone, Debug)]
pub struct Weather { place: String, now: Day, feels: f64, humidity: f64, wind: f64, days: Vec<(String, Day, f64, f64)> }
#[derive(Clone, Copy, Debug)]
pub struct Day { warm: f64, code: u64 }
#[derive(Clone, Debug, Default)]
pub struct Word { word: String, sound: String, meanings: Vec<(String, Vec<(String, String)>, Vec<String>)> }

pub enum Card {
    Map { title: String, place: Later<Place>, view: Option<MapView>, near: bool },
    Timer { total: f64, left: f64, end: Option<Instant>, rang: bool },
    Stopwatch { before: Duration, since: Option<Instant>, laps: Vec<Duration> },
    Calculator { text: String },
    Units { amount: String, kind: usize, from: usize, to: usize },
    Money { amount: String, from: String, to: String, rates: Later<(String, HashMap<String, f64>)> },
    Weather { data: Later<Weather>, fahrenheit: bool },
    Clock { title: String, place: Option<Later<(String, i64)>> },
    Word(Later<Word>),
    Coin(bool),
    Dice(Vec<u8>),
    Number { from: String, to: String, value: i64 },
    Password { length: usize, symbols: bool, text: String },
    Color([u8; 3]),
}

// ---------- which card a search gets ----------
pub fn card(query: &str, ctx: &Context) -> Option<Card> {
    let q = query.trim().trim_end_matches(['?', '!', '.']);
    let low = q.to_lowercase();
    // The same part of the text as you typed it, for names.
    let typed = |part: &str| low.find(part).and_then(|i| q.get(i..i + part.len())).unwrap_or(part).to_owned();
    let find = |r: &Regex| r.captures(&low).map(|c| c.get(1).map_or(String::new(), |m| m.as_str().trim().to_owned()));

    if rx!(r"^(where am i( right now)?|where i am|my (current )?location|current location|show (me )?my location)$").is_match(&low) { return Some(Card::Map { title: "Your location".into(), place: Later::get(ctx, here), view: None, near: true }); }
    if let Some(p) = find(rx!(r"^(?:map of|map|where is|directions to|location of)\s+(.+)$")) { let name = typed(&p); let ask = name.clone(); return Some(Card::Map { title: name, place: Later::get(ctx, move || find_place(&ask)), view: None, near: false }); }

    if rx!(r"^stop ?watch$").is_match(&low) { return Some(Card::Stopwatch { before: Duration::ZERO, since: None, laps: vec![] }); }
    let timer = |s: f64, start: bool| Card::Timer { total: s, left: s, end: start.then(|| Instant::now() + Duration::from_secs_f64(s)), rang: false };
    if let Some(t) = find(rx!(r"^(?:set (?:a )?)?timer(?: for)?\s*(.*)$")).or_else(|| find(rx!(r"^(.+?)\s+timer$"))).or_else(|| find(rx!(r"^(?:set (?:a )?)?(?:countdown|alarm)(?: for)?\s*(.+)$"))) {
        if t.is_empty() { return Some(timer(300.0, false)); }
        if let Some(s) = duration(&t) { return Some(timer(s, true)); }
    }

    if let Some(p) = find(rx!(r"^(?:weather|forecast)(?:\s+(?:in|for|at))?\s*(.*)$")).or_else(|| find(rx!(r"^(?:what'?s|how'?s) the weather(?:\s+(?:like\s+)?(?:in|at))?\s*(.*)$"))).or_else(|| find(rx!(r"^(.+?)\s+(?:weather|forecast)$"))) {
        let name = typed(&p);
        return Some(Card::Weather { data: Later::get(ctx, move || weather(&name)), fahrenheit: in_america() });
    }
    if rx!(r"^(?:what(?:'s| is) )?(?:today'?s )?(?:date|day)(?: today| is it)?(?: today)?$").is_match(&low) || low == "today" || low == "what's today" { return Some(Card::Clock { title: "Today".into(), place: None }); }
    if let Some(p) = find(rx!(r"^(?:what(?:'s| is) the )?(?:current |local )?time(?: is it)?(?: now)?(?:\s+in\s+(.+))?$")).or_else(|| find(rx!(r"^what time is it(?:\s+in\s+(.+))?$"))).or_else(|| find(rx!(r"^(\S+(?: \S+){0,2}) time$"))) {
        if p.is_empty() { return Some(Card::Clock { title: "Local time".into(), place: None }); }
        let name = typed(&p);
        return Some(Card::Clock { title: format!("Time in {name}"), place: Some(Later::get(ctx, move || time_in(&name))) });
    }
    if let Some(w) = find(rx!(r"^(?:define|definition of|meaning of|dictionary)\s+([a-z' -]+)$")).or_else(|| find(rx!(r"^what does ([a-z' -]+) mean$"))).or_else(|| find(rx!(r"^([a-z'-]+) (?:meaning|definition)$"))) { return Some(Card::Word(Later::get(ctx, move || define(&w)))); }

    if rx!(r"^(flip a coin|coin flip|flip coin|toss a coin|coin toss|heads or tails)$").is_match(&low) { return Some(Card::Coin(below(2) == 0)); }
    if rx!(r"^(roll (a )?(die|dice)|dice roll|roll dice|dice)$").is_match(&low) { return Some(Card::Dice(roll(1))); }
    if let Some(c) = rx!(r"^(?:random number|pick a number|rng)(?: (?:between|from) (-?\d{1,15}) (?:and|to) (-?\d{1,15}))?$").captures(&low) { let n = |i, or: &str| c.get(i).map_or(or, |m| m.as_str()).to_owned(); let (from, to) = (n(1, "1"), n(2, "100")); let value = between(&from, &to).unwrap_or(1); return Some(Card::Number { from, to, value }); }
    if rx!(r"^((generate|make|create) (a )?(strong |random )?password|password generator|random password|strong password)$").is_match(&low) { return Some(Card::Password { length: 20, symbols: true, text: password(20, true) }); }
    if let Some(c) = rx!(r"^#([0-9a-f]{6}|[0-9a-f]{3})$").captures(&low) { let h: String = if c[1].len() == 3 { c[1].chars().flat_map(|c| [c, c]).collect() } else { c[1].to_owned() }; let n = u32::from_str_radix(&h, 16).ok()?; return Some(Card::Color([(n >> 16) as u8, (n >> 8) as u8, n as u8])); }
    if rx!(r"^(color|colour) ?picker$").is_match(&low) { return Some(Card::Color([0x4a, 0x90, 0x5a])); }

    // "10 km to miles", "100 usd in eur", "$50 to euros"
    let money = |n: f64, from: &str, to: &str| Card::Money { amount: plain(n), from: from.into(), to: to.into(), rates: Later::get(ctx, rates) };
    let units = |n: f64, from: (usize, usize), to: (usize, usize)| Card::Units { amount: plain(n), kind: from.0, from: from.1, to: to.1 };
    if let Some(c) = rx!(r#"^([$€£¥])?\s*(-?[\d.,]+)\s*([a-z$€£¥°"'/ 23]*?)\s+(?:to|in|into|as|=)\s+([a-z$€£¥°"'/ 23]+)$"#).captures(&low) && let Ok(n) = c[2].replace(',', "").parse::<f64>() {
        let (from, to) = (c.get(1).map_or(&c[3], |m| m.as_str()), &c[4]);
        if let (Some(a), Some(b)) = (currency(from), currency(to)) { return Some(money(n, a, b)); }
        if let (Some(a), Some(b)) = (unit(from), unit(to)) && a.0 == b.0 { return Some(units(n, a, b)); }
    }
    if rx!(r"^(currency converter|exchange rates?)$").is_match(&low) { return Some(money(1.0, "USD", "EUR")); }
    if rx!(r"^(unit converter|convert units)$").is_match(&low) { return Some(units(1.0, unit("km")?, unit("mi")?)); }

    if rx!(r"^(calculator|calc)$").is_match(&low) { return Some(Card::Calculator { text: String::new() }); }
    let sum = rx!(r"^(?:what(?:'s| is)|calculate|solve|compute)\s+").replace(&low, "");
    // A date or a phone number isn't a sum.
    let date = rx!(r"^[\d\s]+([/.-][\d\s]+){2,}$").is_match(&sum);
    if !date && rx!(r"[\d)]\s*[-+*/^%x×÷!]|^(sqrt|sin|cos|tan|log|ln)\(").is_match(&sum) && calculate(&sum).is_some() { return Some(Card::Calculator { text: sum.trim().into() }); }
    None
}

// ---------- working things out ----------
/// Seconds in "1h 30m", "2:30" or "5" (minutes).
fn duration(t: &str) -> Option<f64> {
    let t = t.trim();
    if let Some(c) = rx!(r"^(\d{1,4}):(\d{1,2})(?::(\d{1,2}))?$").captures(t) { let n = |i: usize| c.get(i).and_then(|m| m.as_str().parse::<f64>().ok()); let (a, b) = (n(1)?, n(2)?); return Some(match n(3) { Some(s) => a * 3600.0 + b * 60.0 + s, None => a * 60.0 + b }); }
    if t == "half an hour" { return Some(1800.0); }
    let mut total = 0.0;
    let mut found = false;
    for c in rx!(r"(\d+(?:\.\d+)?|an?)\s*(h|hr|hrs|hours?|m|min|mins|minutes?|s|sec|secs|seconds?)\b").captures_iter(t) { found = true; total += c[1].parse().unwrap_or(1.0) * match &c[2][..1] { "h" => 3600.0, "m" => 60.0, _ => 1.0 }; }
    if !found { total = t.parse::<f64>().ok()? * 60.0; }
    (total > 0.0 && total < 360_000.0).then_some(total)
}
fn clock(s: f64) -> String { let s = s.max(0.0).round() as u64; if s >= 3600 { format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60) } else { format!("{}:{:02}", s / 60, s % 60) } }

pub fn calculate(text: &str) -> Option<f64> {
    let s = text.to_lowercase().replace('×', "*").replace('÷', "/").replace(',', "");
    let s = rx!(r"x(\s*[\d(])").replace_all(&s, "*$1").into_owned();
    let s = rx!(r"\bof\b").replace_all(&s, "*").into_owned();
    let s = s.trim().trim_end_matches('=');
    let tokens: Vec<&str> = rx!(r"\d*\.?\d+(?:e[+-]?\d+)?|[a-z]+|[-+*/^%()!]").find_iter(s).map(|m| m.as_str()).collect();
    if tokens.is_empty() || tokens.concat() != s.split_whitespace().collect::<String>() || tokens.len() > 500 { return None; }
    let mut p = Sum { tokens, i: 0 };
    let v = p.sum()?;
    (p.i == p.tokens.len() && v.is_finite()).then_some(v)
}
struct Sum<'a> { tokens: Vec<&'a str>, i: usize }
impl Sum<'_> {
    fn eat(&mut self, any: &[&str]) -> Option<String> { let t = self.tokens.get(self.i)?; if !any.contains(t) { return None; } self.i += 1; Some((*t).to_owned()) }
    fn sum(&mut self) -> Option<f64> { let mut v = self.product()?; while let Some(o) = self.eat(&["+", "-"]) { let r = self.product()?; v = if o == "+" { v + r } else { v - r }; } Some(v) }
    fn product(&mut self) -> Option<f64> { let mut v = self.signed()?; while let Some(o) = self.eat(&["*", "/"]) { let r = self.signed()?; v = if o == "*" { v * r } else { v / r }; } Some(v) }
    fn signed(&mut self) -> Option<f64> { match self.eat(&["+", "-"]) { Some(o) => { let v = self.signed()?; Some(if o == "-" { -v } else { v }) } None => self.power() } }
    fn power(&mut self) -> Option<f64> { let b = self.after()?; if self.eat(&["^"]).is_some() { Some(b.powf(self.signed()?)) } else { Some(b) } }
    fn after(&mut self) -> Option<f64> { let mut v = self.first()?; while let Some(o) = self.eat(&["%", "!"]) { v = if o == "%" { v / 100.0 } else if (0.0..=170.0).contains(&v) && v.fract() == 0.0 { (2..=v as u64).map(|k| k as f64).product() } else { return None }; } Some(v) }
    fn first(&mut self) -> Option<f64> {
        let t = *self.tokens.get(self.i)?;
        self.i += 1;
        if t == "(" { let v = self.sum()?; self.eat(&[")"])?; return Some(v); }
        if t.starts_with(|c: char| c.is_ascii_digit() || c == '.') { return t.parse().ok(); }
        let f: fn(f64) -> f64 = match t { "pi" => return Some(std::f64::consts::PI), "e" => return Some(std::f64::consts::E), "sqrt" => f64::sqrt, "sin" => f64::sin, "cos" => f64::cos, "tan" => f64::tan, "log" => f64::log10, "ln" => f64::ln, "abs" => f64::abs, "round" => f64::round, _ => return None };
        self.eat(&["("])?;
        let v = self.sum()?;
        self.eat(&[")"])?;
        Some(f(v))
    }
}
/// A number to read: 1,234.5
pub fn number(n: f64, places: usize) -> String {
    if n != 0.0 && (n.abs() >= 1e15 || n.abs() < 1e-6) { return format!("{n:.4e}"); }
    let s = format!("{:.places$}", n.abs());
    let (whole, part) = s.split_once('.').unwrap_or((&s, ""));
    let mut out = String::new();
    for (i, c) in whole.chars().enumerate() { if i > 0 && (whole.len() - i) % 3 == 0 { out.push(','); } out.push(c); }
    let part = part.trim_end_matches('0');
    if !part.is_empty() { out = format!("{out}.{part}"); }
    if n < 0.0 && out.chars().any(|c| ('1'..='9').contains(&c)) { format!("-{out}") } else { out }
}
fn plain(n: f64) -> String { number(n, 6).replace(',', "") }

const UNITS: [(&str, &[(&str, f64)]); 8] = [
    ("Length", &[("m", 1.0), ("mm", 0.001), ("cm", 0.01), ("km", 1000.0), ("in", 0.0254), ("ft", 0.3048), ("yd", 0.9144), ("mi", 1609.344), ("nmi", 1852.0)]),
    ("Weight", &[("kg", 1.0), ("g", 0.001), ("mg", 1e-6), ("t", 1000.0), ("oz", 0.028349523125), ("lb", 0.45359237), ("st", 6.35029318)]),
    ("Volume", &[("l", 1.0), ("ml", 0.001), ("gal", 3.785411784), ("qt", 0.946352946), ("pt", 0.473176473), ("cup", 0.2365882365), ("floz", 0.0295735295625), ("tbsp", 0.01478676478125), ("tsp", 0.00492892159375), ("m3", 1000.0)]),
    ("Speed", &[("m/s", 1.0), ("km/h", 1.0 / 3.6), ("mph", 0.44704), ("kn", 0.514444)]),
    ("Data", &[("b", 1.0), ("kb", 1e3), ("mb", 1e6), ("gb", 1e9), ("tb", 1e12), ("kib", 1024.0), ("mib", 1048576.0), ("gib", 1073741824.0)]),
    ("Time", &[("s", 1.0), ("min", 60.0), ("h", 3600.0), ("day", 86400.0), ("week", 604800.0), ("month", 2629746.0), ("year", 31556952.0)]),
    ("Area", &[("m2", 1.0), ("km2", 1e6), ("ft2", 0.09290304), ("acre", 4046.8564224), ("ha", 10000.0), ("mi2", 2589988.110336)]),
    ("Temperature", &[("c", 1.0), ("f", 1.0), ("k", 1.0)]),
];
const OTHER_NAMES: &[(&str, &str)] = &[
    ("m", "meter metre"), ("mm", "millimeter millimetre"), ("cm", "centimeter centimetre"), ("km", "kilometer kilometre km"), ("in", "inch inches \""), ("ft", "foot feet '"), ("yd", "yard"), ("mi", "mile"), ("kg", "kilogram kilo kg"), ("g", "gram"), ("mg", "milligram"), ("t", "ton tonne"), ("oz", "ounce"), ("lb", "pound lb"), ("st", "stone"),
    ("l", "liter litre"), ("ml", "milliliter millilitre"), ("gal", "gallon"), ("qt", "quart"), ("pt", "pint"), ("cup", "cup"), ("floz", "fl_oz fluid_ounce"), ("tbsp", "tablespoon"), ("tsp", "teaspoon"), ("km/h", "kph kmh km_per_hour"), ("mph", "miles_per_hour"), ("kn", "knot"), ("m/s", "mps"),
    ("b", "byte"), ("kb", "kilobyte"), ("mb", "megabyte"), ("gb", "gigabyte"), ("tb", "terabyte"), ("s", "second sec"), ("min", "minute min"), ("h", "hour hr"), ("day", "day"), ("week", "week"), ("month", "month"), ("year", "year"),
    ("c", "celsius °c"), ("f", "fahrenheit °f"), ("k", "kelvin"), ("m2", "sq_m square_meter square_metre"), ("ft2", "sq_ft square_feet square_foot"), ("acre", "acre"), ("ha", "hectare"),
];
/// Which kind of unit this is, and which one of that kind.
fn unit(name: &str) -> Option<(usize, usize)> {
    let n = name.trim().trim_end_matches('.').replace(' ', "_");
    let key = OTHER_NAMES.iter().find(|(_, names)| names.split(' ').any(|x| x == n || n.strip_suffix('s') == Some(x))).map_or(n.as_str(), |(k, _)| k);
    UNITS.iter().enumerate().find_map(|(k, (_, list))| list.iter().position(|(u, _)| *u == key).map(|i| (k, i)))
}
fn convert(n: f64, kind: usize, from: usize, to: usize) -> f64 {
    let (_, list) = UNITS[kind];
    if UNITS[kind].0 != "Temperature" { return n * list[from].1 / list[to].1; }
    let c = match from { 0 => n, 1 => (n - 32.0) * 5.0 / 9.0, _ => n - 273.15 };
    match to { 0 => c, 1 => c * 9.0 / 5.0 + 32.0, _ => c + 273.15 }
}
const MONEY: [&str; 30] = ["AUD", "BRL", "CAD", "CHF", "CNY", "CZK", "DKK", "EUR", "GBP", "HKD", "HUF", "IDR", "ILS", "INR", "ISK", "JPY", "KRW", "MXN", "MYR", "NOK", "NZD", "PHP", "PLN", "RON", "SEK", "SGD", "THB", "TRY", "USD", "ZAR"];
fn currency(word: &str) -> Option<&'static str> {
    let w = word.trim().to_lowercase();
    let code = match w.as_str() { "$" | "dollar" | "dollars" => "USD", "€" | "euro" | "euros" => "EUR", "£" | "pound" | "pounds" => "GBP", "¥" | "yen" => "JPY", "yuan" => "CNY", "rupee" | "rupees" => "INR", "peso" | "pesos" => "MXN", "franc" | "francs" => "CHF", "won" => "KRW", "real" | "reais" => "BRL", "zloty" => "PLN", _ => return MONEY.into_iter().find(|c| c.eq_ignore_ascii_case(&w)) };
    Some(code)
}

/// A fair random number from 0 up to, but not including, `n`.
fn below(n: u64) -> u64 { let limit = u64::MAX - u64::MAX % n; loop { let v = u64::from_le_bytes(random()); if v < limit { return v % n; } } }
fn roll(n: usize) -> Vec<u8> { (0..n).map(|_| below(6) as u8 + 1).collect() }
fn between(a: &str, b: &str) -> Option<i64> { let (a, b): (i64, i64) = (a.trim().parse().ok()?, b.trim().parse().ok()?); let (a, b) = (a.min(b), a.max(b)); Some(a + below(b.checked_sub(a)?.checked_add(1)? as u64) as i64) }
fn password(length: usize, symbols: bool) -> String {
    let all: Vec<char> = "ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz23456789".chars().chain(if symbols { "!@#$%^&*-_=+?" } else { "" }.chars()).collect();
    (0..length).map(|_| all[below(all.len() as u64) as usize]).collect()
}

// ---------- asking the internet ----------
fn json(url: &str) -> Option<Value> { serde_json::from_str(&net::get(url, Duration::from_secs(12)).ok()?).ok() }
fn text(v: &Value) -> String { v.as_str().unwrap_or_default().to_owned() }
fn joined(parts: &[&Value]) -> String { let mut out: Vec<&str> = parts.iter().filter_map(|v| v.as_str()).filter(|s| !s.is_empty()).collect(); out.dedup(); out.join(", ") }
/// Where your internet connection seems to be. With the VPN on, that's where the VPN comes out.
fn here() -> Option<Place> { let v = json("https://ipwho.is/")?; Some(Place { name: joined(&[&v["city"], &v["region"], &v["country"]]), lat: v["latitude"].as_f64()?, lon: v["longitude"].as_f64()?, zoom: 11 }) }
fn find_place(name: &str) -> Option<Place> {
    let v: Value = serde_json::from_slice(&net::get_as_link(&format!("https://nominatim.openstreetmap.org/search?format=json&limit=1&accept-language=en&q={}", encode(name)), Duration::from_secs(12)).ok()?).ok()?;
    let p = &v[0];
    let n = |v: &Value| v.as_str().and_then(|s| s.parse::<f64>().ok());
    let height = (n(&p["boundingbox"][1])? - n(&p["boundingbox"][0])?).abs().max(0.0005);
    Some(Place { name: text(&p["display_name"]), lat: n(&p["lat"])?, lon: n(&p["lon"])?, zoom: (170.0 / height).log2().clamp(2.0, 17.0) as u8 })
}
fn city(name: &str) -> Option<(String, f64, f64)> {
    let v = json(&format!("https://geocoding-api.open-meteo.com/v1/search?name={}&count=1&language=en&format=json", encode(name)))?;
    let p = &v["results"][0];
    Some((joined(&[&p["name"], &p["admin1"], &p["country"]]), p["latitude"].as_f64()?, p["longitude"].as_f64()?))
}
fn weather(name: &str) -> Option<Weather> {
    let (place, lat, lon) = if name.is_empty() { let p = here()?; (p.name, p.lat, p.lon) } else { city(name)? };
    let v = json(&format!("https://api.open-meteo.com/v1/forecast?latitude={lat}&longitude={lon}&current=temperature_2m,apparent_temperature,relative_humidity_2m,wind_speed_10m,weather_code&daily=weather_code,temperature_2m_max,temperature_2m_min,precipitation_probability_max&timezone=auto&forecast_days=5"))?;
    let (c, d) = (&v["current"], &v["daily"]);
    let n = |v: &Value| v.as_f64().unwrap_or(0.0);
    let days = d["time"].as_array()?.iter().enumerate().map(|(i, t)| (day_name(t.as_str().unwrap_or("")), Day { warm: n(&d["temperature_2m_max"][i]), code: d["weather_code"][i].as_u64().unwrap_or(3) }, n(&d["temperature_2m_min"][i]), n(&d["precipitation_probability_max"][i]))).collect();
    Some(Weather { place, now: Day { warm: c["temperature_2m"].as_f64()?, code: c["weather_code"].as_u64().unwrap_or(3) }, feels: n(&c["apparent_temperature"]), humidity: n(&c["relative_humidity_2m"]), wind: n(&c["wind_speed_10m"]), days })
}
fn time_in(name: &str) -> Option<(String, i64)> {
    let (place, lat, lon) = city(name)?;
    let v = json(&format!("https://api.open-meteo.com/v1/forecast?latitude={lat}&longitude={lon}&current=is_day&timezone=auto"))?;
    Some((place, v["utc_offset_seconds"].as_i64()?))
}
/// The European Central Bank's rates, in units per euro.
fn rates() -> Option<(String, HashMap<String, f64>)> {
    let v = json("https://api.frankfurter.dev/v1/latest")?;
    let mut all: HashMap<String, f64> = v["rates"].as_object()?.iter().filter_map(|(k, v)| Some((k.clone(), v.as_f64()?))).collect();
    all.insert("EUR".into(), 1.0);
    Some((text(&v["date"]), all))
}
fn define(word: &str) -> Option<Word> {
    let v = json(&format!("https://api.dictionaryapi.dev/api/v2/entries/en/{}", encode(word).replace('+', "%20")))?;
    let e = &v[0];
    let sound = e["phonetic"].as_str().or_else(|| e["phonetics"].as_array()?.iter().find_map(|p| p["text"].as_str())).unwrap_or_default().to_owned();
    let meanings = e["meanings"].as_array()?.iter().take(3).map(|m| (text(&m["partOfSpeech"]), m["definitions"].as_array().into_iter().flatten().take(3).map(|d| (text(&d["definition"]), text(&d["example"]))).collect(), m["synonyms"].as_array().into_iter().flatten().take(6).map(text).collect())).collect();
    Some(Word { word: text(&e["word"]), sound, meanings })
}

/// Seconds since 1970 as Windows writes a time and a date in your language.
fn written(unix: i64) -> (String, String) {
    use windows::Win32::Foundation::{FILETIME, SYSTEMTIME};
    use windows::Win32::Globalization::{DATE_LONGDATE, GetDateFormatEx, GetTimeFormatEx, TIME_FORMAT_FLAGS};
    use windows::Win32::System::Time::FileTimeToSystemTime;
    let t = (unix + 11_644_473_600) as u64 * 10_000_000;
    let mut s = SYSTEMTIME::default();
    let (mut a, mut b) = ([0u16; 80], [0u16; 120]);
    unsafe {
        let _ = FileTimeToSystemTime(&FILETIME { dwLowDateTime: t as u32, dwHighDateTime: (t >> 32) as u32 }, &mut s);
        let n = GetTimeFormatEx(windows::core::PCWSTR::null(), TIME_FORMAT_FLAGS(0), Some(&s), windows::core::PCWSTR::null(), Some(&mut a));
        let m = GetDateFormatEx(windows::core::PCWSTR::null(), DATE_LONGDATE, Some(&s), windows::core::PCWSTR::null(), Some(&mut b), windows::core::PCWSTR::null());
        (String::from_utf16_lossy(&a[..(n as usize).saturating_sub(1)]), String::from_utf16_lossy(&b[..(m as usize).saturating_sub(1)]))
    }
}
/// How far local time is ahead of UTC, in seconds.
fn offset() -> i64 {
    use windows::Win32::System::Time::{GetTimeZoneInformation, TIME_ZONE_INFORMATION};
    let mut z = TIME_ZONE_INFORMATION::default();
    let summer = unsafe { GetTimeZoneInformation(&mut z) } == 2;
    -60 * i64::from(z.Bias + if summer { z.DaylightBias } else { z.StandardBias })
}
fn unix() -> i64 { (crate::store::now() / 1000) as i64 }
/// "Mon" for "2026-12-28".
fn day_name(date: &str) -> String {
    let n: Vec<i64> = date.split('-').filter_map(|p| p.parse().ok()).collect();
    let [y, m, d] = n[..] else { return String::new() };
    let (y, m) = if m < 3 { (y - 1, m + 12) } else { (y, m) };
    ["Sat", "Sun", "Mon", "Tue", "Wed", "Thu", "Fri"][((d + 13 * (m + 1) / 5 + y + y / 4 - y / 100 + y / 400) % 7) as usize].into()
}
fn in_america() -> bool { let mut b = [0u16; 16]; let n = unsafe { windows::Win32::Globalization::GetUserDefaultGeoName(&mut b) }; n > 2 && String::from_utf16_lossy(&b[..2]) == "US" }
fn sky(code: u64) -> (&'static str, &'static str) {
    match code { 0 => ("Clear", "sun"), 1 => ("Mostly clear", "sun"), 2 => ("Partly cloudy", "cloud-sun"), 45 | 48 => ("Fog", "fog"), 51..=57 => ("Drizzle", "rain"), 61 => ("Light rain", "rain"), 63 => ("Rain", "rain"), 65 => ("Heavy rain", "rain"), 66 | 67 => ("Freezing rain", "rain"), 71 => ("Light snow", "snow"), 73 | 77 => ("Snow", "snow"), 75 => ("Heavy snow", "snow"), 80..=82 => ("Showers", "rain"), 85 | 86 => ("Snow showers", "snow"), 95.. => ("Thunderstorm", "storm"), _ => ("Overcast", "cloud") }
}

/// Three soft double beeps, made on the spot.
fn chime() {
    static SOUND: std::sync::OnceLock<Vec<u8>> = std::sync::OnceLock::new();
    let wav = SOUND.get_or_init(|| {
        const RATE: usize = 22050;
        let mut data = vec![0i16; RATE * 27 / 10];
        for i in 0..3 { for (tone, at) in [(880.0, 0.0), (1320.0, 0.18)] {
            let from = ((i as f64 * 0.9 + at) * RATE as f64) as usize;
            for k in 0..RATE / 2 { let t = k as f64 / RATE as f64; let loud = (t / 0.02).min(1.0) * (-t * 9.0).exp() * 0.3; if let Some(d) = data.get_mut(from + k) { *d = d.saturating_add(((t * tone * std::f64::consts::TAU).sin() * loud * 32767.0) as i16); } }
        } }
        let bytes: Vec<u8> = data.iter().flat_map(|s| s.to_le_bytes()).collect();
        let mut w = b"RIFF".to_vec();
        w.extend((36 + bytes.len() as u32).to_le_bytes());
        w.extend(b"WAVEfmt \x10\0\0\0\x01\0\x01\0");
        w.extend((RATE as u32).to_le_bytes());
        w.extend((RATE as u32 * 2).to_le_bytes());
        w.extend(b"\x02\0\x10\0data");
        w.extend((bytes.len() as u32).to_le_bytes());
        w.extend(bytes);
        w
    });
    use windows::Win32::Media::Audio::{PlaySoundW, SND_ASYNC, SND_MEMORY};
    if cfg!(feature = "testing") { return; }
    unsafe { let _ = PlaySoundW(windows::core::PCWSTR(wav.as_ptr().cast()), None, SND_MEMORY | SND_ASYNC); }
}

// ---------- the map ----------
type Tile = (u8, u32, u32);
pub struct MapView { place: Place, x: f64, y: f64, zoom: u8, tiles: HashMap<Tile, Option<TextureHandle>>, done: Arc<Mutex<Vec<(Tile, Option<ColorImage>)>>>, busy: usize }
/// Where a point is on the map of the world, from 0 to 1.
fn spot(lat: f64, lon: f64) -> (f64, f64) { ((lon + 180.0) / 360.0, (1.0 - lat.to_radians().tan().asinh() / std::f64::consts::PI) / 2.0) }
impl MapView {
    fn new(place: Place) -> Self { let (x, y) = spot(place.lat, place.lon); Self { zoom: place.zoom, place, x, y, tiles: HashMap::new(), done: Default::default(), busy: 0 } }
    fn draw(&mut self, ui: &mut Ui, width: f32, dark: bool) -> Rect {
        let (rect, r) = ui.allocate_exact_size(vec2(width, 300.0), Sense::click_and_drag());
        for (t, image) in std::mem::take(&mut *self.done.lock().unwrap()) { self.busy -= 1; self.tiles.insert(t, image.map(|i| ui.ctx().load_texture("tile", i, egui::TextureOptions::LINEAR))); }
        let count = f64::from(1u32 << self.zoom);
        let world = count * 256.0;
        if r.dragged() { self.x -= f64::from(r.drag_delta().x) / world; self.y -= f64::from(r.drag_delta().y) / world; }
        if r.double_clicked() { self.zoom = (self.zoom + 1).min(18); }
        self.x = self.x.rem_euclid(1.0);
        self.y = self.y.clamp(0.0, 1.0);
        let p = ui.painter().with_clip_rect(rect);
        p.rect_filled(rect, 0.0, if dark { Color32::from_gray(45) } else { Color32::from_gray(225) });
        let at = |x: f64, y: f64| rect.center() + vec2(((x - self.x) * world) as f32, ((y - self.y) * world) as f32);
        let (w, h) = (f64::from(width) / 2.0 / world, 150.0 / world);
        let range = |a: f64, b: f64| ((a * count).floor() as i64)..=((b * count).floor() as i64);
        for ty in range(self.y - h, self.y + h) {
            if ty < 0 || ty >= count as i64 { continue; }
            for tx in range(self.x - w, self.x + w) {
                let tile = (self.zoom, tx.rem_euclid(count as i64) as u32, ty as u32);
                let place = Rect::from_min_size(at(tx as f64 / count, ty as f64 / count), Vec2::splat(256.5));
                match self.tiles.get(&tile) {
                    Some(Some(t)) => { p.image(t.id(), place, Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0)), if dark { Color32::from_gray(175) } else { Color32::WHITE }); }
                    Some(None) => {}
                    None if self.busy < 6 => {
                        self.busy += 1;
                        self.tiles.insert(tile, None);
                        let (done, ctx) = (self.done.clone(), ui.ctx().clone());
                        std::thread::spawn(move || {
                            let image = net::get_as_link(&format!("https://tile.openstreetmap.org/{}/{}/{}.png", tile.0, tile.1, tile.2), Duration::from_secs(12)).ok().and_then(|b| image::load_from_memory(&b).ok()).map(|i| { let i = i.to_rgba8(); ColorImage::from_rgba_unmultiplied([i.width() as usize, i.height() as usize], &i) });
                            done.lock().unwrap().push((tile, image));
                            ctx.request_repaint();
                        });
                    }
                    None => {}
                }
            }
        }
        let (px, py) = spot(self.place.lat, self.place.lon);
        let pin = at(px, py);
        p.circle(pin, 7.0, Color32::from_gray(20), Stroke::new(3.0, Color32::WHITE));
        let g = p.layout_no_wrap("© OpenStreetMap contributors".into(), font(10.5), Color32::from_gray(40));
        let b = Rect::from_min_max(rect.max - g.size() - vec2(10.0, 4.0), rect.max);
        p.rect_filled(b, 0.0, Color32::from_white_alpha(210));
        p.galley(b.min + vec2(5.0, 2.0), g, Color32::BLACK);
        ui.painter().rect_stroke(rect, 0.0, Stroke::new(1.0, Color32::from_gray(if dark { 60 } else { 205 })), StrokeKind::Inside);
        rect
    }
}

// ---------- drawing ----------
impl App {
    /// Timers go on while you're in another tab.
    pub fn tick_cards(&mut self) {
        let mut rang = false;
        for s in self.tabs.iter_mut().filter_map(|t| t.search.as_mut()) {
            if let Some(Card::Timer { left, end, rang: done, .. }) = &mut s.card && let Some(e) = *end {
                let now = Instant::now();
                *left = e.saturating_duration_since(now).as_secs_f64();
                if *left <= 0.0 { *end = None; *done = true; rang = true; } else { self.ctx.request_repaint_after(e - now); }
            }
        }
        if rang { chime(); self.notice("Time’s up", NoticeKind::Plain, 20); }
    }
    /// Draws the card. Returns a search to go to, if you clicked on one, and false if there's nothing to show.
    pub fn draw_card(&mut self, ui: &mut Ui, card: &mut Card, width: f32) -> (Option<String>, bool) {
        let c = self.colors;
        let mut go = None;
        // Nothing found: the results below say enough.
        let empty = match card { Card::Map { place, .. } => place.now() == Some(None), Card::Weather { data, .. } => matches!(data.now(), Some(None)), Card::Clock { place: Some(p), .. } => p.now() == Some(None), Card::Word(w) => matches!(w.now(), Some(None)), _ => false };
        if empty { return (None, false); }
        Frame::NONE.fill(c.side).stroke(Stroke::new(1.0, c.border)).corner_radius(8.0).inner_margin(16.0).show(ui, |ui| {
            let width = width - 34.0;
            ui.set_width(width);
            let title = |ui: &mut Ui, t: &str| { ui.label(RichText::new(t).font(bold(15.0))); };
            let big = |ui: &mut Ui, t: &str| { ui.label(RichText::new(t).font(bold(38.0)).color(c.text)); };
            let muted = |ui: &mut Ui, t: &str| { ui.label(RichText::new(t).size(13.0).color(c.muted)); };
            let field = |ui: &mut Ui, t: &mut String, w: f32| ui.add(TextEdit::singleline(t).font(font(14.0)).desired_width(w).margin(Margin::symmetric(8, 6)));
            match card {
                Card::Map { title: name, place, view, near } => {
                    let mut letters = name.chars();
                    let name = letters.next().map(|l| l.to_uppercase().collect::<String>() + letters.as_str()).unwrap_or_default();
                    title(ui, if *near && vpn::state().0 != vpn::State::Off { "Where sites see you" } else { &name });
                    let Some(Some(p)) = place.now() else { muted(ui, "Looking…"); ui.add_space(300.0); return };
                    muted(ui, &if *near { format!("{}. A guess from your internet connection.", p.name) } else { p.name.clone() });
                    let v = view.get_or_insert_with(|| MapView::new(p.clone()));
                    let r = v.draw(ui, width, c.dark);
                    for (i, (icon, tip)) in [("plus", "Closer"), ("minus", "Further away")].into_iter().enumerate() {
                        let b = Rect::from_min_size(r.right_top() + vec2(-38.0, 8.0 + i as f32 * 34.0), Vec2::splat(30.0));
                        ui.painter().rect(b, 6.0, c.side, Stroke::new(1.0, c.border_strong), StrokeKind::Inside);
                        if self.button(ui, ("map", icon), b, icon, 15.0, tip, false, true).clicked() { v.zoom = if i == 0 { (v.zoom + 1).min(18) } else { v.zoom.saturating_sub(1).max(1) }; }
                    }
                    ui.horizontal(|ui| {
                        let at = if *near { format!("{},{}", p.lat, p.lon) } else { encode(&name) };
                        if self.text_button(ui, "Open in Google Maps", false).clicked() { go = Some(format!("https://www.google.com/maps/search/?api=1&query={at}")); }
                        if !*near && self.text_button(ui, "Directions", false).clicked() { go = Some(format!("https://www.google.com/maps/dir/?api=1&destination={at}")); }
                    });
                }
                Card::Timer { total, left, end, rang } => {
                    title(ui, if *rang { "Time’s up" } else { "Timer" });
                    big(ui, &clock(left.ceil()));
                    let (bar, _) = ui.allocate_exact_size(vec2(width, 4.0), Sense::hover());
                    ui.painter().rect_filled(bar, 2.0, c.border);
                    ui.painter().rect_filled(Rect::from_min_size(bar.min, vec2(width * (1.0 - *left / *total) as f32, 4.0)), 2.0, c.accent);
                    if end.is_some() { ui.ctx().request_repaint_after(Duration::from_millis(200)); }
                    ui.horizontal(|ui| {
                        if self.text_button(ui, if end.is_some() { "Pause" } else if *left <= 0.0 { "Again" } else if left < total { "Go on" } else { "Start" }, true).clicked() {
                            if end.take().is_none() { if *left <= 0.0 { *left = *total; } *rang = false; *end = Some(Instant::now() + Duration::from_secs_f64(*left)); }
                        }
                        if self.text_button(ui, "Reset", false).clicked() { (*left, *end, *rang) = (*total, None, false); }
                        if self.text_button(ui, "+1 min", false).clicked() { *total += 60.0; *left += 60.0; if let Some(e) = end { *e += Duration::from_secs(60); } }
                        for (s, label) in [(60.0, "1 min"), (300.0, "5 min"), (600.0, "10 min"), (1500.0, "25 min"), (3600.0, "1 h")] { if self.text_button(ui, label, false).clicked() { (*total, *left, *end, *rang) = (s, s, None, false); } }
                    });
                }
                Card::Stopwatch { before, since, laps } => {
                    let now = *before + since.map_or(Duration::ZERO, |s| s.elapsed());
                    let write = |d: Duration| format!("{}.{:02}", clock(d.as_secs() as f64), d.subsec_millis() / 10);
                    title(ui, "Stopwatch");
                    big(ui, &write(now));
                    if since.is_some() { ui.ctx().request_repaint_after(Duration::from_millis(33)); }
                    ui.horizontal(|ui| {
                        if self.text_button(ui, if since.is_some() { "Stop" } else { "Start" }, true).clicked() { if since.take().is_some() { *before = now; } else { *since = Some(Instant::now()); } }
                        if self.text_button(ui, "Lap", false).clicked() && since.is_some() { laps.insert(0, now); }
                        if self.text_button(ui, "Reset", false).clicked() { *before = Duration::ZERO; if since.is_some() { *since = Some(Instant::now()); } laps.clear(); }
                    });
                    for (i, l) in laps.iter().take(20).enumerate() { muted(ui, &format!("Lap {}   {}", laps.len() - i, write(*l))); }
                }
                Card::Calculator { text } => {
                    title(ui, "Calculator");
                    let r = ui.add(TextEdit::singleline(text).font(font(20.0)).hint_text("0").desired_width(width - 4.0).margin(Margin::symmetric(10, 8)));
                    let v = calculate(text);
                    ui.label(RichText::new(match v { Some(v) => format!("= {}", number(v, 10)), None if text.trim().is_empty() => " ".into(), None => "…".into() }).font(bold(24.0)));
                    let mut press = |k: &str| match k { "C" => text.clear(), "⌫" => { text.pop(); } "=" => if let Some(v) = v { *text = plain(v); }, "×" => text.push('*'), "÷" => text.push('/'), k => text.push_str(k) };
                    if r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) { press("="); r.request_focus(); }
                    let cell = vec2((300.0 - 18.0) / 4.0, 36.0);
                    let (keys, _) = ui.allocate_exact_size(vec2(300.0, 5.0 * 42.0), Sense::hover());
                    for (i, k) in ["C", "(", ")", "÷", "7", "8", "9", "×", "4", "5", "6", "-", "1", "2", "3", "+", "0", ".", "⌫", "="].into_iter().enumerate() {
                        let b = Rect::from_min_size(keys.min + vec2((i % 4) as f32 * (cell.x + 6.0), (i / 4) as f32 * 42.0), cell);
                        let r = ui.interact(b, ui.scope_id().with(("key", k)), Sense::click());
                        r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, k));
                        ui.painter().rect(b, 6.0, if k == "=" { c.accent } else if r.hovered() { c.button_hover } else { c.button }, Stroke::new(1.0, c.border_strong), StrokeKind::Inside);
                        line(ui, b, k, font(15.0), if k == "=" { c.on_accent } else { c.text }, Align2::CENTER_CENTER);
                        crate::view::mark(ui, k, b);
                        if r.clicked() { press(k); }
                    }
                }
                Card::Units { amount, kind, from, to } => {
                    let list = UNITS[*kind].1;
                    title(ui, UNITS[*kind].0);
                    let n = amount.trim().replace(',', ".").parse().unwrap_or(0.0);
                    ui.label(RichText::new(format!("{} {} = {} {}", number(n, 6), list[*from].0, number(convert(n, *kind, *from, *to), 6), list[*to].0)).font(bold(22.0)));
                    ui.horizontal(|ui| {
                        field(ui, amount, 110.0);
                        for (salt, at) in [("from", &mut *from), ("to", &mut *to)] { egui::ComboBox::from_id_salt(salt).width(90.0).selected_text(list[*at].0).show_ui(ui, |ui| for (i, (u, _)) in list.iter().enumerate() { ui.selectable_value(at, i, *u); }); }
                        if self.text_button(ui, "Swap", false).clicked() { std::mem::swap(from, to); }
                    });
                }
                Card::Money { amount, from, to, rates } => {
                    title(ui, "Currency");
                    let n: f64 = amount.trim().replace(',', ".").parse().unwrap_or(0.0);
                    let got = rates.now();
                    let result = match &got { None => "Getting the rates…".into(), Some(None) => "Exchange rates aren’t available right now.".into(), Some(Some((_, r))) => match (r.get(from.as_str()), r.get(to.as_str())) { (Some(a), Some(b)) => format!("{} {from} = {} {to}", number(n, 2), number(n / a * b, 2)), _ => "There’s no rate for this.".into() } };
                    ui.label(RichText::new(result).font(bold(22.0)));
                    ui.horizontal(|ui| {
                        field(ui, amount, 110.0);
                        for (salt, at) in [("from", &mut *from), ("to", &mut *to)] { egui::ComboBox::from_id_salt(salt).width(90.0).selected_text(at.as_str()).show_ui(ui, |ui| for m in MONEY { if ui.selectable_label(at == m, m).clicked() { *at = m.into(); } }); }
                        if self.text_button(ui, "Swap", false).clicked() { std::mem::swap(from, to); }
                    });
                    if let Some(Some((date, _))) = got { muted(ui, &format!("European Central Bank, {date}")); }
                }
                Card::Weather { data, fahrenheit } => {
                    let Some(Some(w)) = data.now() else { muted(ui, "Getting the weather…"); return };
                    let f = *fahrenheit;
                    let deg = |v: f64| format!("{}°", (if f { v * 9.0 / 5.0 + 32.0 } else { v }).round());
                    ui.horizontal(|ui| { title(ui, &w.place); if self.text_button(ui, if f { "Show °C" } else { "Show °F" }, false).clicked() { *fahrenheit = !f; } });
                    let (label, icon) = sky(w.now.code);
                    let (r, _) = ui.allocate_exact_size(vec2(width, 62.0), Sense::hover());
                    self.icon(ui, pos2(r.left() + 26.0, r.center().y), icon, 46.0, c.text);
                    line(ui, Rect::from_min_size(r.min + vec2(64.0, 0.0), vec2(110.0, 62.0)), &deg(w.now.warm), bold(40.0), c.text, Align2::LEFT_CENTER);
                    line(ui, Rect::from_min_size(r.min + vec2(178.0, 10.0), vec2(width - 178.0, 20.0)), label, font(15.0), c.text, Align2::LEFT_CENTER);
                    let wind = if f { format!("{} mph", (w.wind / 1.609).round()) } else { format!("{} km/h", w.wind.round()) };
                    line(ui, Rect::from_min_size(r.min + vec2(178.0, 32.0), vec2(width - 178.0, 20.0)), &format!("Feels like {}, humidity {}%, wind {wind}", deg(w.feels), w.humidity), font(13.0), c.muted, Align2::LEFT_CENTER);
                    let (r, _) = ui.allocate_exact_size(vec2(width, 84.0), Sense::hover());
                    let step = width / w.days.len().max(1) as f32;
                    for (i, (day, d, low, rain)) in w.days.iter().enumerate() {
                        let b = Rect::from_min_size(r.min + vec2(i as f32 * step, 0.0), vec2(step, 84.0));
                        let part = |y: f32, h: f32| Rect::from_min_size(b.min + vec2(0.0, y), vec2(step, h));
                        line(ui, part(2.0, 16.0), if i == 0 { "Today" } else { day }, font(12.5), c.muted, Align2::CENTER_CENTER);
                        self.icon(ui, part(20.0, 24.0).center(), sky(d.code).1, 20.0, c.icon);
                        line(ui, part(46.0, 18.0), &format!("{} / {}", deg(d.warm), deg(*low)), font(13.0), c.text, Align2::CENTER_CENTER);
                        if *rain >= 10.0 { line(ui, part(65.0, 16.0), &format!("{rain}% rain"), font(12.0), c.faint, Align2::CENTER_CENTER); }
                    }
                }
                Card::Clock { title: name, place } => {
                    let (name, ahead) = match place { None => (name.clone(), offset()), Some(p) => match p.now() { Some(Some((n, o))) => (format!("Time in {n}"), o), _ => { muted(ui, "Looking…"); return } } };
                    let (time, date) = written(unix() + ahead);
                    title(ui, &name);
                    big(ui, &time);
                    muted(ui, &date);
                    ui.ctx().request_repaint_after(Duration::from_millis(1000 - crate::store::now() % 1000 + 5));
                }
                Card::Word(w) => {
                    let Some(Some(w)) = w.now() else { muted(ui, "Looking it up…"); return };
                    ui.horizontal(|ui| { ui.label(RichText::new(&w.word).font(bold(22.0))); muted(ui, &w.sound); });
                    for (kind, meanings, similar) in &w.meanings {
                        ui.add_space(4.0);
                        ui.label(RichText::new(kind).size(13.0).color(c.faint));
                        for (i, (m, example)) in meanings.iter().enumerate() { ui.label(RichText::new(format!("{}. {m}", i + 1)).size(14.0)); if !example.is_empty() { muted(ui, &format!("    “{example}”")); } }
                        if !similar.is_empty() { ui.horizontal_wrapped(|ui| { muted(ui, "Similar:"); for s in similar { if self.text_button(ui, s, false).clicked() { go = Some(format!("define {s}")); } } }); }
                    }
                }
                Card::Coin(heads) => { title(ui, "Coin"); big(ui, if *heads { "Heads" } else { "Tails" }); if self.text_button(ui, "Flip again", true).clicked() { *heads = below(2) == 0; } }
                Card::Dice(all) => {
                    title(ui, "Dice");
                    let (r, _) = ui.allocate_exact_size(vec2(width, 60.0), Sense::hover());
                    for (i, v) in all.iter().enumerate() {
                        let d = Rect::from_min_size(r.min + vec2(i as f32 * 64.0, 4.0), Vec2::splat(52.0));
                        ui.painter().rect(d, 9.0, c.accent, Stroke::NONE, StrokeKind::Inside);
                        let dots: &[(f32, f32)] = match v { 1 => &[(0., 0.)], 2 => &[(-1., -1.), (1., 1.)], 3 => &[(-1., -1.), (0., 0.), (1., 1.)], 4 => &[(-1., -1.), (1., 1.), (-1., 1.), (1., -1.)], 5 => &[(-1., -1.), (1., 1.), (-1., 1.), (1., -1.), (0., 0.)], _ => &[(-1., -1.), (1., 1.), (-1., 1.), (1., -1.), (-1., 0.), (1., 0.)] };
                        for (x, y) in dots { ui.painter().circle_filled(d.center() + vec2(x * 13.0, y * 13.0), 4.5, c.on_accent); }
                    }
                    let sum: u32 = all.iter().map(|v| u32::from(*v)).sum();
                    muted(ui, &if all.len() > 1 { format!("Total: {sum}") } else { format!("You rolled {sum}") });
                    ui.horizontal(|ui| { if self.text_button(ui, "Roll", true).clicked() { *all = roll(all.len()); } for n in 1..=5 { if self.text_button(ui, &format!("{n} {}", if n == 1 { "die" } else { "dice" }), false).clicked() { *all = roll(n); } } });
                }
                Card::Number { from, to, value } => {
                    title(ui, "Random number");
                    big(ui, &value.to_string());
                    ui.horizontal(|ui| { muted(ui, "From"); field(ui, from, 80.0); muted(ui, "to"); field(ui, to, 80.0); if self.text_button(ui, "Pick another", true).clicked() && let Some(v) = between(from, to) { *value = v; } });
                }
                Card::Password { length, symbols, text } => {
                    title(ui, "Password");
                    ui.add(egui::Label::new(RichText::new(text.as_str()).font(egui::FontId::monospace(17.0))).wrap());
                    ui.horizontal(|ui| {
                        if self.text_button(ui, "Another", true).clicked() { *text = password(*length, *symbols); }
                        if self.text_button(ui, "Copy", false).clicked() { crate::vault::copy_secret(text); self.notice("Password copied", NoticeKind::Plain, 3); }
                        if ui.add(egui::Slider::new(length, 8..=64).show_value(false)).changed() { *text = password(*length, *symbols); }
                        muted(ui, &format!("{length} characters"));
                        if ui.checkbox(symbols, "Symbols").changed() { *text = password(*length, *symbols); }
                    });
                }
                Card::Color(rgb) => {
                    title(ui, "Colour");
                    ui.horizontal(|ui| {
                        let (r, _) = ui.allocate_exact_size(vec2(90.0, 60.0), Sense::hover());
                        ui.painter().rect(r, 8.0, Color32::from_rgb(rgb[0], rgb[1], rgb[2]), Stroke::new(1.0, c.border_strong), StrokeKind::Inside);
                        ui.vertical(|ui| {
                            for (i, name) in ["Red", "Green", "Blue"].into_iter().enumerate() { ui.horizontal(|ui| { ui.add(egui::Slider::new(&mut rgb[i], 0..=255)); muted(ui, name); }); }
                        });
                    });
                    let [r, g, b] = *rgb;
                    let (h, s, l) = hsl(*rgb);
                    ui.horizontal(|ui| for v in [format!("#{r:02X}{g:02X}{b:02X}"), format!("rgb({r}, {g}, {b})"), format!("hsl({h}, {s}%, {l}%)")] { if self.text_button(ui, &v, false).on_hover_text("Copy").clicked() { ui.ctx().copy_text(v); self.notice("Copied", NoticeKind::Plain, 2); } });
                }
            }
        });
        (go, true)
    }
}
fn hsl(rgb: [u8; 3]) -> (i32, i32, i32) {
    let [r, g, b] = rgb.map(|v| f64::from(v) / 255.0);
    let (max, min) = (r.max(g).max(b), r.min(g).min(b));
    let (l, d) = ((max + min) / 2.0, max - min);
    let s = if d == 0.0 { 0.0 } else { d / (1.0 - (2.0 * l - 1.0).abs()) };
    let h = if d == 0.0 { 0.0 } else if max == r { ((g - b) / d).rem_euclid(6.0) } else if max == g { (b - r) / d + 2.0 } else { (r - g) / d + 4.0 };
    ((h * 60.0).round() as i32 % 360, (s * 100.0).round() as i32, (l * 100.0).round() as i32)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn calculates() {
        for (sum, v) in [("2+3*4", 14.0), ("(2+3)*4", 20.0), ("2^3^2", 512.0), ("-2^2", -4.0), ("20% of 50", 10.0), ("5!", 120.0), ("sqrt(16)+1", 5.0), ("3 x 4", 12.0), ("1,000/8", 125.0), ("2*-3", -6.0), ("10-3-2=", 5.0)] { assert_eq!(calculate(sum), Some(v), "{sum}"); }
        for sum in ["", "2+", "hello", "(1", "1/0", "2 3", "alert(1)"] { assert_eq!(calculate(sum), None, "{sum}"); }
        assert_eq!((number(1234567.5, 2).as_str(), number(-0.001, 2).as_str(), number(12.0, 6).as_str()), ("1,234,567.5", "0", "12"));
    }
    #[test]
    fn converts() {
        let c = |n, a: &str, b: &str| { let (a, b) = (unit(a).unwrap(), unit(b).unwrap()); assert_eq!(a.0, b.0); convert(n, a.0, a.1, b.1) };
        assert!((c(10.0, "km", "miles") - 6.21371).abs() < 1e-4 && (c(100.0, "celsius", "f") - 212.0).abs() < 1e-9 && (c(6.0, "feet", "cm") - 182.88).abs() < 1e-9 && (c(1.0, "square feet", "m2") - 0.0929).abs() < 1e-4 && (c(2.0, "lbs", "ounces") - 32.0).abs() < 1e-9);
        assert_eq!((currency("$"), currency("eur"), currency("km")), (Some("USD"), Some("EUR"), None));
    }
    #[test]
    fn reads_times() {
        for (t, s) in [("5 minutes", 300.0), ("1h 30m", 5400.0), ("2:30", 150.0), ("5", 300.0), ("an hour", 3600.0), ("90 sec", 90.0)] { assert_eq!(duration(t), Some(s), "{t}"); }
        assert_eq!(duration("bomb"), None);
        assert_eq!((clock(3725.0).as_str(), clock(59.0).as_str()), ("1:02:05", "0:59"));
        assert_eq!((day_name("2026-12-29").as_str(), day_name("2024-02-29").as_str()), ("Tue", "Thu"));
        assert!(written(0).1.contains("1970"));
    }
    #[test]
    fn picks_the_right_card() {
        let ctx = Context::default();
        let kind = |q: &str| match card(q, &ctx) { None => "none", Some(Card::Timer { .. }) => "timer", Some(Card::Stopwatch { .. }) => "stopwatch", Some(Card::Calculator { .. }) => "calculator", Some(Card::Units { .. }) => "units", Some(Card::Clock { .. }) => "clock", Some(Card::Coin(_)) => "coin", Some(Card::Dice(_)) => "dice", Some(Card::Number { .. }) => "number", Some(Card::Password { .. }) => "password", Some(Card::Color(_)) => "color", Some(_) => "internet" };
        for (q, k) in [("timer 5 min", "timer"), ("10 minute timer", "timer"), ("best egg timer", "none"), ("stopwatch", "stopwatch"), ("2+2", "calculator"), ("what is 15% of 80", "calculator"), ("10 km to miles", "units"), ("6'2", "none"), ("what time is it", "clock"), ("date today", "clock"),
            ("flip a coin", "coin"), ("roll a die", "dice"), ("random number from 5 to 9", "number"), ("password generator", "password"), ("#ff8800", "color"), ("2024-10-01", "none"), ("24/7", "calculator"), ("how to cook rice", "none"), ("covid-19", "none"), ("windows 11 vs 10", "none"), ("wd-40", "none")] { assert_eq!(kind(q), k, "{q}"); }
    }
    #[test]
    fn random_things_stay_in_range() {
        assert!((0..200).all(|_| (5..=9).contains(&between("9", "5").unwrap())) && between("a", "2").is_none());
        assert!(roll(100).iter().all(|v| (1..=6).contains(v)));
        assert!(password(64, false).chars().all(|c| c.is_ascii_alphanumeric()) && password(20, true).len() == 20);
        assert_eq!((hsl([255, 136, 0]), hsl([0, 0, 0]), hsl([255, 255, 255])), ((32, 100, 50), (0, 0, 0), (0, 0, 100)));
        let (x, y) = spot(0.0, 0.0);
        assert!((x - 0.5).abs() < 1e-9 && (y - 0.5).abs() < 1e-9);
    }
}
