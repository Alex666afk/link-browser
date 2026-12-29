//! Saves the video on a page with yt-dlp, a free program that knows YouTube and many other sites. Link
//! only gets it, from its own release page and with its checksum, once you save a video.
use std::io::{BufRead, BufReader, Read};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use sha2::{Digest, Sha256};

use crate::{net, vpn};

const RELEASE: &str = "https://github.com/yt-dlp/yt-dlp/releases/latest/download";
/// Sites change often, and an old version stops working on them.
const FRESH: Duration = Duration::from_secs(14 * 86400);

/// The running program, or true if you cancelled.
pub type Running = Arc<Mutex<(Option<Child>, bool)>>;
pub fn stop(r: &Running) { let r = &mut *r.lock().unwrap(); r.1 = true; if let Some(c) = &mut r.0 { let _ = c.kill(); } }

fn tool(dir: &Path) -> Result<PathBuf, String> {
    let file = dir.join("yt-dlp.exe");
    let old = std::fs::metadata(&file).and_then(|m| m.modified()).map(|t| SystemTime::now().duration_since(t).unwrap_or_default() > FRESH);
    if matches!(old, Ok(false)) { return Ok(file); }
    let got = (|| {
        let sums = net::get(&format!("{RELEASE}/SHA2-256SUMS"), Duration::from_secs(20))?;
        let right = sums.lines().find_map(|l| l.split_once(char::is_whitespace).filter(|(_, n)| n.trim_start_matches([' ', '*']) == "yt-dlp.exe").map(|(s, _)| s.to_lowercase())).ok_or("its checksum is missing")?;
        let bytes = net::get_bytes(&format!("{RELEASE}/yt-dlp.exe"), Duration::from_secs(300), 100)?;
        if Sha256::digest(&bytes).iter().map(|b| format!("{b:02x}")).collect::<String>() != right { return Err("the file arrived damaged".to_owned()); }
        std::fs::create_dir_all(dir).and_then(|_| std::fs::write(&file, bytes)).map_err(|e| e.to_string())
    })();
    match got { Ok(()) => Ok(file), Err(_) if file.exists() => Ok(file), Err(e) => Err(format!("Couldn’t get the video tool: {e}")) }
}

/// Saves the video at `page` into `folder`. Reports (file, bytes so far, bytes in all). Waits until it's done.
pub fn save(page: &str, tools: &Path, folder: &Path, running: &Running, mut tell: impl FnMut(&Path, i64, i64)) -> Result<PathBuf, String> {
    let exe = tool(tools)?;
    let mut c = Command::new(exe);
    c.args(["--ignore-config", "--no-playlist", "--newline", "--progress", "--no-part", "--no-mtime", "--windows-filenames", "--encoding", "utf-8", "-f", "best[ext=mp4]/best"]);
    c.args(["--progress-template", "download:LINK %(progress.downloaded_bytes)s %(progress.total_bytes,progress.total_bytes_estimate)s %(info.filename)s", "--print", "after_move:SAVED %(filepath)s"]);
    c.arg("-o").arg(folder.join("%(title).150B [%(id)s].%(ext)s"));
    if let Some(p) = vpn::port() { c.args(["--proxy", &format!("http://127.0.0.1:{p}")]); }
    let mut child = c.args(["--", page]).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).creation_flags(0x0800_0000).spawn().map_err(|e| e.to_string())?;
    let (out, mut err) = (child.stdout.take().unwrap(), child.stderr.take().unwrap());
    let errors = std::thread::spawn(move || { let mut s = vec![]; let _ = err.read_to_end(&mut s); String::from_utf8_lossy(&s).into_owned() });
    { let mut r = running.lock().unwrap(); if r.1 { let _ = child.kill(); } r.0 = Some(child); }
    let mut saved = None;
    for l in BufReader::new(out).split(b'\n').map_while(Result::ok) {
        let l = String::from_utf8_lossy(&l);
        match progress(l.trim()) { Some(Line::At(done, all, file)) => tell(Path::new(&file), done, all), Some(Line::Saved(p)) => saved = Some(PathBuf::from(p)), None => {} }
    }
    let ended = running.lock().unwrap().0.take().is_some_and(|mut c| c.wait().is_ok_and(|s| s.success()));
    let errors = errors.join().unwrap_or_default();
    saved.filter(|_| ended).ok_or_else(|| friendly(&errors))
}
#[derive(Debug, PartialEq)]
enum Line { At(i64, i64, String), Saved(String) }
fn progress(l: &str) -> Option<Line> {
    if let Some(p) = l.strip_prefix("SAVED ") { return Some(Line::Saved(p.into())); }
    let mut p = l.strip_prefix("LINK ")?.splitn(3, ' ');
    let mut n = || p.next()?.parse::<f64>().ok().map(|v| v as i64);
    let (done, all) = (n().unwrap_or(0), n().unwrap_or(0));
    Some(Line::At(done, all, p.next()?.into()))
}
fn friendly(e: &str) -> String {
    let last = e.lines().rev().find_map(|l| l.trim().strip_prefix("ERROR:")).unwrap_or("").trim();
    let low = last.to_lowercase();
    if ["unsupported url", "no video", "unable to extract", "not a valid url", "no media"].iter().any(|s| low.contains(s)) { return "There’s no video on this page that can be saved.".into(); }
    if ["sign in", "age", "log in", "login", "private", "members-only"].iter().any(|s| low.contains(s)) { return "This video is private or needs you to be signed in.".into(); }
    if last.is_empty() { "The video couldn’t be saved.".into() } else { format!("The video couldn’t be saved: {}", last.chars().take(160).collect::<String>()) }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reads_what_the_tool_says() {
        assert_eq!(progress(r"LINK 1024 4096.5 C:\a b\x.mp4"), Some(Line::At(1024, 4096, r"C:\a b\x.mp4".into())));
        assert_eq!(progress("LINK 10 NA x.mp4"), Some(Line::At(10, 0, "x.mp4".into())));
        assert_eq!(progress(r"SAVED C:\é.mp4"), Some(Line::Saved(r"C:\é.mp4".into())));
        assert_eq!(progress("[info] hello"), None);
        assert!(friendly("WARNING: x\nERROR: Unsupported URL: https://a").contains("no video") && friendly("").contains("couldn’t"));
    }
}
