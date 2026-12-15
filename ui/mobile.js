/* ============================================================================
 * Portrait Touch Smartphone Shell Controller (`body.platform-mobile`)
 * Apple Music iOS 27 Liquid Glass Edition
 * Mounts ONLY on Android Phones/Emulators (`!isTv`); desktop & TV exit immediately!
 * ============================================================================ */
(() => {
  "use strict";

  const isMobile =
    Boolean(window.__ytmIsMobile) ||
    document.body.classList.contains("platform-mobile") ||
    /[?&]mobile=1\b/i.test((window.location && window.location.search) || "");

  if (!isMobile) return;

  const tauri = window.__TAURI__;
  const invoke = tauri && tauri.core ? tauri.core.invoke : async () => null;
  const listen = tauri && tauri.event ? tauri.event.listen : null;

  const POPOVER_IDS = ["connect-popover", "transitions-popover", "account-popover"];

  let activeTab = "home"; // "home" | "search" | "ai-dj" | "library" | "ai-history"
  let npSheetOpen = false;
  let npSubView = "cover"; // "cover" | "lyrics" | "queue"
  let lastSnap = null;
  let lastAuth = null;
  let scrubbingMob = false;

  const $ = (id) => document.getElementById(id);
  const fmtTime = (secs) => {
    const s = Math.max(0, Math.floor(Number(secs) || 0));
    const m = Math.floor(s / 60);
    const r = s % 60;
    return `${m}:${r < 10 ? "0" : ""}${r}`;
  };

  const esc = (s) =>
    String(s ?? "")
      .replace(/&/g, "&amp;")
      .replace(/</g, "&lt;")
      .replace(/>/g, "&gt;")
      .replace(/"/g, "&quot;");

  const hasOpenMobilePopover = () =>
    POPOVER_IDS.some((id) => {
      const el = $(id);
      return Boolean(el && el.classList.contains("open"));
    });

  const syncSheetScrim = () => {
    const scrim = $("mob-sheet-scrim");
    if (!scrim) return;
    scrim.classList.toggle("open", hasOpenMobilePopover());
  };

  const closeAllMobilePopovers = () => {
    let closedAny = false;
    POPOVER_IDS.forEach((id) => {
      const el = $(id);
      if (el && el.classList.contains("open")) {
        el.classList.remove("open");
        el.setAttribute("aria-hidden", "true");
        closedAny = true;
      }
    });
    if (typeof window.__ytmClosePopovers === "function") {
      try {
        window.__ytmClosePopovers();
      } catch (_) {}
    }
    syncSheetScrim();
    return closedAny;
  };

  const openPopoverSheet = (e, targetId, triggerBtnId) => {
    if (e && typeof e.stopPropagation === "function") e.stopPropagation();
    const target = $(targetId);
    const wasOpen = Boolean(target && target.classList.contains("open"));

    // Close the other two popovers before toggling the requested one
    POPOVER_IDS.forEach((id) => {
      if (id !== targetId) {
        const el = $(id);
        if (el) {
          el.classList.remove("open");
          el.setAttribute("aria-hidden", "true");
        }
      }
    });

    const trigger = $(triggerBtnId);
    if (trigger) {
      trigger.click();
    } else if (target) {
      target.classList.toggle("open", !wasOpen);
      target.setAttribute("aria-hidden", wasOpen ? "true" : "false");
    }
    requestAnimationFrame(syncSheetScrim);
  };

  const syncConnectIndicator = (snap) => {
    const dotTop = $("mob-connect-dot");
    const dotNp = $("mob-np-connect-dot");
    const peers = (snap && Array.isArray(snap.peers) ? snap.peers : []) || [];
    const hasRemotePlaying = peers.some((p) => p && p.is_playing);
    const hasConnected = Boolean(
      (snap && snap.active_target_device_id) ||
        (snap && snap.relay_status === "connected") ||
        peers.length > 0
    );
    [dotTop, dotNp].forEach((dot) => {
      if (!dot) return;
      dot.classList.toggle("hidden", !hasConnected);
      dot.classList.toggle("playing", hasRemotePlaying);
    });
  };

  const mountChrome = () => {
    if ($("mob-topbar")) return;

    // 1. Dynamic ambient top light field behind all scrolling & translucent Liquid Glass surfaces
    const ambientField = document.createElement("div");
    ambientField.id = "mob-ambient-field";
    ambientField.className = "mob-ambient-field";
    ambientField.setAttribute("aria-hidden", "true");
    document.body.insertBefore(ambientField, document.body.firstChild);

    // 2. Refractive scrim + reparent desktop/TV popovers directly onto document.body so
    //    hiding #titlebar and #player-bar NEVER hides Connect, Settings, or Account sheets!
    const scrim = document.createElement("div");
    scrim.id = "mob-sheet-scrim";
    scrim.className = "mob-sheet-scrim";
    scrim.setAttribute("aria-hidden", "true");
    scrim.addEventListener("click", (e) => {
      e.stopPropagation();
      closeAllMobilePopovers();
    });
    document.body.appendChild(scrim);

    const sheetObserver = new MutationObserver(() => syncSheetScrim());
    POPOVER_IDS.forEach((id) => {
      const pop = $(id);
      if (!pop) return;
      if (pop.parentNode !== document.body) {
        document.body.appendChild(pop);
      }
      pop.classList.add("mob-glass-sheet");
      // Inject iOS 27 centered drag-handle pill once at the top of each sheet
      if (!pop.querySelector(".mob-sheet-grabber")) {
        const grab = document.createElement("div");
        grab.className = "mob-sheet-grabber";
        grab.setAttribute("aria-hidden", "true");
        pop.insertBefore(grab, pop.firstChild);
      }
      sheetObserver.observe(pop, { attributes: true, attributeFilter: ["class"] });
    });

    // 3. Floating Liquid Glass Top Header (edge-to-edge transparent + top vignette + right glass capsule)
    const topbar = document.createElement("header");
    topbar.id = "mob-topbar";
    topbar.className = "mob-topbar";
    topbar.innerHTML = `
      <div class="mob-tb-left">
        <button type="button" id="mob-tb-back" class="mob-tb-back hidden" aria-label="Back">
          <svg width="20" height="20" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.3" stroke-linecap="round" stroke-linejoin="round"><polyline points="15 18 9 12 15 6"/></svg>
        </button>
        <span id="mob-tb-title" class="mob-tb-title">Listen Now</span>
      </div>
      <div class="mob-tb-right">
        <div class="mob-glass-capsule">
          <button type="button" id="mob-btn-connect" class="mob-cap-btn" title="Connect Devices" aria-label="Connect Devices">
            <svg width="17" height="17" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.95" stroke-linecap="round" stroke-linejoin="round"><path d="M5 17H4a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2h16a2 2 0 0 1 2 2v10a2 2 0 0 1-2 2h-1"/><polygon points="12 15 17 21 7 21 12 15" fill="currentColor" stroke="none"/></svg>
            <span id="mob-connect-dot" class="mob-connect-dot hidden" aria-hidden="true"></span>
          </button>
          <button type="button" id="mob-btn-settings" class="mob-cap-btn" title="Settings & Audio" aria-label="Settings">
            <svg width="17" height="17" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.95" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="12" r="3"/><path d="M19.4 15a1.65 1.65 0 0 0 .33 1.82l.06.06a2 2 0 1 1-2.83 2.83l-.06-.06a1.65 1.65 0 0 0-1.82-.33 1.65 1.65 0 0 0-1 1.51V21a2 2 0 1 1-4 0v-.09a1.65 1.65 0 0 0-1-1.51 1.65 1.65 0 0 0-1.82.33l-.06.06a2 2 0 1 1-2.83-2.83l.06-.06a1.65 1.65 0 0 0 .33-1.82 1.65 1.65 0 0 0-1.51-1H3a2 2 0 1 1 0-4h.09a1.65 1.65 0 0 0 1.51-1 1.65 1.65 0 0 0-.33-1.82l-.06-.06a2 2 0 1 1 2.83-2.83l.06.06a1.65 1.65 0 0 0 1.82.33h.01a1.65 1.65 0 0 0 1-1.51V3a2 2 0 1 1 4 0v.09a1.65 1.65 0 0 0 1 1.51h.01a1.65 1.65 0 0 0 1.82-.33l.06-.06a2 2 0 1 1 2.83 2.83l-.06.06a1.65 1.65 0 0 0-.33 1.82v.01a1.65 1.65 0 0 0 1.51 1H21a2 2 0 1 1 0 4h-.09a1.65 1.65 0 0 0-1.51 1z"/></svg>
          </button>
        </div>
        <button type="button" id="mob-btn-account" class="mob-account-orb" title="Google Account" aria-label="Google Account">
          <span id="mob-acc-initial">G</span>
          <img id="mob-acc-avatar" class="hidden" alt="" />
        </button>
      </div>
    `;

    // 4. Floating Liquid Glass Mini-Player Pill (hovers 8px above the detached pill dock)
    const mini = document.createElement("div");
    mini.id = "mob-mini-player";
    mini.className = "mob-mini-player";
    mini.innerHTML = `
      <button type="button" id="mob-mini-open" class="mob-mini-open-zone" aria-label="Open Now Playing">
        <img id="mob-mini-art" class="mob-mini-art" alt="" />
        <div class="mob-mini-meta">
          <div id="mob-mini-title" class="mob-mini-title">Nothing Playing</div>
          <div id="mob-mini-artist" class="mob-mini-artist">Tap a song to play</div>
        </div>
      </button>
      <div class="mob-mini-actions">
        <button type="button" id="mob-mini-play" class="mob-mini-btn" aria-label="Play or Pause">
          <svg id="mob-mini-ic-play" width="21" height="21" viewBox="0 0 24 24" fill="currentColor"><polygon points="6,4 20,12 6,20"/></svg>
          <svg id="mob-mini-ic-pause" class="hidden" width="21" height="21" viewBox="0 0 24 24" fill="currentColor"><rect x="6" y="4" width="4.5" height="16" rx="1.2"/><rect x="13.5" y="4" width="4.5" height="16" rx="1.2"/></svg>
        </button>
        <button type="button" id="mob-mini-next" class="mob-mini-btn" aria-label="Next Track">
          <svg width="19" height="19" viewBox="0 0 24 24" fill="currentColor"><polygon points="5,5 15,12 5,19"/><rect x="16.5" y="5" width="2.5" height="14" rx="1"/></svg>
        </button>
      </div>
      <div class="mob-mini-progress"><div id="mob-mini-progress-fill" class="mob-mini-progress-fill"></div></div>
    `;

    // 5. Detached Floating iOS 27 Liquid Glass Pill Tab Bar
    const nav = document.createElement("nav");
    nav.id = "mob-bottom-nav";
    nav.className = "mob-bottom-nav";
    nav.setAttribute("aria-label", "Primary Navigation");
    nav.innerHTML = `
      <button type="button" class="mob-nav-tab active" data-mobtab="home">
        <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.05" stroke-linecap="round" stroke-linejoin="round"><path d="M3 10.5 12 3l9 7.5"/><path d="M5 9.5V20a1 1 0 0 0 1 1h12a1 1 0 0 0 1-1V9.5"/></svg>
        <span>Home</span>
      </button>
      <button type="button" class="mob-nav-tab" data-mobtab="search">
        <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.05" stroke-linecap="round"><circle cx="11" cy="11" r="7"/><path d="m20 20-4.2-4.2"/></svg>
        <span>Search</span>
      </button>
      <button type="button" class="mob-nav-tab" data-mobtab="ai-dj">
        <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.05" stroke-linecap="round" stroke-linejoin="round"><path d="M12 2l2.4 6.6L21 11l-6.6 2.4L12 20l-2.4-6.6L3 11l6.6-2.4L12 2z"/></svg>
        <span>AI DJ</span>
      </button>
      <button type="button" class="mob-nav-tab" data-mobtab="library">
        <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.05" stroke-linecap="round" stroke-linejoin="round"><path d="M4 19.5A2.5 2.5 0 0 1 6.5 17H20"/><path d="M6.5 2H20v20H6.5A2.5 2.5 0 0 1 4 19.5v-15A2.5 2.5 0 0 1 6.5 2z"/></svg>
        <span>Library</span>
      </button>
      <button type="button" class="mob-nav-tab" data-mobtab="ai-history">
        <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.05" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="12" r="9"/><polyline points="12 7 12 12 15.5 14"/></svg>
        <span>History</span>
      </button>
    `;

    // 6. Full-Screen Apple Music iOS 27 Now Playing Sheet
    const sheet = document.createElement("section");
    sheet.id = "mob-np-sheet";
    sheet.className = "mob-np-sheet";
    sheet.setAttribute("aria-hidden", "true");
    sheet.innerHTML = `
      <div class="mob-np-grabber" aria-hidden="true"></div>
      <div class="mob-np-head">
        <button type="button" id="mob-np-close" class="mob-glass-circle" aria-label="Close Now Playing">
          <svg width="21" height="21" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.3" stroke-linecap="round" stroke-linejoin="round"><polyline points="6 9 12 15 18 9"/></svg>
        </button>
        <span class="mob-np-head-label">NOW PLAYING</span>
        <button type="button" id="mob-np-connect" class="mob-glass-circle" aria-label="Connect Devices">
          <svg width="17" height="17" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.95" stroke-linecap="round" stroke-linejoin="round"><path d="M5 17H4a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2h16a2 2 0 0 1 2 2v10a2 2 0 0 1-2 2h-1"/><polygon points="12 15 17 21 7 21 12 15" fill="currentColor" stroke="none"/></svg>
          <span id="mob-np-connect-dot" class="mob-connect-dot hidden" aria-hidden="true"></span>
        </button>
      </div>
      <div class="mob-np-body">
        <div id="mob-np-cover-stage" class="mob-np-cover-stage">
          <img id="mob-np-art" class="mob-np-art" alt="Album Art" />
        </div>
        <div id="mob-np-lyrics-stage" class="mob-np-panel-stage hidden"></div>
        <div id="mob-np-queue-stage" class="mob-np-panel-stage hidden"></div>

        <div class="mob-np-dock">
          <div class="mob-np-meta-row">
            <div class="mob-np-titles">
              <div id="mob-np-title" class="mob-np-title">Nothing Playing</div>
              <div id="mob-np-artist" class="mob-np-artist">Pick a track to listen</div>
            </div>
            <button type="button" id="mob-np-like" class="mob-glass-circle" aria-label="Like Track">
              <svg width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M7 10v12"/><path d="M15 5.88 14 10h5.83a2 2 0 0 1 1.92 2.56l-2.33 8A2 2 0 0 1 17.5 22H4a2 2 0 0 1-2-2v-8a2 2 0 0 1 2-2h2.76a2 2 0 0 0 1.79-1.11L12 2a3.13 3.13 0 0 1 3 3.88Z"/></svg>
            </button>
          </div>

          <div class="mob-np-scrub">
            <input id="mob-np-range" class="mob-np-range" type="range" min="0" max="100" step="0.5" value="0" aria-label="Seek Track" />
            <div class="mob-np-times">
              <span id="mob-np-pos">0:00</span>
              <span id="mob-np-dur">0:00</span>
            </div>
          </div>

          <div class="mob-np-controls">
            <button type="button" id="mob-np-shuffle" class="mob-np-ctrl" aria-label="Shuffle">
              <svg width="20" height="20" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><polyline points="16 3 21 3 21 8"/><line x1="4" y1="20" x2="21" y2="3"/><polyline points="21 16 21 21 16 21"/><line x1="15" y1="15" x2="21" y2="21"/><line x1="4" y1="4" x2="9" y2="9"/></svg>
            </button>
            <button type="button" id="mob-np-prev" class="mob-np-ctrl" aria-label="Previous">
              <svg width="27" height="27" viewBox="0 0 24 24" fill="currentColor"><rect x="5" y="5" width="2.5" height="14" rx="1"/><polygon points="19,5 9,12 19,19"/></svg>
            </button>
            <button type="button" id="mob-np-play" class="mob-np-ctrl play" aria-label="Play or Pause">
              <svg id="mob-np-ic-play" width="28" height="28" viewBox="0 0 24 24" fill="currentColor"><polygon points="7,4 20,12 7,20"/></svg>
              <svg id="mob-np-ic-pause" class="hidden" width="28" height="28" viewBox="0 0 24 24" fill="currentColor"><rect x="6" y="4" width="4.5" height="16" rx="1.2"/><rect x="13.5" y="4" width="4.5" height="16" rx="1.2"/></svg>
            </button>
            <button type="button" id="mob-np-next" class="mob-np-ctrl" aria-label="Next">
              <svg width="27" height="27" viewBox="0 0 24 24" fill="currentColor"><polygon points="5,5 15,12 5,19"/><rect x="16.5" y="5" width="2.5" height="14" rx="1"/></svg>
            </button>
            <button type="button" id="mob-np-repeat" class="mob-np-ctrl" aria-label="Repeat">
              <svg width="20" height="20" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><polyline points="17 1 21 5 17 9"/><path d="M3 11V9a4 4 0 0 1 4-4h14"/><polyline points="7 23 3 19 7 15"/><path d="M21 13v2a4 4 0 0 1-4 4H3"/></svg>
            </button>
          </div>

          <div class="mob-np-action-capsule">
            <button type="button" id="mob-np-tab-lyrics" class="mob-np-pill">Lyrics</button>
            <button type="button" id="mob-np-tab-queue" class="mob-np-pill">Up Next</button>
            <button type="button" id="mob-np-ai-analyze" class="mob-np-pill ai-cta">AI Analyze</button>
          </div>
        </div>
      </div>
    `;

    document.body.appendChild(topbar);
    document.body.appendChild(mini);
    document.body.appendChild(nav);
    document.body.appendChild(sheet);

    wireEvents();

    // Hydrate initial auth, player & Connect indicator state
    invoke("get_auth_status")
      .then((a) => {
        if (a && window.__ytmMobileSyncAuth) window.__ytmMobileSyncAuth(a);
      })
      .catch(() => {});
    invoke("get_player_snapshot")
      .then((s) => {
        if (s && window.__ytmMobileSyncPlayer) window.__ytmMobileSyncPlayer(s);
      })
      .catch(() => {});
    invoke("get_connect_devices")
      .then((c) => {
        if (c) syncConnectIndicator(c);
      })
      .catch(() => {});
    if (listen) {
      listen("connect-devices-changed", (ev) => {
        if (ev && ev.payload) syncConnectIndicator(ev.payload);
      });
    }
  };

  const setActiveNavVisual = (tab) => {
    activeTab = tab;
    document.body.classList.toggle("mob-tab-ai", tab === "ai-dj" || tab === "ai-history");
    document.querySelectorAll("#mob-bottom-nav .mob-nav-tab").forEach((b) => {
      b.classList.toggle("active", b.dataset.mobtab === tab);
    });
    const titles = {
      home: "Listen Now",
      search: "Search",
      "ai-dj": "AI Mood DJ",
      library: "Library",
      "ai-history": "AI History",
    };
    const titleEl = $("mob-tb-title");
    if (titleEl && titles[tab]) titleEl.textContent = titles[tab];
    const backBtn = $("mob-tb-back");
    if (backBtn) backBtn.classList.add("hidden");
  };

  const setNpSubView = (mode) => {
    npSubView = npSubView === mode && mode !== "cover" ? "cover" : mode;
    $("mob-np-cover-stage")?.classList.toggle("hidden", npSubView !== "cover");
    $("mob-np-lyrics-stage")?.classList.toggle("hidden", npSubView !== "lyrics");
    $("mob-np-queue-stage")?.classList.toggle("hidden", npSubView !== "queue");
    $("mob-np-tab-lyrics")?.classList.toggle("active", npSubView === "lyrics");
    $("mob-np-tab-queue")?.classList.toggle("active", npSubView === "queue");
    if (npSubView === "lyrics") {
      if (typeof window.__ytmEnsureLyrics === "function") window.__ytmEnsureLyrics();
      renderMobileLyrics();
    } else if (npSubView === "queue") {
      renderMobileQueue();
    }
  };

  const openNpSheet = () => {
    if (!lastSnap || !lastSnap.current_track) return;
    closeAllMobilePopovers();
    npSheetOpen = true;
    const sheet = $("mob-np-sheet");
    if (sheet) {
      sheet.classList.add("open");
      sheet.setAttribute("aria-hidden", "false");
    }
    setNpSubView("cover");
  };

  const closeNpSheet = () => {
    if (!npSheetOpen) return false;
    npSheetOpen = false;
    const sheet = $("mob-np-sheet");
    if (sheet) {
      sheet.classList.remove("open");
      sheet.setAttribute("aria-hidden", "true");
    }
    return true;
  };

  const renderMobileLyrics = () => {
    const host = $("mob-np-lyrics-stage");
    if (!host) return;
    const lyr = typeof window.__ytmGetCurrentLyrics === "function" ? window.__ytmGetCurrentLyrics() : null;
    if (!lyr) {
      host.innerHTML = `<div class="ai-note">Завантаження тексту…</div>`;
      return;
    }
    if (Array.isArray(lyr.synced) && lyr.synced.length > 0) {
      const pos = lastSnap ? Number(lastSnap.position_secs) || 0 : 0;
      let activeIdx = -1;
      for (let i = 0; i < lyr.synced.length; i++) {
        if (lyr.synced[i].time_secs <= pos + 0.1) activeIdx = i;
        else break;
      }
      host.innerHTML = lyr.synced
        .map(
          (line, idx) =>
            `<div class="mob-np-lyric-line ${idx === activeIdx ? "active" : ""}" data-seek="${line.time_secs}">${esc(line.text)}</div>`
        )
        .join("");
      host.querySelectorAll("[data-seek]").forEach((el) => {
        el.addEventListener("click", () => {
          const secs = Number(el.dataset.seek);
          if (Number.isFinite(secs)) invoke("seek_to", { positionSecs: secs }).catch(() => {});
        });
      });
      const activeEl = host.querySelector(".mob-np-lyric-line.active");
      if (activeEl) activeEl.scrollIntoView({ block: "center", behavior: "smooth" });
    } else if (lyr.plain && lyr.plain.trim()) {
      host.innerHTML = `<pre style="white-space:pre-wrap;font-family:inherit;font-size:15.5px;line-height:1.58;margin:0;color:rgba(255,255,255,0.9);">${esc(lyr.plain)}</pre>`;
    } else {
      host.innerHTML = `<div class="ai-note">Для цієї пісні текст недоступний.</div>`;
    }
  };

  const renderMobileQueue = () => {
    const host = $("mob-np-queue-stage");
    if (!host) return;
    const q = (lastSnap && Array.isArray(lastSnap.queue) ? lastSnap.queue : []) || [];
    const curIdx = lastSnap ? Number(lastSnap.queue_index) : -1;
    if (!q.length) {
      host.innerHTML = `<div class="ai-note">Черга відтворення порожня.</div>`;
      return;
    }
    host.innerHTML = q
      .slice(0, 60)
      .map(
        (t, idx) => `
          <div class="mob-np-qrow ${idx === curIdx ? "active" : ""}" data-qidx="${idx}">
            <img src="${esc(t.artwork_url || "")}" alt="" loading="lazy" />
            <div style="min-width:0;flex:1;">
              <div style="font-size:14.5px;font-weight:700;white-space:nowrap;overflow:hidden;text-overflow:ellipsis;">${esc(t.title)}</div>
              <div style="font-size:12.5px;color:rgba(255,255,255,0.62);white-space:nowrap;overflow:hidden;text-overflow:ellipsis;">${esc(t.artist)}</div>
            </div>
          </div>`
      )
      .join("");
    host.querySelectorAll("[data-qidx]").forEach((row) => {
      row.addEventListener("click", () => {
        const idx = Number(row.dataset.qidx);
        if (Number.isFinite(idx)) invoke("play_queue_index", { index: idx }).catch(() => {});
      });
    });
  };

  const injectMobileSearchBar = (initialQuery = "") => {
    const vr = $("view-root");
    if (!vr) return;
    const existing = $("mob-search-box");
    if (existing) {
      const inp = $("mob-search-input");
      if (inp && document.activeElement !== inp && initialQuery !== undefined) {
        inp.value = String(initialQuery || "");
      }
      return;
    }
    const box = document.createElement("form");
    box.id = "mob-search-box";
    box.className = "mob-search-box";
    box.innerHTML = `
      <svg width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="rgba(255,255,255,0.58)" stroke-width="2.1" stroke-linecap="round"><circle cx="11" cy="11" r="7"/><path d="m20 20-4.2-4.2"/></svg>
      <input id="mob-search-input" class="mob-search-input" type="search" placeholder="Artists, songs, albums, lyrics..." value="${esc(initialQuery)}" autocomplete="off" />
      <button type="submit" class="mob-search-go">Search</button>
    `;
    box.addEventListener("submit", (e) => {
      e.preventDefault();
      const inp = $("mob-search-input");
      const q = (inp?.value || "").trim();
      if (!q) return;
      if (inp) inp.blur();
      if (typeof window.__ytmRunSearch === "function") {
        window.__ytmRunSearch(q);
      } else if (typeof window.__ytmNavigate === "function") {
        window.__ytmNavigate("search", q);
      }
    });
    vr.insertBefore(box, vr.firstChild);
  };

  window.__ytmEnsureMobileSearchBar = (q) => injectMobileSearchBar(q);

  const openMobileTab = (tab, opts = {}) => {
    closeAllMobilePopovers();
    closeNpSheet();
    setActiveNavVisual(tab);
    const content = $("content");
    if (content) content.scrollTop = 0;

    if (tab === "ai-dj") {
      if (window.YtmAiLab && typeof window.YtmAiLab.mountAiDjView === "function") {
        window.YtmAiLab.mountAiDjView($("view-root"), opts);
      }
      return;
    }
    if (tab === "ai-history") {
      if (window.YtmAiLab && typeof window.YtmAiLab.mountAiHistoryView === "function") {
        window.YtmAiLab.mountAiHistoryView($("view-root"));
      }
      return;
    }
    if (tab === "search") {
      const q = String(opts.query || "").trim();
      if (q && typeof window.__ytmRunSearch === "function") {
        window.__ytmRunSearch(q);
      } else if (typeof window.__ytmNavigate === "function") {
        window.__ytmNavigate("search", q);
      }
      setTimeout(() => {
        injectMobileSearchBar(q);
        if (!q) $("mob-search-input")?.focus();
      }, 30);
      return;
    }
    if (typeof window.__ytmNavigate === "function") {
      window.__ytmNavigate(tab, null);
    }
  };

  const wireEvents = () => {
    document.querySelectorAll("#mob-bottom-nav .mob-nav-tab").forEach((btn) => {
      btn.addEventListener("click", () => {
        openMobileTab(btn.dataset.mobtab);
      });
    });

    $("mob-tb-back")?.addEventListener("click", () => {
      if (typeof window.__ytmMobileBack === "function") window.__ytmMobileBack();
    });

    // Connect, Settings & Account triggers with stopPropagation so app.js outside-click
    // handler never immediately closes the sheet on the same click tick!
    $("mob-btn-connect")?.addEventListener("click", (e) => {
      openPopoverSheet(e, "connect-popover", "pb-connect-btn");
    });
    $("mob-np-connect")?.addEventListener("click", (e) => {
      openPopoverSheet(e, "connect-popover", "pb-connect-btn");
    });
    $("mob-btn-settings")?.addEventListener("click", (e) => {
      openPopoverSheet(e, "transitions-popover", "btn-transitions");
    });
    $("mob-btn-account")?.addEventListener("click", (e) => {
      e.stopPropagation();
      const savedCount =
        lastAuth && Array.isArray(lastAuth.saved_accounts) ? lastAuth.saved_accounts.length : 0;
      if ((lastAuth && lastAuth.signed_in) || savedCount > 0) {
        openPopoverSheet(e, "account-popover", "btn-auth");
      } else {
        closeAllMobilePopovers();
        if (window.YtmAndroidAuth && typeof window.YtmAndroidAuth.openGoogleLogin === "function") {
          window.YtmAndroidAuth.openGoogleLogin(false);
        } else {
          invoke("open_google_login").catch(() => {});
        }
      }
    });

    $("mob-mini-open")?.addEventListener("click", openNpSheet);
    $("mob-mini-play")?.addEventListener("click", () => invoke("toggle_play_pause").catch(() => {}));
    $("mob-mini-next")?.addEventListener("click", () => invoke("next_track").catch(() => {}));

    $("mob-np-close")?.addEventListener("click", closeNpSheet);
    $("mob-np-play")?.addEventListener("click", () => invoke("toggle_play_pause").catch(() => {}));
    $("mob-np-prev")?.addEventListener("click", () => invoke("previous_track").catch(() => {}));
    $("mob-np-next")?.addEventListener("click", () => invoke("next_track").catch(() => {}));
    $("mob-np-shuffle")?.addEventListener("click", () => invoke("toggle_shuffle").catch(() => {}));
    $("mob-np-repeat")?.addEventListener("click", () => invoke("cycle_repeat").catch(() => {}));
    $("mob-np-like")?.addEventListener("click", () => $("pb-like")?.click());

    const range = $("mob-np-range");
    if (range) {
      range.addEventListener("input", () => {
        scrubbingMob = true;
        const pos = Number(range.value) || 0;
        const max = Math.max(1, Number(range.max) || 100);
        range.style.setProperty("--mob-scrub-pct", `${Math.min(100, (pos / max) * 100).toFixed(1)}%`);
        const posEl = $("mob-np-pos");
        if (posEl) posEl.textContent = fmtTime(pos);
      });
      range.addEventListener("change", () => {
        const pos = Number(range.value) || 0;
        scrubbingMob = false;
        invoke("seek_to", { positionSecs: pos }).catch(() => {});
      });
    }

    $("mob-np-tab-lyrics")?.addEventListener("click", () => setNpSubView("lyrics"));
    $("mob-np-tab-queue")?.addEventListener("click", () => setNpSubView("queue"));
    $("mob-np-ai-analyze")?.addEventListener("click", () => {
      const track = lastSnap && lastSnap.current_track ? lastSnap.current_track : null;
      const lyr = typeof window.__ytmGetCurrentLyrics === "function" ? window.__ytmGetCurrentLyrics() : null;
      let excerpt = "";
      if (lyr && Array.isArray(lyr.synced) && lyr.synced.length) {
        excerpt = lyr.synced.slice(0, 12).map((l) => l.text).join(" ");
      } else if (lyr && lyr.plain) {
        excerpt = String(lyr.plain).slice(0, 500);
      }
      openMobileTab("ai-dj", {
        mode: "analyze",
        trackTitle: track ? track.title : "",
        trackArtist: track ? track.artist : "",
        lyricsExcerpt: excerpt,
      });
    });
  };

  // ── Public Hooks Called by app.js & MainActivity.kt ──────────────────────────
  window.__ytmOpenMobileTab = openMobileTab;

  window.__ytmMobileOnRoute = (routeName, routeParam) => {
    if (routeName === "home" || routeName === "library") {
      setActiveNavVisual(routeName);
    } else if (routeName === "search") {
      setActiveNavVisual("search");
      setTimeout(() => injectMobileSearchBar(routeParam || ""), 20);
    } else if (
      routeName === "detail" ||
      routeName === "playlist" ||
      routeName === "album" ||
      routeName === "artist" ||
      routeName === "explore"
    ) {
      document.body.classList.remove("mob-tab-ai");
      const backBtn = $("mob-tb-back");
      if (backBtn) backBtn.classList.remove("hidden");
      const titleEl = $("mob-tb-title");
      if (titleEl) {
        const effectiveKind =
          routeName === "detail" && routeParam && routeParam.kind ? routeParam.kind : routeName;
        const labels = { playlist: "Playlist", album: "Album", artist: "Artist", explore: "Explore" };
        titleEl.textContent = labels[effectiveKind] || "Listen Now";
      }
    }
  };

  window.__ytmMobileSyncPlayer = (snap) => {
    lastSnap = snap;
    const track = snap && snap.current_track ? snap.current_track : null;
    const mini = $("mob-mini-player");
    if (mini) mini.classList.toggle("visible", Boolean(track));
    document.body.classList.toggle("mob-has-mini", Boolean(track));
    if (!track) return;

    const art = track.artwork_url || "";
    const playing = Boolean(snap.is_playing);
    const miniArt = $("mob-mini-art");
    if (miniArt && art && miniArt.getAttribute("src") !== art) miniArt.src = art;
    const npArt = $("mob-np-art");
    if (npArt && art && npArt.getAttribute("src") !== art) npArt.src = art;
    if (npArt) npArt.classList.toggle("is-playing", playing);

    if ($("mob-mini-title")) $("mob-mini-title").textContent = track.title || "";
    if ($("mob-mini-artist")) $("mob-mini-artist").textContent = track.artist || "";
    if ($("mob-np-title")) $("mob-np-title").textContent = track.title || "";
    if ($("mob-np-artist")) $("mob-np-artist").textContent = track.artist || "";

    $("mob-mini-ic-play")?.classList.toggle("hidden", playing);
    $("mob-mini-ic-pause")?.classList.toggle("hidden", !playing);
    $("mob-np-ic-play")?.classList.toggle("hidden", playing);
    $("mob-np-ic-pause")?.classList.toggle("hidden", !playing);
    $("mob-np-shuffle")?.classList.toggle("active", Boolean(snap.shuffle));
    $("mob-np-repeat")?.classList.toggle("active", snap.repeat && snap.repeat !== "off");

    if (npSheetOpen && npSubView === "queue") renderMobileQueue();
  };

  window.__ytmMobileSyncProgress = (prog) => {
    if (!prog) return;
    const dur = Math.max(0, Number(prog.duration_secs) || (lastSnap && Number(lastSnap.duration_secs)) || 0);
    const pos = Math.max(0, Math.min(dur || 99999, Number(prog.position_secs) || 0));
    const pct = dur > 0 ? Math.min(100, (pos / dur) * 100) : 0;
    const fill = $("mob-mini-progress-fill");
    if (fill) fill.style.width = `${pct.toFixed(1)}%`;

    if (!scrubbingMob && npSheetOpen) {
      const range = $("mob-np-range");
      if (range) {
        if (dur > 0) range.max = String(Math.ceil(dur));
        range.value = String(pos);
        range.style.setProperty("--mob-scrub-pct", `${pct.toFixed(1)}%`);
      }
      if ($("mob-np-pos")) $("mob-np-pos").textContent = fmtTime(pos);
      if ($("mob-np-dur")) $("mob-np-dur").textContent = fmtTime(dur);
    }
    if (npSheetOpen && npSubView === "lyrics") renderMobileLyrics();
  };

  window.__ytmMobileSyncAuth = (auth) => {
    lastAuth = auth;
    const img = $("mob-acc-avatar");
    const init = $("mob-acc-initial");
    if (auth && auth.signed_in && auth.avatar_url && img) {
      img.src = auth.avatar_url;
      img.classList.remove("hidden");
      if (init) init.classList.add("hidden");
    } else if (init) {
      if (img) img.classList.add("hidden");
      init.classList.remove("hidden");
      const name = (auth && auth.account_name) || "G";
      init.textContent = name.trim().charAt(0).toUpperCase() || "G";
    }
  };

  window.__ytmMobileSyncLyrics = () => {
    if (npSheetOpen && npSubView === "lyrics") renderMobileLyrics();
  };

  window.__ytmMobileMediaKey = (key) => {
    if (key === "PlayPause") invoke("toggle_play_pause").catch(() => {});
    else if (key === "Next") invoke("next_track").catch(() => {});
    else if (key === "Prev") invoke("previous_track").catch(() => {});
  };

  window.__ytmMobileBack = () => {
    // 1. Close AI Lab detail / confirm modal if open
    if (window.YtmAiLab && typeof window.YtmAiLab.closeActiveModal === "function" && window.YtmAiLab.closeActiveModal()) {
      return true;
    }
    // 2. Close any open Liquid Glass popover sheet (Connect / Settings / Account) FIRST
    if (closeAllMobilePopovers()) {
      return true;
    }
    const mb = $("modal-backdrop");
    if (mb && mb.classList.contains("open")) {
      mb.click();
      return true;
    }
    // 3. Close Full-Screen Now Playing Sheet
    if (closeNpSheet()) return true;
    // 4. Back from detail route (playlist/album/artist)
    const backBtn = $("mob-tb-back");
    if (backBtn && !backBtn.classList.contains("hidden")) {
      const returnTab =
        activeTab === "library" || activeTab === "search" || activeTab === "ai-dj" || activeTab === "ai-history"
          ? activeTab
          : "home";
      openMobileTab(returnTab);
      return true;
    }
    // 5. Non-Home tab -> return to Home
    if (activeTab !== "home") {
      openMobileTab("home");
      return true;
    }
    // 6. On Home root -> move task cleanly to Android background
    if (window.YtmAndroidPlatform && typeof window.YtmAndroidPlatform.moveToBackground === "function") {
      window.YtmAndroidPlatform.moveToBackground();
    }
    return false;
  };

  if (document.readyState === "loading") {
    document.addEventListener("DOMContentLoaded", mountChrome);
  } else {
    mountChrome();
  }
})();
