//! Link Search: web results and a short article about what you searched for, without a web page.
use std::collections::HashSet;
use std::time::Duration;

use regex::Regex;
use serde_json::Value;

use crate::net::{self, encode};

const WEB: &str = "https://html.duckduckgo.com/html/";
/// The tests use a page of their own, so they don't bother the real one.
fn web() -> String {
    #[cfg(feature = "testing")]
    if let Ok(own) = std::env::var("LINK_SEARCH") { return own; }
    WEB.into()
}
fn is_question(html: &str) -> bool { html.contains("anomaly-modal") }

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Hit { pub title: String, pub url: String, pub text: String }
#[derive(Clone, Debug, Default)]
pub struct Article { pub title: String, pub about: String, pub text: String, pub url: String }
#[derive(Clone, Debug, Default)]
pub struct Results { pub hits: Vec<Hit>, pub article: Option<Article>, pub related: Vec<String>, pub next: Option<Vec<(String, String)>>,
    /// DuckDuckGo gave a question for people instead of results.
    pub question: bool }

fn re(cell: &'static std::sync::OnceLock<Regex>, pattern: &str) -> &'static Regex { cell.get_or_init(|| Regex::new(pattern).unwrap()) }
macro_rules! rx { ($p:literal) => {{ static R: std::sync::OnceLock<Regex> = std::sync::OnceLock::new(); re(&R, $p) }}; }

fn plain(html: &str) -> String {
    let s = rx!("<[^>]+>").replace_all(html, "");
    let s = s.replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&#x27;", "'").replace("&#39;", "'").replace("&nbsp;", " ");
    let s = rx!(r"&#(\d+);").replace_all(&s, |c: &regex::Captures| c[1].parse().ok().and_then(char::from_u32).map(String::from).unwrap_or_default());
    s.replace("&amp;", "&").split_whitespace().collect::<Vec<_>>().join(" ")
}
fn real_url(href: &str) -> Option<String> {
    let href = href.replace("&amp;", "&");
    let full = if href.starts_with("//") { format!("https:{href}") } else { href };
    let parsed = url::Url::parse(&full).ok()?;
    let target = parsed.query_pairs().find(|(k, _)| k == "uddg").map(|(_, v)| v.into_owned()).unwrap_or(full);
    (target.starts_with("http") && !target.contains("duckduckgo.com/y.js")).then_some(target)
}
fn hits(html: &str) -> Vec<Hit> {
    let mut seen = HashSet::new();
    html.split("<div class=\"result results_links").skip(1).filter_map(|block| {
        if block.get(..200.min(block.len())).is_some_and(|s| s.contains("result--ad")) { return None; }
        let a = rx!(r#"(?s)class="result__a" href="([^"]+)"[^>]*>(.*?)</a>"#).captures(block)?;
        let url = real_url(&a[1])?;
        let text = rx!(r#"(?s)class="result__snippet"[^>]*>(.*?)</a>"#).captures(block).map(|c| plain(&c[1])).unwrap_or_default();
        let key = url.split_once("://")?.1.trim_start_matches("www.").trim_end_matches(['/', '#', '?']).to_owned();
        seen.insert(key).then(|| Hit { title: plain(&a[2]), url, text })
    }).collect()
}
/// The hidden fields of the "next page" button.
fn next_page(html: &str) -> Option<Vec<(String, String)>> {
    let forms: Vec<_> = rx!(r#"(?s)<form[^>]*action="/html/"[^>]*>.*?</form>"#).find_iter(html).collect();
    forms.iter().rev().find_map(|f| {
        let fields: Vec<(String, String)> = rx!(r#"<input[^>]*name="([^"]+)"[^>]*value="([^"]*)""#).captures_iter(f.as_str()).map(|c| (c[1].to_owned(), plain(&c[2]))).collect();
        (fields.iter().any(|(k, _)| k == "s") && fields.iter().any(|(k, _)| k == "vqd")).then_some(fields)
    })
}

fn article(q: &str) -> Option<Article> {
    let wait = Duration::from_secs(5);
    let found: Value = serde_json::from_str(&net::get(&format!("https://en.wikipedia.org/w/api.php?action=query&list=search&srsearch={}&srlimit=1&format=json", encode(q)), wait).ok()?).ok()?;
    let title = found["query"]["search"][0]["title"].as_str()?.to_owned();
    let norm = |s: &str| rx!("[^a-z0-9]+").replace_all(&rx!(r"\(.*?\)").replace_all(&s.to_lowercase(), ""), " ").trim().to_owned();
    // Only when the article is clearly what you searched for ("octopus", "who is ada lovelace").
    if norm(&title) != rx!(r"^(who|what) (is|are|was|were) (the |a |an )?|^tell me about ").replace(&norm(q), "") { return None; }
    let s: Value = serde_json::from_str(&net::get(&format!("https://en.wikipedia.org/api/rest_v1/page/summary/{}", encode(&title.replace(' ', "_"))), wait).ok()?).ok()?;
    if s["type"] == "disambiguation" { return None; }
    let get = |v: &Value| v.as_str().unwrap_or_default().to_owned();
    Some(Article { title: get(&s["title"]), about: get(&s["description"]), text: get(&s["extract"]), url: get(&s["content_urls"]["desktop"]["page"]) }).filter(|a| !a.text.is_empty())
}

pub fn suggest(engine_url: &str, q: &str) -> Vec<String> {
    let answer = net::get(&engine_url.replace("%s", &encode(q)), Duration::from_millis(1500)).ok().and_then(|t| serde_json::from_str::<Value>(&t).ok());
    answer.and_then(|v| Some(v.get(1)?.as_array()?.iter().filter_map(|s| s.as_str().map(str::to_owned)).collect())).unwrap_or_default()
}
pub const SUGGEST: &str = "https://duckduckgo.com/ac/?q=%s&type=list";

pub fn search(q: &str) -> Result<Results, String> {
    let (q1, q2) = (q.to_owned(), q.to_owned());
    let about = std::thread::spawn(move || article(&q1));
    let related = std::thread::spawn(move || suggest(SUGGEST, &q2));
    let html = net::get(&format!("{}?q={}&kp=-1", web(), encode(q)), Duration::from_secs(10))?;
    let mut related = related.join().unwrap_or_default();
    related.retain(|s| !s.eq_ignore_ascii_case(q));
    related.truncate(8);
    Ok(Results { hits: hits(&html), next: next_page(&html), article: about.join().ok().flatten(), related, question: is_question(&html) })
}
pub fn more(fields: &[(String, String)]) -> Result<Results, String> {
    let html = net::post_form(&web(), fields, Duration::from_secs(10))?;
    if is_question(&html) { return Err("DuckDuckGo wants to check that you’re a person first.".into()); }
    Ok(Results { hits: hits(&html), next: next_page(&html), ..Default::default() })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reads_results_and_leaves_ads_out() {
        let html = r##"<div class="result results_links results_links_deep result--ad "><a class="result__a" href="https://ad.test/">Ad</a></div>
          <div class="result results_links results_links_deep web-result "><h2><a rel="nofollow" class="result__a" href="//duckduckgo.com/l/?uddg=https%3A%2F%2Fwww.a.test%2Fx%3Fy%3D1&amp;rut=1">A &amp; <b>B</b></a></h2><a class="result__snippet" href="#">It&#x27;s   <b>good</b></a></div>
          <div class="result results_links web-result "><a class="result__a" href="https://a.test/x?y=1/">Same again</a></div>
          <form action="/html/" method="post"><input type="hidden" name="s" value="10"><input type="hidden" name="vqd" value="4-1"></form>"##;
        assert_eq!(hits(html), [Hit { title: "A & B".into(), url: "https://www.a.test/x?y=1".into(), text: "It's good".into() }]);
        assert_eq!(next_page(html).unwrap()[0], ("s".into(), "10".into()));
    }
}
