//! Link VPN. Pages and Link's own requests go to a small relay inside Link, which passes them on through
//! the Tor network or through your own server. While the VPN is on, a connection takes that route or fails:
//! it never quietly goes out directly.
use std::io::{Error, Result};
use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock, RwLock};
use std::time::Duration;

use arti_client::{CountryCode, DormantMode, StreamPrefs, TorClient, config::TorClientConfigBuilder};
use base64::Engine as _;
use futures::StreamExt;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, copy_bidirectional_with_sizes};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::watch;
use tokio::time::timeout;
use tor_rtcompat::PreferredRuntime;

use crate::net;

pub const COUNTRIES: [(&str, &str); 23] = [
    ("", "Fastest"), ("at", "Austria"), ("au", "Australia"), ("ca", "Canada"), ("ch", "Switzerland"), ("cz", "Czechia"), ("de", "Germany"), ("dk", "Denmark"), ("es", "Spain"), ("fi", "Finland"), ("fr", "France"), ("gb", "United Kingdom"),
    ("ie", "Ireland"), ("it", "Italy"), ("jp", "Japan"), ("lu", "Luxembourg"), ("nl", "Netherlands"), ("no", "Norway"), ("pl", "Poland"), ("ro", "Romania"), ("se", "Sweden"), ("sg", "Singapore"), ("us", "United States"),
];
/// The country in a sentence: "the Netherlands", but "Spain".
pub fn the_country(code: &str) -> String { let n = country_name(code); if ["United ", "Netherlands", "Czech Republic", "Philippines"].iter().any(|s| n.starts_with(s)) { format!("the {n}") } else { n } }
pub fn country_name(code: &str) -> String { COUNTRIES.iter().find(|(c, n)| !c.is_empty() && c.eq_ignore_ascii_case(code) && !n.is_empty()).map_or(code.to_uppercase(), |(_, n)| (*n).to_owned()) }

#[derive(Clone, Debug, PartialEq, Default)]
pub enum Route {
    /// The VPN is off: straight to the site.
    #[default]
    Direct,
    Tor { country: String },
    Server(Server),
    /// The VPN is on but can't work, and why.
    Blocked(String),
}
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Server { pub kind: Kind, pub host: String, pub port: u16, pub user: String, pub password: String }
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub enum Kind { #[default] Socks5, Http, Https }

#[derive(Clone, Debug, PartialEq)]
pub enum State { Off, Connecting(u8), On, Failed(String) }
/// Where sites see you.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Place { pub ip: String, pub code: String }

trait Pipe: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Pipe for T {}
type Up = Box<dyn Pipe>;
type Tor = Arc<TorClient<PreferredRuntime>>;

struct Shared {
    dir: PathBuf,
    port: u16,
    route: RwLock<Route>,
    /// Sites that go around the VPN because you said so.
    skip: RwLock<Vec<String>>,
    state: Mutex<(State, Option<Place>)>,
    /// Goes up when the route changes: connections made before that close.
    turn: watch::Sender<u64>,
    prefs: Mutex<StreamPrefs>,
    tor: tokio::sync::Mutex<Option<Tor>>,
    changed: Box<dyn Fn() + Send + Sync>,
}
struct Vpn { shared: Arc<Shared>, tasks: tokio::runtime::Runtime }
static VPN: OnceLock<Vpn> = OnceLock::new();

/// Opens the relay. It costs nothing until then, so Link only does this once the VPN is wanted.
pub fn start(dir: PathBuf, changed: impl Fn() + Send + Sync + 'static) -> std::result::Result<(), String> {
    if VPN.get().is_some() { return Ok(()); }
    let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).and_then(|l| { l.set_nonblocking(true)?; Ok(l) }).map_err(|e| e.to_string())?;
    let port = listener.local_addr().map_err(|e| e.to_string())?.port();
    let tasks = tokio::runtime::Builder::new_multi_thread().worker_threads(2).thread_name("vpn").enable_all().build().map_err(|e| e.to_string())?;
    let shared = Arc::new(Shared {
        dir, port, route: RwLock::new(Route::Blocked("The VPN is starting.".into())), skip: Default::default(), state: Mutex::new((State::Connecting(0), None)),
        turn: watch::channel(0).0, prefs: Default::default(), tor: Default::default(), changed: Box::new(changed),
    });
    let relay = shared.clone();
    tasks.spawn(async move {
        let Ok(listener) = TcpListener::from_std(listener) else { return };
        loop {
            match listener.accept().await {
                Ok((client, _)) => { tokio::spawn(serve(client, relay.clone())); }
                Err(_) => tokio::time::sleep(Duration::from_millis(100)).await,
            }
        }
    });
    let _ = VPN.set(Vpn { shared, tasks });
    Ok(())
}
/// The relay's port, once it runs. Everything Link loads goes through it from then on.
pub fn port() -> Option<u16> { VPN.get().map(|v| v.shared.port) }
pub fn state() -> (State, Option<Place>) { VPN.get().map_or((State::Off, None), |v| v.shared.state.lock().unwrap().clone()) }

/// Changes the route. Takes effect at once, also for pages that are open.
pub fn set(route: Route, skip: Vec<String>) {
    let Some(v) = VPN.get() else { return };
    let s = &v.shared;
    let same_skips = std::mem::replace(&mut *s.skip.write().unwrap(), skip.clone()) == skip;
    if *s.route.read().unwrap() == route { if !same_skips { s.turn.send_modify(|t| *t += 1); } return; }
    *s.route.write().unwrap() = route.clone();
    s.turn.send_modify(|t| *t += 1);
    let mut prefs = StreamPrefs::new();
    prefs.optimistic().new_isolation_group();
    if let Route::Tor { country } = &route && let Ok(c) = country.parse::<CountryCode>() { prefs.exit_country(c); }
    *s.prefs.lock().unwrap() = prefs;
    s.tell(match &route { Route::Direct => State::Off, Route::Blocked(why) => State::Failed(why.clone()), _ => State::Connecting(0) }, None);
    v.tasks.spawn(connect(s.clone(), route));
}
/// Leaves the Tor network somewhere else, for a site that blocks the current exit.
pub fn new_exit() {
    let Some(v) = VPN.get() else { return };
    let route = v.shared.route.read().unwrap().clone();
    let Route::Tor { country } = &route else { return };
    {
        let mut prefs = v.shared.prefs.lock().unwrap();
        prefs.new_isolation_group();
        if country.is_empty() { prefs.any_exit_country(); }
    }
    let old = v.shared.state.lock().unwrap().1.clone();
    v.shared.turn.send_modify(|t| *t += 1);
    v.shared.tell(State::On, None);
    let s = v.shared.clone();
    v.tasks.spawn(async move {
        for _ in 0..3 {
            let turn = *s.turn.borrow();
            let Ok(place) = locate(&s).await else { continue };
            if *s.turn.borrow() != turn { return; }
            if old.as_ref().is_some_and(|o| o.ip == place.ip) { s.prefs.lock().unwrap().new_isolation_group(); continue; }
            return settle(&s, &route, place).await;
        }
    });
}

impl Shared {
    fn tell(&self, state: State, place: Option<Place>) { *self.state.lock().unwrap() = (state, place); (self.changed)(); }
    async fn tor(&self) -> Result<Tor> {
        let mut tor = self.tor.lock().await;
        if let Some(t) = &*tor { return Ok(t.clone()); }
        let dir = self.dir.join("tor");
        let config = TorClientConfigBuilder::from_directories(dir.join("state"), dir.join("cache")).build().map_err(Error::other)?;
        let client = TorClient::with_runtime(PreferredRuntime::current()?).config(config).create_unbootstrapped_async().await.map_err(Error::other)?;
        Ok(tor.insert(client).clone())
    }
}

/// Gets the route working and keeps trying until it does, or until you choose another.
async fn connect(s: Arc<Shared>, route: Route) {
    let mut turns = s.turn.subscribe();
    let mine = *turns.borrow_and_update();
    if !matches!(route, Route::Tor { .. }) && let Some(t) = &*s.tor.lock().await { t.set_dormant(DormantMode::Soft); }
    if matches!(route, Route::Direct | Route::Blocked(_)) { return; }
    let work = async {
        loop {
            let done = match &route { Route::Tor { .. } => bootstrap(&s).await, _ => Ok(()) };
            let done = match done { Ok(()) => locate(&s).await, Err(e) => Err(e) };
            match done {
                Ok(place) => return settle(&s, &route, place).await,
                Err(e) => s.tell(State::Failed(match &route {
                    Route::Tor { country } if !country.is_empty() && s.tor.lock().await.as_ref().is_some_and(|t| t.bootstrap_status().ready_for_traffic()) => format!("No way out through {} right now. Try another country.", the_country(country)),
                    Route::Tor { .. } => "Can’t reach the VPN. Check your internet connection.".into(),
                    _ => format!("Your server doesn’t work: {e}"),
                }), None),
            }
            tokio::time::sleep(Duration::from_secs(8)).await;
        }
    };
    tokio::select! { _ = work => {}, _ = async { while turns.changed().await.is_ok() { if *turns.borrow() != mine { let r = s.route.read().unwrap().clone(); if r != route { return; } } } } => {} }
}
async fn bootstrap(s: &Arc<Shared>) -> Result<()> {
    let tor = s.tor().await?;
    tor.set_dormant(DormantMode::Normal);
    let mut events = tor.bootstrap_events();
    let ready = tor.bootstrap();
    tokio::pin!(ready);
    loop {
        tokio::select! {
            r = &mut ready => return r.map_err(Error::other),
            Some(e) = events.next() => s.tell(State::Connecting((e.as_frac() * 100.0) as u8), None),
        }
    }
}
/// Asks a website for our address, over the VPN. The country comes from a list inside Link.
async fn locate(s: &Arc<Shared>) -> Result<Place> {
    let port = s.port;
    let ask = move || { let wait = Duration::from_secs(25); net::get_through(port, "https://api.ipify.org/", wait).or_else(|_| net::get_through(port, "https://icanhazip.com/", wait)) };
    let text = tokio::task::spawn_blocking(ask).await.map_err(Error::other)?.map_err(Error::other)?;
    let ip: IpAddr = text.trim().parse().map_err(|_| Error::other("no address"))?;
    static LIST: OnceLock<Arc<tor_geoip::GeoipDb>> = OnceLock::new();
    let code = LIST.get_or_init(tor_geoip::GeoipDb::new_embedded).lookup_country_code(ip).map(|c| c.to_string()).unwrap_or_default();
    Ok(Place { ip: ip.to_string(), code })
}
/// Tor may use several exits at once. Keeping them in one country means sites agree on where you are.
async fn settle(s: &Arc<Shared>, route: &Route, place: Place) {
    if *s.route.read().unwrap() != *route { return; }
    s.tell(State::On, Some(place.clone()));
    if let (Route::Tor { country }, Ok(code)) = (route, place.code.parse::<CountryCode>()) && country.is_empty() {
        s.prefs.lock().unwrap().exit_country(code);
        if let Ok(place) = locate(s).await && *s.route.read().unwrap() == *route { s.tell(State::On, Some(place)); }
    }
}

// ---------- the relay ----------
async fn serve(mut client: TcpStream, s: Arc<Shared>) {
    let _ = client.set_nodelay(true);
    let mut turns = s.turn.subscribe();
    turns.mark_unchanged();
    let work = async {
        let (host, port, http) = timeout(Duration::from_secs(10), hello(&mut client)).await.map_err(|_| Error::other("too slow"))??;
        let up = timeout(Duration::from_secs(60), dial(&s, &host, port)).await.unwrap_or_else(|_| Err(Error::other("too slow")));
        let answer: &[u8] = match (&up, http) {
            (Ok(_), true) => b"HTTP/1.1 200 OK\r\n\r\n",
            (Err(_), true) => b"HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\n\r\n",
            (Ok(_), false) => &[5, 0, 0, 1, 0, 0, 0, 0, 0, 0],
            (Err(_), false) => &[5, 4, 0, 1, 0, 0, 0, 0, 0, 0],
        };
        client.write_all(answer).await?;
        let mut up = up?;
        copy_bidirectional_with_sizes(&mut client, &mut up, 16 << 10, 32 << 10).await?;
        Result::Ok(())
    };
    tokio::select! { _ = work => {}, _ = turns.changed() => {} }
}
/// What the client wants: SOCKS5 from pages, HTTP CONNECT from Link itself.
async fn hello(c: &mut TcpStream) -> Result<(String, u16, bool)> {
    let bad = || Error::other("not understood");
    if c.read_u8().await? != 5 {
        let mut head = vec![];
        while !head.ends_with(b"\r\n\r\n") { if head.len() > 8192 { return Err(bad()); } head.push(c.read_u8().await?); }
        let line = String::from_utf8_lossy(&head).lines().next().unwrap_or_default().to_owned();
        let target = line.strip_prefix("ONNECT ").and_then(|l| l.split(' ').next()).ok_or_else(bad)?;
        let (host, port) = target.rsplit_once(':').ok_or_else(bad)?;
        return Ok((host.trim_matches(['[', ']']).to_owned(), port.parse().map_err(|_| bad())?, true));
    }
    let count = c.read_u8().await?;
    c.read_exact(&mut vec![0; count as usize]).await?;
    c.write_all(&[5, 0]).await?;
    let mut head = [0; 4];
    c.read_exact(&mut head).await?;
    if head[1] != 1 { c.write_all(&[5, 7, 0, 1, 0, 0, 0, 0, 0, 0]).await?; return Err(bad()); }
    let host = address(c, head[3]).await?;
    Ok((host, c.read_u16().await?, false))
}
/// An address as SOCKS writes it, without the port.
async fn address(c: &mut (impl AsyncRead + Unpin), kind: u8) -> Result<String> {
    Ok(match kind {
        1 => { let mut b = [0; 4]; c.read_exact(&mut b).await?; IpAddr::from(b).to_string() }
        4 => { let mut b = [0; 16]; c.read_exact(&mut b).await?; IpAddr::from(b).to_string() }
        3 => { let mut b = vec![0; c.read_u8().await? as usize]; c.read_exact(&mut b).await?; String::from_utf8(b).map_err(|_| Error::other("not a name"))? }
        _ => return Err(Error::other("not understood")),
    })
}
/// This computer and its own network, such as a router's page. Those never leave the house.
pub fn is_near(host: &str) -> bool {
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    match host.parse::<IpAddr>() {
        Ok(IpAddr::V4(ip)) => ip.is_loopback() || ip.is_private() || ip.is_link_local(),
        Ok(IpAddr::V6(ip)) => ip.is_loopback() || ip.is_unique_local() || ip.is_unicast_link_local(),
        Err(_) => !host.contains('.') || [".localhost", ".local", ".lan", ".home.arpa", ".internal"].iter().any(|e| host.ends_with(e)),
    }
}
fn is_skipped(host: &str, skip: &[String]) -> bool { let host = host.to_ascii_lowercase(); skip.iter().any(|s| host == *s || host.strip_suffix(s.as_str()).is_some_and(|h| h.ends_with('.'))) }

async fn dial(s: &Arc<Shared>, host: &str, port: u16) -> Result<Up> {
    let route = s.route.read().unwrap().clone();
    if route == Route::Direct || is_near(host) || is_skipped(host, &s.skip.read().unwrap()) { return Ok(Box::new(direct(host, port).await?)); }
    match route {
        Route::Direct | Route::Blocked(_) => Err(Error::other("blocked")),
        Route::Tor { .. } => {
            let tor = s.tor().await?;
            let prefs = s.prefs.lock().unwrap().clone();
            Ok(Box::new(tor.connect_with_prefs((host, port), &prefs).await.map_err(Error::other)?))
        }
        Route::Server(server) => through(&server, host, port).await,
    }
}
async fn direct(host: &str, port: u16) -> Result<TcpStream> {
    let mut all: Vec<SocketAddr> = tokio::net::lookup_host((host, port)).await?.collect();
    all.sort_by_key(|a| a.is_ipv6());
    let mut last = Error::other("no address");
    for a in all {
        match timeout(Duration::from_secs(6), TcpStream::connect(a)).await { Ok(Ok(c)) => { let _ = c.set_nodelay(true); return Ok(c); } Ok(Err(e)) => last = e, Err(_) => last = Error::other("too slow") }
    }
    Err(last)
}
/// A connection through your own server.
async fn through(server: &Server, host: &str, port: u16) -> Result<Up> {
    let tcp = direct(&server.host, server.port).await?;
    let mut up: Up = match server.kind {
        Kind::Https => { let tls = native_tls::TlsConnector::new().map_err(Error::other)?; Box::new(tokio_native_tls::TlsConnector::from(tls).connect(&server.host, tcp).await.map_err(Error::other)?) }
        _ => Box::new(tcp),
    };
    if server.kind == Kind::Socks5 {
        let named = !server.user.is_empty();
        up.write_all(if named { &[5, 2, 0, 2] } else { &[5, 1, 0] }).await?;
        up.flush().await?;
        let mut two = [0; 2];
        up.read_exact(&mut two).await?;
        match two {
            [5, 0] => {}
            [5, 2] if named => {
                let (u, p) = (server.user.as_bytes(), server.password.as_bytes());
                if u.len() > 255 || p.len() > 255 { return Err(Error::other("the username or password is too long")); }
                up.write_all(&[&[1, u.len() as u8], u, &[p.len() as u8], p].concat()).await?;
                up.flush().await?;
                up.read_exact(&mut two).await?;
                if two[1] != 0 { return Err(Error::other("it refused the username and password")); }
            }
            _ => return Err(Error::other("it wants a username and password")),
        }
        let mut ask = vec![5, 1, 0];
        match host.parse::<IpAddr>() {
            Ok(IpAddr::V4(ip)) => { ask.push(1); ask.extend(ip.octets()); }
            Ok(IpAddr::V6(ip)) => { ask.push(4); ask.extend(ip.octets()); }
            Err(_) if host.len() < 256 => { ask.push(3); ask.push(host.len() as u8); ask.extend(host.as_bytes()); }
            Err(_) => return Err(Error::other("the address is too long")),
        }
        ask.extend(port.to_be_bytes());
        up.write_all(&ask).await?;
        up.flush().await?;
        let mut head = [0; 4];
        up.read_exact(&mut head).await?;
        if head[1] != 0 { return Err(Error::other("it can’t reach the site")); }
        address(&mut up, head[3]).await?;
        up.read_u16().await?;
        return Ok(up);
    }
    let target = if host.contains(':') { format!("[{host}]:{port}") } else { format!("{host}:{port}") };
    let login = if server.user.is_empty() { String::new() } else { format!("Proxy-Authorization: Basic {}\r\n", base64::engine::general_purpose::STANDARD.encode(format!("{}:{}", server.user, server.password))) };
    up.write_all(format!("CONNECT {target} HTTP/1.1\r\nHost: {target}\r\n{login}\r\n").as_bytes()).await?;
    up.flush().await?;
    let mut head = vec![];
    while !head.ends_with(b"\r\n\r\n") { if head.len() > 16384 { return Err(Error::other("not understood")); } head.push(up.read_u8().await?); }
    match String::from_utf8_lossy(&head).split(' ').nth(1) {
        Some("200") => Ok(up),
        Some("407") => Err(Error::other(if login.is_empty() { "it wants a username and password" } else { "it refused the username and password" })),
        _ => Err(Error::other("it can’t reach the site")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    #[test]
    fn knows_what_stays_at_home() {
        for h in ["localhost", "a.localhost", "router", "192.168.1.1", "10.0.0.2", "127.0.0.1", "::1", "fe80::1", "nas.local"] { assert!(is_near(h), "{h}"); }
        for h in ["example.com", "8.8.8.8", "2606:4700::1", "local.example.com", "172.32.0.1"] { assert!(!is_near(h), "{h}"); }
        let skip = vec!["bank.test".to_owned()];
        assert!(is_skipped("bank.test", &skip) && is_skipped("www.BANK.test", &skip) && !is_skipped("mybank.test", &skip) && !is_skipped("bank.test.evil.test", &skip));
    }
    /// A server that answers each connection with `f`, and its port.
    fn server(f: impl Fn(&mut std::net::TcpStream) -> std::io::Result<()> + Send + Sync + 'static) -> u16 {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        let f = Arc::new(f);
        std::thread::spawn(move || for c in l.incoming() { let f = f.clone(); std::thread::spawn(move || f(&mut c.unwrap())); });
        port
    }
    fn wait(ok: impl Fn(&State) -> bool) -> State { for _ in 0..100 { let s = state().0; if ok(&s) { return s; } std::thread::sleep(Duration::from_millis(50)); } panic!("still {:?}", state()) }
    fn ask(name: &str) -> std::io::Result<Vec<u8>> {
        let mut c = std::net::TcpStream::connect(("127.0.0.1", port().unwrap()))?;
        c.set_read_timeout(Some(Duration::from_secs(5)))?;
        c.write_all(&[5, 1, 0])?;
        c.read_exact(&mut [0; 2])?;
        c.write_all(&[&[5, 1, 0, 3, name.len() as u8], name.as_bytes(), &[0, 80]].concat())?;
        let mut head = [0; 10];
        c.read_exact(&mut head)?;
        if head[1] != 0 { return Err(Error::other("refused")); }
        c.write_all(b"hi")?;
        let mut out = vec![];
        c.read_to_end(&mut out)?;
        Ok(out)
    }
    /// One test for all of it, because there's one relay.
    #[test]
    fn goes_through_your_server_or_nowhere() {
        // A SOCKS server that wants a password and says where it was asked to go.
        let socks = server(|c| {
            let mut b = [0; 4]; c.read_exact(&mut b)?;
            c.write_all(&[5, 2])?;
            let mut login = [0; 11]; c.read_exact(&mut login)?;
            let good = login == *b"\x01\x04user\x04pass";
            c.write_all(&[1, u8::from(!good)])?;
            if !good { return Ok(()); }
            let mut head = [0; 5]; c.read_exact(&mut head)?;
            let mut name = vec![0; head[4] as usize + 2]; c.read_exact(&mut name)?;
            c.write_all(&[5, 0, 0, 1, 0, 0, 0, 0, 0, 0])?;
            let mut hi = [0; 2]; c.read_exact(&mut hi)?;
            name.truncate(name.len() - 2);
            c.write_all(&name)
        });
        let http = server(|c| {
            let mut head = vec![]; let mut b = [0];
            while !head.ends_with(b"\r\n\r\n") { c.read_exact(&mut b)?; head.push(b[0]); }
            let head = String::from_utf8_lossy(&head).into_owned();
            if !head.contains("Proxy-Authorization: Basic dXNlcjpwYXNz\r\n") { return c.write_all(b"HTTP/1.1 407 No\r\n\r\n"); }
            c.write_all(b"HTTP/1.1 200 OK\r\n\r\n")?;
            let mut hi = [0; 2]; c.read_exact(&mut hi)?;
            c.write_all(head.split(' ').nth(1).unwrap().as_bytes())
        });
        start(std::env::temp_dir().join("link-vpn-test"), || {}).unwrap();
        assert!(ask("before.test").is_err(), "nothing gets out before a route is chosen");
        let to = |kind, port, password: &str| Route::Server(Server { kind, host: "127.0.0.1".into(), port, user: "user".into(), password: password.into() });
        set(to(Kind::Socks5, socks, "pass"), vec!["around.test".into()]);
        assert_eq!(ask("site.test").unwrap(), b"site.test");
        assert!(ask("around.test").is_err(), "goes out directly, where it doesn't exist");
        set(to(Kind::Socks5, socks, "nope"), vec![]);
        assert!(ask("site.test").is_err());
        set(to(Kind::Http, http, "pass"), vec![]);
        assert_eq!(ask("site.test").unwrap(), b"site.test:80");
        set(to(Kind::Http, 1, "pass"), vec![]);
        assert!(ask("site.test").is_err(), "a dead server means no connection");
        assert!(matches!(wait(|s| matches!(s, State::Failed(_))), State::Failed(_)));
        // Connections from before a change don't live on.
        let still = server(|c| { let mut b = [0; 64]; while c.read(&mut b)? > 0 {} Ok(()) });
        set(Route::Direct, vec![]);
        assert_eq!(state().0, State::Off);
        let mut c = std::net::TcpStream::connect(("127.0.0.1", port().unwrap())).unwrap();
        c.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        c.write_all(format!("CONNECT 127.0.0.1:{still} HTTP/1.1\r\n\r\n").as_bytes()).unwrap();
        let mut b = [0; 19]; c.read_exact(&mut b).unwrap();
        assert!(b.starts_with(b"HTTP/1.1 200"));
        set(Route::Blocked("no".into()), vec![]);
        assert!(matches!(c.read(&mut b), Ok(0) | Err(_)) && ask("site.test").is_err());
    }
}
