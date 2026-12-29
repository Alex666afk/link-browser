//! Small web requests Link makes itself (filter lists, suggestions, Link Search), off the main thread.
use std::sync::OnceLock;
use std::time::Duration;

use crate::vpn;

pub const UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/146.0.0.0 Safari/537.36";

fn agent(relay: Option<u16>) -> &'static ureq::Agent {
    static DIRECT: OnceLock<ureq::Agent> = OnceLock::new();
    static RELAY: OnceLock<ureq::Agent> = OnceLock::new();
    let (cell, proxy) = match relay { None => (&DIRECT, None), Some(port) => (&RELAY, Some(ureq::Proxy::builder(ureq::ProxyProtocol::Http).host("127.0.0.1").port(port).force_tunnel(true).build().expect("the relay's address is always valid, and going around it is never an option"))) };
    cell.get_or_init(|| {
        ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(30)))
            .user_agent(UA)
            .proxy(proxy)
            // Connections kept for later would still use the old route after you change it.
            .max_idle_connections(if relay.is_some() { 0 } else { 10 })
            .tls_config(ureq::tls::TlsConfig::builder().provider(ureq::tls::TlsProvider::NativeTls).root_certs(ureq::tls::RootCerts::PlatformVerifier).build())
            .build()
            .new_agent()
    })
}

/// Link's own requests take the same way as the pages: through the VPN when it's on.
pub fn get(url: &str, timeout: Duration) -> Result<String, String> { get_by(vpn::port(), url, timeout) }
pub fn get_through(relay: u16, url: &str, timeout: Duration) -> Result<String, String> { get_by(Some(relay), url, timeout) }
fn get_by(relay: Option<u16>, url: &str, timeout: Duration) -> Result<String, String> {
    let mut r = agent(relay).get(url).config().timeout_global(Some(timeout)).build().call().map_err(|e| e.to_string())?;
    r.body_mut().with_config().limit(40 << 20).read_to_string().map_err(|e| e.to_string())
}
pub fn get_bytes(url: &str, timeout: Duration, megabytes: u64) -> Result<Vec<u8>, String> {
    let mut r = agent(vpn::port()).get(url).config().timeout_global(Some(timeout)).build().call().map_err(|e| e.to_string())?;
    r.body_mut().with_config().limit(megabytes << 20).read_to_vec().map_err(|e| e.to_string())
}
/// For the map: OpenStreetMap wants to know which program is asking, not which browser it looks like.
pub fn get_as_link(url: &str, timeout: Duration) -> Result<Vec<u8>, String> {
    let mut r = agent(vpn::port()).get(url).header("User-Agent", "LinkBrowser/1.1").config().timeout_global(Some(timeout)).build().call().map_err(|e| e.to_string())?;
    r.body_mut().with_config().limit(4 << 20).read_to_vec().map_err(|e| e.to_string())
}
pub fn post_form(url: &str, fields: &[(String, String)], timeout: Duration) -> Result<String, String> {
    let fields = fields.iter().map(|(k, v)| (k.as_str(), v.as_str()));
    let mut r = agent(vpn::port()).post(url).config().timeout_global(Some(timeout)).build().send_form(fields).map_err(|e| e.to_string())?;
    r.body_mut().read_to_string().map_err(|e| e.to_string())
}
pub fn encode(s: &str) -> String { url::form_urlencoded::byte_serialize(s.as_bytes()).collect() }
