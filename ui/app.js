(() => {
  const tauri = window.__TAURI__;
  if (!tauri || !tauri.core) return;
  const rawInvoke = tauri.core.invoke;
  let activeConnectTargetId = null;
  const invoke = (cmd, args) => {
    if (activeConnectTargetId) {
      const targetId = activeConnectTargetId;
      if (cmd === "toggle_play_pause") {
        return rawInvoke("connect_remote_control", { deviceId: targetId, action: "play_pause" });
      }
      if (cmd === "next_track") {
        return rawInvoke("connect_remote_control", { deviceId: targetId, action: "next" });
      }
      if (cmd === "previous_track") {
        return rawInvoke("connect_remote_control", { deviceId: targetId, action: "prev" });
      }
      if (cmd === "seek_to") {
        return rawInvoke("connect_remote_control", {
          deviceId: targetId,
          action: "seek",
          positionSecs: args && typeof args.positionSecs === "number" ? args.positionSecs : 0,
        });
      }
      if (cmd === "set_volume") {
        return rawInvoke("connect_remote_control", {
          deviceId: targetId,
          action: "volume",
          volume: args && typeof args.volume === "number" ? args.volume : 0.85,
        });
      }
      if (cmd === "toggle_mute") {
        return rawInvoke("connect_remote_control", { deviceId: targetId, action: "mute" });
      }
      if (cmd === "play_track_radio" && args && args.track) {
        return rawInvoke("connect_remote_control", {
          deviceId: targetId,
          action: "play_track",
          track: args.track,
        });
      }
      if (cmd === "play_queue" && args && Array.isArray(args.tracks) && args.tracks.length) {
        return rawInvoke("connect_remote_control", {
          deviceId: targetId,
          action: "play_queue",
          tracks: args.tracks.slice(0, 60),
          startIndex: Number(args.startIndex || 0),
        });
      }
      if (cmd === "play_queue_shuffled" && args && Array.isArray(args.tracks) && args.tracks.length) {
        const copy = args.tracks.slice(0, 60);
        for (let i = copy.length - 1; i > 0; i--) {
          const j = Math.floor(Math.random() * (i + 1));
          [copy[i], copy[j]] = [copy[j], copy[i]];
        }
        return rawInvoke("connect_remote_control", {
          deviceId: targetId,
          action: "play_queue",
          tracks: copy,
          startIndex: 0,
        });
      }
    }
    if (
      window.__ytmIsTv &&
      (cmd === "play_queue" || cmd === "play_queue_shuffled" || cmd === "play_track_radio")
    ) {
      setTimeout(() => {
        if (typeof window.__ytmEnterCinema === "function") window.__ytmEnterCinema();
      }, 60);
    }
    return rawInvoke(cmd, args);
  };
  const { listen } = tauri.event;
  const splashStartMs = performance.now();

  const isAndroidPlatform = /android/i.test(navigator.userAgent || "");
  const _earlyIsTv =
    Boolean(window.__ytmIsTv) ||
    (isAndroidPlatform &&
      window.YtmAndroidPlatform &&
      typeof window.YtmAndroidPlatform.isTv === "function"
        ? Boolean(window.YtmAndroidPlatform.isTv())
        : false);
  const _earlyIsPhone =
    Boolean(window.__ytmIsMobile) || (isAndroidPlatform && !_earlyIsTv);

  // ── App State ────────────────────────────────────────────────────────────────
  const state = {
    route: { name: "home", param: null },
    history: [],
    historyIdx: -1,
    home: null,
    explore: null,
    library: null,
    search: null,
    detail: null,
    libraryTab: "liked",
    searchTab: "all",
    artistSongsExpanded: false,
    npOpen: false,
    npTab: "queue",
    cinemaOpen: false,
    cinemaLyricsVisible: true,
    auth: { signed_in: false, account_name: null, avatar_url: null },
    player: null,
    lastActiveReqId: 0,
    loadingTrack: null,
    lyrics: null,
    lyricsTrackId: null,
    lyricsAvailable: "loading", // "loading" | "yes" | "no"
    scrubbing: false,
    cinScrubbing: false,
    scrubFrac: 0,
    draggingDuration: false,
    settings: null,
    winterEnabled: true,
    animatedBg: true,
    oledBlack: false,
    playbackRate: 1.0,
    loudnessNorm: false,
    dataSaver: false,
    audioQualityPreset: "high",
    audioCodecPref: "auto",
    cacheLimitGb: 2,
    mashupCustomOpen: true,
    ctxTrack: null,
    ctxPlaylist: null,
    atpTrack: null,
    modalPendingTrack: null,
    modalTargetPl: null,
    createPrivacy: "PRIVATE",
    sleepTimer: { mode: "off", remaining_secs: 0 },
    sleepPreset: "off",
    localFilter: "",
    localFilterOpen: false,
    uiScale: 1.0,
    compactTable: false,
    karaokeSweep: true,
    lyricOffsetSecs: 0,
    lyricsOffsetMs: 0,
    lyricsRescaledDur: 0,
    altVersionTrack: null,
    altVersionForId: null,
    altVersionIsVideo: false,
    preferAudioVersion: true,
    uiLang: "en",
    themePreset: "winter_frost",
    hiddenHomeSections: [],
    miniMode: "card",
    miniOpacity: 0.96,
    proxyUrl: "",
    connectDeviceName: "",
    connectRelayUrl: "",
    connect: null,
    updateChannel: "stable",
    djSetMode: false,
    djSetVibe: "smooth",
    activePlaylistId: null,
    vimFocusIdx: -1,
    vimPendingG: 0,
    playHistory: null,
    playHistoryQuery: "",
    recentQueues: [],
    listeningStats: null,
    statsRange: "30d",
    smartPlaylists: [],
    editingSmartPlId: null,
    newReleases: null,
    newReleasesLoading: false,
    lyricsSearchHits: null,
    lyricsSearchQuery: "",
    lyricsSearchLoading: false,
    exportTargetId: null,
    dupGroups: [],
    dupPlaylistId: null,
    gameMode: false,
    windowHidden: false,
    dirtyUiWhileHidden: false,
    debugHudOpen: false,
  };

  const isUiSuspended = () => Boolean(state.windowHidden || document.hidden || state.gameMode);

  let activeVList = null;
  let miniBusy = false;
  const prefetchedPlaylists = new Set();
  const playlistCollageCache = new Map();
  const artistPaletteCache = new Map();

  const $ = (id) => document.getElementById(id);
  const tr = (k, fb = "", vars = null) => (window.YtmI18n ? window.YtmI18n.t(k, fb, vars) : fb);
  const viewRoot = $("view-root");
  const contentEl = $("content");

  const isSystemLikedPlaylist = (id, title) => {
    const normId = String(id || "").trim().toUpperCase();
    if (normId === "LM" || normId === "VLLM" || normId === "VL_LM" || normId === "LL") {
      return true;
    }
    const normTitle = String(title || "").trim().toLowerCase();
    return (
      normTitle === "liked music" ||
      normTitle === "вподобана музика" ||
      normTitle === "понравившиеся" ||
      normTitle === "понравившаяся музыка" ||
      normTitle === "liked videos" ||
      normTitle === "liked songs"
    );
  };

  const hashTitleToGradient = (title) => {
    const str = String(title || "Playlist");
    let h = 2166136261;
    for (let i = 0; i < str.length; i++) {
      h ^= str.charCodeAt(i);
      h = Math.imul(h, 16777619);
    }
    const hue1 = Math.abs(h) % 360;
    const hue2 = (hue1 + 42 + (Math.abs(h >> 8) % 38)) % 360;
    return [
      `hsl(${hue1}, 46%, 28%)`,
      `hsl(${hue2}, 52%, 14%)`,
    ];
  };

  const MUSIC_NOTE_SVG = (sz = 26) =>
    `<svg width="${sz}" height="${sz}" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.65" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M9 18V5l12-2v13"/><circle cx="6" cy="18" r="3"/><circle cx="18" cy="16" r="3"/></svg>`;

  const renderGenerativeFallbackHtml = (title, iconSize = 26, collageUrls = null) => {
    if (Array.isArray(collageUrls) && collageUrls.length >= 4) {
      return `<div class="art-collage-2x2">${collageUrls
        .slice(0, 4)
        .map((u) => `<img src="${esc(upgradeArtworkUrl(u, 120))}" loading="lazy" decoding="async" alt="" />`)
        .join("")}</div>`;
    }
    const [c1, c2] = hashTitleToGradient(title);
    return `<div class="art-gen-cover" style="--gen-c1:${c1};--gen-c2:${c2}">${MUSIC_NOTE_SVG(iconSize)}</div>`;
  };

  const rememberPlaylistCollage = (playlistId, tracks) => {
    if (!playlistId || !Array.isArray(tracks) || tracks.length < 4) return;
    const uniq = [];
    const seen = new Set();
    for (const t of tracks) {
      if (t && t.artwork_url && !seen.has(t.artwork_url)) {
        seen.add(t.artwork_url);
        uniq.push(t.artwork_url);
        if (uniq.length === 4) break;
      }
    }
    if (uniq.length === 4) {
      playlistCollageCache.delete(playlistId);
      playlistCollageCache.set(playlistId, uniq);
      while (playlistCollageCache.size > 24) {
        playlistCollageCache.delete(playlistCollageCache.keys().next().value);
      }
    }
  };

  // Razor-sharp HD Android TV artwork sizer (when Data Saver is OFF):
  // - Home / shelf cards & track rows: `=w544-h544-l95-rj` & `sddefault.jpg` (640x480)
  // - Cinema Mode / Hero active covers (`size >= 440` -> `px = 800`): `=w800-h800-l95-rj` & `maxresdefault.jpg` (1280x720)
  // Automatic global `onerror` fallback (`maxresdefault -> sddefault -> hqdefault`) guarantees zero broken covers.
  const tvArtUrl = (url, px = 544) => {
    if (!url || typeof url !== "string") return "";
    let u = url.trim();
    if (!u) return "";
    if (u.startsWith("//")) u = `https:${u}`;
    const eff = state.dataSaver ? Math.min(px, 160) : px;
    if (/(?:googleusercontent\.com|yt3\.ggpht\.com|lh3\.ggpht\.com)\//i.test(u)) {
      const qIdx = u.search(/[?#]/);
      const baseUrl = qIdx >= 0 ? u.slice(0, qIdx) : u;
      const suffix = qIdx >= 0 ? u.slice(qIdx) : "";
      const slashIdx = baseUrl.lastIndexOf("/");
      if (slashIdx >= 0) {
        const tail = baseUrl.slice(slashIdx + 1);
        const eqIdx = tail.indexOf("=");
        if (eqIdx >= 0 && /^[wsh]\d+/i.test(tail.slice(eqIdx + 1))) {
          return `${baseUrl.slice(0, slashIdx + 1 + eqIdx)}=w${eff}-h${eff}-l95-rj${suffix}`;
        }
        if (eqIdx >= 0) {
          return `${baseUrl.slice(0, slashIdx + 1 + eqIdx)}=w${eff}-h${eff}-l95-rj${suffix}`;
        }
        if (tail.length > 0) {
          return `${baseUrl}=w${eff}-h${eff}-l95-rj${suffix}`;
        }
      }
      return u;
    }
    const ytMatch = u.match(/(?:ytimg\.com\/(?:vi|vi_webp)|youtube\.com\/vi)\/([^/?#]+)\/([^/?#]+)/i);
    if (ytMatch) {
      const vid = ytMatch[1];
      const file = ytMatch[2].toLowerCase();
      if (/^(?:default|mqdefault|hqdefault|sddefault|hq720|maxresdefault)\.(?:jpg|webp)$/.test(file)) {
        if (state.dataSaver) {
          return `https://i.ytimg.com/vi/${vid}/hqdefault.jpg`;
        }
        if (eff >= 600) {
          return `https://i.ytimg.com/vi/${vid}/maxresdefault.jpg`;
        }
        return `https://i.ytimg.com/vi/${vid}/sddefault.jpg`;
      }
    }
    return u;
  };

  // Unified right-sized artwork upgrader (caps strictly to 160px when Data Saver is ON!):
  // Desktop: 160px for 40px rows / sidebar pins / dropdown / bottom bar, 256px for cards, 640px ONLY for Hero / Now Playing.
  // Android TV (`window.__ytmIsTv`): razor-sharp `=w544-h544-l95-rj` & `sddefault.jpg` on cards/rows,
  // and `=w800-h800-l95-rj` & `maxresdefault.jpg` for the single active Cinema / Hero cover (`size >= 440`).
  const upgradeArtworkUrl = (url, size = 160, exactTvSize = false) => {
    if (!url || typeof url !== "string") return "";
    let u = url.trim();
    if (!u) return "";
    const isTv = Boolean(window.__ytmIsTv);
    if (isTv) {
      const tvPx = exactTvSize ? Math.min(size, 800) : size >= 440 ? 800 : 544;
      return tvArtUrl(u, tvPx);
    }
    const effectiveSize = state.dataSaver ? Math.min(size, 160) : size;
    if (u.startsWith("//")) u = `https:${u}`;
    if (/(?:googleusercontent\.com|yt3\.ggpht\.com|lh3\.ggpht\.com)\//i.test(u)) {
      const slashIdx = u.lastIndexOf("/");
      if (slashIdx >= 0) {
        const tail = u.slice(slashIdx + 1);
        const eqIdx = tail.lastIndexOf("=");
        if (eqIdx >= 0 && /^[wsh]\d+/i.test(tail.slice(eqIdx + 1))) {
          return `${u.slice(0, slashIdx + 1 + eqIdx)}=w${effectiveSize}-h${effectiveSize}-l90-rj`;
        }
      }
      return u;
    }
    const ytMatch = u.match(/(?:ytimg\.com\/(?:vi|vi_webp)|youtube\.com\/vi)\/([^/?#]+)\/([^/?#]+)/i);
    if (ytMatch) {
      const vid = ytMatch[1];
      const file = ytMatch[2].toLowerCase();
      if (/^(?:default|mqdefault|hqdefault|sddefault|hq720|maxresdefault)\.(?:jpg|webp)$/.test(file)) {
        if (state.dataSaver) {
          return `https://i.ytimg.com/vi/${vid}/hqdefault.jpg`;
        }
        return `https://i.ytimg.com/vi/${vid}/maxresdefault.jpg`;
      }
    }
    return u;
  };

  // Shared Adaptive 16:9 / 4:3 Video Cover Framing (zero horizontal crop, soft contained blur backdrop)
  const resolveAdaptiveFrame = (img) => {
    if (!img || img.tagName !== "IMG") return null;
    if (img.id === "pb-art") return $("pb-open-np");
    if (img.id === "np-art") return $("np-art-frame");
    if (img.id === "cin-art") return $("cin-art-frame");
    if (img.classList.contains("hero-art")) return img.closest(".hero-art-wrap:not(.round)");
    return null;
  };

  const applySmartArtFraming = (imgEl, frameEl) => {
    if (!imgEl || !frameEl) return;
    const src = imgEl.currentSrc || imgEl.getAttribute("src") || "";
    const w = imgEl.naturalWidth || 0;
    const h = imgEl.naturalHeight || 0;
    if (!src || !w || !h) {
      frameEl.classList.remove("art-wide-mode");
      frameEl.style.removeProperty("--art-bg-url");
      imgEl.classList.remove("yt-letterbox-wide");
      return;
    }
    const ratio = w / Math.max(1, h);
    const isYt43 = /ytimg\.com\/vi\/[^/]+\/(?:sddefault|hqdefault|0)\.jpg/i.test(src);
    if (ratio >= 1.18 || isYt43) {
      const safeSrc = src.replace(/\\/g, "\\\\").replace(/"/g, '\\"');
      frameEl.style.setProperty("--art-bg-url", `url("${safeSrc}")`);
      frameEl.classList.add("art-wide-mode");
      imgEl.classList.remove("yt-letterbox-crop");
      imgEl.classList.toggle("yt-letterbox-wide", isYt43);
    } else {
      frameEl.classList.remove("art-wide-mode");
      frameEl.style.removeProperty("--art-bg-url");
      imgEl.classList.remove("yt-letterbox-wide");
    }
  };

  // Global automatic fallback chain: maxresdefault.jpg -> sddefault.jpg -> hqdefault.jpg
  // Plus zero broken-image icons: failed playlist/collection covers automatically switch to a
  // crisp deterministic generative frosted gradient or 2x2 collage!
  const cascadeYtThumb = (img) => {
    if (!img || img.tagName !== "IMG") return;
    const src = img.getAttribute("src") || "";
    const adaptive = Boolean(resolveAdaptiveFrame(img));
    if (src.includes("/maxresdefault.jpg") && img.dataset.fbFailedSrc !== src) {
      img.dataset.fbFailedSrc = src;
      if (!adaptive || window.__ytmIsTv) img.classList.add("yt-letterbox-crop");
      img.src = src.replace("/maxresdefault.jpg", "/sddefault.jpg");
      return;
    }
    if (src.includes("/sddefault.jpg") && img.dataset.fbFailedSrc !== src) {
      img.dataset.fbFailedSrc = src;
      if (!adaptive || window.__ytmIsTv) img.classList.add("yt-letterbox-crop");
      img.src = src.replace("/sddefault.jpg", "/hqdefault.jpg");
      return;
    }
    if (img.dataset.genTitle !== undefined) {
      img.classList.add("hidden");
      const wrap = img.parentElement;
      if (wrap && !wrap.querySelector(".art-gen-cover, .art-collage-2x2")) {
        const iconSize = Number(img.dataset.genIcon) || 26;
        const pid = img.dataset.genPlId || "";
        const collage = pid ? playlistCollageCache.get(pid) : null;
        wrap.insertAdjacentHTML("beforeend", renderGenerativeFallbackHtml(img.dataset.genTitle, iconSize, collage));
      }
    }
  };
  document.addEventListener("error", (e) => cascadeYtThumb(e.target), true);
  document.addEventListener(
    "load",
    (e) => {
      const img = e.target;
      if (!img || img.tagName !== "IMG") return;
      const src = img.getAttribute("src") || "";
      if ((src.includes("/maxresdefault.jpg") || src.includes("/sddefault.jpg")) && img.naturalWidth <= 120) {
        cascadeYtThumb(img);
        return;
      }
      if (window.__ytmIsTv) {
        const isYt43 = /ytimg\.com\/vi\/[^/]+\/(?:sddefault|hqdefault|0)\.jpg/i.test(src);
        img.classList.toggle("yt-letterbox-crop", isYt43);
      }
      const frame = resolveAdaptiveFrame(img);
      if (frame) applySmartArtFraming(img, frame);
    },
    true
  );

  // Detect Android TV / Android Phone / Linux WebKitGTK cleanly so each platform gets its native UX.
  const isAndroidTv = _earlyIsTv;
  const isAndroidPhone = _earlyIsPhone;
  window.__ytmIsAndroid = isAndroidPlatform;
  window.__ytmIsTv = isAndroidTv;
  window.__ytmIsMobile = isAndroidPhone;
  const isLinuxPlatform =
    (/linux/i.test(navigator.platform || "") || /linux/i.test(navigator.userAgent || "")) &&
    !isAndroidPlatform;
  if (isLinuxPlatform) {
    document.body.classList.add("platform-linux");
  }
  if (isAndroidTv) {
    document.body.classList.add("platform-tv");
  } else if (isAndroidPhone) {
    document.body.classList.add("platform-mobile");
    const applyMobileSafeInsets = (insets) => {
      if (!insets || typeof insets !== "object") return;
      const rootStyle = document.documentElement.style;
      const top = Math.max(0, Number(insets.top) || 0);
      const bottom = Math.max(0, Number(insets.bottom) || 0);
      const left = Math.max(0, Number(insets.left) || 0);
      const right = Math.max(0, Number(insets.right) || 0);
      rootStyle.setProperty("--mob-safe-top", `${top}px`);
      rootStyle.setProperty("--mob-safe-bottom", `${bottom}px`);
      rootStyle.setProperty("--mob-safe-left", `${left}px`);
      rootStyle.setProperty("--mob-safe-right", `${right}px`);
    };
    window.__ytmOnSafeInsets = applyMobileSafeInsets;
    try {
      if (window.YtmAndroidPlatform && typeof window.YtmAndroidPlatform.getSafeInsetsJson === "function") {
        applyMobileSafeInsets(JSON.parse(window.YtmAndroidPlatform.getSafeInsetsJson()));
      }
    } catch (_) {}
  }

  // Register Android in-app Google Sign-In bridge for BOTH Android TV and Android Phone!
  if (isAndroidPlatform) {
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
  }

  // On Android TV & Linux, `WinterVibe.init` and `AuroraBg.init` automatically run in pure-GPU CSS
  // compositor mode (`linux-flake` & `linux-aurora`: 0 ms JS CPU, 0 2D <canvas> blits, <15 KB RAM!),
  // so Snowflakes and Living Aurora stay silky 60 FPS ON by default!
  const winterEngine = window.WinterVibe
    ? window.WinterVibe.init("winter-canvas", {
        count: isAndroidTv ? 24 : isLinuxPlatform ? 36 : 40,
        minRadius: 0.95,
        maxRadius: 3.5,
        maxAlpha: 0.34,
        speedScale: 0.92,
        driveMotes: !isAndroidTv,
        enabled: true,
      })
    : { setEnabled() {}, setThemePreset() {}, setOledBlack() {}, setDriveMode() {}, setGameMode() {}, setHidden() {}, setBatterySaver() {} };

  const auroraEngine = window.AuroraBg
    ? window.AuroraBg.init("aurora-canvas")
    : {
        setPalette() {},
        setPlaying() {},
        setBpm() {},
        setEnabled() {},
        setVisible() {},
        setOledBlack() {},
        setGameMode() {},
        setHidden() {},
        setBatterySaver() {},
        attachTo() {},
      };

  // Attach the single Aurora layer directly above the persistent ambient base layer of whichever
  // full-bleed surface is active (Now Playing or Fullscreen Cinema) so toggling has ZERO flash!
  const syncAuroraVisibility = () => {
    if (isAndroidTv) {
      if (state.cinemaOpen) {
        auroraEngine.attachTo($("cinema-view"), $("tv-cin-mesh") || $("cinema-base"));
      }
      auroraEngine.setVisible(Boolean(state.cinemaOpen));
      rawInvoke("set_android_fast_progress", { active: Boolean(state.cinemaOpen) }).catch(() => {});
      return;
    }
    if (state.cinemaOpen) {
      auroraEngine.attachTo($("cinema-view"), $("cinema-base"));
    } else {
      auroraEngine.attachTo($("now-playing-view"), $("np-ambient"));
    }
    auroraEngine.setVisible(state.npOpen || state.cinemaOpen);
  };

  // Startup Splash Screen lifecycle: hold briefly (~700ms total), fade smoothly, then remove() from DOM -> 0 KB!
  let splashDismissed = false;
  const dismissStartupSplash = () => {
    if (splashDismissed) return;
    splashDismissed = true;
    const el = $("startup-splash");
    if (!el) return;
    const elapsed = performance.now() - splashStartMs;
    const holdMs = Math.max(0, 700 - elapsed);
    setTimeout(() => {
      el.classList.add("splash-exit");
      setTimeout(() => {
        if (el.parentNode) el.remove();
      }, 300);
    }, holdMs);
  };
  setTimeout(dismissStartupSplash, 2200);

  const esc = (s) =>
    String(s ?? "")
      .replace(/&/g, "&amp;")
      .replace(/</g, "&lt;")
      .replace(/>/g, "&gt;")
      .replace(/"/g, "&quot;");

  const fmtTime = (secs) => {
    if (!Number.isFinite(secs) || secs < 0) return "0:00";
    const s = Math.floor(secs);
    const m = Math.floor(s / 60);
    const r = s % 60;
    return `${m}:${r < 10 ? "0" : ""}${r}`;
  };

  let toastTimer = null;
  const showToast = (msg, durationMs = 2800) => {
    const t = $("toast");
    t.textContent = msg;
    t.classList.add("show");
    clearTimeout(toastTimer);
    toastTimer = setTimeout(() => t.classList.remove("show"), Math.max(1500, Number(durationMs) || 2800));
  };

  // Canonical `title::artist` key for UI playing-row matching across Studio Audio <-> Music Video
  // upgrades (`ё -> е`, `ґ -> г`, stripped brackets/apostrophes).
  const canonTrackKeyJs = (title, artist) => {
    const norm = (s) =>
      String(s || "")
        .replace(/\([^)]*\)|\[[^\]]*\]/g, " ")
        .toLowerCase()
        .replace(/[ёє]/g, "е")
        .replace(/ґ/g, "г")
        .replace(/['’‘`ʼьъ]/g, "")
        .replace(/[^\p{L}\p{N}]+/gu, " ")
        .trim();
    return `${norm(title)}::${norm(artist)}`;
  };

  const trackMatchesPlaying = (t, cur) => {
    if (!t || !cur) return false;
    if (t.id && cur.id && t.id === cur.id) return true;
    const ca = canonTrackKeyJs(t.title, t.artist);
    const cb = canonTrackKeyJs(cur.title, cur.artist);
    return ca.length > 4 && ca === cb;
  };

  const syncVisiblePlayingRows = (track = null) => {
    const root = $("view-root");
    if (!root) return;
    const cur = track || (state.player && state.player.current_track) || null;
    const curId = cur && cur.id ? cur.id : null;
    const curCanon = cur ? canonTrackKeyJs(cur.title, cur.artist) : "";
    root
      .querySelectorAll(".qp-row.playing, .track-row.playing, .lyric-hit-row.playing")
      .forEach((el) => el.classList.remove("playing"));
    if (!curId) return;
    root
      .querySelectorAll(".qp-row[data-track-id], .track-row[data-track-id], .lyric-hit-row[data-track-id]")
      .forEach((el) => {
        if (
          el.dataset.trackId === curId ||
          (curCanon.length > 4 && el.dataset.trackCanon === curCanon)
        ) {
          el.classList.add("playing");
        }
      });
  };

  const isRoomGuestLocked = () =>
    Boolean(window.__ytmIsRoomGuestLocked && window.__ytmIsRoomGuestLocked());

  const guardGuestPlayback = () => {
    if (!isRoomGuestLocked()) return false;
    showToast(tr("room_host_controls", "Host controls playback in this room"));
    return true;
  };

  let volToastTimer = null;
  const showVolToast = (vol01, muted = false) => {
    const el = $("pb-vol-toast");
    el.textContent = muted ? "Muted" : `${Math.round(vol01 * 100)}%`;
    el.classList.add("show");
    clearTimeout(volToastTimer);
    volToastTimer = setTimeout(() => el.classList.remove("show"), 1150);
  };

  const applyVolumeStep = (delta) => {
    const base =
      state.player && !state.player.muted
        ? state.player.volume
        : parseFloat($("pb-volume").value || "0.85");
    const next = Math.max(0, Math.min(1, Math.round((base + delta) * 20) / 20));
    $("pb-volume").value = String(next);
    const cinVol = $("cin-volume");
    if (cinVol) cinVol.value = String(next);
    if (state.player) {
      state.player.volume = next;
      state.player.muted = false;
    }
    showVolToast(next, false);
    invoke("set_volume", { volume: next }).catch(() => {});
  };

  // ── Titlebar Window Controls, 4px Drag Threshold & Reliable Double-Click Maximize ──
  $("top-resize").addEventListener("mousedown", (e) => {
    if (e.button === 0 && tauri.window && tauri.window.getCurrentWindow) {
      tauri.window.getCurrentWindow().startResizeDragging("North").catch(() => {});
    }
  });

  const titlebarEl = $("titlebar");
  const TITLEBAR_INTERACTIVE_SELECTOR =
    "button, input, a, .search-wrap, .suggestions, .popover, .popover-anchor";
  let titlebarDrag = { pending: false, startX: 0, startY: 0 };

  const cancelPendingTitlebarDrag = () => {
    titlebarDrag.pending = false;
  };

  if (titlebarEl) {
    // 4px drag threshold prevents the first click from entering Win32's modal drag loop
    // and swallowing the second click needed for double-click maximize/restore!
    titlebarEl.addEventListener("mousedown", (e) => {
      if (e.button !== 0 || e.detail !== 1) {
        cancelPendingTitlebarDrag();
        return;
      }
      if (e.target.closest(TITLEBAR_INTERACTIVE_SELECTOR)) return;
      titlebarDrag = { pending: true, startX: e.screenX, startY: e.screenY };
    });

    titlebarEl.addEventListener("dblclick", (e) => {
      cancelPendingTitlebarDrag();
      if (e.target.closest(TITLEBAR_INTERACTIVE_SELECTOR)) return;
      e.preventDefault();
      invoke("win_toggle_maximize").catch(() => {});
    });
  }

  window.addEventListener("mousemove", (e) => {
    if (!titlebarDrag.pending) return;
    if ((e.buttons & 1) === 0) {
      cancelPendingTitlebarDrag();
      return;
    }
    const dx = e.screenX - titlebarDrag.startX;
    const dy = e.screenY - titlebarDrag.startY;
    if (dx * dx + dy * dy >= 16) {
      cancelPendingTitlebarDrag();
      invoke("win_start_dragging").catch(() => {});
    }
  });
  window.addEventListener("mouseup", cancelPendingTitlebarDrag);
  window.addEventListener("blur", cancelPendingTitlebarDrag);

  $("btn-win-min").addEventListener("click", () => invoke("win_minimize"));
  $("btn-win-max").addEventListener("click", () => invoke("win_toggle_maximize"));
  $("btn-win-close").addEventListener("click", () => invoke("win_close"));
  $("btn-sidebar").addEventListener("click", () => $("sidebar").classList.toggle("collapsed"));
  $("btn-brand").addEventListener("click", () => navigate("home"));

  $("btn-mini").addEventListener("click", async () => {
    if (miniBusy) return;
    miniBusy = true;
    try {
      await invoke("enter_mini_player");
    } catch (err) {
      showToast(`Mini-Player error: ${err}`);
    } finally {
      setTimeout(() => {
        miniBusy = false;
      }, 260);
    }
  });

  const setMaxIcon = (isMax) => {
    $("icon-win-max").classList.toggle("hidden", isMax);
    $("icon-win-restore").classList.toggle("hidden", !isMax);
    $("btn-win-max").title = isMax ? "Restore" : "Maximize";
  };

  // ── Winter Vibe & Subtle Perspective Night-Drive Particles (Zero Emojis) ─────
  let lastTrackNavDir = 1;

  const syncDriveParticles = () => {
    if (!winterEngine || !winterEngine.setDriveMode) return;
    const isPlaying = Boolean(state.player && state.player.is_playing && !state.player.is_buffering);
    const visualOn = state.winterEnabled || state.animatedBg;
    const inImmersive = (state.npOpen || state.cinemaOpen) && !state.oledBlack && visualOn;
    const centered =
      (state.cinemaOpen && (!state.cinemaLyricsVisible || state.lyricsAvailable === "no")) ||
      (state.npOpen && !state.cinemaOpen && state.npTab === "lyrics" && state.lyricsAvailable === "no");
    winterEngine.setDriveMode(inImmersive && isPlaying, centered ? 0.50 : 0.30);
  };

  const applyWinterUi = (enabled) => {
    state.winterEnabled = Boolean(enabled);
    winterEngine.setEnabled(state.winterEnabled);
    syncDriveParticles();
    $("btn-winter").classList.toggle("active", state.winterEnabled);
    $("btn-winter").setAttribute("aria-pressed", String(state.winterEnabled));
    $("opt-winter-vibe").checked = state.winterEnabled;
  };

  const toggleWinterVibe = (nextVal) => {
    const target = typeof nextVal === "boolean" ? nextVal : !state.winterEnabled;
    applyWinterUi(target);
    invoke("set_winter_vibe", { enabled: target }).catch(() => {});
  };

  $("btn-winter").addEventListener("click", () => toggleWinterVibe());
  $("opt-winter-vibe").addEventListener("change", (e) => toggleWinterVibe(e.target.checked));

  // ── Animated Song Background, Pure OLED Black & Playback Speed Controls ─────
  const applyAnimatedBgUi = (enabled) => {
    state.animatedBg = Boolean(enabled);
    document.body.classList.toggle("aurora-enabled", state.animatedBg);
    auroraEngine.setEnabled(state.animatedBg);
    const tbBtn = $("btn-aurora");
    if (tbBtn) {
      tbBtn.classList.toggle("active", state.animatedBg);
      tbBtn.setAttribute("aria-pressed", String(state.animatedBg));
    }
    const cinBtn = $("cin-toggle-aurora");
    if (cinBtn) {
      cinBtn.classList.toggle("active", state.animatedBg);
      cinBtn.setAttribute("aria-pressed", String(state.animatedBg));
    }
    const chk = $("opt-animated-bg");
    if (chk) chk.checked = state.animatedBg;
    syncDriveParticles();
  };

  const toggleAnimatedBg = (nextVal) => {
    const target = typeof nextVal === "boolean" ? nextVal : !state.animatedBg;
    applyAnimatedBgUi(target);
    invoke("set_animated_bg", { enabled: target }).catch(() => {});
  };

  $("btn-aurora").addEventListener("click", () => toggleAnimatedBg());
  const applyLyricsOffsetMsUi = (ms) => {
    const clamped = Math.max(-1000, Math.min(1000, Math.round(Number(ms) || 0)));
    state.lyricsOffsetMs = clamped;
    const slider = $("opt-lyrics-offset-ms");
    const valEl = $("lyrics-offset-ms-val");
    if (slider) slider.value = String(clamped);
    if (valEl) valEl.textContent = clamped === 0 ? "0 ms" : `${clamped > 0 ? "+" : ""}${clamped} ms`;
    if (typeof resetMonotonicLyricClock === "function") resetMonotonicLyricClock();
    if (typeof isLyricsUiVisible === "function" && isLyricsUiVisible()) {
      lastActiveLyricIdx = -1;
      syncActiveLyricLine(true);
    }
  };

  if ($("opt-lyrics-offset-ms")) {
    let offsetCommitTimer = 0;
    $("opt-lyrics-offset-ms").addEventListener("input", (e) => {
      const ms = Math.max(-1000, Math.min(1000, Math.round(Number(e.target.value) || 0)));
      applyLyricsOffsetMsUi(ms);
      clearTimeout(offsetCommitTimer);
      offsetCommitTimer = setTimeout(() => {
        if (state.settings) state.settings.lyrics_offset_ms = ms;
        invoke("set_lyrics_offset_ms", { offsetMs: ms }).catch(() => {});
      }, 120);
    });
  }

  $("opt-animated-bg").addEventListener("change", (e) => toggleAnimatedBg(e.target.checked));

  const applyOledBlackUi = (enabled) => {
    state.oledBlack = Boolean(enabled);
    document.body.classList.toggle("oled-black", state.oledBlack);
    auroraEngine.setOledBlack(state.oledBlack);
    if (winterEngine && winterEngine.setOledBlack) winterEngine.setOledBlack(state.oledBlack);
    const chk = $("opt-oled-black");
    if (chk) chk.checked = state.oledBlack;
    syncDriveParticles();
    if (window.__ytmStage3SyncSurface) window.__ytmStage3SyncSurface();
  };

  const toggleOledBlack = (nextVal) => {
    const target = typeof nextVal === "boolean" ? nextVal : !state.oledBlack;
    applyOledBlackUi(target);
    invoke("set_oled_black", { enabled: target }).catch(() => {});
  };

  $("opt-oled-black").addEventListener("change", (e) => toggleOledBlack(e.target.checked));

  const PLAYBACK_RATES = [0.75, 1.0, 1.25, 1.5];
  const sanitizeRate = (rate) => {
    const n = Number(rate);
    if (!Number.isFinite(n)) return 1.0;
    let best = 1.0;
    let diff = Infinity;
    for (const r of PLAYBACK_RATES) {
      const d = Math.abs(n - r);
      if (d < diff) {
        diff = d;
        best = r;
      }
    }
    return best;
  };
  const formatSpeed = (rate) => `${rate === 1 ? "1" : String(rate)}x`;

  const applyPlaybackRateUi = (rate) => {
    const r = sanitizeRate(rate);
    state.playbackRate = r;
    const label = formatSpeed(r);
    const valEl = $("speed-status-val");
    if (valEl) valEl.textContent = label;
    document.querySelectorAll("#speed-group .speed-pill").forEach((btn) => {
      btn.classList.toggle("active", Math.abs(parseFloat(btn.dataset.rate) - r) < 0.01);
    });
    const isModified = Math.abs(r - 1.0) >= 0.01;
    const pbPill = $("pb-speed-pill");
    if (pbPill) {
      pbPill.textContent = label;
      pbPill.classList.toggle("hidden", !isModified);
    }
    const cinBtn = $("cin-speed");
    if (cinBtn) {
      cinBtn.textContent = label;
      cinBtn.classList.toggle("modified", isModified);
    }
  };

  const setPlaybackRate = async (rate) => {
    if (guardGuestPlayback()) return;
    const target = sanitizeRate(rate);
    applyPlaybackRateUi(target);
    try {
      const saved = await invoke("set_playback_rate", { rate: target });
      applyPlaybackRateUi(saved);
      showToast(`Playback speed: ${formatSpeed(saved)}`);
    } catch (err) {
      showToast(`Playback speed error: ${err}`);
    }
  };

  const speedGroup = $("speed-group");
  if (speedGroup) {
    speedGroup.addEventListener("click", (e) => {
      const btn = e.target.closest(".speed-pill[data-rate]");
      if (!btn) return;
      setPlaybackRate(parseFloat(btn.dataset.rate));
    });
  }

  // ── Popovers, Context Menus & Modals Lifecycle ───────────────────────────────
  const closeContextMenu = () => {
    const m = $("ctx-menu");
    m.classList.remove("open");
    m.setAttribute("aria-hidden", "true");
    state.ctxTrack = null;
  };

  const closePlaylistContextMenu = () => {
    const m = $("pl-ctx-menu");
    m.classList.remove("open");
    m.setAttribute("aria-hidden", "true");
    state.ctxPlaylist = null;
  };

  const closeAddToPlaylistPopover = () => {
    const p = $("add-to-pl-popover");
    p.classList.remove("open");
    p.setAttribute("aria-hidden", "true");
    state.atpTrack = null;
  };

  const closeExportPopover = () => {
    const p = $("export-popover");
    if (p) {
      p.classList.remove("open");
      p.setAttribute("aria-hidden", "true");
    }
    state.exportTargetId = null;
  };

  const closeModals = () => {
    const bd = $("modal-backdrop");
    bd.classList.remove("open");
    bd.setAttribute("aria-hidden", "true");
    $("create-pl-modal").classList.add("hidden");
    $("rename-pl-modal").classList.add("hidden");
    $("delete-pl-modal").classList.add("hidden");
    if ($("local-search-modal")) $("local-search-modal").classList.add("hidden");
    if ($("smart-pl-modal")) $("smart-pl-modal").classList.add("hidden");
    if ($("duplicates-modal")) $("duplicates-modal").classList.add("hidden");
    if ($("room-modal")) $("room-modal").classList.add("hidden");
    if ($("import-lrc-modal")) $("import-lrc-modal").classList.add("hidden");
    state.modalPendingTrack = null;
    state.modalTargetPl = null;
    state.editingSmartPlId = null;
  };

  let accountSwapOpen = false;
  const setAccountSwapOpen = (open) => {
    accountSwapOpen = Boolean(open);
    const panel = $("account-swap-panel");
    const btn = $("btn-swap-account");
    if (panel) panel.classList.toggle("hidden", !accountSwapOpen);
    if (btn) btn.setAttribute("aria-expanded", String(accountSwapOpen));
  };

  const closePopovers = () => {
    $("transitions-popover").classList.remove("open");
    $("account-popover").classList.remove("open");
    const cPop = $("connect-popover");
    if (cPop) {
      cPop.classList.remove("open");
      cPop.setAttribute("aria-hidden", "true");
    }
    const cBtn = $("pb-connect-btn");
    if (cBtn) {
      cBtn.classList.remove("open");
      cBtn.setAttribute("aria-expanded", "false");
    }
    if (isAndroidTv) document.body.classList.remove("tv-modal-open");
    setAccountSwapOpen(false);
    $("search-suggestions").classList.remove("open");
    dropdownIdx = -1;
    closeContextMenu();
    closePlaylistContextMenu();
    closeAddToPlaylistPopover();
    closeExportPopover();
    const rq = $("rq-popover");
    if (rq) rq.classList.add("hidden");
  };

  $("btn-transitions").addEventListener("click", (e) => {
    e.stopPropagation();
    const pop = $("transitions-popover");
    const wasOpen = pop.classList.contains("open");
    closePopovers();
    if (!wasOpen) {
      pop.classList.add("open");
      if (isAndroidTv) document.body.classList.add("tv-modal-open");
      refreshMemoryStats();
      refreshCacheStats();
      refreshDiscordStatus();
    }
  });

  document.addEventListener("click", (e) => {
    if (
      !e.target.closest(".popover-anchor") &&
      !e.target.closest("#tv-topbar") &&
      !e.target.closest("#tv-cin-automix") &&
      !e.target.closest("#tv-cin-connect") &&
      !e.target.closest("#pb-connect-btn") &&
      !e.target.closest("#cin-connect-btn") &&
      !e.target.closest("#connect-popover") &&
      !e.target.closest("#search-wrap") &&
      !e.target.closest("#ctx-menu") &&
      !e.target.closest("#pl-ctx-menu") &&
      !e.target.closest("#add-to-pl-popover") &&
      !e.target.closest("#export-popover") &&
      !e.target.closest("#btn-detail-export") &&
      !e.target.closest("#btn-lib-export-liked") &&
      !e.target.closest(".rq-wrap")
    ) {
      closePopovers();
    }
  });

  // ── Camelot Color-Coded Key & BPM Pills + Full 24-Key Harmonic Info (EN / UA) ──
  const CAMELOT_INFO = {
    "1A": { en: "Ab Minor", uk: "Ля-бемоль мінор" },
    "2A": { en: "Eb Minor", uk: "Мі-бемоль мінор" },
    "3A": { en: "Bb Minor", uk: "Сі-бемоль мінор" },
    "4A": { en: "F Minor", uk: "Фа мінор" },
    "5A": { en: "C Minor", uk: "До мінор" },
    "6A": { en: "G Minor", uk: "Соль мінор" },
    "7A": { en: "D Minor", uk: "Ре мінор" },
    "8A": { en: "A Minor", uk: "Ля мінор" },
    "9A": { en: "E Minor", uk: "Мі мінор" },
    "10A": { en: "B Minor", uk: "Сі мінор" },
    "11A": { en: "F# Minor", uk: "Фа-дієз мінор" },
    "12A": { en: "C# Minor", uk: "До-дієз мінор" },
    "1B": { en: "B Major", uk: "Сі мажор" },
    "2B": { en: "F# Major", uk: "Фа-дієз мажор" },
    "3B": { en: "Db Major", uk: "Ре-бемоль мажор" },
    "4B": { en: "Ab Major", uk: "Ля-бемоль мажор" },
    "5B": { en: "Eb Major", uk: "Мі-бемоль мажор" },
    "6B": { en: "Bb Major", uk: "Сі-бемоль мажор" },
    "7B": { en: "F Major", uk: "Фа мажор" },
    "8B": { en: "C Major", uk: "До мажор" },
    "9B": { en: "G Major", uk: "Соль мажор" },
    "10B": { en: "D Major", uk: "Ре мажор" },
    "11B": { en: "A Major", uk: "Ля мажор" },
    "12B": { en: "E Major", uk: "Мі мажор" },
  };

  const formatCamelotTooltip = (rawKey) => {
    const k = String(rawKey || "").trim().toUpperCase();
    const info = CAMELOT_INFO[k];
    const m = /^(\d{1,2})([AB])$/.exec(k);
    if (!info || !m) return k;
    const n = Number(m[1]);
    const letter = m[2];
    const prev = ((n + 10) % 12) + 1;
    const next = (n % 12) + 1;
    const rel = letter === "A" ? "B" : "A";
    const compat = `${prev}${letter}, ${n}${letter}, ${next}${letter}, ${n}${rel}`;
    const keyName = state.uiLang === "uk" ? info.uk : info.en;
    const mixes = tr("camelot_mixes", "Mixes smoothly with {keys}", { keys: compat });
    return `${k} · ${keyName} — ${mixes}`;
  };

  const camelotColorClass = (key) => {
    if (!key) return "cam-teal";
    const num = parseInt(String(key), 10);
    if (!Number.isFinite(num)) return "cam-teal";
    if (num >= 10) return "cam-teal"; // 10A-12B (e.g. 12A crisp teal!)
    if (num >= 7) return "cam-sky"; // 7A-9B
    if (num >= 4) return "cam-violet"; // 4A-6B
    return "cam-amber"; // 1A-3B
  };

  const renderBpmKeyPills = (bpm, key, compact = false) => {
    let out = "";
    const nBpm = Number(bpm);
    if (Number.isFinite(nBpm) && nBpm >= 45) {
      out += `<span class="bpm-pill${compact ? " compact" : ""}" title="${Math.round(nBpm)} BPM">${Math.round(nBpm)} bpm</span>`;
    }
    if (key && typeof key === "string") {
      out += `<span class="camelot-pill ${camelotColorClass(key)}${compact ? " compact" : ""}" title="${esc(formatCamelotTooltip(key))}">${esc(key)}</span>`;
    }
    return out;
  };

  const formatBytes = (bytes) => {
    const b = Math.max(0, Number(bytes) || 0);
    if (b >= 1024 * 1024 * 1024) return `${(b / (1024 * 1024 * 1024)).toFixed(2)} GB`;
    if (b >= 1024 * 1024) return `${(b / (1024 * 1024)).toFixed(1)} MB`;
    if (b >= 1024) return `${(b / 1024).toFixed(0)} KB`;
    return `${b} B`;
  };

  const applyLoudnessNormUi = (enabled, normDb = null) => {
    state.loudnessNorm = Boolean(enabled);
    const chk = $("opt-loudness-norm");
    if (chk) chk.checked = state.loudnessNorm;
    const btn = $("pb-norm-btn");
    const lbl = $("pb-norm-label");
    const sub = $("opt-norm-sub");
    const hasDb = state.loudnessNorm && typeof normDb === "number" && Number.isFinite(normDb);
    const dbStr = hasDb ? `${normDb > 0 ? "+" : ""}${normDb.toFixed(1)} dB` : "";
    if (btn) {
      btn.classList.toggle("active", state.loudnessNorm);
      btn.setAttribute("aria-pressed", String(state.loudnessNorm));
      btn.title = state.loudnessNorm
        ? `Loudness Normalization ON${dbStr ? ` (${dbStr})` : " (-14 LUFS)"}`
        : "Loudness Normalization OFF";
    }
    if (lbl) {
      lbl.textContent = state.loudnessNorm ? (dbStr ? `Norm ${dbStr}` : "Norm") : "Norm Off";
    }
    if (sub) {
      sub.textContent = state.loudnessNorm
        ? dbStr
          ? `Active · -14 LUFS (${dbStr})`
          : "Active · Target -14 LUFS"
        : "Off · Native master loudness";
    }
  };

  const toggleLoudnessNorm = async (nextVal) => {
    const target = typeof nextVal === "boolean" ? nextVal : !state.loudnessNorm;
    const curDb = state.player ? state.player.norm_gain_db : null;
    applyLoudnessNormUi(target, target ? curDb : null);
    try {
      const applied = await invoke("set_loudness_normalization", { enabled: target });
      if (state.settings) state.settings.loudness_normalization = applied;
      applyLoudnessNormUi(applied, applied && state.player ? state.player.norm_gain_db : null);
      showToast(applied ? "Loudness Normalization ON (-14 LUFS)" : "Loudness Normalization OFF");
    } catch (err) {
      showToast(`Normalization error: ${err}`);
    }
  };

  const applyAudioPrefsUi = (s) => {
    if (!s) return;
    state.dataSaver = Boolean(s.data_saver);
    state.audioQualityPreset = s.audio_quality_preset || (state.dataSaver ? "data_saver" : "high");
    state.audioCodecPref = s.audio_codec_pref || "auto";
    state.cacheLimitGb = Number(s.cache_limit_gb) || 2;

    const dsChk = $("opt-data-saver");
    if (dsChk) dsChk.checked = state.dataSaver;

    const qLabels = { high: "High", balanced: "Balanced", data_saver: "Data Saver" };
    const qVal = $("quality-preset-val");
    if (qVal) qVal.textContent = qLabels[state.audioQualityPreset] || "High";
    document.querySelectorAll("#quality-preset-group .mini-pill").forEach((b) => {
      b.classList.toggle("active", b.dataset.qpreset === state.audioQualityPreset);
    });

    const cLabels = { auto: "Auto", opus: "Opus", aac: "AAC" };
    const cVal = $("codec-pref-val");
    if (cVal) cVal.textContent = cLabels[state.audioCodecPref] || "Auto";
    document.querySelectorAll("#codec-pref-group .mini-pill").forEach((b) => {
      b.classList.toggle("active", b.dataset.codec === state.audioCodecPref);
    });

    document.querySelectorAll("#cache-limit-group .speed-pill").forEach((b) => {
      b.classList.toggle("active", Number(b.dataset.cachegb) === state.cacheLimitGb);
    });
  };

  const applyCacheStatsUi = (stats) => {
    if (!stats) return;
    state.cacheLimitGb = Number(stats.limit_gb) || state.cacheLimitGb;
    const valEl = $("cache-size-val");
    if (valEl) {
      valEl.textContent = `${formatBytes(stats.total_bytes)} / ${state.cacheLimitGb} GB`;
    }
    document.querySelectorAll("#cache-limit-group .speed-pill").forEach((b) => {
      b.classList.toggle("active", Number(b.dataset.cachegb) === state.cacheLimitGb);
    });
  };

  const refreshCacheStats = async () => {
    try {
      const stats = await invoke("get_cache_stats");
      applyCacheStatsUi(stats);
    } catch {}
  };

  const pushAudioPrefs = async (patch) => {
    try {
      const updated = await invoke("set_audio_preferences", {
        codecPref: patch.codec_pref ?? null,
        qualityPreset: patch.quality_preset ?? null,
        dataSaver: typeof patch.data_saver === "boolean" ? patch.data_saver : null,
      });
      state.settings = updated;
      applyAudioPrefsUi(updated);
    } catch (err) {
      showToast(`Audio settings error: ${err}`);
    }
  };

  // ── Smooth Transitions / Automix / Drop Mashup Controls ──────────────────────
  const currentBlendLabel = (short = false) => {
    const mode = state.settings && state.settings.transition ? state.settings.transition.mode : "automix";
    if (mode === "drop_mashup") return short ? "Drop Mashup" : "DROP MASHUP";
    if (mode === "crossfade") return short ? "Crossfade" : "CROSSFADING";
    return short ? "Automix" : "AUTOMIX BLENDING";
  };

  const applyTransitionUi = (cfg) => {
    if (!cfg) return;
    $("tr-enabled").checked = Boolean(cfg.enabled);
    if (isAndroidTv && $("tv-cin-automix")) {
      $("tv-cin-automix").classList.toggle("active", Boolean(cfg.enabled));
    }
    if (!state.draggingDuration) {
      $("tr-duration").value = String(cfg.duration_secs);
      $("tr-dur-val").textContent = `${Number(cfg.duration_secs).toFixed(1)}s`;
    }
    $("tr-album-gapless").checked = Boolean(cfg.preserve_album_gapless);

    document.querySelectorAll("#tr-mode-group .seg-btn").forEach((b) => {
      b.classList.toggle("active", b.dataset.mode === cfg.mode);
    });

    const isMashup = cfg.mode === "drop_mashup";
    const isAutomix = cfg.mode === "automix";
    const durSec = $("tr-duration-section");
    const mashWrap = $("mashup-custom-wrap");
    const bassRow = $("tr-automix-bass-row");
    const bassToggle = $("opt-automix-bass-swap");
    if (durSec) durSec.classList.toggle("hidden", isMashup);
    if (mashWrap) mashWrap.classList.toggle("hidden", !isMashup);
    if (bassRow) bassRow.classList.toggle("hidden", !isAutomix);
    if (bassToggle) bassToggle.checked = cfg.automix_bass_swap !== false;

    const bars = Number(cfg.mashup_bars) || 12;
    const entry = cfg.mashup_entry_bias || "early_intro";
    const curve = cfg.mashup_curve || "drop_mashup";
    const curveShort =
      curve === "vocal_ride" ? "Vocal Ride" : curve === "smooth_build" ? "Smooth Build" : "Drop";
    const summaryEl = $("mashup-custom-summary");
    if (summaryEl) summaryEl.textContent = `${bars} bars · ${curveShort}`;

    document.querySelectorAll("#mashup-bars-group .mini-pill").forEach((b) => {
      b.classList.toggle("active", Number(b.dataset.mbars) === bars);
    });
    document.querySelectorAll("#mashup-entry-group .mini-pill").forEach((b) => {
      b.classList.toggle("active", b.dataset.mentry === entry);
    });
    document.querySelectorAll("#mashup-curve-group .mini-pill").forEach((b) => {
      b.classList.toggle("active", b.dataset.mcurve === curve);
    });

    $("tr-mode-hint").textContent =
      isMashup
        ? "Spotify-style Harmonic Drop Mashup: holds BOTH tracks at peak energy through build-up & drop (8–16 bars), then cleanly cuts Deck A right on Deck B's opening verse."
        : cfg.mode === "automix"
          ? "Melody-aware Smart Automix: skips non-music intros/outros and pre-warms Deck B for seamless Spotify-style blends."
          : tr(
              "tr_hint_crossfade",
              "Adaptive Equal-Power Crossfade: -16 LUFS Sound Check loudness alignment, tail/silence sensing, vocal clash protection, and 60 Hz S-curve equal-power blending."
            );

    const testLbl = $("test-transition-label");
    if (testLbl) {
      testLbl.textContent = isMashup ? "Test Mashup (-20s)" : "Test Transition (-12s)";
    }

    const pill = $("btn-transitions");
    pill.classList.toggle("active", Boolean(cfg.enabled) || (state.sleepTimer && state.sleepTimer.mode !== "off"));
    const secStr = Number(cfg.duration_secs).toFixed(
      Number(cfg.duration_secs) % 1 === 0 ? 0 : 1
    );
    const baseLabel = !cfg.enabled
      ? "Transitions Off"
      : isMashup
        ? `Drop Mashup ${bars}b`
        : `${cfg.mode === "automix" ? "Automix" : "Crossfade"} ${secStr}s`;
    const shortLabel = !cfg.enabled ? "Off" : isMashup ? `${bars}b` : `${secStr}s`;
    const sleepSuffix = formatSleepPillSuffix(state.sleepTimer);
    const fullText = sleepSuffix ? `${baseLabel} · ${sleepSuffix}` : baseLabel;
    const pillLbl = $("transitions-pill-label");
    const fullSpan = pillLbl.querySelector(".pill-label-full");
    const shortSpan = pillLbl.querySelector(".pill-label-short");
    if (fullSpan && shortSpan) {
      fullSpan.textContent = fullText;
      shortSpan.textContent = shortLabel;
    } else {
      pillLbl.innerHTML = `<span class="pill-label-full">${esc(fullText)}</span><span class="pill-label-short">${esc(shortLabel)}</span>`;
    }

    if (state.npOpen && state.npTab === "queue") {
      renderQueuePanel();
    }
    updateAutomixScrubberMarkers();
  };

  const formatSleepPillSuffix = (st) => {
    if (!st || st.mode === "off") return "";
    if (st.mode === "end_of_track") return "Sleep: Track End";
    if (st.mode === "timed") {
      const rem = Math.max(0, Number(st.remaining_secs) || 0);
      return rem >= 60 ? `Sleep ${Math.ceil(rem / 60)}m` : `Sleep ${rem}s`;
    }
    return "";
  };

  const applySleepTimerUi = (st) => {
    const status = st || { mode: "off", remaining_secs: 0 };
    state.sleepTimer = status;
    if (status.mode === "off") state.sleepPreset = "off";
    else if (status.mode === "end_of_track") state.sleepPreset = "end_of_track";

    const valEl = $("sleep-status-val");
    if (valEl) {
      if (status.mode === "off") valEl.textContent = "Off";
      else if (status.mode === "end_of_track") valEl.textContent = "End of track";
      else valEl.textContent = fmtTime(status.remaining_secs || 0);
    }

    document.querySelectorAll("#sleep-timer-group .sleep-pill").forEach((btn) => {
      const m = btn.dataset.sleep;
      const isAct =
        status.mode === "off"
          ? m === "off"
          : status.mode === "end_of_track"
          ? m === "end_of_track"
          : m === state.sleepPreset;
      btn.classList.toggle("active", isAct);
    });

    if (state.settings && state.settings.transition) {
      applyTransitionUi(state.settings.transition);
    }
  };

  const sleepGroup = $("sleep-timer-group");
  if (sleepGroup) {
    sleepGroup.addEventListener("click", async (e) => {
      const btn = e.target.closest(".sleep-pill[data-sleep]");
      if (!btn) return;
      const mode = btn.dataset.sleep;
      state.sleepPreset = mode;
      try {
        const res = await invoke("set_sleep_timer", { mode });
        applySleepTimerUi(res);
        if (mode === "off") showToast("Sleep timer turned off");
        else if (mode === "end_of_track") showToast("Playback will pause after this track");
        else showToast(`Sleep timer set for ${mode} minutes`);
      } catch (err) {
        showToast(`Sleep timer error: ${err}`);
      }
    });
  }

  const pushTransitionConfig = async (patch) => {
    const cur = (state.settings && state.settings.transition) || {
      enabled: true,
      mode: "automix",
      duration_secs: 5.0,
      preserve_album_gapless: true,
    };
    const next = { ...cur, ...patch };
    try {
      const saved = await invoke("set_transition_config", { config: next });
      if (state.settings) state.settings.transition = saved;
      applyTransitionUi(saved);
    } catch (err) {
      showToast(`Failed updating transition: ${err}`);
    }
  };

  $("tr-enabled").addEventListener("change", (e) => pushTransitionConfig({ enabled: e.target.checked }));
  $("tr-album-gapless").addEventListener("change", (e) =>
    pushTransitionConfig({ preserve_album_gapless: e.target.checked })
  );
  const optAutomixBassSwap = $("opt-automix-bass-swap");
  if (optAutomixBassSwap) {
    optAutomixBassSwap.addEventListener("change", (e) =>
      pushTransitionConfig({ automix_bass_swap: e.target.checked })
    );
  }

  const trSlider = $("tr-duration");
  trSlider.addEventListener("pointerdown", () => {
    state.draggingDuration = true;
  });
  trSlider.addEventListener("input", (e) => {
    state.draggingDuration = true;
    const val = parseFloat(e.target.value);
    $("tr-dur-val").textContent = `${val.toFixed(1)}s`;
    if (state.settings && state.settings.transition) {
      const cfg = state.settings.transition;
      if (cfg.enabled) {
        const secStr = val % 1 === 0 ? val.toFixed(0) : val.toFixed(1);
        const fullTxt = `${cfg.mode === "automix" ? "Automix" : "Crossfade"} ${secStr}s`;
        const pillLbl = $("transitions-pill-label");
        const fullSpan = pillLbl.querySelector(".pill-label-full");
        const shortSpan = pillLbl.querySelector(".pill-label-short");
        if (fullSpan && shortSpan) {
          fullSpan.textContent = fullTxt;
          shortSpan.textContent = `${secStr}s`;
        } else {
          pillLbl.innerHTML = `<span class="pill-label-full">${esc(fullTxt)}</span><span class="pill-label-short">${esc(secStr)}s</span>`;
        }
      }
    }
  });
  const commitDuration = () => {
    if (!state.draggingDuration) return;
    state.draggingDuration = false;
    pushTransitionConfig({ duration_secs: parseFloat(trSlider.value) });
  };
  trSlider.addEventListener("change", commitDuration);
  trSlider.addEventListener("pointerup", commitDuration);

  $("tr-mode-group").addEventListener("click", (e) => {
    const btn = e.target.closest(".seg-btn");
    if (!btn) return;
    pushTransitionConfig({ mode: btn.dataset.mode, enabled: true });
  });

  const btnMashupCustom = $("btn-mashup-custom");
  if (btnMashupCustom) {
    btnMashupCustom.addEventListener("click", () => {
      state.mashupCustomOpen = !state.mashupCustomOpen;
      btnMashupCustom.setAttribute("aria-expanded", String(state.mashupCustomOpen));
      $("mashup-custom-body").classList.toggle("open", state.mashupCustomOpen);
    });
  }
  const mashBarsGroup = $("mashup-bars-group");
  if (mashBarsGroup) {
    mashBarsGroup.addEventListener("click", (e) => {
      const b = e.target.closest(".mini-pill[data-mbars]");
      if (!b) return;
      pushTransitionConfig({ mashup_bars: Number(b.dataset.mbars), mode: "drop_mashup", enabled: true });
    });
  }
  const mashEntryGroup = $("mashup-entry-group");
  if (mashEntryGroup) {
    mashEntryGroup.addEventListener("click", (e) => {
      const b = e.target.closest(".mini-pill[data-mentry]");
      if (!b) return;
      pushTransitionConfig({ mashup_entry_bias: b.dataset.mentry, mode: "drop_mashup", enabled: true });
    });
  }
  const mashCurveGroup = $("mashup-curve-group");
  if (mashCurveGroup) {
    mashCurveGroup.addEventListener("click", (e) => {
      const b = e.target.closest(".mini-pill[data-mcurve]");
      if (!b) return;
      pushTransitionConfig({ mashup_curve: b.dataset.mcurve, mode: "drop_mashup", enabled: true });
    });
  }

  $("opt-loudness-norm").addEventListener("change", (e) => toggleLoudnessNorm(e.target.checked));
  $("opt-data-saver").addEventListener("change", (e) => {
    const on = e.target.checked;
    pushAudioPrefs({ data_saver: on });
    showToast(on ? "Data Saver ON (160px covers, low stream)" : "Data Saver OFF");
  });
  const qPresetGroup = $("quality-preset-group");
  if (qPresetGroup) {
    qPresetGroup.addEventListener("click", (e) => {
      const b = e.target.closest(".mini-pill[data-qpreset]");
      if (!b) return;
      pushAudioPrefs({ quality_preset: b.dataset.qpreset });
    });
  }
  const codecGroup = $("codec-pref-group");
  if (codecGroup) {
    codecGroup.addEventListener("click", (e) => {
      const b = e.target.closest(".mini-pill[data-codec]");
      if (!b) return;
      pushAudioPrefs({ codec_pref: b.dataset.codec });
      showToast(`Preferred codec: ${b.textContent}`);
    });
  }
  const cacheLimitGroup = $("cache-limit-group");
  if (cacheLimitGroup) {
    cacheLimitGroup.addEventListener("click", async (e) => {
      const b = e.target.closest(".speed-pill[data-cachegb]");
      if (!b) return;
      const gb = Number(b.dataset.cachegb);
      try {
        const stats = await invoke("set_cache_limit_gb", { limitGb: gb });
        if (state.settings) state.settings.cache_limit_gb = gb;
        applyCacheStatsUi(stats);
        showToast(`Cache limit set to ${gb} GB`);
      } catch (err) {
        showToast(`Cache limit error: ${err}`);
      }
    });
  }
  const btnClearCache = $("btn-clear-cache");
  if (btnClearCache) {
    btnClearCache.addEventListener("click", async () => {
      btnClearCache.disabled = true;
      btnClearCache.textContent = "Clearing...";
      try {
        const stats = await invoke("clear_cache");
        applyCacheStatsUi(stats);
        showToast("Local cache cleared cleanly");
      } catch (err) {
        showToast(`Clear cache error: ${err}`);
      } finally {
        btnClearCache.disabled = false;
        btnClearCache.textContent = "Clear Local Cache";
      }
    });
  }

  const triggerTestTransition = async () => {
    const btn = $("btn-test-transition");
    if (btn && btn.disabled) return;
    if (btn) btn.disabled = true;
    try {
      const msg = await invoke("test_transition");
      showToast(msg);
      $("transitions-popover").classList.remove("open");
    } catch (err) {
      showToast(String(err));
    } finally {
      if (btn) btn.disabled = false;
    }
  };

  $("btn-test-transition").addEventListener("click", triggerTestTransition);

  $("opt-close-to-tray").addEventListener("change", (e) => {
    const enabled = e.target.checked;
    $("btn-win-close").title = enabled ? "Minimize to System Tray" : "Close";
    invoke("set_close_to_tray", { enabled }).catch(() => {});
  });
  const applyDiscordStatusUi = (statusText) => {
    const el = $("discord-rpc-status");
    if (!el) return;
    const text = String(statusText || "Off");
    el.textContent = text;
    el.classList.toggle("connected", text === "Connected");
    el.classList.toggle("waiting", text === "Waiting for Discord");
  };

  const refreshDiscordStatus = async () => {
    try {
      const st = await invoke("get_discord_status");
      applyDiscordStatusUi(st);
    } catch {}
  };

  $("opt-discord-rpc").addEventListener("change", async (e) => {
    const enabled = e.target.checked;
    applyDiscordStatusUi(enabled ? "Waiting for Discord" : "Off");
    try {
      await invoke("set_discord_rpc", { enabled });
      setTimeout(refreshDiscordStatus, 650);
    } catch {}
  });

  // ── UI Scale Selector (80% / 90% / 100% / 110% / 125% / 150%) ────────────────
  const UI_SCALE_PRESETS = [0.8, 0.9, 1.0, 1.1, 1.25, 1.5];

  const applyUiScaleUi = (scale) => {
    const clean = Math.max(0.8, Math.min(1.5, Math.round((Number(scale) || 1.0) * 100) / 100));
    state.uiScale = clean;
    const valEl = $("ui-scale-val");
    if (valEl) valEl.textContent = `${Math.round(clean * 100)}%`;
    document.querySelectorAll("#ui-scale-group .scale-pill").forEach((b) => {
      b.classList.toggle("active", Math.abs(Number(b.dataset.uiscale) - clean) < 0.02);
    });
  };

  const setUiScale = async (scale, showNotice = false) => {
    const clamped = Math.max(0.8, Math.min(1.5, Math.round((Number(scale) || 1.0) * 100) / 100));
    applyUiScaleUi(clamped);
    try {
      const saved = await invoke("set_ui_scale", { scale: clamped });
      if (state.settings) state.settings.ui_scale = saved;
      applyUiScaleUi(saved);
      if (showNotice) showToast(`UI Scale: ${Math.round(saved * 100)}%`);
    } catch {}
  };

  const stepUiScale = (dir) => {
    let bestIdx = 2;
    let bestDiff = Infinity;
    UI_SCALE_PRESETS.forEach((p, idx) => {
      const d = Math.abs(p - state.uiScale);
      if (d < bestDiff) {
        bestDiff = d;
        bestIdx = idx;
      }
    });
    const nextIdx = Math.max(0, Math.min(UI_SCALE_PRESETS.length - 1, bestIdx + dir));
    setUiScale(UI_SCALE_PRESETS[nextIdx], true);
  };

  const uiScaleGroup = $("ui-scale-group");
  if (uiScaleGroup) {
    uiScaleGroup.addEventListener("click", (e) => {
      const btn = e.target.closest(".scale-pill[data-uiscale]");
      if (!btn) return;
      setUiScale(Number(btn.dataset.uiscale), true);
    });
  }

  // ── Floating Debug Performance HUD (Ctrl+Shift+D — 0% Overhead When Closed) ──
  let debugHudTimer = 0;
  const debugRamSamples = [];

  const renderDebugHudStats = (d) => {
    if (!d) return;
    const mem = d.memory || {};
    const totalMb = Number(mem.total_ram_mb ?? mem.total_mb) || 0;
    const rustMb = Number(mem.rust_core_mb ?? mem.rust_mb) || 0;
    const wvMb = Number(mem.webview_mb) || 0;
    $("dh-ram-total").textContent = `${totalMb.toFixed(1)} MB`;
    $("dh-ram-split").textContent = `Rust ${rustMb.toFixed(0)} · WV ${wvMb.toFixed(0)} (${mem.process_count || 0}p)`;

    debugRamSamples.push(totalMb);
    if (debugRamSamples.length > 30) debugRamSamples.shift();
    const sparkLine = $("dh-spark-line");
    if (sparkLine && debugRamSamples.length > 0) {
      const minV = Math.max(0, Math.min(...debugRamSamples) - 10);
      const maxV = Math.max(minV + 20, ...debugRamSamples);
      const pts = debugRamSamples
        .map((v, i) => {
          const x = debugRamSamples.length === 1 ? 120 : (i / (debugRamSamples.length - 1)) * 120;
          const y = 24 - ((v - minV) / (maxV - minV)) * 22;
          return `${x.toFixed(1)},${y.toFixed(1)}`;
        })
        .join(" ");
      sparkLine.setAttribute("points", pts);
    }

    const flagsEl = $("dh-flags");
    if (flagsEl) {
      let flags = "";
      if (d.portable_mode) flags += `<span class="dh-flag">PORTABLE</span>`;
      if (d.game_mode_active) flags += `<span class="dh-flag game">GAME</span>`;
      flagsEl.innerHTML = flags;
    }

    const la = d.live_audio || {};
    const isPlaying = Boolean(d.is_playing);
    if (!isPlaying) {
      $("dh-wasapi").textContent = "Paused (0% CPU)";
      $("dh-rms").textContent = "--";
      $("dh-bpm").textContent = "--";
    } else {
      $("dh-wasapi").textContent = la.available ? "Active (Loopback)" : "Fallback";
      $("dh-rms").textContent = la.available
        ? `${Number(la.rms_db || -60).toFixed(1)} dBFS · ${la.silence_ms || 0}ms`
        : "--";
      $("dh-bpm").textContent =
        la.available && la.live_bpm > 0
          ? `${Number(la.live_bpm).toFixed(1)} (${Math.round((la.beat_confidence || 0) * 100)}%)`
          : "--";
    }

    const wakeMs =
      window.__ytmTransitionCurves && window.__ytmTransitionCurves.getEstimatedDeckWakeMs
        ? window.__ytmTransitionCurves.getEstimatedDeckWakeMs()
        : 220;
    $("dh-deck").textContent = `Deck ${d.active_deck || "A"} · ${wakeMs}ms`;

    const plan = d.automix_plan;
    if (plan && plan.overlap_secs > 0) {
      const bpmStr = plan.out_bpm > 0 ? `${Math.round(plan.out_bpm)}->${Math.round(plan.in_bpm || 0)}` : "Auto";
      const keyStr = plan.out_camelot_key ? ` ${plan.out_camelot_key}` : "";
      $("dh-automix").textContent = `${bpmStr}${keyStr} · ${Number(plan.overlap_secs).toFixed(1)}s`;
    } else {
      $("dh-automix").textContent = "Idle";
    }

    $("dh-discord").textContent = d.discord_status || "Off";
    const c = d.cache || {};
    const dbMb = ((Number(c.db_bytes) || 0) / (1024 * 1024)).toFixed(1);
    const artMb = ((Number(c.art_bytes) || 0) / (1024 * 1024)).toFixed(1);
    $("dh-cache").textContent = `DB ${dbMb}M · Art ${artMb}M (${c.art_files || 0})`;
  };

  const pollDebugHud = async () => {
    if (!state.debugHudOpen || isUiSuspended()) return;
    try {
      const stats = await invoke("get_debug_hud_stats");
      if (state.debugHudOpen) renderDebugHudStats(stats);
    } catch {}
  };

  const syncDebugHudTimer = () => {
    const shouldRun = state.debugHudOpen && !isUiSuspended();
    if (shouldRun && !debugHudTimer) {
      pollDebugHud();
      debugHudTimer = setInterval(pollDebugHud, 1000);
    } else if (!shouldRun && debugHudTimer) {
      clearInterval(debugHudTimer);
      debugHudTimer = 0;
    }
  };

  const setDebugHudOpen = (open) => {
    const next = Boolean(open);
    state.debugHudOpen = next;
    const el = $("debug-hud");
    if (el) el.classList.toggle("hidden", !next);
    syncDebugHudTimer();
  };

  if ($("btn-toggle-debug-hud")) {
    $("btn-toggle-debug-hud").addEventListener("click", () => {
      setDebugHudOpen(!state.debugHudOpen);
      $("transitions-popover").classList.remove("open");
    });
  }
  if ($("dh-close")) {
    $("dh-close").addEventListener("click", () => setDebugHudOpen(false));
  }

  const refreshMemoryStats = async () => {
    try {
      const m = await invoke("get_memory_stats");
      $("mem-telemetry").textContent =
        `RAM: ${m.total_ram_mb.toFixed(0)} MB (Rust ${m.rust_core_mb.toFixed(0)} + WebView ${m.webview_mb.toFixed(0)}, ${m.process_count} procs)`;
    } catch {}
  };

  // ── Google Account Auth & Multi-Account Swap Switcher ────────────────────────
  const renderSavedAccountsList = () => {
    const listEl = $("account-swap-list");
    const countPill = $("swap-count-pill");
    const accounts = Array.isArray(state.auth.saved_accounts) ? state.auth.saved_accounts : [];
    if (countPill) {
      countPill.textContent = String(accounts.length);
      countPill.classList.toggle("hidden", accounts.length <= 1);
    }
    if (!listEl) return;
    if (!accounts.length) {
      listEl.innerHTML = `<div class="acc-swap-empty">No saved accounts yet</div>`;
      return;
    }
    listEl.innerHTML = accounts
      .map((acc) => {
        const name = acc.account_name || "Google Account";
        const initial = name.charAt(0).toUpperCase();
        const avatarHtml = acc.avatar_url
          ? `<img class="acc-swap-avatar" src="${esc(acc.avatar_url)}" decoding="async" alt="" />`
          : `<span class="acc-swap-avatar acc-swap-initial">${esc(initial)}</span>`;
        const subHtml = acc.account_handle
          ? `<div class="acc-swap-sub">${esc(acc.account_handle)}</div>`
          : acc.is_active
            ? `<div class="acc-swap-sub">Active account</div>`
            : "";
        return `
          <div class="acc-swap-row ${acc.is_active ? "active" : ""}" data-acc-switch="${esc(acc.id)}" data-acc-active="${acc.is_active ? "1" : "0"}">
            ${avatarHtml}
            <div class="acc-swap-meta">
              <div class="acc-swap-name">${esc(name)}</div>
              ${subHtml}
            </div>
            ${
              acc.is_active
                ? `<span class="acc-swap-check" title="Active account" aria-label="Active">
                     <svg width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.6" stroke-linecap="round" stroke-linejoin="round"><polyline points="20 6 9 17 4 12"/></svg>
                   </span>`
                : ""
            }
            <button type="button" class="acc-swap-remove" data-acc-remove="${esc(acc.id)}" data-acc-name="${esc(name)}" title="Remove saved account" aria-label="Remove saved account">
              <svg width="12" height="12" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round"><path d="M4 4l8 8M12 4l-8 8"/></svg>
            </button>
          </div>`;
      })
      .join("");
  };

  const renderAuth = () => {
    const btn = $("btn-auth");
    if (state.auth.signed_in) {
      btn.classList.add("signed-in");
      const name = state.auth.account_name || "Google Account";
      const avatarHtml = state.auth.avatar_url
        ? `<img class="auth-avatar" src="${esc(state.auth.avatar_url)}" decoding="async" alt="" />`
        : `<span class="auth-avatar">${esc(name.charAt(0).toUpperCase())}</span>`;
      btn.innerHTML = `${avatarHtml}<span>${esc(name)}</span>`;
      $("acc-name").textContent = name;
      const handleEl = $("acc-handle");
      if (handleEl) {
        handleEl.textContent = state.auth.account_handle || "Encrypted Multi-Account Vault";
      }
      $("btn-new-playlist-sidebar").classList.remove("hidden");
      $("pin-liked").classList.remove("hidden");
    } else {
      btn.classList.remove("signed-in");
      btn.textContent = "Sign in with Google";
      $("btn-new-playlist-sidebar").classList.add("hidden");
      $("pin-liked").classList.add("hidden");
      $("sidebar-user-playlists").innerHTML = "";
    }
    if (isAndroidPhone && typeof window.__ytmMobileSyncAuth === "function") {
      window.__ytmMobileSyncAuth(state.auth);
    }
    if (isAndroidTv) {
      const avEl = $("tv-account-avatar");
      const lbEl = $("tv-account-label");
      if (state.auth.signed_in) {
        const name = state.auth.account_name || "Account";
        if (avEl) {
          avEl.innerHTML = state.auth.avatar_url
            ? `<img src="${esc(state.auth.avatar_url)}" style="width:100%;height:100%;border-radius:50%;object-fit:cover;" alt="" />`
            : esc(name.charAt(0).toUpperCase());
        }
        if (lbEl) lbEl.textContent = name.split(" ")[0] || name;
      } else {
        if (avEl) avEl.textContent = "G";
        if (lbEl) lbEl.textContent = "Sign in";
      }
    }
    renderSavedAccountsList();
  };

  $("btn-auth").addEventListener("click", (e) => {
    e.stopPropagation();
    const savedCount = Array.isArray(state.auth.saved_accounts) ? state.auth.saved_accounts.length : 0;
    if (!state.auth.signed_in && savedCount === 0) {
      closePopovers();
      invoke("open_google_login").catch((err) => showToast(`Sign-in error: ${err}`));
    } else {
      const pop = $("account-popover");
      const wasOpen = pop.classList.contains("open");
      closePopovers();
      if (!wasOpen) {
        pop.classList.add("open");
        if (isAndroidTv) document.body.classList.add("tv-modal-open");
        invoke("list_saved_accounts")
          .then((list) => {
            if (Array.isArray(list)) {
              state.auth.saved_accounts = list;
              renderSavedAccountsList();
            }
          })
          .catch(() => {});
      }
    }
  });

  const btnSwapAccount = $("btn-swap-account");
  if (btnSwapAccount) {
    btnSwapAccount.addEventListener("click", async (e) => {
      e.stopPropagation();
      const nextOpen = !accountSwapOpen;
      setAccountSwapOpen(nextOpen);
      if (nextOpen) {
        const list = await invoke("list_saved_accounts").catch(() => null);
        if (Array.isArray(list)) {
          state.auth.saved_accounts = list;
          renderSavedAccountsList();
        }
      }
    });
  }

  const btnAddAccount = $("btn-add-account");
  if (btnAddAccount) {
    btnAddAccount.addEventListener("click", (e) => {
      e.stopPropagation();
      closePopovers();
      invoke("add_google_account").catch((err) => showToast(`Add account error: ${err}`));
    });
  }

  const swapListEl = $("account-swap-list");
  if (swapListEl) {
    swapListEl.addEventListener("click", async (e) => {
      e.stopPropagation();
      const remBtn = e.target.closest("[data-acc-remove]");
      if (remBtn) {
        const accId = remBtn.dataset.accRemove;
        const accName = remBtn.dataset.accName || "Account";
        try {
          const nextAuth = await invoke("remove_saved_account", { accountId: accId });
          state.auth = nextAuth;
          renderAuth();
          showToast(`Removed ${accName}`);
        } catch (err) {
          showToast(`Remove account error: ${err}`);
        }
        return;
      }

      const row = e.target.closest("[data-acc-switch]");
      if (!row) return;
      if (row.dataset.accActive === "1") {
        setAccountSwapOpen(false);
        return;
      }
      const accId = row.dataset.accSwitch;
      closePopovers();
      try {
        const nextAuth = await invoke("switch_account", { accountId: accId });
        state.auth = nextAuth;
        state.home = null;
        state.library = null;
        state.newReleases = null;
        state.playHistory = null;
        state.listeningStats = null;
          state.smartPlaylists = [];
        prefetchedPlaylists.clear();
        sidebarPrefetchScheduled = false;
        renderAuth();
        if (state.route.name === "detail") navigate("home", null, false);
        else renderView();
        loadHome(false);
        if (nextAuth.signed_in) loadLibrary(false);
        showToast(`Switched to ${nextAuth.account_name || "Google Account"}`);
      } catch (err) {
        showToast(`Switch account error: ${err}`);
      }
    });
  }

  $("btn-refresh-lib").addEventListener("click", async () => {
    closePopovers();
    showToast("Syncing YouTube Music library...");
    await loadLibrary(true);
    await loadHome(true);
    showToast("Library synced");
  });

  $("btn-sign-out").addEventListener("click", async () => {
    closePopovers();
    state.auth = await invoke("sign_out");
    state.home = null;
    state.library = null;
    prefetchedPlaylists.clear();
    sidebarPrefetchScheduled = false;
    renderAuth();
    loadHome(true);
    if (state.auth.signed_in) {
      loadLibrary(true);
      showToast(`Signed out · Switched to ${state.auth.account_name || "Google Account"}`);
    } else {
      if (state.route.name === "library") renderView();
      showToast("Signed out");
    }
  });

  // ── Live Instant Search Dropdown & Full Search ───────────────────────────────
  const searchInput = $("search-input");
  const searchClear = $("search-clear");
  const sugBox = $("search-suggestions");
  let sugTimer = null;
  let instantSearchReqId = 0;
  let dropdownItems = []; // ordered keyboard-navigable descriptors: { kind, value }
  let dropdownIdx = -1;

  const closeSearchDropdown = () => {
    sugBox.classList.remove("open");
    dropdownIdx = -1;
  };

  const updateDropdownHighlight = () => {
    const els = sugBox.querySelectorAll("[data-dd-idx]");
    els.forEach((el) => {
      const active = Number(el.dataset.ddIdx) === dropdownIdx;
      el.classList.toggle("kbd-active", active);
      if (active) el.scrollIntoView({ block: "nearest" });
    });
  };

  let recentSearchesCache = null;

  const recordRecentSearch = (rawQuery) => {
    const q = String(rawQuery || "").trim();
    if (!q) return;
    invoke("add_recent_search", { query: q })
      .then((list) => {
        if (Array.isArray(list)) recentSearchesCache = list;
      })
      .catch(() => {});
  };

  const renderRecentSearchesDropdown = (list) => {
    dropdownItems = [];
    dropdownIdx = -1;
    const items = Array.isArray(list) ? list : [];
    if (!items.length) {
      closeSearchDropdown();
      return;
    }
    let html = `
      <div class="sug-header-row">
        <span class="sug-section-label">${esc(tr("recent_searches", "Recent Searches"))}</span>
        <button type="button" class="sug-clear-btn" data-recent-clear="1">${esc(tr("recent_clear", "Clear"))}</button>
      </div>`;
    items.slice(0, 12).forEach((term) => {
      const idx = dropdownItems.length;
      dropdownItems.push({ kind: "query", value: term });
      html += `
        <div class="suggestion-item sug-recent-row" role="button" tabindex="-1" data-dd-idx="${idx}">
          <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
            <circle cx="12" cy="12" r="9" />
            <polyline points="12 7 12 12 15.5 14" />
          </svg>
          <span class="sug-recent-text">${esc(term)}</span>
          <button type="button" class="sug-recent-rm" data-rm-recent="${esc(term)}" title="Remove" aria-label="Remove recent search">&times;</button>
        </div>`;
    });
    sugBox.innerHTML = html;
    sugBox.classList.add("open");
  };

  const openRecentSearchesDropdown = async () => {
    if (searchInput.value.trim().length > 0) return;
    if (Array.isArray(recentSearchesCache) && recentSearchesCache.length) {
      renderRecentSearchesDropdown(recentSearchesCache);
    }
    const list = await invoke("get_recent_searches").catch(() => []);
    recentSearchesCache = Array.isArray(list) ? list : [];
    if (document.activeElement === searchInput && searchInput.value.trim().length === 0) {
      renderRecentSearchesDropdown(recentSearchesCache);
    }
  };

  const executeDropdownItem = (item) => {
    if (!item) return;
    const typed = searchInput.value.trim();
    closeSearchDropdown();
    searchInput.blur();
    if (item.kind === "query") {
      runSearch(item.value);
    } else if (item.kind === "artist") {
      recordRecentSearch(typed || item.value.name);
      openDetail("artist", item.value.id);
    } else if (item.kind === "song") {
      if (guardGuestPlayback()) return;
      recordRecentSearch(typed || item.value.title);
      invoke("play_track_radio", { track: item.value });
    }
  };

  const renderInstantDropdown = (res) => {
    dropdownItems = [];
    dropdownIdx = -1;
    const rawSuggestions = (res && res.suggestions) || [];
    const seenSug = new Set();
    const suggestions = [];
    for (const term of rawSuggestions) {
      const k = String(term || "").trim().toLowerCase();
      if (!k || seenSug.has(k)) continue;
      seenSug.add(k);
      suggestions.push(term);
      if (suggestions.length >= 5) break;
    }

    const topArtist = res && res.top_artist;

    const rawSongs = (res && res.songs) || [];
    const seenSongIds = new Set();
    const seenSongCanon = new Set();
    const songs = [];
    for (const song of rawSongs) {
      if (!song) continue;
      const sid = String(song.id || "").trim();
      const canon = canonTrackKeyJs(song.title, song.artist);
      if ((sid && seenSongIds.has(sid)) || (canon && seenSongCanon.has(canon))) continue;
      if (sid) seenSongIds.add(sid);
      if (canon) seenSongCanon.add(canon);
      songs.push(song);
      if (songs.length >= 5) break;
    }

    if (!suggestions.length && !topArtist && !songs.length) {
      closeSearchDropdown();
      return;
    }

    let html = "";

    if (suggestions.length) {
      html += `<div class="sug-section-label">Suggestions</div>`;
      suggestions.forEach((term) => {
        const idx = dropdownItems.length;
        dropdownItems.push({ kind: "query", value: term });
        html += `
          <button class="suggestion-item" data-dd-idx="${idx}">
            <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round">
              <circle cx="11" cy="11" r="7.5" /><path d="M20 20l-4.2-4.2" />
            </svg>
            <span>${esc(term)}</span>
          </button>`;
      });
    }

    if (topArtist) {
      if (html) html += `<div class="sug-divider"></div>`;
      html += `<div class="sug-section-label">Artist</div>`;
      const idx = dropdownItems.length;
      dropdownItems.push({ kind: "artist", value: topArtist });
      html += `
        <button class="sug-artist-row" data-dd-idx="${idx}">
          <div class="sug-art round">
            ${topArtist.avatar_url ? `<img src="${esc(upgradeArtworkUrl(topArtist.avatar_url, 120))}" decoding="async" alt="" />` : ""}
          </div>
          <div class="sug-meta">
            <div class="sug-title">${esc(topArtist.name)}</div>
            <div class="sug-sub">${esc(topArtist.subscribers || "Artist")}</div>
          </div>
          <span class="sug-badge">Artist</span>
        </button>`;
    }

    if (songs.length) {
      if (html) html += `<div class="sug-divider"></div>`;
      html += `<div class="sug-section-label">Songs</div>`;
      songs.forEach((song) => {
        const idx = dropdownItems.length;
        dropdownItems.push({ kind: "song", value: song });
        html += `
          <button class="sug-song-row" data-dd-idx="${idx}">
            <div class="sug-art">
              ${song.artwork_url ? `<img src="${esc(upgradeArtworkUrl(song.artwork_url, 120))}" decoding="async" alt="" />` : ""}
              <div class="sug-play-ov">
                <svg width="15" height="15" viewBox="0 0 24 24" fill="#fff"><path d="M8 5v14l11-7z"/></svg>
              </div>
            </div>
            <div class="sug-meta">
              <div class="sug-title">${esc(song.title)}</div>
              <div class="sug-sub">${esc(song.artist)}</div>
            </div>
            <span class="sug-dur">${song.duration_secs ? fmtTime(song.duration_secs) : ""}</span>
          </button>`;
      });
    }

    sugBox.innerHTML = html;
    sugBox.classList.add("open");
  };

  let fullSearchReqId = 0;
  const runSearch = async (query, push = true) => {
    const q = query.trim();
    if (!q) return;
    recordRecentSearch(q);
    closeSearchDropdown();
    searchInput.value = q;
    searchClear.classList.remove("hidden");
    state.searchTab = "all";
    state.lyricsSearchHits = null;
    state.lyricsSearchQuery = "";
    state.lyricsSearchLoading = false;
    const reqId = ++fullSearchReqId;
    navigate("search", q, push);
    state.search = null;
    renderView();
    try {
      const res = await invoke("search_music", { query: q });
      if (reqId === fullSearchReqId && state.route.name === "search" && state.route.param === q) {
        state.search = res;
        renderView();
      }
    } catch (err) {
      if (reqId === fullSearchReqId) showToast(`Search failed: ${err}`);
    }
  };

  searchInput.addEventListener("input", () => {
    const q = searchInput.value.trim();
    searchClear.classList.toggle("hidden", q.length === 0);
    clearTimeout(sugTimer);
    if (q.length === 0) {
      instantSearchReqId++;
      openRecentSearchesDropdown();
      return;
    }
    if (q.length < 2) {
      instantSearchReqId++;
      closeSearchDropdown();
      return;
    }
    const reqId = ++instantSearchReqId;
    sugTimer = setTimeout(async () => {
      const res = await invoke("instant_search", { query: q }).catch(() => null);
      if (reqId !== instantSearchReqId || document.activeElement !== searchInput) return;
      renderInstantDropdown(res);
    }, 220);
  });

  searchInput.addEventListener("focus", () => {
    const q = searchInput.value.trim();
    if (q.length === 0) {
      openRecentSearchesDropdown();
    } else if (q.length >= 2 && dropdownItems.length > 0) {
      sugBox.classList.add("open");
    }
  });

  searchInput.addEventListener("keydown", (e) => {
    const isOpen = sugBox.classList.contains("open") && dropdownItems.length > 0;
    if (e.key === "ArrowDown") {
      if (!isOpen) return;
      e.preventDefault();
      dropdownIdx = (dropdownIdx + 1) % dropdownItems.length;
      updateDropdownHighlight();
    } else if (e.key === "ArrowUp") {
      if (!isOpen) return;
      e.preventDefault();
      dropdownIdx = dropdownIdx <= 0 ? dropdownItems.length - 1 : dropdownIdx - 1;
      updateDropdownHighlight();
    } else if (e.key === "Enter") {
      e.preventDefault();
      if (isOpen && dropdownIdx >= 0 && dropdownItems[dropdownIdx]) {
        executeDropdownItem(dropdownItems[dropdownIdx]);
      } else {
        runSearch(searchInput.value);
      }
    } else if (e.key === "Escape") {
      closeSearchDropdown();
      searchInput.blur();
    }
  });

  sugBox.addEventListener("mousedown", (e) => {
    // Prevent input blur before click handler fires
    e.preventDefault();
  });

  sugBox.addEventListener("click", async (e) => {
    const clearBtn = e.target.closest("[data-recent-clear]");
    if (clearBtn) {
      e.stopPropagation();
      recentSearchesCache = [];
      closeSearchDropdown();
      invoke("clear_recent_searches").catch(() => {});
      return;
    }
    const rmBtn = e.target.closest("[data-rm-recent]");
    if (rmBtn) {
      e.stopPropagation();
      const targetQ = rmBtn.dataset.rmRecent || "";
      const nextList = await invoke("remove_recent_search", { query: targetQ }).catch(() => []);
      recentSearchesCache = Array.isArray(nextList) ? nextList : [];
      renderRecentSearchesDropdown(recentSearchesCache);
      return;
    }
    const btn = e.target.closest("[data-dd-idx]");
    if (!btn) return;
    const item = dropdownItems[Number(btn.dataset.ddIdx)];
    executeDropdownItem(item);
  });

  searchClear.addEventListener("click", () => {
    searchInput.value = "";
    searchClear.classList.add("hidden");
    dropdownItems = [];
    searchInput.focus();
    openRecentSearchesDropdown();
  });

  // ── Navigation & Routing (Smooth GPU View Transitions) ───────────────────────
  const updateHistoryButtons = () => {
    $("btn-nav-back").disabled = state.historyIdx <= 0;
    $("btn-nav-fwd").disabled = state.historyIdx >= state.history.length - 1;
  };

  const animateViewSwap = () => {
    if (isAndroidTv) return;
    viewRoot.classList.remove("view-enter");
    void viewRoot.offsetWidth;
    viewRoot.classList.add("view-enter");
  };

  let tvLastSectionRoute = { name: "home", param: null };

  const navigate = (name, param = null, push = true) => {
    if (state.npOpen) toggleNowPlaying(false);
    const prevName = state.route && state.route.name;
    const route = { name, param };
    if (isAndroidTv) {
      if (name === "home" || name === "explore" || name === "library" || name === "search") {
        tvLastSectionRoute = { name, param: name === "search" ? (param || "") : null };
      }
      if (prevName && prevName !== name) {
        // Release decoded cover bitmaps & heavy inactive view DOM on TV (Home JSON stays cached for instant return!)
        if (name !== "detail") state.detail = null;
        if (prevName === "search") state.search = null;
        viewRoot.replaceChildren();
      }
    }
    if (push) {
      state.history = state.history.slice(0, state.historyIdx + 1);
      state.history.push(route);
      state.historyIdx = state.history.length - 1;
    }
    state.route = route;
    updateHistoryButtons();

    document.querySelectorAll(".nav-item").forEach((el) => {
      el.classList.toggle("active", el.dataset.route === name);
    });
    if (isAndroidTv) {
      document.querySelectorAll("#tv-pill-nav .tv-pill-tab").forEach((el) => {
        el.classList.toggle("active", el.dataset.tvtab === name);
      });
      document.body.classList.remove("tv-topbar-hidden");
    }

    if (isAndroidTv && typeof window.__ytmOnTvRouteChange === "function") {
      window.__ytmOnTvRouteChange(name);
    }
    if (isAndroidPhone && typeof window.__ytmMobileOnRoute === "function") {
      window.__ytmMobileOnRoute(name, param);
    }
    contentEl.scrollTop = 0;
    contentEl.classList.remove("is-scrolled");
    state.localFilter = "";
    state.localFilterOpen = false;
    if (activeVList) {
      activeVList.container = null;
      activeVList.tracks = [];
      activeVList.sourceTracks = [];
      activeVList = null;
    }
    window.__ytmLists = Object.create(null);
    renderView();
    animateViewSwap();

    if (name === "home") {
      if (!state.home) {
        loadHome(false);
      } else {
        if (lastPlayedTrackSeq !== homeRenderedTrackSeq) {
          refreshHomeQuickPicksFromLocal();
        }
        if (state.auth && state.auth.signed_in && Date.now() - lastHomeLiveSyncMs >= 90000) {
          silentSyncHome();
        }
      }
    }
    if (name === "explore" && !state.explore) loadExplore(false);
    if (name === "library") {
      if (!state.library) {
        loadLibrary(false);
      } else if (state.auth && state.auth.signed_in && Date.now() - lastLibraryLiveSyncMs >= 90000) {
        silentSyncLibrary();
      }
    }
  };

  let lastPlayedTrackSeq = 0;
  let homeRenderedTrackSeq = -1;
  const recentSessionPlayedTracks = [];

  const notePlayedTrackForQuickPicks = (track) => {
    if (!track || !track.id) return;
    lastPlayedTrackSeq += 1;
    const normTitle = String(track.title || "").trim().toLowerCase();
    const normArtist = String(track.artist || "").trim().toLowerCase();
    const filtered = recentSessionPlayedTracks.filter(
      (t) => t.id !== track.id && !(t.title.trim().toLowerCase() === normTitle && t.artist.trim().toLowerCase() === normArtist)
    );
    filtered.unshift(track);
    recentSessionPlayedTracks.length = 0;
    recentSessionPlayedTracks.push(...filtered.slice(0, 8));
  };

  const refreshHomeQuickPicksFromLocal = async () => {
    if (!state.home) return;
    const cached = await invoke("get_cached_home").catch(() => null);
    if (cached && Array.isArray(cached.quick_picks) && cached.quick_picks.length) {
      state.home.quick_picks = cached.quick_picks;
    }
    if (recentSessionPlayedTracks.length && Array.isArray(state.home.quick_picks)) {
      const merged = [];
      const seenKey = new Set();
      const addUniq = (t) => {
        if (!t || !t.id) return;
        const k = `${String(t.title || "").trim().toLowerCase()}::${String(t.artist || "").trim().toLowerCase()}`;
        if (seenKey.has(t.id) || seenKey.has(k)) return;
        seenKey.add(t.id);
        seenKey.add(k);
        merged.push(t);
      };
      recentSessionPlayedTracks.forEach(addUniq);
      state.home.quick_picks.forEach(addUniq);
      state.home.quick_picks = merged.slice(0, 20);
    }
    homeRenderedTrackSeq = lastPlayedTrackSeq;
    if (state.route.name === "home") renderView();
  };

  const restoreHistoryRoute = (r) => {
    if (!r) return;
    if (r.name === "detail" && r.param) {
      openDetail(r.param.kind, r.param.id, false);
    } else if (r.name === "search" && r.param) {
      if (state.search && state.search.query === r.param) {
        searchInput.value = r.param;
        searchClear.classList.remove("hidden");
        navigate("search", r.param, false);
      } else {
        runSearch(r.param, false);
      }
    } else {
      navigate(r.name, r.param, false);
    }
  };

  const goBack = () => {
    if (state.historyIdx > 0) {
      state.historyIdx -= 1;
      restoreHistoryRoute(state.history[state.historyIdx]);
      return true;
    }
    return false;
  };

  const goForward = () => {
    if (state.historyIdx < state.history.length - 1) {
      state.historyIdx += 1;
      restoreHistoryRoute(state.history[state.historyIdx]);
      return true;
    }
    return false;
  };

  $("btn-nav-back").addEventListener("click", goBack);
  $("btn-nav-fwd").addEventListener("click", goForward);

  // Mouse Side Buttons (Back = Mouse4 / button 3, Forward = Mouse5 / button 4)
  const handleMouseBack = () => {
    if (queueDrag && queueDrag.active) {
      finishQueueDrag(false);
      return;
    }
    if (state.cinemaOpen) {
      setCinemaMode(false);
      return;
    }
    if ($("modal-backdrop").classList.contains("open")) {
      closeModals();
      return;
    }
    if ($("add-to-pl-popover").classList.contains("open")) {
      closeAddToPlaylistPopover();
      return;
    }
    if ($("pl-ctx-menu").classList.contains("open")) {
      closePlaylistContextMenu();
      return;
    }
    if ($("ctx-menu").classList.contains("open")) {
      closeContextMenu();
      return;
    }
    if (
      $("transitions-popover").classList.contains("open") ||
      $("account-popover").classList.contains("open") ||
      ($("connect-popover") && $("connect-popover").classList.contains("open")) ||
      $("search-suggestions").classList.contains("open")
    ) {
      closePopovers();
      return;
    }
    if (state.npOpen) {
      toggleNowPlaying(false);
      return;
    }
    goBack();
  };

  const handleMouseForward = () => {
    if (state.cinemaOpen || $("modal-backdrop").classList.contains("open")) {
      return;
    }
    closePopovers();
    closeContextMenu();
    closePlaylistContextMenu();
    closeAddToPlaylistPopover();
    goForward();
  };

  let armedSideButton = -1;
  window.addEventListener(
    "mousedown",
    (e) => {
      if (e.button === 3 || e.button === 4) {
        e.preventDefault();
        e.stopPropagation();
        armedSideButton = e.button;
      }
    },
    true
  );
  window.addEventListener(
    "mouseup",
    (e) => {
      if (e.button === 3 || e.button === 4) {
        e.preventDefault();
        e.stopPropagation();
        const shouldFire = armedSideButton === e.button || armedSideButton === -1;
        armedSideButton = -1;
        if (shouldFire) {
          if (e.button === 3) handleMouseBack();
          else handleMouseForward();
        }
      }
    },
    true
  );
  window.addEventListener(
    "auxclick",
    (e) => {
      if (e.button === 3 || e.button === 4) {
        e.preventDefault();
        e.stopPropagation();
      }
    },
    true
  );
  window.addEventListener("blur", () => {
    armedSideButton = -1;
  });

  // ── Delegated LMB Click-and-Drag Horizontal Carousel Scrolling with Inertia (0% Idle CPU) ──
  let carouselDrag = null;
  let suppressCarouselClickUntil = 0;
  const carouselInertia = { el: null, vel: 0, rafId: 0, lastTs: 0 };

  const isHorizontalCarousel = (el) =>
    Boolean(
      el &&
        (el.classList.contains("carousel-grid") || el.classList.contains("track-carousel-grid")) &&
        el.scrollWidth > el.clientWidth + 2
    );

  const cancelCarouselInertia = () => {
    if (carouselInertia.rafId) {
      cancelAnimationFrame(carouselInertia.rafId);
      carouselInertia.rafId = 0;
    }
    carouselInertia.el = null;
    carouselInertia.vel = 0;
    carouselInertia.lastTs = 0;
  };

  const stepCarouselInertia = (now) => {
    carouselInertia.rafId = 0;
    const el = carouselInertia.el;
    if (!el || !el.isConnected || document.hidden) {
      cancelCarouselInertia();
      return;
    }
    if (!carouselInertia.lastTs) carouselInertia.lastTs = now;
    const dtMs = Math.min(40, Math.max(1, now - carouselInertia.lastTs));
    carouselInertia.lastTs = now;

    const prev = el.scrollLeft;
    const step = carouselInertia.vel * dtMs;
    el.scrollLeft = prev - step;
    // Frame-rate-independent exponential glide decay (identical feel on 60/120/144 Hz)
    carouselInertia.vel *= Math.pow(0.92, dtMs / 16.6667);

    const hitBound = Math.abs(el.scrollLeft - prev) < 0.05 && Math.abs(step) > 0.25;
    if (hitBound || Math.abs(carouselInertia.vel) < 0.04) {
      cancelCarouselInertia();
      return;
    }
    carouselInertia.rafId = requestAnimationFrame(stepCarouselInertia);
  };

  const startCarouselInertia = (el, velPxPerMs) => {
    cancelCarouselInertia();
    if (!el || !el.isConnected || Math.abs(velPxPerMs) < 0.08) return;
    carouselInertia.el = el;
    carouselInertia.vel = Math.max(-3.2, Math.min(3.2, velPxPerMs));
    carouselInertia.lastTs = 0;
    carouselInertia.rafId = requestAnimationFrame(stepCarouselInertia);
  };

  const finishCarouselDrag = () => {
    if (!carouselDrag) return;
    const d = carouselDrag;
    carouselDrag = null;
    d.el.classList.remove("is-dragging");
    document.body.classList.remove("carousel-dragging");
    if (d.dragging) {
      suppressCarouselClickUntil = performance.now() + 160;
      const idleMs = performance.now() - d.lastTs;
      if (idleMs <= 75) {
        startCarouselInertia(d.el, d.velPxPerMs);
      }
    }
  };

  document.addEventListener("mousedown", (e) => {
    if (e.button !== 0) return;
    if (e.target.closest("input, textarea, select, button")) return;
    const grid = e.target.closest(".carousel-grid, .track-carousel-grid");
    if (!isHorizontalCarousel(grid)) return;
    cancelCarouselInertia();
    carouselDrag = {
      el: grid,
      startX: e.clientX,
      startY: e.clientY,
      startScrollLeft: grid.scrollLeft,
      dragging: false,
      lockedVertical: false,
      lastX: e.clientX,
      lastTs: performance.now(),
      velPxPerMs: 0,
    };
  });

  window.addEventListener(
    "mousemove",
    (e) => {
      if (!carouselDrag || carouselDrag.lockedVertical) return;
      const dxTotal = e.clientX - carouselDrag.startX;
      const dyTotal = e.clientY - carouselDrag.startY;
      if (!carouselDrag.dragging) {
        if (Math.abs(dyTotal) >= 6 && Math.abs(dyTotal) > Math.abs(dxTotal) * 1.15) {
          carouselDrag.lockedVertical = true;
          return;
        }
        if (Math.abs(dxTotal) < 5) return;
        carouselDrag.dragging = true;
        carouselDrag.el.classList.add("is-dragging");
        document.body.classList.add("carousel-dragging");
        carouselDrag.lastX = e.clientX;
        carouselDrag.lastTs = performance.now();
      }
      carouselDrag.el.scrollLeft = carouselDrag.startScrollLeft - dxTotal;
      const now = performance.now();
      const dt = now - carouselDrag.lastTs;
      if (dt >= 4) {
        const instVel = Math.max(-3.2, Math.min(3.2, (e.clientX - carouselDrag.lastX) / dt));
        carouselDrag.velPxPerMs = carouselDrag.velPxPerMs * 0.62 + instVel * 0.38;
        carouselDrag.lastX = e.clientX;
        carouselDrag.lastTs = now;
      }
    },
    { passive: true }
  );

  window.addEventListener("mouseup", (e) => {
    if (e.button === 0 && carouselDrag) finishCarouselDrag();
  });
  window.addEventListener("blur", finishCarouselDrag);

  document.addEventListener(
    "click",
    (e) => {
      if (performance.now() < suppressCarouselClickUntil) {
        e.preventDefault();
        e.stopPropagation();
      }
    },
    true
  );
  document.addEventListener("dragstart", (e) => {
    if (e.target && e.target.closest && e.target.closest(".carousel-grid, .track-carousel-grid")) {
      e.preventDefault();
    }
  });
  document.addEventListener(
    "wheel",
    (e) => {
      if (
        carouselInertia.rafId &&
        carouselInertia.el &&
        e.target.closest(".carousel-grid, .track-carousel-grid") === carouselInertia.el
      ) {
        cancelCarouselInertia();
      }
    },
    { passive: true }
  );

  const wrapCarousel = (innerHtml) => `<div class="carousel-shell">${innerHtml}</div>`;

  document.querySelectorAll(".nav-item").forEach((el) => {
    el.addEventListener("click", () => navigate(el.dataset.route));
  });

  $("pin-liked").addEventListener("click", () => {
    state.libraryTab = "liked";
    navigate("library");
  });

  let detailReqId = 0;

  const loadRemainingPlaylistPages = async (reqId, id, initialToken) => {
    const seenTokens = new Set();
    let token = initialToken;
    let pageCount = 0;
    const MAX_EXTRA_PAGES = 8;

    while (token && pageCount < MAX_EXTRA_PAGES) {
      if (reqId !== detailReqId) return;
      if (seenTokens.has(token)) break;
      seenTokens.add(token);
      pageCount += 1;

      const existingIds =
        state.detail && state.detail.tracks ? state.detail.tracks.map((t) => t.id) : [];

      const page = await invoke("get_playlist_more", {
        id,
        token,
        existingIds,
      }).catch(() => null);

      if (reqId !== detailReqId || !page) break;

      if (page.tracks && page.tracks.length && state.detail && state.route.name === "detail") {
        const known = new Set(state.detail.tracks.map((t) => t.id));
        let added = 0;
        for (const t of page.tracks) {
          if (!known.has(t.id)) {
            known.add(t.id);
            state.detail.tracks.push(t);
            added += 1;
          }
        }
        if (added > 0 && activeVList && activeVList.container) {
          activeVList.sourceTracks = state.detail.tracks;
          applyLocalFilter();
          const countEl = $("detail-track-count");
          if (countEl) countEl.textContent = `${state.detail.tracks.length} songs`;
        }
      }

      token = page.next_continuation || null;
      if (state.detail) state.detail.next_continuation = token;
    }

    const moreBar = $("playlist-more-bar");
    if (moreBar && reqId === detailReqId) moreBar.classList.add("hidden");
  };

  const openDetail = async (kind, id, push = true) => {
    const reqId = ++detailReqId;
    state.detail = null;
    state.artistSongsExpanded = false;
    navigate("detail", { kind, id }, push);

    // Smart Dynamic Playlists evaluate instantaneously against local SQLite (0 network I/O!)
    if (kind === "playlist" && String(id || "").startsWith("smart:")) {
      try {
        const smartDetail = await invoke("evaluate_smart_playlist", { id });
        if (
          reqId === detailReqId &&
          state.route.name === "detail" &&
          state.route.param &&
          state.route.param.id === id
        ) {
          state.detail = smartDetail;
          renderView();
        }
      } catch (err) {
        if (reqId === detailReqId) showToast(`Smart playlist error: ${err}`);
      }
      return;
    }

    // Instant SQLite cache render (< 20 ms) before live background refresh!
    const cacheCmd =
      kind === "playlist"
        ? "get_cached_playlist"
        : kind === "artist"
        ? "get_cached_artist"
        : kind === "album"
        ? "get_cached_album"
        : null;

    if (cacheCmd) {
      const cached = await invoke(cacheCmd, { id }).catch(() => null);
      if (
        reqId === detailReqId &&
        cached &&
        state.route.name === "detail" &&
        state.route.param &&
        state.route.param.id === id
      ) {
        state.detail = cached;
        renderView();
      }
    }

    const cmd =
      kind === "album"
        ? "get_album"
        : kind === "artist"
        ? "get_artist"
        : kind === "genre"
        ? "get_genre"
        : "get_playlist";
    try {
      const fresh = await invoke(cmd, { id });
      if (
        reqId === detailReqId &&
        state.route.name === "detail" &&
        state.route.param &&
        state.route.param.id === id
      ) {
        // Avoid shrinking a cached full playlist while Page 1 refreshes; merge smoothly!
        if (
          kind === "playlist" &&
          state.detail &&
          state.detail.tracks &&
          fresh.tracks &&
          fresh.next_continuation &&
          state.detail.tracks.length > fresh.tracks.length
        ) {
          const freshIds = new Set(fresh.tracks.map((t) => t.id));
          for (const oldT of state.detail.tracks) {
            if (!freshIds.has(oldT.id)) fresh.tracks.push(oldT);
          }
        }
        // Zero-flicker patch: if cached detail already has identical title, ownership, and track IDs,
        // update state in place (refreshing set_video_id etc.) without tearing down the DOM!
        const prev = state.detail;
        const sameTrackIds =
          prev &&
          prev.id === fresh.id &&
          prev.title === fresh.title &&
          Boolean(prev.is_owned) === Boolean(fresh.is_owned) &&
          (prev.tracks || []).length === (fresh.tracks || []).length &&
          (prev.tracks || []).every((t, idx) => t.id === fresh.tracks[idx].id);

        state.detail = fresh;
        if (sameTrackIds && activeVList) {
          activeVList.sourceTracks = fresh.tracks;
          applyLocalFilter();
        } else {
          renderView();
        }

        // Stream remaining Recap/Mix/Playlist continuation pages smoothly in background!
        if (kind === "playlist" && fresh.next_continuation) {
          loadRemainingPlaylistPages(reqId, id, fresh.next_continuation);
        }
      }
    } catch (err) {
      if (reqId === detailReqId && !state.detail) showToast(`Failed loading ${kind}: ${err}`);
    }
  };

  // ── Data Loaders (Instant SQLite Cache -> Live YTM Network Sync) ─────────────
  let lastHomeLiveSyncMs = 0;
  let lastLibraryLiveSyncMs = 0;
  let homeSyncInFlight = false;
  let librarySyncInFlight = false;

  const homeDataSig = (h) => {
    if (!h) return "";
    const qp = Array.isArray(h.quick_picks) ? h.quick_picks.map((t) => t && t.id).join(",") : "";
    const sh = Array.isArray(h.shelves)
      ? h.shelves.map((s) => `${s.title}:${(s.items || []).map((i) => i && i.id).join(",")}`).join("|")
      : "";
    return `${qp}#${sh}`;
  };

  const libraryDataSig = (lib) => {
    if (!lib) return "";
    const pls = Array.isArray(lib.playlists)
      ? lib.playlists.map((p) => `${p.id}:${p.title}:${p.track_count || 0}`).join(",")
      : "";
    const ls = Array.isArray(lib.liked_songs) ? lib.liked_songs.map((t) => t && t.id).join(",") : "";
    const al = Array.isArray(lib.albums) ? lib.albums.map((a) => a && a.id).join(",") : "";
    const ar = Array.isArray(lib.artists) ? lib.artists.map((a) => a && a.id).join(",") : "";
    return `${lib.authenticated ? 1 : 0}|${pls}|${ls}|${al}|${ar}`;
  };

  const isTypingInInput = () => {
    const ae = document.activeElement;
    return Boolean(ae && (ae.tagName === "INPUT" || ae.tagName === "TEXTAREA" || ae.isContentEditable));
  };

  const hasOpenTvOverlayOrCinema = () =>
    Boolean(
      state.cinemaOpen ||
        document.querySelector(".modal-backdrop.open, .popover.open, #tv-qr-modal:not(.hidden)")
    );

  const rerenderPreservingScrollAndTvFocus = () => {
    const savedScroll = contentEl.scrollTop;
    let tvFocusSnap = null;
    if (isAndroidTv && typeof window.__ytmCaptureTvFocus === "function") {
      tvFocusSnap = window.__ytmCaptureTvFocus();
    }
    renderView();
    contentEl.scrollTop = savedScroll;
    if (isAndroidTv && tvFocusSnap && typeof window.__ytmRestoreTvFocusSilent === "function") {
      window.__ytmRestoreTvFocusSilent(tvFocusSnap);
    }
  };

  const silentSyncHome = async () => {
    if (homeSyncInFlight) return;
    homeSyncInFlight = true;
    try {
      const prevSig = homeDataSig(state.home);
      const fresh = await invoke("fetch_home");
      lastHomeLiveSyncMs = Date.now();
      state.home = fresh;
      if (
        state.route.name === "home" &&
        homeDataSig(fresh) !== prevSig &&
        !isTypingInInput() &&
        (!isAndroidTv || !hasOpenTvOverlayOrCinema())
      ) {
        rerenderPreservingScrollAndTvFocus();
      }
    } catch (_) {
      // Silent background sync: never disrupt user on transient network failure.
    } finally {
      homeSyncInFlight = false;
    }
  };

  const silentSyncLibrary = async () => {
    if (librarySyncInFlight || !(state.auth && state.auth.signed_in)) return;
    librarySyncInFlight = true;
    try {
      const prevSig = libraryDataSig(state.library);
      const fresh = await invoke("fetch_library");
      lastLibraryLiveSyncMs = Date.now();
      state.library = fresh;
      renderSidebarPlaylists();
      refreshLikedCount();
      if (
        state.route.name === "library" &&
        libraryDataSig(fresh) !== prevSig &&
        !isTypingInInput() &&
        (!isAndroidTv || !hasOpenTvOverlayOrCinema())
      ) {
        rerenderPreservingScrollAndTvFocus();
      }
    } catch (_) {
      // Silent background sync: ignore transient network failure.
    } finally {
      librarySyncInFlight = false;
    }
  };

  const loadHome = async (forceLive) => {
    if (!forceLive && !state.home) {
      const cached = await invoke("get_cached_home").catch(() => null);
      if (cached) {
        state.home = cached;
        if (state.route.name === "home") renderView();
      }
    }
    homeSyncInFlight = true;
    try {
      const prevSig = homeDataSig(state.home);
      const fresh = await invoke("fetch_home");
      lastHomeLiveSyncMs = Date.now();
      state.home = fresh;
      if (state.route.name === "home" && (forceLive || homeDataSig(fresh) !== prevSig)) {
        const savedScroll = contentEl.scrollTop;
        renderView();
        if (!forceLive && savedScroll > 0) contentEl.scrollTop = savedScroll;
      }
    } catch (err) {
      if (!state.home) showToast(`Home sync error: ${err}`);
    } finally {
      homeSyncInFlight = false;
    }
  };

  const loadExplore = async (forceLive) => {
    if (!forceLive && !state.explore) {
      const cached = await invoke("get_cached_explore").catch(() => null);
      if (cached) {
        state.explore = cached;
        if (state.route.name === "explore") renderView();
      }
    }
    try {
      state.explore = await invoke("fetch_explore");
      if (state.route.name === "explore") renderView();
    } catch (err) {
      if (!state.explore) showToast(`Explore sync error: ${err}`);
    }
  };

  const triggerPlaylistPrefetch = (id) => {
    if (state.dataSaver || !id || prefetchedPlaylists.has(id)) return;
    prefetchedPlaylists.add(id);
    invoke("prefetch_playlist", { id }).catch(() => {});
  };

  let sidebarPrefetchScheduled = false;
  const prefetchTopSidebarPlaylists = () => {
    if (sidebarPrefetchScheduled || !state.library || !state.library.playlists) return;
    sidebarPrefetchScheduled = true;
    const top = state.library.playlists.slice(0, 4);
    top.forEach((p, idx) => {
      setTimeout(() => triggerPlaylistPrefetch(p.id), 450 + idx * 650);
    });
  };

  // Debounced 150ms hover prefetch on playlist cards and sidebar pins -> instantaneous opens!
  let hoverPrefetchTimer = null;
  let hoverPrefetchId = null;
  document.addEventListener("pointerover", (e) => {
    const el = e.target.closest('[data-open-kind="playlist"][data-open-id]');
    if (!el) return;
    const pid = el.dataset.openId;
    if (!pid || pid === hoverPrefetchId || prefetchedPlaylists.has(pid)) return;
    hoverPrefetchId = pid;
    clearTimeout(hoverPrefetchTimer);
    hoverPrefetchTimer = setTimeout(() => {
      triggerPlaylistPrefetch(pid);
    }, 150);
  });
  document.addEventListener("pointerout", (e) => {
    const el = e.target.closest('[data-open-kind="playlist"][data-open-id]');
    if (!el) return;
    if (el.contains(e.relatedTarget)) return;
    clearTimeout(hoverPrefetchTimer);
    hoverPrefetchId = null;
  });

  const playlistCountLabel = (n) => tr("pl_tracks", "{n} tracks", { n });
  const cleanPlaylistSubtitle = (p) => {
    const n = Number(p && p.track_count);
    if (Number.isFinite(n) && n > 0) return playlistCountLabel(n);
    return tr("pl_playlist", "Playlist");
  };

  const renderLikedPinSub = () => {
    const subEl = $("pin-liked-sub");
    if (!subEl) return;
    const feedN = state.library && Array.isArray(state.library.liked_tracks) ? state.library.liked_tracks.length : 0;
    const n = Math.max(Number(state.likedCount) || 0, feedN);
    subEl.textContent = n > 0 ? playlistCountLabel(n) : tr("nav_auto_playlist", "Auto playlist");
  };

  let lastSidebarPlaylistsKey = "";
  let lastSidebarFullSig = "";

  const renderSidebarPlaylists = () => {
    const host = $("sidebar-user-playlists");
    const isPlaying = Boolean(state.player && state.player.is_playing);
    const signedIn = Boolean(state.auth && state.auth.signed_in);
    const likedCount = state.library && Array.isArray(state.library.liked_songs) ? state.library.liked_songs.length : -1;
    const rawPls = signedIn && state.library && Array.isArray(state.library.playlists) ? state.library.playlists : null;
    const clean = rawPls
      ? rawPls.filter((p) => !isSystemLikedPlaylist(p.id, p.title)).slice(0, 24)
      : [];
    const domKey = signedIn && rawPls
      ? clean
          .map((p) => {
            const collage = playlistCollageCache.get(p.id);
            const colKey = Array.isArray(collage) ? collage.join(",") : "";
            return `${p.id}\u0001${p.title}\u0001${p.artwork_url || ""}\u0001${cleanPlaylistSubtitle(p)}\u0001${p.is_owned ? 1 : 0}\u0001${colKey}`;
          })
          .join("\u0002")
      : "";
    const routeName = state.route ? state.route.name : "";
    const routeParam = state.route && state.route.param != null ? String(state.route.param) : "";
    const fullSig = `${signedIn ? 1 : 0}|${likedCount}|${state.activePlaylistId || ""}|${isPlaying ? 1 : 0}|${routeName}|${routeParam}|${domKey}`;
    if (fullSig === lastSidebarFullSig) {
      return;
    }
    lastSidebarFullSig = fullSig;

    const likedPin = $("pin-liked");
    renderLikedPinSub();
    if (likedPin) {
      const likedActive = state.activePlaylistId === "LM";
      likedPin.classList.toggle("active-playing", likedActive);
      const oldEq = likedPin.querySelector(".pl-pin-eq");
      if (likedActive && !oldEq) {
        likedPin.insertAdjacentHTML(
          "beforeend",
          `<span class="pl-pin-eq"><span class="eq-bars ${isPlaying ? "" : "paused"}"><span></span><span></span><span></span></span></span>`
        );
      } else if (!likedActive && oldEq) {
        oldEq.remove();
      } else if (likedActive && oldEq) {
        const bars = oldEq.querySelector(".eq-bars");
        if (bars) bars.classList.toggle("paused", !isPlaying);
      }
    }
    if (!signedIn || !rawPls) {
      if (lastSidebarPlaylistsKey !== "") {
        lastSidebarPlaylistsKey = "";
        host.innerHTML = "";
      }
      return;
    }

    if (domKey !== lastSidebarPlaylistsKey) {
      lastSidebarPlaylistsKey = domKey;
      host.innerHTML = clean
        .map((p) => {
          const collage = playlistCollageCache.get(p.id);
          const iconHtml = p.artwork_url
            ? `<img src="${esc(upgradeArtworkUrl(p.artwork_url, 120))}" data-gen-title="${esc(p.title)}" data-gen-icon="15" data-gen-pl-id="${esc(p.id)}" loading="lazy" decoding="async" alt="" />`
            : renderGenerativeFallbackHtml(p.title, 15, collage);
          const sub = cleanPlaylistSubtitle(p);
          const isActivePl = state.activePlaylistId === p.id;
          const eqHtml = isActivePl
            ? `<span class="pl-pin-eq"><span class="eq-bars ${isPlaying ? "" : "paused"}"><span></span><span></span><span></span></span></span>`
            : "";
          return `
      <button class="pl-pin ${isActivePl ? "active-playing" : ""}" data-open-kind="playlist" data-open-id="${esc(p.id)}" data-pl-title="${esc(p.title)}" data-pl-owned="${p.is_owned ? "1" : "0"}">
        <div class="pl-pin-icon">${iconHtml}</div>
        <div class="pl-pin-meta">
          <div class="pl-pin-title">${esc(p.title)}</div>
          <div class="pl-pin-sub">${esc(sub)}</div>
        </div>
        ${eqHtml}
      </button>`;
        })
        .join("");
      return;
    }

    // Fast in-place patch: zero DOM rebuild / zero <img> re-decode flicker on play/pause or track change!
    host.querySelectorAll(".pl-pin[data-open-id]").forEach((btn) => {
      const isActivePl = state.activePlaylistId === btn.dataset.openId;
      btn.classList.toggle("active-playing", isActivePl);
      const oldEq = btn.querySelector(".pl-pin-eq");
      if (isActivePl && !oldEq) {
        btn.insertAdjacentHTML(
          "beforeend",
          `<span class="pl-pin-eq"><span class="eq-bars ${isPlaying ? "" : "paused"}"><span></span><span></span><span></span></span></span>`
        );
      } else if (!isActivePl && oldEq) {
        oldEq.remove();
      } else if (isActivePl && oldEq) {
        const bars = oldEq.querySelector(".eq-bars");
        if (bars) bars.classList.toggle("paused", !isPlaying);
      }
    });
  };

  listen("playlist-track-count", (e) => {
    const pl = e.payload;
    if (!pl || !state.library || !Array.isArray(state.library.playlists)) return;
    const hit = state.library.playlists.find((p) => p.id === pl.id);
    if (hit && hit.track_count !== pl.count) {
      hit.track_count = pl.count;
      renderSidebarPlaylists();
    }
  });

  const refreshLikedCount = async () => {
    const d = await invoke("get_cached_playlist", { id: "LM" }).catch(() => null);
    if (d && Array.isArray(d.tracks) && d.tracks.length && !d.next_continuation) {
      state.likedCount = d.tracks.length;
      renderLikedPinSub();
    }
  };

  const loadLibrary = async (forceLive) => {
    if (!forceLive && !state.library) {
      const cached = await invoke("get_cached_library").catch(() => null);
      if (cached && cached.authenticated) {
        state.library = cached;
        renderSidebarPlaylists();
        if (state.route.name === "library") renderView();
      }
    }
    librarySyncInFlight = true;
    try {
      const prevSig = libraryDataSig(state.library);
      const fresh = await invoke("fetch_library");
      lastLibraryLiveSyncMs = Date.now();
      state.library = fresh;
      renderSidebarPlaylists();
      refreshLikedCount();
      prefetchTopSidebarPlaylists();
      if (state.route.name === "library" && (forceLive || libraryDataSig(fresh) !== prevSig)) {
        const savedScroll = contentEl.scrollTop;
        renderView();
        if (!forceLive && savedScroll > 0) contentEl.scrollTop = savedScroll;
      }
    } catch (err) {
      if (!state.library) showToast(`Library sync error: ${err}`);
    } finally {
      librarySyncInFlight = false;
    }
  };

  // ── Virtualized Track List Renderer, Dense Table View Toggle & Instant Local Filter (Ctrl+F) ──
  const getRowHeight = () => (isAndroidTv ? 46 : isAndroidPhone ? 64 : state.compactTable ? 38 : 56);

  const canLocalFilter = () =>
    Boolean(activeVList) &&
    ((state.route.name === "detail" &&
      state.detail &&
      (state.detail.kind === "playlist" || state.detail.kind === "album")) ||
      (state.route.name === "library" &&
        (state.libraryTab === "liked" || state.libraryTab === "history")));

  const renderVListTableHeadHtml = () =>
    state.compactTable
      ? `<div id="vlist-table-head" class="vlist-table-head">
           <span class="th-num">#</span>
           <span>Title &amp; Artist</span>
           <span>Album</span>
           <span>BPM / Key</span>
           <span class="th-dur">Time</span>
           <span></span>
         </div>`
      : `<div id="vlist-table-head" class="vlist-table-head hidden"></div>`;

  const renderLocalFilterBarHtml = (showDensityToggle = true) => `
    <div class="vlist-controls-bar">
      <div id="local-filter-bar" class="local-filter-bar ${state.localFilterOpen || state.localFilter ? "" : "hidden"}">
        <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" style="color:var(--fg-muted);flex-shrink:0">
          <circle cx="11" cy="11" r="7.5" /><path d="M20 20l-4.2-4.2" />
        </svg>
        <input id="local-filter-input" class="local-filter-input" type="text" placeholder="Filter songs in this list (Esc to close)..." value="${esc(state.localFilter)}" autocomplete="off" spellcheck="false" />
        <span id="local-filter-count" class="local-filter-count"></span>
        <button type="button" id="local-filter-clear" class="search-clear" title="Close filter" aria-label="Close filter">&times;</button>
      </div>
      ${
        showDensityToggle
          ? `<button type="button" id="btn-toggle-compact-table" class="view-density-btn ${state.compactTable ? "active" : ""}" title="Toggle Compact Dense Table View" aria-pressed="${state.compactTable ? "true" : "false"}">
               <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round">
                 <line x1="3" y1="6" x2="21" y2="6" />
                 <line x1="3" y1="12" x2="21" y2="12" />
                 <line x1="3" y1="18" x2="21" y2="18" />
               </svg>
               <span>${state.compactTable ? "Compact" : "List"}</span>
             </button>`
          : ""
      }
    </div>
    ${renderVListTableHeadHtml()}`;

  const applyCompactTableUi = (compact, rerender = true) => {
    state.compactTable = Boolean(compact);
    const btn = $("btn-toggle-compact-table");
    if (btn) {
      btn.classList.toggle("active", state.compactTable);
      btn.setAttribute("aria-pressed", String(state.compactTable));
      const span = btn.querySelector("span");
      if (span) span.textContent = state.compactTable ? "Compact" : "List";
    }
    const head = $("vlist-table-head");
    if (head) {
      if (state.compactTable) {
        head.classList.remove("hidden");
        head.innerHTML = `<span class="th-num">#</span><span>Title &amp; Artist</span><span>Album</span><span>BPM / Key</span><span class="th-dur">Time</span><span></span>`;
      } else {
        head.classList.add("hidden");
      }
    }
    if (rerender && activeVList && activeVList.container) {
      activeVList.container.style.height = `${activeVList.tracks.length * getRowHeight()}px`;
      renderVisibleVList(true);
    }
  };

  const applyLocalFilter = () => {
    if (!activeVList || !activeVList.container) return;
    const src = activeVList.sourceTracks || [];
    const q = (state.localFilter || "").trim().toLowerCase();
    const filtered = q
      ? src.filter(
          (t) =>
            (t.title && t.title.toLowerCase().includes(q)) ||
            (t.artist && t.artist.toLowerCase().includes(q)) ||
            (t.album && t.album.toLowerCase().includes(q))
        )
      : src;

    activeVList.tracks = filtered;
    activeVList.container.style.height = `${filtered.length * getRowHeight()}px`;
    const countEl = $("local-filter-count");
    if (countEl) {
      countEl.textContent = q ? `${filtered.length} / ${src.length}` : `${src.length} songs`;
    }
    if (!filtered.length && q) {
      activeVList.container.innerHTML = `<p style="color:var(--fg-muted);padding:16px 4px;">No songs matching "${esc(state.localFilter)}".</p>`;
      activeVList.lastStart = -1;
      activeVList.lastEnd = -1;
    } else {
      renderVisibleVList(true);
    }
  };

  const openLocalFilterBar = () => {
    if (!canLocalFilter()) return;
    state.localFilterOpen = true;
    const bar = $("local-filter-bar");
    const inp = $("local-filter-input");
    if (bar) bar.classList.remove("hidden");
    applyLocalFilter();
    if (inp) {
      inp.focus();
      inp.select();
    }
  };

  const closeLocalFilterBar = () => {
    state.localFilter = "";
    state.localFilterOpen = false;
    const bar = $("local-filter-bar");
    const inp = $("local-filter-input");
    if (inp) {
      inp.value = "";
      inp.blur();
    }
    if (bar) bar.classList.add("hidden");
    applyLocalFilter();
  };

  const wireLocalFilterBar = () => {
    const inp = $("local-filter-input");
    const clr = $("local-filter-clear");
    const densityBtn = $("btn-toggle-compact-table");
    if (inp) {
      inp.addEventListener("input", () => {
        state.localFilter = inp.value;
        applyLocalFilter();
      });
      inp.addEventListener("keydown", (e) => {
        if (e.key === "Escape") {
          e.preventDefault();
          closeLocalFilterBar();
        }
      });
    }
    if (clr) {
      clr.addEventListener("click", closeLocalFilterBar);
    }
    if (densityBtn) {
      densityBtn.addEventListener("click", async () => {
        const next = !state.compactTable;
        applyCompactTableUi(next, true);
        if (state.settings) state.settings.compact_table = next;
        invoke("set_compact_table", { enabled: next }).catch(() => {});
      });
    }
  };

  const mountVirtualizedTracks = (hostEl, tracks, playMode = "queue") => {
    if (!tracks || !tracks.length) {
      hostEl.innerHTML = `<p style="color:var(--fg-muted);padding:16px 4px;">No songs found.</p>`;
      activeVList = null;
      return;
    }
    hostEl.innerHTML = `<div class="vlist-container" style="height:${tracks.length * getRowHeight()}px"></div>`;
    const container = hostEl.firstElementChild;
    activeVList = { container, sourceTracks: tracks, tracks, playMode, lastStart: -1, lastEnd: -1 };
    applyLocalFilter();
  };

  let vlistRenderToken = 0;
  let vlistChunkRaf = 0;

  const renderVListRowHtml = (t, i, rowH, compact, playingId, isPlaying) => {
    const curTrack = state.player && state.player.current_track;
    const active = curTrack ? trackMatchesPlaying(t, curTrack) : t.id === playingId;
    const top = i * rowH;
    const canonAttr = esc(canonTrackKeyJs(t.title, t.artist));
    const artistHtml = t.artist_id
      ? `<span class="tr-artist-link" data-open-kind="artist" data-open-id="${esc(t.artist_id)}">${esc(t.artist)}</span>`
      : `<span class="tr-artist-link" data-search-artist="${esc(t.artist)}">${esc(t.artist)}</span>`;
    const albumHtml =
      t.album && t.album_id
        ? `<span class="tr-artist-link" data-open-kind="album" data-open-id="${esc(t.album_id)}">${esc(t.album)}</span>`
        : esc(t.album || "");
    if (compact) {
      const bpmPills = renderBpmKeyPills(t.bpm, t.camelot_key, true);
      return `
        <div class="track-row compact ${active ? "playing" : ""}" style="position:absolute;left:0;right:0;top:${top}px" data-vidx="${i}" data-track-id="${esc(t.id)}" data-track-canon="${canonAttr}">
          <div class="tr-num">${
            active && isPlaying
              ? `<span class="eq-bars"><span></span><span></span><span></span></span>`
              : i + 1
          }</div>
          <div class="tr-compact-main">
            <span class="tr-title">${esc(t.title)}</span>
            <span class="tr-artist-inline">${artistHtml}</span>
          </div>
          <div class="tr-artist">${albumHtml}</div>
          <div class="tr-bpm-col">${bpmPills}</div>
          <div class="tr-dur">${t.duration_secs ? fmtTime(t.duration_secs) : ""}</div>
          <div class="tr-actions">
            <button class="icon-btn sm ${t.is_liked ? "liked" : ""}" data-like-idx="${i}" title="Like">
              <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.9"><path d="M7 10v12"/><path d="M15 5.88 14 10h5.83a2 2 0 0 1 1.92 2.56l-2.33 8A2 2 0 0 1 17.5 22H4a2 2 0 0 1-2-2v-8a2 2 0 0 1 2-2h2.76a2 2 0 0 0 1.79-1.11L12 2a3.13 3.13 0 0 1 3 3.88Z"/></svg>
            </button>
            <button class="icon-btn sm" data-pladd-idx="${i}" title="Add to playlist...">
              <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round"><path d="M11 6h9M11 12h9M11 18h6"/><path d="M5 6v6M2 9h6"/></svg>
            </button>
            <button class="icon-btn sm" data-qadd-idx="${i}" title="Add to queue">
              <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round"><path d="M12 5v14M5 12h14"/></svg>
            </button>
          </div>
        </div>`;
    }
    return `
        <div class="track-row ${active ? "playing" : ""}" style="position:absolute;left:0;right:0;top:${top}px" data-vidx="${i}" data-track-id="${esc(t.id)}" data-track-canon="${canonAttr}">
          <div class="tr-num">${
            active && isPlaying
              ? `<span class="eq-bars"><span></span><span></span><span></span></span>`
              : i + 1
          }</div>
          <div class="art-box" style="width:40px;height:40px;">
            ${t.artwork_url ? `<img src="${esc(upgradeArtworkUrl(t.artwork_url, isAndroidPhone ? 160 : 120))}" loading="lazy" decoding="async" alt="" />` : ""}
            <div class="art-play-ov">
              <svg width="16" height="16" viewBox="0 0 24 24" fill="#fff"><path d="M8 5v14l11-7z"/></svg>
            </div>
          </div>
          <div class="tr-main" style="min-width:0">
            <div class="tr-title">${esc(t.title)}</div>
            <div class="tr-artist">${artistHtml}</div>
          </div>
          <div class="tr-artist tr-album">${albumHtml}</div>
          <div class="tr-dur">${t.duration_secs ? fmtTime(t.duration_secs) : ""}</div>
          <div class="tr-actions">
            <button class="icon-btn sm ${t.is_liked ? "liked" : ""}" data-like-idx="${i}" title="Like">
              <svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.9"><path d="M7 10v12"/><path d="M15 5.88 14 10h5.83a2 2 0 0 1 1.92 2.56l-2.33 8A2 2 0 0 1 17.5 22H4a2 2 0 0 1-2-2v-8a2 2 0 0 1 2-2h2.76a2 2 0 0 0 1.79-1.11L12 2a3.13 3.13 0 0 1 3 3.88Z"/></svg>
            </button>
            <button class="icon-btn sm" data-pladd-idx="${i}" title="Add to playlist...">
              <svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round"><path d="M11 6h9M11 12h9M11 18h6"/><path d="M5 6v6M2 9h6"/></svg>
            </button>
            <button class="icon-btn sm" data-qadd-idx="${i}" title="Add to queue">
              <svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round"><path d="M12 5v14M5 12h14"/></svg>
            </button>
          </div>
        </div>`;
  };

  const renderVisibleVList = (force = false) => {
    if (!activeVList) return;
    const { container, tracks } = activeVList;
    const rowH = getRowHeight();
    const compact = isAndroidPhone ? false : state.compactTable;
    const rect = container.getBoundingClientRect();
    const viewTop = -rect.top;
    const viewH = contentEl.clientHeight || 720;
    const overscan = isAndroidPhone ? 4 : 8;
    const start = Math.max(0, Math.floor(viewTop / rowH) - overscan);
    const end = Math.min(tracks.length, Math.ceil((viewTop + viewH) / rowH) + overscan);

    if (!force && start === activeVList.lastStart && end === activeVList.lastEnd) return;
    activeVList.lastStart = start;
    activeVList.lastEnd = end;

    if (vlistChunkRaf) {
      cancelAnimationFrame(vlistChunkRaf);
      vlistChunkRaf = 0;
    }
    const token = ++vlistRenderToken;
    const playingId = state.player && state.player.current_track ? state.player.current_track.id : null;
    const isPlaying = Boolean(state.player && state.player.is_playing);

    // Render first 35 visible rows immediately so view transitions stay locked at 60-144 FPS,
    // and stream any remaining rows in chunked rAF batches via DocumentFragment.
    const firstBatchEnd = Math.min(end, start + 35);
    let html = "";
    for (let i = start; i < firstBatchEnd; i++) {
      html += renderVListRowHtml(tracks[i], i, rowH, compact, playingId, isPlaying);
    }
    container.innerHTML = html;
    if (isAndroidTv && typeof window.__ytmRestoreVirtualTrackFocus === "function") {
      window.__ytmRestoreVirtualTrackFocus(container);
    }

    if (firstBatchEnd < end) {
      let cursor = firstBatchEnd;
      const appendBatch = () => {
        vlistChunkRaf = 0;
        if (token !== vlistRenderToken || !activeVList || activeVList.container !== container) return;
        const batchEnd = Math.min(end, cursor + 24);
        let chunkHtml = "";
        for (let i = cursor; i < batchEnd; i++) {
          chunkHtml += renderVListRowHtml(tracks[i], i, rowH, compact, playingId, isPlaying);
        }
        const tpl = document.createElement("template");
        tpl.innerHTML = chunkHtml;
        container.appendChild(tpl.content);
        if (isAndroidTv && typeof window.__ytmRestoreVirtualTrackFocus === "function") {
          window.__ytmRestoreVirtualTrackFocus(container);
        }
        cursor = batchEnd;
        if (cursor < end) {
          vlistChunkRaf = requestAnimationFrame(appendBatch);
        }
      };
      vlistChunkRaf = requestAnimationFrame(appendBatch);
    }
  };

  window.__ytmVListMeta = () =>
    activeVList
      ? {
          total: activeVList.tracks.length,
          rowH: getRowHeight(),
          container: activeVList.container,
        }
      : null;
  window.__ytmVListEnsureRendered = () => {
    if (activeVList) renderVisibleVList(false);
  };

  let scrollRaf = 0;
  contentEl.addEventListener(
    "scroll",
    () => {
      if (!activeVList || scrollRaf) return;
      scrollRaf = requestAnimationFrame(() => {
        scrollRaf = 0;
        renderVisibleVList(false);
      });
    },
    { passive: true }
  );

  // ── Track & Playlist Context Menus + Custom Playlist Picker & Modals ─────────
  const isViewingOwnedPlaylist = () =>
    state.route.name === "detail" &&
    state.detail &&
    state.detail.kind === "playlist" &&
    Boolean(state.detail.is_owned);

  const openContextMenu = (track, x, y, fromDetailRow = false) => {
    if (!track) return;
    closePopovers();
    state.ctxTrack = track;
    $("ctx-like-label").textContent = track.is_liked ? "Remove Like" : "Like Song";
    $("ctx-remove-pl").classList.toggle("hidden", !(fromDetailRow && isViewingOwnedPlaylist()));
    const menu = $("ctx-menu");
    menu.style.left = "0px";
    menu.style.top = "0px";
    menu.classList.add("open");
    menu.setAttribute("aria-hidden", "false");

    const mw = menu.offsetWidth || 226;
    const mh = menu.offsetHeight || 290;
    const cx = Math.min(x, window.innerWidth - mw - 10);
    const cy = Math.min(y, window.innerHeight - mh - 80);
    menu.style.left = `${Math.max(8, cx)}px`;
    menu.style.top = `${Math.max(50, cy)}px`;
  };

  const openPlaylistContextMenu = (pl, x, y) => {
    if (!pl || !pl.id) return;
    closePopovers();
    state.ctxPlaylist = pl;
    const menu = $("pl-ctx-menu");
    const owned = Boolean(pl.isOwned);
    const renameBtn = menu.querySelector('[data-plctx="rename"]');
    const deleteBtn = menu.querySelector('[data-plctx="delete"]');
    const sep = menu.querySelector(".ctx-sep");
    if (renameBtn) renameBtn.classList.toggle("hidden", !owned);
    if (deleteBtn) deleteBtn.classList.toggle("hidden", !owned);
    if (sep) sep.classList.toggle("hidden", !owned);
    menu.style.left = "0px";
    menu.style.top = "0px";
    menu.classList.add("open");
    menu.setAttribute("aria-hidden", "false");

    const mw = menu.offsetWidth || 200;
    const mh = menu.offsetHeight || 150;
    const cx = Math.min(x, window.innerWidth - mw - 10);
    const cy = Math.min(y, window.innerHeight - mh - 80);
    menu.style.left = `${Math.max(8, cx)}px`;
    menu.style.top = `${Math.max(50, cy)}px`;
  };

  const renderAddToPlaylistList = () => {
    const listEl = $("atp-list");
    const filter = ($("atp-filter").value || "").trim().toLowerCase();
    const playlists = (state.library && state.library.playlists) || [];
    const filtered = playlists.filter((p) => {
      if (isSystemLikedPlaylist(p.id, p.title)) return false;
      if (!filter) return true;
      return (p.title || "").toLowerCase().includes(filter);
    });
    if (!filtered.length) {
      listEl.innerHTML = `<div class="atp-empty">${
        playlists.length ? "No matching playlists." : "No playlists yet — create one above!"
      }</div>`;
      return;
    }
    listEl.innerHTML = filtered
      .map(
        (p) => `
      <button class="atp-item" data-atp-id="${esc(p.id)}" data-atp-title="${esc(p.title)}">
        <div class="atp-item-art">
          ${
            p.artwork_url
              ? `<img src="${esc(upgradeArtworkUrl(p.artwork_url, 120))}" loading="lazy" decoding="async" alt="" />`
              : `<svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8"><path d="M9 18V5l12-2v13"/><circle cx="6" cy="18" r="3"/><circle cx="18" cy="16" r="3"/></svg>`
          }
        </div>
        <div class="atp-item-meta">
          <div class="atp-item-title">${esc(p.title)}</div>
          <div class="atp-item-sub">${
            typeof p.track_count === "number" && p.track_count > 0 ? esc(playlistCountLabel(p.track_count)) : esc(tr("pl_playlist", "Playlist"))
          }</div>
        </div>
      </button>`
      )
      .join("");
  };

  const openAddToPlaylistPopover = async (track, anchorX, anchorY) => {
    if (!track) return;
    if (!state.auth.signed_in) {
      showToast("Sign in with Google to add songs to playlists");
      return;
    }
    closePopovers();
    state.atpTrack = track;
    $("atp-track-name").textContent = `${track.title} — ${track.artist}`;
    $("atp-filter").value = "";

    const pop = $("add-to-pl-popover");
    pop.style.left = "0px";
    pop.style.top = "0px";
    pop.classList.add("open");
    pop.setAttribute("aria-hidden", "false");

    if (!state.library) {
      $("atp-list").innerHTML = `<div class="atp-empty">Loading playlists...</div>`;
      loadLibrary(false).then(() => {
        if (state.atpTrack) renderAddToPlaylistList();
      });
    } else {
      renderAddToPlaylistList();
    }

    const pw = pop.offsetWidth || 286;
    const ph = pop.offsetHeight || 360;
    const px = Math.min(anchorX, window.innerWidth - pw - 12);
    const py = Math.min(anchorY, window.innerHeight - ph - 82);
    pop.style.left = `${Math.max(10, px)}px`;
    pop.style.top = `${Math.max(52, py)}px`;
    setTimeout(() => $("atp-filter").focus(), 20);
  };

  const openCreatePlaylistModal = (pendingTrack = null) => {
    if (!state.auth.signed_in) {
      showToast("Sign in with Google to create playlists");
      return;
    }
    closePopovers();
    closeModals();
    state.modalPendingTrack = pendingTrack;
    state.createPrivacy = "PRIVATE";
    $("create-pl-modal-title").textContent = pendingTrack ? "New playlist" : "New playlist";
    $("create-pl-modal-sub").textContent = pendingTrack
      ? `Create a playlist and add "${pendingTrack.title}" to it.`
      : "Synced directly to your YouTube Music account.";
    $("create-pl-title").value = "";
    $("create-pl-desc").value = "";
    document.querySelectorAll("#create-pl-privacy .seg-btn").forEach((b) => {
      b.classList.toggle("active", b.dataset.privacy === "PRIVATE");
    });
    $("create-pl-modal").classList.remove("hidden");
    $("modal-backdrop").classList.add("open");
    $("modal-backdrop").setAttribute("aria-hidden", "false");
    setTimeout(() => $("create-pl-title").focus(), 30);
  };

  const openRenamePlaylistModal = (pl) => {
    if (!pl || !pl.id) return;
    closePopovers();
    closeModals();
    state.modalTargetPl = pl;
    $("rename-pl-input").value = pl.title || "";
    $("rename-pl-modal").classList.remove("hidden");
    $("modal-backdrop").classList.add("open");
    $("modal-backdrop").setAttribute("aria-hidden", "false");
    setTimeout(() => {
      $("rename-pl-input").focus();
      $("rename-pl-input").select();
    }, 30);
  };

  const openDeletePlaylistModal = (pl) => {
    if (!pl || !pl.id) return;
    closePopovers();
    closeModals();
    state.modalTargetPl = pl;
    $("delete-pl-desc").textContent = `Permanently delete "${pl.title}" from your YouTube Music account?`;
    $("delete-pl-modal").classList.remove("hidden");
    $("modal-backdrop").classList.add("open");
    $("modal-backdrop").setAttribute("aria-hidden", "false");
  };

  $("btn-new-playlist-sidebar").addEventListener("click", () => openCreatePlaylistModal(null));
  $("atp-filter").addEventListener("input", renderAddToPlaylistList);
  $("atp-create-new").addEventListener("click", () => {
    const t = state.atpTrack;
    openCreatePlaylistModal(t);
  });

  $("atp-list").addEventListener("click", async (e) => {
    const item = e.target.closest(".atp-item[data-atp-id]");
    if (!item || !state.atpTrack) return;
    const plId = item.dataset.atpId;
    const plTitle = item.dataset.atpTitle || "playlist";
    const track = state.atpTrack;
    closeAddToPlaylistPopover();
    try {
      const addedSetVideoId = await invoke("add_track_to_playlist", { playlistId: plId, track });
      if (state.library && state.library.playlists) {
        const pl = state.library.playlists.find((p) => p.id === plId);
        if (pl) {
          pl.track_count = (pl.track_count || 0) + 1;
          if (!pl.artwork_url && track.artwork_url) pl.artwork_url = track.artwork_url;
          renderSidebarPlaylists();
        }
      }
      if (state.route.name === "detail" && state.detail && state.detail.id === plId) {
        state.detail.tracks.push({
          ...track,
          set_video_id: addedSetVideoId || track.set_video_id || null,
        });
        renderView();
      }
      showToast(`Added to "${plTitle}"`);
    } catch (err) {
      showToast(`Failed adding to playlist: ${err}`);
    }
  });

  $("create-pl-privacy").addEventListener("click", (e) => {
    const btn = e.target.closest(".seg-btn[data-privacy]");
    if (!btn) return;
    state.createPrivacy = btn.dataset.privacy;
    document.querySelectorAll("#create-pl-privacy .seg-btn").forEach((b) => {
      b.classList.toggle("active", b.dataset.privacy === state.createPrivacy);
    });
  });

  const submitCreatePlaylist = async () => {
    const title = ($("create-pl-title").value || "").trim();
    const description = ($("create-pl-desc").value || "").trim();
    if (!title) {
      showToast("Enter a playlist title");
      $("create-pl-title").focus();
      return;
    }
    const btn = $("create-pl-submit");
    btn.disabled = true;
    const pendingTrack = state.modalPendingTrack;
    try {
      const created = await invoke("create_playlist", {
        title,
        description,
        privacy: state.createPrivacy,
      });
      if (!state.library) {
        state.library = {
          authenticated: true,
          liked_tracks: [],
          playlists: [],
          albums: [],
          artists: [],
          history: [],
          from_cache: false,
        };
      }
      state.library.playlists = [created, ...(state.library.playlists || []).filter((p) => p.id !== created.id)];
      if (pendingTrack) {
        await invoke("add_track_to_playlist", { playlistId: created.id, track: pendingTrack });
        created.track_count = 1;
        if (pendingTrack.artwork_url) created.artwork_url = pendingTrack.artwork_url;
      }
      renderSidebarPlaylists();
      if (state.route.name === "library") renderView();
      closeModals();
      showToast(pendingTrack ? `Created "${created.title}" & added song` : `Created playlist "${created.title}"`);
    } catch (err) {
      showToast(`Create playlist failed: ${err}`);
    } finally {
      btn.disabled = false;
    }
  };
  $("create-pl-submit").addEventListener("click", submitCreatePlaylist);
  $("create-pl-title").addEventListener("keydown", (e) => {
    if (e.key === "Enter") {
      e.preventDefault();
      submitCreatePlaylist();
    }
  });

  const submitRenamePlaylist = async () => {
    const target = state.modalTargetPl;
    const newTitle = ($("rename-pl-input").value || "").trim();
    if (!target || !newTitle) return;
    const btn = $("rename-pl-submit");
    btn.disabled = true;
    try {
      await invoke("rename_playlist", { playlistId: target.id, newTitle });
      if (state.library && state.library.playlists) {
        const pl = state.library.playlists.find((p) => p.id === target.id);
        if (pl) pl.title = newTitle;
      }
      if (state.route.name === "detail" && state.detail && state.detail.id === target.id) {
        state.detail.title = newTitle;
        renderView();
      } else if (state.route.name === "library") {
        renderView();
      }
      renderSidebarPlaylists();
      closeModals();
      showToast(`Renamed playlist to "${newTitle}"`);
    } catch (err) {
      showToast(`Rename failed: ${err}`);
    } finally {
      btn.disabled = false;
    }
  };
  $("rename-pl-submit").addEventListener("click", submitRenamePlaylist);
  $("rename-pl-input").addEventListener("keydown", (e) => {
    if (e.key === "Enter") {
      e.preventDefault();
      submitRenamePlaylist();
    }
  });

  $("delete-pl-submit").addEventListener("click", async () => {
    const target = state.modalTargetPl;
    if (!target) return;
    const btn = $("delete-pl-submit");
    btn.disabled = true;
    try {
      await invoke("delete_playlist", { playlistId: target.id });
      if (state.library && state.library.playlists) {
        state.library.playlists = state.library.playlists.filter((p) => p.id !== target.id);
      }
      renderSidebarPlaylists();
      closeModals();
      if (state.route.name === "detail" && state.detail && state.detail.id === target.id) {
        state.libraryTab = "playlists";
        navigate("library");
      } else if (state.route.name === "library") {
        renderView();
      }
      showToast(`Deleted playlist "${target.title}"`);
    } catch (err) {
      showToast(`Delete failed: ${err}`);
    } finally {
      btn.disabled = false;
    }
  });

  $("modal-backdrop").addEventListener("click", (e) => {
    if (e.target === $("modal-backdrop") || e.target.closest(".modal-cancel")) {
      closeModals();
    }
  });

  const COPY_LINK_SVG_13 = `<svg width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M10 13a5 5 0 0 0 7.54.54l3-3a5 5 0 0 0-7.07-7.07l-1.72 1.71"/><path d="M14 11a5 5 0 0 0-7.54-.54l-3 3a5 5 0 0 0 7.07 7.07l1.71-1.71"/></svg>`;
  const COPY_CHECK_SVG_13 = `<svg width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.4" stroke-linecap="round" stroke-linejoin="round"><polyline points="20 6 9 17 4 12"/></svg>`;

  const copyTextToClipboard = async (text) => {
    if (!text) return false;
    try {
      await navigator.clipboard.writeText(text);
      return true;
    } catch {
      try {
        const ta = document.createElement("textarea");
        ta.value = text;
        ta.style.position = "fixed";
        ta.style.left = "-9999px";
        ta.style.top = "0";
        document.body.appendChild(ta);
        ta.focus();
        ta.select();
        const ok = document.execCommand("copy");
        document.body.removeChild(ta);
        return ok !== false;
      } catch {
        return false;
      }
    }
  };

  const isPublicYoutubePlaylistId = (cleanId) => {
    const id = String(cleanId || "").trim();
    if (!id || id.includes(":") || id.toUpperCase() === "LM") return false;
    return /^(PL|OLAK|RDCLAK|RDAMPL|RDAMVM|UU|FL)/i.test(id);
  };

  const buildShareableCollectionUrl = (kind, rawId, tracks = []) => {
    const id = String(rawId || "").trim();
    if (kind === "artist" && id) {
      return `https://music.youtube.com/channel/${encodeURIComponent(id)}`;
    }
    if (kind === "album" && id) {
      const clean = id.replace(/^VL/i, "");
      if (/^OLAK/i.test(clean)) {
        return `https://music.youtube.com/playlist?list=${encodeURIComponent(clean)}`;
      }
      return `https://music.youtube.com/browse/${encodeURIComponent(id)}`;
    }
    const cleanPl = id.replace(/^VL/i, "");
    if (isPublicYoutubePlaylistId(cleanPl)) {
      return `https://music.youtube.com/playlist?list=${encodeURIComponent(cleanPl)}`;
    }
    const ids = [];
    const seen = new Set();
    for (const t of tracks || []) {
      const vid = t && t.id ? String(t.id).trim() : "";
      if (vid && !seen.has(vid)) {
        seen.add(vid);
        ids.push(vid);
        if (ids.length >= 50) break;
      }
    }
    if (ids.length > 0) {
      return `https://www.youtube.com/watch_videos?video_ids=${ids.join(",")}`;
    }
    if (cleanPl) {
      return `https://music.youtube.com/playlist?list=${encodeURIComponent(cleanPl)}`;
    }
    return "";
  };

  document.addEventListener("contextmenu", (e) => {
    const likedPin = e.target.closest("#pin-liked");
    if (likedPin) {
      e.preventDefault();
      openPlaylistContextMenu(
        { id: "LM", title: tr("nav_liked_music", "Liked Music"), isOwned: false },
        e.clientX,
        e.clientY
      );
      return;
    }
    const plEl = e.target.closest(
      '#sidebar-user-playlists .pl-pin[data-open-kind="playlist"], .card[data-open-kind="playlist"]'
    );
    if (plEl && plEl.dataset.openId) {
      const isOwned = state.auth.signed_in && plEl.dataset.plOwned === "1";
      const titleEl = plEl.querySelector(".card-title, .pl-pin-title");
      const title = plEl.dataset.plTitle || (titleEl && titleEl.textContent) || "Playlist";
      e.preventDefault();
      openPlaylistContextMenu(
        { id: plEl.dataset.openId, title, isOwned },
        e.clientX,
        e.clientY
      );
      return;
    }

    const vRow = e.target.closest(".track-row[data-vidx]");
    if (vRow && activeVList) {
      e.preventDefault();
      openContextMenu(activeVList.tracks[Number(vRow.dataset.vidx)], e.clientX, e.clientY, true);
      return;
    }
    const qp = e.target.closest(".qp-row[data-list-key], .track-row[data-list-key]");
    if (qp) {
      const list = window.__ytmLists && window.__ytmLists[qp.dataset.listKey];
      const track = list && list[Number(qp.dataset.listIdx)];
      if (track) {
        e.preventDefault();
        openContextMenu(track, e.clientX, e.clientY, false);
      }
      return;
    }
    const qRow = e.target.closest("[data-qjump]");
    if (qRow && state.player && state.player.queue) {
      const track = state.player.queue[Number(qRow.dataset.qjump)];
      if (track) {
        e.preventDefault();
        openContextMenu(track, e.clientX, e.clientY, false);
      }
    }
  });

  $("pl-ctx-menu").addEventListener("click", async (e) => {
    const item = e.target.closest(".ctx-item[data-plctx]");
    if (!item || !state.ctxPlaylist) return;
    const pl = state.ctxPlaylist;
    const action = item.dataset.plctx;
    closePlaylistContextMenu();

    if (action === "play") {
      if (guardGuestPlayback()) return;
      showToast(`Loading "${pl.title}"...`);
      const detail = await invoke("get_playlist", { id: pl.id }).catch(() => null);
      if (detail && detail.tracks && detail.tracks.length) {
        invoke("play_queue", { tracks: detail.tracks, startIndex: 0 });
      } else {
        showToast("Playlist is empty");
      }
    } else if (action === "copy-link") {
      const cleanPl = String(pl.id || "").replace(/^VL/i, "");
      let url = isPublicYoutubePlaylistId(cleanPl)
        ? buildShareableCollectionUrl("playlist", pl.id)
        : "";
      if (!url) {
        const detail = await invoke("get_playlist", { id: pl.id }).catch(() => null);
        url = buildShareableCollectionUrl("playlist", pl.id, (detail && detail.tracks) || []);
      }
      if (url && (await copyTextToClipboard(url))) {
        showToast(tr("playlist_link_copied", "Playlist link copied"));
      }
    } else if (action === "rename") {
      openRenamePlaylistModal(pl);
    } else if (action === "delete") {
      openDeletePlaylistModal(pl);
    }
  });

  $("ctx-menu").addEventListener("click", async (e) => {
    const item = e.target.closest(".ctx-item");
    if (!item || !state.ctxTrack) return;
    const track = state.ctxTrack;
    const action = item.dataset.ctx;
    const rect = $("ctx-menu").getBoundingClientRect();
    closeContextMenu();

    if (action === "start-radio") {
      if (guardGuestPlayback()) return;
      invoke("play_track_radio", { track });
      showToast(`Starting radio from "${track.title}"`);
    } else if (action === "play-next") {
      if (guardGuestPlayback()) return;
      invoke("play_next", { track });
      showToast(`Playing "${track.title}" next`);
    } else if (action === "add-queue") {
      if (guardGuestPlayback()) return;
      invoke("append_to_queue", { track });
      showToast(`Added "${track.title}" to queue`);
    } else if (action === "add-playlist") {
      openAddToPlaylistPopover(track, rect.left, rect.top);
    } else if (action === "remove-playlist") {
      if (!isViewingOwnedPlaylist()) return;
      const plId = state.detail.id;
      const plTitle = state.detail.title;
      try {
        await invoke("remove_track_from_playlist", {
          playlistId: plId,
          videoId: track.id,
          setVideoId: track.set_video_id || null,
        });
        const idx = state.detail.tracks.findIndex((t) =>
          track.set_video_id ? t.set_video_id === track.set_video_id : t.id === track.id
        );
        if (idx >= 0) {
          state.detail.tracks.splice(idx, 1);
          if (activeVList && activeVList.container) {
            activeVList.sourceTracks = state.detail.tracks;
            applyLocalFilter();
            const countEl = $("detail-track-count");
            if (countEl) countEl.textContent = `${state.detail.tracks.length} songs`;
          } else {
            renderView();
          }
        }
        if (state.library && state.library.playlists) {
          const pl = state.library.playlists.find((p) => p.id === plId);
          if (pl && pl.track_count) {
            pl.track_count = Math.max(0, pl.track_count - 1);
            renderSidebarPlaylists();
          }
        }
        showToast(`Removed "${track.title}" from "${plTitle}"`);
      } catch (err) {
        showToast(`Remove failed: ${err}`);
      }
    } else if (action === "like") {
      const nextLiked = !track.is_liked;
      track.is_liked = nextLiked;
      renderVisibleVList(true);
      invoke("toggle_like", { trackId: track.id, liked: nextLiked })
        .then(() => showToast(nextLiked ? `Liked "${track.title}"` : `Removed like from "${track.title}"`))
        .catch((err) => showToast(`Like failed: ${err}`));
    } else if (action === "go-artist") {
      if (track.artist_id) openDetail("artist", track.artist_id);
      else if (track.artist) runSearch(track.artist);
    } else if (action === "go-album") {
      if (track.album_id) openDetail("album", track.album_id);
      else if (track.album) runSearch(track.album);
      else showToast("No album metadata for this track");
    } else if (action === "copy-link") {
      const url = `https://music.youtube.com/watch?v=${encodeURIComponent(track.id)}`;
      if (await copyTextToClipboard(url)) {
        showToast(tr("track_link_copied", "Track link copied"));
      }
    }
  });

  // ── Stage 2 Controllers: Local Search Palette, Smart Playlists, Duplicates, Export/Import,
  //    History Timeline, Wrapped Stats, New Releases Radar & Audio/Video Switcher ────────────

  let localSearchItems = [];
  let localSearchActiveIdx = 0;

  const renderLocalSearchResults = (res) => {
    const box = $("local-search-results");
    if (!box) return;
    localSearchItems = [];
    localSearchActiveIdx = 0;
    const q = (res && res.query ? res.query : "").trim();
    if (!q) {
      box.innerHTML = `<div class="ls-empty">Type to search instantly across your local library, playlists, albums, artists, and listening history.</div>`;
      return;
    }
    const tracks = (res && res.tracks) || [];
    const playlists = (res && res.playlists) || [];
    const albums = (res && res.albums) || [];
    const artists = (res && res.artists) || [];
    if (!tracks.length && !playlists.length && !albums.length && !artists.length) {
      box.innerHTML = `<div class="ls-empty">No local matches for "${esc(q)}". Press Ctrl+K to search all of YouTube Music.</div>`;
      return;
    }
    let html = "";
    const pushItem = (item) => {
      const idx = localSearchItems.length;
      localSearchItems.push(item);
      return idx;
    };
    if (tracks.length) {
      html += `<div class="ls-section">Songs (${tracks.length})</div>`;
      tracks.slice(0, 18).forEach((t) => {
        const idx = pushItem({ kind: "track", value: t });
        html += `
          <button type="button" class="ls-item ${idx === 0 ? "active" : ""}" data-ls-idx="${idx}">
            <div class="ls-art">${t.artwork_url ? `<img src="${esc(upgradeArtworkUrl(t.artwork_url, 120))}" loading="lazy" decoding="async" alt="" />` : ""}</div>
            <div class="ls-meta">
              <div class="ls-title">${esc(t.title)}</div>
              <div class="ls-sub">${esc(t.artist)}${t.album ? ` · ${esc(t.album)}` : ""}</div>
            </div>
            <span class="ls-tag">${t.duration_secs ? fmtTime(t.duration_secs) : "Song"}</span>
          </button>`;
      });
    }
    if (playlists.length) {
      html += `<div class="ls-section">Playlists (${playlists.length})</div>`;
      playlists.slice(0, 8).forEach((p) => {
        const idx = pushItem({ kind: "playlist", value: p });
        html += `
          <button type="button" class="ls-item ${idx === 0 ? "active" : ""}" data-ls-idx="${idx}">
            <div class="ls-art">${p.artwork_url ? `<img src="${esc(upgradeArtworkUrl(p.artwork_url, 120))}" loading="lazy" decoding="async" alt="" />` : renderGenerativeFallbackHtml(p.title, 14)}</div>
            <div class="ls-meta">
              <div class="ls-title">${esc(p.title)}</div>
              <div class="ls-sub">${esc(p.subtitle || "Playlist")}</div>
            </div>
            <span class="ls-tag">Playlist</span>
          </button>`;
      });
    }
    if (albums.length) {
      html += `<div class="ls-section">Albums (${albums.length})</div>`;
      albums.slice(0, 8).forEach((a) => {
        const idx = pushItem({ kind: "album", value: a });
        html += `
          <button type="button" class="ls-item ${idx === 0 ? "active" : ""}" data-ls-idx="${idx}">
            <div class="ls-art">${a.artwork_url ? `<img src="${esc(upgradeArtworkUrl(a.artwork_url, 120))}" loading="lazy" decoding="async" alt="" />` : ""}</div>
            <div class="ls-meta">
              <div class="ls-title">${esc(a.title)}</div>
              <div class="ls-sub">${esc(a.artist || "Album")}</div>
            </div>
            <span class="ls-tag">Album</span>
          </button>`;
      });
    }
    if (artists.length) {
      html += `<div class="ls-section">Artists (${artists.length})</div>`;
      artists.slice(0, 8).forEach((a) => {
        const idx = pushItem({ kind: "artist", value: a });
        html += `
          <button type="button" class="ls-item ${idx === 0 ? "active" : ""}" data-ls-idx="${idx}">
            <div class="ls-art round">${a.avatar_url ? `<img src="${esc(upgradeArtworkUrl(a.avatar_url, 120))}" loading="lazy" decoding="async" alt="" />` : ""}</div>
            <div class="ls-meta">
              <div class="ls-title">${esc(a.name)}</div>
              <div class="ls-sub">${esc(a.subscribers || "Artist")}</div>
            </div>
            <span class="ls-tag">Artist</span>
          </button>`;
      });
    }
    box.innerHTML = html;
  };

  const updateLocalSearchHighlight = () => {
    const box = $("local-search-results");
    if (!box) return;
    box.querySelectorAll(".ls-item[data-ls-idx]").forEach((el) => {
      const act = Number(el.dataset.lsIdx) === localSearchActiveIdx;
      el.classList.toggle("active", act);
      if (act) el.scrollIntoView({ block: "nearest" });
    });
  };

  const executeLocalSearchItem = (item, appendOnly = false) => {
    if (!item) return;
    closeModals();
    if (item.kind === "track") {
      if (guardGuestPlayback()) return;
      if (appendOnly) {
        invoke("append_to_queue", { track: item.value });
        showToast(`Added "${item.value.title}" to Up Next`);
      } else {
        invoke("play_track_radio", { track: item.value });
      }
    } else if (item.kind === "playlist") {
      openDetail("playlist", item.value.id);
    } else if (item.kind === "album") {
      openDetail("album", item.value.id);
    } else if (item.kind === "artist") {
      openDetail("artist", item.value.id);
    }
  };

  const openLocalSearchModal = () => {
    if (state.cinemaOpen) setCinemaMode(false);
    closePopovers();
    closeModals();
    const modal = $("local-search-modal");
    const inp = $("local-search-input");
    if (!modal || !inp) return;
    inp.value = "";
    renderLocalSearchResults({ query: "", tracks: [], playlists: [], albums: [], artists: [] });
    modal.classList.remove("hidden");
    $("modal-backdrop").classList.add("open");
    $("modal-backdrop").setAttribute("aria-hidden", "false");
    setTimeout(() => inp.focus(), 25);
  };

  let localSearchSeq = 0;
  if ($("local-search-input")) {
    $("local-search-input").addEventListener("input", async (e) => {
      const q = e.target.value;
      const seq = ++localSearchSeq;
      const res = await invoke("search_local_library", { query: q }).catch(() => null);
      if (seq === localSearchSeq && res) renderLocalSearchResults(res);
    });
    $("local-search-input").addEventListener("keydown", (e) => {
      if (e.key === "ArrowDown") {
        if (!localSearchItems.length) return;
        e.preventDefault();
        localSearchActiveIdx = (localSearchActiveIdx + 1) % localSearchItems.length;
        updateLocalSearchHighlight();
      } else if (e.key === "ArrowUp") {
        if (!localSearchItems.length) return;
        e.preventDefault();
        localSearchActiveIdx =
          localSearchActiveIdx <= 0 ? localSearchItems.length - 1 : localSearchActiveIdx - 1;
        updateLocalSearchHighlight();
      } else if (e.key === "Enter") {
        if (!localSearchItems.length) return;
        e.preventDefault();
        executeLocalSearchItem(localSearchItems[localSearchActiveIdx], e.shiftKey);
      } else if (e.key === "Escape") {
        e.preventDefault();
        closeModals();
      }
    });
  }
  if ($("local-search-results")) {
    $("local-search-results").addEventListener("click", (e) => {
      const row = e.target.closest(".ls-item[data-ls-idx]");
      if (!row) return;
      executeLocalSearchItem(localSearchItems[Number(row.dataset.lsIdx)], e.shiftKey);
    });
  }

  // Smart Dynamic Playlists Builder & Helpers
  const loadSmartPlaylists = async () => {
    const list = await invoke("list_smart_playlists").catch(() => []);
    state.smartPlaylists = Array.isArray(list) ? list : [];
    return state.smartPlaylists;
  };

  const describeSmartRuleChips = (rule) => {
    const chips = [];
    if (!rule) return chips;
    if (rule.liked_only) chips.push("Liked Only");
    if (rule.min_play_count) chips.push(`${rule.min_play_count}+ plays`);
    if (rule.min_bpm && rule.max_bpm) chips.push(`${Math.round(rule.min_bpm)}-${Math.round(rule.max_bpm)} BPM`);
    else if (rule.min_bpm) chips.push(`${Math.round(rule.min_bpm)}+ BPM`);
    else if (rule.max_bpm) chips.push(`<= ${Math.round(rule.max_bpm)} BPM`);
    if (rule.text_query) chips.push(`"${rule.text_query}"`);
    const sortMap = {
      most_played: "Most Played",
      recent: "Recent",
      bpm_desc: "BPM Desc",
      bpm_asc: "BPM Asc",
      title: "A-Z",
    };
    chips.push(sortMap[rule.sort_by] || "Most Played");
    return chips;
  };

  const openSmartPlaylistModal = (existing = null) => {
    closePopovers();
    closeModals();
    const modal = $("smart-pl-modal");
    if (!modal) return;
    state.editingSmartPlId = existing ? existing.id : null;
    $("smart-pl-modal-title").textContent = existing ? "Edit Smart Playlist" : "New Smart Playlist";
    $("smart-pl-name").value = existing ? existing.name || "" : "";
    $("smart-pl-desc").value = existing ? existing.description || "" : "";
    const r = (existing && existing.rule) || {};
    $("smart-pl-min-plays").value = r.min_play_count != null ? String(r.min_play_count) : "";
    $("smart-pl-min-bpm").value = r.min_bpm != null ? String(Math.round(r.min_bpm)) : "";
    $("smart-pl-max-bpm").value = r.max_bpm != null ? String(Math.round(r.max_bpm)) : "";
    $("smart-pl-query").value = r.text_query || "";
    $("smart-pl-liked").checked = Boolean(r.liked_only);
    $("smart-pl-sort").value = r.sort_by || "most_played";
    modal.classList.remove("hidden");
    $("modal-backdrop").classList.add("open");
    $("modal-backdrop").setAttribute("aria-hidden", "false");
    setTimeout(() => $("smart-pl-name").focus(), 25);
  };

  if ($("smart-pl-submit")) {
    $("smart-pl-submit").addEventListener("click", async () => {
      const name = ($("smart-pl-name").value || "").trim();
      if (!name) {
        showToast("Enter a smart playlist name");
        $("smart-pl-name").focus();
        return;
      }
      const parseOptNum = (id) => {
        const v = Number($(id).value);
        return $(id).value.trim() !== "" && Number.isFinite(v) && v > 0 ? v : null;
      };
      const def = {
        id: state.editingSmartPlId || "",
        name,
        description: ($("smart-pl-desc").value || "").trim(),
        rule: {
          liked_only: $("smart-pl-liked").checked,
          min_play_count: parseOptNum("smart-pl-min-plays") ? Math.round(parseOptNum("smart-pl-min-plays")) : null,
          min_bpm: parseOptNum("smart-pl-min-bpm"),
          max_bpm: parseOptNum("smart-pl-max-bpm"),
          text_query: ($("smart-pl-query").value || "").trim() || null,
          sort_by: $("smart-pl-sort").value || "most_played",
        },
      };
      try {
        const list = await invoke("save_smart_playlist", { def });
        state.smartPlaylists = Array.isArray(list) ? list : [];
        const savedId = state.editingSmartPlId;
        closeModals();
        showToast(`Saved smart playlist "${name}"`);
        if (savedId && state.route.name === "detail" && state.detail && state.detail.id === savedId) {
          openDetail("playlist", savedId, false);
        } else if (state.route.name === "library") {
          renderView();
        }
      } catch (err) {
        showToast(`Smart playlist error: ${err}`);
      }
    });
  }

  // Playlist Duplicate Detector Modal
  const openDuplicatesModal = async (playlistId, title) => {
    closePopovers();
    closeModals();
    const modal = $("duplicates-modal");
    if (!modal) return;
    state.dupPlaylistId = playlistId;
    state.dupGroups = [];
    $("dup-modal-sub").textContent = `Scanning "${title}" for exact and canonical duplicates...`;
    $("dup-modal-list").innerHTML = `<div class="ls-empty">Scanning tracks...</div>`;
    $("dup-remove-submit").classList.add("hidden");
    modal.classList.remove("hidden");
    $("modal-backdrop").classList.add("open");
    $("modal-backdrop").setAttribute("aria-hidden", "false");
    try {
      const groups = await invoke("find_playlist_duplicates", { playlistId });
      if (state.dupPlaylistId !== playlistId) return;
      state.dupGroups = Array.isArray(groups) ? groups : [];
      if (!state.dupGroups.length) {
        $("dup-modal-sub").textContent = `No duplicates found in "${title}".`;
        $("dup-modal-list").innerHTML = `<div class="ls-empty">Every song in this playlist is unique.</div>`;
        return;
      }
      const totalDups = state.dupGroups.reduce((acc, g) => acc + (g.duplicates ? g.duplicates.length : 0), 0);
      $("dup-modal-sub").textContent = `Found ${totalDups} duplicate ${totalDups === 1 ? "copy" : "copies"} across ${state.dupGroups.length} ${state.dupGroups.length === 1 ? "song" : "songs"}.`;
      $("dup-modal-list").innerHTML = state.dupGroups
        .map(
          (g, gIdx) => `
          <div class="dup-group">
            <div class="dup-keep-row">
              <span class="dup-badge">Keep</span>
              <span class="dup-item-meta">${esc(g.keep.title)} — ${esc(g.keep.artist)}</span>
              <span class="dup-item-dur">${g.keep.duration_secs ? fmtTime(g.keep.duration_secs) : ""}</span>
            </div>
            ${(g.duplicates || [])
              .map(
                (dup, dIdx) => `
                <label class="dup-item-check">
                  <input type="checkbox" checked data-dup-g="${gIdx}" data-dup-d="${dIdx}" />
                  <span class="dup-item-meta">${esc(dup.title)} — ${esc(dup.artist)}</span>
                  <span class="dup-item-dur">${dup.duration_secs ? fmtTime(dup.duration_secs) : ""}</span>
                </label>`
              )
              .join("")}
          </div>`
        )
        .join("");
      $("dup-remove-submit").classList.remove("hidden");
    } catch (err) {
      $("dup-modal-sub").textContent = `Duplicate scan failed: ${err}`;
      $("dup-modal-list").innerHTML = "";
    }
  };

  if ($("dup-remove-submit")) {
    $("dup-remove-submit").addEventListener("click", async () => {
      const pid = state.dupPlaylistId;
      if (!pid || !state.dupGroups.length) return;
      const checked = Array.from($("dup-modal-list").querySelectorAll("input[type='checkbox']:checked"));
      if (!checked.length) {
        showToast("Select at least one duplicate to remove");
        return;
      }
      const btn = $("dup-remove-submit");
      btn.disabled = true;
      btn.textContent = "Removing...";
      let removed = 0;
      for (const box of checked) {
        const g = state.dupGroups[Number(box.dataset.dupG)];
        const t = g && g.duplicates && g.duplicates[Number(box.dataset.dupD)];
        if (!t) continue;
        try {
          await invoke("remove_track_from_playlist", {
            playlistId: pid,
            videoId: t.id,
            setVideoId: t.set_video_id || null,
          });
          removed += 1;
          if (state.detail && state.detail.id === pid && Array.isArray(state.detail.tracks)) {
            const idx = state.detail.tracks.findIndex((x) =>
              t.set_video_id ? x.set_video_id === t.set_video_id : x.id === t.id
            );
            if (idx >= 0) state.detail.tracks.splice(idx, 1);
          }
        } catch {}
      }
      btn.disabled = false;
      btn.textContent = "Remove Selected Duplicates";
      closeModals();
      if (removed > 0) {
        if (state.route.name === "detail" && state.detail && state.detail.id === pid) {
          renderView();
        }
        showToast(`Removed ${removed} duplicate ${removed === 1 ? "track" : "tracks"}`);
      } else {
        showToast("Could not remove selected duplicates");
      }
    });
  }

  // Export Popover & Playlist Import (JSON / CSV / M3U8)
  const openExportPopover = (playlistId, anchorEl) => {
    if (!playlistId || !anchorEl) return;
    const pop = $("export-popover");
    if (!pop) return;
    const wasSame = pop.classList.contains("open") && state.exportTargetId === playlistId;
    closePopovers();
    if (wasSame) return;
    state.exportTargetId = playlistId;
    const r = anchorEl.getBoundingClientRect();
    pop.style.left = `${Math.max(10, Math.min(r.left, window.innerWidth - 196))}px`;
    pop.style.top = `${Math.min(r.bottom + 6, window.innerHeight - 150)}px`;
    pop.classList.add("open");
    pop.setAttribute("aria-hidden", "false");
  };

  if ($("export-popover")) {
    $("export-popover").addEventListener("click", async (e) => {
      const btn = e.target.closest("[data-export-fmt]");
      if (!btn || !state.exportTargetId) return;
      const playlistId = state.exportTargetId;
      const format = btn.dataset.exportFmt;
      closeExportPopover();
      showToast(`Exporting ${format.toUpperCase()}...`);
      try {
        const savedPath = await invoke("export_playlist_file", { playlistId, format });
        const baseName = String(savedPath || "").split(/[\\/]/).pop() || savedPath;
        showToast(`Saved to Downloads: ${baseName}`);
      } catch (err) {
        showToast(`Export failed: ${err}`);
      }
    });
  }

  if ($("import-file-input")) {
    $("import-file-input").addEventListener("change", (e) => {
      const file = e.target.files && e.target.files[0];
      e.target.value = "";
      if (!file) return;
      const ext = (file.name.split(".").pop() || "json").toLowerCase();
      const baseName = file.name.replace(/\.[^.]+$/, "").trim() || "Imported Playlist";
      const reader = new FileReader();
      reader.onload = async () => {
        const content = String(reader.result || "");
        const banner = $("import-progress-banner");
        if (banner) {
          $("imp-title").textContent = `Importing "${baseName}"`;
          $("imp-count").textContent = "Starting...";
          $("imp-sub").textContent = "Resolving tracks on YouTube Music";
          $("imp-progress-fill").style.width = "6%";
          banner.classList.remove("hidden");
        }
        try {
          const res = await invoke("import_playlist_content", {
            name: baseName,
            format: ext,
            content,
          });
          if (banner) banner.classList.add("hidden");
          if (res.playlist_id) {
            showToast(`Imported "${res.name}" (${res.matched_count}/${res.total_entries} matched)`);
            loadLibrary(true);
            openDetail("playlist", res.playlist_id);
          } else if (res.tracks && res.tracks.length) {
            showToast(`Matched ${res.matched_count}/${res.total_entries} songs — starting playback`);
            invoke("play_queue", { tracks: res.tracks, startIndex: 0 });
          } else {
            showToast("No matching tracks found in imported file");
          }
        } catch (err) {
          if (banner) banner.classList.add("hidden");
          showToast(`Import failed: ${err}`);
        }
      };
      reader.readAsText(file);
    });
  }

  // Listening History Timeline, Restore Previous Queue & Local Wrapped Stats Helpers
  const formatHistoryClock = (unixSecs) => {
    const d = new Date((Number(unixSecs) || 0) * 1000);
    return d.toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" });
  };

  const formatHistoryDateBucket = (unixSecs) => {
    const now = new Date();
    const todayStart = new Date(now.getFullYear(), now.getMonth(), now.getDate()).getTime() / 1000;
    const yesterdayStart = todayStart - 86400;
    const weekStart = todayStart - 6 * 86400;
    if (unixSecs >= todayStart) return "Today";
    if (unixSecs >= yesterdayStart) return "Yesterday";
    if (unixSecs >= weekStart) return "This Week";
    return "Earlier";
  };

  const formatDurationHuman = (totalSecs) => {
    const s = Math.max(0, Math.floor(Number(totalSecs) || 0));
    const hrs = Math.floor(s / 3600);
    const mins = Math.floor((s % 3600) / 60);
    if (hrs > 0) return `${hrs}h ${mins}m`;
    if (mins > 0) return `${mins}m`;
    return `${s}s`;
  };

  const historyEntryToTrack = (h) => ({
    id: h.track_id,
    title: h.title,
    artist: h.artist,
    artist_id: null,
    album: h.album || null,
    album_id: null,
    duration_secs: h.duration_secs || 0,
    artwork_url: h.artwork_url || "",
    is_liked: false,
    ambient_rgb: [150, 26, 48],
    ambient_palette: [
      [150, 26, 48],
      [94, 42, 118],
      [24, 52, 92],
    ],
    set_video_id: null,
    bpm: h.bpm >= 45 ? h.bpm : null,
    camelot_key: null,
    gain_db: null,
  });

  const renderHistorySection = (host) => {
    if (!host) return;
    const entries = state.playHistory || [];
    const queues = state.recentQueues || [];
    const rqMenuHtml = queues.length
      ? queues
          .map(
            (q, idx) => `
          <button type="button" class="rq-item" data-rq-restore="${idx}">
            <span class="rq-item-title">${esc(q.title || `Saved Queue ${idx + 1}`)}</span>
            <span class="rq-item-sub">${(q.tracks || []).length} songs · ${formatHistoryDateBucket(q.saved_at)} ${formatHistoryClock(q.saved_at)}</span>
          </button>`
          )
          .join("")
      : `<div class="atp-empty">No previous queues saved yet.</div>`;

    let groupsHtml = "";
    if (!entries.length) {
      groupsHtml = `<div class="empty-card"><h3>No Listening History Yet</h3><p>Songs played for 20 seconds or more are logged locally on your device for your History timeline and Wrapped Stats.</p></div>`;
    } else {
      const buckets = { Today: [], Yesterday: [], "This Week": [], Earlier: [] };
      entries.forEach((entry, idx) => {
        const b = formatHistoryDateBucket(entry.played_at);
        buckets[b].push({ entry, idx });
      });
      window.__ytmLists = window.__ytmLists || {};
      window.__ytmLists.local_history = entries.map(historyEntryToTrack);

      ["Today", "Yesterday", "This Week", "Earlier"].forEach((label) => {
        const items = buckets[label];
        if (!items.length) return;
        groupsHtml += `<div class="history-group-head"><span>${label}</span><span>${items.length}</span></div>`;
        items.forEach(({ entry, idx }) => {
          groupsHtml += `
            <div class="history-row" data-list-key="local_history" data-list-idx="${idx}" data-play-mode="radio">
              <div class="art-box" style="width:40px;height:40px;">
                ${entry.artwork_url ? `<img src="${esc(upgradeArtworkUrl(entry.artwork_url, 120))}" loading="lazy" decoding="async" alt="" />` : ""}
                <div class="art-play-ov"><svg width="16" height="16" viewBox="0 0 24 24" fill="#fff"><path d="M8 5v14l11-7z"/></svg></div>
              </div>
              <div style="min-width:0">
                <div class="tr-title">${esc(entry.title)}</div>
                <div class="tr-artist">${esc(entry.artist)}</div>
              </div>
              <div class="tr-artist">${esc(entry.album || "")}</div>
              <div class="history-time">${formatHistoryClock(entry.played_at)}</div>
              <button type="button" class="icon-btn sm" data-list-qadd-key="local_history" data-list-qadd-idx="${idx}" title="Add to Up Next">
                <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round"><path d="M12 5v14M5 12h14"/></svg>
              </button>
            </div>`;
        });
      });
    }

    host.innerHTML = `
      <div class="history-toolbar">
        <div class="local-filter-bar">
          <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" style="color:var(--fg-muted);flex-shrink:0">
            <circle cx="11" cy="11" r="7.5" /><path d="M20 20l-4.2-4.2" />
          </svg>
          <input id="hist-search-input" class="local-filter-input" type="text" placeholder="Filter listening history..." value="${esc(state.playHistoryQuery)}" autocomplete="off" spellcheck="false" />
        </div>
        <div class="rq-wrap">
          <button type="button" id="btn-restore-queue" class="view-density-btn ${queues.length ? "" : "hidden"}">
            <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><polyline points="1 4 1 10 7 10"/><path d="M3.51 15a9 9 0 1 0 2.13-9.36L1 10"/></svg>
            <span>Restore Previous Queue</span>
          </button>
          <div id="rq-popover" class="rq-popover hidden">${rqMenuHtml}</div>
        </div>
        ${entries.length ? `<button type="button" id="btn-clear-history" class="q-clear-btn">Clear History</button>` : ""}
      </div>
      <div id="history-groups-host">${groupsHtml}</div>`;

    const hInp = $("hist-search-input");
    if (hInp) {
      let histTimer = null;
      hInp.addEventListener("input", () => {
        state.playHistoryQuery = hInp.value;
        clearTimeout(histTimer);
        histTimer = setTimeout(async () => {
          const rows = await invoke("get_play_history", {
            limit: 200,
            query: state.playHistoryQuery || null,
          }).catch(() => []);
          state.playHistory = Array.isArray(rows) ? rows : [];
          if (state.route.name === "library" && state.libraryTab === "history") {
            const caret = hInp.selectionStart;
            renderHistorySection($("lib-body"));
            const nextInp = $("hist-search-input");
            if (nextInp) {
              nextInp.focus();
              if (caret != null) nextInp.setSelectionRange(caret, caret);
            }
          }
        }, 120);
      });
    }
    if ($("btn-restore-queue")) {
      $("btn-restore-queue").addEventListener("click", (e) => {
        e.stopPropagation();
        const pop = $("rq-popover");
        if (pop) pop.classList.toggle("hidden");
      });
    }
    if ($("rq-popover")) {
      $("rq-popover").addEventListener("click", async (e) => {
        const item = e.target.closest("[data-rq-restore]");
        if (!item) return;
        $("rq-popover").classList.add("hidden");
        try {
          const cnt = await invoke("restore_recent_queue", { index: Number(item.dataset.rqRestore) });
          showToast(`Restored previous queue (${cnt} songs)`);
        } catch (err) {
          showToast(`Restore queue failed: ${err}`);
        }
      });
    }
    if ($("btn-clear-history")) {
      $("btn-clear-history").addEventListener("click", async () => {
        await invoke("clear_play_history").catch(() => {});
        state.playHistory = [];
        state.listeningStats = null;
        renderHistorySection($("lib-body"));
        showToast("Cleared local listening history");
      });
    }
  };

  const renderWrappedStatsSection = (host) => {
    if (!host) return;
    const st = state.listeningStats;
    if (!st) {
      host.innerHTML = `<div class="empty-card"><h3>Loading Listening Stats...</h3><p>Computing local Wrapped analytics from SQLite.</p></div>`;
      return;
    }
    const maxArtistPlays = Math.max(1, ...((st.top_artists || []).map((a) => a.play_count)));
    const maxTrackPlays = Math.max(1, ...((st.top_tracks || []).map((t) => t.play_count)));
    const hourly = Array.isArray(st.hourly_activity) && st.hourly_activity.length === 24
      ? st.hourly_activity
      : new Array(24).fill(0);
    const maxHour = Math.max(1, ...hourly);

    window.__ytmLists = window.__ytmLists || {};
    window.__ytmLists.stats_top_tracks = (st.top_tracks || []).map((t) => ({
      id: t.track_id,
      title: t.title,
      artist: t.artist,
      artist_id: null,
      album: t.album || null,
      album_id: null,
      duration_secs: t.duration_secs || 0,
      artwork_url: t.artwork_url || "",
      is_liked: false,
      ambient_rgb: [150, 26, 48],
      ambient_palette: [
        [150, 26, 48],
        [94, 42, 118],
        [24, 52, 92],
      ],
      set_video_id: null,
      bpm: null,
      camelot_key: null,
      gain_db: null,
    }));

    const ranges = [
      ["7d", "7 Days"],
      ["30d", "30 Days"],
      ["all", "All Time"],
    ];

    host.innerHTML = `
      <div class="stats-wrap">
        <div class="stats-head-row">
          <div class="nr-sub">100% private local analytics · Stored on your device</div>
          <div class="stats-range-pills" id="stats-range-pills">
            ${ranges
              .map(
                ([k, lbl]) =>
                  `<button type="button" class="stats-range-btn ${state.statsRange === k ? "active" : ""}" data-stats-range="${k}">${lbl}</button>`
              )
              .join("")}
          </div>
        </div>
        <div class="stats-kpi-grid">
          <div class="stats-kpi-card">
            <div class="stats-kpi-label">Listening Time</div>
            <div class="stats-kpi-val">${formatDurationHuman(st.total_listen_secs)}</div>
            <div class="stats-kpi-sub">${st.total_plays || 0} completed plays</div>
          </div>
          <div class="stats-kpi-card">
            <div class="stats-kpi-label">Unique Tracks</div>
            <div class="stats-kpi-val">${st.unique_tracks || 0}</div>
            <div class="stats-kpi-sub">Distinct songs played</div>
          </div>
          <div class="stats-kpi-card">
            <div class="stats-kpi-label">Unique Artists</div>
            <div class="stats-kpi-val">${st.unique_artists || 0}</div>
            <div class="stats-kpi-sub">Across your sessions</div>
          </div>
          <div class="stats-kpi-card">
            <div class="stats-kpi-label">Average Tempo</div>
            <div class="stats-kpi-val">${st.avg_bpm >= 45 ? `${Math.round(st.avg_bpm)} BPM` : "--"}</div>
            <div class="stats-kpi-sub">Detected across played tracks</div>
          </div>
        </div>
        <div class="stats-cols">
          <div class="stats-panel">
            <div class="stats-panel-title">Top Artists</div>
            ${
              (st.top_artists || []).length
                ? st.top_artists
                    .map((a, idx) => {
                      const pct = Math.max(8, Math.round((a.play_count / maxArtistPlays) * 100));
                      return `
                        <div class="stat-rank-row" data-search-artist="${esc(a.artist)}">
                          <span class="stat-rank-num">${idx + 1}</span>
                          <div class="stat-rank-art round">${a.artwork_url ? `<img src="${esc(upgradeArtworkUrl(a.artwork_url, 120))}" loading="lazy" decoding="async" alt="" />` : ""}</div>
                          <div class="stat-rank-body">
                            <div class="stat-rank-top">
                              <span class="stat-rank-name">${esc(a.artist)}</span>
                              <span class="stat-rank-count">${a.play_count} plays · ${formatDurationHuman(a.listen_secs)}</span>
                            </div>
                            <div class="stat-bar-track"><div class="stat-bar-fill" style="width:${pct}%"></div></div>
                          </div>
                        </div>`;
                    })
                    .join("")
                : `<p style="color:var(--fg-muted);font-size:12.5px;">Play a few songs to see your Top Artists.</p>`
            }
          </div>
          <div class="stats-panel">
            <div class="stats-panel-title">Top Tracks</div>
            ${
              (st.top_tracks || []).length
                ? st.top_tracks
                    .map((t, idx) => {
                      const pct = Math.max(8, Math.round((t.play_count / maxTrackPlays) * 100));
                      return `
                        <div class="stat-rank-row" data-list-key="stats_top_tracks" data-list-idx="${idx}" data-play-mode="radio">
                          <span class="stat-rank-num">${idx + 1}</span>
                          <div class="stat-rank-art">${t.artwork_url ? `<img src="${esc(upgradeArtworkUrl(t.artwork_url, 120))}" loading="lazy" decoding="async" alt="" />` : ""}</div>
                          <div class="stat-rank-body">
                            <div class="stat-rank-top">
                              <span class="stat-rank-name">${esc(t.title)}</span>
                              <span class="stat-rank-count">${t.play_count} plays</span>
                            </div>
                            <div class="stat-bar-track"><div class="stat-bar-fill" style="width:${pct}%"></div></div>
                          </div>
                        </div>`;
                    })
                    .join("")
                : `<p style="color:var(--fg-muted);font-size:12.5px;">Play a few songs to see your Top Tracks.</p>`
            }
          </div>
        </div>
        <div class="stats-panel">
          <div class="stats-panel-title">Activity by Hour</div>
          <div class="hourly-chart">
            ${hourly
              .map((cnt, h) => {
                const hPct = cnt > 0 ? Math.max(8, Math.round((cnt / maxHour) * 100)) : 3;
                return `<div class="hourly-col" title="${h}:00 — ${cnt} plays"><div class="hourly-bar" style="height:${hPct}%;opacity:${cnt > 0 ? 0.92 : 0.2}"></div></div>`;
              })
              .join("")}
          </div>
          <div class="hourly-axis"><span>00:00</span><span>06:00</span><span>12:00</span><span>18:00</span><span>23:00</span></div>
        </div>
      </div>`;

    const rangeWrap = $("stats-range-pills");
    if (rangeWrap) {
      rangeWrap.addEventListener("click", async (e) => {
        const b = e.target.closest("[data-stats-range]");
        if (!b || b.dataset.statsRange === state.statsRange) return;
        state.statsRange = b.dataset.statsRange;
        state.listeningStats = await invoke("get_listening_stats", { range: state.statsRange }).catch(() => null);
        if (state.route.name === "library" && state.libraryTab === "stats") {
          renderWrappedStatsSection($("lib-body"));
        }
      });
    }
  };

  const renderNewReleasesSection = (host) => {
    if (!host) return;
    if (state.newReleasesLoading && !state.newReleases) {
      host.innerHTML = `<div class="empty-card"><h3>Scanning Followed Artists...</h3><p>Checking latest albums and singles from your top artists.</p></div>`;
      return;
    }
    const items = state.newReleases || [];
    host.innerHTML = `
      <div class="nr-toolbar">
        <span class="nr-sub">${items.length ? `${items.length} recent releases from your followed and top artists` : "No new releases found yet"}</span>
        <button type="button" id="btn-refresh-releases" class="view-density-btn" ${state.newReleasesLoading ? "disabled" : ""}>
          <svg width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><polyline points="23 4 23 10 17 10"/><path d="M20.49 15a9 9 0 1 1-2.12-9.36L23 10"/></svg>
          <span>${state.newReleasesLoading ? "Refreshing..." : "Refresh"}</span>
        </button>
      </div>
      ${
        items.length
          ? `<div class="carousel-grid" style="grid-auto-flow:row;grid-template-columns:repeat(auto-fill,minmax(176px,1fr));">${items
              .map(
                (nr) => `
              <div class="card" data-open-kind="album" data-open-id="${esc(nr.id)}">
                <div class="card-art">
                  ${nr.artwork_url ? `<img src="${esc(upgradeArtworkUrl(nr.artwork_url, 226))}" data-gen-title="${esc(nr.title)}" data-gen-icon="32" loading="lazy" decoding="async" alt="" />` : renderGenerativeFallbackHtml(nr.title, 32)}
                  <span class="nr-badge">${esc(nr.year ? `${nr.release_type} · ${nr.year}` : nr.release_type)}</span>
                </div>
                <div class="card-title">${esc(nr.title)}</div>
                <div class="card-sub">${esc(nr.artist)}</div>
              </div>`
              )
              .join("")}</div>`
          : `<div class="empty-card"><h3>New Releases Radar</h3><p>Follow artists on YouTube Music or listen to a few songs so we can track their latest albums and singles.</p></div>`
      }`;
    if ($("btn-refresh-releases")) {
      $("btn-refresh-releases").addEventListener("click", async () => {
        state.newReleasesLoading = true;
        renderNewReleasesSection($("lib-body"));
        const fresh = await invoke("fetch_new_releases", { forceRefresh: true }).catch(() => []);
        state.newReleases = Array.isArray(fresh) ? fresh : [];
        state.newReleasesLoading = false;
        if (state.route.name === "library" && state.libraryTab === "new_releases") {
          renderNewReleasesSection($("lib-body"));
        }
      });
    }
  };

  // Audio / Video Version Switcher (Now Playing & Cinema Mode)
  const detectTrackLooksLikeVideo = (track) => {
    if (!track) return false;
    const art = String(track.artwork_url || "").toLowerCase();
    if (art.includes("ytimg.com/vi/") || art.includes("youtube.com/vi/")) return true;
    return /official\s+(?:music\s+)?video|music\s+video|\bmv\b|live\s+video|visualizer/i.test(track.title || "");
  };

  const renderVersionSwitcher = () => {
    const visible = Boolean(state.altVersionTrack && state.player && state.player.current_track && state.player.current_track.id === state.altVersionForId);
    [$("np-version-switch")].forEach((wrap) => {
      if (!wrap) return;
      wrap.classList.toggle("hidden", !visible);
      if (!visible) return;
      wrap.querySelectorAll(".ver-seg-btn").forEach((b) => {
        const isAct = (b.dataset.verMode === "video") === state.altVersionIsVideo;
        b.classList.toggle("active", isAct);
        b.disabled = false;
      });
    });
  };

  let altVersionReqSeq = 0;
  const checkAlternateTrackVersion = async (track) => {
    state.altVersionTrack = null;
    state.altVersionForId = track ? track.id : null;
    state.altVersionIsVideo = detectTrackLooksLikeVideo(track);
    renderVersionSwitcher();
    if (!track || !track.id) return;
    const seq = ++altVersionReqSeq;
    const alt = await invoke("find_alternate_track_version", { track }).catch(() => null);
    if (seq !== altVersionReqSeq || !state.player || !state.player.current_track || state.player.current_track.id !== track.id) {
      return;
    }
    if (alt && alt.id && alt.id !== track.id) {
      state.altVersionTrack = alt;
      renderVersionSwitcher();
    }
  };

  [$("np-version-switch")].forEach((wrap) => {
    if (!wrap) return;
    wrap.addEventListener("click", (e) => {
      e.stopPropagation();
      if (guardGuestPlayback()) return;
      const btn = e.target.closest(".ver-seg-btn[data-ver-mode]");
      if (!btn || !state.altVersionTrack) return;
      const wantVideo = btn.dataset.verMode === "video";
      if (wantVideo === state.altVersionIsVideo) return;
      const target = state.altVersionTrack;
      state.altVersionTrack = null;
      renderVersionSwitcher();
      if (window.__ytmSetVideoQualityMode) window.__ytmSetVideoQualityMode(wantVideo);
      invoke("switch_track_version", { track: target, manualVideoLock: wantVideo }).catch(() => {});
      showToast(wantVideo ? "Switched to Official Video" : "Switched to Studio Audio");
    });
  });

  // ── View Rendering ───────────────────────────────────────────────────────────
  const CARD_PLAY_FAB_SVG = `<svg width="16" height="16" viewBox="0 0 24 24" fill="currentColor"><path d="M8 5v14l11-7z"/></svg>`;

  const renderCard = (kind, id, title, sub, img, round = false, isOwned = false) => {
    const collage = kind === "playlist" ? playlistCollageCache.get(id) : null;
    const artInner = img
      ? `<img src="${esc(upgradeArtworkUrl(img, 226))}" data-gen-title="${esc(title)}" data-gen-icon="32" data-gen-pl-id="${
          kind === "playlist" ? esc(id) : ""
        }" loading="lazy" decoding="async" alt="" />`
      : renderGenerativeFallbackHtml(title, 32, collage);
    const canPlayDirect = kind === "playlist" || kind === "album";
    const fabHtml = canPlayDirect
      ? `<button type="button" class="card-play-fab" data-card-play-kind="${kind}" data-card-play-id="${esc(id)}" data-card-play-title="${esc(title)}" title="Play ${esc(title)}" aria-label="Play ${esc(title)}">${CARD_PLAY_FAB_SVG}</button>`
      : "";
    return `
    <div class="card" data-open-kind="${kind}" data-open-id="${esc(id)}" ${
      kind === "playlist" ? `data-pl-title="${esc(title)}" data-pl-owned="${isOwned ? "1" : "0"}"` : ""
    }>
      <div class="card-art ${round ? "round" : ""}">
        ${artInner}
        ${fabHtml}
      </div>
      <div class="card-title">${esc(title)}</div>
      <div class="card-sub">${esc(sub || "")}</div>
    </div>`;
  };

  const renderTrackCardList = (tracks, listKey, playMode = "radio", horizontal = false) => {
    window.__ytmLists = window.__ytmLists || {};
    window.__ytmLists[listKey] = tracks;
    const curTrack = state.player && state.player.current_track ? state.player.current_track : null;
    const gridHtml = `
      <div class="${horizontal ? "track-carousel-grid" : "quick-picks-grid"}">
        ${tracks
          .map(
            (t, idx) => `
          <div class="qp-row ${trackMatchesPlaying(t, curTrack) ? "playing" : ""}" data-track-id="${esc(t.id)}" data-track-canon="${esc(canonTrackKeyJs(t.title, t.artist))}" data-list-key="${listKey}" data-list-idx="${idx}" data-play-mode="${playMode}">
            <div class="art-box">
              ${t.artwork_url ? `<img src="${esc(upgradeArtworkUrl(t.artwork_url, isAndroidPhone ? 160 : 120))}" loading="lazy" decoding="async" alt="" />` : ""}
              <div class="art-play-ov">
                <svg width="18" height="18" viewBox="0 0 24 24" fill="#fff"><path d="M8 5v14l11-7z"/></svg>
              </div>
            </div>
            <div class="qp-info">
              <div class="qp-title">${esc(t.title)}</div>
              <div class="qp-sub">${
                t.artist_id
                  ? `<span class="tr-artist-link" data-open-kind="artist" data-open-id="${esc(t.artist_id)}">${esc(t.artist)}</span>`
                  : `<span class="tr-artist-link" data-search-artist="${esc(t.artist)}">${esc(t.artist)}</span>`
              }${t.album ? ` · ${esc(t.album)}` : ""}</div>
            </div>
            <div class="qp-hover-actions">
              <button class="icon-btn sm" data-list-pladd-key="${listKey}" data-list-pladd-idx="${idx}" title="Add to playlist...">
                <svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round"><path d="M12 5v14M5 12h14"/></svg>
              </button>
            </div>
          </div>`
          )
          .join("")}
      </div>`;
    return horizontal ? wrapCarousel(gridHtml) : gridHtml;
  };

  // Defensive Recap filter for Home shelves/cards (Daily Mixes remain prominently visible!)
  const isRecapText = (text) => {
    const low = String(text || "").trim().toLowerCase();
    if (!low) return false;
    return (
      low.includes("recap") ||
      low.includes("підсумки") ||
      low.includes("рікап") ||
      low.includes("рекап") ||
      low.includes("итоги")
    );
  };
  const isRecapPlaylistId = (id) => {
    const s = String(id || "").trim();
    return s.startsWith("LRYR") || s.startsWith("VLLRYR");
  };

  const renderDailyMixCard = (m) => `
    <div class="card daily-mix-card" style="--mix-accent:${esc(m.accent_hex || "#e11d48")}" data-open-kind="playlist" data-open-id="${esc(m.id)}" data-pl-title="${esc(m.title)}" data-pl-owned="0">
      <div class="card-art daily-mix-art">
        ${m.artwork_url ? `<img src="${esc(upgradeArtworkUrl(m.artwork_url, 226))}" loading="lazy" decoding="async" alt="" />` : ""}
        <div class="daily-mix-accent-bar"></div>
        <span class="daily-mix-badge">${esc(m.badge || "Daily Mix")}</span>
        <button type="button" class="card-play-fab" data-card-play-kind="playlist" data-card-play-id="${esc(m.id)}" data-card-play-title="${esc(m.title)}" title="Play ${esc(m.title)}" aria-label="Play ${esc(m.title)}">${CARD_PLAY_FAB_SVG}</button>
      </div>
      <div class="card-title">${esc(m.title)}</div>
      <div class="card-sub">${esc(m.subtitle || "")}</div>
    </div>`;

  const isForgottenFavoritesTitle = (title) => {
    const low = String(title || "").trim().toLowerCase();
    return low.includes("forgotten") || low.includes("забуте") || low.includes("забыт");
  };

  const prevChipSliderRect = Object.create(null);

  const syncChipBarSlider = (barEl, routeKey, instant = false) => {
    if (isAndroidTv || !barEl) return;
    const chips = Array.from(barEl.querySelectorAll(":scope > .chip"));
    const active = chips.find((c) => c.classList.contains("active"));
    if (!active || chips.length < 2) {
      barEl.classList.remove("has-slider");
      const old = barEl.querySelector(":scope > .chip-slider");
      if (old) old.remove();
      return;
    }
    // Verify single-row layout (if wrapped onto 2+ rows, fall back cleanly to standard `.chip.active`).
    const firstTop = chips[0].offsetTop;
    const isWrapped = chips.some((c) => Math.abs(c.offsetTop - firstTop) > 4);
    if (isWrapped) {
      barEl.classList.remove("has-slider");
      const old = barEl.querySelector(":scope > .chip-slider");
      if (old) old.remove();
      return;
    }
    let slider = barEl.querySelector(":scope > .chip-slider");
    if (!slider) {
      slider = document.createElement("span");
      slider.className = "chip-slider";
      slider.setAttribute("aria-hidden", "true");
      barEl.insertBefore(slider, barEl.firstChild);
    }
    barEl.classList.add("has-slider");
    const target = {
      x: active.offsetLeft,
      y: active.offsetTop,
      w: active.offsetWidth,
      h: active.offsetHeight,
    };
    const prev = !instant && routeKey ? prevChipSliderRect[routeKey] : null;
    if (prev && (prev.x !== target.x || prev.w !== target.w)) {
      slider.style.transition = "none";
      slider.style.width = `${prev.w}px`;
      slider.style.height = `${prev.h}px`;
      slider.style.transform = `translate3d(${prev.x}px, ${prev.y}px, 0)`;
      void slider.offsetWidth;
      slider.style.transition = "";
      requestAnimationFrame(() => {
        slider.style.width = `${target.w}px`;
        slider.style.height = `${target.h}px`;
        slider.style.transform = `translate3d(${target.x}px, ${target.y}px, 0)`;
      });
    } else {
      slider.style.transition = "none";
      slider.style.width = `${target.w}px`;
      slider.style.height = `${target.h}px`;
      slider.style.transform = `translate3d(${target.x}px, ${target.y}px, 0)`;
      requestAnimationFrame(() => {
        slider.style.transition = "";
      });
    }
    if (routeKey) prevChipSliderRect[routeKey] = target;
  };

  const prepareCoverFadeIn = (root) => {
    if (isAndroidTv || !root) return;
    const imgs = root.querySelectorAll("img");
    for (let i = 0; i < imgs.length; i++) {
      const img = imgs[i];
      // Cached / already-decoded image -> instant paint, ZERO flicker!
      if (img.complete && img.naturalWidth > 0) continue;
      if (img.dataset.fadeWired === "1") continue;
      img.dataset.fadeWired = "1";
      img.classList.add("art-fade-pending");
      const reveal = () => {
        img.classList.remove("art-fade-pending");
        img.classList.add("art-fade-ready");
      };
      img.addEventListener("load", reveal, { once: true });
      img.addEventListener("error", reveal, { once: true });
    }
  };

  let clearActiveCardGlow = () => {};
  let tvHomeBatchToken = 0;

  const renderViewInner = () => {
    tvHomeBatchToken++;
    window.__ytmLists = {};
    activeVList = null;
    state.vimFocusIdx = -1;
    const r = state.route;

    if (r.name === "home") {
      homeRenderedTrackSeq = lastPlayedTrackSeq;
      if (!state.home) {
        viewRoot.innerHTML = `<div class="empty-card"><h3>${esc(tr("loading_ytm", "Loading YouTube Music..."))}</h3><p>${esc(tr("loading_ytm_sub", "Fetching live catalog directly from Rust backend."))}</p></div>`;
        return;
      }
      const hidden = new Set(state.hiddenHomeSections || []);
      const homeChunks = [];
      if (!hidden.has("quick_picks") && state.home.quick_picks && state.home.quick_picks.length) {
        const qpList = isAndroidTv ? state.home.quick_picks.slice(0, 12) : state.home.quick_picks;
        homeChunks.push(`
          <div class="section-head">
            <div>
              <div class="section-kicker">${esc(state.auth.signed_in ? tr("kicker_start_radio", "START RADIO FROM A SONG") : tr("kicker_live_ytm", "LIVE YOUTUBE MUSIC"))}</div>
              <h1 class="section-title">${esc(tr("home_quick_picks", "Quick picks"))}</h1>
            </div>
          </div>
          ${renderTrackCardList(qpList, "home_qp", "radio", true)}`);
      }

      if (!hidden.has("daily_mixes") && state.home.daily_mixes && state.home.daily_mixes.length) {
        const dmList = isAndroidTv ? state.home.daily_mixes.slice(0, 8) : state.home.daily_mixes;
        homeChunks.push(`
          <div class="section-head">
            <div>
              <div class="section-kicker">${esc(tr("kicker_refreshed_daily", "MADE FOR YOUR TASTE · REFRESHED DAILY"))}</div>
              <h2 class="section-title">${esc(tr("home_daily_mixes", "Daily Mixes For You"))}</h2>
            </div>
          </div>
          ${wrapCarousel(`<div class="carousel-grid daily-mix-grid">${dmList.map(renderDailyMixCard).join("")}</div>`)}`);
      }

      const maxTvShelves = isAndroidTv ? 6 : 999;
      const maxTvShelfItems = isAndroidTv ? 12 : 999;
      let renderedShelves = 0;
      (state.home.shelves || []).forEach((shelf, sIdx) => {
        if (renderedShelves >= maxTvShelves) return;
        if (isRecapText(shelf.title)) return;
        const isForgotten = isForgottenFavoritesTitle(shelf.title);
        if (isForgotten && hidden.has("forgotten_favorites")) return;
        if (!isForgotten && hidden.has("discovery_shelves")) return;
        const cleanPlaylists = (shelf.playlists || []).filter(
          (p) => !isRecapPlaylistId(p.id) && !isRecapText(p.title) && !isRecapText(p.subtitle)
        );
        if (shelf.kind === "playlists" && !cleanPlaylists.length) return;
        let bodyHtml = "";
        if (shelf.kind === "tracks" && shelf.tracks.length) {
          bodyHtml = renderTrackCardList(shelf.tracks.slice(0, isAndroidTv ? 12 : 20), `home_s_${sIdx}`, "radio", true);
        } else if (shelf.kind === "albums" && shelf.albums.length) {
          bodyHtml = wrapCarousel(`<div class="carousel-grid">${shelf.albums
            .slice(0, maxTvShelfItems)
            .map((a) => renderCard("album", a.id, a.title, a.artist, a.artwork_url))
            .join("")}</div>`);
        } else if (shelf.kind === "playlists" && cleanPlaylists.length) {
          bodyHtml = wrapCarousel(`<div class="carousel-grid">${cleanPlaylists
            .slice(0, maxTvShelfItems)
            .map((p) => renderCard("playlist", p.id, p.title, p.subtitle, p.artwork_url))
            .join("")}</div>`);
        } else if (shelf.kind === "artists" && shelf.artists.length) {
          bodyHtml = wrapCarousel(`<div class="carousel-grid">${shelf.artists
            .slice(0, maxTvShelfItems)
            .map((a) => renderCard("artist", a.id, a.name, a.subscribers || "Artist", a.avatar_url, true))
            .join("")}</div>`);
        }
        if (!bodyHtml) return;
        renderedShelves++;
        homeChunks.push(`<div class="section-head"><div><h2 class="section-title">${esc(shelf.title)}</h2></div></div>${bodyHtml}`);
      });

      if (!homeChunks.length) {
        viewRoot.innerHTML = `<div class="empty-card"><h3>Home sections hidden</h3><p>Re-enable Home Sections in Settings.</p></div>`;
        syncVisiblePlayingRows();
        return;
      }

      if (isAndroidTv && homeChunks.length > 3) {
        // Mount Home in 2 DocumentFragment micro-batches (top 3 above-the-fold shelves now,
        // remaining shelves next frame) so initial Home paint & tab switches NEVER cause a 800ms Davey!
        const batchToken = tvHomeBatchToken;
        const tpl1 = document.createElement("template");
        tpl1.innerHTML = homeChunks.slice(0, 3).join("");
        viewRoot.replaceChildren(tpl1.content);
        syncVisiblePlayingRows();

        const restHtml = homeChunks.slice(3).join("");
        requestAnimationFrame(() => {
          if (batchToken !== tvHomeBatchToken || state.route.name !== "home") return;
          const tpl2 = document.createElement("template");
          tpl2.innerHTML = restHtml;
          viewRoot.appendChild(tpl2.content);
          syncVisiblePlayingRows();
        });
        return;
      }

      viewRoot.innerHTML = homeChunks.join("");
      syncVisiblePlayingRows();
      return;
    }

    if (r.name === "explore") {
      if (!state.explore) {
        viewRoot.innerHTML = `<div class="empty-card"><h3>Loading Explore...</h3><p>Fetching real YouTube Music charts, new releases, and moods.</p></div>`;
        return;
      }
      const ex = state.explore;
      let html = "";
      if (ex.new_albums && ex.new_albums.length) {
        html += `<div class="section-head"><h1 class="section-title">New albums &amp; singles</h1></div>
          ${wrapCarousel(`<div class="carousel-grid">${ex.new_albums
            .map((a) => renderCard("album", a.id, a.title, a.artist, a.artwork_url))
            .join("")}</div>`)}`;
      }
      if (ex.genres && ex.genres.length) {
        html += `<div class="section-head"><h2 class="section-title">Moods &amp; genres</h2></div>
          <div class="genre-grid">${ex.genres
            .slice(0, 24)
            .map(
              (g) =>
                `<button class="genre-pill" style="border-left-color:${esc(g.color_hex)}" data-open-kind="genre" data-open-id="${esc(g.id)}">${esc(g.name)}</button>`
            )
            .join("")}</div>`;
      }
      if (ex.top_tracks && ex.top_tracks.length) {
        html += `<div class="section-head"><h2 class="section-title">Top charts</h2></div>
          ${renderTrackCardList(ex.top_tracks.slice(0, 16), "explore_top")}`;
      }
      if (ex.playlists && ex.playlists.length) {
        html += `<div class="section-head"><h2 class="section-title">Featured playlists</h2></div>
          ${wrapCarousel(`<div class="carousel-grid">${ex.playlists
            .map((p) => renderCard("playlist", p.id, p.title, p.subtitle, p.artwork_url))
            .join("")}</div>`)}`;
      }
      viewRoot.innerHTML = html;
      return;
    }

    if (r.name === "library") {
      const signedIn = Boolean(state.auth.signed_in);
      const cleanLibPlaylists = ((state.library && state.library.playlists) || []).filter(
        (p) => !isSystemLikedPlaylist(p.id, p.title)
      );
      const tabs = signedIn
        ? [
            ["liked", `Liked Songs (${state.library ? state.library.liked_tracks.length : 0})`],
            ["playlists", `Playlists (${cleanLibPlaylists.length})`],
            ["albums", `Albums (${state.library ? state.library.albums.length : 0})`],
            ["artists", `Artists (${state.library ? state.library.artists.length : 0})`],
            ["history", "History"],
            ["stats", "Stats"],
            ["new_releases", "New Releases"],
          ]
        : [
            ["liked", "Liked Songs"],
            ["history", "History"],
            ["stats", "Stats"],
          ];
      if (!tabs.some(([id]) => id === state.libraryTab)) {
        state.libraryTab = tabs[0][0];
      }

      viewRoot.innerHTML = `
        <div class="section-head">
          <h1 class="section-title">Library</h1>
          <div class="lib-header-actions">
            <button type="button" class="btn-secondary" id="btn-lib-local-search" title="Instant Local Library Search (Ctrl+Shift+F)">
              <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round"><circle cx="11" cy="11" r="7.5" /><path d="M20 20l-4.2-4.2" /></svg>
              <span>Search Local</span>
            </button>
            <button type="button" class="btn-secondary" id="btn-lib-import" title="Import playlist (.json, .csv, .m3u8)">
              <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M21 15v4a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-4"/><polyline points="17 8 12 3 7 8"/><line x1="12" y1="3" x2="12" y2="15"/></svg>
              <span>Import</span>
            </button>
            ${
              signedIn
                ? `<button type="button" class="btn-secondary" id="btn-new-playlist-lib">
                     <svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.2" stroke-linecap="round"><path d="M12 5v14M5 12h14"/></svg>
                     <span>New playlist</span>
                   </button>`
                : ""
            }
          </div>
        </div>
        <div class="chip-bar">
          ${tabs
            .map(
              ([id, label]) =>
                `<button class="chip ${state.libraryTab === id ? "active" : ""}" data-libtab="${id}">${esc(label)}</button>`
            )
            .join("")}
        </div>
        ${signedIn && state.library && state.libraryTab === "liked" ? renderLocalFilterBarHtml(true) : ""}
        <div id="lib-body"></div>`;

      if ($("btn-lib-local-search")) $("btn-lib-local-search").addEventListener("click", openLocalSearchModal);
      if ($("btn-lib-import")) {
        $("btn-lib-import").addEventListener("click", () => {
          if ($("import-file-input")) $("import-file-input").click();
        });
      }
      const btnNewLib = $("btn-new-playlist-lib");
      if (btnNewLib) btnNewLib.addEventListener("click", () => openCreatePlaylistModal(null));

      const body = $("lib-body");
      if (state.libraryTab === "history") {
        Promise.all([
          invoke("get_play_history", { limit: 200, query: state.playHistoryQuery || null }).catch(() => []),
          invoke("get_recent_queues").catch(() => []),
        ]).then(([rows, queues]) => {
          state.playHistory = Array.isArray(rows) ? rows : [];
          state.recentQueues = Array.isArray(queues) ? queues : [];
          if (state.route.name === "library" && state.libraryTab === "history") {
            renderHistorySection($("lib-body"));
          }
        });
        renderHistorySection(body);
        return;
      }

      if (state.libraryTab === "stats") {
        invoke("get_listening_stats", { range: state.statsRange })
          .then((st) => {
            state.listeningStats = st;
            if (state.route.name === "library" && state.libraryTab === "stats") {
              renderWrappedStatsSection($("lib-body"));
            }
          })
          .catch(() => {});
        renderWrappedStatsSection(body);
        return;
      }

      if (!signedIn) {
        body.innerHTML = `
          <div class="empty-card">
            <h3>Your YouTube Music Library</h3>
            <p>Sign in with your Google Account to sync Liked Songs, Playlists, Saved Albums, Artists, and New Releases. Your local History and Wrapped Stats tabs remain available anytime.</p>
            <button class="btn-primary" id="btn-lib-signin">Sign in with Google</button>
          </div>`;
        const b = $("btn-lib-signin");
        if (b) b.addEventListener("click", () => invoke("open_google_login").catch((err) => showToast(`Sign-in error: ${err}`)));
        return;
      }

      if (!state.library) {
        body.innerHTML = `<div class="empty-card"><h3>Syncing your library...</h3><p>Loading your real YouTube Music playlists and liked songs.</p></div>`;
        return;
      }

      if (state.libraryTab === "liked") {
        const ctrlBar = viewRoot.querySelector(".vlist-controls-bar");
        if (ctrlBar && state.library.liked_tracks.length) {
          ctrlBar.insertAdjacentHTML(
            "beforeend",
            `<button type="button" id="btn-lib-export-liked" class="view-density-btn" title="Export Liked Songs">
               <svg width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M21 15v4a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-4"/><polyline points="7 10 12 15 17 10"/><line x1="12" y1="15" x2="12" y2="3"/></svg>
               <span>Export</span>
             </button>`
          );
          $("btn-lib-export-liked").addEventListener("click", (e) => {
            e.stopPropagation();
            openExportPopover("LM", e.currentTarget);
          });
        }
        mountVirtualizedTracks(body, state.library.liked_tracks);
        wireLocalFilterBar();
      } else if (state.libraryTab === "playlists") {
        const renderPlaylistsAndSmart = () => {
          const smarts = state.smartPlaylists || [];
          body.innerHTML = `
            <div class="smart-shelf-head">
              <span class="smart-shelf-title">Smart Dynamic Playlists</span>
              <button type="button" id="btn-new-smart-pl" class="view-density-btn">
                <svg width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.2" stroke-linecap="round"><path d="M12 5v14M5 12h14"/></svg>
                <span>New Smart Playlist</span>
              </button>
            </div>
            <div class="smart-pl-grid">
              ${smarts
                .map(
                  (sp) => `
                <div class="smart-pl-card" data-open-kind="playlist" data-open-id="${esc(sp.id)}">
                  <div class="smart-pl-top">
                    <span class="smart-pl-kicker">
                      <svg width="12" height="12" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round"><polygon points="13 2 3 14 12 14 11 22 21 10 12 10 13 2"/></svg>
                      Smart Rule
                    </span>
                  </div>
                  <div class="smart-pl-name">${esc(sp.name)}</div>
                  <div class="smart-pl-desc">${esc(sp.description || "Dynamically generated from your library & history")}</div>
                  <div class="smart-pl-chips">
                    ${describeSmartRuleChips(sp.rule)
                      .map((c) => `<span class="smart-rule-chip">${esc(c)}</span>`)
                      .join("")}
                  </div>
                </div>`
                )
                .join("")}
            </div>
            <div class="smart-shelf-head"><span class="smart-shelf-title">Your Playlists</span></div>
            <div class="carousel-grid" style="grid-auto-flow:row;grid-template-columns:repeat(auto-fill,minmax(176px,1fr));">${cleanLibPlaylists
              .map((p) => renderCard("playlist", p.id, p.title, p.subtitle, p.artwork_url, false, Boolean(p.is_owned)))
              .join("")}</div>`;
          if ($("btn-new-smart-pl")) {
            $("btn-new-smart-pl").addEventListener("click", () => openSmartPlaylistModal(null));
          }
        };
        if (state.smartPlaylists && state.smartPlaylists.length) {
          renderPlaylistsAndSmart();
        }
        loadSmartPlaylists().then(() => {
          if (state.route.name === "library" && state.libraryTab === "playlists") {
            renderPlaylistsAndSmart();
          }
        });
      } else if (state.libraryTab === "albums") {
        body.innerHTML = `<div class="carousel-grid" style="grid-auto-flow:row;grid-template-columns:repeat(auto-fill,minmax(176px,1fr));">${state.library.albums
          .map((a) => renderCard("album", a.id, a.title, a.artist, a.artwork_url))
          .join("")}</div>`;
      } else if (state.libraryTab === "artists") {
        body.innerHTML = `<div class="carousel-grid" style="grid-auto-flow:row;grid-template-columns:repeat(auto-fill,minmax(176px,1fr));">${state.library.artists
          .map((a) => renderCard("artist", a.id, a.name, a.subscribers || "Artist", a.avatar_url, true))
          .join("")}</div>`;
      } else if (state.libraryTab === "new_releases") {
        if (!state.newReleases && !state.newReleasesLoading) {
          state.newReleasesLoading = true;
          invoke("fetch_new_releases", { forceRefresh: false })
            .then((items) => {
              state.newReleases = Array.isArray(items) ? items : [];
              state.newReleasesLoading = false;
              if (state.route.name === "library" && state.libraryTab === "new_releases") {
                renderNewReleasesSection($("lib-body"));
              }
            })
            .catch(() => {
              state.newReleasesLoading = false;
              if (state.route.name === "library" && state.libraryTab === "new_releases") {
                renderNewReleasesSection($("lib-body"));
              }
            });
        }
        renderNewReleasesSection(body);
      }
      return;
    }

    if (r.name === "search") {
      if (isAndroidTv) {
        const curQuery = (r.param && String(r.param).trim()) || (state.search && state.search.query) || "";
        const recents = Array.isArray(recentSearchesCache) ? recentSearchesCache.slice(0, 8) : [];

        const renderTvPillsHtml = (items, kind = "recent") => {
          const list = Array.isArray(items) ? items.filter(Boolean).slice(0, kind === "suggestion" ? 6 : 8) : [];
          if (!list.length) return "";
          const prefixIcon =
            kind === "suggestion"
              ? `<svg width="11" height="11" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.2" stroke-linecap="round" aria-hidden="true"><circle cx="11" cy="11" r="7.5"/><path d="M20 20l-4.2-4.2"/></svg>`
              : `<svg width="11" height="11" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.1" stroke-linecap="round" aria-hidden="true"><circle cx="12" cy="12" r="9"/><polyline points="12 7 12 12 15.5 14"/></svg>`;
          return list
            .map(
              (term) =>
                `<button type="button" class="tv-recent-chip" data-tv-recent="${esc(term)}">${prefixIcon}<span>${esc(term)}</span></button>`
            )
            .join("");
        };

        const renderTvEmptyBodyHtml = () => {
          const picks =
            state.home && Array.isArray(state.home.quick_picks) && state.home.quick_picks.length
              ? state.home.quick_picks.slice(0, 12)
              : state.home && Array.isArray(state.home.shelves)
              ? (state.home.shelves.find((s) => s.kind === "tracks" && s.tracks && s.tracks.length)?.tracks || []).slice(0, 12)
              : [];
          if (picks.length) {
            return `<div class="section-head"><h2 class="section-title">Recommended for You</h2></div>
              ${renderTrackCardList(picks, "tv_search_recommended", "radio", true)}`;
          }
          return `<div class="empty-card"><h3>Search YouTube Music</h3><p>Type a song, artist, album, or playlist above — or search from your Phone Remote.</p></div>`;
        };

        const renderTvInstantBodyHtml = (typed, instant) => {
          const topArtist = instant && instant.top_artist ? instant.top_artist : null;
          const songs = instant && Array.isArray(instant.songs) ? instant.songs.slice(0, 12) : [];
          if (!topArtist && !songs.length) {
            return `<div class="empty-card"><h3>Press Search for "${esc(typed)}"</h3><p>Or pick a suggestion above to browse full results.</p></div>`;
          }
          window.__ytmLists = window.__ytmLists || {};
          window.__ytmLists.tv_instant_songs = songs;
          const curTrack = state.player && state.player.current_track ? state.player.current_track : null;
          let itemsHtml = "";
          if (topArtist && topArtist.id) {
            itemsHtml += renderCard(
              "artist",
              topArtist.id,
              topArtist.name,
              topArtist.subscribers || "Artist",
              topArtist.avatar_url,
              true
            );
          }
          itemsHtml += songs
            .map(
              (t, idx) => `
            <div class="qp-row ${trackMatchesPlaying(t, curTrack) ? "playing" : ""}" data-track-id="${esc(t.id)}" data-track-canon="${esc(canonTrackKeyJs(t.title, t.artist))}" data-list-key="tv_instant_songs" data-list-idx="${idx}" data-play-mode="radio">
              <div class="art-box">
                ${t.artwork_url ? `<img src="${esc(upgradeArtworkUrl(t.artwork_url, 120))}" loading="lazy" decoding="async" alt="" />` : ""}
                <div class="art-play-ov">
                  <svg width="18" height="18" viewBox="0 0 24 24" fill="#fff"><path d="M8 5v14l11-7z"/></svg>
                </div>
              </div>
              <div class="qp-info">
                <div class="qp-title">${esc(t.title)}</div>
                <div class="qp-sub">${esc(t.artist)}${t.album ? ` · ${esc(t.album)}` : ""}</div>
              </div>
            </div>`
            )
            .join("");
          return `<div class="section-head"><h2 class="section-title">Instant Matches</h2></div>
            <div class="carousel-shell"><div class="track-carousel-grid">${itemsHtml}</div></div>`;
        };

        const renderTvSearchHeader = () => `
          <div class="tv-search-hero">
            <form id="tv-search-form" class="tv-search-form">
              <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="rgba(255,255,255,0.62)" stroke-width="2" stroke-linecap="round"><circle cx="11" cy="11" r="7.5"/><path d="M20 20l-4.2-4.2"/></svg>
              <input id="tv-search-input" class="tv-search-input" type="text" value="${esc(curQuery)}" placeholder="Search songs, artists, albums, playlists..." autocomplete="off" spellcheck="false" />
              <button type="submit" id="tv-search-go" class="tv-search-go">Search</button>
            </form>
            <div id="tv-search-pills" class="tv-recent-row ${recents.length ? "" : "hidden"}">${renderTvPillsHtml(recents, "recent")}</div>
          </div>`;

        const bindTvSearchForm = () => {
          const form = $("tv-search-form");
          const inp = $("tv-search-input");
          const pillsEl = $("tv-search-pills");
          const bodyEl = $("tv-search-body");
          let liveTimer = 0;
          let liveReqId = 0;

          const wirePillClicks = () => {
            if (!pillsEl) return;
            pillsEl.querySelectorAll("[data-tv-recent]").forEach((btn) => {
              btn.addEventListener("click", () => {
                const q = (btn.getAttribute("data-tv-recent") || "").trim();
                if (q) runSearch(q);
              });
            });
          };

          const setPills = (items, kind) => {
            if (!pillsEl) return;
            const html = renderTvPillsHtml(items, kind);
            pillsEl.innerHTML = html;
            pillsEl.classList.toggle("hidden", !html);
            wirePillClicks();
          };

          if (form && inp) {
            form.addEventListener("submit", (e) => {
              e.preventDefault();
              clearTimeout(liveTimer);
              liveReqId++;
              const q = inp.value.trim();
              if (q) {
                inp.blur();
                runSearch(q);
              }
            });

            inp.addEventListener("input", () => {
              clearTimeout(liveTimer);
              const q = inp.value.trim();
              if (!q) {
                liveReqId++;
                setPills(recentSearchesCache || [], "recent");
                if (bodyEl) {
                  bodyEl.innerHTML = renderTvEmptyBodyHtml();
                  syncVisiblePlayingRows();
                }
                return;
              }
              const myReq = ++liveReqId;
              liveTimer = setTimeout(async () => {
                // Keep LatinTVIme at locked 60 FPS: while the TV keyboard input is actively focused,
                // fetch ONLY lightweight text suggestions and skip heavy instant thumbnail grid renders!
                const imeFocused = document.activeElement === $("tv-search-input");
                const [sugsRes, instantRes] = imeFocused
                  ? [await invoke("search_suggestions", { query: q }).catch(() => []), null]
                  : await Promise.all([
                      invoke("search_suggestions", { query: q }).catch(() => []),
                      invoke("instant_search", { query: q }).catch(() => null),
                    ]);
                if (myReq !== liveReqId || state.route.name !== "search") return;
                const liveInp = $("tv-search-input");
                if (!liveInp || liveInp.value.trim() !== q) return;

                const mergedSugs = [];
                const seen = new Set();
                const pushSug = (s) => {
                  const t = String(s || "").trim();
                  const key = t.toLowerCase();
                  if (t && !seen.has(key)) {
                    seen.add(key);
                    mergedSugs.push(t);
                  }
                };
                if (Array.isArray(sugsRes)) sugsRes.forEach(pushSug);
                if (instantRes && Array.isArray(instantRes.suggestions)) {
                  instantRes.suggestions.forEach(pushSug);
                }
                setPills(mergedSugs.slice(0, 6), "suggestion");

                if (!imeFocused && instantRes && bodyEl && (!state.search || state.search.query !== q)) {
                  bodyEl.innerHTML = renderTvInstantBodyHtml(q, instantRes);
                  syncVisiblePlayingRows();
                }
              }, 380);
            });
          }

          wirePillClicks();

          if (bodyEl) {
            bodyEl.addEventListener("click", (ev) => {
              const hit = ev.target && ev.target.closest ? ev.target.closest(".qp-row, .card") : null;
              if (hit && inp && inp.value.trim()) {
                recordRecentSearch(inp.value.trim());
              }
            });
          }

          invoke("get_recent_searches")
            .then((list) => {
              if (!Array.isArray(list)) return;
              recentSearchesCache = list;
              const liveInp = $("tv-search-input");
              if (state.route.name === "search" && (!liveInp || !liveInp.value.trim())) {
                setPills(list.slice(0, 8), "recent");
              }
            })
            .catch(() => {});
        };

        if (!curQuery) {
          viewRoot.innerHTML = `${renderTvSearchHeader()}<div id="tv-search-body">${renderTvEmptyBodyHtml()}</div>`;
          bindTvSearchForm();
          syncVisiblePlayingRows();
          return;
        }
        if (!state.search || state.search.query !== curQuery) {
          viewRoot.innerHTML = `${renderTvSearchHeader()}<div id="tv-search-body"><div class="empty-card"><h3>Searching "${esc(curQuery)}"...</h3><p>Querying live YouTube Music catalog.</p></div></div>`;
          bindTvSearchForm();
          return;
        }
        const sr = state.search;
        let tvBodyHtml = "";
        if (sr.tracks && sr.tracks.length) {
          tvBodyHtml += `<div class="section-head"><h2 class="section-title">Songs</h2></div>
            ${renderTrackCardList(sr.tracks.slice(0, 20), "tv_search_songs", "radio", true)}`;
        }
        if (sr.artists && sr.artists.length) {
          tvBodyHtml += `<div class="section-head"><h2 class="section-title">Artists</h2></div>
            ${wrapCarousel(`<div class="carousel-grid">${sr.artists
              .slice(0, 10)
              .map((a) => renderCard("artist", a.id, a.name, a.subscribers || "Artist", a.avatar_url, true))
              .join("")}</div>`)}`;
        }
        if (sr.albums && sr.albums.length) {
          tvBodyHtml += `<div class="section-head"><h2 class="section-title">Albums</h2></div>
            ${wrapCarousel(`<div class="carousel-grid">${sr.albums
              .slice(0, 10)
              .map((a) => renderCard("album", a.id, a.title, a.artist, a.artwork_url))
              .join("")}</div>`)}`;
        }
        if (sr.playlists && sr.playlists.length) {
          tvBodyHtml += `<div class="section-head"><h2 class="section-title">Playlists</h2></div>
            ${wrapCarousel(`<div class="carousel-grid">${sr.playlists
              .slice(0, 10)
              .map((p) => renderCard("playlist", p.id, p.title, p.subtitle || "Playlist", p.artwork_url))
              .join("")}</div>`)}`;
        }
        if (!sr.tracks.length && !sr.artists.length && !sr.albums.length && !sr.playlists.length) {
          tvBodyHtml += `<div class="empty-card"><h3>No results for "${esc(sr.query)}"</h3><p>Try a different artist or song title.</p></div>`;
        }
        viewRoot.innerHTML = `${renderTvSearchHeader()}<div id="tv-search-body">${tvBodyHtml}</div>`;
        bindTvSearchForm();
        syncVisiblePlayingRows();
        return;
      }
      if (!r.param || !String(r.param).trim()) {
        const recentList = Array.isArray(recentSearchesCache) ? recentSearchesCache.slice(0, 8) : [];
        if (recentSearchesCache === null) {
          invoke("get_recent_searches")
            .then((list) => {
              recentSearchesCache = Array.isArray(list) ? list : [];
              if (
                recentSearchesCache.length &&
                state.route.name === "search" &&
                (!state.route.param || !String(state.route.param).trim())
              ) {
                renderView();
              }
            })
            .catch(() => {
              recentSearchesCache = [];
            });
        }
        const vibePresets = [
          "Рок-драйв",
          "Спокійний фокус",
          "Тренування",
          "Нічний чіл",
          "Український поп",
        ];
        viewRoot.innerHTML = `
          <div class="mob-search-discovery">
            ${
              recentList.length
                ? `
              <div class="mob-discovery-group">
                <div class="section-head"><h2 class="section-title">Нещодавні пошуки</h2></div>
                <div class="ai-chips">
                  ${recentList
                    .map(
                      (term) =>
                        `<button type="button" class="ai-chip" data-mob-disc-q="${esc(term)}">${esc(term)}</button>`
                    )
                    .join("")}
                </div>
              </div>`
                : ""
            }
            <div class="mob-discovery-group">
              <div class="section-head"><h2 class="section-title">Огляд за настроєм</h2></div>
              <div class="ai-chips">
                ${vibePresets
                  .map(
                    (preset) =>
                      `<button type="button" class="ai-chip" data-mob-disc-q="${esc(preset)}">${esc(preset)}</button>`
                  )
                  .join("")}
              </div>
            </div>
          </div>`;
        viewRoot.querySelectorAll("[data-mob-disc-q]").forEach((btn) => {
          btn.addEventListener("click", () => {
            const q = btn.dataset.mobDiscQ || "";
            if (q) runSearch(q);
          });
        });
        if (
          document.body.classList.contains("platform-mobile") &&
          typeof window.__ytmEnsureMobileSearchBar === "function"
        ) {
          window.__ytmEnsureMobileSearchBar("");
        }
        return;
      }
      if (!state.search) {
        viewRoot.innerHTML = `<div class="empty-card"><h3>Searching "${esc(r.param)}"...</h3><p>Querying live YouTube Music catalog.</p></div>`;
        if (
          document.body.classList.contains("platform-mobile") &&
          typeof window.__ytmEnsureMobileSearchBar === "function"
        ) {
          window.__ytmEnsureMobileSearchBar(String(r.param || ""));
        }
        return;
      }
      const sr = state.search;
      const tabs = [
        ["all", "All"],
        ["tracks", `Songs (${sr.tracks.length})`],
        ["artists", `Artists (${sr.artists.length})`],
        ["albums", `Albums (${sr.albums.length})`],
        ["playlists", `Playlists (${sr.playlists.length})`],
        ["lyrics", "By Lyrics"],
      ];
      viewRoot.innerHTML = `
        <div class="section-head"><h1 class="section-title">Search: ${esc(sr.query)}</h1></div>
        <div class="chip-bar">
          ${tabs
            .map(
              ([id, label]) =>
                `<button class="chip ${state.searchTab === id ? "active" : ""}" data-searchtab="${id}">${esc(label)}</button>`
            )
            .join("")}
        </div>
        <div id="search-body"></div>`;
      const body = $("search-body");
      if (state.searchTab === "all") {
        let html = "";

        // Prominent Top Result Card: Artist card at top when searching an artist!
        if (sr.top_artist) {
          const a = sr.top_artist;
          html += `
            <div class="top-result-card" data-open-kind="artist" data-open-id="${esc(a.id)}">
              ${
                a.avatar_url
                  ? `<img class="top-result-art round" src="${esc(upgradeArtworkUrl(a.avatar_url, 226))}" decoding="async" alt="" />`
                  : `<div class="top-result-art round"></div>`
              }
              <div class="top-result-meta">
                <div class="top-result-kicker">Top Result · Artist</div>
                <div class="top-result-title">${esc(a.name)}</div>
                <div class="top-result-sub">${esc(a.subscribers || "Artist")}</div>
                <div class="top-result-actions">
                  <button class="btn-primary" id="btn-top-artist-shuffle">Shuffle</button>
                  <button class="btn-secondary" id="btn-top-artist-radio">Radio</button>
                  <button class="btn-secondary" data-open-kind="artist" data-open-id="${esc(a.id)}">Open Artist</button>
                </div>
              </div>
            </div>`;
        } else if (sr.top_track) {
          const t = sr.top_track;
          html += `
            <div class="top-result-card" id="top-track-card">
              ${
                t.artwork_url
                  ? `<img class="top-result-art" src="${esc(upgradeArtworkUrl(t.artwork_url, 226))}" decoding="async" alt="" />`
                  : `<div class="top-result-art"></div>`
              }
              <div class="top-result-meta">
                <div class="top-result-kicker">Top Result · Song</div>
                <div class="top-result-title">${esc(t.title)}</div>
                <div class="top-result-sub">${esc(t.artist)}${t.album ? ` · ${esc(t.album)}` : ""}${t.duration_secs ? ` · ${fmtTime(t.duration_secs)}` : ""}</div>
                <div class="top-result-actions">
                  <button class="btn-primary" id="btn-top-track-play">Play</button>
                  <button class="btn-secondary" id="btn-top-track-radio">Start Radio</button>
                </div>
              </div>
            </div>`;
        }

        // Songs directly below Top Result (ready to play in 1 click -> starts tailored song radio!)
        if (sr.tracks && sr.tracks.length) {
          window.__ytmLists["search_top_songs"] = sr.tracks;
          const playingId =
            state.player && state.player.current_track ? state.player.current_track.id : null;
          const isPlaying = Boolean(state.player && state.player.is_playing);
          html += `
            <div class="section-head">
              <h2 class="section-title">Songs</h2>
              ${
                sr.tracks.length > 6
                  ? `<button class="section-action-btn" data-searchtab="tracks">Show all (${sr.tracks.length})</button>`
                  : ""
              }
            </div>
            <div class="search-songs-list">
              ${sr.tracks
                .slice(0, 6)
                .map((t, idx) => {
                  const active = trackMatchesPlaying(t, state.player && state.player.current_track);
                  const artistLink = t.artist_id
                    ? `<span class="tr-artist-link" data-open-kind="artist" data-open-id="${esc(t.artist_id)}">${esc(t.artist)}</span>`
                    : `<span class="tr-artist-link" data-search-artist="${esc(t.artist)}">${esc(t.artist)}</span>`;
                  const albumLink =
                    t.album && t.album_id
                      ? `<span class="tr-artist-link" data-open-kind="album" data-open-id="${esc(t.album_id)}">${esc(t.album)}</span>`
                      : esc(t.album || "");
                  return `
                    <div class="track-row ${active ? "playing" : ""}" data-track-id="${esc(t.id)}" data-track-canon="${esc(canonTrackKeyJs(t.title, t.artist))}" data-list-key="search_top_songs" data-list-idx="${idx}" data-play-mode="radio">
                      <div class="tr-num">${
                        active && isPlaying
                          ? `<span class="eq-bars"><span></span><span></span><span></span></span>`
                          : idx + 1
                      }</div>
                      <div class="art-box" style="width:40px;height:40px;">
                        ${t.artwork_url ? `<img src="${esc(upgradeArtworkUrl(t.artwork_url, isAndroidPhone ? 160 : 120))}" loading="lazy" decoding="async" alt="" />` : ""}
                        <div class="art-play-ov">
                          <svg width="16" height="16" viewBox="0 0 24 24" fill="#fff"><path d="M8 5v14l11-7z"/></svg>
                        </div>
                      </div>
                      <div class="tr-main" style="min-width:0">
                        <div class="tr-title">${esc(t.title)}</div>
                        <div class="tr-artist">${artistLink}</div>
                      </div>
                      <div class="tr-artist tr-album">${albumLink}</div>
                      <div class="tr-dur">${t.duration_secs ? fmtTime(t.duration_secs) : ""}</div>
                      <div class="tr-actions">
                        <button class="icon-btn sm ${t.is_liked ? "liked" : ""}" data-list-like-key="search_top_songs" data-list-like-idx="${idx}" title="Like">
                          <svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.9"><path d="M7 10v12"/><path d="M15 5.88 14 10h5.83a2 2 0 0 1 1.92 2.56l-2.33 8A2 2 0 0 1 17.5 22H4a2 2 0 0 1-2-2v-8a2 2 0 0 1 2-2h2.76a2 2 0 0 0 1.79-1.11L12 2a3.13 3.13 0 0 1 3 3.88Z"/></svg>
                        </button>
                        <button class="icon-btn sm" data-list-pladd-key="search_top_songs" data-list-pladd-idx="${idx}" title="Add to playlist...">
                          <svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round"><path d="M11 6h9M11 12h9M11 18h6"/><path d="M5 6v6M2 9h6"/></svg>
                        </button>
                        <button class="icon-btn sm" data-list-qadd-key="search_top_songs" data-list-qadd-idx="${idx}" title="Add to queue">
                          <svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round"><path d="M12 5v14M5 12h14"/></svg>
                        </button>
                      </div>
                    </div>`;
                })
                .join("")}
            </div>`;
        }

        if (sr.artists && sr.artists.length) {
          html += `
            <div class="section-head">
              <h2 class="section-title">Artists</h2>
              ${
                sr.artists.length > 6
                  ? `<button class="section-action-btn" data-searchtab="artists">Show all</button>`
                  : ""
              }
            </div>
            <div class="carousel-grid">${sr.artists
              .slice(0, 12)
              .map((a) => renderCard("artist", a.id, a.name, a.subscribers || "Artist", a.avatar_url, true))
              .join("")}</div>`;
        }

        if (sr.albums && sr.albums.length) {
          html += `
            <div class="section-head">
              <h2 class="section-title">Albums</h2>
              ${
                sr.albums.length > 6
                  ? `<button class="section-action-btn" data-searchtab="albums">Show all</button>`
                  : ""
              }
            </div>
            <div class="carousel-grid">${sr.albums
              .slice(0, 12)
              .map((a) => renderCard("album", a.id, a.title, a.artist, a.artwork_url))
              .join("")}</div>`;
        }

        if (sr.playlists && sr.playlists.length) {
          html += `
            <div class="section-head">
              <h2 class="section-title">Playlists</h2>
              ${
                sr.playlists.length > 6
                  ? `<button class="section-action-btn" data-searchtab="playlists">Show all</button>`
                  : ""
              }
            </div>
            <div class="carousel-grid">${sr.playlists
              .slice(0, 12)
              .map((p) => renderCard("playlist", p.id, p.title, p.subtitle, p.artwork_url))
              .join("")}</div>`;
        }

        if (!html) {
          html = `<p style="color:var(--fg-muted);padding:16px 4px;">No results found for "${esc(sr.query)}".</p>`;
        }

        body.innerHTML = html;

        // Wire Top Result quick actions cleanly without navigating away
        const btnArtistShuf = $("btn-top-artist-shuffle");
        if (btnArtistShuf && sr.top_artist) {
          btnArtistShuf.addEventListener("click", async (e) => {
            e.stopPropagation();
            if (guardGuestPlayback()) return;
            if (sr.tracks && sr.tracks.length) {
              invoke("play_queue_shuffled", { tracks: sr.tracks });
            } else {
              const artistDetail = await invoke("get_artist", { id: sr.top_artist.id }).catch(() => null);
              if (artistDetail && artistDetail.tracks && artistDetail.tracks.length) {
                invoke("play_queue_shuffled", { tracks: artistDetail.tracks });
              }
            }
          });
        }
        const btnArtistRadio = $("btn-top-artist-radio");
        if (btnArtistRadio && sr.top_artist) {
          btnArtistRadio.addEventListener("click", async (e) => {
            e.stopPropagation();
            if (guardGuestPlayback()) return;
            showToast(`Starting ${sr.top_artist.name} radio...`);
            const artistDetail = await invoke("get_artist", { id: sr.top_artist.id }).catch(() => null);
            if (artistDetail && artistDetail.radio_id) {
              const radio = await invoke("get_playlist", { id: artistDetail.radio_id }).catch(() => null);
              if (radio && radio.tracks && radio.tracks.length) {
                invoke("play_queue", { tracks: radio.tracks, startIndex: 0 });
                return;
              }
            }
            const seed =
              (artistDetail && artistDetail.tracks && artistDetail.tracks[0]) ||
              (sr.tracks && sr.tracks[0]);
            if (seed) invoke("play_track_radio", { track: seed });
          });
        }
        const topTrackCard = $("top-track-card");
        if (topTrackCard && sr.top_track) {
          topTrackCard.addEventListener("click", () => {
            if (guardGuestPlayback()) return;
            invoke("play_track_radio", { track: sr.top_track });
          });
        }
        const btnTopTrackPlay = $("btn-top-track-play");
        if (btnTopTrackPlay && sr.top_track) {
          btnTopTrackPlay.addEventListener("click", (e) => {
            e.stopPropagation();
            if (guardGuestPlayback()) return;
            invoke("play_track_radio", { track: sr.top_track });
          });
        }
        const btnTopTrackRadio = $("btn-top-track-radio");
        if (btnTopTrackRadio && sr.top_track) {
          btnTopTrackRadio.addEventListener("click", (e) => {
            e.stopPropagation();
            if (guardGuestPlayback()) return;
            invoke("play_track_radio", { track: sr.top_track });
            showToast(`Starting radio from "${sr.top_track.title}"`);
          });
        }
      } else if (state.searchTab === "tracks") {
        mountVirtualizedTracks(body, sr.tracks, "radio");
      } else if (state.searchTab === "albums") {
        body.innerHTML = `<div class="carousel-grid" style="grid-auto-flow:row;grid-template-columns:repeat(auto-fill,minmax(176px,1fr));">${sr.albums
          .map((a) => renderCard("album", a.id, a.title, a.artist, a.artwork_url))
          .join("")}</div>`;
      } else if (state.searchTab === "artists") {
        body.innerHTML = `<div class="carousel-grid" style="grid-auto-flow:row;grid-template-columns:repeat(auto-fill,minmax(176px,1fr));">${sr.artists
          .map((a) => renderCard("artist", a.id, a.name, a.subscribers || "Artist", a.avatar_url, true))
          .join("")}</div>`;
      } else if (state.searchTab === "lyrics") {
        const renderLyricsHits = () => {
          if (state.lyricsSearchLoading) {
            body.innerHTML = `<div class="empty-card"><h3>Searching Lyrics...</h3><p>Matching remembered lyrics against LRCLIB and resolving playable songs.</p></div>`;
            return;
          }
          const hits = state.lyricsSearchHits || [];
          if (!hits.length) {
            body.innerHTML = `<div class="empty-card"><h3>No Lyric Matches</h3><p>Try typing a slightly longer phrase from the chorus or verse.</p></div>`;
            return;
          }
          window.__ytmLists.lyrics_search_hits = hits.map((h) => h.track);
          body.innerHTML = `
            <div class="lyric-hits-list">
              ${hits
                .map(
                  (h, idx) => `
                <div class="lyric-hit-row ${trackMatchesPlaying(h.track, state.player && state.player.current_track) ? "playing" : ""}" data-track-id="${esc(h.track.id)}" data-track-canon="${esc(canonTrackKeyJs(h.track.title, h.track.artist))}" data-list-key="lyrics_search_hits" data-list-idx="${idx}" data-play-mode="radio">
                  <div class="art-box" style="width:46px;height:46px;">
                    ${h.track.artwork_url ? `<img src="${esc(upgradeArtworkUrl(h.track.artwork_url, 120))}" loading="lazy" decoding="async" alt="" />` : ""}
                    <div class="art-play-ov"><svg width="16" height="16" viewBox="0 0 24 24" fill="#fff"><path d="M8 5v14l11-7z"/></svg></div>
                  </div>
                  <div style="min-width:0">
                    <div class="tr-title">${esc(h.track.title)}</div>
                    <div class="tr-artist">${esc(h.track.artist)}${h.track.duration_secs ? ` · ${fmtTime(h.track.duration_secs)}` : ""}</div>
                    ${h.matched_excerpt ? `<div class="lyric-hit-excerpt">"${esc(h.matched_excerpt)}"</div>` : ""}
                  </div>
                  <button type="button" class="icon-btn sm" data-list-qadd-key="lyrics_search_hits" data-list-qadd-idx="${idx}" title="Add to Up Next">
                    <svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round"><path d="M12 5v14M5 12h14"/></svg>
                  </button>
                </div>`
                )
                .join("")}
            </div>`;
        };
        if (state.lyricsSearchQuery !== sr.query && !state.lyricsSearchLoading) {
          state.lyricsSearchQuery = sr.query;
          state.lyricsSearchLoading = true;
          state.lyricsSearchHits = null;
          const targetQ = sr.query;
          invoke("search_by_lyrics", { snippet: targetQ })
            .then((hits) => {
              if (state.lyricsSearchQuery !== targetQ) return;
              state.lyricsSearchHits = Array.isArray(hits) ? hits : [];
              state.lyricsSearchLoading = false;
              if (state.route.name === "search" && state.searchTab === "lyrics") renderLyricsHits();
            })
            .catch(() => {
              if (state.lyricsSearchQuery !== targetQ) return;
              state.lyricsSearchHits = [];
              state.lyricsSearchLoading = false;
              if (state.route.name === "search" && state.searchTab === "lyrics") renderLyricsHits();
            });
        }
        renderLyricsHits();
      } else {
        body.innerHTML = `<div class="carousel-grid" style="grid-auto-flow:row;grid-template-columns:repeat(auto-fill,minmax(176px,1fr));">${sr.playlists
          .map((p) => renderCard("playlist", p.id, p.title, p.subtitle, p.artwork_url))
          .join("")}</div>`;
      }
      if (
        document.body.classList.contains("platform-mobile") &&
        typeof window.__ytmEnsureMobileSearchBar === "function"
      ) {
        window.__ytmEnsureMobileSearchBar(sr.query || r.param || "");
      }
      return;
    }

    if (r.name === "detail") {
      if (!state.detail) {
        viewRoot.innerHTML = `<div class="empty-card"><h3>Loading...</h3><p>Fetching tracks from YouTube Music.</p></div>`;
        return;
      }
      const d = state.detail;
      const isArtist = d.kind === "artist";
      const allTracks = d.tracks || [];
      const shownTracks =
        isArtist && !state.artistSongsExpanded ? allTracks.slice(0, 5) : allTracks;
      const canExpandArtistSongs =
        isArtist && (allTracks.length > 5 || Boolean(d.tracks_playlist_id));

      const heroArtHd = upgradeArtworkUrl(d.artwork_url, isAndroidPhone ? 544 : 480);
      if (d.kind === "playlist" && allTracks.length >= 4) {
        rememberPlaylistCollage(d.id, allTracks);
      }
      const heroCollage = d.kind === "playlist" ? playlistCollageCache.get(d.id) : null;
      const heroArtBlock = heroArtHd
        ? `<div class="hero-art-wrap ${isArtist ? "round" : ""}"><img class="hero-art" src="${esc(heroArtHd)}" data-gen-title="${esc(d.title)}" data-gen-icon="46" data-gen-pl-id="${
            d.kind === "playlist" ? esc(d.id) : ""
          }" decoding="async" alt="" /></div>`
        : `<div class="hero-art-wrap ${isArtist ? "round" : ""}">${renderGenerativeFallbackHtml(d.title, 46, heroCollage)}</div>`;
      const isOwnedPl = d.kind === "playlist" && Boolean(d.is_owned);
      const isSmartPl = d.kind === "playlist" && String(d.id || "").startsWith("smart:");
      const canExport = (d.kind === "playlist" || d.kind === "album") && allTracks.length > 0;
      const showDetailFilter = (d.kind === "playlist" || d.kind === "album") && allTracks.length > 0;

      viewRoot.innerHTML = `
        <div class="hero ${isArtist ? "artist-hero" : ""}" ${isArtist ? 'id="artist-hero-banner"' : ""}>
          ${heroArtBlock}
          <div class="hero-meta">
            <div class="hero-kind">${isSmartPl ? "smart playlist" : esc(d.kind)}</div>
            <h1 class="hero-title">${esc(d.title)}</h1>
            <div class="hero-sub">
              ${esc(d.subtitle || "")}${
                !isArtist
                  ? ` · <span id="detail-track-count">${allTracks.length} songs</span>`
                  : ""
              }
            </div>
            ${
              d.description
                ? `<div class="hero-desc" id="hero-desc-text">${esc(d.description)}</div>
                   <button type="button" class="hero-bio-toggle hidden" id="btn-hero-bio-toggle">${esc(tr("read_more", "Read more"))}</button>`
                : ""
            }
            ${
              allTracks.length || d.radio_id || isOwnedPl || isSmartPl || d.id
                ? `<div class="hero-actions">
                    ${allTracks.length ? `<button class="btn-primary" id="btn-detail-play">Play</button>` : ""}
                    ${allTracks.length ? `<button class="btn-secondary" id="btn-detail-shuffle">Shuffle</button>` : ""}
                    ${isArtist ? `<button class="btn-secondary" id="btn-artist-radio">Start Radio</button>` : ""}
                    ${isOwnedPl && allTracks.length > 1 ? `<button class="btn-secondary" id="btn-detail-dups">Duplicates</button>` : ""}
                    ${canExport ? `<button class="btn-secondary" id="btn-detail-export">Export</button>` : ""}
                    ${
                      d.id || allTracks.length
                        ? `<button class="btn-secondary btn-copy-link" id="btn-detail-copy-link" title="${esc(tr("copy_link", "Copy Link"))}">${COPY_LINK_SVG_13}<span>${esc(tr("copy_link", "Copy Link"))}</span></button>`
                        : ""
                    }
                    ${isOwnedPl ? `<button class="btn-secondary" id="btn-detail-rename">Rename</button>` : ""}
                    ${isOwnedPl ? `<button class="btn-secondary" id="btn-detail-delete">Delete</button>` : ""}
                    ${isSmartPl ? `<button class="btn-secondary" id="btn-smart-edit">Edit Rules</button>` : ""}
                    ${isSmartPl ? `<button class="btn-secondary" id="btn-smart-delete">Delete</button>` : ""}
                  </div>`
                : ""
            }
          </div>
        </div>
        ${
          isArtist && allTracks.length
            ? `<div class="section-head">
                 <h2 class="section-title">Top Songs</h2>
                 ${
                   canExpandArtistSongs
                     ? `<button class="section-action-btn" id="btn-artist-songs-toggle">${
                         state.artistSongsExpanded ? "Show less" : "Show all"
                       }</button>`
                     : ""
                 }
               </div>`
            : ""
        }
        ${showDetailFilter ? renderLocalFilterBarHtml() : ""}
        <div id="detail-tracks"></div>
        ${
          d.kind === "playlist" && d.next_continuation
            ? `<div id="playlist-more-bar" class="playlist-more-bar">Loading additional tracks in background...</div>`
            : ""
        }
        ${
          d.albums && d.albums.length
            ? `<div class="section-head"><h2 class="section-title">${isArtist ? "Albums &amp; Singles" : "Albums"}</h2></div>
               ${wrapCarousel(`<div class="carousel-grid">${d.albums
                 .map((a) => renderCard("album", a.id, a.title, a.year ? `${a.year}` : a.artist, a.artwork_url))
                 .join("")}</div>`)}`
            : ""
        }
        ${
          d.related_artists && d.related_artists.length
            ? `<div class="section-head"><h2 class="section-title">Similar Artists</h2></div>
               ${wrapCarousel(`<div class="carousel-grid">${d.related_artists
                 .map((a) => renderCard("artist", a.id, a.name, a.subscribers || "Artist", a.avatar_url, true))
                 .join("")}</div>`)}`
            : ""
        }
        ${
          d.playlists && d.playlists.length
            ? `<div class="section-head"><h2 class="section-title">${isArtist ? "Featured Playlists" : "Playlists"}</h2></div>
               ${wrapCarousel(`<div class="carousel-grid">${d.playlists
                 .map((p) => renderCard("playlist", p.id, p.title, p.subtitle, p.artwork_url))
                 .join("")}</div>`)}`
            : ""
        }`;

      // Artist Header: apply dominant 3-color avatar palette + wire expandable bio toggle.
      if (isArtist && heroArtHd) {
        const banner = $("artist-hero-banner");
        const applyArtistPal = (pal) => {
          if (!banner || !Array.isArray(pal) || pal.length < 3) return;
          banner.style.setProperty("--artist-c1", `${pal[0][0]}, ${pal[0][1]}, ${pal[0][2]}`);
          banner.style.setProperty("--artist-c2", `${pal[1][0]}, ${pal[1][1]}, ${pal[1][2]}`);
          banner.style.setProperty("--artist-c3", `${pal[2][0]}, ${pal[2][1]}, ${pal[2][2]}`);
        };
        if (artistPaletteCache.has(heroArtHd)) {
          applyArtistPal(artistPaletteCache.get(heroArtHd));
        } else {
          invoke("get_artwork_palette", { url: heroArtHd })
            .then((pal) => {
              if (Array.isArray(pal) && pal.length >= 3) {
                if (artistPaletteCache.size >= 40) {
                  artistPaletteCache.delete(artistPaletteCache.keys().next().value);
                }
                artistPaletteCache.set(heroArtHd, pal);
                if (state.detail && state.detail.id === d.id) applyArtistPal(pal);
              }
            })
            .catch(() => {});
        }
      }
      const descEl = $("hero-desc-text");
      const bioBtn = $("btn-hero-bio-toggle");
      if (descEl && bioBtn) {
        requestAnimationFrame(() => {
          if (descEl.scrollHeight > descEl.clientHeight + 2) {
            bioBtn.classList.remove("hidden");
          }
        });
        bioBtn.addEventListener("click", () => {
          const expanded = descEl.classList.toggle("expanded");
          bioBtn.textContent = expanded
            ? tr("show_less", "Show less")
            : tr("read_more", "Read more");
        });
      }

      if (shownTracks.length) {
        mountVirtualizedTracks($("detail-tracks"), shownTracks);
        if (showDetailFilter) wireLocalFilterBar();
      }

      if (isAndroidTv && typeof window.__ytmOnTvDetailReady === "function") {
        const detailKey = `${d.kind}:${d.id}`;
        requestAnimationFrame(() => {
          if (
            state.route.name === "detail" &&
            state.detail &&
            `${state.detail.kind}:${state.detail.id}` === detailKey
          ) {
            window.__ytmOnTvDetailReady(detailKey);
          }
        });
      }

      const btnPlay = $("btn-detail-play");
      if (btnPlay && allTracks.length) {
        btnPlay.addEventListener("click", () => {
          if (guardGuestPlayback()) return;
          state.activePlaylistId = d.kind === "playlist" ? d.id : null;
          renderSidebarPlaylists();
          invoke("play_queue", { tracks: allTracks, startIndex: 0 });
        });
      }
      const btnShuffle = $("btn-detail-shuffle");
      if (btnShuffle && allTracks.length) {
        btnShuffle.addEventListener("click", () => {
          if (guardGuestPlayback()) return;
          state.activePlaylistId = d.kind === "playlist" ? d.id : null;
          renderSidebarPlaylists();
          invoke("play_queue_shuffled", { tracks: allTracks });
        });
      }
      const btnRadio = $("btn-artist-radio");
      if (btnRadio && isArtist) {
        btnRadio.addEventListener("click", async () => {
          if (guardGuestPlayback()) return;
          showToast(`Starting ${d.title} radio...`);
          if (d.radio_id) {
            const radio = await invoke("get_playlist", { id: d.radio_id }).catch(() => null);
            if (radio && radio.tracks && radio.tracks.length) {
              invoke("play_queue", { tracks: radio.tracks, startIndex: 0 });
              return;
            }
          }
          if (allTracks.length) {
            invoke("play_track_radio", { track: allTracks[0] });
          }
        });
      }
      const btnDetailRename = $("btn-detail-rename");
      if (btnDetailRename && isOwnedPl) {
        btnDetailRename.addEventListener("click", () =>
          openRenamePlaylistModal({ id: d.id, title: d.title })
        );
      }
      const btnDetailDelete = $("btn-detail-delete");
      if (btnDetailDelete && isOwnedPl) {
        btnDetailDelete.addEventListener("click", () =>
          openDeletePlaylistModal({ id: d.id, title: d.title })
        );
      }
      const btnDetailDups = $("btn-detail-dups");
      if (btnDetailDups && isOwnedPl) {
        btnDetailDups.addEventListener("click", () => openDuplicatesModal(d.id, d.title));
      }
      const btnDetailExport = $("btn-detail-export");
      if (btnDetailExport && canExport) {
        btnDetailExport.addEventListener("click", (e) => {
          e.stopPropagation();
          openExportPopover(d.id, e.currentTarget);
        });
      }
      const btnDetailCopyLink = $("btn-detail-copy-link");
      if (btnDetailCopyLink) {
        let copyResetTimer = 0;
        btnDetailCopyLink.addEventListener("click", async () => {
          const url = buildShareableCollectionUrl(d.kind, d.id, allTracks);
          if (!url) return;
          if (await copyTextToClipboard(url)) {
            showToast(tr("playlist_link_copied", "Playlist link copied"));
            btnDetailCopyLink.classList.add("copied");
            btnDetailCopyLink.innerHTML = `${COPY_CHECK_SVG_13}<span>${esc(tr("copy_link", "Copy Link"))}</span>`;
            clearTimeout(copyResetTimer);
            copyResetTimer = setTimeout(() => {
              btnDetailCopyLink.classList.remove("copied");
              btnDetailCopyLink.innerHTML = `${COPY_LINK_SVG_13}<span>${esc(tr("copy_link", "Copy Link"))}</span>`;
            }, 1400);
          }
        });
      }
      const btnSmartEdit = $("btn-smart-edit");
      if (btnSmartEdit && isSmartPl) {
        btnSmartEdit.addEventListener("click", async () => {
          const list = await loadSmartPlaylists();
          const def = list.find((s) => s.id === d.id);
          if (def) openSmartPlaylistModal(def);
        });
      }
      const btnSmartDelete = $("btn-smart-delete");
      if (btnSmartDelete && isSmartPl) {
        btnSmartDelete.addEventListener("click", async () => {
          state.smartPlaylists = await invoke("delete_smart_playlist", { id: d.id }).catch(() => []);
          showToast(`Deleted smart playlist "${d.title}"`);
          state.libraryTab = "playlists";
          navigate("library");
        });
      }
      const btnExpand = $("btn-artist-songs-toggle");
      if (btnExpand && isArtist) {
        btnExpand.addEventListener("click", async () => {
          if (!state.artistSongsExpanded && d.tracks_playlist_id && allTracks.length <= 5) {
            btnExpand.disabled = true;
            btnExpand.textContent = "Loading...";
            const cleanTracks = await invoke("get_artist_tracks", {
              playlistId: d.tracks_playlist_id,
            }).catch(() => null);
            if (Array.isArray(cleanTracks) && cleanTracks.length > allTracks.length) {
              d.tracks = cleanTracks;
            }
          }
          state.artistSongsExpanded = !state.artistSongsExpanded;
          renderView();
        });
      }
    }
  };

  const renderView = () => {
    clearActiveCardGlow();
    renderViewInner();
    if (!isAndroidTv) {
      prepareCoverFadeIn(viewRoot);
      const chipBar = viewRoot.querySelector(".chip-bar");
      if (chipBar) {
        syncChipBarSlider(chipBar, state.route ? state.route.name : "");
      }
    }
  };

  // ── Drag Any Track Row Onto Owned Sidebar Playlists (Pointer Events, Zero Ghost Artifacts) ──
  let trackPlDrag = null;
  let suppressTrackDragClickUntil = 0;

  const findOwnedSidebarTarget = (clientX, clientY) => {
    const pins = document.querySelectorAll('#sidebar-user-playlists .pl-pin[data-pl-owned="1"]');
    for (const pin of pins) {
      const r = pin.getBoundingClientRect();
      if (clientX >= r.left && clientX <= r.right && clientY >= r.top && clientY <= r.bottom) {
        return pin;
      }
    }
    return null;
  };

  const setHoveredDropPin = (pinEl) => {
    document.querySelectorAll("#sidebar-user-playlists .pl-pin.drop-target").forEach((el) => {
      if (el !== pinEl) el.classList.remove("drop-target");
    });
    if (pinEl) pinEl.classList.add("drop-target");
  };

  const commitTrackDropToPlaylist = async (track, pinEl) => {
    if (!track || !pinEl) return;
    const plId = pinEl.dataset.openId;
    const plTitle = pinEl.dataset.plTitle || "playlist";
    if (!plId) return;
    try {
      await invoke("add_track_to_playlist", { playlistId: plId, track });
      if (state.library && state.library.playlists) {
        const pl = state.library.playlists.find((p) => p.id === plId);
        if (pl) {
          pl.track_count = (pl.track_count || 0) + 1;
          renderSidebarPlaylists();
        }
      }
      showToast(`Added "${track.title}" to "${plTitle}"`);
    } catch (err) {
      showToast(`Could not add to "${plTitle}": ${err}`);
    }
  };

  const cleanupTrackPlDrag = () => {
    if (trackPlDrag && trackPlDrag.ghost && trackPlDrag.ghost.parentNode) {
      trackPlDrag.ghost.parentNode.removeChild(trackPlDrag.ghost);
    }
    setHoveredDropPin(null);
    trackPlDrag = null;
  };

  const resolveTrackFromRow = (row) => {
    if (!row) return null;
    if (row.dataset.vidx !== undefined && activeVList && activeVList.tracks) {
      return activeVList.tracks[Number(row.dataset.vidx)] || null;
    }
    if (row.dataset.listKey && window.__ytmLists && window.__ytmLists[row.dataset.listKey]) {
      return window.__ytmLists[row.dataset.listKey][Number(row.dataset.listIdx)] || null;
    }
    return null;
  };

  contentEl.addEventListener("pointerdown", (e) => {
    if (e.button !== 0 || !state.auth.signed_in) return;
    if (e.target.closest("button, input, .tr-artist-link, .carousel-grid")) return;
    const row = e.target.closest(".track-row[data-vidx], .track-row[data-list-key], .qp-row[data-list-key]");
    if (!row) return;
    const hasOwned = document.querySelector('#sidebar-user-playlists .pl-pin[data-pl-owned="1"]');
    if (!hasOwned) return;
    const track = resolveTrackFromRow(row);
    if (!track) return;
    trackPlDrag = {
      track,
      pointerId: e.pointerId,
      startX: e.clientX,
      startY: e.clientY,
      active: false,
      ghost: null,
      targetPin: null,
    };
  });

  window.addEventListener("pointermove", (e) => {
    if (!trackPlDrag || e.pointerId !== trackPlDrag.pointerId) return;
    const dx = e.clientX - trackPlDrag.startX;
    const dy = e.clientY - trackPlDrag.startY;
    if (!trackPlDrag.active) {
      if (Math.hypot(dx, dy) < 8) return;
      trackPlDrag.active = true;
      const ghost = document.createElement("div");
      ghost.className = "track-drag-ghost";
      ghost.innerHTML = `<svg width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round"><path d="M9 18V5l12-2v13"/><circle cx="6" cy="18" r="3"/><circle cx="18" cy="16" r="3"/></svg><span>${esc(trackPlDrag.track.title)}</span>`;
      document.body.appendChild(ghost);
      trackPlDrag.ghost = ghost;
    }
    if (trackPlDrag.ghost) {
      trackPlDrag.ghost.style.transform = `translate3d(${(e.clientX + 14).toFixed(1)}px, ${(e.clientY - 14).toFixed(1)}px, 0)`;
    }
    const pin = findOwnedSidebarTarget(e.clientX, e.clientY);
    trackPlDrag.targetPin = pin;
    setHoveredDropPin(pin);
  });

  window.addEventListener("pointerup", (e) => {
    if (!trackPlDrag || e.pointerId !== trackPlDrag.pointerId) return;
    const wasActive = trackPlDrag.active;
    const track = trackPlDrag.track;
    const pin = trackPlDrag.targetPin || findOwnedSidebarTarget(e.clientX, e.clientY);
    cleanupTrackPlDrag();
    if (wasActive) {
      suppressTrackDragClickUntil = performance.now() + 260;
      if (pin && track) {
        commitTrackDropToPlaylist(track, pin);
      }
    }
  });

  window.addEventListener("pointercancel", (e) => {
    if (trackPlDrag && e.pointerId === trackPlDrag.pointerId) {
      cleanupTrackPlDrag();
    }
  });

  // Delegated click handlers inside View Root + Sidebar Playlists
  document.addEventListener("click", async (e) => {
    if (performance.now() < suppressTrackDragClickUntil) {
      e.preventDefault();
      e.stopPropagation();
      return;
    }
    const libTab = e.target.closest("[data-libtab]");
    if (libTab) {
      state.libraryTab = libTab.dataset.libtab;
      state.localFilter = "";
      state.localFilterOpen = false;
      renderView();
      return;
    }
    const sTab = e.target.closest("[data-searchtab]");
    if (sTab) {
      state.searchTab = sTab.dataset.searchtab;
      renderView();
      return;
    }
    const artistSearchLink = e.target.closest("[data-search-artist]");
    if (artistSearchLink) {
      e.stopPropagation();
      runSearch(artistSearchLink.dataset.searchArtist);
      return;
    }
    const inlineOpen = e.target.closest(".tr-artist-link[data-open-kind][data-open-id]");
    if (inlineOpen) {
      e.stopPropagation();
      openDetail(inlineOpen.dataset.openKind, inlineOpen.dataset.openId);
      return;
    }
    const listLikeBtn = e.target.closest("[data-list-like-key][data-list-like-idx]");
    if (listLikeBtn) {
      e.stopPropagation();
      const list = window.__ytmLists && window.__ytmLists[listLikeBtn.dataset.listLikeKey];
      const t = list && list[Number(listLikeBtn.dataset.listLikeIdx)];
      if (t) {
        t.is_liked = !t.is_liked;
        listLikeBtn.classList.toggle("liked", t.is_liked);
        invoke("toggle_like", { trackId: t.id, liked: t.is_liked }).catch(() => {});
      }
      return;
    }
    const listPlAddBtn = e.target.closest("[data-list-pladd-key][data-list-pladd-idx]");
    if (listPlAddBtn) {
      e.stopPropagation();
      const list = window.__ytmLists && window.__ytmLists[listPlAddBtn.dataset.listPladdKey];
      const t = list && list[Number(listPlAddBtn.dataset.listPladdIdx)];
      if (t) {
        const rect = listPlAddBtn.getBoundingClientRect();
        openAddToPlaylistPopover(t, rect.left - 240, rect.bottom + 6);
      }
      return;
    }
    const listQAddBtn = e.target.closest("[data-list-qadd-key][data-list-qadd-idx]");
    if (listQAddBtn) {
      e.stopPropagation();
      const list = window.__ytmLists && window.__ytmLists[listQAddBtn.dataset.listQaddKey];
      const t = list && list[Number(listQAddBtn.dataset.listQaddIdx)];
      if (t) {
        invoke("append_to_queue", { track: t });
        showToast(`Added "${t.title}" to Up Next`);
      }
      return;
    }
    const plAddBtn = e.target.closest("[data-pladd-idx]");
    if (plAddBtn && activeVList) {
      e.stopPropagation();
      const t = activeVList.tracks[Number(plAddBtn.dataset.pladdIdx)];
      if (t) {
        const rect = plAddBtn.getBoundingClientRect();
        openAddToPlaylistPopover(t, rect.left - 240, rect.bottom + 6);
      }
      return;
    }
    const likeBtn = e.target.closest("[data-like-idx]");
    if (likeBtn && activeVList) {
      e.stopPropagation();
      const t = activeVList.tracks[Number(likeBtn.dataset.likeIdx)];
      if (t) {
        t.is_liked = !t.is_liked;
        likeBtn.classList.toggle("liked", t.is_liked);
        invoke("toggle_like", { trackId: t.id, liked: t.is_liked }).catch(() => {});
      }
      return;
    }
    const qAddBtn = e.target.closest("[data-qadd-idx]");
    if (qAddBtn && activeVList) {
      e.stopPropagation();
      const t = activeVList.tracks[Number(qAddBtn.dataset.qaddIdx)];
      if (t) {
        invoke("append_to_queue", { track: t });
        showToast(`Added "${t.title}" to Up Next`);
      }
      return;
    }
    const cardPlayFab = e.target.closest(".card-play-fab[data-card-play-kind][data-card-play-id]");
    if (cardPlayFab) {
      e.stopPropagation();
      if (guardGuestPlayback()) return;
      const kind = cardPlayFab.dataset.cardPlayKind;
      const id = cardPlayFab.dataset.cardPlayId;
      const title = cardPlayFab.dataset.cardPlayTitle || "collection";
      cardPlayFab.disabled = true;
      try {
        let detail = null;
        if (kind === "playlist") {
          detail =
            (await invoke("get_cached_playlist", { id }).catch(() => null)) ||
            (await invoke("get_playlist", { id }).catch(() => null));
        } else if (kind === "album") {
          detail =
            (await invoke("get_cached_album", { id }).catch(() => null)) ||
            (await invoke("get_album", { id }).catch(() => null));
        }
        if (detail && Array.isArray(detail.tracks) && detail.tracks.length) {
          state.activePlaylistId = kind === "playlist" ? id : null;
          renderSidebarPlaylists();
          invoke("play_queue", { tracks: detail.tracks, startIndex: 0 });
        } else {
          showToast(`No playable tracks found in "${title}"`);
        }
      } finally {
        cardPlayFab.disabled = false;
      }
      return;
    }
    const vRow = e.target.closest(".track-row[data-vidx]");
    if (vRow && activeVList) {
      if (guardGuestPlayback()) return;
      const idx = Number(vRow.dataset.vidx);
      if (state.route.name === "detail" && state.detail && state.detail.kind === "playlist") {
        state.activePlaylistId = state.detail.id;
      } else if (state.route.name === "library" && state.libraryTab === "liked") {
        state.activePlaylistId = "LM";
      } else {
        state.activePlaylistId = null;
      }
      renderSidebarPlaylists();
      if (activeVList.playMode === "radio") {
        const t = activeVList.tracks[idx];
        if (t) invoke("play_track_radio", { track: t });
      } else {
        invoke("play_queue", { tracks: activeVList.tracks, startIndex: idx });
      }
      return;
    }
    const listTrackRow = e.target.closest(".track-row[data-list-key], .qp-row[data-list-key], .history-row[data-list-key], .lyric-hit-row[data-list-key], .stat-rank-row[data-list-key]");
    if (listTrackRow) {
      if (guardGuestPlayback()) return;
      state.activePlaylistId = null;
      renderSidebarPlaylists();
      const list = window.__ytmLists && window.__ytmLists[listTrackRow.dataset.listKey];
      const idx = Number(listTrackRow.dataset.listIdx);
      if (list && list.length) {
        if (listTrackRow.dataset.playMode === "radio") {
          const t = list[idx];
          if (t) invoke("play_track_radio", { track: t });
        } else {
          invoke("play_queue", { tracks: list, startIndex: idx });
        }
      }
      return;
    }
    const openEl = e.target.closest("[data-open-kind][data-open-id]");
    if (openEl) {
      openDetail(openEl.dataset.openKind, openEl.dataset.openId);
    }
  });

  // ── Now Playing Drawer, Queue & 60 FPS Animated Synced Lyrics ────────────────
  let lyricRafId = 0;
  let lastActiveLyricIdx = -1;
  let lyricUserScrollUntil = 0;
  let lyricProgrammaticScrollUntil = 0;
  // Strictly monotonic forward lyric clock: prevents 250ms Rust/IFrame jitter from ever snapping
  // `lyricPos` backward (which caused completed words to blink back from `.sung` to `.sweeping`!).
  const lyricClockMono = { trackId: null, pos: 0, lastNow: 0, initialized: false };

  function resetMonotonicLyricClock() {
    lyricClockMono.trackId = null;
    lyricClockMono.pos = 0;
    lyricClockMono.lastNow = 0;
    lyricClockMono.initialized = false;
  }

  const stopLyricClockLoop = () => {
    if (lyricRafId) {
      cancelAnimationFrame(lyricRafId);
      lyricRafId = 0;
    }
  };

  const getRawAudioPositionSecs = () => {
    const deckClock = window.__ytmDeckClock ? window.__ytmDeckClock() : null;
    const curTrackId = state.player && state.player.current_track ? state.player.current_track.id : null;
    if (deckClock && curTrackId && deckClock.trackId === curTrackId) {
      if (deckClock.isStalled || !deckClock.isPlaying) {
        return Math.max(0, deckClock.positionSecs);
      }
      const rate = deckClock.playbackRate || state.playbackRate || 1.0;
      const elapsed = Math.max(0, (performance.now() - deckClock.syncedAtMs) / 1000);
      return Math.max(0, deckClock.positionSecs + Math.min(elapsed, 0.45) * rate);
    }
    return Math.max(0, (state.player && state.player.position_secs) || 0);
  };

  const getInterpolatedLyricTime = () => {
    const deckClock = window.__ytmDeckClock ? window.__ytmDeckClock() : null;
    const curTrackId = state.player && state.player.current_track ? state.player.current_track.id : null;
    const now = performance.now();
    const rate = (deckClock && deckClock.playbackRate) || state.playbackRate || 1.0;
    const hasLiveDeck = Boolean(deckClock && curTrackId && deckClock.trackId === curTrackId);
    const isStalled = Boolean(hasLiveDeck && deckClock.isStalled);
    const isPlaying = Boolean(
      hasLiveDeck
        ? deckClock.isPlaying
        : state.player && state.player.is_playing
    );

    let rawPos = (state.player && state.player.position_secs) || 0;
    if (hasLiveDeck) {
      if (isStalled || !deckClock.isPlaying) {
        // Frozen/stalled audio decoder: hold strictly at reported position with ZERO extrapolation
        // so lyrics NEVER jump +0.45s ahead and snap backward in a visual bounce loop!
        rawPos = Math.max(0, deckClock.positionSecs);
      } else {
        const elapsed = Math.max(0, (now - deckClock.syncedAtMs) / 1000);
        const clamped = Math.min(elapsed, 0.45) * rate;
        rawPos = Math.max(0, deckClock.positionSecs + clamped);
      }
    }

    if (!lyricClockMono.initialized || lyricClockMono.trackId !== curTrackId) {
      lyricClockMono.trackId = curTrackId;
      lyricClockMono.pos = rawPos;
      lyricClockMono.lastNow = now;
      lyricClockMono.initialized = true;
    } else if (!isPlaying || isStalled) {
      lyricClockMono.pos = rawPos;
      lyricClockMono.lastNow = now;
    } else {
      const dt = Math.min(0.1, Math.max(0, (now - lyricClockMono.lastNow) / 1000));
      lyricClockMono.lastNow = now;
      const drift = rawPos - lyricClockMono.pos;
      if (Math.abs(drift) >= 0.35 && !isStalled) {
        // Explicit seek, pause resume, or audio device switch: snap dead-on cleanly
        lyricClockMono.pos = rawPos;
      } else if (drift < 0) {
        // Small backward telemetry jitter (< 350ms): gently crawl forward without jumping backward
        lyricClockMono.pos += dt * rate * 0.35;
      } else {
        // Normal forward advancement with crisp 0.55 drift convergence
        lyricClockMono.pos += dt * rate + drift * 0.55;
      }
    }

    const totalOffsetSecs = (state.lyricOffsetSecs || 0) + (state.lyricsOffsetMs || 0) / 1000;
    return Math.max(0, lyricClockMono.pos + totalOffsetSecs);
  };

  const formatLyricOffset = (secs) => {
    const v = Math.round((Number(secs) || 0) * 10) / 10;
    if (Math.abs(v) < 0.05) return "0s";
    const numStr = Number.isInteger(v) ? String(v) : v.toFixed(1);
    return `${v > 0 ? "+" : ""}${numStr}s`;
  };

  const maybeRescaleEstimatedLyrics = (liveDurSecs) => {
    const l = state.lyrics;
    if (!l || !l.estimated || !Array.isArray(l.synced) || !l.synced.length) return;
    const dur = Number(liveDurSecs) || 0;
    if (dur <= 15 || Math.abs(dur - state.lyricsRescaledDur) < 4) return;
    const firstT = l.synced[0].time_secs;
    const lastLine = l.synced[l.synced.length - 1];
    const lastT = lastLine.time_secs;
    const lastEnd =
      typeof lastLine.end_secs === "number" && lastLine.end_secs > lastT ? lastLine.end_secs : lastT;
    const hasPreciseEndGaps = l.synced.some((line, idx) => {
      const next = l.synced[idx + 1];
      return (
        typeof line.end_secs === "number" &&
        line.end_secs > line.time_secs &&
        next &&
        next.time_secs - line.end_secs >= 3.0
      );
    });
    // Skip overwriting RMS-aligned Auto-Timed timings unless track duration changed dramatically (> 20s).
    if (hasPreciseEndGaps && Math.abs(lastEnd - dur) <= 20) {
      state.lyricsRescaledDur = dur;
      return;
    }
    const oldSpan = Math.max(8, lastEnd - firstT);
    const firstText = String(l.synced[0].text || "").trim();
    const firstWords = firstText.split(/\s+/).filter(Boolean).length;
    const shortIntroLine = firstText.length <= 16 || firstWords <= 3;
    const expectedStart = hasPreciseEndGaps
      ? Math.min(firstT, dur * 0.35)
      : shortIntroLine
        ? Math.max(4.5, Math.min(12.0, dur * 0.055))
        : Math.max(6.5, Math.min(15.0, dur * 0.075));
    const expectedEnd = Math.max(expectedStart + 12, dur - Math.max(5, Math.min(18, dur * 0.065)));
    if (Math.abs(lastEnd - expectedEnd) < (hasPreciseEndGaps ? 20 : 12)) {
      state.lyricsRescaledDur = dur;
      return;
    }
    const newSpan = Math.max(8, expectedEnd - expectedStart);
    const ratio = newSpan / oldSpan;
    l.synced.forEach((line, idx) => {
      const oldStart = line.time_secs;
      const newStart = Math.round((expectedStart + (oldStart - firstT) * ratio) * 100) / 100;
      line.time_secs = newStart;
      if (typeof line.end_secs === "number" && line.end_secs > oldStart) {
        const newEnd = Math.round((expectedStart + (line.end_secs - firstT) * ratio) * 100) / 100;
        line.end_secs = Math.max(newStart + 0.1, newEnd);
      }
      document.querySelectorAll(`.lyric-line[data-lidx="${idx}"]`).forEach((el) => {
        el.dataset.ltime = String(line.time_secs);
      });
    });
    state.lyricsRescaledDur = dur;
    lastActiveLyricIdx = -1;
  };

  const isLyricsUiVisible = () =>
    (state.npOpen && state.npTab === "lyrics") || (state.cinemaOpen && state.cinemaLyricsVisible);

  const getActiveLyricPanels = () => {
    const panels = [];
    if (state.npOpen && state.npTab === "lyrics") panels.push($("np-lyrics-panel"));
    if (state.cinemaOpen && state.cinemaLyricsVisible) panels.push($("cin-lyrics-panel"));
    return panels.filter(Boolean);
  };

  let lyricScrollRaf = 0;
  const cancelLyricScrollTween = () => {
    if (lyricScrollRaf) {
      cancelAnimationFrame(lyricScrollRaf);
      lyricScrollRaf = 0;
    }
  };

  // Crisp 420 ms ease-out cubic rAF scroll tween (cancelled instantly on user wheel / touch).
  const scrollLyricLineToCenter = (panel, lineEl, smooth = true) => {
    if (!panel || !lineEl) return;
    const targetTop = Math.max(
      0,
      lineEl.offsetTop - panel.clientHeight * 0.42 + lineEl.offsetHeight * 0.5
    );
    cancelLyricScrollTween();
    const from = panel.scrollTop;
    const delta = targetTop - from;
    lyricProgrammaticScrollUntil = performance.now() + 140;
    if (!smooth || Math.abs(delta) < 2 || document.hidden) {
      panel.scrollTop = targetTop;
      return;
    }
    const DURATION_MS = 420;
    const t0 = performance.now();
    const step = (now) => {
      const t = Math.min(1, (now - t0) / DURATION_MS);
      const eased = 1 - Math.pow(1 - t, 3);
      lyricProgrammaticScrollUntil = performance.now() + 140;
      panel.scrollTop = from + delta * eased;
      lyricScrollRaf = t < 1 ? requestAnimationFrame(step) : 0;
    };
    lyricScrollRaf = requestAnimationFrame(step);
  };

  const updateLyricResumePill = () => {
    const paused = performance.now() < lyricUserScrollUntil;
    document.querySelectorAll("[data-lyrics-resync]").forEach((btn) => {
      btn.classList.toggle("hidden", !paused);
    });
  };

  // Cache active `.lyric-line` & its `.lyric-w` spans + `.lyric-interlude` items per panel (zero per-frame DOM queries!)
  let cachedLyricActive = { panel: null, idx: -1, lineEl: null, words: null };
  let cachedLyricInterludes = new Map();
  let lastRawLyricIdx = -1;
  const clearLyricWordCache = () => {
    cachedLyricActive = { panel: null, idx: -1, lineEl: null, words: null };
  };
  const clearLyricInterludeCache = () => {
    cachedLyricInterludes.clear();
  };

  const getPanelInterludes = (panel) => {
    let list = cachedLyricInterludes.get(panel);
    if (!list) {
      list = Array.from(panel.querySelectorAll(".lyric-interlude")).map((el) => ({
        el,
        start: Number(el.dataset.istart) || 0,
        end: Number(el.dataset.iend) || 0,
        dots: Array.from(el.querySelectorAll(".interlude-dot")),
        active: false,
      }));
      cachedLyricInterludes.set(panel, list);
    }
    return list;
  };

  // Inline Tap-to-Sync micro-synchronizer state (Space/ArrowDown stamps line, Backspace undoes)
  const tapSync = {
    active: false,
    trackId: null,
    lines: [], // Array<{ text: string, timeSecs: number | null }>
    cursor: 0,
    publishing: false,
  };

  const syncActiveLyricLine = (forceScroll = false) => {
    if (tapSync.active || !isLyricsUiVisible() || !state.lyrics || !state.lyrics.synced.length || !state.player) {
      return;
    }
    const pos = getInterpolatedLyricTime();
    const lines = state.lyrics.synced;
    let rawActiveIdx = -1;
    for (let i = 0; i < lines.length; i++) {
      if (lines[i].time_secs <= pos + 0.08) rawActiveIdx = i;
      else break;
    }

    // Real `end_secs` release during long instrumental solos: if the current line has ended
    // (`pos > end_secs + 0.35`) and the next line is >= 2.2s away (or absent), clear `.active`.
    let releasedForSolo = false;
    if (rawActiveIdx >= 0) {
      const curL = lines[rawActiveIdx];
      const nextL = lines[rawActiveIdx + 1];
      if (
        typeof curL.end_secs === "number" &&
        curL.end_secs > curL.time_secs &&
        pos > curL.end_secs + 0.35
      ) {
        const gapAfterEnd = nextL ? nextL.time_secs - curL.end_secs : Infinity;
        if (gapAfterEnd >= 2.2) {
          releasedForSolo = true;
        }
      }
    }
    const activeIdx = releasedForSolo ? -1 : rawActiveIdx;

    updateLyricResumePill();
    const idxChanged = forceScroll || activeIdx !== lastActiveLyricIdx || rawActiveIdx !== lastRawLyricIdx;
    if (idxChanged) {
      lastActiveLyricIdx = activeIdx;
      lastRawLyricIdx = rawActiveIdx;
      clearLyricWordCache();
    }

    const now = performance.now();
    const panels = getActiveLyricPanels();
    // Keep Apple Music-grade syllable sweep on Word-Synced & Synced Lyrics;
    // Auto-Timed (Estimated) uses crisp whole-line highlight (NO per-syllable sweep!).
    const isEst = Boolean(state.lyrics.estimated);
    const allowKaraokeSweep = Boolean(state.karaokeSweep && !isEst);

    panels.forEach((panel) => {
      if (idxChanged) {
        const lineEls = panel.querySelectorAll(".lyric-line");
        lineEls.forEach((el, idx) => {
          const isAct = idx === activeIdx;
          const isPast = rawActiveIdx >= 0 && (releasedForSolo ? idx <= rawActiveIdx : idx < rawActiveIdx);
          const isNextUp = rawActiveIdx >= 0 && idx === rawActiveIdx + 1;
          const isFar = rawActiveIdx >= 0 && idx > rawActiveIdx + 1;
          const isNear = activeIdx >= 0 && Math.abs(idx - activeIdx) === 1;
          el.classList.toggle("active", isAct);
          el.classList.toggle("past", isPast);
          el.classList.toggle("next-up", isNextUp);
          el.classList.toggle("far", isFar);
          el.classList.toggle("near", isNear);
          el.classList.toggle("karaoke-sweep", isAct && allowKaraokeSweep);
        });

        if (activeIdx >= 0 && (forceScroll || now >= lyricUserScrollUntil)) {
          const activeEl = panel.querySelector(`.lyric-line[data-lidx="${activeIdx}"]`);
          if (activeEl) scrollLyricLineToCenter(panel, activeEl, !forceScroll);
        }
      }

      // Apple Music 3-dot instrumental interlude (`• • •`): activate during intros & solos
      // and drive the 3 dots progressively (`0%..33%`, `33%..66%`, `66%..100%`) using GPU opacity/scale.
      const interludes = getPanelInterludes(panel);
      for (let iIdx = 0; iIdx < interludes.length; iIdx++) {
        const item = interludes[iIdx];
        const isInterludeAct = pos >= item.start && pos < item.end;
        if (isInterludeAct) {
          if (!item.active) {
            item.active = true;
            item.el.classList.add("active");
            if (forceScroll || now >= lyricUserScrollUntil) {
              scrollLyricLineToCenter(panel, item.el, !forceScroll);
            }
          }
          const frac = Math.max(0, Math.min(1, (pos - item.start) / Math.max(0.5, item.end - item.start)));
          for (let d = 0; d < item.dots.length; d++) {
            const dot = item.dots[d];
            const dProg = Math.max(0, Math.min(1, (frac - d / 3) * 3));
            const op = (0.24 + 0.76 * dProg).toFixed(2);
            const sc = (0.72 + 0.36 * dProg).toFixed(3);
            if (dot._lastOp !== op) {
              dot._lastOp = op;
              dot.style.opacity = op;
              dot.style.transform = `scale(${sc})`;
            }
          }
        } else if (item.active) {
          item.active = false;
          item.el.classList.remove("active");
          for (let d = 0; d < item.dots.length; d++) {
            const dot = item.dots[d];
            dot._lastOp = null;
            dot.style.opacity = "";
            dot.style.transform = "";
          }
        }
      }

      // Smooth 60 FPS zero-reflow liquid syllable sweep on 100% of tracks when Karaoke is ON!
      const curLine = activeIdx >= 0 ? lines[activeIdx] : null;
      if (curLine && allowKaraokeSweep) {
        if (cachedLyricActive.panel !== panel || cachedLyricActive.idx !== activeIdx || !cachedLyricActive.lineEl) {
          const activeEl = panel.querySelector(`.lyric-line[data-lidx="${activeIdx}"]`);
          cachedLyricActive = {
            panel,
            idx: activeIdx,
            lineEl: activeEl,
            words: activeEl ? activeEl.querySelectorAll(".lyric-w") : null,
          };
        }
        const wordEls = cachedLyricActive.words;
        if (wordEls && wordEls.length > 0) {
          for (let wIdx = 0; wIdx < wordEls.length; wIdx++) {
            const wEl = wordEls[wIdx];
            const ws = Number(wEl.dataset.ws) || 0;
            const we = Number(wEl.dataset.we) || ws + 0.04;
            const prog = Math.max(
              0,
              Math.min(1, (pos + 0.04 - ws) / Math.max(0.04, we - ws))
            );
            const isSung = prog >= 0.998;
            const isSweeping = !isSung && prog > 0.002;
            if (isSung !== wEl.classList.contains("sung")) {
              wEl.classList.toggle("sung", isSung);
            }
            if (isSweeping !== wEl.classList.contains("sweeping")) {
              wEl.classList.toggle("sweeping", isSweeping);
            }
            if (isSweeping && !isAndroidTv) {
              const wp = Math.round(prog * 108); // 1% step (0% -> 108%): visually identical, 4x-6x less GPU re-rasterization!
              if (wEl._lastWp === undefined || Math.abs(wp - wEl._lastWp) >= 1.0) {
                wEl._lastWp = wp;
                wEl.style.setProperty("--wp", `${wp}%`);
              }
            }
          }
        }
      }
    });
  };

  const isLyricsPlaybackActive = () => {
    if (state.player && state.player.is_playing) return true;
    if (typeof window.__ytmDeckClock === "function") {
      try {
        const dc = window.__ytmDeckClock();
        if (dc && dc.isPlaying) return true;
      } catch (_) {}
    }
    return false;
  };

  const startLyricClockLoop = () => {
    stopLyricClockLoop();
    if (
      !isLyricsUiVisible() ||
      !state.lyrics ||
      !state.lyrics.synced ||
      !state.lyrics.synced.length ||
      isUiSuspended()
    ) {
      return;
    }
    // Zero-CPU when paused: render the paused position once and do NOT spin rAF!
    if (!isLyricsPlaybackActive()) {
      syncActiveLyricLine(false);
      return;
    }
    let lastLyricTickMs = 0;
    const tick = (ts) => {
      if (
        !isLyricsUiVisible() ||
        !state.lyrics ||
        !state.lyrics.synced ||
        !state.lyrics.synced.length ||
        isUiSuspended() ||
        !isLyricsPlaybackActive()
      ) {
        lyricRafId = 0;
        return;
      }
      // Cap lyric clock at ~48 FPS on desktop (20 ms) and 20 FPS on Android TV (50 ms) — visually identical, 2.5x less CPU!
      const lyricGateMs = isAndroidTv ? 50 : 20;
      if (lastLyricTickMs && ts - lastLyricTickMs < lyricGateMs) {
        lyricRafId = requestAnimationFrame(tick);
        return;
      }
      lastLyricTickMs = ts;
      syncActiveLyricLine(false);
      lyricRafId = requestAnimationFrame(tick);
    };
    lyricRafId = requestAnimationFrame(tick);
  };

  document.addEventListener("visibilitychange", () => {
    if (isUiSuspended()) stopLyricClockLoop();
    else startLyricClockLoop();
  });

  const markManualLyricScroll = () => {
    if (performance.now() < lyricProgrammaticScrollUntil) return;
    if (!state.lyrics || !state.lyrics.synced || !state.lyrics.synced.length) return;
    lyricUserScrollUntil = performance.now() + 4200;
    updateLyricResumePill();
  };

  [$("np-lyrics-panel"), $("cin-lyrics-panel")].forEach((panel) => {
    if (!panel) return;
    const onUserScrollIntent = () => {
      cancelLyricScrollTween();
      lyricProgrammaticScrollUntil = 0;
      markManualLyricScroll();
    };
    panel.addEventListener("wheel", onUserScrollIntent, { passive: true });
    panel.addEventListener("touchstart", onUserScrollIntent, { passive: true });
    panel.addEventListener(
      "scroll",
      () => {
        if (performance.now() >= lyricProgrammaticScrollUntil) {
          markManualLyricScroll();
        }
      },
      { passive: true }
    );
  });

  const syncNpTabIndicator = (instant = false) => {
    const tabsEl = $("np-tabs");
    const indEl = $("np-tab-indicator");
    if (!tabsEl || !indEl) return;
    const activeTab = tabsEl.querySelector(".np-tab.active");
    if (!activeTab || tabsEl.offsetWidth <= 0) {
      tabsEl.classList.remove("has-indicator");
      return;
    }
    if (instant) indEl.style.transition = "none";
    indEl.style.width = `${activeTab.offsetWidth}px`;
    indEl.style.transform = `translate3d(${activeTab.offsetLeft}px, 0, 0)`;
    tabsEl.classList.add("has-indicator");
    if (instant) {
      requestAnimationFrame(() => {
        indEl.style.transition = "";
      });
    }
  };

  const syncNoLyricsLayout = () => {
    const noLyrics = state.lyricsAvailable === "no";
    const cinStage = $("cinema-stage");
    if (cinStage) {
      cinStage.classList.toggle("lyrics-hidden", !state.cinemaLyricsVisible);
      cinStage.classList.toggle("no-lyrics-auto", state.cinemaLyricsVisible && noLyrics);
    }
    const npInner = $("np-inner");
    const npNote = $("np-no-lyrics-note");
    const collapseNp = state.npTab === "lyrics" && noLyrics;
    if (npInner) npInner.classList.toggle("np-no-lyrics", collapseNp);
    if (npNote) npNote.classList.toggle("hidden", !collapseNp);
    if (state.npOpen && !collapseNp) {
      requestAnimationFrame(() => syncNpTabIndicator(false));
    }
    syncDriveParticles();
  };

  const setNpTab = (tabName) => {
    state.npTab = tabName;
    document.querySelectorAll(".np-tab").forEach((t) =>
      t.classList.toggle("active", t.dataset.nptab === state.npTab)
    );
    $("np-queue-panel").classList.toggle("hidden", state.npTab !== "queue");
    $("np-lyrics-panel").classList.toggle("hidden", state.npTab !== "lyrics");
    if (state.npTab === "lyrics") {
      ensureLyricsLoaded();
      startLyricClockLoop();
    } else {
      if (!isLyricsUiVisible()) stopLyricClockLoop();
      renderQueuePanel();
    }
    syncNoLyricsLayout();
    syncNpTabIndicator(false);
  };

  let npSpatialDepth = { reset() {}, impulse() {} };
  let cinSpatialDepth = { reset() {}, impulse() {} };

  let npAnimTimer = 0;
  let npCleanupTimer = 0;
  let npToggleToken = 0;

  const toggleNowPlaying = (force, preferredTab = null) => {
    const next = typeof force === "boolean" ? force : !state.npOpen;
    const token = ++npToggleToken;
    clearTimeout(npAnimTimer);
    clearTimeout(npCleanupTimer);

    state.npOpen = next;
    const el = $("now-playing-view");
    el.classList.add("np-animating");
    document.body.classList.add("np-transitioning");
    document.body.classList.toggle("np-open", next);
    el.classList.toggle("open", next);
    el.setAttribute("aria-hidden", String(!next));
    $("pb-np-toggle").classList.toggle("open", next);
    npAnimTimer = setTimeout(() => {
      el.classList.remove("np-animating");
      document.body.classList.remove("np-transitioning");
    }, 320);

    if (next) {
      // Hydrate `#np-art` lazily ONLY when Now Playing opens (drops offscreen HD bitmap when closed!)
      const npArt = $("np-art");
      if (npArt && npArt.dataset.baseArt && npArt.getAttribute("src") !== npArt.dataset.baseArt) {
        npArt.src = npArt.dataset.baseArt;
      }
      // Decouple heavy DOM/lyrics/queue work from Frame 1 so the 280ms GPU slide-up commits cleanly!
      requestAnimationFrame(() => {
        if (token !== npToggleToken || !state.npOpen) return;
        syncAuroraVisibility();
        syncDriveParticles();
        if (window.__ytmStage3SyncSurface) window.__ytmStage3SyncSurface();
        requestAnimationFrame(() => {
          if (token !== npToggleToken || !state.npOpen) return;
          if (preferredTab) setNpTab(preferredTab);
          else {
            renderQueuePanel();
            if (state.npTab === "lyrics") {
              ensureLyricsLoaded();
              startLyricClockLoop();
            }
          }
          syncNoLyricsLayout();
          syncNpTabIndicator(true);
        });
      });
    } else {
      npSpatialDepth.reset();
      syncAuroraVisibility();
      syncDriveParticles();
      if (window.__ytmStage3SyncSurface) window.__ytmStage3SyncSurface();
      if (!isLyricsUiVisible()) {
        stopLyricClockLoop();
      }
      npCleanupTimer = setTimeout(() => {
        if (!state.npOpen) {
          $("np-lyrics-panel").innerHTML = "";
          const npArt = $("np-art");
          if (npArt) npArt.removeAttribute("src");
          const npArtNext = $("np-art-next");
          if (npArtNext) npArtNext.removeAttribute("src");
          scheduleWebviewTrim();
        }
      }, 300);
    }
  };

  // ── Immersive Fullscreen Cinema Listening Screen (F / F11, Esc to exit) ─────
  let cinHudTimer = null;

  const hideCinemaHudNow = () => {
    if (!state.cinemaOpen || state.cinScrubbing) return;
    $("cinema-hud").classList.add("hud-hidden");
    $("cinema-view").classList.add("hud-idle");
  };

  const showCinemaHud = (autoHide = true) => {
    $("cinema-hud").classList.remove("hud-hidden");
    $("cinema-view").classList.remove("hud-idle");
    clearTimeout(cinHudTimer);
    if (autoHide && state.cinemaOpen && !state.cinScrubbing) {
      cinHudTimer = setTimeout(hideCinemaHudNow, isAndroidTv ? 4500 : 3500);
    }
  };

  // Forces a 2-frame compositor re-commit of the frosted chrome (swap-chain resize after fullscreen).
  let chromeRepaintToken = 0;
  const forceChromeRepaint = () => {
    const token = ++chromeRepaintToken;
    const els = [document.querySelector(".player-bar"), document.querySelector(".titlebar")].filter(Boolean);
    els.forEach((el) => el.classList.add("fs-repaint"));
    requestAnimationFrame(() =>
      requestAnimationFrame(() => {
        if (token !== chromeRepaintToken) return;
        els.forEach((el) => el.classList.remove("fs-repaint"));
      })
    );
  };
  let trimMemTimer = 0;
  const scheduleWebviewTrim = () => {
    clearTimeout(trimMemTimer);
    trimMemTimer = setTimeout(() => {
      if (!state.npOpen && !state.cinemaOpen) invoke("trim_webview_memory").catch(() => {});
    }, 900);
  };

  let cinAnimTimer = 0;
  let cinCloseTimer = 0;
  let cinCurtainTimer = 0;
  let cinRestoreTimer = 0;
  let tvCinemaSettledTimer = 0;
  let cinToggleToken = 0;
  let cinTransitionMode = "idle"; // "idle" | "entering" | "exiting"

  const clearAllCinemaTimers = () => {
    clearTimeout(cinAnimTimer);
    clearTimeout(cinCloseTimer);
    clearTimeout(cinCurtainTimer);
    clearTimeout(cinHudTimer);
    clearTimeout(tvCinemaSettledTimer);
    tvCinemaSettledTimer = 0;
  };

  const triggerCinemaRestoreFade = () => {
    clearTimeout(cinRestoreTimer);
    // NEVER reduce `.now-playing`'s own container opacity (which would let Home/Sidebar bleed through!).
    // Animate only the inner artwork + queue/lyrics layer (`#np-inner`) while `.now-playing` stays 100% opaque `#06060b`.
    const target = state.npOpen ? $("np-inner") : $("view-root");
    if (!target) return;
    target.classList.remove("cinema-restore-fade");
    void target.offsetWidth;
    target.classList.add("cinema-restore-fade");
    cinRestoreTimer = setTimeout(() => {
      target.classList.remove("cinema-restore-fade");
    }, 180);
  };

  const finishCinemaOpenUi = (token) => {
    const el = $("cinema-view");
    if (!el || token !== cinToggleToken) return;
    state.cinemaOpen = true;
    cinTransitionMode = "idle";
    // Hydrate `#cin-art` lazily ONLY while Cinema Mode is open (releases decoded HD bitmap on close!)
    const cinArt = $("cin-art");
    if (cinArt && cinArt.dataset.baseArt && cinArt.getAttribute("src") !== cinArt.dataset.baseArt) {
      cinArt.src = cinArt.dataset.baseArt;
    }
    closePopovers();
    syncNoLyricsLayout();
    el.classList.remove("curtain-in", "closing-inner", "curtain-out");
    el.classList.add("cin-animating", "open");
    document.body.classList.add("cinema-mode");
    el.setAttribute("aria-hidden", "false");
    showCinemaHud(true);
    measureScrubTracks();
    syncScrubRaf();
    syncAuroraVisibility();
    syncDriveParticles();
    if (window.__ytmStage3SyncSurface) window.__ytmStage3SyncSurface();
    cinAnimTimer = setTimeout(() => {
      if (token === cinToggleToken) el.classList.remove("cin-animating");
    }, 360);
    if (isAndroidTv) {
      if (typeof window.__ytmReleaseTvRailGpu === "function") {
        window.__ytmReleaseTvRailGpu();
      }
      // Wait until Cinema open transition settles, then hide underlying Home/Topbar layers to reclaim GL mtrack VRAM!
      clearTimeout(tvCinemaSettledTimer);
      tvCinemaSettledTimer = setTimeout(() => {
        if (token === cinToggleToken && state.cinemaOpen) {
          document.body.classList.add("tv-cinema-settled");
        }
      }, 450);
    }
    if (state.cinemaLyricsVisible) {
      if (isAndroidTv) {
        // Defer lyric DOM parsing/mounting until after the Cinema open transition completes!
        setTimeout(() => {
          if (token !== cinToggleToken || !state.cinemaOpen || !state.cinemaLyricsVisible) return;
          ensureLyricsLoaded();
          startLyricClockLoop();
        }, 260);
      } else {
        requestAnimationFrame(() => {
          if (token !== cinToggleToken || !state.cinemaOpen) return;
          ensureLyricsLoaded();
          startLyricClockLoop();
        });
      }
    }
  };

  const finishCinemaCloseUi = (token, dissolveCurtain) => {
    const el = $("cinema-view");
    if (!el || token !== cinToggleToken) return;
    clearTimeout(cinHudTimer);
    clearTimeout(tvCinemaSettledTimer);
    tvCinemaSettledTimer = 0;
    document.body.classList.remove("tv-cinema-settled");
    cinSpatialDepth.reset();
    state.cinemaOpen = false;
    syncScrubRaf();
    document.body.classList.remove("cinema-mode");
    $("cinema-hud").classList.remove("hud-hidden");
    syncAuroraVisibility();
    syncDriveParticles();
    if (window.__ytmStage3SyncSurface) window.__ytmStage3SyncSurface();
    // Never let stale Game Mode linger when our own window exits fullscreen in foreground.
    if (state.gameMode && document.hasFocus()) {
      state.gameMode = false;
      document.body.classList.remove("game-mode");
      if (winterEngine && winterEngine.setGameMode) winterEngine.setGameMode(false);
      if (auroraEngine && auroraEngine.setGameMode) auroraEngine.setGameMode(false);
      if (window.__ytmSetGameMode) window.__ytmSetGameMode(false);
      if (window.__ytmSetPlayerBackground) window.__ytmSetPlayerBackground(false);
    }
    forceChromeRepaint();
    requestAnimationFrame(() => measureScrubTracks());

    const finalizeCleanup = () => {
      if (token !== cinToggleToken) return;
      cinTransitionMode = "idle";
      el.classList.remove("curtain-in", "open", "closing-inner", "curtain-out", "cin-animating", "hud-idle");
      el.setAttribute("aria-hidden", "true");
      if (state.npOpen && state.npTab === "lyrics") ensureLyricsLoaded();
      else $("cin-lyrics-panel").innerHTML = "";
      // Release decoded HD Cinema cover bitmaps when Cinema Mode is closed to save Blink RAM!
      const cinArt = $("cin-art");
      if (cinArt) cinArt.removeAttribute("src");
      const cinArtNext = $("cin-art-next");
      if (cinArtNext) cinArtNext.removeAttribute("src");
      if (!isLyricsUiVisible()) stopLyricClockLoop();
      scheduleWebviewTrim();
    };

    if (dissolveCurtain) {
      el.classList.remove("curtain-in", "open", "closing-inner");
      el.classList.add("cin-animating", "curtain-out");
      cinCloseTimer = setTimeout(finalizeCleanup, 175);
    } else {
      triggerCinemaRestoreFade();
      finalizeCleanup();
    }
  };

  // Used for external OS-initiated fullscreen changes when no local curtain choreography is running
  const applyCinemaModeUi = (open) => {
    const next = Boolean(open);
    const el = $("cinema-view");
    if (!el) return;
    if (
      cinTransitionMode === "idle" &&
      state.cinemaOpen === next &&
      el.classList.contains("open") === next
    ) {
      return;
    }
    const token = ++cinToggleToken;
    clearAllCinemaTimers();
    if (next) {
      finishCinemaOpenUi(token);
    } else {
      finishCinemaCloseUi(token, false);
    }
  };

  const setCinemaMode = (open) => {
    const target = Boolean(open);
    const el = $("cinema-view");
    const token = ++cinToggleToken;
    clearAllCinemaTimers();

    if (target) {
      // Opaque Curtain Enter Sequence:
      // 1. Cover viewport with solid `#06060b` curtain (`110ms`) while inner layers stay hidden.
      // 2. Invoke `win_set_fullscreen(true)` BEHIND the opaque curtain (zero stretched titlebar/bar flash!).
      // 3. Wait 2 animation frames after OS fullscreen settles, then glide inner layers in smoothly!
      cinTransitionMode = "entering";
      closePopovers();
      syncNoLyricsLayout();
      if (el) {
        el.classList.remove("open", "closing-inner", "curtain-out");
        el.classList.add("cin-animating");
        el.setAttribute("aria-hidden", "false");
        void el.offsetWidth;
        el.classList.add("curtain-in");
      }
      cinCurtainTimer = setTimeout(() => {
        if (token !== cinToggleToken) return;
        invoke("win_set_fullscreen", { fullscreen: true })
          .catch(() => {})
          .finally(() => {
            requestAnimationFrame(() => {
              requestAnimationFrame(() => {
                if (token !== cinToggleToken) return;
                finishCinemaOpenUi(token);
              });
            });
          });
      }, 115);
    } else if (
      el &&
      (state.cinemaOpen || el.classList.contains("open") || el.classList.contains("curtain-in"))
    ) {
      // Restore underlying Home/Topbar immediately BEFORE exit curtain dissolves so there is zero black flash on TV.
      document.body.classList.remove("tv-cinema-settled");
      // Opaque Curtain Exit Sequence:
      // 1. Fade ONLY inner content (`140ms`) while solid `#06060b` curtain STAYS at `opacity: 1`!
      // 2. Invoke `win_set_fullscreen(false)` BEHIND the opaque curtain (zero stretched taskbar flash!).
      // 3. Wait 3 animation frames for normal/maximized bounds & taskbar to settle, then dissolve curtain `1 -> 0` (`160ms`)!
      cinTransitionMode = "exiting";
      cinSpatialDepth.reset();
      el.classList.remove("curtain-in", "curtain-out");
      el.classList.add("cin-animating", "closing-inner");
      cinCurtainTimer = setTimeout(() => {
        if (token !== cinToggleToken) return;
        invoke("win_set_fullscreen", { fullscreen: false })
          .catch(() => {})
          .finally(() => {
            requestAnimationFrame(() => {
              requestAnimationFrame(() => {
                requestAnimationFrame(() => {
                  if (token !== cinToggleToken) return;
                  finishCinemaCloseUi(token, true);
                });
              });
            });
          });
      }, 145);
    } else {
      finishCinemaCloseUi(token, false);
      invoke("win_set_fullscreen", { fullscreen: false }).catch(() => {});
    }
  };

  const toggleCinemaMode = () => setCinemaMode(!(state.cinemaOpen || cinTransitionMode === "entering"));

  const setCinemaLyricsVisible = (visible) => {
    state.cinemaLyricsVisible = Boolean(visible);
    syncNoLyricsLayout();
    const btn = $("cin-toggle-lyrics");
    if (btn) {
      btn.classList.toggle("active", state.cinemaLyricsVisible);
      btn.setAttribute("aria-pressed", String(state.cinemaLyricsVisible));
    }
    if (state.cinemaOpen && state.cinemaLyricsVisible) {
      ensureLyricsLoaded();
      startLyricClockLoop();
    } else if (!isLyricsUiVisible()) {
      stopLyricClockLoop();
    }
  };

  $("cinema-view").addEventListener("mousemove", () => {
    if (state.cinemaOpen) showCinemaHud(true);
  });
  $("cinema-view").addEventListener("mousedown", () => {
    if (state.cinemaOpen) showCinemaHud(true);
  });
  $("cinema-view").addEventListener(
    "wheel",
    () => {
      if (state.cinemaOpen) showCinemaHud(true);
    },
    { passive: true }
  );

  $("np-fullscreen").addEventListener("click", () => toggleCinemaMode());
  $("cin-exit").addEventListener("click", () => setCinemaMode(false));
  $("cin-toggle-lyrics").addEventListener("click", () =>
    setCinemaLyricsVisible(!state.cinemaLyricsVisible)
  );
  $("cin-toggle-aurora").addEventListener("click", () => toggleAnimatedBg());
  $("cin-prev").addEventListener("click", () => {
    if (guardGuestPlayback()) return;
    lastTrackNavDir = -1;
    invoke("previous_track");
  });
  $("cin-play").addEventListener("click", () => {
    if (guardGuestPlayback()) return;
    invoke("toggle_play_pause");
  });
  $("cin-next").addEventListener("click", () => {
    if (guardGuestPlayback()) return;
    lastTrackNavDir = 1;
    invoke("next_track");
  });
  $("cin-like").addEventListener("click", () => {
    const t = state.player && state.player.current_track;
    if (!t) return;
    invoke("toggle_like", { trackId: t.id, liked: !t.is_liked }).catch(() => {});
  });
  $("cin-speed").addEventListener("click", () => {
    const idx = PLAYBACK_RATES.findIndex((r) => Math.abs(r - state.playbackRate) < 0.01);
    const nextRate = PLAYBACK_RATES[(idx + 1) % PLAYBACK_RATES.length];
    setPlaybackRate(nextRate);
  });
  $("cin-mute").addEventListener("click", () => {
    invoke("toggle_mute");
    if (state.player) showVolToast(state.player.volume, !state.player.muted);
  });
  $("cin-volume").addEventListener("input", (e) => {
    const vol = parseFloat(e.target.value);
    showVolToast(vol, vol <= 0.001);
    invoke("set_volume", { volume: vol });
  });
  $("cin-vol-wrap").addEventListener(
    "wheel",
    (e) => {
      e.preventDefault();
      e.stopPropagation();
      const dir = e.deltaY < 0 ? 1 : -1;
      applyVolumeStep(dir * 0.05);
      showCinemaHud(true);
    },
    { passive: false }
  );

  // ── Clickable Artist & Album Links (Player Bar, Now Playing, Cinema Mode) ──
  const renderTrackMetaLinks = (containerEl, track) => {
    if (!containerEl) return;
    if (!track) {
      containerEl.textContent = "";
      return;
    }
    const artistText = track.artist || "YouTube Music";
    const albumText = (track.album || "").trim();
    let html = `<span class="meta-link" data-meta-nav="artist" title="Open artist: ${esc(artistText)}">${esc(artistText)}</span>`;
    if (albumText) {
      html += `<span class="meta-sep"> · </span><span class="meta-link" data-meta-nav="album" title="Open album: ${esc(albumText)}">${esc(albumText)}</span>`;
    }
    containerEl.innerHTML = html;
  };

  const handleMetaLinkClick = (e) => {
    const link = e.target.closest(".meta-link[data-meta-nav]");
    if (!link) return;
    e.preventDefault();
    e.stopPropagation();
    const track = state.player && state.player.current_track;
    if (!track) return;

    closePopovers();
    if (state.cinemaOpen) setCinemaMode(false);
    if (state.npOpen) toggleNowPlaying(false);

    const navKind = link.dataset.metaNav;
    if (navKind === "artist") {
      if (track.artist_id) openDetail("artist", track.artist_id);
      else if (track.artist) runSearch(track.artist);
    } else if (navKind === "album") {
      if (track.album_id) openDetail("album", track.album_id);
      else if (track.album) runSearch(`${track.artist || ""} ${track.album}`.trim());
    }
  };

  [$("pb-artist"), $("np-artist"), $("cin-artist")].forEach((el) => {
    if (el) el.addEventListener("click", handleMetaLinkClick);
  });

  // ── Full-Window 3D Critically-Damped Spring Physics + Kinetic G-Force Trailing Depth Shadows ──
  // Frame-rate-independent (60 / 120 / 144 Hz identical inertia) and self-stopping (`0%` idle CPU!).
  const createSpatialDepthController = ({
    frameEl,
    haloEl,
    floorEl,
    specularEl,
    trail1El,
    trail2El,
    metaEl,
    isActiveFn,
  }) => {
    if (!frameEl) return { reset() {}, impulse() {} };
    let tx = 0;
    let ty = 0;
    // Main cover spring (cx, cy, vx, vy)
    let cx = 0;
    let cy = 0;
    let vx = 0;
    let vy = 0;
    // Soft lagging depth-trail springs (trail 1 & deeper trail 2)
    let t1x = 0;
    let t1y = 0;
    let t1vx = 0;
    let t1vy = 0;
    let t2x = 0;
    let t2y = 0;
    let t2vx = 0;
    let t2vy = 0;
    // Kinetic G-force acceleration impulse (track skip / swipe momentum)
    let impX = 0;
    let impVx = 0;
    let impZ = 0;
    let impVz = 0;

    let rafId = 0;
    let lastTs = 0;

    const stepSpring = (x, v, target, k, c, dt) => {
      const acc = (target - x) * k - v * c;
      const nv = v + acc * dt;
      const nx = x + nv * dt;
      return [nx, nv];
    };

    const applyTransforms = () => {
      const mag = Math.min(1.2, Math.hypot(cx, cy));
      const speed = Math.hypot(vx, vy);
      const impMag = Math.abs(impX) + Math.abs(impZ);
      const activeMotion = mag > 0.0015 || speed > 0.002 || impMag > 0.0015;

      // Full-screen responsive tilt (±6.5 deg) + subtle acceleration lean & push-back scale
      const rx = -(cy * 6.4);
      const ry = cx * 6.4 + impX * 4.2;
      const tz = activeMotion ? 18 * Math.min(1, mag * 1.25) - Math.max(0, impZ) * 14 : 0;
      const impScale = 1.0 - Math.max(0, impZ) * 0.018;

      if (activeMotion) {
        frameEl.style.setProperty("--tilt-rx", `${rx.toFixed(3)}deg`);
        frameEl.style.setProperty("--tilt-ry", `${ry.toFixed(3)}deg`);
        frameEl.style.setProperty("--tilt-tz", `${tz.toFixed(2)}px`);
        frameEl.style.setProperty("--imp-scale", impScale.toFixed(4));
      } else {
        frameEl.style.setProperty("--tilt-rx", "0deg");
        frameEl.style.setProperty("--tilt-ry", "0deg");
        frameEl.style.setProperty("--tilt-tz", "0px");
        frameEl.style.setProperty("--imp-scale", "1");
      }

      // Pure neutral white subtle diffused specular highlight (`0.14..0.24` max — zero glare on white covers!)
      if (specularEl) {
        specularEl.style.transform = `translate3d(${(cx * 20).toFixed(2)}px, ${(cy * 16).toFixed(2)}px, 0)`;
        specularEl.style.opacity = (0.14 + Math.min(0.10, mag * 0.10)).toFixed(3);
      }

      if (haloEl) {
        haloEl.style.transform = `translate3d(${(-cx * 18 - impX * 14).toFixed(2)}px, ${(-cy * 15).toFixed(2)}px, 0)`;
      }
      if (floorEl) {
        floorEl.style.transform = `translate3d(${(-cx * 10 - impX * 10).toFixed(2)}px, 0, 0)`;
      }
      if (metaEl) {
        metaEl.style.transform = `translate3d(${(cx * 5 + impX * 6).toFixed(2)}px, ${(cy * 3.5).toFixed(2)}px, 0)`;
      }

      // Kinetic "Car Acceleration / G-Force" lagging depth trails (stretch cleanly behind on fast sweeps & track skips!)
      const lag1x = (t1x - cx) * 32 - vx * 4.4 - impX * 26;
      const lag1y = (t1y - cy) * 26 - vy * 3.8;
      const lag2x = (t2x - cx) * 56 - vx * 7.8 - impX * 48;
      const lag2y = (t2y - cy) * 44 - vy * 6.6;
      const trailMag1 = Math.hypot(lag1x, lag1y);
      const trailMag2 = Math.hypot(lag2x, lag2y);

      if (trail1El) {
        const op1 = Math.min(0.32, trailMag1 / 46);
        if (op1 > 0.006) {
          const s1 = 0.984 - Math.min(0.020, trailMag1 * 0.00045);
          trail1El.style.transform = `translate3d(${lag1x.toFixed(2)}px, ${lag1y.toFixed(2)}px, 0) scale(${s1.toFixed(4)})`;
          trail1El.style.opacity = op1.toFixed(3);
        } else {
          trail1El.style.transform = "translate3d(0px, 0px, 0) scale(0.985)";
          trail1El.style.opacity = "0";
        }
      }
      if (trail2El) {
        const op2 = Math.min(0.18, trailMag2 / 72);
        if (op2 > 0.006) {
          const s2 = 0.962 - Math.min(0.028, trailMag2 * 0.00045);
          trail2El.style.transform = `translate3d(${lag2x.toFixed(2)}px, ${lag2y.toFixed(2)}px, 0) scale(${s2.toFixed(4)})`;
          trail2El.style.opacity = op2.toFixed(3);
        } else {
          trail2El.style.transform = "translate3d(0px, 0px, 0) scale(0.96)";
          trail2El.style.opacity = "0";
        }
      }
    };

    const zeroAll = () => {
      tx = ty = cx = cy = vx = vy = 0;
      t1x = t1y = t1vx = t1vy = 0;
      t2x = t2y = t2vx = t2vy = 0;
      impX = impVx = impZ = impVz = 0;
      lastTs = 0;
      applyTransforms();
    };

    const tick = (now) => {
      rafId = 0;
      if (!isActiveFn() || isUiSuspended()) {
        zeroAll();
        return;
      }
      if (!lastTs) lastTs = now;
      const dt = Math.min(0.05, Math.max(0.001, (now - lastTs) / 1000));
      lastTs = now;

      // Critically-damped springs: c = 2 * sqrt(k) -> zero overshoot, identical on 60/120/144 Hz!
      [cx, vx] = stepSpring(cx, vx, tx, 132, 23.0, dt);
      [cy, vy] = stepSpring(cy, vy, ty, 132, 23.0, dt);
      [t1x, t1vx] = stepSpring(t1x, t1vx, cx, 58, 15.2, dt);
      [t1y, t1vy] = stepSpring(t1y, t1vy, cy, 58, 15.2, dt);
      [t2x, t2vx] = stepSpring(t2x, t2vx, t1x, 34, 11.7, dt);
      [t2y, t2vy] = stepSpring(t2y, t2vy, t1y, 34, 11.7, dt);
      [impX, impVx] = stepSpring(impX, impVx, 0, 86, 18.5, dt);
      [impZ, impVz] = stepSpring(impZ, impVz, 0, 96, 19.6, dt);

      const settled =
        Math.abs(tx - cx) < 0.0012 &&
        Math.abs(ty - cy) < 0.0012 &&
        Math.abs(vx) < 0.002 &&
        Math.abs(vy) < 0.002 &&
        Math.abs(t1x - cx) < 0.0015 &&
        Math.abs(t1y - cy) < 0.0015 &&
        Math.abs(t2x - cx) < 0.0015 &&
        Math.abs(t2y - cy) < 0.0015 &&
        Math.abs(impX) < 0.0015 &&
        Math.abs(impVx) < 0.002 &&
        Math.abs(impZ) < 0.0015 &&
        Math.abs(impVz) < 0.002;

      if (settled) {
        cx = tx;
        cy = ty;
        vx = vy = 0;
        t1x = t2x = cx;
        t1y = t2y = cy;
        t1vx = t1vy = t2vx = t2vy = 0;
        impX = impVx = impZ = impVz = 0;
        lastTs = 0;
      }

      applyTransforms();
      if (!settled) {
        rafId = requestAnimationFrame(tick);
      }
    };

    const kick = () => {
      if (!rafId && isActiveFn() && !isUiSuspended()) {
        lastTs = 0;
        rafId = requestAnimationFrame(tick);
      }
    };

    // Full-screen viewport pointer tracking (works across Up Next, Lyrics, edges & corners!)
    window.addEventListener(
      "mousemove",
      (e) => {
        if (!isActiveFn() || isUiSuspended()) return;
        const rawX = Math.max(-1, Math.min(1, (e.clientX / Math.max(1, window.innerWidth)) * 2 - 1));
        const rawY = Math.max(-1, Math.min(1, (e.clientY / Math.max(1, window.innerHeight)) * 2 - 1));
        tx = Math.sign(rawX) * Math.pow(Math.abs(rawX), 0.92);
        ty = Math.sign(rawY) * Math.pow(Math.abs(rawY), 0.92);
        kick();
      },
      { passive: true }
    );

    const reset = () => {
      tx = 0;
      ty = 0;
      if (isActiveFn() && !isUiSuspended()) {
        kick();
      } else {
        if (rafId) {
          cancelAnimationFrame(rafId);
          rafId = 0;
        }
        zeroAll();
      }
    };

    const impulse = (dir = 1) => {
      if (!isActiveFn() || isUiSuspended()) return;
      const sign = dir < 0 ? -1 : 1;
      impVx += sign * 6.8;
      impVz += 5.4;
      kick();
    };

    document.addEventListener("mouseleave", reset);
    window.addEventListener("blur", reset);
    return { reset, impulse };
  };

  npSpatialDepth = createSpatialDepthController({
    frameEl: $("np-art-frame"),
    haloEl: $("np-art-halo"),
    floorEl: $("np-art-floor"),
    specularEl: $("np-art-specular"),
    trail1El: $("np-art-trail-1"),
    trail2El: $("np-art-trail-2"),
    metaEl: $("np-meta"),
    isActiveFn: () => state.npOpen && !state.cinemaOpen && !state.gameMode && document.hasFocus(),
  });

  cinSpatialDepth = createSpatialDepthController({
    frameEl: $("cin-art-frame"),
    haloEl: $("cin-art-halo"),
    floorEl: $("cin-art-floor"),
    specularEl: $("cin-art-specular"),
    trail1El: $("cin-art-trail-1"),
    trail2El: $("cin-art-trail-2"),
    metaEl: $("cinema-meta"),
    isActiveFn: () => state.cinemaOpen && !state.gameMode && document.hasFocus(),
  });

  // Crisp single-beat visual artwork pulse on Drop Mashup Bass Slam (0% idle cost!)
  window.addEventListener("ytm-drop-impact", () => {
    if (isUiSuspended()) return;
    npSpatialDepth.impulse(1);
    if (state.cinemaOpen) cinSpatialDepth.impulse(1);
  });

  // Full-width clickable bottom player bar (buttons/scrubber/volume/artist&album links opt out cleanly)
  $("player-bar").addEventListener("click", (e) => {
    if (e.target.closest("button, input, #pb-scrubber, .vol-wrap, .meta-link")) return;
    if (isAndroidTv) {
      if (state.player && state.player.current_track) toggleCinemaMode();
      return;
    }
    toggleNowPlaying();
  });

  $("pb-np-toggle").addEventListener("click", (e) => {
    e.stopPropagation();
    toggleNowPlaying();
  });

  document.querySelectorAll(".np-tab").forEach((tab) => {
    tab.addEventListener("click", () => setNpTab(tab.dataset.nptab));
  });

  // ── Up Next Queue Panel + Silky Pointer Events Drag-and-Drop Reordering ─────
  let queueDrag = null;
  let suppressQueueClickUntil = 0;

  const GRIP_SVG = `<span class="qp-grip" title="Drag to reorder" aria-hidden="true"><svg width="10" height="14" viewBox="0 0 10 14" fill="currentColor"><circle cx="2.5" cy="2.5" r="1.15"/><circle cx="7.5" cy="2.5" r="1.15"/><circle cx="2.5" cy="7" r="1.15"/><circle cx="7.5" cy="7" r="1.15"/><circle cx="2.5" cy="11.5" r="1.15"/><circle cx="7.5" cy="11.5" r="1.15"/></svg></span>`;

  let lastQueueDomKey = "";
  let queueRenderToken = 0;
  let queueChunkRaf = 0;

  const parseCamelotCode = (raw) => {
    if (!raw) return null;
    const m = /^(\d{1,2})([AB])$/i.exec(String(raw).trim());
    if (!m) return null;
    const num = Number(m[1]);
    if (num < 1 || num > 12) return null;
    return { num, letter: m[2].toUpperCase() };
  };

  const computeDjMatchBadge = (prevTrack, curTrack) => {
    if (!prevTrack || !curTrack) return { cls: "", tip: "" };
    const prevBpm = Number(prevTrack.bpm) || 0;
    const curBpm = Number(curTrack.bpm) || 0;
    let bpmDiff = null;
    if (prevBpm >= 45 && curBpm >= 45) {
      bpmDiff = Math.min(
        Math.abs(prevBpm - curBpm) / prevBpm,
        Math.abs(prevBpm - curBpm * 2) / prevBpm,
        Math.abs(prevBpm - curBpm * 0.5) / prevBpm
      );
    }
    const c1 = parseCamelotCode(prevTrack.camelot_key);
    const c2 = parseCamelotCode(curTrack.camelot_key);
    let keyCompat = false;
    let bothKeys = false;
    if (c1 && c2) {
      bothKeys = true;
      const cw = (c2.num - c1.num + 12) % 12;
      const ccw = (c1.num - c2.num + 12) % 12;
      keyCompat =
        (c1.num === c2.num) ||
        (c1.letter === c2.letter && (cw === 1 || ccw === 1 || cw === 2));
    }
    const bpmLock = bpmDiff !== null && bpmDiff <= 0.06;
    const bpmClose = bpmDiff !== null && bpmDiff <= 0.08;
    if (bpmLock && keyCompat) return { cls: "dj-match-lock", tip: "Beatmatch · Bass Swap" };
    if (keyCompat || bpmClose) return { cls: "dj-match-harm", tip: "Harmonic Blend" };
    if (bpmDiff !== null || bothKeys) return { cls: "dj-match-shift", tip: "Energy Shift" };
    return { cls: "", tip: "" };
  };

  const renderQueueRowHtml = (t, idx, curIdx, isDropMashup, isDjSet = false, prevTrack = null) => {
    let harmonicBadges = "";
    if (isDjSet && typeof curIdx === "number" && idx > curIdx && (t.bpm || t.camelot_key)) {
      const bpmTxt = t.bpm && Number(t.bpm) >= 45 ? `${Math.round(Number(t.bpm))}` : "";
      const keyTxt = t.camelot_key ? String(t.camelot_key) : "";
      const label = bpmTxt && keyTxt ? `${bpmTxt} · ${keyTxt}` : bpmTxt ? `${bpmTxt} BPM` : keyTxt;
      if (label) {
        const match = computeDjMatchBadge(prevTrack, t);
        const dotHtml = match.cls ? `<span class="dj-match-dot" aria-hidden="true"></span>` : "";
        const tipAttr = match.tip ? ` title="${esc(match.tip)}"` : "";
        harmonicBadges = `<span class="q-dj-chip${match.cls ? ` ${match.cls}` : ""}"${tipAttr}>${dotHtml}<span>${esc(label)}</span></span>`;
      }
    } else if (isDropMashup && (t.bpm || t.camelot_key)) {
      harmonicBadges = `<span class="q-harmonic-badges">${renderBpmKeyPills(t.bpm, t.camelot_key, true)}</span>`;
    }
    return `
      <div class="qp-row ${idx === curIdx ? "playing" : ""}" data-qidx="${idx}" data-qjump="${idx}" draggable="false">
        ${GRIP_SVG}
        <div class="art-box" style="width:42px;height:42px;">
          ${t.artwork_url ? `<img src="${esc(upgradeArtworkUrl(t.artwork_url, 120))}" loading="lazy" decoding="async" alt="" draggable="false" />` : ""}
        </div>
        <div class="qp-info">
          <div class="qp-title">${esc(t.title)}</div>
          <div class="qp-sub">${esc(t.artist)}</div>
        </div>
        ${harmonicBadges}
        <div class="tr-dur">${t.duration_secs ? fmtTime(t.duration_secs) : ""}</div>
        <button type="button" class="icon-btn sm q-remove-btn ${idx === curIdx ? "hidden" : ""}" data-qrem="${idx}" title="Remove from queue" aria-label="Remove from queue">
          <svg width="14" height="14" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round"><path d="M4 4l8 8M12 4l-8 8"/></svg>
        </button>
      </div>`;
  };

  let lastRenderedQueueVersion = -1;
  let lastRenderedQueueDropMashup = false;
  let lastRenderedQueueDjSet = false;
  let lastRenderedQueueLen = -1;

  const QUEUE_VIRT_THRESHOLD = 28;
  const QUEUE_ROW_HEIGHT = 56;
  const QUEUE_VIRT_OVERSCAN = 6;
  let queueVirt = { active: false, start: -1, end: -1, headH: 40, isDropMashup: false, isDjSet: false };
  let queueScrollRaf = 0;

  const swapActiveQueueRowO1 = (panel, curIdx) => {
    const prevRow = panel.querySelector(".qp-row.playing");
    const nextRow =
      typeof curIdx === "number" && curIdx >= 0
        ? panel.querySelector(`.qp-row[data-qidx="${curIdx}"]`)
        : null;
    if (prevRow && prevRow !== nextRow) {
      prevRow.classList.remove("playing");
      const prevRem = prevRow.querySelector(".q-remove-btn");
      if (prevRem) prevRem.classList.remove("hidden");
    }
    if (nextRow) {
      nextRow.classList.add("playing");
      const nextRem = nextRow.querySelector(".q-remove-btn");
      if (nextRem) nextRem.classList.add("hidden");
      const nextDjChip = nextRow.querySelector(".q-dj-chip");
      if (nextDjChip) nextDjChip.classList.add("hidden");
    }
  };

  const renderVirtualQueueWindow = (force = false) => {
    if (!queueVirt.active || (queueDrag && queueDrag.active)) return;
    const snap = state.player;
    const listEl = $("np-queue-list");
    if (!snap || !snap.queue || !listEl) return;
    const q = snap.queue;
    const curIdx = snap.queue_index;
    const panel = $("np-queue-panel");
    const viewH = Math.max(360, (panel && panel.clientHeight) || 600);
    const scrollTop = Math.max(0, ((panel && panel.scrollTop) || 0) - queueVirt.headH);
    const visStart = Math.max(0, Math.floor(scrollTop / QUEUE_ROW_HEIGHT) - QUEUE_VIRT_OVERSCAN);
    const visEnd = Math.min(q.length, Math.ceil((scrollTop + viewH) / QUEUE_ROW_HEIGHT) + QUEUE_VIRT_OVERSCAN);
    if (!force && visStart === queueVirt.start && visEnd === queueVirt.end) return;

    queueVirt.start = visStart;
    queueVirt.end = visEnd;
    listEl.style.paddingTop = `${visStart * QUEUE_ROW_HEIGHT}px`;
    listEl.style.paddingBottom = `${Math.max(0, q.length - visEnd) * QUEUE_ROW_HEIGHT}px`;

    let html = "";
    for (let i = visStart; i < visEnd; i++) {
      html += renderQueueRowHtml(
        q[i],
        i,
        curIdx,
        queueVirt.isDropMashup,
        queueVirt.isDjSet,
        i > 0 ? q[i - 1] : null
      );
    }
    listEl.innerHTML = html;
  };

  const renderQueuePanel = () => {
    if (queueDrag && queueDrag.active) return; // Defer DOM swap cleanly until pointer release!
    const panel = $("np-queue-panel");
    const snap = state.player;
    if (!snap || !snap.queue || !snap.queue.length) {
      if (queueChunkRaf) {
        cancelAnimationFrame(queueChunkRaf);
        queueChunkRaf = 0;
      }
      queueRenderToken += 1;
      queueVirt.active = false;
      queueVirt.start = -1;
      queueVirt.end = -1;
      lastRenderedQueueVersion = -1;
      lastRenderedQueueLen = 0;
      if (lastQueueDomKey !== "__empty__") {
        lastQueueDomKey = "__empty__";
        panel.innerHTML = `<p style="color:var(--fg-muted);padding:16px 4px;">Queue is empty. Play any song to build an Up Next radio queue.</p>`;
      }
      return;
    }
    const curIdx = snap.queue_index;
    const qVer = typeof snap.queue_version === "number" ? snap.queue_version : -1;
    const isDropMashup =
      state.settings &&
      state.settings.transition &&
      state.settings.transition.mode === "drop_mashup";
    const isDjSet = Boolean(state.djSetMode);

    // O(1) active-row swap when `queue_version` has NOT changed (normal Next/Prev track switch):
    // skips building row signature strings and rebuilding DOM/<img> elements completely!
    if (
      qVer > 0 &&
      qVer === lastRenderedQueueVersion &&
      isDropMashup === lastRenderedQueueDropMashup &&
      isDjSet === lastRenderedQueueDjSet &&
      snap.queue.length === lastRenderedQueueLen &&
      $("np-queue-list")
    ) {
      swapActiveQueueRowO1(panel, curIdx);
      return;
    }

    const showFeatKey = isDropMashup || isDjSet;
    const queueDomKey = `${isDropMashup ? 1 : 0}|${isDjSet ? 1 : 0}|${snap.queue
      .map((t) => `${t.id}:${t.artwork_url || ""}:${showFeatKey ? `${t.bpm || ""}/${t.camelot_key || ""}` : ""}`)
      .join(",")}`;

    if (queueDomKey !== lastQueueDomKey) {
      lastQueueDomKey = queueDomKey;
      lastRenderedQueueVersion = qVer;
      lastRenderedQueueDropMashup = isDropMashup;
      lastRenderedQueueDjSet = isDjSet;
      lastRenderedQueueLen = snap.queue.length;
      if (queueChunkRaf) {
        cancelAnimationFrame(queueChunkRaf);
        queueChunkRaf = 0;
      }
      queueRenderToken += 1;
      const headHtml = `
      <div class="np-queue-head">
        <span class="np-queue-count">${snap.queue.length} ${esc(snap.queue.length === 1 ? tr("queue_song_one", "song in queue") : tr("queue_songs_many", "songs in queue"))}</span>
        ${snap.queue.length > 1 ? `<button type="button" id="btn-clear-queue" class="q-clear-btn">${esc(tr("queue_clear", "Clear Queue"))}</button>` : ""}
      </div>`;

      if (snap.queue.length > QUEUE_VIRT_THRESHOLD) {
        // Windowed virtualization: ONLY ~18-24 visible rows + 6-row overscan exist in the DOM at any time!
        queueVirt.active = true;
        queueVirt.start = -1;
        queueVirt.end = -1;
        queueVirt.isDropMashup = isDropMashup;
        queueVirt.isDjSet = isDjSet;
        panel.innerHTML = `${headHtml}<div class="np-queue-list np-queue-virtual" id="np-queue-list"></div>`;
        const headEl = panel.querySelector(".np-queue-head");
        queueVirt.headH = headEl ? headEl.offsetHeight + 8 : 40;
        renderVirtualQueueWindow(true);
      } else {
        queueVirt.active = false;
        queueVirt.start = -1;
        queueVirt.end = -1;
        let rowsHtml = "";
        for (let i = 0; i < snap.queue.length; i++) {
          rowsHtml += renderQueueRowHtml(
            snap.queue[i],
            i,
            curIdx,
            isDropMashup,
            isDjSet,
            i > 0 ? snap.queue[i - 1] : null
          );
        }
        panel.innerHTML = `${headHtml}<div class="np-queue-list" id="np-queue-list">${rowsHtml}</div>`;
      }
      return;
    }

    lastRenderedQueueVersion = qVer;
    lastRenderedQueueDropMashup = isDropMashup;
    lastRenderedQueueDjSet = isDjSet;
    lastRenderedQueueLen = snap.queue.length;
    // Fast O(1) in-place active-row swap (zero <img> flicker!)
    swapActiveQueueRowO1(panel, curIdx);
  };

  const queuePanelEl = $("np-queue-panel");
  if (queuePanelEl) {
    queuePanelEl.addEventListener(
      "scroll",
      () => {
        if (!queueVirt.active || (queueDrag && queueDrag.active)) return;
        if (!queueScrollRaf) {
          queueScrollRaf = requestAnimationFrame(() => {
            queueScrollRaf = 0;
            renderVirtualQueueWindow(false);
          });
        }
      },
      { passive: true }
    );
  }

  const stopQueueAutoScroll = () => {
    if (queueDrag && queueDrag.scrollRaf) {
      cancelAnimationFrame(queueDrag.scrollRaf);
      queueDrag.scrollRaf = 0;
    }
  };

  const updateQueueDragVisuals = () => {
    if (!queueDrag || !queueDrag.active) return;
    const d = queueDrag;
    const scrollDelta = queuePanelEl.scrollTop - d.startScrollTop;
    const dy = d.lastClientY - d.startY + scrollDelta;
    d.row.style.transform = `translate3d(0, ${dy.toFixed(1)}px, 0) scale(1.012)`;

    const baseIdx = d.baseIndex || 0;
    const localFrom = d.fromIndex - baseIdx;
    if (localFrom < 0 || localFrom >= d.origins.length) return;

    // Compute grabbed row's center in list-local coordinates
    const draggedCenter = d.origins[localFrom].mid + dy;
    let localTarget = localFrom;
    for (let i = 0; i < d.origins.length; i++) {
      if (i === localFrom) continue;
      if (i < localFrom && draggedCenter < d.origins[i].mid) {
        localTarget = Math.min(localTarget, i);
      } else if (i > localFrom && draggedCenter > d.origins[i].mid) {
        localTarget = Math.max(localTarget, i);
      }
    }
    d.toIndex = baseIdx + localTarget;

    // Smoothly part sibling rows with GPU transform (`180ms cubic-bezier(0.22, 1, 0.36, 1)`)
    for (let i = 0; i < d.rows.length; i++) {
      if (i === localFrom) continue;
      let shift = 0;
      if (localTarget < localFrom && i >= localTarget && i < localFrom) {
        shift = d.slotStep;
      } else if (localTarget > localFrom && i > localFrom && i <= localTarget) {
        shift = -d.slotStep;
      }
      d.rows[i].style.transform = shift !== 0 ? `translate3d(0, ${shift.toFixed(1)}px, 0)` : "";
    }
  };

  const pumpQueueAutoScroll = () => {
    if (!queueDrag || !queueDrag.active) return;
    const rect = queuePanelEl.getBoundingClientRect();
    const edge = 46;
    let speed = 0;
    if (queueDrag.lastClientY < rect.top + edge) {
      const frac = Math.min(1, (rect.top + edge - queueDrag.lastClientY) / edge);
      speed = -Math.max(2, frac * 11);
    } else if (queueDrag.lastClientY > rect.bottom - edge) {
      const frac = Math.min(1, (queueDrag.lastClientY - (rect.bottom - edge)) / edge);
      speed = Math.max(2, frac * 11);
    }
    if (speed !== 0) {
      const prevTop = queuePanelEl.scrollTop;
      queuePanelEl.scrollTop += speed;
      if (queuePanelEl.scrollTop !== prevTop) {
        updateQueueDragVisuals();
      }
    }
    queueDrag.scrollRaf = requestAnimationFrame(pumpQueueAutoScroll);
  };

  const finishQueueDrag = (commit) => {
    if (!queueDrag) return;
    const d = queueDrag;
    stopQueueAutoScroll();
    const sidebarEl = $("sidebar");
    if (sidebarEl) sidebarEl.classList.remove("sidebar-drop-peek");
    const dropPin = d.dropPin || null;
    setHoveredDropPin(null);
    const wasActive = d.active;
    const fromIdx = d.fromIndex;
    const toIdx = d.toIndex;

    if (d.listEl) d.listEl.classList.remove("is-reordering");
    if (d.row) {
      d.row.classList.remove("qp-dragging");
      try {
        if (d.row.hasPointerCapture(d.pointerId)) d.row.releasePointerCapture(d.pointerId);
      } catch {}
    }
    if (d.rows) {
      d.rows.forEach((r) => {
        r.style.transform = "";
      });
    }

    queueDrag = null;

    if (wasActive) {
      suppressQueueClickUntil = performance.now() + 260;
      if (commit && dropPin && state.player && Array.isArray(state.player.queue) && state.player.queue[fromIdx]) {
        commitTrackDropToPlaylist(state.player.queue[fromIdx], dropPin);
        renderQueuePanel();
      } else if (commit && fromIdx !== toIdx && state.player && Array.isArray(state.player.queue)) {
        // Optimistically update local queue order for zero visual snap-back flicker!
        const q = state.player.queue;
        if (fromIdx >= 0 && fromIdx < q.length && toIdx >= 0 && toIdx < q.length) {
          const [moved] = q.splice(fromIdx, 1);
          q.splice(toIdx, 0, moved);
          const cur = state.player.queue_index;
          if (typeof cur === "number") {
            if (cur === fromIdx) state.player.queue_index = toIdx;
            else if (fromIdx < cur && toIdx >= cur) state.player.queue_index = cur - 1;
            else if (fromIdx > cur && toIdx <= cur) state.player.queue_index = cur + 1;
          }
          lastRenderedQueueVersion = -1;
          renderQueuePanel();
          invoke("reorder_queue", { fromIndex: fromIdx, toIndex: toIdx }).catch(() => {});
        }
      } else {
        renderQueuePanel();
      }
    }
  };

  queuePanelEl.addEventListener("dragstart", (e) => {
    e.preventDefault();
  });

  queuePanelEl.addEventListener("pointerdown", (e) => {
    if (e.button !== 0) return;
    if (isRoomGuestLocked()) return;
    if (e.target.closest("button, [data-qrem], #btn-clear-queue")) return;
    const row = e.target.closest(".qp-row[data-qidx]");
    const listEl = $("np-queue-list");
    if (!row || !listEl) return;
    const fromIndex = Number(row.dataset.qidx);
    if (!Number.isInteger(fromIndex) || fromIndex < 0) return;
    e.preventDefault();

    queueDrag = {
      row,
      listEl,
      fromIndex,
      toIndex: fromIndex,
      pointerId: e.pointerId,
      startX: e.clientX,
      startY: e.clientY,
      lastClientY: e.clientY,
      startScrollTop: queuePanelEl.scrollTop,
      active: false,
      dropPin: null,
      rows: [],
      origins: [],
      slotStep: 56,
      scrollRaf: 0,
    };
  });

  window.addEventListener("pointermove", (e) => {
    if (queueDrag && e.pointerId === queueDrag.pointerId) {
      queueDrag.lastClientY = e.clientY;
      if (!queueDrag.active) {
        if (Math.abs(e.clientY - queueDrag.startY) < 5 && Math.abs(e.clientX - (queueDrag.startX || e.clientX)) < 8) return;
        const listRect = queueDrag.listEl.getBoundingClientRect();
        const rows = Array.from(queueDrag.listEl.querySelectorAll(".qp-row[data-qidx]"));
        if (rows.length < 1) {
          queueDrag = null;
          return;
        }
        const origins = rows.map((r) => {
          const rr = r.getBoundingClientRect();
          const top = rr.top - listRect.top;
          const bottom = rr.bottom - listRect.top;
          return { top, bottom, mid: (top + bottom) * 0.5, height: rr.height };
        });
        const slotStep =
          origins.length >= 2
            ? Math.max(40, origins[1].top - origins[0].top)
            : origins[0].height + 2;

        queueDrag.active = true;
        queueDrag.baseIndex = Number(rows[0].dataset.qidx) || 0;
        queueDrag.rows = rows;
        queueDrag.origins = origins;
        queueDrag.slotStep = slotStep;
        queueDrag.listEl.classList.add("is-reordering");
        queueDrag.row.classList.add("qp-dragging");
        try {
          queueDrag.row.setPointerCapture(queueDrag.pointerId);
        } catch {}
        queueDrag.scrollRaf = requestAnimationFrame(pumpQueueAutoScroll);
      }
      // Allow dragging an Up Next track left onto owned sidebar playlists!
      const sidebarEl = $("sidebar");
      const hasOwned = state.auth.signed_in && document.querySelector('#sidebar-user-playlists .pl-pin[data-pl-owned="1"]');
      if (hasOwned && e.clientX < 240) {
        if (sidebarEl) sidebarEl.classList.add("sidebar-drop-peek");
        const pin = findOwnedSidebarTarget(e.clientX, e.clientY);
        queueDrag.dropPin = pin;
        setHoveredDropPin(pin);
      } else {
        if (sidebarEl) sidebarEl.classList.remove("sidebar-drop-peek");
        queueDrag.dropPin = null;
        setHoveredDropPin(null);
      }
      updateQueueDragVisuals();
    }
  });

  window.addEventListener("pointerup", (e) => {
    if (queueDrag && e.pointerId === queueDrag.pointerId) {
      finishQueueDrag(true);
    }
  });
  window.addEventListener("pointercancel", (e) => {
    if (queueDrag && e.pointerId === queueDrag.pointerId) {
      finishQueueDrag(false);
    }
  });

  queuePanelEl.addEventListener("click", (e) => {
    if (performance.now() < suppressQueueClickUntil) {
      e.preventDefault();
      e.stopPropagation();
      return;
    }
    const clearBtn = e.target.closest("#btn-clear-queue");
    if (clearBtn) {
      e.stopPropagation();
      if (guardGuestPlayback()) return;
      invoke("clear_queue");
      showToast("Cleared Up Next queue");
      return;
    }
    const remBtn = e.target.closest("[data-qrem]");
    if (remBtn) {
      e.stopPropagation();
      if (guardGuestPlayback()) return;
      invoke("remove_from_queue", { index: Number(remBtn.dataset.qrem) });
      return;
    }
    const row = e.target.closest("[data-qjump]");
    if (row) {
      if (guardGuestPlayback()) return;
      const targetIdx = Number(row.dataset.qjump);
      const curIdx = state.player && typeof state.player.queue_index === "number" ? state.player.queue_index : -1;
      lastTrackNavDir = curIdx >= 0 && targetIdx < curIdx ? -1 : 1;
      invoke("play_queue_index", { index: targetIdx });
    }
  });

  // Renders lyrics ONLY into the currently visible panel and clears the hidden one so hundreds of
  // `.lyric-w` nodes are never duplicated in memory.
  const lyricsTargetPanel = () => {
    if (state.cinemaOpen) return state.cinemaLyricsVisible ? $("cin-lyrics-panel") : null;
    if (state.npOpen && state.npTab === "lyrics") return $("np-lyrics-panel");
    return null;
  };
  const setAllLyricsHtml = (html) => {
    clearLyricWordCache();
    const target = lyricsTargetPanel();
    [$("np-lyrics-panel"), $("cin-lyrics-panel")].forEach((p) => {
      if (!p) return;
      if (p === target) p.innerHTML = html;
      else if (p.firstChild) p.innerHTML = "";
    });
    if (isAndroidPhone && typeof window.__ytmMobileSyncLyrics === "function") {
      window.__ytmMobileSyncLyrics();
    }
  };

  const ensureLyricsLoaded = async () => {
    const track = state.player && state.player.current_track;
    if (!track) {
      stopLyricClockLoop();
      state.lyricsAvailable = "loading";
      syncNoLyricsLayout();
      setAllLyricsHtml(`<p style="color:var(--fg-muted);padding:16px 4px;">${esc(tr("lyrics_play_song", "Play a song to view synced lyrics."))}</p>`);
      return;
    }
    if (state.lyricsTrackId === track.id && state.lyrics) {
      renderLyricsPanel();
      return;
    }
    state.lyricsTrackId = track.id;
    state.lyrics = null;
    state.lyricOffsetSecs = 0;
    state.lyricsRescaledDur = Number(track.duration_secs) || 0;
    state.lyricsAvailable = "loading";
    stopLyricClockLoop();
    setAllLyricsHtml(`<p style="color:var(--fg-muted);padding:16px 4px;">${esc(tr("lyrics_loading", "Loading synced lyrics..."))}</p>`);
    try {
      const liveDur = Math.round(Number(state.player && state.player.duration_secs) || 0);
      const trackForLyrics = liveDur > 0 ? { ...track, duration_secs: liveDur } : track;
      const [data, savedOffset] = await Promise.all([
        invoke("get_lyrics", { track: trackForLyrics }),
        invoke("get_lyric_offset", { trackId: track.id }).catch(() => 0),
      ]);
      if (state.lyricsTrackId === track.id) {
        state.lyricOffsetSecs = Number.isFinite(Number(savedOffset)) ? Number(savedOffset) : 0;
        state.lyrics = data;
        maybeRescaleEstimatedLyrics(state.player && state.player.duration_secs);
        renderLyricsPanel();
      }
    } catch {
      if (state.lyricsTrackId === track.id) {
        state.lyricsAvailable = "no";
        syncNoLyricsLayout();
        setAllLyricsHtml(`<p style="color:var(--fg-muted);padding:16px 4px;">${esc(tr("lyrics_unavailable", "Lyrics unavailable for this track."))}</p>`);
      }
    }
  };

  // Cross-language phonetic syllable splitter (Ukrainian, Russian, English) so line-synced and
  // Auto-Timed tracks animate with the exact same smooth syllable sweep as TTML Word-Synced tracks!
  const SYLLABLE_VOWELS = new Set([
    "а", "е", "є", "и", "і", "ї", "о", "у", "ю", "я", "ё", "э", "ы",
    "a", "e", "i", "o", "u", "y",
  ]);
  const EN_VOWEL_DIGRAPHS = new Set([
    "ea", "ee", "oo", "ou", "ai", "ay", "au", "aw", "ei", "ey", "ie", "oa", "oe", "oi", "oy", "ue", "ui",
  ]);
  const SOFT_ATTACH_CHARS = new Set(["ь", "ъ", "'", "’"]);

  const splitWordIntoSyllables = (word) => {
    const chars = Array.from(String(word || ""));
    if (chars.length <= 2) return [word];
    const lower = chars.map((c) => c.toLowerCase());
    const nuclei = [];
    for (let i = 0; i < lower.length; i++) {
      if (!SYLLABLE_VOWELS.has(lower[i])) continue;
      let end = i + 1;
      // Merge common English vowel digraphs into one syllable nucleus; keep Cyrillic vowels distinct.
      if (
        end < lower.length &&
        lower[i] >= "a" &&
        lower[i] <= "z" &&
        lower[end] >= "a" &&
        lower[end] <= "z" &&
        EN_VOWEL_DIGRAPHS.has(lower[i] + lower[end])
      ) {
        end += 1;
      }
      nuclei.push([i, end]);
      i = end - 1;
    }
    if (nuclei.length <= 1) return [word];

    const cuts = [0];
    for (let k = 0; k < nuclei.length - 1; k++) {
      const prevEnd = nuclei[k][1];
      const nextStart = nuclei[k + 1][0];
      const gap = nextStart - prevEnd;
      let cut = prevEnd;
      if (gap >= 2) {
        cut = prevEnd + 1;
      } else if (gap === 1 && SOFT_ATTACH_CHARS.has(lower[prevEnd])) {
        cut = prevEnd + 1;
      }
      if (cut > cuts[cuts.length - 1] && cut < chars.length) {
        cuts.push(cut);
      }
    }
    cuts.push(chars.length);

    const out = [];
    for (let i = 0; i < cuts.length - 1; i++) {
      const part = chars.slice(cuts[i], cuts[i + 1]).join("");
      if (part) out.push(part);
    }
    return out.length ? out : [word];
  };

  const computeSyllableWeight = (syl, isWordEnd) => {
    let w = 0;
    for (const ch of String(syl || "").toLowerCase()) {
      if (SYLLABLE_VOWELS.has(ch)) {
        w += 1.6;
      } else if (/[\p{L}\p{N}]/u.test(ch)) {
        w += 0.6;
      }
    }
    if (isWordEnd) {
      const trimmed = String(syl || "").trim();
      const last = trimmed[trimmed.length - 1];
      if (last === "." || last === "!" || last === "?" || last === "…") {
        w += 1.6;
      } else if (last === "," || last === ";" || last === ":" || last === "—" || last === "–" || last === "-") {
        w += 1.1;
      }
    }
    return Math.max(0.6, w);
  };

  // Universal syllable/word span builder:
  // - Tier 1: Real word/syllable timestamps (`line.words.length > 0`) from Better Lyrics TTML,
  //   Enhanced LRC, non-ASR YouTube json3 `tOffsetMs`, or custom Enhanced `.lrc`.
  // - Tier 2: Phonetic syllable distribution anchored strictly to real `line.end_secs` +
  //   BPM-adaptive syllable cap (`maxVocalDur = clamp(S * 0.42 * bpmScale + 0.35, 0.75, 9.5)`).
  const buildWordSpansHtml = (line, nextLineTimeSecs, trackBpm = NaN) => {
    const words = Array.isArray(line.words) ? line.words : [];
    if (words.length > 0) {
      const lineEnd =
        typeof line.end_secs === "number" && line.end_secs > line.time_secs
          ? line.end_secs
          : typeof nextLineTimeSecs === "number" && nextLineTimeSecs > line.time_secs
            ? nextLineTimeSecs
            : line.time_secs + 4.0;
      return words
        .map((w, idx) => {
          const wsRaw = Number(w.time_secs);
          const ws = Number.isFinite(wsRaw) ? wsRaw : line.time_secs;
          const nextW = words[idx + 1];
          const nextWs = nextW ? Number(nextW.time_secs) : NaN;
          const rawWe =
            typeof w.end_secs === "number" && w.end_secs > ws
              ? w.end_secs
              : Number.isFinite(nextWs) && nextWs > ws
                ? nextWs
                : lineEnd;
          const we = Math.max(ws + 0.04, rawWe);
          const gap = idx < words.length - 1 && w.space_after !== false ? " " : "";
          return `<span class="lyric-w" data-ws="${ws.toFixed(3)}" data-we="${we.toFixed(3)}">${esc(w.text)}</span>${gap}`;
        })
        .join("");
    }

    const rawTokens = String(line.text || "")
      .trim()
      .split(/\s+/)
      .filter(Boolean);
    if (!rawTokens.length) return esc(line.text || "");

    const sylItems = [];
    for (let wi = 0; wi < rawTokens.length; wi++) {
      const parts = splitWordIntoSyllables(rawTokens[wi]);
      for (let si = 0; si < parts.length; si++) {
        const isWordEnd = si === parts.length - 1;
        sylItems.push({
          text: parts[si],
          weight: computeSyllableWeight(parts[si], isWordEnd),
          spaceAfter: isWordEnd && wi < rawTokens.length - 1,
        });
      }
    }

    const S = Math.max(1, sylItems.length);
    const bpmScale =
      Number.isFinite(trackBpm) && trackBpm >= 40 && trackBpm <= 240
        ? Math.max(0.72, Math.min(1.25, 112 / trackBpm))
        : 1.0;
    const maxVocalDur = Math.max(0.75, Math.min(9.5, S * 0.42 * bpmScale + 0.35));
    const hasNext = typeof nextLineTimeSecs === "number" && nextLineTimeSecs > line.time_secs;
    const rawGap = hasNext ? Math.max(0.65, nextLineTimeSecs - line.time_secs) : maxVocalDur;

    let effectiveEnd;
    if (typeof line.end_secs === "number" && line.end_secs > line.time_secs) {
      let capped = Math.min(line.end_secs, line.time_secs + maxVocalDur);
      if (hasNext && nextLineTimeSecs > line.time_secs + 0.12) {
        capped = Math.min(capped, nextLineTimeSecs - 0.06);
      }
      effectiveEnd = Math.max(line.time_secs + 0.25, capped);
    } else {
      effectiveEnd = line.time_secs + Math.max(0.25, Math.min(rawGap * 0.92, maxVocalDur));
    }

    const totalWeight = sylItems.reduce((acc, s) => acc + s.weight, 0) || 1;
    const spanSecs = Math.max(0.25, effectiveEnd - line.time_secs);
    let cursorW = 0;
    return sylItems
      .map((item) => {
        const ws = line.time_secs + (cursorW / totalWeight) * spanSecs;
        cursorW += item.weight;
        const we = Math.max(ws + 0.04, line.time_secs + (cursorW / totalWeight) * spanSecs);
        const gap = item.spaceAfter ? " " : "";
        return `<span class="lyric-w" data-ws="${ws.toFixed(3)}" data-we="${we.toFixed(3)}">${esc(item.text)}</span>${gap}`;
      })
      .join("");
  };

  const buildInterludeHtml = (startSecs, endSecs) =>
    `<div class="lyric-interlude" data-istart="${startSecs.toFixed(3)}" data-iend="${endSecs.toFixed(3)}" aria-hidden="true"><span class="interlude-dot"></span><span class="interlude-dot"></span><span class="interlude-dot"></span></div>`;

  const formatLrcStamp = (secs) => {
    const safe = Math.max(0, Number(secs) || 0);
    const mm = String(Math.floor(safe / 60)).padStart(2, "0");
    const ss = String(Math.floor(safe % 60)).padStart(2, "0");
    const cc = String(Math.floor((safe % 1) * 100)).padStart(2, "0");
    return `${mm}:${ss}.${cc}`;
  };

  const closeLyricContextMenu = () => {
    const menu = document.getElementById("lyric-ctx-menu");
    if (menu) menu.classList.add("hidden");
  };

  const applyTrackLyricOffset = (nextOff, toastText = null) => {
    const clamped = Math.round(Math.max(-30, Math.min(30, Number(nextOff) || 0)) * 10) / 10;
    state.lyricOffsetSecs = clamped;
    document.querySelectorAll("[data-lyric-offset-val]").forEach((el) => {
      el.textContent = formatLyricOffset(state.lyricOffsetSecs);
    });
    const tid = (state.player && state.player.current_track && state.player.current_track.id) || state.lyricsTrackId;
    if (tid) {
      invoke("set_lyric_offset", { trackId: tid, offsetSecs: clamped }).catch(() => {});
    }
    lyricUserScrollUntil = 0;
    lastActiveLyricIdx = -1;
    lastRawLyricIdx = -1;
    resetMonotonicLyricClock();
    syncActiveLyricLine(true);
    if (toastText) showToast(toastText);
  };

  const openLyricContextMenu = (x, y, lineTimeSecs) => {
    let menu = document.getElementById("lyric-ctx-menu");
    if (!menu) {
      menu = document.createElement("div");
      menu.id = "lyric-ctx-menu";
      menu.className = "lyric-ctx-menu hidden";
      document.body.appendChild(menu);
      document.addEventListener("click", (ev) => {
        if (!menu.contains(ev.target)) closeLyricContextMenu();
      });
      window.addEventListener("blur", closeLyricContextMenu);
      window.addEventListener("resize", closeLyricContextMenu);
    }
    const hasOffset = Math.abs(state.lyricOffsetSecs || 0) >= 0.05;
    menu.innerHTML = `
      <button type="button" class="lyric-ctx-item" data-lctx="snap">${esc(tr("lyrics_snap_to_now", "Sync this line to now"))}</button>
      ${hasOffset ? `<button type="button" class="lyric-ctx-item" data-lctx="reset">${esc(tr("lyrics_reset_offset", "Reset track offset"))} (${esc(formatLyricOffset(state.lyricOffsetSecs))})</button>` : ""}
    `;
    menu.dataset.ltime = String(lineTimeSecs);
    menu.classList.remove("hidden");
    const rect = menu.getBoundingClientRect();
    const left = Math.max(8, Math.min(window.innerWidth - rect.width - 8, x));
    const top = Math.max(8, Math.min(window.innerHeight - rect.height - 8, y));
    menu.style.left = `${left}px`;
    menu.style.top = `${top}px`;

    menu.onclick = (ev) => {
      const btn = ev.target.closest("[data-lctx]");
      if (!btn) return;
      ev.stopPropagation();
      const action = btn.dataset.lctx;
      closeLyricContextMenu();
      if (action === "snap") {
        const lt = parseFloat(menu.dataset.ltime);
        if (!Number.isFinite(lt)) return;
        const rawAudioPos = getRawAudioPositionSecs();
        const globalOffsetSecs = (state.lyricsOffsetMs || 0) / 1000;
        const nextOff = Math.max(-30, Math.min(30, Math.round((lt - rawAudioPos - globalOffsetSecs) * 10) / 10));
        applyTrackLyricOffset(
          nextOff,
          tr("lyrics_snap_toast", "Synced line to now ({off})", { off: formatLyricOffset(nextOff) })
        );
      } else if (action === "reset") {
        applyTrackLyricOffset(0, tr("lyrics_reset_offset", "Reset track offset"));
      }
    };
  };

  const exitTapSync = (rerender = true) => {
    if (!tapSync.active) return;
    tapSync.active = false;
    tapSync.trackId = null;
    tapSync.lines = [];
    tapSync.cursor = 0;
    tapSync.publishing = false;
    if (rerender) renderLyricsPanel();
  };

  const startTapSync = () => {
    const l = state.lyrics;
    const tid = (state.player && state.player.current_track && state.player.current_track.id) || state.lyricsTrackId;
    if (!l || !tid) return;
    let rawLines = [];
    if (Array.isArray(l.synced) && l.synced.length) {
      rawLines = l.synced.map((ln) => String(ln.text || "").trim()).filter(Boolean);
    } else if (l.plain && l.plain.trim()) {
      rawLines = l.plain
        .replace(/\r\n/g, "\n")
        .split("\n")
        .map((s) => s.trim())
        .filter(Boolean);
    }
    if (!rawLines.length) {
      showToast(tr("lyrics_none", "No lyrics available for this song."));
      return;
    }
    closeLyricContextMenu();
    tapSync.active = true;
    tapSync.trackId = tid;
    tapSync.lines = rawLines.map((text) => ({ text, timeSecs: null }));
    tapSync.cursor = 0;
    tapSync.publishing = false;
    renderLyricsPanel();
  };

  const updateTapSyncDom = () => {
    if (!tapSync.active) return;
    const stampedCount = tapSync.lines.filter((ln) => ln.timeSecs !== null).length;
    const totalCount = tapSync.lines.length;
    document.querySelectorAll("[data-tapsync-count]").forEach((el) => {
      el.textContent = `${stampedCount} / ${totalCount}`;
    });
    const panels = getActiveLyricPanels();
    panels.forEach((panel) => {
      const rows = panel.querySelectorAll(".tapsync-line");
      rows.forEach((row, idx) => {
        const item = tapSync.lines[idx];
        if (!item) return;
        const isCur = idx === tapSync.cursor;
        const isStamped = item.timeSecs !== null;
        row.classList.toggle("active", isCur);
        row.classList.toggle("stamped", isStamped);
        const tsEl = row.querySelector(".tapsync-ts");
        if (tsEl) {
          tsEl.textContent = isStamped ? `[${formatLrcStamp(item.timeSecs)}]` : "[--:--.--]";
        }
      });
      const focusIdx = Math.min(tapSync.cursor, tapSync.lines.length - 1);
      const activeRow = panel.querySelector(`.tapsync-line[data-tsidx="${focusIdx}"]`);
      if (activeRow) scrollLyricLineToCenter(panel, activeRow, true);
    });
  };

  const tapSyncStampNext = () => {
    if (!tapSync.active || tapSync.cursor >= tapSync.lines.length) return;
    const rawPos = getRawAudioPositionSecs();
    tapSync.lines[tapSync.cursor].timeSecs = Math.round(rawPos * 100) / 100;
    tapSync.cursor = Math.min(tapSync.lines.length, tapSync.cursor + 1);
    updateTapSyncDom();
  };

  const tapSyncUndoPrev = () => {
    if (!tapSync.active) return;
    tapSync.cursor = Math.max(0, tapSync.cursor - 1);
    if (tapSync.lines[tapSync.cursor]) {
      tapSync.lines[tapSync.cursor].timeSecs = null;
    }
    updateTapSyncDom();
  };

  const buildTapSyncLrc = () => {
    const stamped = tapSync.lines
      .filter((ln) => typeof ln.timeSecs === "number" && Number.isFinite(ln.timeSecs))
      .sort((a, b) => a.timeSecs - b.timeSecs);
    if (stamped.length < 3) return null;
    return stamped.map((ln) => `[${formatLrcStamp(ln.timeSecs)}] ${ln.text}`).join("\n");
  };

  const saveTapSyncLyrics = async (publishToLrclib) => {
    if (!tapSync.active || tapSync.publishing) return;
    const lrcContent = buildTapSyncLrc();
    if (!lrcContent) {
      showToast("Stamp at least 3 lines with Space / ↓ before saving.", 3400);
      return;
    }
    const track = state.player && state.player.current_track;
    const tid = (track && track.id) || tapSync.trackId || state.lyricsTrackId;
    if (!tid) return;

    tapSync.publishing = true;
    document.querySelectorAll("[data-tapsync-save]").forEach((b) => {
      b.disabled = true;
      if (publishToLrclib && b.dataset.tapsyncSave === "publish") {
        b.textContent = tr("lyrics_tap_sync_publishing", "Publishing...");
      }
    });

    try {
      const imported = await invoke("import_custom_lrc", { trackId: tid, lrcContent });
      state.lyricsTrackId = tid;
      state.lyrics = imported;
      state.lyricOffsetSecs = 0;
      invoke("set_lyric_offset", { trackId: tid, offsetSecs: 0 }).catch(() => {});

      if (publishToLrclib) {
        if (!track || track.id !== tid) {
          showToast("Saved locally; active track changed before LRCLIB publish.", 4000);
        } else {
          try {
            await invoke("publish_lrc_to_lrclib", { track, syncedLrc: lrcContent });
            showToast(tr("lyrics_tap_sync_published", "Published synced lyrics to LRCLIB"), 3600);
          } catch (pubErr) {
            showToast(`Saved locally; LRCLIB publish failed: ${pubErr}`, 4800);
          }
        }
      } else {
        showToast(
          tr("lyrics_imported_toast", "Imported {n} synced lyric lines", {
            n: (imported && imported.synced && imported.synced.length) || 0,
          })
        );
      }
      exitTapSync(false);
      lyricUserScrollUntil = 0;
      lastActiveLyricIdx = -1;
      lastRawLyricIdx = -1;
      resetMonotonicLyricClock();
      renderLyricsPanel();
    } catch (err) {
      tapSync.publishing = false;
      renderLyricsPanel();
      showToast(String(err || "Could not save synced lyrics"), 4200);
    }
  };

  const formatStaticPlainLyricsHtml = (rawPlain) => {
    const normalized = String(rawPlain || "").replace(/\r\n/g, "\n").trim();
    if (!normalized) return "";
    const stanzas = normalized.split(/\n[ \t]*\n+/).filter((s) => s.trim().length > 0);
    if (!stanzas.length) return `<p class="lyric-stanza">${esc(normalized)}</p>`;
    return stanzas.map((s) => `<p class="lyric-stanza">${esc(s.trim())}</p>`).join("");
  };

  const openImportLrcModal = () => {
    const track = state.player && state.player.current_track;
    const tid = (track && track.id) || state.lyricsTrackId;
    if (!tid) {
      showToast(tr("lyrics_play_song", "Play a song to view synced lyrics."));
      return;
    }
    closePopovers();
    closeModals();
    const modal = $("import-lrc-modal");
    const bd = $("modal-backdrop");
    if (!modal || !bd) return;
    const sub = $("import-lrc-sub");
    if (sub) {
      const label = track ? `${track.title} — ${track.artist}` : tid;
      sub.textContent = `${tr("lyrics_import_sub", "Load a .lrc / Enhanced .lrc file or paste timestamped lines for this track.")} (${label})`;
    }
    const ta = $("import-lrc-textarea");
    if (ta) {
      ta.value = "";
      ta.placeholder = tr("lyrics_import_placeholder", "[00:12.50]Paste .lrc or Enhanced .lrc timestamps here...");
    }
    const fname = $("import-lrc-file-name");
    if (fname) fname.textContent = "";
    const clearBtn = $("import-lrc-clear-btn");
    if (clearBtn) {
      const isCustom = Boolean(state.lyrics && state.lyrics.source === "Custom .lrc");
      clearBtn.classList.toggle("hidden", !isCustom);
    }
    modal.classList.remove("hidden");
    bd.classList.add("open");
    bd.setAttribute("aria-hidden", "false");
    setTimeout(() => ta && ta.focus(), 30);
  };

  const wireImportLrcModal = () => {
    const chooseBtn = $("import-lrc-choose-btn");
    const fileInput = $("import-lrc-file-input");
    const ta = $("import-lrc-textarea");
    const fname = $("import-lrc-file-name");
    const submitBtn = $("import-lrc-submit");
    const clearBtn = $("import-lrc-clear-btn");

    if (chooseBtn && fileInput) {
      chooseBtn.addEventListener("click", () => {
        fileInput.value = "";
        fileInput.click();
      });
      fileInput.addEventListener("change", async () => {
        const file = fileInput.files && fileInput.files[0];
        if (!file) return;
        try {
          const text = await file.text();
          if (ta) ta.value = text;
          if (fname) fname.textContent = file.name;
        } catch (err) {
          showToast(`Could not read .lrc file: ${err}`);
        }
      });
    }

    if (submitBtn) {
      submitBtn.addEventListener("click", async () => {
        const track = state.player && state.player.current_track;
        const tid = (track && track.id) || state.lyricsTrackId;
        const raw = ta ? ta.value : "";
        if (!tid) return;
        if (!raw.trim()) {
          showToast("Choose a .lrc file or paste LRC timestamps first");
          return;
        }
        submitBtn.disabled = true;
        try {
          const imported = await invoke("import_custom_lrc", {
            trackId: tid,
            lrcContent: raw,
          });
          state.lyricsTrackId = tid;
          state.lyrics = imported;
          lyricUserScrollUntil = 0;
          lastActiveLyricIdx = -1;
          resetMonotonicLyricClock();
          closeModals();
          renderLyricsPanel();
          showToast(
            tr("lyrics_imported_toast", "Imported {n} synced lyric lines", {
              n: (imported && imported.synced && imported.synced.length) || 0,
            })
          );
        } catch (err) {
          showToast(String(err || "Invalid .lrc content"), 4200);
        } finally {
          submitBtn.disabled = false;
        }
      });
    }

    if (clearBtn) {
      clearBtn.addEventListener("click", async () => {
        const track = state.player && state.player.current_track;
        const tid = (track && track.id) || state.lyricsTrackId;
        if (!tid) return;
        clearBtn.disabled = true;
        try {
          await invoke("clear_custom_lrc", { trackId: tid });
          state.lyrics = null;
          state.lyricsTrackId = null;
          closeModals();
          showToast(tr("lyrics_cleared_toast", "Removed custom .lrc lyrics"));
          ensureLyricsLoaded();
        } catch (err) {
          showToast(String(err || "Could not remove custom .lrc"));
        } finally {
          clearBtn.disabled = false;
        }
      });
    }
  };
  wireImportLrcModal();

  const renderLyricsPanel = () => {
    const l = state.lyrics;
    const curTid = (state.player && state.player.current_track && state.player.current_track.id) || state.lyricsTrackId;
    if (tapSync.active && tapSync.trackId && curTid && tapSync.trackId !== curTid) {
      exitTapSync(false);
    }
    closeLyricContextMenu();
    lastActiveLyricIdx = -1;
    lastRawLyricIdx = -1;
    lyricUserScrollUntil = 0;
    clearLyricWordCache();
    clearLyricInterludeCache();
    if (!l) return;

    // Inline Tap-to-Sync Studio view (non-blocking while track plays!)
    if (tapSync.active) {
      state.lyricsAvailable = "yes";
      syncNoLyricsLayout();
      stopLyricClockLoop();
      const stampedCount = tapSync.lines.filter((ln) => ln.timeSecs !== null).length;
      const html = `
        <div class="tapsync-bar">
          <div class="tapsync-top">
            <span class="lyrics-badge word-synced"><span class="lyrics-dot"></span>Tap-to-Sync · <span data-tapsync-count="1">${stampedCount} / ${tapSync.lines.length}</span></span>
            <span class="tapsync-hint">${esc(tr("lyrics_tap_sync_hint", "Space / ↓ — mark next line · Backspace — undo"))}</span>
          </div>
          <div class="tapsync-actions">
            <button type="button" class="lyrics-pill-btn active" data-tapsync-save="local" ${tapSync.publishing ? "disabled" : ""}>${esc(tr("lyrics_tap_sync_save", "Save Local"))}</button>
            <button type="button" class="lyrics-pill-btn" data-tapsync-save="publish" ${tapSync.publishing ? "disabled" : ""}>${esc(tapSync.publishing ? tr("lyrics_tap_sync_publishing", "Publishing...") : tr("lyrics_tap_sync_publish", "Save & Publish to LRCLIB"))}</button>
            <button type="button" class="lyrics-pill-btn" data-tapsync-cancel="1" ${tapSync.publishing ? "disabled" : ""}>${esc(tr("lyrics_tap_sync_cancel", "Cancel"))}</button>
          </div>
        </div>
        <div class="lyric-list tapsync-list">
          ${tapSync.lines
            .map((item, idx) => {
              const isCur = idx === tapSync.cursor;
              const isStamped = item.timeSecs !== null;
              const stampLabel = isStamped ? `[${formatLrcStamp(item.timeSecs)}]` : "[--:--.--]";
              return `<div class="tapsync-line ${isCur ? "active" : ""} ${isStamped ? "stamped" : ""}" data-tsidx="${idx}"><span class="tapsync-ts">${stampLabel}</span><span class="tapsync-text">${esc(item.text)}</span></div>`;
            })
            .join("")}
        </div>`;
      setAllLyricsHtml(html);
      updateTapSyncDom();
      return;
    }

    const importBtnHtml = `<button type="button" class="lyrics-pill-btn" data-lyrics-import-lrc="1" title="Load or paste a local .lrc file for this track">${esc(tr("lyrics_import_lrc", "Import .lrc"))}</button>`;
    const tapSyncBtnHtml = `<button type="button" class="lyrics-pill-btn" data-lyrics-tap-sync="1" title="Tap-to-Sync lines live & optionally publish to LRCLIB">${esc(tr("lyrics_tap_sync_btn", "Sync"))}</button>`;
    if (l.synced && l.synced.length) {
      maybeRescaleEstimatedLyrics(state.player && state.player.duration_secs);
      state.lyricsAvailable = "yes";
      syncNoLyricsLayout();
      const isEst = Boolean(l.estimated);
      const hasRealWordTiming =
        !isEst && l.synced.some((ln) => Array.isArray(ln.words) && ln.words.length > 0);
      const trackBpmRaw = state.player && state.player.current_track && Number(state.player.current_track.bpm);
      const trackBpm = Number.isFinite(trackBpmRaw) && trackBpmRaw >= 40 && trackBpmRaw <= 240 ? trackBpmRaw : NaN;
      const badgeHtml = isEst
        ? `<span class="lyrics-badge estimated" title="Phonetic Auto-Timed lyrics (use -0.2s / +0.2s, right-click any line to snap, or click Sync)"><span class="lyrics-dot"></span>${esc(tr("lyrics_auto", "Auto-Timed (Estimated)"))}</span>`
        : hasRealWordTiming
          ? `<span class="lyrics-badge word-synced"><span class="lyrics-dot"></span>${esc(tr("lyrics_word_synced", "Word-Synced"))}</span>`
          : `<span class="lyrics-badge synced"><span class="lyrics-dot"></span>${esc(tr("lyrics_synced", "Synced Lyrics"))}</span>`;
      const karaokeBtnHtml = isEst
        ? ""
        : `<button type="button" class="lyrics-pill-btn ${state.karaokeSweep ? "active" : ""}" data-lyrics-karaoke="1" title="Toggle Apple Music-style syllable Karaoke sweep">Karaoke</button>`;
      const nudgeHtml = `<div class="lyrics-nudge-group" title="Fine-tune lyric timing (saved per song; right-click any line to snap to now)">
             <button type="button" class="lyrics-nudge-btn" data-lyric-nudge="-0.2">-0.2s</button>
             <span class="lyrics-nudge-val" data-lyric-offset-val="1">${formatLyricOffset(state.lyricOffsetSecs)}</span>
             <button type="button" class="lyrics-nudge-btn" data-lyric-nudge="0.2">+0.2s</button>
           </div>`;
      const rows = [];
      if (l.synced[0].time_secs >= 4.0) {
        rows.push(buildInterludeHtml(0, l.synced[0].time_secs));
      }
      for (let i = 0; i < l.synced.length; i++) {
        const line = l.synced[i];
        const nextLine = l.synced[i + 1];
        const mainHtml = !isEst && state.karaokeSweep
          ? buildWordSpansHtml(line, nextLine ? nextLine.time_secs : null, trackBpm)
          : esc(line.text || "");
        rows.push(
          `<div class="lyric-line" data-lidx="${i}" data-ltime="${line.time_secs}"><span class="lyric-main-text">${mainHtml}</span></div>`
        );
        if (nextLine) {
          if (typeof line.end_secs === "number" && line.end_secs > line.time_secs) {
            if (nextLine.time_secs - line.end_secs >= 3.8) {
              rows.push(buildInterludeHtml(line.end_secs, nextLine.time_secs));
            }
          } else if (!isEst && nextLine.time_secs - line.time_secs >= 6.0) {
            rows.push(buildInterludeHtml(line.time_secs + 3.2, nextLine.time_secs));
          }
        }
      }
      const html = `
        <div class="lyrics-status-bar">
          ${badgeHtml}
          <div class="lyrics-controls-right">
            ${karaokeBtnHtml}
            ${nudgeHtml}
            ${tapSyncBtnHtml}
            ${importBtnHtml}
            <button data-lyrics-resync="1" class="lyrics-sync-resume hidden">Re-sync scroll</button>
          </div>
        </div>
        <div class="lyric-list ${state.karaokeSweep || isEst ? "karaoke-focus" : ""}">
          ${rows.join("")}
          <div class="lyric-source-foot">${esc(tr("lyrics_source", "Source: {src} · Click any line to seek", { src: l.source || (isEst ? tr("lyrics_auto", "Auto-Timed (Estimated)") : tr("lyrics_synced", "Synced Lyrics")) }))}</div>
        </div>`;
      setAllLyricsHtml(html);
      syncActiveLyricLine(true);
      startLyricClockLoop();
    } else if (l.plain && l.plain.trim()) {
      state.lyricsAvailable = "yes";
      syncNoLyricsLayout();
      stopLyricClockLoop();
      setAllLyricsHtml(`
        <div class="lyrics-status-bar">
          <span class="lyrics-badge">${esc(tr("lyrics_static", "Lyrics"))}</span>
          <div class="lyrics-controls-right">
            ${tapSyncBtnHtml}
            ${importBtnHtml}
          </div>
        </div>
        <div class="lyric-plain">${formatStaticPlainLyricsHtml(l.plain)}</div>
        <div class="lyric-source-foot">${esc(tr("lyrics_source_static", "Source: {src}", { src: l.source || "YouTube Music" }))}</div>`);
    } else {
      state.lyricsAvailable = "no";
      syncNoLyricsLayout();
      stopLyricClockLoop();
      setAllLyricsHtml(`
        <div class="lyrics-empty-wrap">
          <p style="margin:0;">${esc(tr("lyrics_none", "No lyrics available for this song."))}</p>
          ${importBtnHtml}
        </div>`);
    }
  };

  const wireLyricPanelClicks = (panel) => {
    if (!panel) return;
    panel.addEventListener("contextmenu", (e) => {
      if (tapSync.active) return;
      const line = e.target.closest(".lyric-line[data-ltime]");
      if (!line) return;
      e.preventDefault();
      e.stopPropagation();
      const lt = parseFloat(line.dataset.ltime);
      if (Number.isFinite(lt)) {
        openLyricContextMenu(e.clientX, e.clientY, lt);
      }
    });
    panel.addEventListener("click", (e) => {
      const tapSyncBtn = e.target.closest("[data-lyrics-tap-sync]");
      if (tapSyncBtn) {
        startTapSync();
        return;
      }
      const tapSaveBtn = e.target.closest("[data-tapsync-save]");
      if (tapSaveBtn) {
        saveTapSyncLyrics(tapSaveBtn.dataset.tapsyncSave === "publish");
        return;
      }
      const tapCancelBtn = e.target.closest("[data-tapsync-cancel]");
      if (tapCancelBtn) {
        exitTapSync(true);
        return;
      }
      const tapLine = e.target.closest(".tapsync-line[data-tsidx]");
      if (tapLine && tapSync.active) {
        const idx = Number(tapLine.dataset.tsidx);
        if (Number.isFinite(idx) && idx >= 0 && idx < tapSync.lines.length) {
          tapSync.cursor = idx;
          updateTapSyncDom();
        }
        return;
      }
      const importBtn = e.target.closest("[data-lyrics-import-lrc]");
      if (importBtn) {
        openImportLrcModal();
        return;
      }
      const karaokeBtn = e.target.closest("[data-lyrics-karaoke]");
      if (karaokeBtn) {
        state.karaokeSweep = !state.karaokeSweep;
        if (state.settings) state.settings.karaoke_sweep = state.karaokeSweep;
        invoke("set_karaoke_sweep", { enabled: state.karaokeSweep }).catch(() => {});
        renderLyricsPanel();
        return;
      }
      const nudgeBtn = e.target.closest("[data-lyric-nudge]");
      if (nudgeBtn) {
        const delta = Number(nudgeBtn.dataset.lyricNudge) || 0;
        applyTrackLyricOffset((state.lyricOffsetSecs || 0) + delta);
        return;
      }
      const resyncBtn = e.target.closest("[data-lyrics-resync]");
      if (resyncBtn) {
        lyricUserScrollUntil = 0;
        syncActiveLyricLine(true);
        return;
      }
      const line = e.target.closest(".lyric-line[data-ltime]");
      if (line) {
        if (guardGuestPlayback()) return;
        const rawTarget = parseFloat(line.dataset.ltime);
        const totalOff = (state.lyricOffsetSecs || 0) + (state.lyricsOffsetMs || 0) / 1000;
        const targetSecs = Math.max(0, rawTarget - totalOff);
        lyricUserScrollUntil = 0;
        resetMonotonicLyricClock();
        invoke("seek_to", { positionSecs: targetSecs });
        if (state.player) state.player.position_secs = targetSecs;
        syncActiveLyricLine(true);
      }
    });
  };
  wireLyricPanelClicks($("np-lyrics-panel"));
  wireLyricPanelClicks($("cin-lyrics-panel"));

  // ── Player Bar Controls, Mouse-Wheel Volume & Scrubber ───────────────────────
  const stopAnd = (fn) => (e) => {
    e.stopPropagation();
    fn(e);
  };

  $("pb-play").addEventListener("click", stopAnd(() => {
    if (guardGuestPlayback()) return;
    invoke("toggle_play_pause");
  }));
  $("pb-next").addEventListener("click", stopAnd(() => {
    if (guardGuestPlayback()) return;
    lastTrackNavDir = 1;
    invoke("next_track");
  }));
  $("pb-prev").addEventListener("click", stopAnd(() => {
    if (guardGuestPlayback()) return;
    lastTrackNavDir = -1;
    invoke("previous_track");
  }));
  $("pb-mute").addEventListener("click", stopAnd(() => {
    invoke("toggle_mute");
    if (state.player) showVolToast(state.player.volume, !state.player.muted);
  }));
  $("pb-shuffle").addEventListener("click", stopAnd(() => {
    if (guardGuestPlayback()) return;
    invoke("toggle_shuffle");
  }));
  $("pb-repeat").addEventListener("click", stopAnd(() => {
    if (guardGuestPlayback()) return;
    invoke("cycle_repeat");
  }));
  $("pb-fullscreen").addEventListener("click", stopAnd(() => toggleCinemaMode()));
  $("pb-speed-pill").addEventListener("click", stopAnd(() => setPlaybackRate(1.0)));
  $("pb-norm-btn").addEventListener("click", stopAnd(() => toggleLoudnessNorm()));

  $("pb-like").addEventListener(
    "click",
    stopAnd(() => {
      const t = state.player && state.player.current_track;
      if (!t) return;
      invoke("toggle_like", { trackId: t.id, liked: !t.is_liked }).catch(() => {});
    })
  );

  $("pb-add-playlist").addEventListener(
    "click",
    stopAnd((e) => {
      const t = state.player && state.player.current_track;
      if (!t) {
        showToast("Play a song first to add it to a playlist");
        return;
      }
      const rect = e.currentTarget.getBoundingClientRect();
      openAddToPlaylistPopover(t, rect.left - 110, rect.top - 370);
    })
  );

  let pbCopyLinkTimer = 0;
  const pbCopyLinkBtn = $("pb-copy-link");
  if (pbCopyLinkBtn) {
    pbCopyLinkBtn.addEventListener(
      "click",
      stopAnd(async () => {
        const t = state.player && state.player.current_track;
        if (!t || !t.id) {
          showToast("Play a song first to copy its link");
          return;
        }
        const url = `https://music.youtube.com/watch?v=${encodeURIComponent(t.id)}`;
        if (await copyTextToClipboard(url)) {
          showToast(tr("track_link_copied", "Track link copied"));
          const linkSvg = $("pb-copy-icon-link");
          const checkSvg = $("pb-copy-icon-check");
          pbCopyLinkBtn.classList.add("copied");
          if (linkSvg) linkSvg.classList.add("hidden");
          if (checkSvg) checkSvg.classList.remove("hidden");
          clearTimeout(pbCopyLinkTimer);
          pbCopyLinkTimer = setTimeout(() => {
            pbCopyLinkBtn.classList.remove("copied");
            if (linkSvg) linkSvg.classList.remove("hidden");
            if (checkSvg) checkSvg.classList.add("hidden");
          }, 1400);
        }
      })
    );
  }

  $("pb-volume").addEventListener("click", (e) => e.stopPropagation());
  $("pb-volume").addEventListener("input", (e) => {
    e.stopPropagation();
    const vol = parseFloat(e.target.value);
    showVolToast(vol, vol <= 0.001);
    invoke("set_volume", { volume: vol });
  });

  // Mouse wheel volume control over volume icon or slider (+/-5% crisp steps)
  $("pb-vol-wrap").addEventListener(
    "wheel",
    (e) => {
      e.preventDefault();
      e.stopPropagation();
      const dir = e.deltaY < 0 ? 1 : -1;
      applyVolumeStep(dir * 0.05);
    },
    { passive: false }
  );

  // Smooth 60-144 FPS GPU Transform Progress Bar + Click/Drag Scrubber (Main Player Bar & Cinema HUD)
  const scrubber = $("pb-scrubber");
  const cinScrubber = $("cin-scrubber");
  const pbFillEl = $("pb-fill");
  const pbThumbEl = $("pb-thumb");
  const cinFillEl = $("cin-fill");
  const cinThumbEl = $("cin-thumb");
  const pbTrackEl = $("pb-scrubber-track");
  const cinTrackEl = $("cin-scrub-track");

  let pbTrackWidth = (pbTrackEl && pbTrackEl.clientWidth) || window.innerWidth || 960;
  let cinTrackWidth = (cinTrackEl && cinTrackEl.clientWidth) || 680;
  const measureScrubTracks = () => {
    if (pbTrackEl && pbTrackEl.clientWidth > 0) pbTrackWidth = pbTrackEl.clientWidth;
    if (cinTrackEl && cinTrackEl.clientWidth > 0) cinTrackWidth = cinTrackEl.clientWidth;
  };
  if (typeof ResizeObserver === "function") {
    const trackRo = new ResizeObserver((entries) => {
      for (const entry of entries) {
        const w = entry.contentRect.width;
        if (w <= 0) continue;
        if (entry.target === pbTrackEl) pbTrackWidth = w;
        else if (entry.target === cinTrackEl) cinTrackWidth = w;
      }
    });
    if (pbTrackEl) trackRo.observe(pbTrackEl);
    if (cinTrackEl) trackRo.observe(cinTrackEl);
  }

  const scrubClock = {
    trackId: null,
    basePos: 0,
    displayPos: 0,
    duration: 0,
    playbackRate: 1.0,
    syncedAt: performance.now(),
    isPlaying: false,
    isBuffering: false,
    rafId: 0,
    lastTextSec: -1,
    lastFrac: -1,
    lastPaintMs: 0,
    lastPbPx: -1,
    lastCinPx: -1,
  };

  const updateScrubVisual = (frac, force = false) => {
    const c = Math.max(0, Math.min(1, Number.isFinite(frac) ? frac : 0));
    scrubClock.lastFrac = c;
    const sx = `scaleX(${c.toFixed(5)})`;
    const pbPx = c * pbTrackWidth;
    if (force || c === 0 || c === 1 || Math.abs(pbPx - scrubClock.lastPbPx) >= 0.4) {
      scrubClock.lastPbPx = pbPx;
      if (pbFillEl) pbFillEl.style.transform = sx;
      if (pbThumbEl) pbThumbEl.style.setProperty("--scrub-x", `${pbPx.toFixed(2)}px`);
    }
    if (state.cinemaOpen || state.cinScrubbing || c === 0) {
      const cinPx = c * cinTrackWidth;
      if (force || c === 0 || c === 1 || Math.abs(cinPx - scrubClock.lastCinPx) >= 0.4) {
        scrubClock.lastCinPx = cinPx;
        if (cinFillEl) cinFillEl.style.transform = sx;
        if (cinThumbEl) cinThumbEl.style.setProperty("--scrub-x", `${cinPx.toFixed(2)}px`);
        if (isAndroidTv) {
          const tvBar = $("tv-cin-bar-fill");
          if (tvBar) tvBar.style.transform = sx;
        }
      }
    }
  };

  const stopScrubRaf = () => {
    if (scrubClock.rafId) {
      cancelAnimationFrame(scrubClock.rafId);
      scrubClock.rafId = 0;
    }
    scrubClock.lastPaintMs = 0;
  };

  const canRunScrubRaf = () =>
    scrubClock.isPlaying &&
    !scrubClock.isBuffering &&
    scrubClock.duration > 0 &&
    !state.scrubbing &&
    !isUiSuspended() &&
    (!isAndroidTv || state.cinemaOpen);

  const scrubTick = (now) => {
    scrubClock.rafId = 0;
    if (!canRunScrubRaf()) return;
    // Throttle progress bar DOM writes: 120ms on Android TV (Cinema only), 42ms (~24 FPS) on desktop!
    const paintGateMs = isAndroidTv ? 120 : 42;
    if (scrubClock.lastPaintMs && now - scrubClock.lastPaintMs < paintGateMs) {
      scrubClock.rafId = requestAnimationFrame(scrubTick);
      return;
    }
    scrubClock.lastPaintMs = now;
    const elapsed = Math.max(0, (now - scrubClock.syncedAt) / 1000) * scrubClock.playbackRate;
    const pos = Math.min(scrubClock.duration, Math.max(0, scrubClock.basePos + elapsed));
    scrubClock.displayPos = pos;
    updateScrubVisual(pos / scrubClock.duration);
    const secInt = Math.floor(pos);
    if (secInt !== scrubClock.lastTextSec) {
      scrubClock.lastTextSec = secInt;
      const curStr = fmtTime(pos);
      const durStr = fmtTime(scrubClock.duration);
      $("pb-time").textContent = `${curStr} / ${durStr}`;
      if (state.cinemaOpen) {
        $("cin-pos").textContent = curStr;
        if (isAndroidTv) {
          const elEl = $("tv-cin-elapsed");
          const remEl = $("tv-cin-remaining");
          if (elEl) elEl.textContent = curStr;
          if (remEl) remEl.textContent = `-${fmtTime(Math.max(0, scrubClock.duration - pos))}`;
        }
      }
    }
    scrubClock.rafId = requestAnimationFrame(scrubTick);
  };

  const syncScrubRaf = () => {
    if (canRunScrubRaf()) {
      if (!scrubClock.rafId) {
        scrubClock.rafId = requestAnimationFrame(scrubTick);
      }
    } else {
      stopScrubRaf();
    }
  };

  const syncScrubClock = (pos, dur, playing, buffering, rate, trackId, forceSnap = false) => {
    const now = performance.now();
    const safeDur = Math.max(0, Number(dur) || 0);
    const safePos = Math.max(0, safeDur > 0 ? Math.min(Number(pos) || 0, safeDur) : Number(pos) || 0);
    const safeRate = Math.max(0.25, Math.min(3.0, Number(rate) || 1.0));
    const trackChanged = trackId !== scrubClock.trackId;

    const curElapsed = scrubClock.isPlaying
      ? Math.max(0, (now - scrubClock.syncedAt) / 1000) * scrubClock.playbackRate
      : 0;
    const curDisp = Math.max(0, scrubClock.basePos + curElapsed);
    const drift = safePos - curDisp;

    // Smooth slew on tiny 4 Hz clock drift (< 0.35s) so the bar NEVER micro-jumps;
    // snap immediately on explicit seek, pause, or track change (>= 0.5s)!
    if (forceSnap || trackChanged || !playing || Math.abs(drift) >= 0.5) {
      scrubClock.basePos = safePos;
      scrubClock.displayPos = safePos;
    } else if (Math.abs(drift) < 0.35) {
      scrubClock.basePos = Math.max(0, curDisp + drift * 0.25);
      scrubClock.displayPos = scrubClock.basePos;
    } else {
      scrubClock.basePos = Math.max(0, curDisp + drift * 0.55);
      scrubClock.displayPos = scrubClock.basePos;
    }

    scrubClock.trackId = trackId;
    scrubClock.duration = safeDur;
    scrubClock.isPlaying = Boolean(playing);
    scrubClock.isBuffering = Boolean(buffering);
    scrubClock.playbackRate = safeRate;
    scrubClock.syncedAt = now;

    if (!state.scrubbing) {
      updateScrubVisual(safeDur > 0 ? scrubClock.displayPos / safeDur : 0);
      scrubClock.lastTextSec = Math.floor(scrubClock.displayPos);
    }
    syncScrubRaf();
  };

  const pbScrubTip = $("pb-scrub-tip");
  const cinScrubTip = $("cin-scrub-tip");

  const fracFromTarget = (el, e) => {
    const r = el.getBoundingClientRect();
    return Math.max(0, Math.min(1, (e.clientX - r.left) / Math.max(1, r.width)));
  };

  const updateScrubTip = (hitEl, tipEl, clientX) => {
    if (isAndroidTv || !hitEl || !tipEl) return;
    const dur = (state.player && Number(state.player.duration_secs)) || scrubClock.duration || 0;
    if (dur <= 0) {
      tipEl.classList.remove("visible");
      return;
    }
    const r = hitEl.getBoundingClientRect();
    const w = Math.max(1, r.width);
    const frac = Math.max(0, Math.min(1, (clientX - r.left) / w));
    const clampedPx = Math.max(24, Math.min(w - 24, frac * w));
    tipEl.style.setProperty("--tip-x", `${clampedPx.toFixed(1)}px`);
    tipEl.textContent = fmtTime(frac * dur);
    tipEl.classList.add("visible");
  };

  const hideScrubTip = (tipEl) => {
    if (tipEl) tipEl.classList.remove("visible");
  };

  if (!isAndroidTv) {
    let pbTipRaf = 0;
    let pbTipX = 0;
    if (scrubber && pbScrubTip) {
      scrubber.addEventListener("pointermove", (e) => {
        pbTipX = e.clientX;
        if (pbTipRaf) return;
        pbTipRaf = requestAnimationFrame(() => {
          pbTipRaf = 0;
          updateScrubTip(scrubber, pbScrubTip, pbTipX);
        });
      });
      scrubber.addEventListener("pointerleave", () => {
        if (pbTipRaf) {
          cancelAnimationFrame(pbTipRaf);
          pbTipRaf = 0;
        }
        if (!state.scrubbing) hideScrubTip(pbScrubTip);
      });
    }
    let cinTipRaf = 0;
    let cinTipX = 0;
    if (cinScrubber && cinScrubTip) {
      cinScrubber.addEventListener("pointermove", (e) => {
        cinTipX = e.clientX;
        if (cinTipRaf) return;
        cinTipRaf = requestAnimationFrame(() => {
          cinTipRaf = 0;
          updateScrubTip(cinScrubber, cinScrubTip, cinTipX);
        });
      });
      cinScrubber.addEventListener("pointerleave", () => {
        if (cinTipRaf) {
          cancelAnimationFrame(cinTipRaf);
          cinTipRaf = 0;
        }
        if (!state.scrubbing) hideScrubTip(cinScrubTip);
      });
    }
  }

  let dragScrubRaf = 0;
  let dragScrubClientX = 0;

  scrubber.addEventListener("click", (e) => e.stopPropagation());
  scrubber.addEventListener("mousedown", (e) => {
    e.stopPropagation();
    if (e.button !== 0 || !state.player || !state.player.duration_secs) return;
    if (guardGuestPlayback()) return;
    state.scrubbing = true;
    state.cinScrubbing = false;
    scrubber.classList.add("dragging");
    stopScrubRaf();
    measureScrubTracks();
    invoke("set_scrubbing", { scrubbing: true });
    state.scrubFrac = fracFromTarget(scrubber, e);
    updateScrubVisual(state.scrubFrac, true);
    updateScrubTip(scrubber, pbScrubTip, e.clientX);
  });

  cinScrubber.addEventListener("mousedown", (e) => {
    e.stopPropagation();
    if (e.button !== 0 || !state.player || !state.player.duration_secs) return;
    if (guardGuestPlayback()) return;
    state.scrubbing = true;
    state.cinScrubbing = true;
    cinScrubber.classList.add("dragging");
    stopScrubRaf();
    measureScrubTracks();
    showCinemaHud(false);
    invoke("set_scrubbing", { scrubbing: true });
    state.scrubFrac = fracFromTarget(cinScrubber, e);
    updateScrubVisual(state.scrubFrac, true);
    updateScrubTip(cinScrubber, cinScrubTip, e.clientX);
    $("cin-pos").textContent = fmtTime(state.scrubFrac * state.player.duration_secs);
  });

  window.addEventListener("mousemove", (e) => {
    if (!state.scrubbing) return;
    dragScrubClientX = e.clientX;
    if (dragScrubRaf) return;
    dragScrubRaf = requestAnimationFrame(() => {
      dragScrubRaf = 0;
      if (!state.scrubbing) return;
      const targetEl = state.cinScrubbing ? cinScrubber : scrubber;
      const tipEl = state.cinScrubbing ? cinScrubTip : pbScrubTip;
      const r = targetEl.getBoundingClientRect();
      state.scrubFrac = Math.max(0, Math.min(1, (dragScrubClientX - r.left) / Math.max(1, r.width)));
      updateScrubVisual(state.scrubFrac, true);
      updateScrubTip(targetEl, tipEl, dragScrubClientX);
      if (state.player) {
        const curStr = fmtTime(state.scrubFrac * state.player.duration_secs);
        $("pb-time").textContent = `${curStr} / ${fmtTime(state.player.duration_secs)}`;
        $("cin-pos").textContent = curStr;
      }
    });
  });

  window.addEventListener("mouseup", () => {
    if (!state.scrubbing) return;
    if (dragScrubRaf) {
      cancelAnimationFrame(dragScrubRaf);
      dragScrubRaf = 0;
    }
    const wasCin = state.cinScrubbing;
    state.scrubbing = false;
    state.cinScrubbing = false;
    scrubber.classList.remove("dragging");
    cinScrubber.classList.remove("dragging");
    hideScrubTip(pbScrubTip);
    hideScrubTip(cinScrubTip);
    invoke("set_scrubbing", { scrubbing: false });
    if (state.player && state.player.duration_secs > 0) {
      const targetPos = state.scrubFrac * state.player.duration_secs;
      syncScrubClock(
        targetPos,
        state.player.duration_secs,
        Boolean(state.player.is_playing),
        Boolean(state.player.is_buffering),
        Number(state.player.playback_rate) || state.playbackRate || 1.0,
        state.player.current_track ? state.player.current_track.id : null,
        true
      );
      invoke("seek_to", { positionSecs: targetPos });
    }
    if (wasCin && state.cinemaOpen) showCinemaHud(true);
  });

  // ── Apply Live Rust PlayerProgress (4 Hz lightweight) & PlayerSnapshot (structural only) ──
  let lastTrackId = null;
  let lastQueueVersion = -1;
  let lastQueueIndex = -1;
  let lastAmbientKey = "";
  let lastErrorText = null;

  const triggerArtSwap = (imgEl) => {
    imgEl.classList.remove("art-swap");
    void imgEl.offsetWidth;
    imgEl.classList.add("art-swap");
  };

  // Automix Out / In Zone Visual Markers on Bottom & Cinema Scrubbers
  const updateAutomixScrubberMarkers = () => {
    const zones = [$("pb-automix-zone"), $("cin-automix-zone")].filter(Boolean);
    if (!zones.length) return;
    const snap = state.player;
    const trEnabled = !state.settings || !state.settings.transition || state.settings.transition.enabled !== false;
    const plan = snap && snap.automix_plan;
    const curId = snap && snap.current_track ? snap.current_track.id : null;
    const dur = Number(snap && snap.duration_secs) || 0;
    const overlap = Number(plan && plan.overlap_secs) || 0;
    if (!trEnabled || !plan || !curId || plan.out_track_id !== curId || dur < 20 || overlap <= 0.5) {
      zones.forEach((z) => z.classList.add("hidden"));
      return;
    }
    const outEnd = Math.min(dur, Math.max(overlap, Number(plan.out_point_secs) || dur));
    const outStart = Math.max(0, outEnd - overlap);
    const leftPct = (outStart / dur) * 100;
    const widthPct = Math.max(0.8, ((outEnd - outStart) / dur) * 100);
    const tip = `Automix zone ${fmtTime(outStart)} - ${fmtTime(outEnd)}`;
    zones.forEach((z) => {
      z.style.left = `${leftPct.toFixed(3)}%`;
      z.style.width = `${Math.min(100 - leftPct, widthPct).toFixed(3)}%`;
      z.title = tip;
      z.classList.remove("hidden");
    });
  };

  // Smooth Cover Art Crossfade During Automix + Silky Manual Dissolve (Pure GPU Opacity + Scale)
  // - Automix: preloads + decodes upcoming artwork when `automix_plan` arrives; rAF drives
  //   `easeInOutSine(progress)` opacity + micro-scale (`1.035 -> 1.0`) at native 60/120 FPS.
  // - Manual track change: keeps previous cover visible underneath while the new cover dissolves
  //   in (`opacity: 0 -> 1`, `scale(0.975) -> 1.0`, `320ms cubic-bezier(0.22, 1, 0.36, 1)`) after `decode()`.
  const xf = {
    raf: 0,
    blending: false,
    progress: 0,
    tickMs: 0,
    shown: 0,
    settleToken: 0,
    abortTimer: 0,
    manualToken: 0,
    manualTimer: 0,
  };

  // Synchronized Ambient Background Color Morphing Engine:
  // - During Automix/Crossfade: prefetches upcoming track's 3-color palette and interpolates
  //   CSS `--ambient-r/g/b` + Aurora canvas in 1:1 lockstep with `paintCoverXf(progress)` at 60 FPS!
  // - On manual track switch: runs a cancellable 650ms cubic ease-out RGB & palette tween!
  const DEFAULT_MORPH_PAL = [
    [36, 36, 46],
    [24, 26, 38],
    [14, 16, 26],
  ];
  const cloneRgb = (c, fb = [36, 36, 46]) =>
    Array.isArray(c) && c.length === 3
      ? [
          Math.max(0, Math.min(255, Number(c[0]) || 0)),
          Math.max(0, Math.min(255, Number(c[1]) || 0)),
          Math.max(0, Math.min(255, Number(c[2]) || 0)),
        ]
      : [fb[0], fb[1], fb[2]];
  const clonePalette = (pal, fallbackRgb = null) => {
    if (Array.isArray(pal) && pal.length === 3) {
      return [
        cloneRgb(pal[0], DEFAULT_MORPH_PAL[0]),
        cloneRgb(pal[1], DEFAULT_MORPH_PAL[1]),
        cloneRgb(pal[2], DEFAULT_MORPH_PAL[2]),
      ];
    }
    const base = cloneRgb(fallbackRgb, DEFAULT_MORPH_PAL[0]);
    return [
      base,
      [Math.round(base[0] * 0.65), Math.round(base[1] * 0.65), Math.round(base[2] * 0.65)],
      [Math.round(base[0] * 0.35), Math.round(base[1] * 0.35), Math.round(base[2] * 0.35)],
    ];
  };
  const lerpPalette = (fromPal, toPal, t) => [
    [
      fromPal[0][0] + (toPal[0][0] - fromPal[0][0]) * t,
      fromPal[0][1] + (toPal[0][1] - fromPal[0][1]) * t,
      fromPal[0][2] + (toPal[0][2] - fromPal[0][2]) * t,
    ],
    [
      fromPal[1][0] + (toPal[1][0] - fromPal[1][0]) * t,
      fromPal[1][1] + (toPal[1][1] - fromPal[1][1]) * t,
      fromPal[1][2] + (toPal[1][2] - fromPal[1][2]) * t,
    ],
    [
      fromPal[2][0] + (toPal[2][0] - fromPal[2][0]) * t,
      fromPal[2][1] + (toPal[2][1] - fromPal[2][1]) * t,
      fromPal[2][2] + (toPal[2][2] - fromPal[2][2]) * t,
    ],
  ];

  const ambientMorph = {
    initialized: false,
    curRgb: [36, 36, 46],
    curPal: clonePalette(DEFAULT_MORPH_PAL),
    blendFromRgb: null,
    blendFromPal: null,
    nextTrackId: null,
    nextPal: null,
    prefetchInFlightId: null,
    tweenRaf: 0,
    lastWriteMs: 0,
    lastWrittenRgb: [-999, -999, -999],
  };

  // Throttled `:root` CSS var writer (~20 FPS / 50 ms on Windows/macOS, 100 ms on Linux) with
  // Manhattan RGB delta >= 4 guard so 144 Hz displays NEVER trigger 144 style recalcs/sec!
  const writeAmbientRgb = (r, g, b, force = false) => {
    const rr = Math.max(0, Math.min(255, Math.round(r)));
    const gg = Math.max(0, Math.min(255, Math.round(g)));
    const bb = Math.max(0, Math.min(255, Math.round(b)));
    const rgbKey = `${rr},${gg},${bb}`;
    if (rgbKey === lastAmbientKey) return;
    const now = performance.now();
    if (!force) {
      const [pr, pg, pb] = ambientMorph.lastWrittenRgb;
      if (Math.abs(rr - pr) + Math.abs(gg - pg) + Math.abs(bb - pb) < 4) return;
      const minIntervalMs = isLinuxPlatform ? 100 : 50;
      if (now - ambientMorph.lastWriteMs < minIntervalMs) return;
    }
    ambientMorph.lastWriteMs = now;
    ambientMorph.lastWrittenRgb = [rr, gg, bb];
    lastAmbientKey = rgbKey;
    document.documentElement.style.setProperty("--ambient-r", rr);
    document.documentElement.style.setProperty("--ambient-g", gg);
    document.documentElement.style.setProperty("--ambient-b", bb);
    if (isAndroidTv && Array.isArray(ambientMorph.curPal) && ambientMorph.curPal.length >= 3) {
      const p2 = ambientMorph.curPal[1];
      const p3 = ambientMorph.curPal[2];
      document.documentElement.style.setProperty("--ambient-r2", Math.round(p2[0]));
      document.documentElement.style.setProperty("--ambient-g2", Math.round(p2[1]));
      document.documentElement.style.setProperty("--ambient-b2", Math.round(p2[2]));
      document.documentElement.style.setProperty("--ambient-r3", Math.round(p3[0]));
      document.documentElement.style.setProperty("--ambient-g3", Math.round(p3[1]));
      document.documentElement.style.setProperty("--ambient-b3", Math.round(p3[2]));
    }
  };

  const cancelAmbientTween = () => {
    if (ambientMorph.tweenRaf) {
      cancelAnimationFrame(ambientMorph.tweenRaf);
      ambientMorph.tweenRaf = 0;
    }
  };

  const prefetchNextAmbientPalette = (nextTrack) => {
    if (!nextTrack || !nextTrack.id || !nextTrack.artwork_url) return;
    if (ambientMorph.nextTrackId === nextTrack.id && ambientMorph.nextPal) return;
    if (ambientMorph.prefetchInFlightId === nextTrack.id) return;
    const reqId = nextTrack.id;
    ambientMorph.prefetchInFlightId = reqId;
    invoke("get_artwork_palette", { url: nextTrack.artwork_url })
      .then((pal) => {
        if (ambientMorph.prefetchInFlightId === reqId) ambientMorph.prefetchInFlightId = null;
        if (Array.isArray(pal) && pal.length === 3) {
          ambientMorph.nextTrackId = reqId;
          ambientMorph.nextPal = clonePalette(pal);
        }
      })
      .catch(() => {
        if (ambientMorph.prefetchInFlightId === reqId) ambientMorph.prefetchInFlightId = null;
      });
  };

  const morphAmbientTo = (targetRgbRaw, targetPalRaw) => {
    const toRgb = cloneRgb(targetRgbRaw, ambientMorph.curRgb);
    const toPal = clonePalette(targetPalRaw, toRgb);

    // Zero rAF / zero `:root` style recalcs while hidden/suspended or in OLED Black mode!
    if (isUiSuspended() || state.oledBlack) {
      cancelAmbientTween();
      ambientMorph.initialized = true;
      ambientMorph.curRgb = toRgb;
      ambientMorph.curPal = toPal;
      if (!isUiSuspended() && window.__ytmStage3SyncPalette) window.__ytmStage3SyncPalette(toPal);
      return;
    }

    if (window.__ytmStage3SyncPalette) window.__ytmStage3SyncPalette(toPal);

    // While an active audio blend is driving the color 1:1 from Track A -> Track B, don't fight it!
    if (xf.blending && ambientMorph.nextPal) {
      return;
    }

    cancelAmbientTween();
    if (!ambientMorph.initialized) {
      ambientMorph.initialized = true;
      ambientMorph.curRgb = toRgb;
      ambientMorph.curPal = toPal;
      writeAmbientRgb(toRgb[0], toRgb[1], toRgb[2], true);
      if (auroraEngine.setImmediatePalette) auroraEngine.setImmediatePalette(toPal);
      else auroraEngine.setPalette(toPal);
      return;
    }

    const fromRgb = cloneRgb(ambientMorph.curRgb);
    const fromPal = clonePalette(ambientMorph.curPal, fromRgb);
    const sameRgb =
      Math.abs(fromRgb[0] - toRgb[0]) < 1 &&
      Math.abs(fromRgb[1] - toRgb[1]) < 1 &&
      Math.abs(fromRgb[2] - toRgb[2]) < 1;
    const samePal =
      sameRgb &&
      Math.abs(fromPal[1][0] - toPal[1][0]) < 1 &&
      Math.abs(fromPal[1][1] - toPal[1][1]) < 1 &&
      Math.abs(fromPal[1][2] - toPal[1][2]) < 1 &&
      Math.abs(fromPal[2][0] - toPal[2][0]) < 1 &&
      Math.abs(fromPal[2][1] - toPal[2][1]) < 1 &&
      Math.abs(fromPal[2][2] - toPal[2][2]) < 1;
    if (samePal || isAndroidTv) {
      // On Android TV, commit final ambient RGB & Aurora palette ONCE instead of 13x `:root` recalcs!
      ambientMorph.curRgb = toRgb;
      ambientMorph.curPal = toPal;
      writeAmbientRgb(toRgb[0], toRgb[1], toRgb[2], true);
      if (auroraEngine.setImmediatePalette) auroraEngine.setImmediatePalette(toPal);
      return;
    }

    const startedAt = performance.now();
    const durationMs = 650;
    const writeIntervalMs = isLinuxPlatform ? 100 : 50;
    let lastStepMs = 0;
    const tick = (now) => {
      if (xf.blending && ambientMorph.nextPal) {
        ambientMorph.tweenRaf = 0;
        return;
      }
      if (isUiSuspended() || state.oledBlack) {
        ambientMorph.tweenRaf = 0;
        ambientMorph.curRgb = toRgb;
        ambientMorph.curPal = toPal;
        return;
      }
      const p = Math.max(0, Math.min(1, (now - startedAt) / durationMs));
      const isFinal = p >= 1;
      if (!isFinal && lastStepMs > 0 && now - lastStepMs < writeIntervalMs) {
        ambientMorph.tweenRaf = requestAnimationFrame(tick);
        return;
      }
      lastStepMs = now;
      const inv = 1 - p;
      const ease = 1 - inv * inv * inv; // Smooth cubic ease-out
      const curR = fromRgb[0] + (toRgb[0] - fromRgb[0]) * ease;
      const curG = fromRgb[1] + (toRgb[1] - fromRgb[1]) * ease;
      const curB = fromRgb[2] + (toRgb[2] - fromRgb[2]) * ease;
      const blendedPal = lerpPalette(fromPal, toPal, ease);
      ambientMorph.curRgb = [curR, curG, curB];
      ambientMorph.curPal = blendedPal;
      writeAmbientRgb(curR, curG, curB, isFinal);
      if (auroraEngine.setImmediatePalette) auroraEngine.setImmediatePalette(blendedPal);
      if (!isFinal) {
        ambientMorph.tweenRaf = requestAnimationFrame(tick);
      } else {
        ambientMorph.tweenRaf = 0;
        ambientMorph.curRgb = toRgb;
        ambientMorph.curPal = toPal;
      }
    };
    ambientMorph.tweenRaf = requestAnimationFrame(tick);
  };

  const coverNextEls = () => [$("pb-art-next"), $("np-art-next"), $("cin-art-next")].filter(Boolean);
  const easeInOutSine = (t) => 0.5 - 0.5 * Math.cos(Math.PI * Math.max(0, Math.min(1, t)));

  const paintCoverXf = (rawProgress) => {
    xf.shown = rawProgress;
    const eased = easeInOutSine(rawProgress);
    const opTxt = eased.toFixed(4);
    const scale = (1.035 - 0.035 * eased).toFixed(4);
    const tfTxt = `scale(${scale})`;
    coverNextEls().forEach((el) => {
      el.classList.remove("art-xfade-manual");
      el.style.opacity = opTxt;
      el.style.transform = tfTxt;
    });

    // Lockstep 1:1 ambient color + aurora morphing synced directly to the song transition (~20 FPS)!
    if (ambientMorph.nextPal && !state.oledBlack && !isUiSuspended()) {
      cancelAmbientTween();
      if (!ambientMorph.blendFromRgb || !ambientMorph.blendFromPal) {
        ambientMorph.blendFromRgb = cloneRgb(ambientMorph.curRgb);
        ambientMorph.blendFromPal = clonePalette(ambientMorph.curPal, ambientMorph.curRgb);
      }
      const fromRgb = ambientMorph.blendFromRgb;
      const toRgb = ambientMorph.nextPal[0];
      const curR = fromRgb[0] + (toRgb[0] - fromRgb[0]) * eased;
      const curG = fromRgb[1] + (toRgb[1] - fromRgb[1]) * eased;
      const curB = fromRgb[2] + (toRgb[2] - fromRgb[2]) * eased;
      const blendedPal = lerpPalette(ambientMorph.blendFromPal, ambientMorph.nextPal, eased);
      ambientMorph.curRgb = [curR, curG, curB];
      ambientMorph.curPal = blendedPal;
      const isFinalXf = rawProgress >= 0.99;
      const minIntervalMs = isLinuxPlatform ? 100 : 50;
      if (isFinalXf || performance.now() - ambientMorph.lastWriteMs >= minIntervalMs) {
        writeAmbientRgb(curR, curG, curB, isFinalXf);
        if (auroraEngine.setImmediatePalette) auroraEngine.setImmediatePalette(blendedPal);
      }
    }
  };

  const resetCoverCrossfade = () => {
    if (xf.raf) {
      cancelAnimationFrame(xf.raf);
      xf.raf = 0;
    }
    clearTimeout(xf.abortTimer);
    xf.abortTimer = 0;
    clearTimeout(xf.manualTimer);
    xf.manualTimer = 0;
    xf.manualToken += 1;
    xf.blending = false;
    xf.shown = 0;
    ambientMorph.blendFromRgb = null;
    ambientMorph.blendFromPal = null;
    coverNextEls().forEach((el) => {
      el.classList.remove("art-xfade-manual");
      el.style.opacity = "0";
      el.style.removeProperty("transform");
      el.classList.add("hidden");
      delete el.dataset.xfArt;
    });
  };

  const getUpcomingTransitionTrack = () => {
    const snap = state.player;
    if (!snap || !Array.isArray(snap.queue) || !snap.queue.length) return null;
    const planInId = snap.automix_plan && snap.automix_plan.in_track_id;
    if (planInId) {
      const found = snap.queue.find((t) => t.id === planInId);
      if (found) return found;
    }
    if (typeof snap.queue_index === "number" && snap.queue_index + 1 < snap.queue.length) {
      return snap.queue[snap.queue_index + 1];
    }
    return null;
  };

  // Preloads + decodes upcoming artwork at opacity 0. Returns true when ready/queued.
  const preloadCoverNext = () => {
    const snap = state.player;
    const plan = snap && snap.automix_plan;
    const cur = snap && snap.current_track;
    if (!plan || !cur || plan.out_track_id !== cur.id) return false;
    const nextTrack = getUpcomingTransitionTrack();
    if (!nextTrack || !nextTrack.artwork_url) return false;
    prefetchNextAmbientPalette(nextTrack);
    const pairs = [
      [$("pb-art-next"), upgradeArtworkUrl(nextTrack.artwork_url, 120)],
      [$("np-art-next"), upgradeArtworkUrl(nextTrack.artwork_url, isAndroidTv ? 544 : 480)],
      [$("cin-art-next"), upgradeArtworkUrl(nextTrack.artwork_url, isAndroidTv ? 544 : 480)],
    ];
    pairs.forEach(([el, url]) => {
      if (!el || !url || el.dataset.xfArt === url) return;
      el.dataset.xfArt = url;
      delete el.dataset.fbStep;
      el.classList.remove("yt-letterbox-crop", "art-xfade-manual");
      el.style.opacity = "0";
      el.style.transform = "scale(1.035)";
      el.classList.remove("hidden");
      el.src = url;
      if (typeof el.decode === "function") el.decode().catch(() => {});
    });
    return true;
  };

  // Frees preloaded `-next` images when no transition is planned/running (RAM).
  const clearIdleCoverPreload = () => {
    if (xf.blending || xf.shown > 0.001 || xf.manualTimer) return;
    coverNextEls().forEach((el) => {
      if (el.dataset.xfArt) {
        el.classList.add("hidden");
        el.style.removeProperty("transform");
        delete el.dataset.xfArt;
        el.removeAttribute("src");
      }
    });
  };

  // Promotion: wait for the base artwork to be decoded, then reset `-next` without a flash.
  const settleCoverCrossfade = () => {
    if (xf.raf) {
      cancelAnimationFrame(xf.raf);
      xf.raf = 0;
    }
    clearTimeout(xf.abortTimer);
    xf.abortTimer = 0;
    xf.blending = false;
    ambientMorph.blendFromRgb = null;
    ambientMorph.blendFromPal = null;
    const visible = xf.shown > 0.01;
    if (!visible) {
      if (!xf.manualTimer) resetCoverCrossfade();
      return;
    }
    const token = ++xf.settleToken;
    // Hydrate active cover surfaces before fading out `-next` so a visible panel NEVER flashes blank!
    const npArt = $("np-art");
    if (state.npOpen && npArt && npArt.dataset.baseArt && npArt.getAttribute("src") !== npArt.dataset.baseArt) {
      npArt.src = npArt.dataset.baseArt;
    }
    const cinArt = $("cin-art");
    if (state.cinemaOpen && cinArt && cinArt.dataset.baseArt && cinArt.getAttribute("src") !== cinArt.dataset.baseArt) {
      cinArt.src = cinArt.dataset.baseArt;
    }
    const bases = [
      $("pb-art"),
      state.npOpen ? npArt : null,
      state.cinemaOpen ? cinArt : null,
    ].filter(Boolean);
    let frames = 0;
    const waitBase = () => {
      if (token !== xf.settleToken) return;
      frames += 1;
      if (!bases.every((b) => b.complete) && frames < 50) {
        requestAnimationFrame(waitBase);
        return;
      }
      requestAnimationFrame(() =>
        requestAnimationFrame(() => {
          if (token !== xf.settleToken) return;
          const nexts = coverNextEls();
          nexts.forEach((el) => {
            el.classList.remove("art-xfade-manual");
            el.style.transition = "none";
            el.style.opacity = "0";
            el.style.removeProperty("transform");
          });
          xf.shown = 0;
          requestAnimationFrame(() => {
            nexts.forEach((el) => el.style.removeProperty("transition"));
            if (token === xf.settleToken) resetCoverCrossfade();
          });
        })
      );
    };
    requestAnimationFrame(waitBase);
  };

  // Smooth Manual Track-Change Cover Dissolve: keeps old cover underneath while the new cover
  // decodes and glides in (`opacity: 0 -> 1`, `scale(0.975) -> 1.0`, `320ms cubic-bezier(0.22, 1, 0.36, 1)`).
  const applyBaseArtUrls = (pbUrl, npUrl) => {
    [$("pb-open-np"), $("np-art-frame"), $("cin-art-frame")].forEach((f) => {
      if (f) {
        f.classList.remove("art-wide-mode");
        f.style.removeProperty("--art-bg-url");
      }
    });
    // NEVER clear `#np-art.src` while `state.npOpen` is true or `#cin-art.src` while Cinema is open,
    // so track switches and focus transitions NEVER flash a blank black cover box!
    const targets = [
      [$("pb-art"), pbUrl, true],
      [$("np-art"), npUrl, Boolean(state.npOpen)],
      [$("cin-art"), npUrl, Boolean(state.cinemaOpen || cinTransitionMode === "entering")],
    ];
    targets.forEach(([img, url, loadNow]) => {
      if (!img) return;
      img.dataset.baseArt = url;
      delete img.dataset.fbStep;
      img.classList.remove("yt-letterbox-crop", "yt-letterbox-wide");
      if (loadNow) {
        if (url && img.getAttribute("src") !== url) {
          img.src = url;
        }
      } else {
        img.removeAttribute("src");
      }
    });
  };

  const dissolveCoverTo = (pbUrl, npUrl) => {
    if (isUiSuspended()) return;
    const hadPrev = Boolean($("pb-art") && $("pb-art").dataset.baseArt);
    const inAutomix = xf.blending || xf.shown > 0.01;
    // During Automix promotion or first-ever track load, swap base directly (Automix overlay covers it!).
    if (!hadPrev || inAutomix) {
      applyBaseArtUrls(pbUrl, npUrl);
      return;
    }
    const token = ++xf.manualToken;
    clearTimeout(xf.manualTimer);
    xf.manualTimer = 0;
    // Mark baseArt immediately so duplicate `player-state` events won't re-trigger dissolve.
    if ($("pb-art")) $("pb-art").dataset.baseArt = pbUrl;
    if ($("np-art")) $("np-art").dataset.baseArt = npUrl;
    if ($("cin-art")) $("cin-art").dataset.baseArt = npUrl;

    const pairs = [
      [$("pb-art-next"), pbUrl],
    ];
    if (state.npOpen) {
      pairs.push([$("np-art-next"), npUrl]);
    }
    if (state.cinemaOpen || cinTransitionMode === "entering") {
      pairs.push([$("cin-art-next"), npUrl]);
    }
    const decodes = pairs.map(([el, url]) => {
      if (!el || !url) return Promise.resolve();
      el.classList.remove("art-xfade-manual", "yt-letterbox-crop");
      el.style.transition = "none";
      el.style.opacity = "0";
      el.style.transform = "scale(0.975)";
      el.dataset.xfArt = url;
      delete el.dataset.fbStep;
      el.classList.remove("hidden");
      el.src = url;
      return typeof el.decode === "function" ? el.decode().catch(() => {}) : Promise.resolve();
    });

    Promise.all(decodes).then(() => {
      if (token !== xf.manualToken || xf.blending || isUiSuspended()) return;
      const startDissolveFrame = (now) => {
        if (token !== xf.manualToken || xf.blending || isUiSuspended()) return;
        if (xf.lastDissolveMs && now - xf.lastDissolveMs < 33) {
          requestAnimationFrame(startDissolveFrame);
          return;
        }
        xf.lastDissolveMs = now;
        pairs.forEach(([el]) => {
          if (!el) return;
          el.style.removeProperty("transition");
          el.classList.add("art-xfade-manual");
          void el.offsetWidth;
          el.style.opacity = "1";
          el.style.transform = "scale(1)";
        });
        xf.manualTimer = setTimeout(() => {
          xf.manualTimer = 0;
          if (token !== xf.manualToken || xf.blending) return;
          applyBaseArtUrls(pbUrl, npUrl);
          requestAnimationFrame(() =>
            requestAnimationFrame(() => {
              if (token !== xf.manualToken || xf.blending) return;
              pairs.forEach(([el]) => {
                if (!el) return;
                el.classList.remove("art-xfade-manual");
                el.style.opacity = "0";
                el.style.removeProperty("transform");
                el.classList.add("hidden");
                delete el.dataset.xfArt;
              });
            })
          );
        }, 340);
      };
      requestAnimationFrame(startDissolveFrame);
    });
  };

  const xfOverlapSecs = () => {
    const plan = state.player && state.player.automix_plan;
    const o = Number(plan && plan.overlap_secs) || 0;
    return o > 0.5 ? o : 8;
  };

  const xfFrame = (now) => {
    xf.raf = 0;
    if (!xf.blending || isUiSuspended()) return;
    const ts = typeof now === "number" ? now : performance.now();
    if (!xf.lastPaintMs || ts - xf.lastPaintMs >= 33) {
      xf.lastPaintMs = ts;
      const est = Math.min(1, xf.progress + (ts - xf.tickMs) / 1000 / xfOverlapSecs());
      paintCoverXf(Math.max(xf.shown, est));
      if (est >= 1) return;
    }
    xf.raf = requestAnimationFrame(xfFrame);
  };

  const updateCoverCrossfade = (blending, progress01) => {
    if (!blending) {
      xf.blending = false;
      if (xf.raf) {
        cancelAnimationFrame(xf.raf);
        xf.raf = 0;
      }
      // Blend ended without a promotion event yet: settle shortly if still showing.
      if (xf.shown > 0.01 && !xf.abortTimer) {
        xf.abortTimer = setTimeout(() => {
          xf.abortTimer = 0;
          if (!xf.blending && xf.shown > 0.01) settleCoverCrossfade();
        }, 1600);
      }
      return;
    }
    if (isUiSuspended() || !preloadCoverNext()) return;
    clearTimeout(xf.abortTimer);
    xf.abortTimer = 0;
    xf.settleToken += 1;
    xf.blending = true;
    xf.progress = Math.max(0, Math.min(1, Number(progress01) || 0));
    xf.tickMs = performance.now();
    xf.lastPaintMs = xf.tickMs;
    paintCoverXf(Math.max(xf.shown, xf.progress));
    if (!xf.raf && !isUiSuspended()) xf.raf = requestAnimationFrame(xfFrame);
  };

  const applyLoadingIndicators = (isBuffering, isPlaying) => {
    $("pb-scrubber-track").classList.toggle("loading", isBuffering);
    $("pb-icon-spin").classList.toggle("hidden", !isBuffering);
    $("pb-icon-play").classList.toggle("hidden", isBuffering || isPlaying);
    $("pb-icon-pause").classList.toggle("hidden", isBuffering || !isPlaying);

    $("cin-scrub-track").classList.toggle("loading", isBuffering);
    $("cin-icon-spin").classList.toggle("hidden", !isBuffering);
    $("cin-icon-play").classList.toggle("hidden", isBuffering || isPlaying);
    $("cin-icon-pause").classList.toggle("hidden", isBuffering || !isPlaying);
    $("cin-art-frame").classList.toggle("is-playing", isPlaying && !isBuffering);
    auroraEngine.setPlaying(isPlaying && !isBuffering);
    if (window.__ytmStage3SyncPlayback) window.__ytmStage3SyncPlayback(isPlaying && !isBuffering);
    syncDriveParticles();
  };

  const applyPlayerProgress = (prog) => {
    if (!prog) return;
    if (prog.request_id > 0 && prog.request_id < state.lastActiveReqId) return;
    if (prog.request_id > state.lastActiveReqId) state.lastActiveReqId = prog.request_id;

    if (state.player) {
      state.player.position_secs = prog.position_secs;
      if (prog.duration_secs > 0) state.player.duration_secs = prog.duration_secs;
      state.player.is_playing = prog.is_playing;
      state.player.is_buffering = prog.is_buffering;
      state.player.transition_active = prog.transition_active;
      state.player.transition_progress = prog.transition_progress;
    }

    if (isUiSuspended()) {
      state.dirtyUiWhileHidden = true;
      return;
    }

    applyLoadingIndicators(Boolean(prog.is_buffering), Boolean(prog.is_playing));

    const blending = Boolean(prog.transition_active);
    if (blending) {
      const longLbl = currentBlendLabel(false);
      const shortLbl = currentBlendLabel(true);
      $("pb-blend-pill").textContent = shortLbl;
      $("np-blend-badge").textContent = longLbl;
      $("cin-blend-badge").textContent = longLbl;
      $("cin-automix-pill").textContent = shortLbl;
    }
    $("pb-blend-pill").classList.toggle("hidden", !blending);
    $("np-blend-badge").classList.toggle("hidden", !blending);
    $("cin-blend-badge").classList.toggle("hidden", !blending);
    $("cin-automix-pill").classList.toggle("hidden", !blending);
    $("btn-transitions").classList.toggle("blending", blending);
    updateCoverCrossfade(blending, prog.transition_progress);
    maybeRescaleEstimatedLyrics(prog.duration_secs || (state.player && state.player.duration_secs));
    updateAutomixScrubberMarkers();

    if (!state.scrubbing) {
      const dur = prog.duration_secs || (state.player && state.player.duration_secs) || 0;
      const pos = Math.min(prog.position_secs || 0, dur || prog.position_secs || 0);
      const curTrackId = state.player && state.player.current_track ? state.player.current_track.id : null;
      const rate = (state.player && Number(state.player.playback_rate)) || state.playbackRate || 1.0;
      syncScrubClock(pos, dur, Boolean(prog.is_playing), Boolean(prog.is_buffering), rate, curTrackId, false);
      $("cin-dur").textContent = fmtTime(dur);
      if (prog.is_buffering) {
        const cur = state.player && state.player.current_track;
        const loadT = state.loadingTrack || (state.player && state.player.loading_track);
        $("pb-time").textContent =
          loadT && (!cur || loadT.id !== cur.id) ? `Loading ${loadT.title}` : "Buffering...";
        $("cin-pos").textContent = "...";
      } else if (!scrubClock.rafId) {
        $("pb-time").textContent = `${fmtTime(pos)} / ${fmtTime(dur)}`;
        $("cin-pos").textContent = fmtTime(pos);
      }
    }

    if (isLyricsUiVisible()) {
      if (prog.is_playing) {
        if (!lyricRafId) startLyricClockLoop();
        else syncActiveLyricLine(false);
      } else {
        stopLyricClockLoop();
        syncActiveLyricLine(false);
      }
    }
    if (isAndroidPhone && typeof window.__ytmMobileSyncProgress === "function") {
      window.__ytmMobileSyncProgress(prog);
    }
  };

  const applyPlayerState = (snap) => {
    if (!snap) return;
    if (snap.request_id > 0 && snap.request_id < state.lastActiveReqId) {
      return; // Ignore stale out-of-order snapshot!
    }
    if (snap.request_id > state.lastActiveReqId) {
      state.lastActiveReqId = snap.request_id;
    }
    state.player = snap;
    if (isAndroidTv) {
      document.body.classList.toggle("tv-playing", Boolean(snap.is_playing));
      document.body.classList.toggle("tv-has-track", Boolean(snap.current_track));
      const tvQ = $("cin-tv-queue");
      if (tvQ && tvQ.classList.contains("open")) {
        renderTvCinemaQueue(false);
      }
    }
    if (!snap.is_buffering) {
      state.loadingTrack = null;
    }
    if (window.__ytmRoomNotifyState) window.__ytmRoomNotifyState(snap);
    if (isAndroidPhone && typeof window.__ytmMobileSyncPlayer === "function") {
      window.__ytmMobileSyncPlayer(snap);
    }

    // Zero-work deferred UI while hidden, minimized to tray, or in fullscreen Game Mode:
    // skip ALL DOM writes, ambient tweens, cover dissolves, sidebar/queue rebuilds, and rAFs!
    if (isUiSuspended()) {
      state.dirtyUiWhileHidden = true;
      return;
    }
    state.dirtyUiWhileHidden = false;

    if (typeof snap.playback_rate === "number") {
      applyPlaybackRateUi(snap.playback_rate);
    }
    if (typeof snap.loudness_normalization === "boolean") {
      applyLoudnessNormUi(snap.loudness_normalization, snap.norm_gain_db);
    }

    const track = snap.current_track;
    const prevTrackId = lastTrackId;
    const trackChanged = (track ? track.id : null) !== lastTrackId;
    if (trackChanged) {
      lastTrackId = track ? track.id : null;
      state.lyricOffsetSecs = 0;
      state.lyricsRescaledDur = Number(track && track.duration_secs) || 0;
      settleCoverCrossfade();
      checkAlternateTrackVersion(track);
      if (prevTrackId && track) {
        const kickDir = lastTrackNavDir || 1;
        npSpatialDepth.impulse(kickDir);
        cinSpatialDepth.impulse(kickDir);
        lastTrackNavDir = 1;
      }
      if (isLyricsUiVisible() || state.cinemaOpen) ensureLyricsLoaded();
      renderVisibleVList(true);
      syncVisiblePlayingRows(track);
    }

    // Feed active track BPM to Aurora canvas for subtle musical breathing!
    const activeBpm =
      (track && track.bpm) || (snap.automix_plan && snap.automix_plan.out_bpm) || 0;
    if (activeBpm >= 45) {
      auroraEngine.setBpm(activeBpm);
    }

    // Subtle BPM + Camelot Key pills on Now Playing track header when available
    const npBadges = $("np-track-badges");
    if (npBadges) {
      const trackBpm = (track && track.bpm) || (snap.automix_plan && snap.automix_plan.out_bpm) || 0;
      const trackKey =
        (track && track.camelot_key) || (snap.automix_plan && snap.automix_plan.out_camelot_key) || null;
      const pillsHtml = renderBpmKeyPills(trackBpm, trackKey, false);
      npBadges.innerHTML = pillsHtml;
      npBadges.classList.toggle("hidden", !pillsHtml);
    }

    // Smoothly morph ambient RGB + Aurora palette (650ms ease-out on manual track switch,
    // or seamlessly hand off from live 1:1 crossfade color morphing on promotion!).
    if (
      (snap.ambient_rgb && snap.ambient_rgb.length === 3) ||
      (Array.isArray(snap.ambient_palette) && snap.ambient_palette.length === 3)
    ) {
      morphAmbientTo(snap.ambient_rgb, snap.ambient_palette);
    }

    applyLoadingIndicators(Boolean(snap.is_buffering), Boolean(snap.is_playing));
    renderSidebarPlaylists();

    if (track) {
      $("pb-title").textContent = track.title;
      $("np-title").textContent = track.title;
      $("cin-title").textContent = track.title;
      renderTrackMetaLinks($("pb-artist"), track);
      renderTrackMetaLinks($("np-artist"), track);
      renderTrackMetaLinks($("cin-artist"), track);

      if (track.artwork_url) {
        const pbArtUrl = upgradeArtworkUrl(track.artwork_url, 120);
        const npArtUrl = upgradeArtworkUrl(track.artwork_url, isAndroidTv ? 544 : 480);
        if ($("pb-art").dataset.baseArt !== pbArtUrl) {
          dissolveCoverTo(pbArtUrl, npArtUrl);
        }
        $("pb-art").classList.remove("hidden");
        $("pb-art-fallback").classList.add("hidden");
        $("np-art").classList.remove("hidden");
        $("np-art-fallback").classList.add("hidden");
        $("cin-art").classList.remove("hidden");
        $("cin-art-fallback").classList.add("hidden");
      } else {
        [$("pb-open-np"), $("np-art-frame"), $("cin-art-frame")].forEach((f) => {
          if (f) {
            f.classList.remove("art-wide-mode");
            f.style.removeProperty("--art-bg-url");
          }
        });
        $("pb-art").classList.add("hidden");
        $("pb-art-fallback").classList.remove("hidden");
        $("np-art").classList.add("hidden");
        $("np-art-fallback").classList.remove("hidden");
        $("cin-art").classList.add("hidden");
        $("cin-art-fallback").classList.remove("hidden");
      }
      $("pb-like").classList.toggle("liked", Boolean(track.is_liked));
      $("cin-like").classList.toggle("liked", Boolean(track.is_liked));
      if (isAndroidTv) {
        const tvLike = $("tv-cin-like");
        if (tvLike) tvLike.classList.toggle("liked", Boolean(track.is_liked));
        const cap = $("tv-mini-capsule");
        const capArt = $("tv-mini-art");
        const capTitle = $("tv-mini-title");
        if (cap) cap.classList.remove("hidden");
        if (capTitle) capTitle.textContent = track.title || "Now Playing";
        if (capArt && track.artwork_url) {
          const miniSrc = upgradeArtworkUrl(track.artwork_url, 120);
          if (capArt.getAttribute("src") !== miniSrc) capArt.src = miniSrc;
        }
      }
    } else if (isAndroidTv) {
      const cap = $("tv-mini-capsule");
      if (cap) cap.classList.add("hidden");
    }

    if (!state.scrubbing) {
      const dur = snap.duration_secs || 0;
      const pos = Math.min(snap.position_secs || 0, dur || snap.position_secs || 0);
      syncScrubClock(
        pos,
        dur,
        Boolean(snap.is_playing),
        Boolean(snap.is_buffering),
        Number(snap.playback_rate) || state.playbackRate || 1.0,
        track ? track.id : null,
        true
      );
      $("cin-pos").textContent = snap.is_buffering ? "..." : fmtTime(pos);
      $("cin-dur").textContent = fmtTime(dur);
      if (isAndroidTv) {
        const elEl = $("tv-cin-elapsed");
        const remEl = $("tv-cin-remaining");
        const tvBar = $("tv-cin-bar-fill");
        if (elEl) elEl.textContent = snap.is_buffering ? "..." : fmtTime(pos);
        if (remEl) remEl.textContent = `-${fmtTime(Math.max(0, dur - pos))}`;
        if (tvBar) tvBar.style.transform = `scaleX(${dur > 0 ? Math.max(0, Math.min(1, pos / dur)).toFixed(5) : "0"})`;
      }
      if (snap.is_buffering) {
        $("pb-time").textContent =
          snap.loading_track && (!track || snap.loading_track.id !== track.id)
            ? `Loading ${snap.loading_track.title}`
            : "Buffering...";
      } else {
        $("pb-time").textContent = `${fmtTime(pos)} / ${fmtTime(dur)}`;
      }
    }

    // Volume & Mute sync (Main + Cinema HUD)
    const volVal = String(snap.muted ? 0 : snap.volume);
    if (document.activeElement !== $("pb-volume")) {
      $("pb-volume").value = volVal;
    }
    if (document.activeElement !== $("cin-volume")) {
      $("cin-volume").value = volVal;
    }
    const isSilent = snap.muted || snap.volume <= 0.001;
    $("vol-icon-on").classList.toggle("hidden", isSilent);
    $("vol-icon-off").classList.toggle("hidden", !isSilent);
    $("cin-vol-on").classList.toggle("hidden", isSilent);
    $("cin-vol-off").classList.toggle("hidden", !isSilent);

    $("pb-shuffle").classList.toggle("active", Boolean(snap.shuffle));
    $("pb-shuffle").title = snap.shuffle ? "Shuffle: On" : "Shuffle: Off";
    $("pb-repeat").classList.toggle("active", snap.repeat !== "off");
    $("pb-repeat").title = `Repeat: ${snap.repeat}`;
    if (isAndroidTv) {
      const tvShuf = $("tv-cin-shuffle");
      const tvRep = $("tv-cin-repeat");
      const tvAmx = $("tv-cin-automix");
      const tvLyr = $("tv-cin-lyrics-btn");
      if (tvShuf) tvShuf.classList.toggle("active", Boolean(snap.shuffle));
      if (tvRep) {
        tvRep.classList.toggle("active", snap.repeat !== "off");
        tvRep.classList.toggle("repeat-one", snap.repeat === "one");
      }
      if (tvAmx) {
        tvAmx.classList.toggle(
          "active",
          Boolean(state.settings && state.settings.transition && state.settings.transition.enabled)
        );
      }
      if (tvLyr) tvLyr.classList.toggle("active", Boolean(state.cinemaLyricsVisible));

      const badgesEl = $("tv-cin-badges");
      if (badgesEl) {
        const badges = [];
        const trCfg = state.settings && state.settings.transition;
        if (trCfg && trCfg.enabled) {
          const durSec = Math.round(Number(trCfg.duration_secs) || 5);
          const lbl =
            trCfg.mode === "drop_mashup"
              ? "Drop Mashup"
              : trCfg.mode === "crossfade"
                ? `Crossfade ${durSec}s`
                : `Automix ${durSec}s`;
          badges.push(`<span class="tv-cin-badge${snap.transition_active ? " accent" : ""}">${esc(lbl)}</span>`);
        }
        const plan = snap.automix_plan;
        if (plan && plan.out_bpm) {
          badges.push(`<span class="tv-cin-badge">${Math.round(plan.out_bpm)} BPM</span>`);
        }
        if (plan && plan.out_camelot) {
          badges.push(`<span class="tv-cin-badge">${esc(plan.out_camelot)}</span>`);
        }
        if (state.settings && state.settings.dj_set_mode) {
          badges.push(`<span class="tv-cin-badge accent">DJ Set</span>`);
        }
        const html = badges.join("");
        if (badgesEl.dataset.lastHtml !== html) {
          badgesEl.dataset.lastHtml = html;
          badgesEl.innerHTML = html;
        }
      }
    }

    // Smooth Transitions / Automix / Drop Mashup live blending indicator & BPM + Camelot cue readout
    const blending = Boolean(snap.transition_active);
    if (blending) {
      const longLbl = currentBlendLabel(false);
      const shortLbl = currentBlendLabel(true);
      $("pb-blend-pill").textContent = shortLbl;
      $("np-blend-badge").textContent = longLbl;
      $("cin-blend-badge").textContent = longLbl;
      $("cin-automix-pill").textContent = shortLbl;
    }
    $("pb-blend-pill").classList.toggle("hidden", !blending);
    $("np-blend-badge").classList.toggle("hidden", !blending);
    $("cin-blend-badge").classList.toggle("hidden", !blending);
    $("cin-automix-pill").classList.toggle("hidden", !blending);
    $("btn-transitions").classList.toggle("blending", blending);
    if (!preloadCoverNext() && !blending) clearIdleCoverPreload();
    updateCoverCrossfade(blending, snap.transition_progress);
    updateAutomixScrubberMarkers();
    maybeRescaleEstimatedLyrics(snap.duration_secs);

    const cueBox = $("automix-cue-readout");
    if (cueBox) {
      const plan = snap.automix_plan;
      if (plan && plan.out_track_id && plan.in_track_id) {
        const outPills = renderBpmKeyPills(plan.out_bpm, plan.out_camelot_key, true);
        const inPills = renderBpmKeyPills(plan.in_bpm, plan.in_camelot_key, true);
        const arrowSvg = `<span class="amx-arrow" aria-hidden="true"><svg width="12" height="12" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M3 8h10"/><path d="M9 4l4 4-4 4"/></svg></span>`;
        let badgesHtml = "";
        if (outPills && inPills) {
          badgesHtml = `${outPills}${arrowSvg}${inPills}`;
        } else if (outPills) {
          badgesHtml = outPills;
        } else if (inPills) {
          badgesHtml = `${arrowSvg}${inPills}`;
        } else {
          badgesHtml = `<span class="bpm-pill compact">Adaptive</span>`;
        }
        const bpmKeysEl = $("amx-bpm-keys");
        if (bpmKeysEl) bpmKeysEl.innerHTML = badgesHtml;

        const harmTag =
          plan.harmonic_match === "exact"
            ? " · Exact Key"
            : plan.harmonic_match === "adjacent" || plan.harmonic_match === "relative"
              ? " · Harmonic"
              : "";
        const bassSwapOn =
          !(state.settings && state.settings.transition && state.settings.transition.automix_bass_swap === false);
        const styleTag =
          plan.mode === "drop_mashup"
            ? plan.mashup_curve === "vocal_ride"
              ? "Vocal Ride · Beat"
              : plan.mashup_curve === "smooth_build"
                ? "Club Build"
                : "Drop Slam · HPF"
            : plan.mode === "automix" && plan.automix_style
              ? plan.automix_style === "harmonic_beatmatch"
                ? bassSwapOn
                  ? "Beatmatch · Bass Swap"
                  : "Beatmatch"
                : plan.automix_style === "phrase_handoff"
                  ? "Phrase Blend"
                  : plan.automix_style === "smart_clash_dip"
                    ? "Clash Dip"
                    : plan.automix_style === "outro_tail_glide"
                      ? "Tail Glide"
                      : ""
              : "";
        const ratio = Number(plan.tempo_ratio || 1);
        const tempoDiff = ratio - 1.0;
        const syncTag =
          Number.isFinite(tempoDiff) && Math.abs(tempoDiff) >= 0.004
            ? ` · Sync ${tempoDiff > 0 ? "+" : ""}${(tempoDiff * 100).toFixed(1)}%`
            : "";
        const dropTag =
          plan.mode === "drop_mashup" &&
          typeof plan.in_drop_secs === "number" &&
          Number.isFinite(plan.in_drop_secs)
            ? ` · Drop @ ${fmtTime(plan.in_drop_secs)}`
            : "";
        const baseTiming =
          plan.bars > 0
            ? `${plan.bars}b (${Number(plan.overlap_secs).toFixed(1)}s)`
            : `${Number(plan.overlap_secs || 0).toFixed(1)}s`;
        $("amx-bars").textContent = `${styleTag ? `${styleTag} · ` : ""}${baseTiming}${syncTag}${harmTag}`;
        $("amx-cues").textContent = `Out: ${fmtTime(plan.out_point_secs)} · In: ${fmtTime(plan.in_point_secs)}${dropTag}`;
        const gainPct = Math.round((Number(plan.in_gain_scale || 1) - 1) * 100);
        $("amx-gain").textContent =
          Math.abs(gainPct) >= 2 ? `Level ${gainPct > 0 ? "+" : ""}${gainPct}%` : "";
        cueBox.classList.remove("hidden");
      } else {
        cueBox.classList.add("hidden");
      }
    }

    if (snap.error && snap.error !== lastErrorText) {
      lastErrorText = snap.error;
      showToast(snap.error);
    } else if (!snap.error) {
      lastErrorText = null;
    }

    // Re-render Up Next whenever monotonic `queue_version` or `queue_index` changes (fixes shuffle/BPM freeze!)
    const qVer = typeof snap.queue_version === "number" ? snap.queue_version : -1;
    const qIdx = typeof snap.queue_index === "number" ? snap.queue_index : -1;
    if (state.npOpen && state.npTab === "queue" && (trackChanged || qVer !== lastQueueVersion || qIdx !== lastQueueIndex)) {
      lastQueueVersion = qVer;
      lastQueueIndex = qIdx;
      renderQueuePanel();
    }
    if (isLyricsUiVisible()) {
      if (snap.is_playing) {
        syncActiveLyricLine(false);
        if (!lyricRafId) startLyricClockLoop();
      } else {
        stopLyricClockLoop();
        syncActiveLyricLine(true);
      }
    }
  };

  // ── Full Keyboard Shortcuts (Disabled Automatically Inside Inputs) ───────────
  window.addEventListener("keydown", (e) => {
    const tag = ((e.target && e.target.tagName) || "").toLowerCase();
    const editing = tag === "input" || tag === "textarea" || (e.target && e.target.isContentEditable);

    if (e.key === "F11") {
      e.preventDefault();
      toggleCinemaMode();
      return;
    }

    if (e.key === "BrowserBack") {
      e.preventDefault();
      handleMouseBack();
      return;
    }
    if (e.key === "BrowserForward") {
      e.preventDefault();
      handleMouseForward();
      return;
    }
    if (e.altKey && !e.ctrlKey && !e.metaKey && e.key === "ArrowLeft") {
      e.preventDefault();
      handleMouseBack();
      return;
    }
    if (e.altKey && !e.ctrlKey && !e.metaKey && e.key === "ArrowRight") {
      e.preventDefault();
      handleMouseForward();
      return;
    }

    if ((e.ctrlKey || e.metaKey) && e.shiftKey && e.key.toLowerCase() === "d") {
      e.preventDefault();
      setDebugHudOpen(!state.debugHudOpen);
      return;
    }

    if ((e.ctrlKey || e.metaKey) && !e.altKey) {
      if (e.key === "=" || e.key === "+") {
        e.preventDefault();
        stepUiScale(1);
        return;
      }
      if (e.key === "-") {
        e.preventDefault();
        stepUiScale(-1);
        return;
      }
      if (e.key === "0") {
        e.preventDefault();
        setUiScale(1.0, true);
        return;
      }
    }

    if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "k") {
      e.preventDefault();
      if (state.cinemaOpen) setCinemaMode(false);
      searchInput.focus();
      searchInput.select();
      return;
    }

    if ((e.ctrlKey || e.metaKey) && e.shiftKey && e.key.toLowerCase() === "f") {
      e.preventDefault();
      openLocalSearchModal();
      return;
    }

    if ((e.ctrlKey || e.metaKey) && !e.shiftKey && e.key.toLowerCase() === "f") {
      if (canLocalFilter() && !state.cinemaOpen) {
        e.preventDefault();
        openLocalFilterBar();
        return;
      }
    }

    if (e.key === "Escape") {
      if (queueDrag && queueDrag.active) {
        finishQueueDrag(false);
        return;
      }
      if (state.cinemaOpen) {
        setCinemaMode(false);
        return;
      }
      if (state.localFilterOpen || state.localFilter) {
        closeLocalFilterBar();
        return;
      }
      if ($("modal-backdrop").classList.contains("open")) {
        closeModals();
        return;
      }
      if ($("add-to-pl-popover").classList.contains("open")) {
        closeAddToPlaylistPopover();
        return;
      }
      if ($("pl-ctx-menu").classList.contains("open")) {
        closePlaylistContextMenu();
        return;
      }
      if ($("ctx-menu").classList.contains("open")) {
        closeContextMenu();
        return;
      }
      if (
        $("transitions-popover").classList.contains("open") ||
        $("account-popover").classList.contains("open") ||
        ($("connect-popover") && $("connect-popover").classList.contains("open")) ||
        $("search-suggestions").classList.contains("open")
      ) {
        closePopovers();
        return;
      }
      const lctx = document.getElementById("lyric-ctx-menu");
      if (lctx && !lctx.classList.contains("hidden")) {
        closeLyricContextMenu();
        return;
      }
      if (tapSync.active) {
        exitTapSync(true);
        return;
      }
      if (state.npOpen) {
        toggleNowPlaying(false);
      }
      return;
    }

    if (editing) return;

    // Inline Tap-to-Sync keyboard capture: intercept Space / ArrowDown / Backspace
    // BEFORE global play/pause & volume shortcuts so Space stamps lines cleanly!
    if (tapSync.active && isLyricsUiVisible()) {
      if (e.code === "Space" || e.key === "ArrowDown") {
        e.preventDefault();
        e.stopPropagation();
        tapSyncStampNext();
        return;
      }
      if (e.key === "Backspace") {
        e.preventDefault();
        e.stopPropagation();
        tapSyncUndoPrev();
        return;
      }
    }

    const key = e.key.toLowerCase();
    if (e.code === "Space") {
      e.preventDefault();
      if (guardGuestPlayback()) return;
      invoke("toggle_play_pause");
      if (state.cinemaOpen) showCinemaHud(true);
    } else if (key === "f" && !e.ctrlKey && !e.metaKey && !e.altKey) {
      e.preventDefault();
      toggleCinemaMode();
    } else if (e.key === "/") {
      e.preventDefault();
      if (state.cinemaOpen) setCinemaMode(false);
      searchInput.focus();
    } else if (e.key === "ArrowRight") {
      e.preventDefault();
      if (guardGuestPlayback()) return;
      if (e.shiftKey) {
        lastTrackNavDir = 1;
        invoke("next_track");
      } else if (state.player && state.player.duration_secs > 0) {
        const nextPos = Math.min(state.player.duration_secs, (state.player.position_secs || 0) + 5);
        invoke("seek_to", { positionSecs: nextPos });
      }
      if (state.cinemaOpen) showCinemaHud(true);
    } else if (e.key === "ArrowLeft") {
      e.preventDefault();
      if (guardGuestPlayback()) return;
      if (e.shiftKey) {
        lastTrackNavDir = -1;
        invoke("previous_track");
      } else if (state.player) {
        const nextPos = Math.max(0, (state.player.position_secs || 0) - 5);
        invoke("seek_to", { positionSecs: nextPos });
      }
      if (state.cinemaOpen) showCinemaHud(true);
    } else if (e.key === "ArrowUp") {
      e.preventDefault();
      applyVolumeStep(0.05);
      if (state.cinemaOpen) showCinemaHud(true);
    } else if (e.key === "ArrowDown") {
      e.preventDefault();
      applyVolumeStep(-0.05);
      if (state.cinemaOpen) showCinemaHud(true);
    } else if (key === "m" && !e.ctrlKey && !e.metaKey && !e.altKey) {
      invoke("toggle_mute");
      if (state.player) showVolToast(state.player.volume, !state.player.muted);
      if (state.cinemaOpen) showCinemaHud(true);
    } else if (e.code === "KeyJ" && !e.ctrlKey && !e.metaKey && !e.altKey) {
      e.preventDefault();
      if (guardGuestPlayback()) return;
      if (state.player) {
        const nextPos = Math.max(0, (state.player.position_secs || 0) - 10);
        state.player.position_secs = nextPos;
        invoke("seek_to", { positionSecs: nextPos });
        showToast(`-10s (${fmtTime(nextPos)})`, 1200);
        if (state.cinemaOpen) showCinemaHud(true);
      }
    } else if (e.code === "KeyL" && !e.ctrlKey && !e.metaKey && !e.altKey) {
      e.preventDefault();
      if (e.shiftKey) {
        if (state.cinemaOpen) {
          setCinemaLyricsVisible(!state.cinemaLyricsVisible);
          showCinemaHud(true);
        } else if (state.npOpen && state.npTab === "lyrics") {
          toggleNowPlaying(false);
        } else {
          toggleNowPlaying(true, "lyrics");
        }
      } else {
        if (guardGuestPlayback()) return;
        if (state.player && state.player.duration_secs > 0) {
          const nextPos = Math.min(state.player.duration_secs, (state.player.position_secs || 0) + 10);
          state.player.position_secs = nextPos;
          invoke("seek_to", { positionSecs: nextPos });
          showToast(`+10s (${fmtTime(nextPos)})`, 1200);
          if (state.cinemaOpen) showCinemaHud(true);
        }
      }
    } else if (e.code === "KeyT" && !e.ctrlKey && !e.metaKey && !e.altKey) {
      e.preventDefault();
      if (guardGuestPlayback()) return;
      triggerTestTransition();
    } else if (key === "q" && !e.ctrlKey && !e.metaKey && !e.altKey) {
      if (state.cinemaOpen) setCinemaMode(false);
      if (state.npOpen && state.npTab === "queue") toggleNowPlaying(false);
      else toggleNowPlaying(true, "queue");
    } else if (
      !e.ctrlKey &&
      !e.metaKey &&
      !e.altKey &&
      !state.cinemaOpen &&
      !$("modal-backdrop").classList.contains("open") &&
      (key === "k" || e.key === "G" || key === "g" || e.key === "Enter")
    ) {
      const container =
        state.npOpen && state.npTab === "queue" ? $("np-queue-panel") : $("view-root");
      if (!container) return;
      const items = Array.from(container.querySelectorAll(".track-row, .qp-row, .card"));
      if (!items.length) return;
      const focusAt = (idx) => {
        const clamped = Math.max(0, Math.min(items.length - 1, idx));
        items.forEach((el) => el.classList.remove("kbd-focused"));
        state.vimFocusIdx = clamped;
        const target = items[clamped];
        if (target) {
          target.classList.add("kbd-focused");
          target.scrollIntoView({ block: "nearest", behavior: "smooth" });
        }
      };
      if (key === "j") {
        e.preventDefault();
        state.vimPendingG = 0;
        focusAt(state.vimFocusIdx < 0 ? 0 : state.vimFocusIdx + 1);
      } else if (key === "k") {
        e.preventDefault();
        state.vimPendingG = 0;
        focusAt(state.vimFocusIdx <= 0 ? 0 : state.vimFocusIdx - 1);
      } else if (e.key === "G" && e.shiftKey) {
        e.preventDefault();
        state.vimPendingG = 0;
        focusAt(items.length - 1);
      } else if (key === "g" && !e.shiftKey) {
        const now = performance.now();
        if (state.vimPendingG && now - state.vimPendingG < 500) {
          e.preventDefault();
          state.vimPendingG = 0;
          focusAt(0);
        } else {
          state.vimPendingG = now;
        }
      } else if (e.key === "Enter") {
        const active = container.querySelector(".kbd-focused");
        if (active) {
          e.preventDefault();
          active.click();
        }
      }
    }
  });

  // ── Tauri IPC Event Listeners & Bootstrap ────────────────────────────────────
  listen("track-loading", (e) => {
    const ev = e.payload;
    if (!ev || ev.request_id < state.lastActiveReqId) return;
    state.loadingTrack = ev.track;
    if (isUiSuspended()) {
      state.dirtyUiWhileHidden = true;
      return;
    }
    applyLoadingIndicators(true, Boolean(state.player && state.player.is_playing));
  });

  listen("track-active", (e) => {
    const ev = e.payload;
    if (!ev || ev.request_id < state.lastActiveReqId) return;
    state.lastActiveReqId = ev.request_id;
    state.loadingTrack = null;
    // Strict Manual-Play Rule: ONLY explicitly user-selected tracks update Quick Picks recency!
    if (ev.track && ev.user_initiated) notePlayedTrackForQuickPicks(ev.track);
    if (isUiSuspended()) {
      state.dirtyUiWhileHidden = true;
      return;
    }
    // Clear any stale blending badge immediately on track commit!
    $("pb-blend-pill").classList.add("hidden");
    $("np-blend-badge").classList.add("hidden");
    $("cin-blend-badge").classList.add("hidden");
    $("cin-automix-pill").classList.add("hidden");
    $("btn-transitions").classList.remove("blending");
    settleCoverCrossfade();
    updateAutomixScrubberMarkers();
  });

  listen("player-progress", (e) => applyPlayerProgress(e.payload));
  listen("player-state", (e) => {
    applyPlayerState(e.payload);
    renderConnectPopover();
  });
  listen("sleep-timer-changed", (e) => applySleepTimerUi(e.payload));

  listen("transition-config-changed", (e) => {
    const cfg = e.payload;
    if (!cfg) return;
    if (state.settings) state.settings.transition = cfg;
    applyTransitionUi(cfg);
  });

  listen("winter-vibe-changed", (e) => applyWinterUi(Boolean(e.payload)));
  listen("animated-bg-changed", (e) => applyAnimatedBgUi(Boolean(e.payload)));
  listen("oled-black-changed", (e) => applyOledBlackUi(Boolean(e.payload)));
  listen("ui-scale-changed", (e) => applyUiScaleUi(Number(e.payload)));
  listen("compact-table-changed", (e) => applyCompactTableUi(Boolean(e.payload), true));
  listen("karaoke-sweep-changed", (e) => {
    state.karaokeSweep = Boolean(e.payload);
    if (isLyricsUiVisible()) renderLyricsPanel();
  });
  listen("lyrics-offset-ms-changed", (e) => {
    const ms = Math.max(-1000, Math.min(1000, Math.round(Number(e.payload) || 0)));
    if (state.settings) state.settings.lyrics_offset_ms = ms;
    applyLyricsOffsetMsUi(ms);
  });
  listen("import-progress", (e) => {
    const p = e.payload;
    const banner = $("import-progress-banner");
    if (!p || !banner) return;
    banner.classList.remove("hidden");
    const pct = p.total > 0 ? Math.min(100, Math.round((p.processed / p.total) * 100)) : 10;
    $("imp-count").textContent = `${p.processed} / ${p.total} (${p.matched} matched)`;
    $("imp-sub").textContent = p.current_label || "Matching tracks...";
    $("imp-progress-fill").style.width = `${Math.max(5, pct)}%`;
  });
  // Unified zero-background-cost guard: hard-stops 100% of GPU/CSS/Canvas rendering & rAF loops
  // whenever hidden, minimized, occluded, or in Game Mode — keeping animations silky smooth
  // when another normal window (e.g. Telegram) is on top!
  // On restore, removes `body.bg-suspended` inside a single `requestAnimationFrame` so the first
  // visible frame paints smoothly with zero flash on 144 Hz / VRR monitors.
  let restoreAnimRaf = 0;
  const syncForegroundAnimations = () => {
    const suspended = isUiSuspended();
    const hiddenNow = Boolean(state.windowHidden || document.hidden);
    if (restoreAnimRaf) {
      cancelAnimationFrame(restoreAnimRaf);
      restoreAnimRaf = 0;
    }

    if (suspended) {
      document.body.classList.add("bg-suspended");
      if (winterEngine && winterEngine.setHidden) winterEngine.setHidden(hiddenNow);
      if (auroraEngine && auroraEngine.setHidden) auroraEngine.setHidden(hiddenNow);
      if (window.__ytmSetPlayerBackground) window.__ytmSetPlayerBackground(true);
      stopScrubRaf();
      stopLyricClockLoop();
      cancelLyricScrollTween();
      cancelAmbientTween();
      npSpatialDepth.reset();
      cinSpatialDepth.reset();
      if (hiddenNow) {
        playlistCollageCache.clear();
        // Drop decoded HD bitmaps ONLY for closed panels (NEVER strip active cover art while open!)
        if (!state.npOpen) {
          const npArt = $("np-art");
          if (npArt) npArt.removeAttribute("src");
        }
        if (!state.cinemaOpen) {
          const cinArt = $("cin-art");
          if (cinArt) cinArt.removeAttribute("src");
        }
        if (!xf.blending) {
          ["np-art-next", "cin-art-next"].forEach((id) => {
            const img = $(id);
            if (img) img.removeAttribute("src");
          });
        }
      }
      syncDebugHudTimer();
    } else {
      // Resume backdrop & snow immediately on frame 0 so un-minimizing never shows a blank delay!
      document.body.classList.remove("bg-suspended");
      if (winterEngine && winterEngine.setHidden) winterEngine.setHidden(false);
      if (auroraEngine && auroraEngine.setHidden) auroraEngine.setHidden(false);
      restoreAnimRaf = requestAnimationFrame(() => {
        restoreAnimRaf = 0;
        if (isUiSuspended()) return;
        if (winterEngine && winterEngine.setHidden) winterEngine.setHidden(false);
        if (auroraEngine && auroraEngine.setHidden) auroraEngine.setHidden(false);
        if (window.__ytmSetPlayerBackground) window.__ytmSetPlayerBackground(false);
        if (state.dirtyUiWhileHidden && state.player) {
          state.dirtyUiWhileHidden = false;
          applyPlayerState(state.player);
        }
        if (state.npOpen) {
          const npArt = $("np-art");
          if (npArt && npArt.dataset.baseArt && npArt.getAttribute("src") !== npArt.dataset.baseArt) {
            npArt.src = npArt.dataset.baseArt;
          }
        }
        if (state.cinemaOpen) {
          const cinArt = $("cin-art");
          if (cinArt && cinArt.dataset.baseArt && cinArt.getAttribute("src") !== cinArt.dataset.baseArt) {
            cinArt.src = cinArt.dataset.baseArt;
          }
        }
        syncScrubRaf();
        startLyricClockLoop();
        syncAuroraVisibility();
        syncDriveParticles();
        syncDebugHudTimer();
      });
    }
  };
  document.addEventListener("visibilitychange", syncForegroundAnimations);

  listen("window-visibility-changed", (e) => {
    state.windowHidden = !Boolean(e.payload);
    syncForegroundAnimations();
  });

  listen("game-mode-changed", (e) => {
    const active = Boolean(e.payload);
    state.gameMode = active;
    document.body.classList.toggle("game-mode", active);
    if (winterEngine && winterEngine.setGameMode) winterEngine.setGameMode(active);
    if (auroraEngine && auroraEngine.setGameMode) auroraEngine.setGameMode(active);
    if (window.__ytmSetGameMode) window.__ytmSetGameMode(active);
    if (window.__ytmStage3SyncSurface) window.__ytmStage3SyncSurface();
    if (!active) {
      state.windowHidden = false;
      document.body.classList.remove("bg-suspended");
      forceChromeRepaint();
    }
    syncForegroundAnimations();
  });
  let lastWindowBlurMs = 0;
  if (!isAndroidTv) {
    window.addEventListener("blur", () => {
      lastWindowBlurMs = Date.now();
      document.body.classList.add("win-inactive");
      clearActiveCardGlow();
    });

    // Active scroll pause helper (pure JS boolean — ZERO body class mutations during scroll!)
    window.__ytmDesktopScrolling = false;
    window.__ytmOnBattery = false;
    let desktopScrollTimer = 0;
    const markUserScrolling = () => {
      if (!window.__ytmDesktopScrolling) {
        window.__ytmDesktopScrolling = true;
        clearActiveCardGlow();
      }
      if (desktopScrollTimer) clearTimeout(desktopScrollTimer);
      desktopScrollTimer = setTimeout(() => {
        desktopScrollTimer = 0;
        window.__ytmDesktopScrolling = false;
      }, 220);
    };

    // Soft top scroll fade on sibling overlay outside #content (zero writes unless crossing threshold)
    const contentTopFadeEl = $("content-top-fade");
    let contentScrolled = false;
    if (contentEl) {
      contentEl.addEventListener(
        "scroll",
        (e) => {
          markUserScrolling();
          if (e.target === contentEl) {
            const next = contentEl.scrollTop > 8;
            if (next !== contentScrolled) {
              contentScrolled = next;
              if (contentTopFadeEl) contentTopFadeEl.classList.toggle("visible", next);
            }
          }
        },
        { passive: true, capture: true }
      );
    }

    // Re-sync sliding tab & chip indicators on window resize
    window.addEventListener(
      "resize",
      () => {
        if (state.npOpen) syncNpTabIndicator(true);
        const chipBar = viewRoot && viewRoot.querySelector(".chip-bar");
        if (chipBar) syncChipBarSlider(chipBar, state.route ? state.route.name : "", true);
      },
      { passive: true }
    );

    // Delegated Single-Card Ambient Border Glow (1 listener, rAF-throttled, cached rect, 0% idle GPU)
    let activeGlowEl = null;
    let activeGlowRect = null;
    let glowRaf = 0;
    let glowPendingEvt = null;

    clearActiveCardGlow = () => {
      if (glowRaf) {
        cancelAnimationFrame(glowRaf);
        glowRaf = 0;
      }
      glowPendingEvt = null;
      if (activeGlowEl) {
        activeGlowEl.classList.remove("glow-active");
        activeGlowEl = null;
        activeGlowRect = null;
      }
    };

    if (viewRoot) {
      viewRoot.addEventListener(
        "pointermove",
        (e) => {
          if (
            window.__ytmDesktopScrolling ||
            window.__ytmOnBattery ||
            state.gameMode ||
            document.body.classList.contains("oled-black") ||
            document.body.classList.contains("win-inactive") ||
            e.pointerType === "touch"
          ) {
            if (activeGlowEl || glowRaf) clearActiveCardGlow();
            return;
          }
          glowPendingEvt = e;
          if (glowRaf) return;
          glowRaf = requestAnimationFrame(() => {
            glowRaf = 0;
            const ev = glowPendingEvt;
            glowPendingEvt = null;
            if (!ev || window.__ytmDesktopScrolling || window.__ytmOnBattery) return;
            const target = ev.target && ev.target.closest ? ev.target.closest(".card, .qp-row") : null;
            if (!target || !viewRoot.contains(target)) {
              if (activeGlowEl) clearActiveCardGlow();
              return;
            }
            if (target !== activeGlowEl) {
              if (activeGlowEl) activeGlowEl.classList.remove("glow-active");
              activeGlowEl = target;
              activeGlowRect = target.getBoundingClientRect();
              activeGlowEl.classList.add("glow-active");
            }
            if (activeGlowRect && activeGlowRect.width > 0) {
              const mx = ev.clientX - activeGlowRect.left;
              const my = ev.clientY - activeGlowRect.top;
              activeGlowEl.style.setProperty("--mx", `${mx.toFixed(1)}px`);
              activeGlowEl.style.setProperty("--my", `${my.toFixed(1)}px`);
            }
          });
        },
        { passive: true }
      );
      viewRoot.addEventListener("pointerleave", clearActiveCardGlow, { passive: true });
    }

    // Reliable Native Windows AC/Battery Power-Saver Mode (Win32 GetSystemPowerStatus via Tauri,
    // with navigator.getBattery() fallback strictly on non-Windows desktops)
    const applyBatterySaverState = (onBattery) => {
      const next = Boolean(onBattery);
      if (window.__ytmOnBattery === next && document.body.classList.contains("battery-saver") === next) {
        return;
      }
      window.__ytmOnBattery = next;
      document.body.classList.toggle("battery-saver", next);
      if (next) clearActiveCardGlow();
      if (winterEngine && winterEngine.setBatterySaver) winterEngine.setBatterySaver(next);
      if (auroraEngine && auroraEngine.setBatterySaver) auroraEngine.setBatterySaver(next);
    };
    const isWindowsPlatform = /win/i.test(navigator.platform || navigator.userAgent || "");
    listen("power-source-changed", (ev) => {
      applyBatterySaverState(Boolean(ev.payload));
    });
    if (isWindowsPlatform) {
      invoke("get_power_status")
        .then((onBattery) => applyBatterySaverState(Boolean(onBattery)))
        .catch(() => {});
    } else if (typeof navigator.getBattery === "function") {
      navigator
        .getBattery()
        .then((battery) => {
          if (!battery) return;
          applyBatterySaverState(!battery.charging);
          battery.addEventListener("chargingchange", () => {
            applyBatterySaverState(!battery.charging);
          });
        })
        .catch(() => {});
    }

    // Zero-Reflow Touchpad Two-Finger Horizontal Swipe History Navigation (Desktop Only)
    let swipeAccumX = 0;
    let swipeLastTs = 0;
    let swipeCooldownUntil = 0;
    let swipeBlockedForGesture = false;
    const SWIPE_BLOCK_SELECTOR =
      ".carousel-grid, .track-carousel-grid, .chip-bar, .tv-recent-row, .np-queue-list, #np-lyrics-panel, #cin-lyrics-panel, .popover, .modal-backdrop, .ctx-menu, .atp-popover";

    const isInsideHorizontalScroller = (node) => {
      let cur = node && node.nodeType === 1 ? node : node && node.parentElement;
      while (cur && cur !== document.body && cur !== document.documentElement) {
        if (cur.scrollWidth > cur.clientWidth + 4) {
          const ovx = getComputedStyle(cur).overflowX;
          if (ovx === "auto" || ovx === "scroll" || ovx === "overlay") return true;
        }
        cur = cur.parentElement;
      }
      return false;
    };

    window.addEventListener(
      "wheel",
      (e) => {
        if (!e.ctrlKey && !e.metaKey) {
          markUserScrolling();
        }
        if (e.ctrlKey || e.metaKey || e.shiftKey) return;
        const ax = Math.abs(e.deltaX);
        const ay = Math.abs(e.deltaY);
        if (ax < 4 || ax <= ay * 1.5) return;

        // Fast O(1) class check FIRST — zero layout reads or getComputedStyle on carousel/overlay scrolls!
        const targetEl = e.target && e.target.nodeType === 1 ? e.target : e.target && e.target.parentElement;
        if (targetEl && targetEl.closest && targetEl.closest(SWIPE_BLOCK_SELECTOR)) {
          swipeBlockedForGesture = true;
          swipeAccumX = 0;
          swipeLastTs = performance.now();
          return;
        }

        const now = performance.now();
        const isNewGesture = now - swipeLastTs > 220;
        if (isNewGesture) {
          swipeAccumX = 0;
          swipeBlockedForGesture = Boolean(
            document.querySelector(".modal-backdrop.open, .popover.open, .ctx-menu.open, .atp-popover.open") ||
              isInsideHorizontalScroller(targetEl)
          );
        }
        swipeLastTs = now;
        if (swipeBlockedForGesture || now < swipeCooldownUntil) return;
        if (swipeAccumX !== 0 && Math.sign(e.deltaX) !== Math.sign(swipeAccumX)) {
          swipeAccumX = 0;
        }
        swipeAccumX += e.deltaX;
        if (Math.abs(swipeAccumX) >= 110) {
          const dir = swipeAccumX;
          swipeAccumX = 0;
          swipeCooldownUntil = now + 550;
          if (dir < 0) handleMouseBack();
          else handleMouseForward();
        }
      },
      { passive: true }
    );
  }

  // Android TV silent cross-device Library & Home refresh on app resume (>= 90s backgrounded)
  if (isAndroidTv) {
    let lastTvHiddenMs = 0;
    document.addEventListener("visibilitychange", () => {
      if (document.visibilityState === "hidden") {
        lastTvHiddenMs = Date.now();
      } else if (document.visibilityState === "visible" && lastTvHiddenMs > 0) {
        const awayMs = Date.now() - lastTvHiddenMs;
        lastTvHiddenMs = 0;
        if (awayMs >= 90000 && state.auth && state.auth.signed_in) {
          if (Date.now() - lastLibraryLiveSyncMs >= 90000) silentSyncLibrary();
          if (state.route.name === "home" && Date.now() - lastHomeLiveSyncMs >= 90000) {
            silentSyncHome();
          }
        }
      }
    });
  }

  window.addEventListener("focus", () => {
    document.body.classList.remove("win-inactive");
    const wasStuck = state.gameMode || state.windowHidden || document.body.classList.contains("bg-suspended");
    state.gameMode = false;
    state.windowHidden = false;
    document.body.classList.remove("game-mode");
    if (winterEngine && winterEngine.setGameMode) winterEngine.setGameMode(false);
    if (auroraEngine && auroraEngine.setGameMode) auroraEngine.setGameMode(false);
    if (window.__ytmSetGameMode) window.__ytmSetGameMode(false);
    if (wasStuck) {
      document.body.classList.remove("bg-suspended");
      syncForegroundAnimations();
    }
    // Automatic Cross-Device Library & Home Silent Sync after >= 90s away when signed in
    if (!isAndroidTv && state.auth && state.auth.signed_in && lastWindowBlurMs > 0) {
      const awayMs = Date.now() - lastWindowBlurMs;
      if (awayMs >= 90000) {
        if (Date.now() - lastLibraryLiveSyncMs >= 90000) silentSyncLibrary();
        if (state.route.name === "home" && Date.now() - lastHomeLiveSyncMs >= 90000) silentSyncHome();
      }
    }
  });
  listen("playback-rate-changed", (e) => applyPlaybackRateUi(Number(e.payload)));
  listen("loudness-norm-changed", (e) =>
    applyLoudnessNormUi(Boolean(e.payload), state.player ? state.player.norm_gain_db : null)
  );
  listen("audio-prefs-changed", (e) => {
    if (e.payload) {
      state.settings = e.payload;
      applyAudioPrefsUi(e.payload);
    }
  });
  window.addEventListener("ytm-connection-status", (e) => {
    const d = e.detail || {};
    if (d.online) {
      showToast(`Connection restored — resuming "${d.trackTitle || "track"}" at ${fmtTime(d.pos || 0)}`);
    } else {
      showToast(`Connection lost — preserving "${d.trackTitle || "track"}" at ${fmtTime(d.pos || 0)}`);
    }
  });
  window.addEventListener("ytm-player-network-error", () => {
    showToast(
      tr(
        "yt_server_unreachable",
        "YouTube playback server unreachable. If using a VPN, enable system-wide (TUN) mode or set your local Proxy in Settings."
      ),
      7500
    );
  });
  listen("window-maximized", (e) => setMaxIcon(Boolean(e.payload)));
  listen("window-fullscreen", (e) => {
    const fs = Boolean(e.payload);
    if (cinTransitionMode !== "idle") return;
    applyCinemaModeUi(fs);
  });
  let lastTvCinQueueSig = "";
  let lastTvCinQueueIdx = -1;
  const TV_NOW_BADGE_HTML = `<span class="cin-tv-qcard-badge"><span class="tv-q-eq"><i></i><i></i><i></i></span>NOW</span>`;
  const renderTvCinemaQueue = (force = false) => {
    const trackEl = $("cin-tv-queue-track");
    if (!trackEl) return;
    const p = state.player || {};
    const q = Array.isArray(p.queue) ? p.queue : [];
    const curIdx = typeof p.queue_index === "number" ? p.queue_index : -1;
    const countEl = $("cin-tv-queue-count");
    if (countEl) {
      countEl.textContent = q.length > 0 ? `${Math.max(1, curIdx + 1)} / ${q.length}` : "";
    }
    const start = Math.max(0, curIdx >= 0 ? curIdx - 2 : 0);
    const sig = `${p.queue_version || 0}:${q.length}:${q[0]?.id || ""}:${start}`;
    if (!force && sig === lastTvCinQueueSig) {
      if (curIdx !== lastTvCinQueueIdx) {
        lastTvCinQueueIdx = curIdx;
        trackEl.querySelectorAll(".cin-tv-qcard").forEach((btn) => {
          const idx = Number(btn.getAttribute("data-qidx"));
          const isAct = idx === curIdx;
          btn.classList.toggle("active", isAct);
          const artWrap = btn.querySelector(".cin-tv-qcard-art-wrap");
          const existing = artWrap && artWrap.querySelector(".cin-tv-qcard-badge");
          if (isAct && !existing && artWrap) {
            artWrap.insertAdjacentHTML("beforeend", TV_NOW_BADGE_HTML);
          } else if (!isAct && existing) {
            existing.remove();
          }
        });
      }
      return;
    }
    lastTvCinQueueSig = sig;
    lastTvCinQueueIdx = curIdx;
    trackEl.style.transition = "none";
    trackEl.style.transform = "translate3d(0, 0, 0)";
    if (!q.length) {
      trackEl.innerHTML = `<div style="color:rgba(255,255,255,.6);font-size:12px;padding:12px 4px;">Queue is empty</div>`;
      return;
    }
    const slice = q.slice(start, start + 24);
    trackEl.innerHTML = slice
      .map((t, offset) => {
        const realIdx = start + offset;
        const isActive = realIdx === curIdx;
        const thumb = t.artwork_url ? upgradeArtworkUrl(t.artwork_url, 240, true) : "";
        return `<button type="button" class="cin-tv-qcard${isActive ? " active" : ""}" data-qidx="${realIdx}">
          <div class="cin-tv-qcard-art-wrap">
            ${thumb ? `<img class="cin-tv-qcard-art" src="${esc(thumb)}" loading="eager" decoding="async" alt="" />` : ""}
            ${isActive ? TV_NOW_BADGE_HTML : ""}
          </div>
          <div class="cin-tv-qcard-title">${esc(t.title || "")}</div>
          <div class="cin-tv-qcard-artist">${esc(t.artist || "")}</div>
        </button>`;
      })
      .join("");
    trackEl.querySelectorAll(".cin-tv-qcard").forEach((btn) => {
      btn.addEventListener("click", () => {
        const idx = Number(btn.getAttribute("data-qidx"));
        if (Number.isFinite(idx) && idx >= 0) {
          rawInvoke("play_queue_index", { index: idx }).catch(() => {});
          if (typeof window.__ytmCloseCinemaQueue === "function") {
            window.__ytmCloseCinemaQueue();
          } else {
            const wrap = $("cin-tv-queue");
            if (wrap) {
              wrap.classList.remove("open");
              wrap.setAttribute("aria-hidden", "true");
            }
          }
        }
      });
    });
  };
  window.__ytmSetTvQueueCanvasPaused = (paused) => {
    const p = Boolean(paused);
    document.body.classList.toggle("tv-queue-open", p);
    winterEngine.setGameMode(p);
    auroraEngine.setGameMode(p);
  };
  window.__ytmRefreshTvCinemaQueue = renderTvCinemaQueue;
  window.__ytmNavigate = (name, param = null) => navigate(name, param, true);
  window.__ytmGetRoute = () => ({ name: state.route.name, param: state.route.param });
  window.__ytmGetTvParentSection = () => ({ ...tvLastSectionRoute });
  window.__ytmClearTvSearch = () => {
    state.search = null;
    navigate("search", "", false);
  };
  window.__ytmShowToast = (msg, durationMs = 2200) => showToast(msg, durationMs);
  window.__ytmGetCurrentLyrics = () => state.lyrics;
  window.__ytmEnsureLyrics = () => ensureLyricsLoaded();
  window.__ytmGetCurrentTrackForAi = () => {
    const t = state.player && state.player.current_track ? state.player.current_track : null;
    if (!t) return null;
    let excerpt = "";
    if (state.lyrics && Array.isArray(state.lyrics.synced) && state.lyrics.synced.length) {
      excerpt = state.lyrics.synced.slice(0, 14).map((l) => l.text).join(" ");
    } else if (state.lyrics && state.lyrics.plain) {
      excerpt = String(state.lyrics.plain).slice(0, 500);
    }
    return { title: t.title || "", artist: t.artist || "", lyricsExcerpt: excerpt };
  };
  window.__ytmGetAiUserTaste = () => {
    const artists = [];
    const seen = new Set();
    const pushArtist = (raw) => {
      const a = String(raw || "").trim();
      if (!a || a.length > 60) return;
      const k = a.toLowerCase();
      if (!seen.has(k)) {
        seen.add(k);
        artists.push(a);
      }
    };
    const liked = state.library && Array.isArray(state.library.liked_tracks) ? state.library.liked_tracks : [];
    liked.slice(0, 12).forEach((t) => pushArtist(t && t.artist));
    const qp = state.home && Array.isArray(state.home.quick_picks) ? state.home.quick_picks : [];
    qp.slice(0, 10).forEach((t) => pushArtist(t && t.artist));
    const q = state.player && Array.isArray(state.player.queue) ? state.player.queue : [];
    q.slice(0, 8).forEach((t) => pushArtist(t && t.artist));
    return { user_top_genres: [], recent_artists: artists.slice(0, 8) };
  };
  window.__ytmGetUiLang = () => state.uiLang || "en";
  window.__ytmRunSearch = (q) => runSearch(q);
  window.__ytmOpenDetail = (kind, id) => openDetail(kind, id);
  window.__ytmClosePopovers = closePopovers;
  window.__ytmShowCinemaHud = (autoHide = true) => showCinemaHud(autoHide);
  window.__ytmHideCinemaHud = () => hideCinemaHudNow();
  window.__ytmSeekRelative = (deltaSecs) => {
    const p = state.player;
    if (!p || !p.current_track) return;
    const dur = Math.max(0, Number(p.duration_secs) || Number(p.current_track.duration_secs) || 0);
    const curPos = Number(p.position_secs) || 0;
    const nextPos = Math.max(0, dur > 0 ? Math.min(dur - 0.5, curPos + deltaSecs) : curPos + deltaSecs);
    rawInvoke("seek_to", { positionSecs: nextPos }).catch(() => {});
    const sign = deltaSecs >= 0 ? `+${deltaSecs}s` : `${deltaSecs}s`;
    showToast(`${sign}  ·  ${fmtTime(nextPos)}`);
  };

  if (isAndroidTv) {
    if ($("tv-cin-like")) $("tv-cin-like").addEventListener("click", () => $("cin-like") && $("cin-like").click());
    if ($("tv-cin-shuffle")) $("tv-cin-shuffle").addEventListener("click", () => $("pb-shuffle") && $("pb-shuffle").click());
    if ($("tv-cin-repeat")) $("tv-cin-repeat").addEventListener("click", () => $("pb-repeat") && $("pb-repeat").click());
    if ($("tv-cin-lyrics-btn")) {
      $("tv-cin-lyrics-btn").addEventListener("click", () => {
        if ($("cin-toggle-lyrics")) $("cin-toggle-lyrics").click();
        $("tv-cin-lyrics-btn").classList.toggle("active", Boolean(state.cinemaLyricsVisible));
      });
    }
    if ($("tv-cin-queue-btn")) {
      $("tv-cin-queue-btn").addEventListener("click", () => {
        if (typeof window.__ytmOpenCinemaQueue === "function") window.__ytmOpenCinemaQueue();
      });
    }
    if ($("tv-cin-automix")) {
      $("tv-cin-automix").addEventListener("click", () => {
        if (typeof window.__ytmOpenTvPopover === "function") window.__ytmOpenTvPopover("automix");
      });
    }
    if ($("tv-mini-capsule")) {
      $("tv-mini-capsule").addEventListener("click", () => {
        if (state.player && state.player.current_track) setCinemaMode(true);
      });
    }
    if ($("tv-account-pill")) {
      $("tv-account-pill").addEventListener("click", () => {
        if ($("btn-auth")) $("btn-auth").click();
      });
    }
    if ($("tv-modal-scrim")) {
      $("tv-modal-scrim").addEventListener("click", () => closePopovers());
    }
    if ($("tv-pop-close")) {
      $("tv-pop-close").addEventListener("click", () => closePopovers());
    }
  }
  window.__ytmEnterCinema = () => {
    if (!state.player || !state.player.current_track) return;
    if (!state.cinemaOpen && cinTransitionMode !== "entering") {
      setCinemaMode(true);
    }
  };
  window.__ytmExitCinema = () => {
    if (state.cinemaOpen) setCinemaMode(false);
  };
  listen("tv-auto-cinema", () => {
    if (!state.player || !state.player.current_track) return;
    if (isAndroidTv && !state.cinemaOpen && cinTransitionMode !== "entering") {
      setCinemaMode(true);
    }
  });
  listen("tv-toggle-cinema", () => {
    toggleCinemaMode();
  });
  const applyTvRemoteUrl = (url) => {
    const clean = typeof url === "string" ? url.trim() : "";
    const pill = $("tv-remote-pill");
    const pillText = $("tv-remote-pill-text");
    const card = $("tv-remote-card");
    const cardUrl = $("tv-remote-card-url");
    if (!clean) return;
    if (typeof window.__ytmSetTvRemoteUrl === "function") {
      window.__ytmSetTvRemoteUrl(clean);
    }
    if (pill && pillText) {
      pillText.textContent = `QR · ${clean.replace(/^https?:\/\//i, "")}`;
      pill.classList.remove("hidden");
    }
    if (card && cardUrl) {
      cardUrl.textContent = clean;
      card.classList.remove("hidden");
    }
  };
  listen("tv-remote-url", (e) => applyTvRemoteUrl(e.payload));
  if (isAndroidTv) {
    invoke("get_tv_remote_url").then(applyTvRemoteUrl).catch(() => {});
  }
  listen("focus-quick-search", () => {
    if (state.cinemaOpen) setCinemaMode(false);
    if (state.npOpen) toggleNowPlaying(false);
    closePopovers();
    closeModals();
    setTimeout(() => {
      searchInput.focus();
      searchInput.select();
    }, 40);
  });

  const onAuthChanged = (payload, restoredOnly = false) => {
    const nextAuth = payload || { signed_in: false, saved_accounts: [] };
    const wasSignedIn = state.auth.signed_in;
    const prevAccountId = state.auth.active_account_id || null;
    const nextAccountId = nextAuth.active_account_id || null;
    const accountSwitched = prevAccountId !== nextAccountId;
    state.auth = nextAuth;
    renderAuth();
    // Avoid double startup network fetches when `auth:restored` only refreshes avatar/name
    // for the SAME session that was already restored synchronously at bootstrap!
    if (restoredOnly && wasSignedIn && nextAuth.signed_in && !accountSwitched) {
      return;
    }
    if (accountSwitched) {
      state.home = null;
      state.library = null;
      prefetchedPlaylists.clear();
      sidebarPrefetchScheduled = false;
    }
    loadHome(true);
    if (state.auth.signed_in) {
      loadLibrary(true);
      if (!restoredOnly && (!wasSignedIn || accountSwitched)) {
        showToast(
          accountSwitched && wasSignedIn
            ? `Switched to ${state.auth.account_name || "Google Account"}`
            : `Signed in as ${state.auth.account_name || "Google Account"}`
        );
      }
    }
  };
  listen("auth:restored", (e) => onAuthChanged(e.payload, true));
  listen("auth:changed", (e) => onAuthChanged(e.payload, false));
  listen("auth-error", (e) => showToast(String(e.payload || "Sign-in failed")));

  // ── Cryptographically Signed In-App Updates (Releases-Only GitHub Workflow) ──
  let pendingUpdateInfo = null;
  let updateChecking = false;
  let updateInstalling = false;

  const setUpdateStatusText = (text, ready = false) => {
    const el = $("update-check-status");
    if (!el) return;
    el.textContent = text || "";
    el.classList.toggle("ready", Boolean(ready));
  };

  const showUpdateBanner = (info, focusOnTv = false) => {
    const banner = $("update-banner");
    if (!banner || !info || !info.available || !info.latest_version) return;
    pendingUpdateInfo = info;
    $("ub-title").textContent = `Update v${info.latest_version} available`;
    const firstNoteLine = String(info.notes || "")
      .split(/\r?\n/)
      .map((s) => s.replace(/^[-*#\s]+/, "").trim())
      .find(Boolean);
    $("ub-sub").textContent = firstNoteLine
      ? firstNoteLine.slice(0, 72)
      : info.can_auto_install
        ? isAndroidTv
          ? "Verified Android TV update ready"
          : "Signed release ready to install"
        : "Download the latest .deb release package";
    const actionBtn = $("ub-action");
    actionBtn.textContent = info.can_auto_install
      ? isAndroidTv
        ? "Install Update"
        : "Update & Restart"
      : "Download .deb";
    actionBtn.disabled = false;
    $("ub-dismiss").disabled = false;
    $("ub-progress-wrap").classList.add("hidden");
    $("ub-progress-fill").style.width = "0%";
    banner.classList.remove("hidden");
    if (isAndroidTv && focusOnTv && typeof window.__ytmFocusTvUpdateBanner === "function") {
      window.__ytmFocusTvUpdateBanner();
    }
  };

  const hideUpdateBanner = () => {
    const banner = $("update-banner");
    if (banner && !updateInstalling) {
      banner.classList.add("hidden");
    }
  };

  const runUpdateCheck = async (silent = false) => {
    if (updateChecking || updateInstalling) return;
    updateChecking = true;
    const btn = $("btn-check-updates");
    if (!silent) {
      if (btn) btn.disabled = true;
      setUpdateStatusText("Checking...", false);
    }
    try {
      const res = await invoke("check_for_updates");
      if (res && res.current_version) {
        const vTag = $("app-version-tag");
        if (vTag) vTag.textContent = `v${res.current_version}`;
      }
      if (res && res.available && res.latest_version) {
        setUpdateStatusText(`Update v${res.latest_version} ready`, true);
        showUpdateBanner(res, !silent);
      } else if (res && res.offline) {
        if (!silent) setUpdateStatusText("Offline", false);
      } else if (!silent) {
        setUpdateStatusText("Up to date", false);
      }
    } catch {
      if (!silent) setUpdateStatusText("Offline", false);
    } finally {
      updateChecking = false;
      if (btn) btn.disabled = false;
    }
  };

  if ($("btn-check-updates")) {
    $("btn-check-updates").addEventListener("click", () => runUpdateCheck(false));
  }
  if ($("ub-dismiss")) {
    $("ub-dismiss").addEventListener("click", hideUpdateBanner);
  }
  if ($("ub-action")) {
    $("ub-action").addEventListener("click", async () => {
      if (!pendingUpdateInfo || updateInstalling) return;
      if (!pendingUpdateInfo.can_auto_install) {
        invoke("open_release_page", { url: pendingUpdateInfo.release_url }).catch((err) =>
          showToast(`Could not open releases page: ${err}`)
        );
        return;
      }
      updateInstalling = true;
      const actionBtn = $("ub-action");
      actionBtn.disabled = true;
      actionBtn.textContent = "Updating...";
      $("ub-dismiss").disabled = true;
      $("ub-progress-wrap").classList.remove("hidden");
      $("ub-progress-fill").style.width = "4%";
      $("ub-sub").textContent = "Downloading 0%...";
      try {
        const result = await invoke("download_and_install_update");
        if (isAndroidPlatform && typeof result === "string" && result.length > 0) {
          const bridge = window.YtmAndroidAuth;
          const launched =
            bridge && typeof bridge.installUpdateApk === "function"
              ? Boolean(bridge.installUpdateApk(result))
              : false;
          updateInstalling = false;
          actionBtn.disabled = false;
          $("ub-dismiss").disabled = false;
          if (!launched) {
            actionBtn.textContent = "Install Update";
            $("ub-progress-wrap").classList.add("hidden");
            $("ub-sub").textContent = "Enable 'Install Unknown Apps' then press Update again";
            showToast("Enable Install Unknown Apps and press Update again", 6500);
          } else {
            actionBtn.textContent = "Install Again";
            $("ub-sub").textContent = "Installer opened — confirm Update on TV";
          }
        }
      } catch (err) {
        updateInstalling = false;
        actionBtn.disabled = false;
        actionBtn.textContent = "Retry Update";
        $("ub-dismiss").disabled = false;
        $("ub-progress-wrap").classList.add("hidden");
        $("ub-sub").textContent = "Update failed; check connection and retry";
        showToast(`Update failed: ${err}`);
      }
    });
  }

  listen("update-progress", (e) => {
    const p = e.payload;
    if (!p || !updateInstalling) return;
    const pct = Math.max(0, Math.min(100, Math.round(Number(p.percent) || 0)));
    $("ub-progress-wrap").classList.remove("hidden");
    $("ub-progress-fill").style.width = `${Math.max(4, pct)}%`;
    $("ub-sub").textContent =
      pct >= 100
        ? isAndroidTv
          ? "Verifying SHA-256 & opening installer..."
          : "Installing & restarting..."
        : `Downloading ${pct}%...`;
  });

  // ── Stage 3: Click-to-Play Ripple, Theme Studio,
  //    UA/EN i18n, Home Sections, Mini Modes, Proxy, DJ-Set, Scrobbling, MIDI & Listen Together ──
  const RIPPLE_PLAY_SVG = `<svg width="26" height="26" viewBox="0 0 24 24" fill="currentColor"><path d="M8 5v14l11-7z"/></svg>`;
  const RIPPLE_PAUSE_SVG = `<svg width="26" height="26" viewBox="0 0 24 24" fill="currentColor"><path d="M6 19h4V5H6v14zm8-14v14h4V5h-4z"/></svg>`;

  const triggerPlayRipple = (rippleEl, willBePlaying) => {
    if (!rippleEl) return;
    rippleEl.innerHTML = willBePlaying ? RIPPLE_PLAY_SVG : RIPPLE_PAUSE_SVG;
    rippleEl.classList.remove("burst");
    void rippleEl.offsetWidth;
    rippleEl.classList.add("burst");
  };

  [
    { stage: $("np-art-frame"), ripple: $("np-play-ripple") },
    { stage: $("cin-art-frame"), ripple: $("cin-play-ripple") },
  ].forEach(({ stage, ripple }) => {
    if (!stage) return;
    stage.addEventListener("click", (e) => {
      e.stopPropagation();
      if (e.target.closest("button, input, a, select")) {
        return;
      }
      const currentlyPlaying = Boolean(state.player && state.player.is_playing);
      triggerPlayRipple(ripple, !currentlyPlaying);
      invoke("toggle_play_pause").catch(() => {});
      if (state.cinemaOpen) showCinemaHud(true);
    });
  });

  const syncStage3Sidebar = (playing) => {
    document.querySelectorAll("#sidebar-playlists .eq-bars").forEach((el) => {
      el.classList.toggle("paused", !playing);
    });
  };

  const syncStage3Surface = () => {
    syncStage3Sidebar(Boolean(state.player && state.player.is_playing && !state.player.is_buffering));
  };

  window.__ytmStage3SyncSurface = syncStage3Surface;
  window.__ytmStage3SyncPlayback = (playing) => syncStage3Sidebar(Boolean(playing));
  window.__ytmStage3SyncPalette = () => {};
  document.addEventListener("visibilitychange", syncStage3Surface);

  // Prefer Official Studio Audio Toggle
  const applyPreferAudioUi = (enabled) => {
    state.preferAudioVersion = Boolean(enabled);
    const chk = $("opt-prefer-audio");
    if (chk) chk.checked = state.preferAudioVersion;
  };
  if ($("opt-prefer-audio")) {
    $("opt-prefer-audio").addEventListener("change", (e) => {
      applyPreferAudioUi(e.target.checked);
      invoke("set_prefer_audio_version", { enabled: e.target.checked }).catch(() => {});
    });
  }
  listen("prefer-audio-version-changed", (e) => applyPreferAudioUi(Boolean(e.payload)));

  // Endless DJ-Set Curator Toggle, Vibe Arcs & 1-Click Remix
  const DJ_VIBE_LABELS = {
    smooth: "Smooth Flow",
    energy_build: "Energy Build",
    peak: "Peak Mode",
    chill: "Chill",
  };
  const applyDjVibeUi = (vibe) => {
    const clean = DJ_VIBE_LABELS[vibe] ? vibe : "smooth";
    state.djSetVibe = clean;
    document.querySelectorAll("#dj-vibe-group [data-djvibe]").forEach((btn) => {
      btn.classList.toggle("active", btn.dataset.djvibe === clean);
    });
  };
  const applyDjSetUi = (enabled) => {
    state.djSetMode = Boolean(enabled);
    const chk = $("opt-dj-set");
    if (chk) chk.checked = state.djSetMode;
    const vibeWrap = $("dj-set-vibe-wrap");
    if (vibeWrap) vibeWrap.classList.toggle("hidden", !state.djSetMode);
    if (state.npOpen && state.npTab === "queue" && state.player) {
      renderQueuePanel();
    }
  };
  if ($("opt-dj-set")) {
    $("opt-dj-set").addEventListener("change", (e) => {
      applyDjSetUi(e.target.checked);
      invoke("set_dj_set_mode", { enabled: e.target.checked }).catch(() => {});
      showToast(
        e.target.checked
          ? `Endless DJ-Set Curator on · ${DJ_VIBE_LABELS[state.djSetVibe] || "Smooth Flow"}`
          : "Endless DJ-Set Curator off"
      );
    });
  }
  if ($("dj-vibe-group")) {
    $("dj-vibe-group").addEventListener("click", async (e) => {
      const btn = e.target.closest("[data-djvibe]");
      if (!btn) return;
      const vibe = btn.dataset.djvibe;
      applyDjVibeUi(vibe);
      try {
        const saved = await invoke("set_dj_set_vibe", { vibe });
        applyDjVibeUi(saved);
        showToast(`DJ Vibe · ${DJ_VIBE_LABELS[saved] || saved}`);
      } catch (err) {
        showToast(`DJ Vibe error: ${err}`);
      }
    });
  }
  if ($("btn-dj-remix-queue")) {
    $("btn-dj-remix-queue").addEventListener("click", async () => {
      try {
        const count = await invoke("remix_dj_queue");
        const vibeLbl = DJ_VIBE_LABELS[state.djSetVibe] || "Smooth Flow";
        if (count > 0) {
          showToast(`DJ Set curated ${count} tracks · ${vibeLbl}`);
        } else {
          showToast("Add more tracks to queue to remix");
        }
      } catch (err) {
        showToast(`Remix failed: ${err}`);
      }
    });
  }
  listen("dj-set-mode-changed", (e) => applyDjSetUi(Boolean(e.payload)));
  listen("dj-set-vibe-changed", (e) => applyDjVibeUi(String(e.payload || "smooth")));

  // Unified UA / EN i18n Switcher
  const applyUiLangUi = (lang) => {
    const clean = String(lang || "en").toLowerCase() === "uk" ? "uk" : "en";
    state.uiLang = clean;
    if (window.YtmI18n) window.YtmI18n.setLang(clean);
    document.querySelectorAll("#ui-lang-group [data-uilang]").forEach((btn) => {
      btn.classList.toggle("active", btn.dataset.uilang === clean);
    });
    try {
      renderSidebarPlaylists();
      if (state.player && typeof renderQueuePanel === "function") renderQueuePanel();
      if (typeof renderView === "function") renderView();
      if (state.lyrics && isLyricsUiVisible()) renderLyricsPanel();
      updateRoomUi();
    } catch {}
  };
  if ($("ui-lang-group")) {
    $("ui-lang-group").addEventListener("click", async (e) => {
      const btn = e.target.closest("[data-uilang]");
      if (!btn) return;
      const next = btn.dataset.uilang;
      if (next === state.uiLang) return;
      applyUiLangUi(next);
      try {
        await invoke("set_ui_lang", { lang: next });
        state.home = null;
        state.explore = null;
        if (state.route.name === "home") loadHome(true);
        else if (state.route.name === "explore") loadExplore(true);
        showToast(next === "uk" ? "Мова інтерфейсу: Українська" : "UI Language: English");
      } catch {}
    });
  }
  listen("ui-lang-changed", (e) => applyUiLangUi(e.payload));

  // Atmosphere Theme Studio (6 Presets + Custom theme.toml)
  const THEME_PRESET_CLASSES = [
    "theme-winter_frost",
    "theme-rainy_window",
    "theme-aurora_borealis",
    "theme-cyberpunk_neon",
    "theme-minimal_studio",
    "theme-oled_black",
  ];
  const applyThemePresetUi = (preset) => {
    const clean = String(preset || "winter_frost").trim().toLowerCase();
    state.themePreset = clean;
    document.body.classList.remove(...THEME_PRESET_CLASSES);
    document.body.classList.add(`theme-${clean}`);
    document.querySelectorAll("#theme-preset-group .theme-chip").forEach((btn) => {
      btn.classList.toggle("active", btn.dataset.preset === clean);
    });
    if (winterEngine && winterEngine.setThemePreset) {
      winterEngine.setThemePreset(clean);
    }
  };
  if ($("theme-preset-group")) {
    $("theme-preset-group").addEventListener("click", async (e) => {
      const btn = e.target.closest(".theme-chip[data-preset]");
      if (!btn) return;
      const preset = btn.dataset.preset;
      applyThemePresetUi(preset);
      try {
        await invoke("set_theme_preset", { preset });
      } catch {}
    });
  }
  listen("theme-preset-changed", (e) => applyThemePresetUi(e.payload));

  const applyCustomThemeOverrides = (ov) => {
    const root = document.documentElement.style;
    const setOrClear = (prop, val) => {
      if (val !== null && val !== undefined && String(val).trim() !== "") {
        root.setProperty(prop, String(val));
      } else {
        root.removeProperty(prop);
      }
    };
    if (!ov || !ov.exists) {
      ["--accent", "--bg", "--surface", "--glass-opacity", "--r-sm", "--r-md", "--r-lg"].forEach((p) =>
        root.removeProperty(p)
      );
      document.body.style.removeProperty("font-family");
      return;
    }
    setOrClear("--accent", ov.accent);
    setOrClear("--bg", ov.bg);
    setOrClear("--surface", ov.surface);
    setOrClear("--glass-opacity", typeof ov.glass_opacity === "number" ? ov.glass_opacity : null);
    setOrClear("--r-sm", typeof ov.radius_sm === "number" ? `${ov.radius_sm}px` : null);
    setOrClear("--r-md", typeof ov.radius_md === "number" ? `${ov.radius_md}px` : null);
    setOrClear("--r-lg", typeof ov.radius_lg === "number" ? `${ov.radius_lg}px` : null);
    if (ov.font_family) document.body.style.fontFamily = ov.font_family;
    else document.body.style.removeProperty("font-family");
  };

  const loadCustomTheme = async (notify = false) => {
    try {
      const ov = await invoke("get_custom_theme");
      applyCustomThemeOverrides(ov);
      if (notify) {
        showToast(ov && ov.exists ? "Custom theme.toml reloaded" : "No theme.toml found yet");
      }
    } catch {}
  };
  if ($("btn-create-theme-toml")) {
    $("btn-create-theme-toml").addEventListener("click", async () => {
      try {
        const path = await invoke("create_sample_theme_toml");
        await loadCustomTheme(false);
        showToast(`Created theme.toml at ${path}`);
      } catch (err) {
        showToast(`Theme export failed: ${err}`);
      }
    });
  }
  if ($("btn-reload-theme-toml")) {
    $("btn-reload-theme-toml").addEventListener("click", () => loadCustomTheme(true));
  }


  // Home Section Visibility Toggles
  const applyHiddenHomeSectionsUi = (hiddenList) => {
    state.hiddenHomeSections = Array.isArray(hiddenList) ? hiddenList : [];
    const hiddenSet = new Set(state.hiddenHomeSections);
    document.querySelectorAll("#home-sec-toggles [data-homesec]").forEach((btn) => {
      btn.classList.toggle("active", !hiddenSet.has(btn.dataset.homesec));
    });
  };
  if ($("home-sec-toggles")) {
    $("home-sec-toggles").addEventListener("click", (e) => {
      const btn = e.target.closest("[data-homesec]");
      if (!btn) return;
      const key = btn.dataset.homesec;
      const nextSet = new Set(state.hiddenHomeSections || []);
      if (nextSet.has(key)) nextSet.delete(key);
      else nextSet.add(key);
      const nextArr = Array.from(nextSet);
      applyHiddenHomeSectionsUi(nextArr);
      invoke("set_hidden_home_sections", { sections: nextArr }).catch(() => {});
      if (state.route.name === "home") renderView();
    });
  }
  listen("hidden-home-sections-changed", (e) => {
    applyHiddenHomeSectionsUi(e.payload);
    if (state.route.name === "home") renderView();
  });

  // Mini-Player Widget Mode (Card / Bar / Cover) & Opacity
  const applyMiniAppearanceUi = (mode, opacity) => {
    const cleanMode = ["card", "bar", "cover"].includes(mode) ? mode : "card";
    const cleanOp = Math.max(0.6, Math.min(1.0, Number(opacity) || 0.96));
    state.miniMode = cleanMode;
    state.miniOpacity = cleanOp;
    document.querySelectorAll("#mini-mode-group [data-minimode]").forEach((btn) => {
      btn.classList.toggle("active", btn.dataset.minimode === cleanMode);
    });
    const slider = $("opt-mini-opacity");
    if (slider) slider.value = String(cleanOp);
    const valEl = $("mini-opacity-val");
    if (valEl) valEl.textContent = `${Math.round(cleanOp * 100)}%`;
  };
  if ($("mini-mode-group")) {
    $("mini-mode-group").addEventListener("click", (e) => {
      const btn = e.target.closest("[data-minimode]");
      if (!btn) return;
      const mode = btn.dataset.minimode;
      applyMiniAppearanceUi(mode, state.miniOpacity);
      invoke("set_mini_appearance", { mode, opacity: state.miniOpacity }).catch(() => {});
    });
  }
  if ($("opt-mini-opacity")) {
    $("opt-mini-opacity").addEventListener("input", (e) => {
      const op = Number(e.target.value) || 0.96;
      applyMiniAppearanceUi(state.miniMode, op);
      invoke("set_mini_appearance", { mode: state.miniMode, opacity: op }).catch(() => {});
    });
  }
  listen("mini-appearance-changed", (e) => {
    const p = e.payload || {};
    applyMiniAppearanceUi(p.mode || state.miniMode, p.opacity ?? state.miniOpacity);
  });

  // Update Channel (Stable / Beta) & HTTP / SOCKS5 Proxy
  const applyUpdateChannelUi = (channel) => {
    const clean = String(channel || "stable").toLowerCase() === "beta" ? "beta" : "stable";
    state.updateChannel = clean;
    document.querySelectorAll("#update-channel-group [data-channel]").forEach((btn) => {
      btn.classList.toggle("active", btn.dataset.channel === clean);
    });
  };
  if ($("update-channel-group")) {
    $("update-channel-group").addEventListener("click", (e) => {
      const btn = e.target.closest("[data-channel]");
      if (!btn) return;
      const channel = btn.dataset.channel;
      applyUpdateChannelUi(channel);
      invoke("set_update_channel", { channel }).catch(() => {});
      showToast(`Update channel: ${channel.toUpperCase()}`);
    });
  }

  const applyProxyUrlUi = (url) => {
    state.proxyUrl = String(url || "");
    const inp = $("opt-proxy-url");
    if (inp && document.activeElement !== inp) inp.value = state.proxyUrl;
  };
  if ($("btn-apply-proxy")) {
    $("btn-apply-proxy").addEventListener("click", async () => {
      const raw = ($("opt-proxy-url") && $("opt-proxy-url").value) || "";
      try {
        const saved = await invoke("set_proxy_url", { proxyUrl: raw });
        applyProxyUrlUi(saved);
        showToast(saved ? `Proxy applied (${saved}) — restart for WebView streams` : "Proxy cleared");
      } catch (err) {
        showToast(`Invalid proxy URL: ${err}`);
      }
    });
  }

  // ── Hybrid Cross-Device Connect (LAN + E2E-Encrypted Cloudflare Relay) ──────
  const CONNECT_DESKTOP_SVG =
    '<svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"><rect x="3" y="4" width="18" height="12" rx="2"/><line x1="2" y1="20" x2="22" y2="20"/></svg>';
  const CONNECT_TV_SVG =
    '<svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"><rect x="2" y="4" width="20" height="13" rx="2"/><path d="M8 21h8M12 17v4"/></svg>';
  const CONNECT_CHECK_SVG =
    '<svg width="12" height="12" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="3" stroke-linecap="round" stroke-linejoin="round"><polyline points="20 6 9 17 4 12"/></svg>';
  const CONNECT_PULL_SVG =
    '<svg width="11" height="11" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.2" stroke-linecap="round" stroke-linejoin="round"><polyline points="17 1 21 5 17 9"/><path d="M3 11V9a4 4 0 0 1 4-4h14"/><polyline points="7 23 3 19 7 15"/><path d="M21 13v2a4 4 0 0 1-4 4H3"/></svg>';

  let connectVolDrag = { active: false, moved: false, deviceId: null, isSelf: false, pillEl: null, startX: 0, lastSentAt: 0 };

  const formatConnectRelayLabel = (status) => {
    const s = String(status || "disabled");
    if (s === "connected") return tr("connect_cloud_connected", "Cloud Connected");
    if (s === "connecting") return tr("connect_cloud_connecting", "Connecting...");
    if (s === "error") return tr("connect_cloud_error", "Relay Error");
    return tr("connect_lan_only", "LAN Only");
  };

  const applyConnectSettingsUi = (deviceName, relayUrl) => {
    state.connectDeviceName = String(deviceName || "");
    state.connectRelayUrl = String(relayUrl || "");
    const nameInp = $("opt-connect-device-name");
    const urlInp = $("opt-connect-relay-url");
    if (nameInp && document.activeElement !== nameInp) nameInp.value = state.connectDeviceName;
    if (urlInp && document.activeElement !== urlInp) urlInp.value = state.connectRelayUrl;
  };

  const renderConnectRelayPills = (status) => {
    const s = String(status || "disabled");
    const txt = formatConnectRelayLabel(s);
    const popPill = $("connect-relay-pill");
    if (popPill) {
      popPill.textContent = txt;
      popPill.className = `connect-relay-pill${s !== "disabled" ? " " + s : ""}`;
    }
    const setPill = $("connect-settings-status-pill");
    if (setPill) {
      setPill.textContent = txt;
      setPill.classList.toggle("connected", s === "connected");
    }
  };

  const buildEffectiveSelfDevice = () => {
    const base = (state.connect && state.connect.self_device) || {
      device_id: "self",
      device_name: state.connectDeviceName || tr("connect_this_device", "This Device"),
      device_type: isAndroidTv ? "tv" : "desktop",
      is_self: true,
      is_playing: false,
      track_id: null,
      track_title: null,
      track_artist: null,
      track_artwork_url: null,
      position_secs: 0,
      duration_secs: 0,
      volume: 0.85,
      muted: false,
      via_lan: true,
      via_cloud: false,
    };
    const p = state.player;
    if (!p) return base;
    const t = p.current_track || p.loading_track || null;
    return {
      ...base,
      is_playing: Boolean(p.is_playing),
      track_id: t ? t.id : null,
      track_title: t ? t.title : null,
      track_artist: t ? t.artist : null,
      track_artwork_url: t ? t.artwork_url : null,
      position_secs: Number(p.position_secs) || 0,
      duration_secs: Number(p.duration_secs) || 0,
      volume: typeof p.volume === "number" ? p.volume : base.volume,
      muted: Boolean(p.muted),
    };
  };

  const renderConnectTriggers = () => {
    const snap = state.connect;
    const peers = (snap && Array.isArray(snap.peers)) ? snap.peers : [];
    const activePeer = activeConnectTargetId
      ? peers.find((p) => p.device_id === activeConnectTargetId) || null
      : null;
    const playingPeer = peers.find((p) => p.is_playing) || null;

    const pbBtn = $("pb-connect-btn");
    const pbDot = $("pb-connect-dot");
    const pbLbl = $("pb-connect-label");
    if (pbBtn) {
      pbBtn.classList.toggle("is-controlling", Boolean(activePeer));
      pbBtn.classList.toggle("peer-playing", Boolean(!activePeer && playingPeer));
      if (pbDot) pbDot.classList.toggle("hidden", !activePeer && !playingPeer);
      if (pbLbl) {
        if (activePeer) {
          pbLbl.textContent = tr("connect_controlling", `Controlling ${activePeer.device_name}`, { name: activePeer.device_name });
          pbLbl.classList.remove("hidden");
        } else if (playingPeer) {
          pbLbl.textContent = playingPeer.device_name;
          pbLbl.classList.remove("hidden");
        } else {
          pbLbl.textContent = "";
          pbLbl.classList.add("hidden");
        }
      }
      pbBtn.title = activePeer
        ? tr("connect_controlling", `Controlling ${activePeer.device_name}`, { name: activePeer.device_name })
        : playingPeer
          ? `${playingPeer.device_name}: ${playingPeer.track_title || tr("connect_ready", "Ready")}`
          : tr("connect_devices_title", "Devices");
    }

    ["cin-connect-btn", "tv-cin-connect"].forEach((id) => {
      const btn = $(id);
      if (!btn) return;
      btn.classList.toggle("is-controlling", Boolean(activePeer));
      btn.classList.toggle("peer-playing", Boolean(!activePeer && playingPeer));
      const dot = btn.querySelector(".connect-live-dot");
      if (dot) dot.classList.toggle("hidden", !activePeer && !playingPeer);
    });
  };

  const renderConnectPopover = () => {
    const pop = $("connect-popover");
    if (!pop || !pop.classList.contains("open")) return;
    if (connectVolDrag.active) return;

    const snap = state.connect || { peers: [], relay_status: "disabled", signed_in: Boolean(state.auth && state.auth.signed_in) };
    const selfDev = buildEffectiveSelfDevice();
    const peers = Array.isArray(snap.peers) ? snap.peers : [];
    const activePeer = activeConnectTargetId
      ? peers.find((p) => p.device_id === activeConnectTargetId) || null
      : null;
    const playingPeer = peers.find((p) => p.is_playing) || null;

    // Header: show controlled peer, else self if playing/loaded, else playing peer
    const headerDev = activePeer || (selfDev.track_title ? selfDev : playingPeer || selfDev);
    const headTitle = $("connect-head-title");
    const headSub = $("connect-head-sub");
    const headArt = $("connect-head-art");
    const headArtFb = $("connect-head-art-fb");
    const headEq = $("connect-head-eq");
    if (headTitle) {
      headTitle.textContent = headerDev.track_title || tr("connect_not_playing", "Not Playing");
    }
    if (headSub) {
      const devLabel = headerDev.is_self
        ? `${tr("connect_this_device", "This Device")} (${selfDev.device_name})`
        : headerDev.device_name;
      headSub.textContent = headerDev.track_artist
        ? `${headerDev.track_artist} · ${devLabel}`
        : devLabel;
    }
    if (headArt && headArtFb) {
      if (headerDev.track_artwork_url) {
        headArt.src = upgradeArtworkUrl(headerDev.track_artwork_url, 160);
        headArt.classList.remove("hidden");
        headArtFb.classList.add("hidden");
      } else {
        headArt.removeAttribute("src");
        headArt.classList.add("hidden");
        headArtFb.classList.remove("hidden");
      }
    }
    if (headEq) {
      headEq.classList.toggle("paused", !headerDev.is_playing);
    }

    renderConnectRelayPills(snap.relay_status);

    const listEl = $("connect-device-list");
    if (listEl) {
      const selfActive = !activePeer;
      const selfVolPct = Math.round((selfDev.muted ? 0 : selfDev.volume) * 100);
      const selfSub = selfDev.track_title
        ? (selfDev.track_artist ? `${selfDev.track_title} · ${selfDev.track_artist}` : selfDev.track_title)
        : tr("connect_ready", "Ready");
      const selfIcon = selfDev.device_type === "tv" ? CONNECT_TV_SVG : CONNECT_DESKTOP_SVG;

      let html = `
        <div class="connect-device-pill${selfActive ? " active" : ""}${selfDev.is_playing ? " peer-playing" : ""}" role="button" tabindex="0" data-connect-device="__self__" data-connect-self="1" data-vol="${selfVolPct}">
          ${selfActive ? `<div class="connect-pill-vol-fill" style="--vol-pct:${selfVolPct}%"></div>` : ""}
          <div class="connect-pill-icon" aria-hidden="true">${selfIcon}</div>
          <div class="connect-pill-body">
            <div class="connect-pill-name-row">
              <span class="connect-pill-name">${esc(tr("connect_this_device", "This Device"))}</span>
            </div>
            <div class="connect-pill-sub">${esc(selfSub)}</div>
          </div>
          <div class="connect-pill-right">
            ${selfActive ? `<span class="connect-vol-pct">${selfVolPct}%</span><span class="connect-check" aria-hidden="true">${CONNECT_CHECK_SVG}</span>` : ""}
          </div>
        </div>`;

      for (const peer of peers) {
        const isActive = Boolean(activePeer && activePeer.device_id === peer.device_id);
        const volPct = Math.round((peer.muted ? 0 : peer.volume) * 100);
        const icon = peer.device_type === "tv" ? CONNECT_TV_SVG : CONNECT_DESKTOP_SVG;
        const sub = peer.track_title
          ? (peer.track_artist ? `${peer.track_title} · ${peer.track_artist}` : peer.track_title)
          : tr("connect_ready", "Ready");
        const routeBadge = peer.via_lan
          ? '<span class="connect-route-badge">LAN</span>'
          : peer.via_cloud
            ? '<span class="connect-route-badge cloud">Cloud</span>'
            : "";
        const canTransferHere = Boolean(
          !isActive &&
            ((selfDev.is_playing && !activeConnectTargetId) ||
              (!peer.is_playing && selfDev.track_title && !activeConnectTargetId) ||
              (activePeer &&
                activePeer.device_id !== peer.device_id &&
                (activePeer.is_playing || activePeer.track_title)))
        );
        const rightHtml = `
          ${peer.is_playing ? `<button type="button" class="connect-pull-btn" data-connect-pull="${esc(peer.device_id)}" title="${esc(tr("connect_move_here", "Move here"))}">${CONNECT_PULL_SVG}<span>${esc(tr("connect_move_here", "Move here"))}</span></button>` : ""}
          ${!peer.is_playing && canTransferHere ? `<span class="connect-transfer-tag">${esc(tr("connect_transfer", "Transfer"))}</span>` : ""}
          ${isActive ? `<span class="connect-vol-pct">${volPct}%</span><span class="connect-check" aria-hidden="true">${CONNECT_CHECK_SVG}</span>` : ""}
        `;
        html += `
          <div class="connect-device-pill${isActive ? " active" : ""}${peer.is_playing ? " peer-playing" : ""}" role="button" tabindex="0" data-connect-device="${esc(peer.device_id)}" data-connect-playing="${peer.is_playing ? "1" : "0"}" data-vol="${volPct}">
            ${isActive ? `<div class="connect-pill-vol-fill" style="--vol-pct:${volPct}%"></div>` : ""}
            <div class="connect-pill-icon" aria-hidden="true">${icon}</div>
            <div class="connect-pill-body">
              <div class="connect-pill-name-row">
                <span class="connect-pill-name">${esc(peer.device_name)}</span>
                ${routeBadge}
              </div>
              <div class="connect-pill-sub">${esc(sub)}</div>
            </div>
            <div class="connect-pill-right">${rightHtml}</div>
          </div>`;
      }
      listEl.innerHTML = html;
    }

    const footEl = $("connect-sheet-foot");
    if (footEl) {
      if (activePeer) {
        const peerLabel = activePeer.device_name || "remote device";
        footEl.innerHTML = `<button type="button" id="connect-btn-detach" class="connect-detach-btn">${esc(
          tr("connect_play_independently_keep", `Play independently here (keep ${peerLabel} playing)`, { name: peerLabel })
        )}</button>`;
      } else if (!snap.signed_in) {
        footEl.innerHTML = `<div class="connect-foot-hint">${esc(tr("connect_sign_in_hint", "Sign in with Google to connect your devices."))}</div>`;
      } else if (!peers.length) {
        footEl.innerHTML = `<div class="connect-foot-hint">${esc(tr("connect_empty_hint", "Open YouTube Music on your TV or another PC signed into the same Google account."))}</div>`;
      } else {
        footEl.innerHTML = "";
      }
    }
  };

  const applyConnectSnapshot = (snap) => {
    if (!snap) return;
    const prevTarget = activeConnectTargetId;
    state.connect = snap;
    const peers = Array.isArray(snap.peers) ? snap.peers : [];
    const nextTarget = snap.active_target_device_id || null;
    if (nextTarget && peers.some((p) => p.device_id === nextTarget)) {
      activeConnectTargetId = nextTarget;
    } else {
      activeConnectTargetId = null;
      if (prevTarget && !nextTarget) {
        showToast(tr("connect_detached", "Switched control back to This Device"));
      }
    }
    renderConnectRelayPills(snap.relay_status);
    renderConnectTriggers();
    renderConnectPopover();
  };

  const toggleConnectPopover = async (ev) => {
    if (ev) ev.stopPropagation();
    const pop = $("connect-popover");
    if (!pop) return;
    const wasOpen = pop.classList.contains("open");
    closePopovers();
    if (!wasOpen) {
      pop.classList.add("open");
      pop.setAttribute("aria-hidden", "false");
      const pbBtn = $("pb-connect-btn");
      if (pbBtn) {
        pbBtn.classList.add("open");
        pbBtn.setAttribute("aria-expanded", "true");
      }
      if (isAndroidTv) document.body.classList.add("tv-modal-open");
      renderConnectPopover();
      try {
        const fresh = await rawInvoke("connect_refresh_devices");
        applyConnectSnapshot(fresh);
      } catch {}
    }
  };

  ["pb-connect-btn", "cin-connect-btn", "tv-cin-connect"].forEach((id) => {
    const el = $(id);
    if (el) el.addEventListener("click", toggleConnectPopover);
  });

  if ($("connect-btn-refresh")) {
    $("connect-btn-refresh").addEventListener("click", async (e) => {
      e.stopPropagation();
      try {
        const fresh = await rawInvoke("connect_refresh_devices");
        applyConnectSnapshot(fresh);
      } catch {}
    });
  }

  const sendPillVolume = (deviceId, isSelf, vol, force = false) => {
    const clamped = Math.max(0, Math.min(1, Math.round(vol * 100) / 100));
    const now = performance.now();
    if (!force && now - connectVolDrag.lastSentAt < 65) return;
    connectVolDrag.lastSentAt = now;
    if (isSelf) {
      rawInvoke("set_volume", { volume: clamped }).catch(() => {});
    } else if (deviceId) {
      rawInvoke("connect_remote_control", {
        deviceId,
        action: "volume",
        volume: clamped,
      }).catch(() => {});
    }
  };

  const updatePillVolumeVisual = (pill, frac) => {
    const pct = Math.max(0, Math.min(100, Math.round(frac * 100)));
    const fill = pill.querySelector(".connect-pill-vol-fill");
    if (fill) fill.style.setProperty("--vol-pct", `${pct}%`);
    const lbl = pill.querySelector(".connect-vol-pct");
    if (lbl) lbl.textContent = `${pct}%`;
    pill.dataset.vol = String(pct);
    return pct / 100;
  };

  window.__ytmConnectStepVolume = (pillEl, deltaFrac) => {
    if (!pillEl || !pillEl.classList.contains("active")) return;
    const isSelf = pillEl.dataset.connectSelf === "1";
    const devId = pillEl.dataset.connectDevice;
    const cur = (Number(pillEl.dataset.vol) || 0) / 100;
    const next = Math.max(0, Math.min(1, cur + deltaFrac));
    const clamped = updatePillVolumeVisual(pillEl, next);
    sendPillVolume(devId, isSelf, clamped, true);
  };

  if ($("connect-popover")) {
    const cPop = $("connect-popover");
    cPop.addEventListener("pointerdown", (e) => {
      if (e.target.closest("button")) return;
      const pill = e.target.closest(".connect-device-pill.active");
      if (!pill) return;
      connectVolDrag = {
        active: true,
        moved: false,
        deviceId: pill.dataset.connectDevice,
        isSelf: pill.dataset.connectSelf === "1",
        pillEl: pill,
        startX: e.clientX,
        lastSentAt: 0,
      };
      pill.classList.add("is-dragging");
      try { pill.setPointerCapture(e.pointerId); } catch {}
    });

    cPop.addEventListener("pointermove", (e) => {
      if (!connectVolDrag.active || !connectVolDrag.pillEl) return;
      if (!connectVolDrag.moved && Math.abs(e.clientX - connectVolDrag.startX) < 6) return;
      connectVolDrag.moved = true;
      const rect = connectVolDrag.pillEl.getBoundingClientRect();
      const frac = Math.max(0, Math.min(1, (e.clientX - rect.left) / Math.max(1, rect.width)));
      const vol = updatePillVolumeVisual(connectVolDrag.pillEl, frac);
      sendPillVolume(connectVolDrag.deviceId, connectVolDrag.isSelf, vol, false);
    });

    const endConnectVolDrag = (e) => {
      if (!connectVolDrag.active) return;
      const { moved, deviceId, isSelf, pillEl } = connectVolDrag;
      connectVolDrag.active = false;
      if (pillEl) {
        pillEl.classList.remove("is-dragging");
        if (moved && e && typeof e.clientX === "number") {
          const rect = pillEl.getBoundingClientRect();
          const frac = Math.max(0, Math.min(1, (e.clientX - rect.left) / Math.max(1, rect.width)));
          const vol = updatePillVolumeVisual(pillEl, frac);
          sendPillVolume(deviceId, isSelf, vol, true);
        }
      }
      setTimeout(() => { connectVolDrag.moved = false; }, 40);
    };
    cPop.addEventListener("pointerup", endConnectVolDrag);
    cPop.addEventListener("pointercancel", endConnectVolDrag);

    cPop.addEventListener(
      "wheel",
      (e) => {
        const pill = e.target.closest(".connect-device-pill.active");
        if (!pill) return;
        e.preventDefault();
        const delta = e.deltaY < 0 ? 0.05 : -0.05;
        window.__ytmConnectStepVolume(pill, delta);
      },
      { passive: false }
    );

    let connectTransferBusy = false;
    const refreshConnectAfterSwitch = async () => {
      try {
        const fresh = await rawInvoke("get_connect_devices");
        applyConnectSnapshot(fresh);
      } catch {}
      setTimeout(async () => {
        try {
          const fresh2 = await rawInvoke("get_connect_devices");
          applyConnectSnapshot(fresh2);
        } catch {}
      }, 500);
    };

    cPop.addEventListener("click", async (e) => {
      e.stopPropagation();
      if (connectVolDrag.moved) return;

      const detachBtn = e.target.closest("#connect-btn-detach");
      if (detachBtn) {
        if (connectTransferBusy) return;
        try {
          const snap = await rawInvoke("connect_set_control_target", { deviceId: null });
          applyConnectSnapshot(snap);
          showToast(tr("connect_detached", "Playing independently on This Device"));
        } catch {}
        return;
      }

      const pullBtn = e.target.closest("[data-connect-pull]");
      if (pullBtn) {
        if (connectTransferBusy) return;
        const peerId = pullBtn.dataset.connectPull;
        connectTransferBusy = true;
        pullBtn.disabled = true;
        try {
          await rawInvoke("connect_transfer_playback", {
            sourceDeviceId: peerId,
            targetDeviceId: null,
          });
          showToast(tr("connect_pulled_here", "Moved playback to This Device"));
          await refreshConnectAfterSwitch();
        } catch (err) {
          showToast(`Connect transfer failed: ${err}`);
        } finally {
          pullBtn.disabled = false;
          connectTransferBusy = false;
        }
        return;
      }

      const pill = e.target.closest(".connect-device-pill");
      if (!pill) return;
      if (connectTransferBusy) return;

      const devId = pill.dataset.connectDevice;
      const selfDev = buildEffectiveSelfDevice();
      const peers = (state.connect && state.connect.peers) || [];

      // ── Clicking `This Device` (`__self__`) pill: symmetrically pull active remote playback here! ──
      if (devId === "__self__") {
        let sourcePeerId = null;
        if (activeConnectTargetId) {
          sourcePeerId = activeConnectTargetId;
        } else if (!selfDev.is_playing) {
          const playingPeer = peers.find((p) => p.is_playing);
          const loadedPeer = playingPeer || peers.find((p) => Boolean(p.track_title));
          if (loadedPeer) sourcePeerId = loadedPeer.device_id;
        }

        if (sourcePeerId && (activeConnectTargetId !== null || !selfDev.is_playing)) {
          const srcPeerObj = peers.find((p) => p.device_id === sourcePeerId);
          const srcHasPlayback = Boolean(srcPeerObj && (srcPeerObj.is_playing || srcPeerObj.track_title));
          connectTransferBusy = true;
          try {
            if (srcHasPlayback) {
              await rawInvoke("connect_transfer_playback", {
                sourceDeviceId: sourcePeerId,
                targetDeviceId: null,
              });
              showToast(tr("connect_pulled_here", "Moved playback to This Device"));
              await refreshConnectAfterSwitch();
            } else {
              const snap = await rawInvoke("connect_set_control_target", { deviceId: null });
              applyConnectSnapshot(snap);
              showToast(tr("connect_detached", "Switched control back to This Device"));
            }
          } catch (err) {
            // If source peer had no active queue, cleanly detach control back to This Device.
            if (activeConnectTargetId) {
              try {
                const snap = await rawInvoke("connect_set_control_target", { deviceId: null });
                applyConnectSnapshot(snap);
              } catch {}
            }
            showToast(`Connect transfer failed: ${err}`);
          } finally {
            connectTransferBusy = false;
          }
        }
        return;
      }

      // ── Clicking a `Peer` pill (`devId`): symmetric 1-click handoff or remote control ──
      if (devId === activeConnectTargetId) {
        return; // Already active target; drag/wheel adjusts volume
      }

      const peerPlaying = pill.dataset.connectPlaying === "1";
      const peerObj = peers.find((p) => p.device_id === devId);
      const peerName = (peerObj && peerObj.device_name) || "Device";
      const activeSrcObj = activeConnectTargetId
        ? peers.find((p) => p.device_id === activeConnectTargetId)
        : null;
      const activeSrcHasPlayback = Boolean(
        activeSrcObj && (activeSrcObj.is_playing || activeSrcObj.track_title)
      );

      const selfIsLoading = Boolean(state.player && state.player.loading_track);
      connectTransferBusy = true;
      try {
        if ((selfDev.is_playing || selfIsLoading) && !activeConnectTargetId) {
          // This Device is playing -> immediately transfer This Device -> devId (pauses This Device!)
          await rawInvoke("connect_transfer_playback", {
            sourceDeviceId: null,
            targetDeviceId: devId,
          });
          showToast(tr("connect_transferred_to", `Playing on ${peerName}`, { name: peerName }));
          await refreshConnectAfterSwitch();
        } else if (activeConnectTargetId && activeConnectTargetId !== devId && activeSrcHasPlayback) {
          // Controlling another active peer -> transfer srcPeer -> devId (pauses srcPeer!)
          await rawInvoke("connect_transfer_playback", {
            sourceDeviceId: activeConnectTargetId,
            targetDeviceId: devId,
          });
          showToast(tr("connect_transferred_to", `Playing on ${peerName}`, { name: peerName }));
          await refreshConnectAfterSwitch();
        } else if (!activeConnectTargetId && selfDev.track_title && !peerPlaying) {
          // This Device has a paused loaded track and peer is idle -> transfer This Device -> devId
          await rawInvoke("connect_transfer_playback", {
            sourceDeviceId: null,
            targetDeviceId: devId,
          });
          showToast(tr("connect_transferred_to", `Playing on ${peerName}`, { name: peerName }));
          await refreshConnectAfterSwitch();
        } else {
          // Peer is playing while This Device is idle (or both idle) -> select Remote Control for devId
          const snap = await rawInvoke("connect_set_control_target", { deviceId: devId });
          applyConnectSnapshot(snap);
          showToast(tr("connect_controlling", `Controlling ${peerName}`, { name: peerName }));
        }
      } catch (err) {
        showToast(`Connect failed: ${err}`);
      } finally {
        connectTransferBusy = false;
      }
    });
  }

  if ($("btn-save-connect-settings")) {
    $("btn-save-connect-settings").addEventListener("click", async () => {
      const deviceName = ($("opt-connect-device-name") && $("opt-connect-device-name").value) || "";
      const relayUrl = ($("opt-connect-relay-url") && $("opt-connect-relay-url").value) || "";
      try {
        const updated = await rawInvoke("set_connect_settings", { deviceName, relayUrl });
        if (updated) {
          applyConnectSettingsUi(updated.connect_device_name, updated.connect_relay_url);
        }
        showToast(tr("connect_saved_toast", "Connect settings saved"));
        setTimeout(async () => {
          try {
            const snap = await rawInvoke("get_connect_devices");
            applyConnectSnapshot(snap);
          } catch {}
        }, 350);
      } catch (err) {
        showToast(`Invalid Connect settings: ${err}`);
      }
    });
  }

  listen("connect-devices-changed", (e) => applyConnectSnapshot(e.payload));
  listen("settings-updated", (e) => {
    const s = e && e.payload;
    if (s) applyConnectSettingsUi(s.connect_device_name || "", s.connect_relay_url || "");
  });

  // Last.fm + ListenBrainz Scrobbling (DPAPI Encrypted + Offline Retry Queue)
  const renderScrobbleStatus = (st) => {
    if (!st) return;
    const pill = $("scrob-status-pill");
    const activeCount = (st.listenbrainz_enabled && st.listenbrainz_configured ? 1 : 0) +
      (st.lastfm_enabled && st.lastfm_configured ? 1 : 0);
    if (pill) {
      pill.textContent = activeCount > 0 ? (activeCount === 2 ? "LB + LFM" : st.listenbrainz_enabled && st.listenbrainz_configured ? "LB On" : "LFM On") : "Off";
      pill.classList.toggle("connected", activeCount > 0);
    }
    const lbChk = $("scrob-lb-on");
    if (lbChk) lbChk.checked = Boolean(st.listenbrainz_enabled);
    const lfmChk = $("scrob-lfm-on");
    if (lfmChk) lfmChk.checked = Boolean(st.lastfm_enabled);
    const hint = $("scrob-queue-hint");
    if (hint) {
      const q = Number(st.queued_count) || 0;
      hint.textContent = q > 0
        ? `${q} offline scrobble${q === 1 ? "" : "s"} queued for automatic retry.`
        : "Encrypted locally with OS protection.";
    }
  };
  const refreshScrobbleStatus = async () => {
    try {
      const st = await invoke("get_scrobble_status");
      renderScrobbleStatus(st);
    } catch {}
  };
  if ($("scrobble-details")) {
    $("scrobble-details").addEventListener("toggle", (e) => {
      if (e.target.open) refreshScrobbleStatus();
    });
  }
  if ($("btn-scrob-save")) {
    $("btn-scrob-save").addEventListener("click", async () => {
      const payload = {
        listenbrainz_enabled: Boolean($("scrob-lb-on") && $("scrob-lb-on").checked),
        listenbrainz_token: ($("scrob-lb-token") && $("scrob-lb-token").value.trim()) || "",
        lastfm_enabled: Boolean($("scrob-lfm-on") && $("scrob-lfm-on").checked),
        lastfm_api_key: ($("scrob-lfm-key") && $("scrob-lfm-key").value.trim()) || "",
        lastfm_api_secret: ($("scrob-lfm-secret") && $("scrob-lfm-secret").value.trim()) || "",
        lastfm_session_key: ($("scrob-lfm-sk") && $("scrob-lfm-sk").value.trim()) || "",
      };
      try {
        const st = await invoke("save_scrobble_settings", { settings: payload });
        renderScrobbleStatus(st);
        ["scrob-lb-token", "scrob-lfm-secret", "scrob-lfm-sk"].forEach((id) => {
          const el = $(id);
          if (el) el.value = "";
        });
        showToast("Scrobble settings saved securely");
      } catch (err) {
        showToast(`Failed saving scrobble settings: ${err}`);
      }
    });
  }
  if ($("btn-scrob-test-lb")) {
    $("btn-scrob-test-lb").addEventListener("click", async () => {
      try {
        const msg = await invoke("test_scrobble_connection", { target: "listenbrainz" });
        showToast(msg || "ListenBrainz connected");
      } catch (err) {
        showToast(`ListenBrainz test failed: ${err}`);
      }
    });
  }
  if ($("btn-scrob-test-lfm")) {
    $("btn-scrob-test-lfm").addEventListener("click", async () => {
      try {
        const msg = await invoke("test_scrobble_connection", { target: "lastfm" });
        showToast(msg || "Last.fm connected");
      } catch (err) {
        showToast(`Last.fm test failed: ${err}`);
      }
    });
  }

  // Optional MIDI Controller + 1-Click MIDI Learn
  const renderMidiStatus = (st) => {
    if (!st) return;
    const pill = $("midi-status-pill");
    if (pill) {
      pill.textContent = st.connected_port ? "Connected" : "Off";
      pill.classList.toggle("connected", Boolean(st.connected_port));
    }
    const sel = $("midi-port-select");
    if (sel) {
      const ports = Array.isArray(st.ports) ? st.ports : [];
      if (!ports.length) {
        sel.innerHTML = `<option value="">No MIDI devices detected</option>`;
      } else {
        sel.innerHTML = ports
          .map((p) => `<option value="${esc(p)}"${p === st.connected_port ? " selected" : ""}>${esc(p)}</option>`)
          .join("");
      }
    }
    const bindings = Array.isArray(st.bindings) ? st.bindings : [];
    const bindMap = new Map(bindings.map((b) => [b.action, b]));
    document.querySelectorAll("#midi-learn-group [data-midi-act]").forEach((btn) => {
      const act = btn.dataset.midiAct;
      const isLearning = st.learning_action === act;
      btn.classList.toggle("learning", isLearning);
      const b = bindMap.get(act);
      btn.title = b
        ? `Mapped (${b.status_mask === 0xb0 ? "CC" : "Note"} #${b.data1}) — Click to remap`
        : "Click to MIDI Learn";
    });
    const hint = $("midi-hint");
    if (hint) {
      if (st.learning_action) {
        hint.textContent = `Listening for MIDI pad/knob to bind "${st.learning_action}"...`;
      } else if (st.connected_port) {
        hint.textContent = `Connected: ${st.connected_port} (${bindings.length} mapping${bindings.length === 1 ? "" : "s"}).`;
      } else {
        hint.textContent = "Connect a MIDI device, click an action, then press a pad or turn a knob.";
      }
    }
  };
  const refreshMidiStatus = async () => {
    try {
      const st = await invoke("get_midi_status");
      renderMidiStatus(st);
    } catch {}
  };
  if ($("midi-details")) {
    $("midi-details").addEventListener("toggle", (e) => {
      if (e.target.open) refreshMidiStatus();
    });
  }
  if ($("btn-midi-scan")) $("btn-midi-scan").addEventListener("click", refreshMidiStatus);
  if ($("btn-midi-connect")) {
    $("btn-midi-connect").addEventListener("click", async () => {
      const portName = ($("midi-port-select") && $("midi-port-select").value) || "";
      if (!portName) {
        showToast("No MIDI port selected");
        return;
      }
      try {
        const st = await invoke("connect_midi_port", { portName });
        renderMidiStatus(st);
        showToast(`Connected MIDI: ${portName}`);
      } catch (err) {
        showToast(`MIDI connect failed: ${err}`);
      }
    });
  }
  if ($("btn-midi-disconnect")) {
    $("btn-midi-disconnect").addEventListener("click", async () => {
      try {
        const st = await invoke("disconnect_midi");
        renderMidiStatus(st);
        showToast("MIDI disconnected");
      } catch {}
    });
  }
  if ($("midi-learn-group")) {
    $("midi-learn-group").addEventListener("click", async (e) => {
      const btn = e.target.closest("[data-midi-act]");
      if (!btn) return;
      try {
        const st = await invoke("start_midi_learn", { action: btn.dataset.midiAct });
        renderMidiStatus(st);
      } catch {}
    });
  }
  listen("midi-learned", (e) => {
    const b = e.payload;
    refreshMidiStatus();
    if (b && b.action) showToast(`MIDI mapped "${b.action}" (#${b.data1})`);
  });
  listen("midi-like-toggle", () => {
    const t = state.player && state.player.current_track;
    if (!t) return;
    invoke("toggle_like", { trackId: t.id, liked: !t.is_liked }).catch(() => {});
  });

  // Lightweight Listen Together WebSocket Room Sync (0% Idle Overhead When Disconnected)
  const roomState = {
    ws: null,
    role: null, // "host" | "guest" | null
    code: "",
    clientId: `c${Math.random().toString(36).slice(2, 8)}`,
    peers: new Set(),
    hbTimer: 0,
    lastSentKey: "",
    lastRemoteTrackId: "",
    transport: "ws",
  };
  const DEFAULT_ROOM_RELAY = "wss://ntfy.sh";
  const isNtfyRelay = (url) => /^wss?:\/\/(?:www\.)?ntfy\.sh\/?$/i.test(String(url || "").trim());
  const roomTopic = (code) => `ytm_rust_room_${String(code || "").replace(/[^A-Za-z0-9_-]/g, "")}`;
  // Cross-device pub/sub: ntfy.sh WebSocket subscribe + HTTPS POST publish (or raw custom ws relay).
  const roomTransportSend = (payload) => {
    if (roomState.transport === "ntfy") {
      fetch(`https://ntfy.sh/${roomTopic(roomState.code)}`, { method: "POST", body: payload }).catch(() => {});
    } else if (roomState.ws && roomState.ws.readyState === WebSocket.OPEN) {
      roomState.ws.send(payload);
    }
  };

  window.__ytmIsRoomGuestLocked = () => Boolean(roomState.ws && roomState.role === "guest");

  const updateRoomUi = (statusMsg = null) => {
    const connected = Boolean(roomState.ws && roomState.ws.readyState === WebSocket.OPEN);
    const guestLocked = Boolean(roomState.ws && roomState.role === "guest");
    document.body.classList.toggle("room-guest-locked", guestLocked);
    const guestPill = $("pb-room-guest-pill");
    if (guestPill) {
      guestPill.classList.toggle("hidden", !guestLocked);
    }
    const btn = $("btn-room");
    if (btn) btn.classList.toggle("connected", connected);
    const badge = $("room-badge");
    if (badge) {
      const count = Math.max(1, roomState.peers.size + 1);
      badge.textContent = String(count);
      badge.classList.toggle("hidden", !connected);
    }
    const box = $("room-status-box");
    if (box) {
      box.classList.toggle("connected", connected);
      box.textContent =
        statusMsg ||
        (connected
          ? tr(roomState.role === "host" ? "room_hosting" : "room_joined", "Room {code} ({n} listening)", {
              code: roomState.code,
              n: Math.max(1, roomState.peers.size + 1),
            })
          : tr("room_not_connected", "Not connected"));
    }
    const leaveBtn = $("btn-room-leave");
    if (leaveBtn) leaveBtn.classList.toggle("hidden", !roomState.ws);
  };

  const leaveRoom = (quiet = false) => {
    if (roomState.hbTimer) {
      clearInterval(roomState.hbTimer);
      roomState.hbTimer = 0;
    }
    if (roomState.ws) {
      try {
        roomState.ws.onclose = null;
        roomState.ws.close();
      } catch {}
      roomState.ws = null;
    }
    roomState.role = null;
    roomState.peers.clear();
    roomState.lastSentKey = "";
    roomState.lastRemoteTrackId = "";
    updateRoomUi(tr("room_not_connected", "Not connected"));
    if (!quiet) showToast(tr("room_left", "Left Listen Together room"));
  };

  const sendRoomSync = (snap, force = false) => {
    if (!roomState.ws || roomState.ws.readyState !== WebSocket.OPEN || roomState.role !== "host") return;
    const s = snap || state.player;
    if (!s || !s.current_track) return;
    const key = `${s.current_track.id}:${s.is_playing ? 1 : 0}:${Math.round((s.position_secs || 0) / 2)}`;
    if (!force && key === roomState.lastSentKey) return;
    roomState.lastSentKey = key;
    try {
      roomTransportSend(
        JSON.stringify({
          type: "ytm_room_sync",
          room: roomState.code,
          sender: roomState.clientId,
          track: s.current_track,
          pos: Number(s.position_secs) || 0,
          playing: Boolean(s.is_playing),
          ts: Date.now(),
        })
      );
    } catch {}
  };

  const connectRoom = (role) => {
    leaveRoom(true);
    const relayInput = $("room-relay-url");
    const codeInput = $("room-code-input");
    const relayUrl = ((relayInput && relayInput.value.trim()) || DEFAULT_ROOM_RELAY).trim();
    if (!/^wss?:\/\//i.test(relayUrl)) {
      showToast("Relay URL must start with ws:// or wss://");
      return;
    }
    let code = ((codeInput && codeInput.value.trim()) || "").toUpperCase();
    if (role === "host" && !code) {
      code = `YTM-${Math.floor(1000 + Math.random() * 9000)}`;
      if (codeInput) codeInput.value = code;
    }
    if (!code) {
      showToast("Enter a room code to join");
      return;
    }
    roomState.role = role;
    roomState.code = code;
    updateRoomUi(tr("room_connecting", "Connecting to {code}...", { code }));
    try {
      const useNtfy = isNtfyRelay(relayUrl);
      roomState.transport = useNtfy ? "ntfy" : "ws";
      const ws = new WebSocket(useNtfy ? `wss://ntfy.sh/${roomTopic(code)}/ws` : relayUrl);
      roomState.ws = ws;
      ws.onopen = () => {
        updateRoomUi();
        try {
          roomTransportSend(JSON.stringify({ type: "ytm_room_hello", room: code, sender: roomState.clientId, role }));
        } catch {}
        if (role === "host") {
          sendRoomSync(state.player, true);
          roomState.hbTimer = setInterval(() => {
            if (state.player && state.player.is_playing) sendRoomSync(state.player, true);
          }, useNtfy ? 6000 : 4000);
        }
        showToast(role === "host" ? `Hosting room ${code}` : `Joined room ${code}`);
      };
      ws.onmessage = (ev) => {
        try {
          let msg = JSON.parse(String(ev.data || ""));
          if (useNtfy) {
            if (!msg || msg.event !== "message" || typeof msg.message !== "string") return;
            msg = JSON.parse(msg.message);
          }
          if (!msg || msg.room !== roomState.code || msg.sender === roomState.clientId) return;
          if (msg.sender) {
            roomState.peers.add(msg.sender);
            updateRoomUi();
          }
          if (msg.type === "ytm_room_hello" && roomState.role === "host") {
            sendRoomSync(state.player, true);
            return;
          }
          if (msg.type === "ytm_room_sync" && roomState.role === "guest" && msg.track && msg.track.id) {
            const cur = state.player && state.player.current_track;
            const latencySecs = Math.max(0, Math.min(3, (Date.now() - (Number(msg.ts) || Date.now())) / 1000));
            const targetPos = (Number(msg.pos) || 0) + (msg.playing ? latencySecs : 0);
            if (!cur || cur.id !== msg.track.id) {
              if (roomState.lastRemoteTrackId !== msg.track.id) {
                roomState.lastRemoteTrackId = msg.track.id;
                invoke("play_queue", { tracks: [msg.track], startIndex: 0 }).catch(() => {});
                if (targetPos > 2) {
                  setTimeout(() => invoke("seek_to", { positionSecs: targetPos }).catch(() => {}), 850);
                }
              }
            } else {
              const drift = Math.abs((Number(state.player.position_secs) || 0) - targetPos);
              if (drift > 1.5) {
                invoke("seek_to", { positionSecs: targetPos }).catch(() => {});
              }
              if (Boolean(state.player.is_playing) !== Boolean(msg.playing)) {
                invoke("toggle_play_pause").catch(() => {});
              }
            }
          }
        } catch {}
      };
      ws.onerror = () => updateRoomUi(tr("room_error", "Connection error - check relay URL"));
      ws.onclose = () => {
        if (roomState.ws === ws) leaveRoom(true);
      };
    } catch (err) {
      leaveRoom(true);
      showToast(`Room connection failed: ${err}`);
    }
  };

  window.__ytmRoomNotifyState = (snap) => {
    if (roomState.role === "host") sendRoomSync(snap, false);
  };

  if ($("btn-room")) {
    $("btn-room").addEventListener("click", () => {
      closePopovers();
      closeModals();
      const relay = $("room-relay-url");
      if (relay && !relay.value) relay.value = DEFAULT_ROOM_RELAY;
      updateRoomUi();
      $("room-modal").classList.remove("hidden");
      $("modal-backdrop").classList.add("open");
      $("modal-backdrop").setAttribute("aria-hidden", "false");
    });
  }
  if ($("btn-room-host")) $("btn-room-host").addEventListener("click", () => connectRoom("host"));
  if ($("btn-room-join")) $("btn-room-join").addEventListener("click", () => connectRoom("guest"));
  if ($("btn-room-leave")) $("btn-room-leave").addEventListener("click", () => leaveRoom(false));
  if ($("btn-room-copy")) {
    $("btn-room-copy").addEventListener("click", async () => {
      const code = ($("room-code-input") && $("room-code-input").value.trim()) || roomState.code;
      if (!code) {
        showToast("Host or enter a room code first");
        return;
      }
      try {
        await navigator.clipboard.writeText(code);
        showToast(`Copied room code ${code}`);
      } catch {
        showToast(`Room code: ${code}`);
      }
    });
  }

  (async () => {
    const [settings, authStatus, snap, isMax, isFs, sleepSt, discordSt, appVer, connectSnap] = isAndroidTv
      ? await Promise.all([
          invoke("get_settings").catch(() => null),
          invoke("get_auth_status").catch(() => ({ signed_in: false, saved_accounts: [] })),
          invoke("get_player_snapshot").catch(() => null),
          Promise.resolve(false),
          Promise.resolve(false),
          Promise.resolve({ mode: "off", remaining_secs: 0 }),
          Promise.resolve("Off"),
          invoke("get_app_version").catch(() => "1.0.0"),
          Promise.resolve(null),
        ])
      : await Promise.all([
          invoke("get_settings").catch(() => null),
          invoke("get_auth_status").catch(() => ({ signed_in: false, saved_accounts: [] })),
          invoke("get_player_snapshot").catch(() => null),
          invoke("get_window_maximized").catch(() => false),
          invoke("get_window_fullscreen").catch(() => false),
          invoke("get_sleep_timer").catch(() => ({ mode: "off", remaining_secs: 0 })),
          invoke("get_discord_status").catch(() => "Off"),
          invoke("get_app_version").catch(() => "1.0.0"),
          rawInvoke("get_connect_devices").catch(() => null),
        ]);
    const vTag = $("app-version-tag");
    if (vTag && appVer) vTag.textContent = `v${appVer}`;
    state.settings = settings;
    if (settings) {
      applyUiLangUi(settings.ui_lang || "en");
      applyTransitionUi(settings.transition);
      applyThemePresetUi(settings.theme_preset || "winter_frost");
      applyWinterUi(settings.winter_vibe !== false);
      applyAnimatedBgUi(settings.animated_bg !== false);
      applyOledBlackUi(Boolean(settings.oled_black));
      applyPreferAudioUi(settings.prefer_audio_version !== false);
      applyDjVibeUi(settings.dj_set_vibe || "smooth");
      applyDjSetUi(Boolean(settings.dj_set_mode));
      applyHiddenHomeSectionsUi(settings.hidden_home_sections || []);
      applyMiniAppearanceUi(settings.mini_mode || "card", settings.mini_opacity ?? 0.96);
      applyUpdateChannelUi(settings.update_channel || "stable");
      applyProxyUrlUi(settings.proxy_url || "");
      applyConnectSettingsUi(settings.connect_device_name || "", settings.connect_relay_url || "");
      applyPlaybackRateUi(typeof settings.playback_rate === "number" ? settings.playback_rate : 1.0);
      applyLoudnessNormUi(
        Boolean(settings.loudness_normalization),
        snap ? snap.norm_gain_db : null
      );
      applyAudioPrefsUi(settings);
      applyUiScaleUi(typeof settings.ui_scale === "number" ? settings.ui_scale : 1.0);
      applyCompactTableUi(Boolean(settings.compact_table), false);
      state.karaokeSweep = settings.karaoke_sweep !== false;
      applyLyricsOffsetMsUi(Number(settings.lyrics_offset_ms) || 0);
      $("opt-close-to-tray").checked = Boolean(settings.close_to_tray);
      $("btn-win-close").title = settings.close_to_tray ? "Minimize to System Tray" : "Close";
      $("opt-discord-rpc").checked = settings.discord_rpc !== false;
    } else {
      applyUiLangUi("en");
      applyThemePresetUi("winter_frost");
      applyWinterUi(true);
      applyAnimatedBgUi(true);
      applyOledBlackUi(false);
      applyPreferAudioUi(true);
      applyDjVibeUi("smooth");
      applyDjSetUi(false);
      applyHiddenHomeSectionsUi([]);
      applyMiniAppearanceUi("card", 0.96);
      applyUpdateChannelUi("stable");
      applyProxyUrlUi("");
      applyConnectSettingsUi("", "");
      applyPlaybackRateUi(1.0);
      applyLoudnessNormUi(false, null);
      applyUiScaleUi(1.0);
      applyCompactTableUi(false, false);
      $("opt-discord-rpc").checked = true;
    }
    loadCustomTheme(false);
    state.auth = authStatus;
    renderAuth();
    setMaxIcon(Boolean(isMax));
    if (isFs) applyCinemaModeUi(true);
    if (snap) applyPlayerState(snap);

    if (isAndroidTv) {
      navigate("home");
      dismissStartupSplash();
      // Stagger non-essential secondary boot IPC calls by 2.5s so initial TV Home render runs with 0 contention!
      setTimeout(() => {
        invoke("get_sleep_timer").then(applySleepTimerUi).catch(() => {});
        rawInvoke("get_connect_devices").then((cs) => { if (cs) applyConnectSnapshot(cs); }).catch(() => {});
        refreshCacheStats();
        if (state.auth.signed_in && !state.library) loadLibrary(false);
      }, 2500);
      setTimeout(() => runUpdateCheck(true), 5500);
    } else {
      applyDiscordStatusUi(discordSt);
      refreshCacheStats();
      applySleepTimerUi(sleepSt);
      if (connectSnap) applyConnectSnapshot(connectSnap);
      navigate("home");
      if (state.auth.signed_in) loadLibrary(false);
      dismissStartupSplash();
      setTimeout(() => runUpdateCheck(true), 4000);
    }
  })();
})();
