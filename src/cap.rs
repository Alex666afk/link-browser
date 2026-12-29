//! Ultra RAM Saver's limit. Link and its web engine are many programs; this keeps all of them together
//! under a fixed amount of memory. Each gets a share it can't go over, and what doesn't fit leaves the
//! memory: Windows keeps it on the disk until it's needed. So pages get slower instead of bigger.
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::Relaxed};
use std::time::Instant;

use windows::Win32::Foundation::{CloseHandle, FILETIME, HANDLE, INVALID_HANDLE_VALUE, WAIT_OBJECT_0};
use windows::Win32::System::JobObjects::*;
use windows::Win32::System::Memory::*;
use windows::Win32::System::ProcessStatus::EmptyWorkingSet;
use windows::Win32::System::Threading::*;

use crate::ram;

/// What Link promises, in MB.
pub const LIMIT: u64 = 150;
/// What it aims for. The rest is room for the moments between two looks.
const GOAL: f64 = 122.0;
/// With less than this left, somebody has to give memory back.
const TIGHT: f64 = 10.0;
/// And then until this much is free again, so it doesn't happen all the time.
const ROOMY: f64 = 30.0;
/// How often it looks, in milliseconds: while programs grow, and while they don't.
const GROWING: u32 = 40;
const CALM: u32 = 150;
/// And after somebody gave their memory back, as much of it returns right away.
const AT_ONCE: u32 = 10;
/// How long it looks that often after you went back to a frozen tab, in milliseconds.
const HURRY: u64 = 1500;
/// Room for the shared code that returns with it.
const CODE: f64 = 12.0;
/// The window itself: while nothing in it changes, and while it's being used.
const RESTING: f64 = 12.0;
const DRAWING: f64 = 36.0;
/// More for the VPN, which is part of Link.
const VPN: f64 = 26.0;
/// A new program's first share, code included, until it's looked at.
const FIRST: f64 = 40.0;
#[link(name = "kernel32")]
unsafe extern "system" {
    fn CreateIoCompletionPort(file: HANDLE, port: HANDLE, key: usize, threads: u32) -> HANDLE;
    fn GetQueuedCompletionStatus(port: HANDLE, what: *mut u32, key: *mut usize, about: *mut usize, wait: u32) -> i32;
    fn PostQueuedCompletionStatus(port: HANDLE, what: u32, key: usize, about: usize) -> i32;
}
const NEW_PROCESS: u32 = 6;
const WAKE: u32 = u32::MAX;

pub struct Cap { on: AtomicBool, vpn: AtomicBool, drawn: AtomicU64, hurry: AtomicU64, engine: AtomicU32, started: AtomicBool, since: Instant, port: Port }
struct Port(HANDLE);
unsafe impl Send for Port {}
unsafe impl Sync for Port {}

impl Cap {
    pub fn new() -> Arc<Self> {
        let port = unsafe { CreateIoCompletionPort(INVALID_HANDLE_VALUE, HANDLE::default(), 0, 1) };
        Arc::new(Self { on: AtomicBool::new(false), vpn: AtomicBool::new(false), drawn: AtomicU64::new(0), hurry: AtomicU64::new(0), engine: AtomicU32::new(0), started: AtomicBool::new(false), since: Instant::now(), port: Port(port) })
    }
    pub fn set(self: &Arc<Self>, on: bool, vpn: bool) {
        // To see what the limit itself costs.
        #[cfg(feature = "testing")]
        let on = on && std::env::var_os("LINK_NO_LIMIT").is_none();
        self.vpn.store(vpn, Relaxed);
        if self.on.swap(on, Relaxed) == on { return; }
        if on && !self.started.swap(true, Relaxed) { let me = self.clone(); std::thread::spawn(move || me.keep()); }
        self.wake();
    }
    /// The window is being drawn, so it needs more for a moment.
    pub fn drawn(&self) { if self.on.load(Relaxed) && self.now() > self.drawn.swap(self.now(), Relaxed) + 1000 { self.wake(); } }
    /// You're going back to a frozen tab: its memory has to return right away.
    pub fn hurry(&self) { if self.on.load(Relaxed) { self.hurry.store(self.now(), Relaxed); self.wake(); } }
    /// The web engine's main program. Everything it starts is limited from its first moment.
    pub fn adopt(&self, pid: u32) { if self.engine.swap(pid, Relaxed) != pid { self.wake(); } }
    fn now(&self) -> u64 { self.since.elapsed().as_millis() as u64 + 2000 }
    fn wake(&self) { unsafe { PostQueuedCompletionStatus(self.port.0, WAKE, 0, 0); } }

    fn keep(&self) {
        let mut all: HashMap<u32, Program> = HashMap::new();
        // It has to keep up when the computer is busy, or programs could grow behind its back.
        unsafe { let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST); }
        let (mut every, mut before) = (GROWING, 0.0);
        let goal = GOAL;
        #[cfg(feature = "testing")]
        let goal = std::env::var("LINK_GOAL").ok().and_then(|g| g.parse().ok()).unwrap_or(goal);
        let (mut job, mut adopted, mut looked) = (None::<HANDLE>, 0, None::<Instant>);
        loop {
            let (mut what, mut key, mut about) = (0, 0, 0);
            let on = self.on.load(Relaxed);
            unsafe { GetQueuedCompletionStatus(self.port.0, &mut what, &mut key, &mut about, if on { every } else { u32::MAX }); }
            if !self.on.load(Relaxed) {
                for (_, p) in all.drain() { p.free(); }
                adopted = 0;
                looked = None;
                continue;
            }
            if what == NEW_PROCESS && about != 0 { let pid = about as u32; if let Some(p) = Program::open(pid) { p.limit(FIRST); all.entry(pid).or_insert(p); } }
            let engine = self.engine.load(Relaxed);
            if engine != adopted {
                if let Some(old) = job.take() { unsafe { let _ = CloseHandle(old); } }
                (adopted, job, looked) = (engine, watch(engine, self.port.0), None);
            }
            // The engine tells about new programs itself, except the few that were there before it was adopted.
            if looked.is_none_or(|t| t.elapsed().as_millis() > if job.is_some() { 5000 } else { 500 }) {
                looked = Some(Instant::now());
                for pid in ram::family() { if !all.contains_key(&pid) && let Some(p) = Program::open(pid) { all.insert(pid, p); } }
            }
            all.retain(|_, p| p.look());
            let mut used: f64 = all.values().map(|p| p.own).sum();
            let hurry = self.now() < self.hurry.load(Relaxed) + HURRY;
            every = if hurry { AT_ONCE } else if used > before + 0.5 || used > goal - TIGHT { GROWING } else { CALM };
            let (tight, roomy) = if hurry { (ROOMY, ROOMY * 2.0) } else { (TIGHT, ROOMY) };
            before = used;
            let link = if self.now() < self.drawn.load(Relaxed) + 1500 { DRAWING } else { RESTING } + if self.vpn.load(Relaxed) { VPN } else { 0.0 };
            let me = std::process::id();
            let needs: Vec<Need> = all.iter().map(|(pid, p)| Need { size: p.size, busy: p.busy, fixed: (*pid == me).then_some(link) }).collect();
            for (p, share) in all.values_mut().zip(shares(&needs, goal)) { p.share = share; }
            // While there's room nobody is touched: a program that has to fetch its memory back keeps the processor busy.
            // Once it's tight, whoever is furthest over their share gives back all of it, and only what they really
            // use returns, which takes a few milliseconds. Programs that do nothing go first, as their share is tiny.
            if used > goal - tight {
                while used > goal - roomy {
                    let Some(p) = all.values_mut().filter(|p| p.own > 1.5 && !(hurry && p.grew > 0.3)).max_by(|a, b| a.over().total_cmp(&b.over())) else { break };
                    used -= p.own;
                    p.empty();
                    every = AT_ONCE;
                }
            }
            // What's left until the next look, divided by how much they do, and most of it to those that are growing. Growth can be anything, so all of it counts
            // as their own. That's what makes the goal certain.
            let left = (goal - used).max(2.0);
            let part = |p: &Program| p.share + if p.grew > 0.3 { goal } else { 0.0 };
            let sum: f64 = all.values().map(part).sum::<f64>().max(1.0);
            for p in all.values_mut() { let more = (left * part(p) / sum).max(0.5); p.limit(p.all + more); }
        }
    }
}

/// Makes Windows tell `port` about every program `engine` starts.
fn watch(engine: u32, port: HANDLE) -> Option<HANDLE> { unsafe {
    let job = CreateJobObjectW(None, None).ok()?;
    let to = JOBOBJECT_ASSOCIATE_COMPLETION_PORT { CompletionKey: std::ptr::null_mut(), CompletionPort: port };
    SetInformationJobObject(job, JobObjectAssociateCompletionPortInformation, (&raw const to).cast(), size_of_val(&to) as u32).ok()?;
    let p = OpenProcess(PROCESS_SET_QUOTA | PROCESS_TERMINATE, false, engine).ok()?;
    let done = AssignProcessToJobObject(job, p);
    let _ = CloseHandle(p);
    done.ok().map(|_| job)
} }

/// Sizes in MB: `own` is memory nobody shares, `all` includes shared code, `size` is what it asked for in total.
struct Program { handle: HANDLE, own: f64, grew: f64, all: f64, size: f64, busy: f64, share: f64, cpu: u64, seen: Instant, #[cfg(feature = "testing")] pid: u32, #[cfg(feature = "testing")] emptied: u32 }
impl Drop for Program { fn drop(&mut self) { unsafe { let _ = CloseHandle(self.handle); } } }
impl Program {
    fn open(pid: u32) -> Option<Self> {
        let handle = unsafe { OpenProcess(PROCESS_SET_QUOTA | PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE, false, pid) }.ok()?;
        Some(Self { handle, own: 0.0, grew: 0.0, all: 0.0, size: 0.0, busy: 0.0, share: 0.0, cpu: 0, seen: Instant::now(), #[cfg(feature = "testing")] pid, #[cfg(feature = "testing")] emptied: 0 })
    }
    /// Looks at it again. False once it has ended.
    fn look(&mut self) -> bool {
        if unsafe { WaitForSingleObject(self.handle, 0) } == WAIT_OBJECT_0 { return false; }
        let Some(m) = ram::memory(self.handle) else { return false };
        self.grew = mb(m.own) - self.own;
        (self.own, self.all, self.size) = (mb(m.own), mb(m.all), mb(m.size));
        let (mut a, mut b, mut kernel, mut user) = (FILETIME::default(), FILETIME::default(), FILETIME::default(), FILETIME::default());
        if unsafe { GetProcessTimes(self.handle, &mut a, &mut b, &mut kernel, &mut user) }.is_ok() {
            let cpu = [kernel, user].iter().map(|t| ((t.dwHighDateTime as u64) << 32) | t.dwLowDateTime as u64).sum::<u64>();
            let passed = self.seen.elapsed().as_secs_f64().max(0.001);
            if self.cpu > 0 { let now = (cpu - self.cpu) as f64 / 1e7 / passed; let k = (passed * 1.5).min(1.0); self.busy += (now - self.busy) * k; }
            (self.cpu, self.seen) = (cpu, Instant::now());
        }
        true
    }
    fn over(&self) -> f64 { self.own / self.share.max(0.5) }
    fn empty(&mut self) {
        unsafe { let _ = EmptyWorkingSet(self.handle); }
        #[cfg(feature = "testing")]
        { self.emptied += 1; if std::env::var_os("LINK_TELL").is_some() { eprintln!("emptied {} own {:.0} share {:.0} size {:.0} busy {:.2} times {}", self.pid, self.own, self.share, self.size, self.busy, self.emptied); } }
        (self.own, self.all) = (0.0, CODE.min(self.all));
    }
    fn limit(&self, mb: f64) { unsafe { let _ = SetProcessWorkingSetSizeEx(self.handle, 1 << 20, (mb.max(3.0) * 1048576.0) as usize, QUOTA_LIMITS_HARDWS_MIN_DISABLE | QUOTA_LIMITS_HARDWS_MAX_ENABLE); } }
    /// Back to how Windows treats every program.
    fn free(&self) { unsafe { let _ = SetProcessWorkingSetSizeEx(self.handle, 50 * 4096, 345 * 4096, QUOTA_LIMITS_HARDWS_MIN_DISABLE | QUOTA_LIMITS_HARDWS_MAX_DISABLE); } }
}
fn mb(bytes: u64) -> f64 { bytes as f64 / 1048576.0 }

/// `fixed`: what Link itself always gets.
struct Need { size: f64, busy: f64, fixed: Option<f64> }
/// What's fair for each when `goal` MB are divided: more for those that do more, a bit more for big ones, and nobody
/// gets more than all they asked for. So small busy programs get most of what they want, and big ones the rest.
fn shares(all: &[Need], goal: f64) -> Vec<f64> {
    let mut out: Vec<f64> = all.iter().map(|n| n.fixed.unwrap_or(0.0).min(goal)).collect();
    let mut left = (goal - out.iter().sum::<f64>()).max(0.0);
    let weight = |n: &Need| n.size.max(1.0).sqrt() * (n.busy + 0.0005).sqrt();
    let mut open: Vec<usize> = (0..all.len()).filter(|i| all[*i].fixed.is_none()).collect();
    while !open.is_empty() {
        let sum: f64 = open.iter().map(|i| weight(&all[*i])).sum();
        let full: Vec<usize> = open.iter().copied().filter(|i| all[*i].size <= left * weight(&all[*i]) / sum).collect();
        if full.is_empty() { for i in open { out[i] = left * weight(&all[i]) / sum; } break; }
        for i in &full { out[*i] = all[*i].size; left -= all[*i].size; }
        open.retain(|i| !full.contains(i));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn never_gives_away_more_than_there_is() {
        let n = |size, busy, fixed| Need { size, busy, fixed };
        let video = [n(120.0, 0.0, Some(12.0)), n(285.0, 0.4, None), n(44.0, 0.05, None), n(17.0, 0.1, None), n(23.0, 0.0, None), n(8.0, 0.02, None), n(7.0, 0.0, None), n(2.0, 0.0, None)];
        let s = shares(&video, 130.0);
        assert!((s.iter().sum::<f64>() - 130.0).abs() < 0.1 && s[0] == 12.0 && s[1] > 65.0 && s[3] > 10.0 && s[4] < 5.0, "{s:?}");
        // Drawing with the graphics card: a big program that uses little of what it asked for.
        let card = shares(&[n(120.0, 0.0, Some(12.0)), n(290.0, 0.15, None), n(138.0, 0.05, None), n(45.0, 0.02, None), n(20.0, 0.0, None)], 122.0);
        assert!(card[1] > 55.0 && card[2] > 20.0 && card[3] > 7.0 && card[4] < 3.0, "{card:?}");
        let small = shares(&[n(50.0, 0.0, Some(12.0)), n(20.0, 0.1, None), n(30.0, 0.1, None)], 130.0);
        assert!(small.iter().sum::<f64>() < 130.1 && small[1] >= 20.0 && small[2] >= 30.0, "{small:?}");
        let crowd: Vec<Need> = (0..100).map(|_| n(100.0, 0.1, None)).collect();
        assert!(shares(&crowd, 130.0).iter().sum::<f64>() < 130.1);
        assert!(shares(&[], 130.0).is_empty());
    }
}
