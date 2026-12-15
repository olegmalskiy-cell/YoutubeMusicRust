(() => {
  "use strict";

  const ua = typeof navigator !== "undefined" ? navigator.userAgent || "" : "";
  const searchStr =
    typeof window !== "undefined" && typeof window.location !== "undefined"
      ? window.location.search || ""
      : "";
  const queryTv = /[?&]tv=1\b/i.test(searchStr);
  const queryMobile = /[?&]mobile=1\b/i.test(searchStr);
  const isAndroidPlatform = /android/i.test(ua);
  const isAndroidTv =
    !queryMobile &&
    (queryTv ||
      (isAndroidPlatform &&
        typeof window !== "undefined" &&
        window.YtmAndroidPlatform &&
        typeof window.YtmAndroidPlatform.isTv === "function"
          ? Boolean(window.YtmAndroidPlatform.isTv())
          : false));
  const isAndroidPhone = queryMobile || (isAndroidPlatform && !isAndroidTv);

  window.__ytmIsAndroid = isAndroidPlatform;
  window.__ytmIsTv = isAndroidTv;
  window.__ytmIsMobile = isAndroidPhone;
  if (!isAndroidTv) return;

  // Activate Apple Music tvOS 10-foot Leanback skin (do NOT force oled-black so Settings work!)
  document.body.classList.add("platform-tv");

  const tauri = window.__TAURI__;
  const invoke = tauri && tauri.core ? tauri.core.invoke : async () => null;
  const listen = tauri && tauri.event ? tauri.event.listen : () => {};

  // ── Self-Contained ISO/IEC 18004 Pure-JS SVG QR Code Generator (V1-V4 ECC-L) ──
  const buildQrSvg = (text) => {
    const bytes = Array.from(new TextEncoder().encode(String(text || "")));
    const specs = [
      [1, 21, 19, 7, 0],
      [2, 25, 34, 10, 18],
      [3, 29, 55, 15, 22],
      [4, 33, 80, 20, 26],
    ];
    let spec = specs[specs.length - 1];
    for (let i = 0; i < specs.length; i++) {
      if (bytes.length + 2 <= specs[i][2]) {
        spec = specs[i];
        break;
      }
    }
    const [ver, n, dataCap, ecLen, alignPos] = spec;

    const bits = [];
    const pushBits = (val, len) => {
      for (let i = len - 1; i >= 0; i--) bits.push((val >> i) & 1);
    };
    pushBits(0b0100, 4);
    pushBits(bytes.length, 8);
    for (let i = 0; i < bytes.length; i++) pushBits(bytes[i], 8);
    const totalDataBits = dataCap * 8;
    pushBits(0, Math.min(4, Math.max(0, totalDataBits - bits.length)));
    while (bits.length % 8 !== 0) bits.push(0);
    const data = [];
    for (let i = 0; i < bits.length; i += 8) {
      let b = 0;
      for (let j = 0; j < 8; j++) b = (b << 1) | bits[i + j];
      data.push(b);
    }
    let padIdx = 0;
    while (data.length < dataCap) {
      data.push(padIdx++ % 2 === 0 ? 0xec : 0x11);
    }

    const gfMul = (a, b) => {
      let r = 0;
      for (let i = 0; i < 8; i++) {
        if (b & 1) r ^= a;
        const hi = a & 0x80;
        a = (a << 1) & 0xff;
        if (hi) a ^= 0x1d;
        b >>= 1;
      }
      return r;
    };
    let gen = [1];
    let root = 1;
    for (let i = 0; i < ecLen; i++) {
      const next = new Array(gen.length + 1).fill(0);
      for (let j = 0; j < gen.length; j++) {
        next[j] ^= gen[j];
        next[j + 1] ^= gfMul(gen[j], root);
      }
      gen = next;
      root = gfMul(root, 2);
    }
    const ec = new Array(ecLen).fill(0);
    for (let i = 0; i < data.length; i++) {
      const factor = data[i] ^ ec[0];
      ec.shift();
      ec.push(0);
      for (let j = 0; j < ecLen; j++) {
        ec[j] ^= gfMul(gen[j + 1], factor);
      }
    }
    const allCodewords = data.concat(ec);

    const mod = Array.from({ length: n }, () => new Uint8Array(n));
    const isFn = Array.from({ length: n }, () => new Uint8Array(n));
    const setFn = (r, c, v) => {
      if (r >= 0 && r < n && c >= 0 && c < n) {
        mod[r][c] = v ? 1 : 0;
        isFn[r][c] = 1;
      }
    };
    const drawFinder = (r0, c0) => {
      for (let dr = -1; dr <= 7; dr++) {
        for (let dc = -1; dc <= 7; dc++) {
          const inOuter = dr >= 0 && dr <= 6 && dc >= 0 && dc <= 6;
          const onRing = inOuter && (dr === 0 || dr === 6 || dc === 0 || dc === 6);
          const inCore = dr >= 2 && dr <= 4 && dc >= 2 && dc <= 4;
          setFn(r0 + dr, c0 + dc, onRing || inCore);
        }
      }
    };
    drawFinder(0, 0);
    drawFinder(0, n - 7);
    drawFinder(n - 7, 0);
    for (let i = 8; i < n - 8; i++) {
      setFn(6, i, i % 2 === 0);
      setFn(i, 6, i % 2 === 0);
    }
    if (ver >= 2 && alignPos > 0) {
      for (let dr = -2; dr <= 2; dr++) {
        for (let dc = -2; dc <= 2; dc++) {
          const dist = Math.max(Math.abs(dr), Math.abs(dc));
          setFn(alignPos + dr, alignPos + dc, dist !== 1);
        }
      }
    }
    setFn(4 * ver + 9, 8, 1);
    for (let i = 0; i < 9; i++) {
      if (!isFn[8][i]) setFn(8, i, 0);
      if (!isFn[i][8]) setFn(i, 8, 0);
    }
    for (let i = 0; i < 8; i++) {
      if (!isFn[8][n - 1 - i]) setFn(8, n - 1 - i, 0);
      if (!isFn[n - 1 - i][8]) setFn(n - 1 - i, 8, 0);
    }

    let bitIdx = 0;
    const totalBits = allCodewords.length * 8;
    let upward = true;
    for (let col = n - 1; col >= 1; col -= 2) {
      if (col === 6) col--;
      for (let step = 0; step < n; step++) {
        const r = upward ? n - 1 - step : step;
        for (let dx = 0; dx < 2; dx++) {
          const c = col - dx;
          if (isFn[r][c]) continue;
          let v = 0;
          if (bitIdx < totalBits) {
            v = (allCodewords[bitIdx >> 3] >> (7 - (bitIdx & 7))) & 1;
            bitIdx++;
          }
          if ((r + c) % 2 === 0) v ^= 1;
          mod[r][c] = v;
        }
      }
      upward = !upward;
    }

    const fmt = 0x77c4;
    for (let i = 0; i <= 5; i++) setFn(8, i, (fmt >> (14 - i)) & 1);
    setFn(8, 7, (fmt >> 8) & 1);
    setFn(8, 8, (fmt >> 7) & 1);
    setFn(7, 8, (fmt >> 6) & 1);
    for (let i = 9; i < 15; i++) setFn(14 - i, 8, (fmt >> (14 - i)) & 1);
    for (let i = 0; i < 8; i++) setFn(8, n - 1 - i, (fmt >> i) & 1);
    for (let i = 0; i < 7; i++) setFn(n - 1 - i, 8, (fmt >> (14 - i)) & 1);

    const quiet = 4;
    const dim = n + quiet * 2;
    let path = "";
    for (let r = 0; r < n; r++) {
      for (let c = 0; c < n; c++) {
        if (mod[r][c]) path += `M${c + quiet},${r + quiet}h1v1h-1z`;
      }
    }
    return `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 ${dim} ${dim}" shape-rendering="crispEdges"><rect width="${dim}" height="${dim}" fill="#ffffff"/><path d="${path}" fill="#050509"/></svg>`;
  };

  let tvRemoteUrlCache = "";
  let currentFocusEl = null;
  let lastContentFocusEl = null;
  let focusIdleTimer = 0;
  let activeMarqueeEl = null;
  let activePopMode = "automix";
  let activeTrackVidx = -1;
  let topTabPreviewTimer = 0;
  let lastHomeBackTs = 0;
  let marqueeTimer = 0;
  let resizeEpoch = 0;
  let lastFocusedDetailKey = "";

  window.addEventListener("resize", () => {
    resizeEpoch++;
  });

  const isNativeFormInput = (el) =>
    Boolean(
      el &&
        (el.tagName === "TEXTAREA" ||
          el.tagName === "SELECT" ||
          (el.tagName === "INPUT" && (!el.type || el.type === "text" || el.type === "search")))
    );

  const triggerPressBounce = (el) => {
    if (!el || !el.classList) return;
    el.classList.add("tv-pressed");
    setTimeout(() => {
      if (el && el.classList) el.classList.remove("tv-pressed");
    }, 140);
  };

  // Restore focus automatically when virtualized track list re-renders DOM rows during scroll!
  window.__ytmRestoreVirtualTrackFocus = (container) => {
    if (activeTrackVidx < 0 || !container || getActiveOverlayScope() || isCinemaOpen()) return;
    const row = container.querySelector(`.track-row[data-vidx="${activeTrackVidx}"]`);
    if (!row) return;
    if (currentFocusEl && currentFocusEl !== row && currentFocusEl.isConnected) {
      currentFocusEl.classList.remove("tv-focus");
    }
    currentFocusEl = row;
    lastContentFocusEl = row;
    row.classList.add("tv-focus");
  };

  // Capture & silently restore D-Pad focus across quiet background Home/Library refreshes
  window.__ytmCaptureTvFocus = () => {
    const vr = document.getElementById("view-root");
    if (!currentFocusEl || !vr || !vr.contains(currentFocusEl)) return null;
    const el = currentFocusEl;
    return {
      trackId: el.dataset ? el.dataset.trackId || "" : "",
      openKind: el.dataset ? el.dataset.openKind || "" : "",
      openId: el.dataset ? el.dataset.openId || "" : "",
      libtab: el.dataset ? el.dataset.libtab || "" : "",
      vidx: el.dataset && el.dataset.vidx != null ? el.dataset.vidx : "",
      id: el.id || "",
    };
  };

  window.__ytmRestoreTvFocusSilent = (snap) => {
    if (!snap || getActiveOverlayScope() || isCinemaOpen()) return;
    const vr = document.getElementById("view-root");
    if (!vr) return;
    let found = null;
    const escAttr = (v) => String(v).replace(/\\/g, "\\\\").replace(/"/g, '\\"');
    if (snap.id) found = document.getElementById(snap.id);
    if (!found && snap.libtab) found = vr.querySelector(`[data-libtab="${escAttr(snap.libtab)}"]`);
    if (!found && snap.openKind && snap.openId) {
      found = vr.querySelector(
        `[data-open-kind="${escAttr(snap.openKind)}"][data-open-id="${escAttr(snap.openId)}"]`
      );
    }
    if (!found && snap.trackId) {
      found = vr.querySelector(`[data-track-id="${escAttr(snap.trackId)}"]`);
    }
    if (!found && snap.vidx !== "") {
      found = vr.querySelector(`.track-row[data-vidx="${escAttr(snap.vidx)}"]`);
    }
    if (found && vr.contains(found) && isVisibleFocusable(found)) {
      if (currentFocusEl && currentFocusEl !== found && currentFocusEl.isConnected) {
        currentFocusEl.classList.remove("tv-focus");
      }
      currentFocusEl = found;
      lastContentFocusEl = found;
      found.classList.add("tv-focus");
    }
  };

  // ── Focus Idle Auto-Fade (4s inactivity or post-action) ─────────────────────
  const wakeFocus = () => {
    document.body.classList.remove("tv-focus-idle");
    clearTimeout(focusIdleTimer);
    focusIdleTimer = setTimeout(() => {
      document.body.classList.add("tv-focus-idle");
    }, 4000);
  };

  const hideFocusIdleNow = () => {
    clearTimeout(focusIdleTimer);
    document.body.classList.add("tv-focus-idle");
  };

  // ── Focused-Only Overflowing Title Marquee (320ms Debounced — ZERO reflow while rapidly flipping covers!) ──
  const clearActiveMarquee = () => {
    if (marqueeTimer) {
      clearTimeout(marqueeTimer);
      marqueeTimer = 0;
    }
    if (!activeMarqueeEl) return;
    const raw = activeMarqueeEl.dataset.tvRawTitle;
    if (typeof raw === "string") {
      activeMarqueeEl.textContent = raw;
      delete activeMarqueeEl.dataset.tvRawTitle;
    }
    activeMarqueeEl.classList.remove("tv-marquee-active");
    activeMarqueeEl = null;
  };

  const updateFocusedMarquee = (el) => {
    clearActiveMarquee();
    if (!el) return;
    marqueeTimer = setTimeout(() => {
      marqueeTimer = 0;
      if (currentFocusEl !== el || !el.isConnected) return;
      const titleEl = el.classList.contains("card")
        ? el.querySelector(".card-title")
        : el.classList.contains("qp-row")
        ? el.querySelector(".qp-title")
        : el.classList.contains("cin-tv-qcard")
        ? el.querySelector(".cin-tv-qcard-title")
        : null;
      if (!titleEl) return;
      const overflow = titleEl.scrollWidth - titleEl.clientWidth;
      if (overflow <= 3) return;
      const rawText = titleEl.textContent || "";
      titleEl.dataset.tvRawTitle = rawText;
      const dur = Math.max(4.5, Math.min(12, 3.2 + overflow / 24)).toFixed(1);
      const span = document.createElement("span");
      span.className = "tv-marquee-track";
      span.style.setProperty("--tv-marquee-shift", `-${Math.ceil(overflow + 8)}px`);
      span.style.setProperty("--tv-marquee-dur", `${dur}s`);
      span.textContent = rawText;
      titleEl.textContent = "";
      titleEl.appendChild(span);
      titleEl.classList.add("tv-marquee-active");
      activeMarqueeEl = titleEl;
    }, 320);
  };

  // ── Centered TV Modal Switcher (Automix & DJ vs Settings) ───────────────────
  const applyTvPopoverMode = (mode) => {
    activePopMode = mode === "settings" ? "settings" : "automix";
    const pop = document.getElementById("transitions-popover");
    if (!pop) return;
    pop.querySelectorAll(".tv-pop-tab").forEach((t) => {
      t.classList.toggle("active", t.dataset.tvpopmode === activePopMode);
    });
    const children = Array.from(pop.children);
    let inSettings = false;
    for (let i = 0; i < children.length; i++) {
      const ch = children[i];
      if (ch.id === "tv-pop-header") {
        ch.classList.remove("tv-pop-hidden");
        continue;
      }
      if (ch.id === "tv-remote-card") {
        ch.classList.toggle("tv-pop-hidden", activePopMode !== "settings");
        continue;
      }
      if (ch.classList.contains("pop-group-card") && ch.dataset.tvGroup) {
        ch.classList.toggle("tv-pop-hidden", ch.dataset.tvGroup !== activePopMode);
        continue;
      }
      if (ch.classList.contains("pop-section-title") && ch.dataset.i18n === "sec_audio_storage") {
        inSettings = true;
      }
      const show = activePopMode === "settings" ? inSettings : !inSettings;
      ch.classList.toggle("tv-pop-hidden", !show);
    }
    pop.scrollTop = 0;
  };

  const openTvPopover = (mode = "automix") => {
    const pop = document.getElementById("transitions-popover");
    if (!pop) return;
    if (!pop.classList.contains("open")) {
      const trBtn = document.getElementById("btn-transitions");
      if (trBtn) trBtn.click();
    }
    applyTvPopoverMode(mode);
    document.body.classList.add("tv-modal-open");
    wakeFocus();
    setTimeout(() => {
      const target =
        pop.querySelector(`.tv-pop-tab[data-tvpopmode="${activePopMode}"]`) ||
        collectFocusables(pop)[0];
      if (target) applyFocus(target);
    }, 40);
  };
  window.__ytmOpenTvPopover = openTvPopover;

  // ── QR Modal Helpers ────────────────────────────────────────────────────────
  const openQrModal = () => {
    if (typeof window.__ytmClosePopovers === "function") window.__ytmClosePopovers();
    const modal = document.getElementById("tv-qr-modal");
    const wrap = document.getElementById("tv-qr-svg-wrap");
    const urlEl = document.getElementById("tv-qr-url");
    if (!modal || !wrap || !urlEl) return;
    const url = tvRemoteUrlCache || (document.getElementById("tv-remote-card-url")?.textContent || "").trim();
    if (!url || url.includes("--")) return;
    wrap.innerHTML = buildQrSvg(url);
    urlEl.textContent = url;
    modal.classList.remove("hidden");
    modal.setAttribute("aria-hidden", "false");
    wakeFocus();
    const closeBtn = document.getElementById("tv-qr-close");
    if (closeBtn) applyFocus(closeBtn);
  };

  const closeQrModal = () => {
    const modal = document.getElementById("tv-qr-modal");
    if (!modal || modal.classList.contains("hidden")) return false;
    modal.classList.add("hidden");
    modal.setAttribute("aria-hidden", "true");
    setTimeout(() => {
      if (lastContentFocusEl && isVisibleFocusable(lastContentFocusEl)) {
        applyFocus(lastContentFocusEl);
      } else {
        ensureValidFocus();
      }
    }, 40);
    return true;
  };

  window.__ytmSetTvRemoteUrl = (url) => {
    if (typeof url === "string" && url.trim()) {
      tvRemoteUrlCache = url.trim();
    }
  };
  window.__ytmOpenQrModal = openQrModal;

  // ── Native Android In-App Google Sign-In Bridge ─────────────────────────────
  window.__ytmOnAndroidGoogleCookies = (cookies) => {
    if (!cookies || typeof cookies !== "string") return;
    invoke("complete_android_google_login", { cookies }).catch(() => {});
  };

  listen("android-open-google-login", (e) => {
    const selectAccount = Boolean(e && e.payload);
    if (window.YtmAndroidAuth && typeof window.YtmAndroidAuth.openGoogleLogin === "function") {
      window.YtmAndroidAuth.openGoogleLogin(selectAccount);
    }
  });

  // ── Cinema Mode Helpers (Apple Music tvOS HUD + Timeline + Up Next Queue) ───
  const isCinemaOpen = () => {
    const el = document.getElementById("cinema-view");
    return Boolean(el && el.classList.contains("open"));
  };

  const isCinemaQueueOpen = () => {
    const q = document.getElementById("cin-tv-queue");
    return Boolean(q && q.classList.contains("open"));
  };

  const isCinemaHudVisible = () => {
    const hud = document.getElementById("cinema-hud");
    return Boolean(isCinemaOpen() && hud && !hud.classList.contains("hud-hidden"));
  };

  const openCinemaQueue = () => {
    const q = document.getElementById("cin-tv-queue");
    if (!q) return false;
    if (typeof window.__ytmHideCinemaHud === "function") window.__ytmHideCinemaHud();
    if (typeof window.__ytmSetTvQueueCanvasPaused === "function") window.__ytmSetTvQueueCanvasPaused(true);
    if (typeof window.__ytmRefreshTvCinemaQueue === "function") {
      window.__ytmRefreshTvCinemaQueue(false);
    }
    q.classList.add("open");
    q.setAttribute("aria-hidden", "false");
    wakeFocus();
    const activeCard =
      q.querySelector(".cin-tv-qcard.active") || q.querySelector(".cin-tv-qcard");
    if (activeCard) {
      const trackEl = document.getElementById("cin-tv-queue-track");
      if (trackEl) slideRailToItem(trackEl, activeCard, true);
      applyFocus(activeCard, "center", true);
    }
    return true;
  };
  window.__ytmOpenCinemaQueue = openCinemaQueue;

  const closeCinemaQueue = () => {
    const q = document.getElementById("cin-tv-queue");
    if (!q || !q.classList.contains("open")) return false;
    q.classList.remove("open");
    q.setAttribute("aria-hidden", "true");
    if (typeof window.__ytmSetTvQueueCanvasPaused === "function") window.__ytmSetTvQueueCanvasPaused(false);
    if (currentFocusEl && q.contains(currentFocusEl)) {
      currentFocusEl.classList.remove("tv-focus");
      currentFocusEl = null;
      clearActiveMarquee();
    }
    hideFocusIdleNow();
    return true;
  };
  window.__ytmCloseCinemaQueue = closeCinemaQueue;

  const isRailCardEl = (el) =>
    Boolean(
      el &&
        el.nodeType === 1 &&
        !el.classList.contains("hidden") &&
        el.getAttribute("aria-hidden") !== "true" &&
        (el.classList.contains("card") ||
          el.classList.contains("qp-row") ||
          el.classList.contains("cin-tv-qcard"))
    );

  const findAdjacentRailCard = (cur, delta) => {
    let sib = delta > 0 ? cur.nextElementSibling : cur.previousElementSibling;
    while (sib) {
      if (isRailCardEl(sib)) return sib;
      sib = delta > 0 ? sib.nextElementSibling : sib.previousElementSibling;
    }
    return null;
  };

  const moveCinemaQueueHorizontal = (delta) => {
    const trackEl = document.getElementById("cin-tv-queue-track");
    if (!trackEl) return;
    if (currentFocusEl && currentFocusEl.parentElement === trackEl) {
      const next = findAdjacentRailCard(currentFocusEl, delta);
      if (next) applyFocus(next, "center", true, trackEl);
      return;
    }
    const fallback =
      trackEl.querySelector(".cin-tv-qcard.active") || trackEl.querySelector(".cin-tv-qcard");
    if (fallback) applyFocus(fallback, "center", true, trackEl);
  };

  const wakeCinemaControls = (focusEl = null) => {
    if (getActiveOverlayScope()) return;
    if (typeof window.__ytmShowCinemaHud === "function") {
      window.__ytmShowCinemaHud(true);
    }
    wakeFocus();
    const target = focusEl || document.getElementById("cin-play");
    if (target && isVisibleFocusable(target)) {
      applyFocus(target);
    }
  };

  // ── Focusable Detection & Strict Structural Exclusion ───────────────────────
  const FOCUSABLE_SELECTOR = [
    "button:not([disabled]):not(.hidden)",
    "a[href]",
    "input:not([disabled]):not([type='hidden'])",
    "select:not([disabled])",
    "textarea:not([disabled])",
    "summary",
    "#transitions-popover .pop-header",
    ".pop-toggle-row",
    "label.pop-check",
    "label.toggle-row",
    ".pop-toggle",
    ".pop-section:has(input[type='range'])",
    ".slider-row:has(input[type='range'])",
    ".card",
    ".qp-row",
    ".track-row",
    ".queue-item",
    ".shelf-card",
    ".cin-tv-qcard",
    "#tv-cin-timeline",
    "[role='button']:not([aria-disabled='true'])",
  ].join(",");

  const TOGGLE_ROW_SELECTOR = "#transitions-popover .pop-header, .pop-toggle-row, label.pop-check, label.toggle-row, .pop-toggle";
  const SLIDER_ROW_SELECTOR = ".pop-section:has(input[type='range']), .slider-row:has(input[type='range'])";

  const EXCLUDED_CONTAINER_IDS = new Set([
    "sidebar",
    "content",
    "yt-deck-stage",
    "view-root",
    "cinema-view",
    "now-playing-view",
    "titlebar",
    "player-bar",
    "tv-topbar",
    "tv-pill-nav",
  ]);
  const EXCLUDED_CONTAINER_TAGS = new Set(["BODY", "MAIN", "ASIDE", "SECTION", "HEADER", "NAV", "FOOTER"]);

  const isStructuralContainer = (el) => {
    if (!el) return true;
    if (EXCLUDED_CONTAINER_IDS.has(el.id)) return true;
    if (EXCLUDED_CONTAINER_TAGS.has(el.tagName)) return true;
    if (el.classList.contains("shell") || el.classList.contains("content")) return true;
    return false;
  };

  const isVisibleFocusable = (el) => {
    if (!el || !el.isConnected || isStructuralContainer(el)) return false;
    if (el.disabled || el.classList.contains("hidden") || el.getAttribute("aria-hidden") === "true") return false;
    if (el.closest(".hidden, .tv-pop-hidden, [aria-hidden='true']")) return false;
    // Exclude inner action buttons inside `.track-row` so each track row is one clean focus target!
    if (el.tagName === "BUTTON" && el.closest(".track-row")) {
      return false;
    }
    // Exclude inner checkbox/range inputs whose parent setting row is already the clean single focus target
    if (el.tagName === "INPUT" && el.type === "checkbox" && el.closest(TOGGLE_ROW_SELECTOR)) {
      return false;
    }
    if (el.tagName === "INPUT" && el.type === "range" && el.closest(SLIDER_ROW_SELECTOR)) {
      return false;
    }
    const cinQ = document.getElementById("cin-tv-queue");
    if (cinQ && cinQ.contains(el) && !isCinemaQueueOpen()) return false;
    if (
      el.offsetParent === null &&
      !el.closest(".tv-topbar, .popover.open, .modal-backdrop.open, #cinema-view, #connect-popover, #update-banner, #tv-qr-modal")
    ) {
      return false;
    }
    if (el.tagName === "INPUT" && el.type === "range") {
      return el.offsetWidth >= 20 && el.offsetHeight >= 2;
    }
    return el.offsetWidth >= 12 && el.offsetHeight >= 10;
  };

  const findVisibleSibling = (el, step, selector = null) => {
    if (!el) return null;
    let node = step > 0 ? el.nextElementSibling : el.previousElementSibling;
    while (node) {
      if ((!selector || node.matches(selector)) && isVisibleFocusable(node)) {
        return node;
      }
      node = step > 0 ? node.nextElementSibling : node.previousElementSibling;
    }
    return null;
  };

  const getActiveOverlayScope = () => {
    const qrModal = document.getElementById("tv-qr-modal");
    if (qrModal && !qrModal.classList.contains("hidden")) return qrModal;
    const openModal = document.querySelector(".modal-backdrop.open, .modal-backdrop:not(.hidden):not([aria-hidden='true']), .ctx-menu.open");
    if (openModal && window.getComputedStyle(openModal).display !== "none" && window.getComputedStyle(openModal).visibility !== "hidden") {
      return openModal;
    }
    const openPopover = document.querySelector(".popover.open");
    if (openPopover) return openPopover;
    const updateBanner = document.getElementById("update-banner");
    if (
      updateBanner &&
      !updateBanner.classList.contains("hidden") &&
      currentFocusEl &&
      updateBanner.contains(currentFocusEl)
    ) {
      return updateBanner;
    }
    return null;
  };

  window.__ytmFocusTvUpdateBanner = () => {
    if (typeof window.__ytmClosePopovers === "function") window.__ytmClosePopovers();
    document.body.classList.remove("tv-modal-open");
    const banner = document.getElementById("update-banner");
    if (!banner || banner.classList.contains("hidden")) return;
    const btn = document.getElementById("ub-action") || collectFocusables(banner)[0];
    if (btn && isVisibleFocusable(btn)) {
      wakeFocus();
      applyFocus(btn);
    }
  };

  const collectFocusables = (root) => {
    if (!root) return [];
    const raw = Array.from(root.querySelectorAll(FOCUSABLE_SELECTOR));
    const seen = new Set();
    const out = [];
    for (let i = 0; i < raw.length; i++) {
      const el = raw[i];
      if (seen.has(el)) continue;
      if (!isVisibleFocusable(el)) continue;
      seen.add(el);
      out.push(el);
    }
    return out;
  };

  // ── Native Compositor Scroller (Zero Main-Thread rAF Scroll Lerp on Mali-G31!) ──
  const scrollTargetMap = new WeakMap();
  let lastDpadTs = 0;
  let isRapidDpadPress = false;
  let tvNavActiveTimer = 0;

  const markDpadActivity = () => {
    const now = Date.now();
    isRapidDpadPress = now - lastDpadTs < 190;
    lastDpadTs = now;
    window.__ytmTvNavActive = true;
    clearTimeout(tvNavActiveTimer);
    tvNavActiveTimer = setTimeout(() => {
      window.__ytmTvNavActive = false;
    }, 260);
  };

  const cancelScrollAnim = (container) => {
    if (container) scrollTargetMap.delete(container);
  };

  const getTargetScroll = (container, axis) => {
    const st = scrollTargetMap.get(container);
    if (axis === "x") {
      return st && st.x !== null ? st.x : container.scrollLeft;
    }
    return st && st.y !== null ? st.y : container.scrollTop;
  };

  const animateScrollTo = (container, axis, target) => {
    if (!container) return;
    const isX = axis === "x";
    const maxVal = isX
      ? Math.max(0, container.scrollWidth - container.clientWidth)
      : Math.max(0, container.scrollHeight - container.clientHeight);
    const clamped = Math.max(0, Math.min(maxVal, Math.round(target)));
    let st = scrollTargetMap.get(container);
    if (!st) {
      st = { x: null, y: null };
      scrollTargetMap.set(container, st);
    }
    if (isX) st.x = clamped;
    else st.y = clamped;

    const curPos = isX ? container.scrollLeft : container.scrollTop;
    if (Math.abs(clamped - curPos) < 1) {
      if (isX) container.scrollLeft = clamped;
      else container.scrollTop = clamped;
      return;
    }

    if (isRapidDpadPress) {
      if (isX) container.scrollLeft = clamped;
      else container.scrollTop = clamped;
    } else if (typeof container.scrollTo === "function") {
      container.scrollTo(
        isX ? { left: clamped, behavior: "smooth" } : { top: clamped, behavior: "smooth" }
      );
    } else {
      if (isX) container.scrollLeft = clamped;
      else container.scrollTop = clamped;
    }
  };

  // ── Atomic GPU translate3d Rail Engine with Cached Geometry (ZERO layout reads during rapid Left/Right!) ──
  const railStateMap = new WeakMap();

  const isGpuRailTrack = (el) =>
    Boolean(
      el &&
        (el.id === "cin-tv-queue-track" ||
          ((el.classList.contains("track-carousel-grid") ||
            el.classList.contains("carousel-grid") ||
            el.classList.contains("carousel-track")) &&
            !(el.getAttribute("style") || "").includes("grid-auto-flow:row") &&
            el.parentElement &&
            (el.parentElement.classList.contains("carousel-shell") ||
              el.parentElement.classList.contains("carousel-wrap") ||
              el.parentElement.classList.contains("cin-tv-queue-viewport"))))
    );

  const findGpuRailTrack = (el) => {
    let p = el ? el.parentElement : null;
    while (p && p !== document.body && p !== document.documentElement) {
      if (isGpuRailTrack(p)) return p;
      if (p.id === "content" || p.id === "cinema-view" || p.id === "view-root") return null;
      p = p.parentElement;
    }
    return null;
  };

  const getRailMetrics = (trackEl) => {
    let st = railStateMap.get(trackEl);
    const childCount = trackEl.children.length;
    if (st && st.childCount === childCount && st.resizeEpoch === resizeEpoch && st.centers) {
      return st;
    }
    if (!st) {
      st = {
        x: 0,
        lastTs: 0,
        idleTimer: 0,
        resizeEpoch: -1,
        childCount: -1,
        viewportWidth: 0,
        maxX: 0,
        centers: null,
      };
      railStateMap.set(trackEl, st);
    }
    const parent = trackEl.parentElement;
    const viewportWidth = (parent ? parent.clientWidth : 0) || window.innerWidth || 960;
    const maxX = Math.max(0, trackEl.scrollWidth - viewportWidth);
    const centers = new Float32Array(childCount);
    const kids = trackEl.children;
    for (let i = 0; i < childCount; i++) {
      const ch = kids[i];
      ch._tvRailIdx = i;
      centers[i] = ch.offsetLeft + (ch.offsetWidth || 156) * 0.5;
    }
    st.viewportWidth = viewportWidth;
    st.maxX = maxX;
    st.centers = centers;
    st.childCount = childCount;
    st.resizeEpoch = resizeEpoch;
    return st;
  };

  let activeGpuRailEl = null;
  const setActiveGpuRail = (trackEl) => {
    const next = trackEl && trackEl.isConnected ? trackEl : null;
    if (activeGpuRailEl === next) return;
    if (activeGpuRailEl && activeGpuRailEl.isConnected) {
      activeGpuRailEl.style.willChange = "";
    }
    activeGpuRailEl = next;
    if (activeGpuRailEl) {
      activeGpuRailEl.style.willChange = "transform";
    }
  };
  window.__ytmReleaseTvRailGpu = () => setActiveGpuRail(null);

  let cachedTopbarEl = null;
  let topbarHiddenState = false;
  const setTvTopbarHidden = (hidden) => {
    const next = Boolean(hidden);
    if (!cachedTopbarEl || !cachedTopbarEl.isConnected) {
      cachedTopbarEl = document.getElementById("tv-topbar");
    }
    if (cachedTopbarEl && (next !== topbarHiddenState || cachedTopbarEl.classList.contains("tv-topbar-hidden") !== next)) {
      topbarHiddenState = next;
      cachedTopbarEl.classList.toggle("tv-topbar-hidden", next);
    }
  };

  const getOffsetTopRelativeTo = (el, ancestor) => {
    let top = 0;
    let node = el;
    while (node && node !== ancestor && node !== document.body) {
      top += node.offsetTop || 0;
      node = node.offsetParent;
    }
    return top;
  };

  const slideRailToItem = (trackEl, itemEl, instant = false, cachedMetrics = null) => {
    if (!trackEl || !itemEl || !trackEl.parentElement) return;
    const st = cachedMetrics || getRailMetrics(trackEl);
    let idx = typeof itemEl._tvRailIdx === "number" ? itemEl._tvRailIdx : -1;
    if (idx < 0 || idx >= st.childCount || trackEl.children[idx] !== itemEl) {
      idx = Array.prototype.indexOf.call(trackEl.children, itemEl);
      if (idx >= 0) itemEl._tvRailIdx = idx;
    }
    const center = idx >= 0 && st.centers ? st.centers[idx] : 0;
    const targetX = Math.max(0, Math.min(st.maxX, Math.round(center - st.viewportWidth * 0.5)));

    const now = performance.now();
    const isRapid = !instant && now - st.lastTs < 150;
    const prevX = st.x;
    st.lastTs = now;
    st.x = targetX;

    // Keep `will-change: transform` warm on the currently focused shelf (zero mid-keypress GPU
    // texture allocation hitch!), releasing it ONLY when focus moves to a different shelf or Cinema.
    if (!instant) {
      setActiveGpuRail(trackEl);
    }

    if (prevX === 0 && targetX === 0) {
      if (trackEl.style.transform) trackEl.style.transform = "";
      return;
    }

    if (instant) {
      trackEl.style.transition = "none";
      trackEl.style.transform = targetX > 0 ? `translate3d(${-targetX}px, 0, 0)` : "";
      return;
    }

    trackEl.style.transition = isRapid
      ? "transform 95ms cubic-bezier(0.2, 0.9, 0.25, 1)"
      : "transform 170ms cubic-bezier(0.2, 0.9, 0.25, 1)";
    trackEl.style.transform = `translate3d(${-targetX}px, 0, 0)`;
  };

  // ── Conflict-Free Dual-Axis Scroll Engine (ZERO scrollIntoView fighting!) ───
  const findHorizontalScrollParent = (el) => {
    let p = el ? el.parentElement : null;
    while (p && p !== document.body && p !== document.documentElement) {
      if (p.id === "content" || p.id === "cinema-view" || p.id === "view-root") {
        return null;
      }
      if (p.scrollWidth > p.clientWidth + 8) {
        const st = window.getComputedStyle(p);
        if (st && (st.overflowX === "auto" || st.overflowX === "scroll")) {
          return p;
        }
      }
      p = p.parentElement;
    }
    return null;
  };

  const scrollFocusDualAxis = (el, inlineMode, prevEl, skipContentVert) => {
    // 1A) Atomic GPU translate3d rail slide for all single-row TV cover carousels & Cinema Up Next!
    const gpuRail = findGpuRailTrack(el);
    if (gpuRail) {
      slideRailToItem(gpuRail, el, false);
      // Same horizontal GPU rail -> shelf Y position did NOT change; skip ALL getComputedStyle/getBoundingClientRect!
      if (prevEl && findGpuRailTrack(prevEl) === gpuRail) {
        return;
      }
    } else {
      setActiveGpuRail(null);
      // 1B) Fallback horizontal rAF scroll (e.g., Search recent/suggestion chips)
      const horiz = findHorizontalScrollParent(el);
      if (horiz) {
        const hRect = horiz.getBoundingClientRect();
        const eRect = el.getBoundingClientRect();
        const elLeft = eRect.left - hRect.left + horiz.scrollLeft;
        const maxLeft = Math.max(0, horiz.scrollWidth - horiz.clientWidth);
        const refLeft = getTargetScroll(horiz, "x");
        let targetLeft = refLeft;
        if (inlineMode === "center") {
          targetLeft = elLeft + eRect.width * 0.5 - horiz.clientWidth * 0.5;
        } else {
          const pad = 24;
          if (elLeft < refLeft + pad) {
            targetLeft = elLeft - pad;
          } else if (elLeft + eRect.width > refLeft + horiz.clientWidth - pad) {
            targetLeft = elLeft + eRect.width - horiz.clientWidth + pad;
          }
        }
        targetLeft = Math.max(0, Math.min(maxLeft, Math.round(targetLeft)));
        if (Math.abs(targetLeft - refLeft) > 1 || Math.abs(targetLeft - horiz.scrollLeft) > 1) {
          animateScrollTo(horiz, "x", targetLeft);
        }
      }
    }

    // 2) NEVER scroll `#cinema-view` vertically!
    const cinema = document.getElementById("cinema-view");
    if (cinema && cinema.contains(el)) return;

    // 3) Scrollable Modal / Popover vertical axis ONLY (keep focused row comfortably centered)
    const modalScroller = el.closest("#transitions-popover.open, #account-popover.open, #connect-popover.open, .modal-card:not(.hidden)");
    if (modalScroller && modalScroller.scrollHeight > modalScroller.clientHeight + 4) {
      const mRect = modalScroller.getBoundingClientRect();
      const eRect = el.getBoundingClientRect();
      const elTop = eRect.top - mRect.top + modalScroller.scrollTop;
      const maxTop = Math.max(0, modalScroller.scrollHeight - modalScroller.clientHeight);
      const pad = 24;
      const refTop = getTargetScroll(modalScroller, "y");
      let targetTop = refTop;
      if (elTop < refTop + pad || elTop + eRect.height > refTop + modalScroller.clientHeight - pad) {
        targetTop = elTop + eRect.height * 0.5 - modalScroller.clientHeight * 0.5;
      }
      targetTop = Math.max(0, Math.min(maxTop, Math.round(targetTop)));
      if (Math.abs(targetTop - refTop) > 1 || Math.abs(targetTop - modalScroller.scrollTop) > 1) {
        animateScrollTo(modalScroller, "y", targetTop);
      }
      return;
    }

    // 4) Catalog `#content` vertical axis ONLY (eye-level ~35% from top, clamped cleanly to 0 at top row)
    // Uses fast `offsetTop` walk (ZERO `getBoundingClientRect()` forced layout on vertical D-pad!)
    const content = document.getElementById("content");
    if (content && content.contains(el) && !skipContentVert) {
      const elTop = getOffsetTopRelativeTo(el, content);
      const prevTop = prevEl && content.contains(prevEl) ? getOffsetTopRelativeTo(prevEl, content) : NaN;
      const sameRow = Number.isFinite(prevTop) && Math.abs(prevTop - elTop) < 28;
      if (!sameRow) {
        const vh = content.clientHeight || window.innerHeight || 540;
        const maxTop = Math.max(0, content.scrollHeight - vh);
        let targetTop = elTop < 130 ? 0 : Math.max(0, elTop - vh * 0.35);
        targetTop = Math.max(0, Math.min(maxTop, Math.round(targetTop)));
        const refTop = getTargetScroll(content, "y");
        if (Math.abs(targetTop - refTop) > 4 || Math.abs(targetTop - content.scrollTop) > 4) {
          animateScrollTo(content, "y", targetTop);
        }
        setTvTopbarHidden(targetTop > 115);
      }
    }
  };

  const applyFocus = (el, inlineMode = "nearest", skipContentVert = false, fastRail = null) => {
    if (!el || !el.isConnected) return false;
    const prevEl = currentFocusEl;
    let effectiveFastRail = fastRail;
    if (!effectiveFastRail && prevEl && prevEl !== el) {
      const candidateRail = findGpuRailTrack(el);
      if (candidateRail && candidateRail === findGpuRailTrack(prevEl)) {
        effectiveFastRail = candidateRail;
      }
    }
    if (!effectiveFastRail && !isVisibleFocusable(el)) return false;

    // Warm rail metrics BEFORE mutating `.tv-focus` classes so even press #1 has ZERO read-after-write reflow!
    const preMetrics = effectiveFastRail ? getRailMetrics(effectiveFastRail) : null;

    if (prevEl && prevEl !== el) {
      prevEl.classList.remove("tv-focus");
    }
    currentFocusEl = el;

    if (effectiveFastRail) {
      activeTrackVidx = -1;
      if (effectiveFastRail.id !== "cin-tv-queue-track") {
        lastContentFocusEl = el;
      }
      el.classList.add("tv-focus");
      slideRailToItem(effectiveFastRail, el, false, preMetrics);
      updateFocusedMarquee(el);
      return true;
    }

    if (el.classList.contains("track-row") && el.hasAttribute("data-vidx")) {
      activeTrackVidx = Number(el.dataset.vidx);
    } else if (!el.closest(".vlist-container")) {
      activeTrackVidx = -1;
    }
    const content = document.getElementById("content");
    if (content && content.contains(el)) {
      lastContentFocusEl = el;
    }
    el.classList.add("tv-focus");
    // Only call native `.focus()` on real form inputs (INPUT/TEXTAREA/SELECT) — NEVER on buttons/cards/rows,
    // so Android WebView NEVER paints its native gray square focus flash over circular Cinema HUD buttons!
    if (isNativeFormInput(el)) {
      try {
        el.focus({ preventScroll: true });
      } catch {}
    } else if (document.activeElement && isNativeFormInput(document.activeElement)) {
      try {
        document.activeElement.blur();
      } catch {}
    }

    // Single conflict-free dual-axis scroll (NO `scrollIntoView` fighting!)
    scrollFocusDualAxis(el, inlineMode, prevEl, skipContentVert);

    // Show floating topbar whenever focus enters `#tv-topbar`
    const topbar = document.getElementById("tv-topbar");
    if (topbar && topbar.contains(el)) {
      setTvTopbarHidden(false);
    }

    updateFocusedMarquee(el);
    return true;
  };

  // Cancel lingering smooth-scroll rAF animations & reset scroll/focus cleanly on TV route change!
  window.__ytmOnTvRouteChange = (routeName) => {
    setActiveGpuRail(null);
    const content = document.getElementById("content");
    cancelScrollAnim(content);
    if (content) content.scrollTop = 0;
    activeTrackVidx = -1;
    lastFocusedDetailKey = "";
    setTvTopbarHidden(false);
    if (routeName === "detail") {
      clearActiveMarquee();
    }
  };

  // Auto-focus Hero Play/Shuffle at scrollTop=0 once when a Playlist / Album / Artist detail finishes loading!
  window.__ytmOnTvDetailReady = (detailKey) => {
    if (!detailKey || detailKey === lastFocusedDetailKey) return;
    if (getActiveOverlayScope() || isCinemaOpen()) return;
    lastFocusedDetailKey = detailKey;
    const content = document.getElementById("content");
    cancelScrollAnim(content);
    if (content) content.scrollTop = 0;
    setTvTopbarHidden(false);
    wakeFocus();
    const target =
      document.getElementById("btn-detail-play") ||
      document.getElementById("btn-detail-shuffle") ||
      document.querySelector("#view-root .hero-actions button:not(.hidden)") ||
      document.querySelector('#view-root .track-row[data-vidx="0"]') ||
      document.querySelector("#view-root .track-row");
    if (target && isVisibleFocusable(target)) {
      applyFocus(target, "nearest", true);
    } else {
      focusFirstContentItem();
    }
  };

  const focusFirstContentItem = () => {
    const viewRoot = document.getElementById("view-root");
    if (!viewRoot) return null;
    const list = collectFocusables(viewRoot);
    if (!list.length) return null;
    applyFocus(list[0], "center", true);
    return list[0];
  };

  const ensureValidFocus = () => {
    const overlay = getActiveOverlayScope();
    if (overlay) {
      if (currentFocusEl && overlay.contains(currentFocusEl) && isVisibleFocusable(currentFocusEl)) {
        return currentFocusEl;
      }
      const list = collectFocusables(overlay);
      if (list.length) {
        applyFocus(list[0], "nearest", true);
        return list[0];
      }
      return null;
    }

    if (isCinemaOpen()) {
      if (isCinemaQueueOpen()) {
        const q = document.getElementById("cin-tv-queue");
        if (currentFocusEl && q && q.contains(currentFocusEl) && isVisibleFocusable(currentFocusEl)) {
          return currentFocusEl;
        }
        const card = q && (q.querySelector(".cin-tv-qcard.active") || q.querySelector(".cin-tv-qcard"));
        if (card) {
          applyFocus(card, "center", true);
          return card;
        }
      }
      return currentFocusEl;
    }

    if (currentFocusEl && isVisibleFocusable(currentFocusEl)) {
      return currentFocusEl;
    }

    const firstContent = focusFirstContentItem();
    if (firstContent) return firstContent;

    const activeTab = document.querySelector("#tv-pill-nav .tv-pill-tab.active") || document.querySelector("#tv-pill-nav .tv-pill-tab");
    if (activeTab) {
      applyFocus(activeTab, "nearest", true);
      return activeTab;
    }
    return null;
  };

  const getVisualOrderedItems = (root) => {
    return collectFocusables(root).sort(
      (a, b) => a.getBoundingClientRect().left - b.getBoundingClientRect().left
    );
  };

  const isSingleRowHorizontalCarousel = (container) => {
    if (!container) return false;
    if ((container.getAttribute("style") || "").includes("grid-auto-flow:row")) return false;
    const isRail = isGpuRailTrack(container);
    if (!isRail) {
      const st = window.getComputedStyle(container);
      if (!st || (st.overflowX !== "auto" && st.overflowX !== "scroll")) return false;
      if (container.scrollWidth <= container.clientWidth + 8) return false;
    }
    const kids = Array.from(container.querySelectorAll(":scope > .card, :scope > .qp-row, :scope > .cin-tv-qcard")).filter(isVisibleFocusable);
    if (kids.length < 2) return isRail;
    let minTop = Infinity;
    let maxTop = -Infinity;
    for (let i = 0; i < kids.length; i++) {
      const top = kids[i].getBoundingClientRect().top;
      if (top < minTop) minTop = top;
      if (top > maxTop) maxTop = top;
    }
    return maxTop - minTop <= 24;
  };

  const pickClosestByX = (items, targetX) => {
    if (!items.length) return null;
    let best = items[0];
    let bestDist = Infinity;
    for (let i = 0; i < items.length; i++) {
      const r = items[i].getBoundingClientRect();
      const dist = Math.abs(r.left + r.width * 0.5 - targetX);
      if (dist < bestDist) {
        bestDist = dist;
        best = items[i];
      }
    }
    return best;
  };

  const spatialMoveWithin = (cur, candidates, dir, inlineMode = "nearest", skipEyeLevel = false) => {
    const r0 = cur.getBoundingClientRect();
    const cx0 = r0.left + r0.width * 0.5;
    const cy0 = r0.top + r0.height * 0.5;
    let best = null;
    let bestScore = Infinity;

    for (let i = 0; i < candidates.length; i++) {
      const el = candidates[i];
      if (el === cur) continue;
      const r = el.getBoundingClientRect();
      const cx = r.left + r.width * 0.5;
      const cy = r.top + r.height * 0.5;
      const dx = cx - cx0;
      const dy = cy - cy0;

      let primary = 0;
      let secondary = 0;
      let overlaps = false;

      if (dir === "Right") {
        if (dx <= 6) continue;
        primary = dx;
        secondary = Math.abs(dy);
        overlaps = r.bottom > r0.top + 4 && r.top < r0.bottom - 4;
      } else if (dir === "Left") {
        if (dx >= -6) continue;
        primary = -dx;
        secondary = Math.abs(dy);
        overlaps = r.bottom > r0.top + 4 && r.top < r0.bottom - 4;
      } else if (dir === "Down") {
        if (dy <= 6) continue;
        primary = dy;
        secondary = Math.abs(dx);
        overlaps = r.right > r0.left + 4 && r.left < r0.right - 4;
      } else if (dir === "Up") {
        if (dy >= -6) continue;
        primary = -dy;
        secondary = Math.abs(dx);
        overlaps = r.right > r0.left + 4 && r.left < r0.right - 4;
      }

      if ((dir === "Left" || dir === "Right") && !overlaps && secondary > Math.max(r0.height, r.height) * 0.75) {
        continue;
      }

      const penalty = overlaps ? 1.1 : 2.5;
      const score = primary + secondary * penalty;
      if (score < bestScore) {
        bestScore = score;
        best = el;
      }
    }

    if (best) {
      applyFocus(best, inlineMode, skipEyeLevel);
      return true;
    }
    return false;
  };

  // ── 100% Deterministic Apple Music tvOS D-Pad Navigator ─────────────────────
  const moveSpatial = (dir) => {
    lastHomeBackTs = 0;
    markDpadActivity();
    wakeFocus();

    // 0. Trapped Modal / Centered Automix & Settings Popover / QR Modal
    const overlay = getActiveOverlayScope();
    if (overlay) {
      const cur = ensureValidFocus();
      if (!cur) return;
      // Fast O(1) vertical sibling nav inside Connect device list & popover lists!
      if ((dir === "Up" || dir === "Down") && cur.parentElement && cur.parentElement.matches(".connect-device-list, .pop-list")) {
        const nextSib = findVisibleSibling(cur, dir === "Down" ? 1 : -1);
        if (nextSib) {
          applyFocus(nextSib, "nearest", true);
          return;
        }
      }
      const slider =
        cur.tagName === "INPUT" && cur.type === "range"
          ? cur
          : cur.querySelector
          ? cur.querySelector("input[type='range']")
          : null;
      if (slider && (dir === "Left" || dir === "Right")) {
        const step = Number(slider.step) || 0.5;
        const delta = dir === "Right" ? step : -step;
        const min = slider.min !== "" ? Number(slider.min) : 0;
        const max = slider.max !== "" ? Number(slider.max) : 100;
        const curVal = Number(slider.value) || 0;
        const nextVal = Math.max(min, Math.min(max, +(curVal + delta).toFixed(4)));
        slider.value = String(nextVal);
        slider.dispatchEvent(new Event("input", { bubbles: true }));
        slider.dispatchEvent(new Event("change", { bubbles: true }));
        return;
      }
      if (
        overlay.id === "connect-popover" &&
        cur.classList.contains("connect-device-pill") &&
        cur.classList.contains("active") &&
        (dir === "Left" || dir === "Right") &&
        typeof window.__ytmConnectStepVolume === "function"
      ) {
        window.__ytmConnectStepVolume(cur, dir === "Right" ? 0.05 : -0.05);
        return;
      }
      const items = collectFocusables(overlay);
      if (items.length > 1) {
        spatialMoveWithin(cur, items, dir, "nearest", true);
      }
      return;
    }

    // 1. Fullscreen Now Playing (Cinema Mode — 1:1 Apple Music tvOS Flow)
    if (isCinemaOpen()) {
      // 1A. Up Next Queue Strip Open
      if (isCinemaQueueOpen()) {
        if (dir === "Left") moveCinemaQueueHorizontal(-1);
        else if (dir === "Right") moveCinemaQueueHorizontal(1);
        else if (dir === "Up") closeCinemaQueue();
        return;
      }

      const hud = document.getElementById("cinema-hud");
      const timeline = document.getElementById("tv-cin-timeline");
      const likeBtn = document.getElementById("tv-cin-like");
      const hudVisible = isCinemaHudVisible();

      // 1B. Idle Screensaver Mode (controls hidden) -> wake HUD or open Up Next on Down!
      if (!hudVisible && currentFocusEl !== timeline && currentFocusEl !== likeBtn) {
        if (dir === "Down") {
          openCinemaQueue();
        } else {
          wakeCinemaControls(document.getElementById("cin-play"));
        }
        return;
      }

      // Keep HUD awake during active Cinema navigation
      if (typeof window.__ytmShowCinemaHud === "function") window.__ytmShowCinemaHud(true);

      // 1C. Focused on Progress Timeline (`#tv-cin-timeline`: 4px -> 8px seek!)
      if (currentFocusEl === timeline) {
        if (dir === "Left") {
          if (typeof window.__ytmSeekRelative === "function") window.__ytmSeekRelative(-10);
          return;
        }
        if (dir === "Right") {
          if (typeof window.__ytmSeekRelative === "function") window.__ytmSeekRelative(10);
          return;
        }
        if (dir === "Up" && likeBtn && isVisibleFocusable(likeBtn)) {
          applyFocus(likeBtn, "nearest", true);
          return;
        }
        if (dir === "Down") {
          wakeCinemaControls(document.getElementById("cin-play"));
          return;
        }
        return;
      }

      // 1D. Focused on Like button (`#tv-cin-like`)
      if (currentFocusEl === likeBtn) {
        if (dir === "Down" && timeline && isVisibleFocusable(timeline)) {
          applyFocus(timeline, "nearest", true);
        }
        return;
      }

      // 1E. Focused inside bottom Circular Controls HUD (`#cinema-hud`) — O(1) sibling nav (ZERO querySelectorAll!)
      if (hud && currentFocusEl && hud.contains(currentFocusEl)) {
        if (dir === "Left" || dir === "Right") {
          const nextBtn = findVisibleSibling(currentFocusEl, dir === "Right" ? 1 : -1);
          if (nextBtn) {
            applyFocus(nextBtn, "nearest", true);
          }
          return;
        }
        if (dir === "Up" && timeline && isVisibleFocusable(timeline)) {
          applyFocus(timeline, "nearest", true);
          return;
        }
        if (dir === "Down") {
          openCinemaQueue();
          return;
        }
        return;
      }

      // Fallback inside Cinema
      wakeCinemaControls(document.getElementById("cin-play"));
      return;
    }

    // 2. Catalog Mode: O(1) Zero-Reflow Fast Paths for Horizontal Rails & Vertical Lists!
    if (currentFocusEl && currentFocusEl.isConnected) {
      if (dir === "Left" || dir === "Right") {
        const fastRail = findGpuRailTrack(currentFocusEl);
        if (fastRail) {
          const next = findAdjacentRailCard(currentFocusEl, dir === "Right" ? 1 : -1);
          if (next) applyFocus(next, "center", true, fastRail);
          return;
        }
        // O(1) horizontal sibling nav in pill nav, topbar right, chips, recent search row, generic horizontal rows
        const hParent = currentFocusEl.parentElement;
        if (hParent && hParent.matches(".carousel-track, .shelf-row, .tv-pill-nav, .cin-controls, .tv-topbar-right, .chip-bar, .tv-recent-row")) {
          const sib = findVisibleSibling(currentFocusEl, dir === "Right" ? 1 : -1);
          if (sib) {
            applyFocus(sib, "nearest", true);
            if (hParent.classList.contains("tv-pill-nav")) {
              clearTimeout(topTabPreviewTimer);
              const tab = sib.classList.contains("tv-pill-tab") ? sib.dataset.tvtab : "";
              if (tab === "home" || tab === "explore" || tab === "library") {
                topTabPreviewTimer = setTimeout(() => {
                  if (currentFocusEl === sib && typeof window.__ytmNavigate === "function") {
                    window.__ytmNavigate(tab, null);
                  }
                }, 160);
              }
            }
            return;
          }
        }
      } else if (dir === "Up" || dir === "Down") {
        // O(1) vertical sibling nav inside non-virtualized vertical track/library/search lists
        const vParent = currentFocusEl.parentElement;
        if (
          !currentFocusEl.hasAttribute("data-vidx") &&
          vParent &&
          vParent.matches(".track-list, .lib-list, .search-track-list, .pop-list, .connect-device-list, .track-table, .queue-list")
        ) {
          const sib = findVisibleSibling(currentFocusEl, dir === "Down" ? 1 : -1);
          if (sib) {
            applyFocus(sib, "nearest", false);
            return;
          }
        }
      }
    }

    const cur = ensureValidFocus();
    if (!cur) return;

    const topbar = document.getElementById("tv-topbar");
    const content = document.getElementById("content");
    const viewRoot = document.getElementById("view-root");
    const curRect = cur.getBoundingClientRect();
    const curX = curRect.left + curRect.width * 0.5;

    // 2A. Inside Floating Top Bar (`#tv-topbar`) — fixed DOM order + sticky tab preview (NEVER drops focus!)
    if (topbar && topbar.contains(cur)) {
      const tbItems = collectFocusables(topbar);
      const idx = tbItems.indexOf(cur);
      if (dir === "Left" || dir === "Right") {
        const nextIdx = dir === "Right" ? idx + 1 : idx - 1;
        if (nextIdx >= 0 && nextIdx < tbItems.length) {
          const nextEl = tbItems[nextIdx];
          applyFocus(nextEl, "nearest", true);
          clearTimeout(topTabPreviewTimer);
          const tab = nextEl.classList.contains("tv-pill-tab") ? nextEl.dataset.tvtab : "";
          if (tab === "home" || tab === "explore" || tab === "library") {
            topTabPreviewTimer = setTimeout(() => {
              if (currentFocusEl === nextEl && typeof window.__ytmNavigate === "function") {
                window.__ytmNavigate(tab, null);
              }
            }, 160);
          }
        }
        return;
      }
      if (dir === "Down") {
        clearTimeout(topTabPreviewTimer);
        const contentItems = collectFocusables(viewRoot || content);
        if (contentItems.length) {
          const minTop = Math.min(...contentItems.map((el) => el.getBoundingClientRect().top));
          const topRow = contentItems.filter((el) => el.getBoundingClientRect().top <= minTop + 42);
          const pick = pickClosestByX(topRow, curX);
          if (pick) applyFocus(pick, "center", true);
        }
        return;
      }
      return;
    }

    // 2A-2. Deterministic Virtualized & Non-Virtualized Track Table Navigator (Playlist / Album / Liked Songs)
    const focusVirtualTrackIndex = (targetIdx, meta) => {
      if (!meta || !meta.container || targetIdx < 0 || targetIdx >= meta.total) return false;
      activeTrackVidx = targetIdx;
      if (content) {
        const cRect = content.getBoundingClientRect();
        const containerTop = meta.container.getBoundingClientRect().top - cRect.top + content.scrollTop;
        const rowTop = containerTop + targetIdx * meta.rowH;
        const vh = content.clientHeight || window.innerHeight || 540;
        const maxTop = Math.max(0, content.scrollHeight - vh);
        const targetTop =
          targetIdx <= 1 && containerTop < 260
            ? 0
            : Math.max(0, Math.min(maxTop, Math.round(rowTop - vh * 0.42)));
        let nextRow = meta.container.querySelector(`.track-row[data-vidx="${targetIdx}"]`);
        if (!nextRow) {
          content.scrollTop = targetTop;
          if (typeof window.__ytmVListEnsureRendered === "function") {
            window.__ytmVListEnsureRendered();
          }
          nextRow = meta.container.querySelector(`.track-row[data-vidx="${targetIdx}"]`);
        } else if (Math.abs(targetTop - getTargetScroll(content, "y")) > 4 || Math.abs(targetTop - content.scrollTop) > 4) {
          animateScrollTo(content, "y", targetTop);
        }
        setTvTopbarHidden(targetTop > 115);
        if (nextRow) {
          applyFocus(nextRow, "nearest", true);
          return true;
        }
      }
      return false;
    };

    if (cur.classList.contains("track-row")) {
      if (dir === "Left" || dir === "Right") return;
      if (cur.hasAttribute("data-vidx") && typeof window.__ytmVListMeta === "function") {
        const meta = window.__ytmVListMeta();
        const vidx = Number(cur.dataset.vidx);
        if (meta && Number.isFinite(vidx)) {
          if (dir === "Down") {
            if (vidx + 1 < meta.total) {
              focusVirtualTrackIndex(vidx + 1, meta);
              return;
            }
            // Past last track -> allow falling through to shelves below (Albums / Similar Artists)
          } else if (dir === "Up") {
            if (vidx > 0) {
              focusVirtualTrackIndex(vidx - 1, meta);
              return;
            }
            // At top track (vidx === 0) -> cleanly jump UP to Hero Play or active Library sub-tab!
            activeTrackVidx = -1;
            const upperTarget =
              document.getElementById("btn-detail-play") ||
              document.querySelector("#view-root .chip-bar .chip.active") ||
              document.querySelector("#view-root .chip-bar .chip");
            if (upperTarget && isVisibleFocusable(upperTarget)) {
              if (content) animateScrollTo(content, "y", 0);
              setTvTopbarHidden(false);
              applyFocus(upperTarget, "nearest", true);
              return;
            }
          }
        }
      } else {
        // Non-virtualized track rows (O(1) sibling walk — zero querySelectorAll!)
        const nextSib = findVisibleSibling(cur, dir === "Down" ? 1 : -1, ".track-row");
        if (nextSib) {
          applyFocus(nextSib, "nearest", false);
          return;
        }
      }
    }

    // Clean Down entry from Library sub-tabs or Detail Hero Play/Shuffle directly into Track #0 (or first card)!
    if (
      dir === "Down" &&
      (cur.closest(".chip-bar") || cur.closest(".hero-actions"))
    ) {
      const meta = typeof window.__ytmVListMeta === "function" ? window.__ytmVListMeta() : null;
      if (meta && meta.total > 0 && meta.container && meta.container.isConnected) {
        if (focusVirtualTrackIndex(0, meta)) return;
      }
      const bodyHost = document.getElementById("lib-body") || document.getElementById("detail-tracks");
      if (bodyHost) {
        const firstBelow = collectFocusables(bodyHost)[0];
        if (firstBelow) {
          applyFocus(firstBelow, "center", false);
          return;
        }
      }
    }

    // 2B. Inside Single-Row Horizontal Track Cover Carousel (O(1) sibling walk!)
    const rawTrackCarousel = cur.closest(".track-carousel-grid");
    const trackCarousel = rawTrackCarousel && isSingleRowHorizontalCarousel(rawTrackCarousel) ? rawTrackCarousel : null;
    if (trackCarousel && (dir === "Left" || dir === "Right")) {
      const sib = findVisibleSibling(cur, dir === "Right" ? 1 : -1, ".qp-row, .card");
      if (sib) applyFocus(sib, "center", true);
      return;
    }

    // 2C. Inside Single-Row Horizontal Card Carousel (O(1) sibling walk!)
    const rawCardCarousel = cur.closest(".carousel-grid");
    const cardCarousel = rawCardCarousel && isSingleRowHorizontalCarousel(rawCardCarousel) ? rawCardCarousel : null;
    if (cardCarousel && (dir === "Left" || dir === "Right")) {
      const sib = findVisibleSibling(cur, dir === "Right" ? 1 : -1, ".card");
      if (sib) applyFocus(sib, "center", true);
      return;
    }

    // 2D. Generic Content Spatial Movement (strictly inside `#view-root` / `#content`)
    const contentItems = collectFocusables(viewRoot || content);
    if (dir === "Left" || dir === "Right") {
      spatialMoveWithin(cur, contentItems, dir, "center", true);
      return;
    }
    if (dir === "Up") {
      const pool = cardCarousel
        ? contentItems.filter((el) => !cardCarousel.contains(el))
        : trackCarousel
        ? contentItems.filter((el) => !trackCarousel.contains(el))
        : contentItems;
      if (!spatialMoveWithin(cur, pool, "Up", "center", false)) {
        // Reached top of catalog -> smoothly reveal floating top pill bar & focus active tab!
        setTvTopbarHidden(false);
        if (content) animateScrollTo(content, "y", 0);
        const activeTab =
          document.querySelector("#tv-pill-nav .tv-pill-tab.active") ||
          collectFocusables(topbar)[0];
        if (activeTab) applyFocus(activeTab, "nearest", true);
      }
      return;
    }
    if (dir === "Down") {
      const pool = cardCarousel
        ? contentItems.filter((el) => !cardCarousel.contains(el))
        : trackCarousel
        ? contentItems.filter((el) => !trackCarousel.contains(el))
        : contentItems;
      spatialMoveWithin(cur, pool, "Down", "center", false);
    }
  };

  // ── OK / Enter Activation ───────────────────────────────────────────────────
  const activateFocused = () => {
    lastHomeBackTs = 0;
    const overlay = getActiveOverlayScope();

    // ONLY wake idle Cinema HUD when NO modal/popover/QR overlay is open!
    if (
      !overlay &&
      isCinemaOpen() &&
      !isCinemaQueueOpen() &&
      !isCinemaHudVisible() &&
      currentFocusEl !== document.getElementById("tv-cin-timeline") &&
      currentFocusEl !== document.getElementById("tv-cin-like")
    ) {
      wakeCinemaControls(document.getElementById("cin-play"));
      return;
    }

    const cur = ensureValidFocus();
    if (!cur) return;
    if (overlay && !overlay.contains(cur)) return;

    // Floating Top Pill Tab actions (keep focus right on the top tab pill — NEVER pull user down!)
    if (cur.classList.contains("tv-pill-tab")) {
      triggerPressBounce(cur);
      const tab = cur.dataset.tvtab;
      handleTopTabAction(tab, cur);
      return;
    }

    // Centered Modal Tab switcher (Automix vs Settings)
    if (cur.classList.contains("tv-pop-tab")) {
      triggerPressBounce(cur);
      applyTvPopoverMode(cur.dataset.tvpopmode);
      wakeFocus();
      return;
    }

    // Toggle rows & checkbox labels (Smooth Transitions, DJ Bass-Swap EQ, OLED Black, Winter Vibe, etc.)
    const cb =
      cur.tagName === "INPUT" && cur.type === "checkbox"
        ? cur
        : cur.matches && cur.matches(TOGGLE_ROW_SELECTOR)
        ? cur.querySelector("input[type='checkbox']")
        : null;
    if (cb) {
      cb.checked = !cb.checked;
      cb.dispatchEvent(new Event("input", { bubbles: true }));
      cb.dispatchEvent(new Event("change", { bubbles: true }));
      wakeFocus();
      return;
    }

    // Slider row: OK keeps focus awake so user can adjust with Left/Right
    if (cur.matches && cur.matches(SLIDER_ROW_SELECTOR)) {
      wakeFocus();
      return;
    }

    // Inputs
    if (cur.tagName === "INPUT") {
      if (cur.type === "checkbox") {
        cur.checked = !cur.checked;
        cur.dispatchEvent(new Event("input", { bubbles: true }));
        cur.dispatchEvent(new Event("change", { bubbles: true }));
        wakeFocus();
      } else {
        cur.focus();
      }
      return;
    }

    if (cur.id === "tv-cin-timeline") {
      invoke("toggle_play_pause").catch(() => {});
      if (typeof window.__ytmShowCinemaHud === "function") window.__ytmShowCinemaHud(true);
      return;
    }

    const isCinemaBtn = Boolean(
      !overlay &&
      cur.closest("#cinema-hud, #tv-cin-like") &&
      cur.id !== "tv-cin-automix" &&
      cur.id !== "tv-cin-connect"
    );
    const isTrackAction = Boolean(cur.closest(".qp-row, .track-row, .cin-tv-qcard"));

    triggerPressBounce(cur);
    cur.click();

    if (isCinemaBtn && !getActiveOverlayScope()) {
      if (typeof window.__ytmShowCinemaHud === "function") window.__ytmShowCinemaHud(true);
      wakeFocus();
      return;
    }

    if (isTrackAction) {
      hideFocusIdleNow();
    } else {
      setTimeout(() => ensureValidFocus(), 90);
    }
  };

  const handleTopTabAction = (tab, tabEl = null) => {
    if (!tab) return;
    clearTimeout(topTabPreviewTimer);
    if (tab === "automix") {
      openTvPopover("automix");
      return;
    }
    if (tab === "settings") {
      openTvPopover("settings");
      return;
    }
    if (tab === "qr") {
      openQrModal();
      return;
    }
    if (tab === "search") {
      if (typeof window.__ytmNavigate === "function") window.__ytmNavigate("search", "");
      // Keep focus cleanly on Search tab or move into search input on OK
      setTimeout(() => {
        const inp = document.getElementById("tv-search-input");
        if (inp) {
          wakeFocus();
          applyFocus(inp, "nearest", true);
        }
      }, 80);
      return;
    }
    if (tab === "home" || tab === "explore" || tab === "library") {
      if (typeof window.__ytmNavigate === "function") window.__ytmNavigate(tab, null);
      // Keep focus pinned right on the top tab pill so user can browse continuously across tabs!
      const keepEl = tabEl || document.querySelector(`#tv-pill-nav .tv-pill-tab[data-tvtab="${tab}"]`);
      if (keepEl && isVisibleFocusable(keepEl)) {
        wakeFocus();
        applyFocus(keepEl, "nearest", true);
      }
    }
  };

  // ── Deterministic Back Cascade ──────────────────────────────────────────────
  const handleBackCascade = () => {
    // 0. Close Phone Remote QR modal first
    if (closeQrModal()) return true;

    // 0b. Dismiss floating OTA update banner if focused inside it
    const updateBanner = document.getElementById("update-banner");
    if (
      updateBanner &&
      !updateBanner.classList.contains("hidden") &&
      currentFocusEl &&
      updateBanner.contains(currentFocusEl)
    ) {
      const dismissBtn = document.getElementById("ub-dismiss");
      if (dismissBtn && !dismissBtn.disabled) dismissBtn.click();
      setTimeout(() => {
        wakeFocus();
        if (lastContentFocusEl && isVisibleFocusable(lastContentFocusEl)) {
          applyFocus(lastContentFocusEl, "center", true);
        } else {
          ensureValidFocus();
        }
      }, 40);
      return true;
    }

    // 1. Close centered Automix / Settings / Account popovers
    const openPop = document.querySelector(".popover.open");
    if (openPop) {
      if (typeof window.__ytmClosePopovers === "function") window.__ytmClosePopovers();
      else openPop.classList.remove("open");
      document.body.classList.remove("tv-modal-open");
      setTimeout(() => {
        wakeFocus();
        if (isCinemaOpen()) {
          wakeCinemaControls(document.getElementById("tv-cin-automix"));
        } else if (lastContentFocusEl && isVisibleFocusable(lastContentFocusEl)) {
          applyFocus(lastContentFocusEl, "center", true);
        } else {
          ensureValidFocus();
        }
      }, 60);
      return true;
    }

    // 2. Close open context menus or modals
    const openCtx = document.querySelector(".ctx-menu.open");
    if (openCtx) {
      openCtx.classList.remove("open");
      ensureValidFocus();
      return true;
    }
    const openModalClose = document.querySelector(
      ".modal-backdrop.open .modal-cancel, .modal-backdrop.open .btn-secondary"
    );
    if (openModalClose) {
      openModalClose.click();
      setTimeout(ensureValidFocus, 60);
      return true;
    }

    // 3. Cinema Mode Back Cascade: Up Next Queue -> Controls HUD -> Exit Now Playing
    if (isCinemaOpen()) {
      if (closeCinemaQueue()) return true;
      if (isCinemaHudVisible() || currentFocusEl === document.getElementById("tv-cin-timeline") || currentFocusEl === document.getElementById("tv-cin-like")) {
        if (typeof window.__ytmHideCinemaHud === "function") window.__ytmHideCinemaHud();
        if (currentFocusEl) currentFocusEl.classList.remove("tv-focus");
        currentFocusEl = null;
        hideFocusIdleNow();
        return true;
      }
      if (typeof window.__ytmExitCinema === "function") {
        window.__ytmExitCinema();
      } else {
        const fsBtn = document.getElementById("cin-exit");
        if (fsBtn) fsBtn.click();
      }
      setTimeout(() => {
        wakeFocus();
        if (lastContentFocusEl && isVisibleFocusable(lastContentFocusEl)) {
          applyFocus(lastContentFocusEl, "center", true);
        } else {
          focusFirstContentItem();
        }
      }, 280);
      return true;
    }

    // 4. Close Now Playing Drawer if open
    const np = document.getElementById("now-playing-view");
    if (np && np.classList.contains("open")) {
      const npBtn = document.getElementById("pb-np-toggle");
      if (npBtn) npBtn.click();
      setTimeout(ensureValidFocus, 80);
      return true;
    }

    // 5. Sub-Page & Search Layer (strictly linear, NEVER loops through desktop history!)
    const route = typeof window.__ytmGetRoute === "function" ? window.__ytmGetRoute() : { name: "home", param: null };
    const routeName = route && route.name ? String(route.name) : "home";
    const routeParam = route && route.param != null ? String(route.param).trim() : "";

    // 5A. Active Search query/results -> clear to empty Search screen (Recent Searches) + focus search input
    if (routeName === "search") {
      const inp = document.getElementById("tv-search-input");
      const typed = inp ? inp.value.trim() : "";
      if (routeParam || typed) {
        if (typeof window.__ytmClearTvSearch === "function") {
          window.__ytmClearTvSearch();
        } else if (typeof window.__ytmNavigate === "function") {
          window.__ytmNavigate("search", "");
        }
        setTvTopbarHidden(false);
        setTimeout(() => {
          const freshInp = document.getElementById("tv-search-input");
          wakeFocus();
          if (freshInp && isVisibleFocusable(freshInp)) {
            applyFocus(freshInp, "nearest", true);
          } else {
            focusFirstContentItem();
          }
        }, 70);
        return true;
      }
    }

    // 5B. Detail Page (Playlist / Album / Artist / Genre) -> cleanly jump 1 level up to parent section (zero loops!)
    if (routeName !== "home" && routeName !== "explore" && routeName !== "library" && routeName !== "search") {
      const parent =
        typeof window.__ytmGetTvParentSection === "function"
          ? window.__ytmGetTvParentSection()
          : { name: "home", param: null };
      const targetName =
        parent && (parent.name === "home" || parent.name === "explore" || parent.name === "library" || parent.name === "search")
          ? parent.name
          : "home";
      const targetParam = targetName === "search" ? (parent && parent.param ? parent.param : "") : null;
      if (typeof window.__ytmNavigate === "function") {
        window.__ytmNavigate(targetName, targetParam);
      }
      setTvTopbarHidden(false);
      setTimeout(() => {
        wakeFocus();
        focusFirstContentItem();
      }, 90);
      return true;
    }

    // 6. Top-Level Non-Home Tab (empty Search, Explore, Library) -> jump directly to Home at top!
    if (routeName !== "home") {
      if (typeof window.__ytmNavigate === "function") {
        window.__ytmNavigate("home", null);
      }
      setTvTopbarHidden(false);
      const content = document.getElementById("content");
      if (content) animateScrollTo(content, "y", 0);
      setTimeout(() => {
        wakeFocus();
        const homeTab = document.querySelector('#tv-pill-nav .tv-pill-tab[data-tvtab="home"]');
        if (homeTab && isVisibleFocusable(homeTab)) {
          applyFocus(homeTab, "nearest", true);
        } else {
          focusFirstContentItem();
        }
      }, 80);
      return true;
    }

    // 7. Home Root Layer: scroll to top first, then Double-Back within 2.2s to cleanly exit TV app!
    const content = document.getElementById("content");
    if (content && content.scrollTop > 40) {
      lastHomeBackTs = 0;
      setTvTopbarHidden(false);
      animateScrollTo(content, "y", 0);
      const homeTab =
        document.querySelector('#tv-pill-nav .tv-pill-tab[data-tvtab="home"]') ||
        document.querySelector("#tv-pill-nav .tv-pill-tab");
      if (homeTab) {
        wakeFocus();
        applyFocus(homeTab, "nearest", true);
      }
      return true;
    }

    const now = Date.now();
    if (now - lastHomeBackTs <= 2200) {
      lastHomeBackTs = 0;
      if (window.YtmAndroidAuth && typeof window.YtmAndroidAuth.exitApp === "function") {
        window.YtmAndroidAuth.exitApp();
      }
      return true;
    }

    lastHomeBackTs = now;
    const lang = typeof window.__ytmGetUiLang === "function" ? window.__ytmGetUiLang() : "en";
    const msg =
      lang === "uk"
        ? "Натисніть Назад ще раз, щоб вийти"
        : "Press Back again to exit";
    if (typeof window.__ytmShowToast === "function") {
      window.__ytmShowToast(msg, 2200);
    }
    return true;
  };

  // ── Native Android TV MainActivity.kt Media & Back Key Bridge ───────────────
  window.__ytmTvKey = (keyName) => {
    switch (keyName) {
      case "PlayPause":
      case "Play":
      case "Pause":
        invoke("toggle_play_pause").catch(() => {});
        return;
      case "Next":
        invoke("next_track").catch(() => {});
        return;
      case "Prev":
        invoke("previous_track").catch(() => {});
        return;
      case "Back":
        handleBackCascade();
        return;
      case "Up":
      case "Down":
      case "Left":
      case "Right":
        moveSpatial(keyName);
        return;
      case "Select":
        activateFocused();
        return;
      default:
        break;
    }
  };

  document.addEventListener(
    "keydown",
    (e) => {
      const active = document.activeElement;
      const inTextInput =
        active &&
        (active.tagName === "TEXTAREA" ||
          (active.tagName === "INPUT" &&
            !["range", "checkbox", "radio", "button", "submit"].includes(active.type)));

      const k = e.key;
      const kc = e.keyCode || 0;
      if (k === "ArrowUp" || k === "DPAD_UP") {
        if (inTextInput) active.blur();
        e.preventDefault();
        e.stopPropagation();
        moveSpatial("Up");
      } else if (k === "ArrowDown" || k === "DPAD_DOWN") {
        if (inTextInput) active.blur();
        e.preventDefault();
        e.stopPropagation();
        moveSpatial("Down");
      } else if (k === "ArrowLeft" || k === "DPAD_LEFT") {
        if (inTextInput) return;
        e.preventDefault();
        e.stopPropagation();
        moveSpatial("Left");
      } else if (k === "ArrowRight" || k === "DPAD_RIGHT") {
        if (inTextInput) return;
        e.preventDefault();
        e.stopPropagation();
        moveSpatial("Right");
      } else if (
        k === "Enter" ||
        k === "NumpadEnter" ||
        k === "Select" ||
        k === "DPAD_CENTER" ||
        (k === "Unidentified" && kc === 23)
      ) {
        if (inTextInput) return;
        e.preventDefault();
        e.stopPropagation();
        activateFocused();
      } else if (k === "Escape" || k === "GoBack" || k === "BrowserBack" || (k === "Backspace" && !inTextInput)) {
        e.preventDefault();
        e.stopPropagation();
        handleBackCascade();
      } else if (k === "MediaPlayPause") {
        e.preventDefault();
        invoke("toggle_play_pause").catch(() => {});
      } else if (k === "MediaTrackNext") {
        e.preventDefault();
        invoke("next_track").catch(() => {});
      } else if (k === "MediaTrackPrevious") {
        e.preventDefault();
        invoke("previous_track").catch(() => {});
      }
    },
    true
  );

  // Wire clicks for Floating Top Pill Tabs, Modal Tabs, QR Modal, and Mouse/Touch sync
  document.addEventListener("click", (e) => {
    const tabBtn = e.target && e.target.closest ? e.target.closest("#tv-pill-nav .tv-pill-tab") : null;
    if (tabBtn) {
      e.preventDefault();
      e.stopPropagation();
      handleTopTabAction(tabBtn.dataset.tvtab);
      return;
    }
    const popTab = e.target && e.target.closest ? e.target.closest(".tv-pop-tab") : null;
    if (popTab) {
      e.preventDefault();
      e.stopPropagation();
      applyTvPopoverMode(popTab.dataset.tvpopmode);
      return;
    }
    const qrTrigger = e.target && e.target.closest ? e.target.closest("#btn-tv-show-qr") : null;
    if (qrTrigger) {
      e.preventDefault();
      openQrModal();
      return;
    }
    const qrClose = e.target && e.target.closest ? e.target.closest("#tv-qr-close") : null;
    if (qrClose || (e.target && e.target.id === "tv-qr-modal")) {
      closeQrModal();
      return;
    }
    const target = e.target && e.target.closest ? e.target.closest(FOCUSABLE_SELECTOR) : null;
    if (target && isVisibleFocusable(target)) {
      if (currentFocusEl && currentFocusEl !== target) {
        currentFocusEl.classList.remove("tv-focus");
      }
      currentFocusEl = target;
      target.classList.add("tv-focus");
      hideFocusIdleNow();
    }
  });

  window.addEventListener("DOMContentLoaded", () => {
    const contentEl = document.getElementById("content");
    if (contentEl) {
      contentEl.removeAttribute("tabindex");
      contentEl.addEventListener(
        "scroll",
        () => {
          if (contentEl.scrollTop <= 56) {
            setTvTopbarHidden(false);
          } else if (contentEl.scrollTop > 120) {
            setTvTopbarHidden(true);
          }
        },
        { passive: true }
      );
    }
    setTimeout(() => {
      wakeFocus();
      focusFirstContentItem();
    }, 500);
    setTimeout(() => {
      if (!currentFocusEl || !isVisibleFocusable(currentFocusEl)) {
        focusFirstContentItem();
      }
    }, 1400);
  });
})();
