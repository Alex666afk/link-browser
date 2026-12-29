//! What Ultra RAM Saver asks of pages: videos in a modest quality, and videos inside other pages only once you want them.

/// A video player inside another page. Each one is nearly as big as the page it's in.
pub fn is_player(url: &str) -> bool {
    let Ok(u) = url::Url::parse(url) else { return false };
    match u.host_str().unwrap_or("") { "www.youtube.com" | "www.youtube-nocookie.com" | "youtube.com" => u.path().starts_with("/embed/"), "player.vimeo.com" => u.path().starts_with("/video/"), "player.twitch.tv" | "clips.twitch.tv" => true, _ => false }
}
/// Shown in its place. A click tells the page it's in, where `SCRIPT` passes it on to Link.
pub fn placeholder(url: &str) -> String {
    let url = serde_json::to_string(url).unwrap_or_default().replace('<', "\\u003c");
    format!(r##"<!DOCTYPE html><meta charset="utf-8"><style>html,body{{height:100%;margin:0}}body{{background:#141414;color:#ddd;font:13px "Segoe UI",sans-serif}}button{{all:unset;box-sizing:border-box;width:100%;height:100%;display:flex;flex-direction:column;align-items:center;justify-content:center;gap:10px;cursor:pointer;overflow:hidden}}button:hover{{background:#1c1c1c}}button:focus-visible{{outline:2px solid #ddd;outline-offset:-4px}}</style><button><svg width="34" height="34" viewBox="0 0 24 24" fill="#ddd"><path d="M7 4.5v15l12.5-7.5z"/></svg>Click to load the video</button><script>document.querySelector('button').onclick=()=>{{top.postMessage({{linkShow:{url}}},'*');if(parent!==top)setTimeout(()=>location.reload(),500)}}</script>"##)
}
/// Loads it again from the page it's in, so the player knows where it is. Some only play on certain sites.
pub fn show(url: &str) -> String {
    format!("(u => {{ for (const f of document.querySelectorAll('iframe')) if (f.src.split('#')[0] === u) f.src = f.src; }})({})", serde_json::to_string(url).unwrap_or_default())
}

/// Videos start in 480p at most; you can still pick another quality in the player. YouTube is told not to send AV1,
/// which most graphics cards can't decode, so the processor doesn't have to do it. And a click on a player that
/// has something in front of it, or that ignores the mouse, asks for the video too.
pub const SCRIPT: &str = r"(() => {
  if (/(^|\.)youtube(-nocookie)?\.com$/.test(location.hostname)) {
    addEventListener('loadstart', (e) => { if (e.target.tagName === 'VIDEO') try { document.getElementById('movie_player').setPlaybackQualityRange('tiny', 'large'); } catch {} }, true);
    const av1 = (type) => /av01/i.test(type || '');
    const can = window.MediaSource?.isTypeSupported, play = HTMLMediaElement.prototype.canPlayType, info = window.MediaCapabilities?.prototype.decodingInfo;
    if (can) MediaSource.isTypeSupported = (type) => !av1(type) && can.call(MediaSource, type);
    HTMLMediaElement.prototype.canPlayType = function (type) { return av1(type) ? '' : play.call(this, type); };
    if (info) MediaCapabilities.prototype.decodingInfo = function (what) { return av1(what?.video?.contentType) ? Promise.resolve({ supported: false, smooth: false, powerEfficient: false }) : info.call(this, what); };
  }
  const post = window.chrome?.webview?.postMessage?.bind(window.chrome.webview);
  if (top !== window || !post) return;
  addEventListener('message', (e) => { if (typeof e.data?.linkShow === 'string') { e.stopImmediatePropagation(); post('player:' + e.data.linkShow); } }, true);
  addEventListener('click', (e) => {
    if (!e.isTrusted) return;
    for (const f of document.getElementsByTagName('iframe')) {
      const r = f.getBoundingClientRect();
      if (e.clientX >= r.left && e.clientX < r.right && e.clientY >= r.top && e.clientY < r.bottom && /^https:\/\/([\w-]+\.)?(youtube(-nocookie)?\.com\/embed|vimeo\.com\/video|twitch\.tv)\//.test(f.src)) post('player:' + f.src.split('#')[0]);
    }
  }, true);
})();";

/// Without Ultra RAM Saver: YouTube likes to send AV1, which many graphics cards can't decode, and then the processor does it.
/// So it's told not to, and the same goes for VP9 if this card can't do that either. H.264 is always there. (The card is only
/// asked about VP9: every card with AV1 has it too, and the engine can take seconds to answer for AV1.)
pub const SMOOTH: &str = r#"(() => {
  if (!/(^|\.)youtube(-nocookie)?\.com$/.test(location.hostname) || !window.MediaCapabilities || !window.MediaSource) return;
  const info = MediaCapabilities.prototype.decodingInfo, can = MediaSource.isTypeSupported, play = HTMLMediaElement.prototype.canPlayType;
  let hard = /av01/i;
  const no = (type) => hard.test(type || '');
  info.call(navigator.mediaCapabilities, { type: 'media-source', video: { contentType: 'video/webm; codecs="vp09.00.41.08"', width: 1920, height: 1080, bitrate: 5e6, framerate: 60 } })
    .then((r) => { if (!r.supported || !r.powerEfficient) hard = /av01|vp0?9/i; }, () => {});
  MediaSource.isTypeSupported = (type) => !no(type) && can.call(MediaSource, type);
  HTMLMediaElement.prototype.canPlayType = function (type) { return no(type) ? '' : play.call(this, type); };
  MediaCapabilities.prototype.decodingInfo = function (what) { return no(what?.video?.contentType) ? Promise.resolve({ supported: false, smooth: false, powerEfficient: false }) : info.call(this, what); };
})();"#;

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn knows_players() {
        assert!(is_player("https://www.youtube-nocookie.com/embed/x?autoplay=1") && !is_player("https://www.youtube.com/watch?v=x") && !is_player("https://js.stripe.com/v3/embed/"));
        let p = placeholder("https://www.youtube.com/embed/x?a=</script>&b='\"");
        assert!(p.matches("</script>").count() == 1 && p.contains(r#"linkShow:"https://www.youtube.com/embed/x?a=\u003c/script>&b='\""}"#), "{p}");
    }
}
