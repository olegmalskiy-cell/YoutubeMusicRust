//! Loopback deck bridge for Linux WebKitGTK.
//!
//! WebKitGTK serves the Tauri frontend from the custom `tauri://localhost` scheme. That origin
//! carries no valid HTTP `Referer`, so YouTube rejects embeds with Error 153 ("Embed referrer
//! rejected"). The bridge serves one static `/deck.html` document from `http://localhost:<port>`
//! (loopback only, ephemeral port) which hosts the official YouTube IFrame API with a genuine
//! HTTP origin, and relays deck commands/events with the main window through `postMessage`.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::OnceLock;
use std::time::Duration;

const DECK_HTML: &str = r##"<!doctype html>
<html>
<head>
<meta charset="utf-8" />
<meta name="referrer" content="strict-origin-when-cross-origin" />
<title>deck</title>
<style>html,body{margin:0;background:transparent;overflow:hidden}iframe{position:absolute;left:0;top:0;width:200px;height:200px;border:0;opacity:0;pointer-events:none}</style>
</head>
<body>
<script>
(function () {
  var parentWin = window.parent;
  var decks = {};
  var pending = [];
  var snapTimer = 0;
  var apiReady = false;
  var audioOnlyMode = true;
  var REFERRER_POLICY = "strict-origin-when-cross-origin";

  function enforceLowQuality(deck) {
    if (!audioOnlyMode || !deck || !deck.ready || !deck.p) return;
    try {
      var levels = deck.p.getAvailableQualityLevels ? deck.p.getAvailableQualityLevels() : [];
      var pick = "tiny";
      if (Array.isArray(levels) && levels.length > 0) {
        pick = levels.indexOf("tiny") >= 0 ? "tiny" : levels.indexOf("small") >= 0 ? "small" : levels[levels.length - 1];
      }
      if (deck.p.setPlaybackQuality) deck.p.setPlaybackQuality(pick || "tiny");
    } catch (e) {}
  }

  function post(m, deck) {
    m.ytmDeck = 1;
    if (deck) { m.deck = deck.key; m.gen = deck.gen; }
    parentWin.postMessage(m, "*");
  }

  function snap(deck) {
    if (!deck || !deck.ready) return;
    var p = deck.p, s = {};
    try {
      s.t = p.getCurrentTime() || 0;
      s.d = p.getDuration() || 0;
      s.st = p.getPlayerState();
      s.vol = p.getVolume();
      s.muted = p.isMuted();
      s.frac = p.getVideoLoadedFraction() || 0;
      s.rate = p.getPlaybackRate ? p.getPlaybackRate() : 1;
      s.levels = p.getAvailableQualityLevels();
      s.rates = p.getAvailablePlaybackRates();
    } catch (e) {}
    post({ type: "snap", s: s }, deck);
  }

  function schedule() {
    if (snapTimer) return;
    snapTimer = setInterval(function () {
      var any = false;
      for (var k in decks) {
        var d = decks[k];
        if (!d.ready) continue;
        var st = -1;
        try { st = d.p.getPlayerState(); } catch (e) {}
        if (st === 1 || st === 3) any = true;
        snap(d);
      }
      if (!any) { clearInterval(snapTimer); snapTimer = 0; }
    }, 100);
  }

  function create(m) {
    if (decks[m.deck]) return;
    var frame = document.createElement("iframe");
    frame.id = "yt-bridge-" + m.deck + "-" + m.gen;
    frame.setAttribute("referrerpolicy", REFERRER_POLICY);
    frame.setAttribute("allow", "autoplay; encrypted-media");
    frame.setAttribute("tabindex", "-1");
    var q = "enablejsapi=1&autoplay=0&controls=0&disablekb=1&fs=0&iv_load_policy=3" +
      "&modestbranding=1&playsinline=1&rel=0&origin=" + encodeURIComponent(window.location.origin);
    frame.src = "https://www.youtube.com/embed/?" + q;
    document.body.appendChild(frame);
    var deck = { key: m.deck, gen: m.gen, ready: false, frame: frame, p: null };
    decks[m.deck] = deck;
    deck.p = new YT.Player(frame.id, {
      events: {
        onReady: function () { deck.ready = true; enforceLowQuality(deck); snap(deck); post({ type: "ready" }, deck); },
        onStateChange: function (e) { if (e.data === 1 || e.data === 3 || e.data === 5) enforceLowQuality(deck); post({ type: "state", data: e.data }, deck); snap(deck); schedule(); },
        onPlaybackQualityChange: function (e) { if (audioOnlyMode && e.data && e.data !== "tiny" && e.data !== "small") enforceLowQuality(deck); post({ type: "quality", data: e.data }, deck); },
        onError: function (e) { post({ type: "error", data: e.data }, deck); }
      }
    });
  }

  function destroy(m) {
    var d = decks[m.deck];
    if (!d) return;
    delete decks[m.deck];
    try { d.p.destroy(); } catch (e) {}
    if (d.frame) {
      try { d.frame.src = "about:blank"; } catch (e) {}
      if (d.frame.parentNode) d.frame.parentNode.removeChild(d.frame);
    }
  }

  function sliderToTrueVol01(v0to100) {
    var x = Math.max(0, Math.min(1, Number(v0to100) / 100));
    if (!isFinite(x) || x <= 0) return 0;
    if (x >= 1) return 1;
    return Math.pow(x, 1.5);
  }

  function postEmbedTrueVol(deck, linearVol01) {
    if (!deck) return;
    var v = Number(linearVol01);
    if (!isFinite(v)) return;
    var clamped = Math.max(0, Math.min(1, v));
    try {
      var iframe = deck.p && typeof deck.p.getIframe === "function" ? deck.p.getIframe() : deck.frame;
      if (iframe && iframe.contentWindow) {
        iframe.contentWindow.postMessage({ __ytmTrueVol: clamped }, "*");
      }
    } catch (e) {}
  }

  function postEmbedTrueRate(deck, rateOrNull) {
    if (!deck) return;
    var payload = null;
    if (rateOrNull !== null && rateOrNull !== undefined) {
      var r = Number(rateOrNull);
      if (!isFinite(r)) return;
      payload = Math.max(0.92, Math.min(1.08, r));
    }
    try {
      var iframe = deck.p && typeof deck.p.getIframe === "function" ? deck.p.getIframe() : deck.frame;
      if (iframe && iframe.contentWindow) {
        iframe.contentWindow.postMessage({ __ytmTrueRate: payload }, "*");
      }
    } catch (e) {}
  }

  function postEmbedDspArm(deck, armed) {
    if (!deck) return;
    try {
      var iframe = deck.p && typeof deck.p.getIframe === "function" ? deck.p.getIframe() : deck.frame;
      if (iframe && iframe.contentWindow) {
        iframe.contentWindow.postMessage({ __ytmDspArm: Boolean(armed) }, "*");
      }
    } catch (e) {}
  }

  function postEmbedBassDb(deck, db) {
    if (!deck) return;
    var v = Number(db);
    if (!isFinite(v)) return;
    var clamped = Math.max(-24, Math.min(0, v));
    try {
      var iframe = deck.p && typeof deck.p.getIframe === "function" ? deck.p.getIframe() : deck.frame;
      if (iframe && iframe.contentWindow) {
        iframe.contentWindow.postMessage({ __ytmBassDb: clamped }, "*");
      }
    } catch (e) {}
  }

  function postEmbedMidDb(deck, db) {
    if (!deck) return;
    var v = Number(db);
    if (!isFinite(v)) return;
    var clamped = Math.max(-12, Math.min(0, v));
    try {
      var iframe = deck.p && typeof deck.p.getIframe === "function" ? deck.p.getIframe() : deck.frame;
      if (iframe && iframe.contentWindow) {
        iframe.contentWindow.postMessage({ __ytmMidDb: clamped }, "*");
      }
    } catch (e) {}
  }

  function postEmbedHpfHz(deck, hz) {
    if (!deck) return;
    var v = Number(hz);
    if (!isFinite(v)) return;
    var clamped = Math.max(20, Math.min(2200, v));
    try {
      var iframe = deck.p && typeof deck.p.getIframe === "function" ? deck.p.getIframe() : deck.frame;
      if (iframe && iframe.contentWindow) {
        iframe.contentWindow.postMessage({ __ytmHpfHz: clamped }, "*");
      }
    } catch (e) {}
  }

  function postEmbedBlendGain(deck, g) {
    if (!deck) return;
    var v = Number(g);
    if (!isFinite(v)) return;
    var clamped = Math.max(0, Math.min(1, v));
    try {
      var iframe = deck.p && typeof deck.p.getIframe === "function" ? deck.p.getIframe() : deck.frame;
      if (iframe && iframe.contentWindow) {
        iframe.contentWindow.postMessage({ __ytmBlendGain: clamped }, "*");
      }
    } catch (e) {}
  }

  function handle(m) {
    if (m.type === "create") {
      if (!apiReady) { pending.push(m); return; }
      create(m);
    } else if (m.type === "destroy") {
      destroy(m);
    } else if (m.type === "dspArm") {
      var da = decks[m.deck];
      if (da && da.ready) postEmbedDspArm(da, m.armed);
    } else if (m.type === "trueVol") {
      var td = decks[m.deck];
      if (td && td.ready) postEmbedTrueVol(td, m.v);
    } else if (m.type === "trueRate") {
      var trd = decks[m.deck];
      if (trd && trd.ready) postEmbedTrueRate(trd, m.r);
    } else if (m.type === "bassDb") {
      var bd = decks[m.deck];
      if (bd && bd.ready) postEmbedBassDb(bd, m.db);
    } else if (m.type === "midDb") {
      var md = decks[m.deck];
      if (md && md.ready) postEmbedMidDb(md, m.db);
    } else if (m.type === "hpfHz") {
      var hd = decks[m.deck];
      if (hd && hd.ready) postEmbedHpfHz(hd, m.hz);
    } else if (m.type === "blendGain") {
      var bg = decks[m.deck];
      if (bg && bg.ready) postEmbedBlendGain(bg, m.g);
    } else if (m.type === "setVideoMode") {
      audioOnlyMode = !m.video;
      for (var k in decks) {
        if (decks[k] && decks[k].ready && decks[k].p && decks[k].p.setPlaybackQuality) {
          try { decks[k].p.setPlaybackQuality(audioOnlyMode ? "tiny" : "hd720"); } catch (e) {}
        }
      }
    } else if (m.type === "call") {
      var d = decks[m.deck];
      if (!d || !d.ready || typeof d.p[m.fn] !== "function") return;
      try { d.p[m.fn].apply(d.p, m.args || []); } catch (e) {}
      if (m.fn === "setVolume" && m.args && m.args.length > 0) {
        postEmbedTrueVol(d, sliderToTrueVol01(m.args[0]));
      } else if (m.fn === "mute") {
        postEmbedTrueVol(d, 0);
      }
      setTimeout(function () { snap(d); }, 40);
      schedule();
    }
  }

  window.addEventListener("message", function (ev) {
    if (ev.source !== parentWin) return;
    var m = ev.data;
    if (!m || m.ytmDeck !== 1) return;
    handle(m);
  });

  window.onYouTubeIframeAPIReady = function () {
    apiReady = true;
    var q = pending.splice(0, pending.length);
    q.forEach(handle);
  };
  var tag = document.createElement("script");
  tag.src = "https://www.youtube.com/iframe_api";
  tag.async = true;
  document.head.appendChild(tag);
  post({ type: "hello" });
})();
</script>
</body>
</html>
"##;

/// Builds the full HTTP/1.1 response for a raw request head.
pub fn build_response(request_head: &str) -> Vec<u8> {
    let line = request_head.lines().next().unwrap_or("");
    let mut parts = line.split_whitespace();
    let method = parts.next().unwrap_or("");
    let target = parts.next().unwrap_or("");
    let path = target.split(['?', '#']).next().unwrap_or("");
    let (status, ctype, body): (&str, &str, &[u8]) =
        if (method == "GET" || method == "HEAD") && path == "/deck.html" {
            ("200 OK", "text/html; charset=utf-8", DECK_HTML.as_bytes())
        } else {
            ("404 Not Found", "text/plain; charset=utf-8", b"not found")
        };
    let mut out = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nReferrer-Policy: strict-origin-when-cross-origin\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\nConnection: close\r\n\r\n",
        body.len()
    )
    .into_bytes();
    if method != "HEAD" {
        out.extend_from_slice(body);
    }
    out
}

fn serve_connection(mut stream: TcpStream) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));
    let mut buf = [0u8; 4096];
    let mut len = 0usize;
    while len < buf.len() {
        match stream.read(&mut buf[len..]) {
            Ok(0) => break,
            Ok(n) => {
                len += n;
                if buf[..len].windows(4).any(|w| w == b"\r\n\r\n") {
                    break;
                }
            }
            Err(_) => return,
        }
    }
    let head = String::from_utf8_lossy(&buf[..len]);
    let _ = stream.write_all(&build_response(&head));
    let _ = stream.flush();
}

/// Binds `127.0.0.1:0` and serves `/deck.html` on a parked background thread (blocking accept,
/// 0% idle CPU). Returns the ephemeral port.
pub fn spawn_server() -> std::io::Result<u16> {
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    let port = listener.local_addr()?.port();
    std::thread::Builder::new()
        .name("ytm-deck-bridge".into())
        .spawn(move || {
            for conn in listener.incoming().flatten() {
                serve_connection(conn);
            }
        })?;
    Ok(port)
}

static BRIDGE_PORT: OnceLock<Option<u16>> = OnceLock::new();

/// Lazily starts the bridge once and returns `http://localhost:<port>/deck.html`.
pub fn ensure_bridge_url() -> Option<String> {
    let port = BRIDGE_PORT.get_or_init(|| spawn_server().ok());
    port.map(|p| format!("http://localhost:{p}/deck.html"))
}

/// Linux (`tauri://localhost`) & Android (`https://tauri.localhost` / custom WebView origin)
/// return the loopback bridge URL so YouTube IFrame always receives a valid HTTP `Referer`
/// (preventing Error 153); Windows/macOS keep direct embeds.
#[tauri::command]
pub fn get_deck_bridge_url() -> Option<String> {
    if cfg!(any(target_os = "linux", target_os = "android")) {
        ensure_bridge_url()
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deck_html_has_referrer_policy_and_official_api() {
        let resp = String::from_utf8(build_response("GET /deck.html HTTP/1.1\r\n\r\n")).unwrap();
        assert!(resp.starts_with("HTTP/1.1 200 OK"));
        assert!(resp.contains("Referrer-Policy: strict-origin-when-cross-origin"));
        assert!(resp.contains(r#"<meta name="referrer" content="strict-origin-when-cross-origin" />"#));
        assert!(resp.contains("https://www.youtube.com/iframe_api"));
        assert!(resp.contains("referrerpolicy"));
        assert!(resp.contains("window.location.origin"));
    }

    #[test]
    fn unknown_paths_are_not_served() {
        let resp = String::from_utf8(build_response("GET /secret HTTP/1.1\r\n\r\n")).unwrap();
        assert!(resp.starts_with("HTTP/1.1 404"));
    }

    #[test]
    fn loopback_server_serves_http_origin_document() {
        let port = spawn_server().expect("bind loopback");
        let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
        s.write_all(b"GET /deck.html HTTP/1.1\r\nHost: localhost\r\n\r\n").unwrap();
        let mut body = String::new();
        s.read_to_string(&mut body).unwrap();
        assert!(body.starts_with("HTTP/1.1 200 OK"));
        assert!(body.contains("YT.Player"));
    }
}
