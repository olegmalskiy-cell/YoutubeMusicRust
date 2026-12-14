(() => {
  const tauri = window.__TAURI__;
  if (!tauri || !tauri.core) return;
  const { invoke } = tauri.core;
  const { listen } = tauri.event;

  const $ = (id) => document.getElementById(id);
  const isLinuxPlatform =
    typeof navigator !== "undefined" &&
    /linux/i.test(navigator.platform || navigator.userAgent || "") &&
    !/android/i.test(navigator.userAgent || "");
  if (isLinuxPlatform) {
    document.body.classList.add("platform-linux");
  }
  let snap = null;
  let scrubbing = false;
  let scrubFrac = 0;
  let lastActiveReqId = 0;
  let lastAmbientKey = "";
  let miniCurRgb = [36, 36, 46];
  let miniAmbientInitialized = false;
  let miniAmbientRaf = 0;
  let lastLinuxMiniWriteMs = 0;
  let volToastTimer = null;

  const writeMiniRgb = (r, g, b, forceLinux = false) => {
    const rr = Math.max(0, Math.min(255, Math.round(r)));
    const gg = Math.max(0, Math.min(255, Math.round(g)));
    const bb = Math.max(0, Math.min(255, Math.round(b)));
    const key = `${rr},${gg},${bb}`;
    if (key === lastAmbientKey) return;
    if (isLinuxPlatform && !forceLinux) {
      const now = performance.now();
      if (now - lastLinuxMiniWriteMs < 100) return;
      lastLinuxMiniWriteMs = now;
    }
    lastAmbientKey = key;
    document.documentElement.style.setProperty("--ar", rr);
    document.documentElement.style.setProperty("--ag", gg);
    document.documentElement.style.setProperty("--ab", bb);
  };

  const morphMiniAmbientRgb = (targetRgb) => {
    if (!Array.isArray(targetRgb) || targetRgb.length !== 3) return;
    const to = [
      Math.max(0, Math.min(255, Number(targetRgb[0]) || 0)),
      Math.max(0, Math.min(255, Number(targetRgb[1]) || 0)),
      Math.max(0, Math.min(255, Number(targetRgb[2]) || 0)),
    ];
    if (miniAmbientRaf) {
      cancelAnimationFrame(miniAmbientRaf);
      miniAmbientRaf = 0;
    }
    const isOled = document.body.classList.contains("oled-black");
    if (!miniAmbientInitialized || document.hidden || isOled) {
      miniAmbientInitialized = true;
      miniCurRgb = to;
      writeMiniRgb(to[0], to[1], to[2]);
      return;
    }
    const from = [miniCurRgb[0], miniCurRgb[1], miniCurRgb[2]];
    if (
      Math.abs(from[0] - to[0]) < 1 &&
      Math.abs(from[1] - to[1]) < 1 &&
      Math.abs(from[2] - to[2]) < 1
    ) {
      miniCurRgb = to;
      writeMiniRgb(to[0], to[1], to[2]);
      return;
    }
    const startedAt = performance.now();
    const durationMs = 600;
    const step = (now) => {
      if (document.hidden || document.body.classList.contains("oled-black")) {
        miniAmbientRaf = 0;
        miniCurRgb = to;
        writeMiniRgb(to[0], to[1], to[2]);
        return;
      }
      const p = Math.max(0, Math.min(1, (now - startedAt) / durationMs));
      const inv = 1 - p;
      const ease = 1 - inv * inv * inv; // Cubic ease-out
      const r = from[0] + (to[0] - from[0]) * ease;
      const g = from[1] + (to[1] - from[1]) * ease;
      const b = from[2] + (to[2] - from[2]) * ease;
      miniCurRgb = [r, g, b];
      writeMiniRgb(r, g, b, p >= 1);
      if (p < 1) {
        miniAmbientRaf = requestAnimationFrame(step);
      } else {
        miniAmbientRaf = 0;
        miniCurRgb = to;
      }
    };
    miniAmbientRaf = requestAnimationFrame(step);
  };

  // Toggleable Live Active Lyric Line, Always-on-Top Pin, Widget Mode & Pure OLED Black state
  let miniLyricsEnabled = true;
  let miniPinned = true;
  let miniMode = "card";
  let miniOpacity = 0.96;
  const tr = (key, fb) => (window.YtmI18n ? window.YtmI18n.t(key, fb) : fb);

  const applyMiniAppearance = (mode, opacity) => {
    const cleanMode = mode === "bar" || mode === "cover" ? mode : "card";
    miniMode = cleanMode;
    document.body.classList.remove("mini-mode-card", "mini-mode-bar", "mini-mode-cover");
    document.body.classList.add(`mini-mode-${cleanMode}`);
    if (typeof opacity === "number" && Number.isFinite(opacity)) {
      miniOpacity = Math.max(0.6, Math.min(1.0, opacity));
      document.documentElement.style.setProperty("--mini-opacity", miniOpacity.toFixed(2));
    }
    requestAnimationFrame(() => measureTitleOverflow());
  };

  const applyMiniAutomixZone = (plan, durSecs) => {
    const zone = $("m-automix-zone");
    if (!zone) return;
    const dur = Number(durSecs) || 0;
    if (!plan || dur < 30 || !Number.isFinite(plan.overlap_secs) || plan.overlap_secs < 0.8) {
      zone.classList.add("hidden");
      return;
    }
    const outEnd = Math.min(dur, Number(plan.out_point_secs) || dur);
    const startSec = Math.max(0, outEnd - Number(plan.overlap_secs));
    const leftPct = Math.max(0, Math.min(98, (startSec / dur) * 100));
    const widthPct = Math.max(1.5, Math.min(100 - leftPct, ((outEnd - startSec) / dur) * 100));
    zone.style.left = `${leftPct.toFixed(2)}%`;
    zone.style.width = `${widthPct.toFixed(2)}%`;
    zone.classList.remove("hidden");
  };
  let miniLyricsTrackId = null;
  let miniSyncedLines = [];
  let miniLyricsEstimated = false;
  let miniLyricsRescaledDur = 0;
  let miniActiveLyricIdx = -1;
  let miniClockPos = 0;
  let miniClockSyncedAt = performance.now();
  let miniClockPlaying = false;
  let miniClockRate = 1.0;
  let miniLyricTimer = 0;
  let miniLyricAnim = null;

  const cancelMiniLyricPan = () => {
    if (miniLyricAnim) {
      try {
        miniLyricAnim.cancel();
      } catch {}
      miniLyricAnim = null;
    }
    const textEl = $("m-lyric-text");
    if (textEl) textEl.style.transform = "";
    const slot = $("m-sub-slot");
    if (slot) slot.classList.remove("overflowing");
  };

  const syncMiniLyricPanPlayback = () => {
    if (!miniLyricAnim) return;
    try {
      if (miniClockPlaying && !document.hidden) {
        if (miniLyricAnim.playState === "paused") miniLyricAnim.play();
      } else if (miniLyricAnim.playState === "running") {
        miniLyricAnim.pause();
      }
    } catch {}
  };

  const startMiniLyricPan = (idx) => {
    cancelMiniLyricPan();
    const slot = $("m-sub-slot");
    const lineEl = $("m-lyric-line");
    const textEl = $("m-lyric-text");
    if (!slot || !lineEl || !textEl || idx < 0 || idx >= miniSyncedLines.length) return;
    requestAnimationFrame(() => {
      if (miniActiveLyricIdx !== idx || !slot.classList.contains("show-lyric")) return;
      const overflow = Math.ceil(textEl.scrollWidth - lineEl.clientWidth);
      if (overflow <= 3) {
        slot.classList.remove("overflowing");
        textEl.style.transform = "";
        return;
      }
      slot.classList.add("overflowing");
      const curT = Number(miniSyncedLines[idx].time_secs) || 0;
      const nextLine = miniSyncedLines[idx + 1];
      const rawLineDur = nextLine
        ? Math.max(2.0, (Number(nextLine.time_secs) || curT + 5) - curT)
        : 5.2;
      const rate = Math.max(0.5, Number(miniClockRate) || 1.0);
      const panSecs = Math.max(2.4, Math.min(9.5, (rawLineDur - 0.9) / rate));
      const delayMs = Math.round(450 / rate);
      if (typeof textEl.animate === "function") {
        miniLyricAnim = textEl.animate(
          [
            { transform: "translate3d(0, 0, 0)" },
            { transform: `translate3d(-${overflow + 4}px, 0, 0)` },
          ],
          {
            delay: delayMs,
            duration: Math.round(panSecs * 1000),
            easing: "linear",
            fill: "forwards",
          }
        );
        if (!miniClockPlaying || document.hidden) {
          miniLyricAnim.pause();
        }
      }
    });
  };

  const applyOledBlack = (enabled) => {
    const on = Boolean(enabled);
    document.body.classList.toggle("oled-black", on);
    if (winterEngine && winterEngine.setOledBlack) winterEngine.setOledBlack(on);
  };

  const stopMiniLyricTimer = () => {
    if (miniLyricTimer) {
      clearInterval(miniLyricTimer);
      miniLyricTimer = 0;
    }
  };

  const updateMiniActiveLyric = () => {
    const slot = $("m-sub-slot");
    const lineEl = $("m-lyric-line");
    const textEl = $("m-lyric-text");
    if (!slot || !lineEl || !textEl) return;

    if (!miniLyricsEnabled || !miniSyncedLines.length || !snap || !snap.current_track) {
      slot.classList.remove("show-lyric");
      cancelMiniLyricPan();
      miniActiveLyricIdx = -1;
      return;
    }

    const elapsed = miniClockPlaying
      ? Math.max(0, (performance.now() - miniClockSyncedAt) / 1000) * miniClockRate
      : 0;
    const pos = miniClockPos + elapsed;

    let idx = -1;
    for (let i = 0; i < miniSyncedLines.length; i++) {
      if (miniSyncedLines[i].time_secs <= pos + 0.14) {
        idx = i;
      } else {
        break;
      }
    }

    if (idx < 0) {
      slot.classList.remove("show-lyric");
      cancelMiniLyricPan();
      miniActiveLyricIdx = -1;
      return;
    }

    const text = (miniSyncedLines[idx].text || "").trim();
    if (!text) {
      slot.classList.remove("show-lyric");
      cancelMiniLyricPan();
      miniActiveLyricIdx = idx;
      return;
    }

    if (idx !== miniActiveLyricIdx || !slot.classList.contains("show-lyric")) {
      miniActiveLyricIdx = idx;
      if (textEl.textContent !== text) {
        textEl.textContent = text;
        lineEl.classList.remove("swap");
        void lineEl.offsetWidth;
        lineEl.classList.add("swap");
      }
      slot.classList.add("show-lyric");
      startMiniLyricPan(idx);
    } else {
      syncMiniLyricPanPlayback();
    }
  };

  const syncMiniLyricTimer = () => {
    const shouldTick =
      miniLyricsEnabled && miniSyncedLines.length > 0 && miniClockPlaying && !document.hidden;
    if (shouldTick && !miniLyricTimer) {
      miniLyricTimer = setInterval(updateMiniActiveLyric, 120);
    } else if (!shouldTick) {
      stopMiniLyricTimer();
    }
  };

  const maybeRescaleMiniEstimatedLyrics = (liveDurSecs) => {
    if (!miniLyricsEstimated || !miniSyncedLines.length) return;
    const dur = Number(liveDurSecs) || 0;
    if (dur <= 15 || Math.abs(dur - miniLyricsRescaledDur) < 4) return;
    const firstT = miniSyncedLines[0].time_secs;
    const lastT = miniSyncedLines[miniSyncedLines.length - 1].time_secs;
    const oldSpan = Math.max(8, lastT - firstT);
    const expectedStart = Math.max(4, Math.min(14, dur * 0.055));
    const expectedEnd = Math.max(expectedStart + 12, dur - Math.max(5, Math.min(18, dur * 0.065)));
    if (Math.abs(lastT - expectedEnd) < 12) {
      miniLyricsRescaledDur = dur;
      return;
    }
    const newSpan = Math.max(8, expectedEnd - expectedStart);
    miniSyncedLines = miniSyncedLines.map((line) => ({
      ...line,
      time_secs: Math.round((expectedStart + ((line.time_secs - firstT) / oldSpan) * newSpan) * 100) / 100,
    }));
    miniLyricsRescaledDur = dur;
    miniActiveLyricIdx = -1;
  };

  const loadMiniLyrics = (track) => {
    if (!miniLyricsEnabled || !track || !track.id) {
      if (!track || !track.id) {
        miniLyricsTrackId = null;
        miniSyncedLines = [];
        miniLyricsEstimated = false;
        miniLyricsRescaledDur = 0;
      }
      updateMiniActiveLyric();
      syncMiniLyricTimer();
      return;
    }
    if (miniLyricsTrackId === track.id) {
      maybeRescaleMiniEstimatedLyrics(snap && snap.duration_secs);
      updateMiniActiveLyric();
      syncMiniLyricTimer();
      return;
    }

    miniLyricsTrackId = track.id;
    miniSyncedLines = [];
    miniLyricsEstimated = false;
    miniLyricsRescaledDur = 0;
    miniActiveLyricIdx = -1;
    updateMiniActiveLyric();
    syncMiniLyricTimer();

    const targetId = track.id;
    invoke("get_lyrics", { track })
      .then((res) => {
        if (!snap || !snap.current_track || snap.current_track.id !== targetId) return;
        if (res && Array.isArray(res.synced) && res.synced.length > 0) {
          miniSyncedLines = res.synced.map((l) => ({ ...l }));
          miniLyricsEstimated = Boolean(res.estimated);
          miniLyricsRescaledDur = Number(track.duration_secs) || 0;
          maybeRescaleMiniEstimatedLyrics(snap && snap.duration_secs);
          miniActiveLyricIdx = -1;
        } else {
          miniSyncedLines = [];
          miniLyricsEstimated = false;
        }
        updateMiniActiveLyric();
        syncMiniLyricTimer();
      })
      .catch(() => {});
  };

  const applyMiniPinToggle = (pinned) => {
    miniPinned = Boolean(pinned);
    const btn = $("m-pin-toggle");
    if (btn) {
      btn.classList.toggle("active", miniPinned);
      btn.setAttribute("aria-pressed", String(miniPinned));
      btn.title = miniPinned
        ? tr("mini_pin_on", "Pinned on top (Click to unpin)")
        : tr("mini_pin_off", "Pin Mini-Player on top");
    }
  };

  const applyMiniLyricsToggle = (enabled) => {
    miniLyricsEnabled = Boolean(enabled);
    const btn = $("m-lyrics-toggle");
    if (btn) {
      btn.classList.toggle("active", miniLyricsEnabled);
      btn.setAttribute("aria-pressed", String(miniLyricsEnabled));
    }
    if (miniLyricsEnabled && snap && snap.current_track) {
      loadMiniLyrics(snap.current_track);
    } else {
      updateMiniActiveLyric();
      syncMiniLyricTimer();
    }
  };

  document.addEventListener("visibilitychange", () => {
    syncMiniLyricTimer();
    syncMiniLyricPanPlayback();
    syncMiniScrubRaf();
    if (!document.hidden) measureTitleOverflow();
  });

  // Procedural Canvas Winter Engine for Mini-Player (pauses when hidden -> 0% background CPU)
  const winterEngine = window.WinterVibe
    ? window.WinterVibe.init("mini-winter-canvas", {
        count: 16,
        minRadius: 0.9,
        maxRadius: 2.3,
        maxAlpha: 0.26,
        speedScale: 0.75,
        driveMotes: false,
        enabled: true,
      })
    : { setEnabled() {}, setOledBlack() {}, setDriveMode() {}, setGameMode() {} };

  const fmtTime = (secs) => {
    if (!Number.isFinite(secs) || secs < 0) return "0:00";
    const s = Math.floor(secs);
    const m = Math.floor(s / 60);
    const r = s % 60;
    return `${m}:${r < 10 ? "0" : ""}${r}`;
  };

  // Unified artwork upgrader (256px for crisp Mini-Player art at low decoded bitmap RAM)
  const upgradeArtworkUrl = (url, size = 256) => {
    if (!url || typeof url !== "string") return "";
    let u = url.trim();
    if (!u) return "";
    if (u.startsWith("//")) u = `https:${u}`;
    if (/(?:googleusercontent\.com|yt3\.ggpht\.com|lh3\.ggpht\.com)\//i.test(u)) {
      const slashIdx = u.lastIndexOf("/");
      if (slashIdx >= 0) {
        const tail = u.slice(slashIdx + 1);
        const eqIdx = tail.lastIndexOf("=");
        if (eqIdx >= 0 && /^[wsh]\d+/i.test(tail.slice(eqIdx + 1))) {
          return `${u.slice(0, slashIdx + 1 + eqIdx)}=w${size}-h${size}-l90-rj`;
        }
      }
      return u;
    }
    const ytMatch = u.match(/(?:ytimg\.com\/(?:vi|vi_webp)|youtube\.com\/vi)\/([^/?#]+)\/([^/?#]+)/i);
    if (ytMatch) {
      const vid = ytMatch[1];
      const file = ytMatch[2].toLowerCase();
      if (/^(?:default|mqdefault|hqdefault|sddefault|hq720)\.(?:jpg|webp)$/.test(file)) {
        return `https://i.ytimg.com/vi/${vid}/maxresdefault.jpg`;
      }
    }
    return u;
  };

  const applySmartArtFraming = (img, frame) => {
    if (!img || !frame) return;
    const src = img.currentSrc || img.getAttribute("src") || "";
    const w = img.naturalWidth || 0;
    const h = img.naturalHeight || 0;
    if (!src || !w || !h) {
      frame.classList.remove("art-wide-mode");
      frame.style.removeProperty("--art-bg-url");
      img.classList.remove("yt-letterbox-wide");
      return;
    }
    const ratio = w / Math.max(1, h);
    const isYt43 = /ytimg\.com\/vi\/[^/]+\/(?:sddefault|hqdefault|0)\.jpg/i.test(src);
    if (ratio >= 1.18 || isYt43) {
      const safeSrc = src.replace(/\\/g, "\\\\").replace(/"/g, '\\"');
      frame.style.setProperty("--art-bg-url", `url("${safeSrc}")`);
      frame.classList.add("art-wide-mode");
      img.classList.toggle("yt-letterbox-wide", isYt43);
    } else {
      frame.classList.remove("art-wide-mode");
      frame.style.removeProperty("--art-bg-url");
      img.classList.remove("yt-letterbox-wide");
    }
  };

  const wireMiniArtFallback = (img, frame) => {
    const cascade = () => {
      const src = img.getAttribute("src") || "";
      if (src.includes("/maxresdefault.jpg")) {
        img.src = src.replace("/maxresdefault.jpg", "/sddefault.jpg");
      } else if (src.includes("/sddefault.jpg")) {
        img.src = src.replace("/sddefault.jpg", "/hqdefault.jpg");
      }
    };
    img.addEventListener("error", cascade);
    img.addEventListener("load", () => {
      const src = img.getAttribute("src") || "";
      if ((src.includes("/maxresdefault.jpg") || src.includes("/sddefault.jpg")) && img.naturalWidth <= 120) {
        cascade();
        return;
      }
      applySmartArtFraming(img, frame);
    });
  };
  wireMiniArtFallback($("m-art"), $("m-art-box"));

  const showVolToast = (vol01, muted = false) => {
    const el = $("m-vol-toast");
    el.textContent = muted ? tr("mini_muted", "Muted") : `${Math.round(vol01 * 100)}%`;
    el.classList.add("show");
    clearTimeout(volToastTimer);
    volToastTimer = setTimeout(() => el.classList.remove("show"), 1100);
  };

  const applyVolumeStep = (delta) => {
    const base =
      snap && !snap.muted ? snap.volume : parseFloat($("m-volume").value || "0.85");
    const next = Math.max(0, Math.min(1, Math.round((base + delta) * 20) / 20));
    $("m-volume").value = String(next);
    if (snap) {
      snap.volume = next;
      snap.muted = false;
    }
    showVolToast(next, false);
    invoke("set_volume", { volume: next }).catch(() => {});
  };

  // Draggable from anywhere on Mini-Player background (buttons & sliders opt out cleanly)
  $("mini-shell").addEventListener("mousedown", (e) => {
    if (e.button !== 0) return;
    if (e.target.closest("button, input, #m-scrubber, .m-vol-wrap")) return;
    invoke("mini_start_dragging");
  });

  // Fail-safes #1 & #2: Both Expand and Close (X) cleanly restore the Main Window!
  const modeBtn = $("m-mode-btn");
  if (modeBtn) {
    modeBtn.addEventListener("click", () => {
      modeBtn.blur();
      const order = ["card", "bar", "cover"];
      const next = order[(order.indexOf(miniMode) + 1) % order.length];
      applyMiniAppearance(next, miniOpacity);
      invoke("set_mini_appearance", { mode: next, opacity: null }).catch(() => {});
    });
  }
  const pinBtn = $("m-pin-toggle");
  if (pinBtn) {
    pinBtn.addEventListener("click", () => {
      const next = !miniPinned;
      applyMiniPinToggle(next);
      invoke("set_mini_always_on_top", { pinned: next }).catch(() => {});
    });
  }
  $("m-lyrics-toggle").addEventListener("click", () => {
    invoke("set_mini_lyrics", { enabled: !miniLyricsEnabled }).catch(() => {});
  });
  $("m-expand").addEventListener("click", () => invoke("exit_mini_player").catch(() => {}));
  $("m-close").addEventListener("click", () => invoke("mini_close_to_main").catch(() => {}));

  $("m-prev").addEventListener("click", () => invoke("previous_track"));
  $("m-play").addEventListener("click", () => invoke("toggle_play_pause"));
  $("m-next").addEventListener("click", () => invoke("next_track"));
  $("m-mute").addEventListener("click", () => {
    invoke("toggle_mute");
    if (snap) showVolToast(snap.volume, !snap.muted);
  });

  $("m-like").addEventListener("click", () => {
    const t = snap && snap.current_track;
    if (!t) return;
    invoke("toggle_like", { trackId: t.id, liked: !t.is_liked }).catch(() => {});
  });

  $("m-volume").addEventListener("input", (e) => {
    const vol = parseFloat(e.target.value);
    showVolToast(vol, vol <= 0.001);
    invoke("set_volume", { volume: vol });
  });

  // Mouse wheel volume adjustment over volume icon or slider (+/-5%)
  $("m-vol-wrap").addEventListener(
    "wheel",
    (e) => {
      e.preventDefault();
      e.stopPropagation();
      const dir = e.deltaY < 0 ? 1 : -1;
      applyVolumeStep(dir * 0.05);
    },
    { passive: false }
  );

  // Interactive click + drag seek bar + smooth native-refresh GPU transform scrubber
  const scrubber = $("m-scrubber");
  const mFillEl = $("m-fill");
  const mThumbEl = $("m-thumb");
  const mTrackEl = $("m-scrub-track");
  let miniGameMode = false;
  let miniTrackWidth = (mTrackEl && mTrackEl.clientWidth) || 240;
  if (typeof ResizeObserver === "function" && mTrackEl) {
    new ResizeObserver((entries) => {
      for (const entry of entries) {
        if (entry.contentRect.width > 0) miniTrackWidth = entry.contentRect.width;
      }
    }).observe(mTrackEl);
  }
  const miniScrubClock = {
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
  };
  const setScrubVisual = (frac) => {
    const c = Math.max(0, Math.min(1, Number.isFinite(frac) ? frac : 0));
    if (mFillEl) mFillEl.style.transform = `scaleX(${c.toFixed(5)})`;
    if (mThumbEl) mThumbEl.style.setProperty("--scrub-x", `${(c * miniTrackWidth).toFixed(2)}px`);
  };
  const stopMiniScrubRaf = () => {
    if (miniScrubClock.rafId) {
      cancelAnimationFrame(miniScrubClock.rafId);
      miniScrubClock.rafId = 0;
    }
  };
  const canRunMiniScrubRaf = () =>
    miniScrubClock.isPlaying &&
    !miniScrubClock.isBuffering &&
    miniScrubClock.duration > 0 &&
    !scrubbing &&
    !document.hidden &&
    !miniGameMode;
  const miniScrubStep = (now) => {
    miniScrubClock.rafId = 0;
    if (!canRunMiniScrubRaf()) return;
    const elapsed = Math.max(0, (now - miniScrubClock.syncedAt) / 1000) * miniScrubClock.playbackRate;
    const pos = Math.min(miniScrubClock.duration, Math.max(0, miniScrubClock.basePos + elapsed));
    miniScrubClock.displayPos = pos;
    setScrubVisual(pos / miniScrubClock.duration);
    const secInt = Math.floor(pos);
    if (secInt !== miniScrubClock.lastTextSec) {
      miniScrubClock.lastTextSec = secInt;
      $("m-pos").textContent = fmtTime(pos);
    }
    miniScrubClock.rafId = requestAnimationFrame(miniScrubStep);
  };
  const syncMiniScrubRaf = () => {
    if (canRunMiniScrubRaf()) {
      if (!miniScrubClock.rafId) {
        miniScrubClock.rafId = requestAnimationFrame(miniScrubStep);
      }
    } else {
      stopMiniScrubRaf();
    }
  };
  const syncMiniScrubClock = (pos, dur, playing, buffering, rate, trackId, forceSnap = false) => {
    const now = performance.now();
    const safeDur = Math.max(0, Number(dur) || 0);
    const safePos = Math.max(0, safeDur > 0 ? Math.min(Number(pos) || 0, safeDur) : Number(pos) || 0);
    const safeRate = Math.max(0.25, Math.min(3.0, Number(rate) || 1.0));
    const trackChanged = trackId !== miniScrubClock.trackId;
    const curElapsed = miniScrubClock.isPlaying
      ? Math.max(0, (now - miniScrubClock.syncedAt) / 1000) * miniScrubClock.playbackRate
      : 0;
    const curDisp = Math.max(0, miniScrubClock.basePos + curElapsed);
    const drift = safePos - curDisp;
    if (forceSnap || trackChanged || !playing || Math.abs(drift) >= 0.5) {
      miniScrubClock.basePos = safePos;
      miniScrubClock.displayPos = safePos;
    } else if (Math.abs(drift) < 0.35) {
      miniScrubClock.basePos = Math.max(0, curDisp + drift * 0.25);
      miniScrubClock.displayPos = miniScrubClock.basePos;
    } else {
      miniScrubClock.basePos = Math.max(0, curDisp + drift * 0.55);
      miniScrubClock.displayPos = miniScrubClock.basePos;
    }
    miniScrubClock.trackId = trackId;
    miniScrubClock.duration = safeDur;
    miniScrubClock.isPlaying = Boolean(playing);
    miniScrubClock.isBuffering = Boolean(buffering);
    miniScrubClock.playbackRate = safeRate;
    miniScrubClock.syncedAt = now;
    if (!scrubbing) {
      setScrubVisual(safeDur > 0 ? miniScrubClock.displayPos / safeDur : 0);
      miniScrubClock.lastTextSec = Math.floor(miniScrubClock.displayPos);
    }
    syncMiniScrubRaf();
  };
  const fracFromEvent = (e) => {
    const rect = scrubber.getBoundingClientRect();
    return Math.max(0, Math.min(1, (e.clientX - rect.left) / Math.max(1, rect.width)));
  };

  scrubber.addEventListener("mousedown", (e) => {
    if (e.button !== 0 || !snap || !snap.duration_secs) return;
    scrubbing = true;
    stopMiniScrubRaf();
    invoke("set_scrubbing", { scrubbing: true });
    scrubFrac = fracFromEvent(e);
    setScrubVisual(scrubFrac);
    $("m-pos").textContent = fmtTime(scrubFrac * snap.duration_secs);
  });

  window.addEventListener("mousemove", (e) => {
    if (!scrubbing) return;
    scrubFrac = fracFromEvent(e);
    setScrubVisual(scrubFrac);
    if (snap) $("m-pos").textContent = fmtTime(scrubFrac * snap.duration_secs);
  });

  window.addEventListener("mouseup", () => {
    if (!scrubbing) return;
    scrubbing = false;
    invoke("set_scrubbing", { scrubbing: false });
    if (snap && snap.duration_secs > 0) {
      const targetPos = scrubFrac * snap.duration_secs;
      syncMiniScrubClock(
        targetPos,
        snap.duration_secs,
        Boolean(snap.is_playing),
        Boolean(snap.is_buffering),
        Number(snap.playback_rate) || 1.0,
        snap.current_track ? snap.current_track.id : null,
        true
      );
      invoke("seek_to", { positionSecs: targetPos });
    }
  });

  const measureTitleOverflow = () => {
    const el = $("m-title");
    const clip = $("m-title-clip");
    if (!el || !clip) return;
    el.classList.remove("marquee");
    clip.classList.remove("overflowing");
    requestAnimationFrame(() => {
      const overflow = Math.ceil(el.scrollWidth - clip.clientWidth);
      if (overflow > 2) {
        const dur = Math.max(7, overflow * 0.045).toFixed(2);
        el.style.setProperty("--marquee-dx", `-${overflow + 10}px`);
        el.style.setProperty("--marquee-dur", `${dur}s`);
        clip.classList.add("overflowing");
        el.classList.add("marquee");
      } else {
        el.style.removeProperty("--marquee-dx");
        el.style.removeProperty("--marquee-dur");
      }
    });
  };

  const updateTitleMarquee = (title) => {
    const el = $("m-title");
    if (!el || el.textContent === title) return;
    el.textContent = title;
    measureTitleOverflow();
  };

  if (typeof ResizeObserver === "function" && $("m-title-clip")) {
    const titleRo = new ResizeObserver(() => {
      measureTitleOverflow();
      if (miniActiveLyricIdx >= 0 && $("m-sub-slot") && $("m-sub-slot").classList.contains("show-lyric")) {
        startMiniLyricPan(miniActiveLyricIdx);
      }
    });
    titleRo.observe($("m-title-clip"));
  }

  const applyLoading = (isBuffering, isPlaying) => {
    $("m-scrub-track").classList.toggle("loading", isBuffering);
    $("m-icon-spin").classList.toggle("hidden", !isBuffering);
    $("m-icon-play").classList.toggle("hidden", isBuffering || isPlaying);
    $("m-icon-pause").classList.toggle("hidden", isBuffering || !isPlaying);
  };

  const applyProgress = (p) => {
    if (!p) return;
    if (p.request_id > 0 && p.request_id < lastActiveReqId) return;
    if (p.request_id > lastActiveReqId) lastActiveReqId = p.request_id;
    if (snap) {
      snap.position_secs = p.position_secs;
      if (p.duration_secs > 0) snap.duration_secs = p.duration_secs;
      snap.is_playing = p.is_playing;
      snap.is_buffering = p.is_buffering;
      snap.transition_active = p.transition_active;
      snap.transition_progress = p.transition_progress;
    }
    applyLoading(Boolean(p.is_buffering), Boolean(p.is_playing));
    $("m-blend-dot").classList.toggle("hidden", !p.transition_active);
    if (!scrubbing) {
      const dur = p.duration_secs || (snap && snap.duration_secs) || 0;
      const pos = Math.min(p.position_secs || 0, dur || p.position_secs || 0);
      syncMiniScrubClock(
        pos,
        dur,
        Boolean(p.is_playing),
        Boolean(p.is_buffering),
        (snap && Number(snap.playback_rate)) || 1.0,
        snap && snap.current_track ? snap.current_track.id : null,
        false
      );
      if (p.is_buffering) $("m-pos").textContent = "...";
      else if (!miniScrubClock.rafId) $("m-pos").textContent = fmtTime(pos);
      $("m-dur").textContent = fmtTime(dur);
    }
    miniClockPos = Number(p.position_secs) || 0;
    miniClockSyncedAt = performance.now();
    miniClockPlaying = Boolean(p.is_playing);
    miniClockRate = (snap && Number(snap.playback_rate)) || 1.0;
    maybeRescaleMiniEstimatedLyrics(p.duration_secs || (snap && snap.duration_secs));
    updateMiniActiveLyric();
    syncMiniLyricTimer();
  };

  const applyState = (s) => {
    if (!s) return;
    if (s.request_id > 0 && s.request_id < lastActiveReqId) return;
    if (s.request_id > lastActiveReqId) lastActiveReqId = s.request_id;
    snap = s;

    if (s.ambient_rgb && s.ambient_rgb.length === 3) {
      morphMiniAmbientRgb(s.ambient_rgb);
    }

    applyLoading(Boolean(s.is_buffering), Boolean(s.is_playing));
    $("m-blend-dot").classList.toggle("hidden", !s.transition_active);

    const t = s.current_track;
    if (t) {
      updateTitleMarquee(t.title);
      $("m-artist").textContent = t.artist;
      if (t.artwork_url) {
        const hdArt = upgradeArtworkUrl(t.artwork_url, 256);
        if ($("m-art").dataset.baseArt !== hdArt) {
          $("m-art").dataset.baseArt = hdArt;
          $("m-art").classList.remove("yt-letterbox-wide");
          $("m-art-box").classList.remove("art-wide-mode");
          $("m-art-box").style.removeProperty("--art-bg-url");
          $("m-art").src = hdArt;
          $("m-art").classList.remove("swap");
          void $("m-art").offsetWidth;
          $("m-art").classList.add("swap");
        }
        $("m-art").classList.remove("hidden");
        $("m-art-fallback").classList.add("hidden");
      } else {
        $("m-art").classList.add("hidden");
        $("m-art-box").classList.remove("art-wide-mode");
        $("m-art-box").style.removeProperty("--art-bg-url");
        $("m-art-fallback").classList.remove("hidden");
      }
      $("m-like").classList.toggle("liked", Boolean(t.is_liked));
      loadMiniLyrics(t);
    } else {
      updateTitleMarquee("YouTube Music");
      $("m-artist").textContent = tr("np_ready", "Ready to play");
      $("m-art").classList.add("hidden");
      $("m-art-box").classList.remove("art-wide-mode");
      $("m-art-box").style.removeProperty("--art-bg-url");
      $("m-art-fallback").classList.remove("hidden");
      $("m-like").classList.remove("liked");
      loadMiniLyrics(null);
    }

    applyMiniAutomixZone(s.automix_plan, s.duration_secs);

    miniClockPos = Number(s.position_secs) || 0;
    miniClockSyncedAt = performance.now();
    miniClockPlaying = Boolean(s.is_playing);
    miniClockRate = Number(s.playback_rate) || 1.0;
    updateMiniActiveLyric();
    syncMiniLyricTimer();

    if (!scrubbing) {
      const dur = s.duration_secs || 0;
      const pos = Math.min(s.position_secs || 0, dur || s.position_secs || 0);
      syncMiniScrubClock(
        pos,
        dur,
        Boolean(s.is_playing),
        Boolean(s.is_buffering),
        Number(s.playback_rate) || 1.0,
        s.current_track ? s.current_track.id : null,
        true
      );
      $("m-pos").textContent = s.is_buffering ? "..." : fmtTime(pos);
      $("m-dur").textContent = fmtTime(dur);
    }

    if (document.activeElement !== $("m-volume")) {
      $("m-volume").value = String(s.muted ? 0 : s.volume);
    }
    const isSilent = s.muted || s.volume <= 0.001;
    $("m-vol-on").classList.toggle("hidden", isSilent);
    $("m-vol-off").classList.toggle("hidden", !isSilent);
  };

  window.addEventListener("keydown", (e) => {
    if (e.code === "Space") {
      e.preventDefault();
      invoke("toggle_play_pause");
    } else if (e.key === "Escape") {
      invoke("exit_mini_player").catch(() => {});
    } else if (e.key === "ArrowUp") {
      e.preventDefault();
      applyVolumeStep(0.05);
    } else if (e.key === "ArrowDown") {
      e.preventDefault();
      applyVolumeStep(-0.05);
    } else if (e.key === "ArrowRight") {
      e.preventDefault();
      if (e.shiftKey) invoke("next_track");
      else if (snap && snap.duration_secs > 0) {
        invoke("seek_to", { positionSecs: Math.min(snap.duration_secs, (snap.position_secs || 0) + 5) });
      }
    } else if (e.key === "ArrowLeft") {
      e.preventDefault();
      if (e.shiftKey) invoke("previous_track");
      else if (snap) {
        invoke("seek_to", { positionSecs: Math.max(0, (snap.position_secs || 0) - 5) });
      }
    } else if (e.key.toLowerCase() === "m") {
      invoke("toggle_mute");
      if (snap) showVolToast(snap.volume, !snap.muted);
    }
  });

  listen("track-loading", (e) => {
    const ev = e.payload;
    if (!ev || ev.request_id < lastActiveReqId) return;
    applyLoading(true, Boolean(snap && snap.is_playing));
  });
  listen("track-active", (e) => {
    const ev = e.payload;
    if (!ev || ev.request_id < lastActiveReqId) return;
    lastActiveReqId = ev.request_id;
    $("m-blend-dot").classList.add("hidden");
  });
  listen("player-progress", (e) => applyProgress(e.payload));
  listen("player-state", (e) => applyState(e.payload));
  listen("winter-vibe-changed", (e) => winterEngine.setEnabled(Boolean(e.payload)));
  listen("theme-preset-changed", (e) => {
    if (winterEngine && winterEngine.setThemePreset) winterEngine.setThemePreset(e.payload);
  });
  listen("oled-black-changed", (e) => applyOledBlack(Boolean(e.payload)));
  listen("mini-lyrics-changed", (e) => applyMiniLyricsToggle(Boolean(e.payload)));
  listen("mini-always-on-top-changed", (e) => applyMiniPinToggle(Boolean(e.payload)));
  listen("mini-appearance-changed", (e) => {
    const p = e.payload || {};
    applyMiniAppearance(p.mode || miniMode, p.opacity);
  });
  listen("ui-lang-changed", (e) => {
    if (window.YtmI18n) window.YtmI18n.setLang(e.payload);
    applyMiniPinToggle(miniPinned);
    if (!snap || !snap.current_track) $("m-artist").textContent = tr("np_ready", "Ready to play");
  });
  listen("game-mode-changed", (e) => {
    miniGameMode = Boolean(e.payload);
    if (winterEngine && winterEngine.setGameMode) winterEngine.setGameMode(miniGameMode);
    syncMiniScrubRaf();
  });

  Promise.all([
    invoke("get_player_snapshot").catch(() => null),
    invoke("get_settings").catch(() => null),
  ]).then(([s, settings]) => {
    if (settings) {
      if (window.YtmI18n && settings.ui_lang) window.YtmI18n.setLang(settings.ui_lang);
      if (winterEngine && winterEngine.setThemePreset && settings.theme_preset) {
        winterEngine.setThemePreset(settings.theme_preset);
      } else {
        winterEngine.setEnabled(settings.winter_vibe !== false);
      }
      applyOledBlack(Boolean(settings.oled_black));
      applyMiniLyricsToggle(settings.mini_lyrics !== false);
      applyMiniPinToggle(settings.mini_always_on_top !== false);
      applyMiniAppearance(settings.mini_mode || "card", settings.mini_opacity);
    }
    if (s) applyState(s);
  });
})();
