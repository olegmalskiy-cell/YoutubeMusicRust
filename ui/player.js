/* Official YouTube IFrame Player API — Low-RAM Lazy Dual-Deck Audio Controller
 * Controlled deterministically by the Rust PlaybackController (single source of truth).
 * - Mounts ONLY Deck A at startup (0 MB idle Deck B!).
 * - Lazily mounts Deck B ONLY when Smooth Transitions are enabled and within <= 22s of
 *   `out_point_secs` (or on Test Transition), then immediately destroys the outgoing deck
 *   after promotion so only ONE IFrame decoder exists during ~95% of playback!
 * - Forces lowest video quality ("tiny" / "small") so Chromium GPU never allocates HD buffers.
 * - Keeps parked Deck B muted until `startBlend()`, guards `promoteStandbyDeck()` against
 *   track-switch races, and cancels post-promotion volume ramps on manual volume/mute.
 * - Reports telemetry at 4 Hz while playing and 0 Hz when paused/idle.
 */
(() => {
  const tauri = window.__TAURI__;
  if (!tauri || !tauri.core) return;
  const { invoke } = tauri.core;
  const { listen } = tauri.event;

  const YT_STATES = {
    UNSTARTED: -1,
    ENDED: 0,
    PLAYING: 1,
    PAUSED: 2,
    BUFFERING: 3,
    CUED: 5,
  };

  const decks = [
    { label: "A", elId: "yt-deck-a", player: null, ready: false, mounting: false, mountTimeoutId: 0, mountRetries: 0, readyCallbacks: [], lastVol: -1, lastTrueVol: -1, lastTrueRate: null, lastBassDb: 0, lastMidDb: 0, lastHpfHz: 20, lastBlendGain: 1, lastDspArmed: null, tracksLoaded: 0 },
    { label: "B", elId: "yt-deck-b", player: null, ready: false, mounting: false, mountTimeoutId: 0, mountRetries: 0, readyCallbacks: [], lastVol: -1, lastTrueVol: -1, lastTrueRate: null, lastBassDb: 0, lastMidDb: 0, lastHpfHz: 20, lastBlendGain: 1, lastDspArmed: null, tracksLoaded: 0 },
  ];

  const isAndroidPlatform =
    typeof navigator !== "undefined" &&
    /android/i.test(navigator.userAgent || "");
  const isLinuxPlatform =
    typeof navigator !== "undefined" &&
    /linux/i.test(navigator.platform || navigator.userAgent || "") &&
    !isAndroidPlatform;
  let primaryDeckRequested = !isLinuxPlatform && !isAndroidPlatform;
  let iframeApiLoading = false;
  let iframeApiRetries = 0;
  let iframeApiTimeoutId = 0;
  let iframeApiRetryTimerId = 0;
  let iframeApiFailed = false;
  let iframeApiScriptEl = null;
  let apiLoaded = false;
  let activeReady = false;
  let pendingQueue = [];
  let lastIdleReportKey = "";

  let activeIdx = 0;
  let activeReqId = 0;
  let activeTrack = null;
  let activePlaybackId = null;
  let activeCommitted = false;
  let activeAutoplayExpected = false;
  let endedReportedReqId = 0;
  let activeOutroStartSecs = null;

  const reportActiveEndedIfNeeded = () => {
    if (activeReqId <= 0 || endedReportedReqId === activeReqId) return;
    endedReportedReqId = activeReqId;
    invoke("deck_report_ended", { requestId: activeReqId }).catch(() => {});
  };

  // High-precision local deck clock exposed to the 60 FPS Synced Lyrics interpolator
  const deckClock = {
    trackId: null,
    isPlaying: false,
    isStalled: false,
    positionSecs: 0,
    durationSecs: 0,
    playbackRate: 1.0,
    syncedAtMs: performance.now(),
  };
  window.__ytmDeckClock = () => deckClock;
  const syncClock = (pos, dur, playing, trackId) => {
    deckClock.positionSecs = Number.isFinite(pos) ? Math.max(0, pos) : 0;
    if (Number.isFinite(dur) && dur > 0) deckClock.durationSecs = dur;
    deckClock.isPlaying = Boolean(playing);
    if (!deckClock.isPlaying) deckClock.isStalled = false;
    if (trackId !== undefined) deckClock.trackId = trackId;
    deckClock.playbackRate = userPlaybackRate;
    deckClock.syncedAtMs = performance.now();
    if (deckClock.isPlaying && !nativeModeActive && typeof wakeDeckPoll === "function") {
      wakeDeckPoll();
    }
  };

  // Mid-track silent-stall / frozen-decoder watchdog state (catches Chromium MSE audio drops
  // while YouTube IFrame still reports `YT_STATES.PLAYING`!)
  let lastProgressedPos = 0;
  let lastProgressedAtMs = 0;
  let midStallRetries = 0;
  const resetMidStallWatchdog = (pos = 0) => {
    lastProgressedPos = Number.isFinite(pos) ? Math.max(0, pos) : 0;
    lastProgressedAtMs = 0;
    midStallRetries = 0;
    deckClock.isStalled = false;
  };

  let standbyTrack = null;
  let standbyPlaybackId = null;
  let standbyForReqId = 0;
  let standbySameAlbum = false;
  let standbyIntroEndSecs = 0;
  let standbyEntrySecs = 0;
  let standbyPlan = null;
  let standbyWarmState = "idle"; // "idle" | "warming" | "ready"
  let standbyWarmTimer = 0;
  let standbyParkTimer = 0;
  let standbyWarmToken = 0;
  let standbyReparkInFlight = false;
  let precisionBlendTimer = 0;
  let beatSnapTimer = 0;
  let testTransitionWaitUntil = 0;
  let postPromoRampTimer = 0;
  let postPromoTempoTimer = 0;
  let postPromoVerifyTimer = 0;

  const clearPostPromoVerify = () => {
    if (postPromoVerifyTimer) {
      clearTimeout(postPromoVerifyTimer);
      postPromoVerifyTimer = 0;
    }
  };

  // Real-time per-process WASAPI audio observation received via 4 Hz `player-progress`
  let latestLiveAudio = null;
  let latestLiveAudioAtMs = 0;
  // Exponentially smoothed end-to-end IFrame wake latency (paused unmute-zero handshake + playVideo onset)
  let estimatedDeckWakeMs = 220;

  let masterVol = 0.85;
  let muted = false;
  let repeatOne = false;
  let userPlaybackRate = 1.0;
  let loudnessNormEnabled = false;
  let activeNormScale = 1.0;
  let normRampTimer = 0;
  let declickTimer = 0;
  let declickToken = 0;
  let dataSaverEnabled = false;
  let qualityPreset = "high";
  let codecPref = "auto";
  let explicitVideoMode = false;

  // Exposed to UI when user explicitly switches between Audio and Video track versions.
  window.__ytmSetVideoQualityMode = (isVideo) => {
    explicitVideoMode = Boolean(isVideo);
    const act = activeDeck();
    if (!act || !act.player || !act.ready) return;
    if (explicitVideoMode) {
      safeCall(act, "setPlaybackQuality", "default");
    } else {
      forceLowVideoQuality(act);
    }
  };

  // Connection-drop resilience state: preserves track + timestamp cleanly across brief outages
  let lastKnownGoodPos = 0;
  let wasPlayingBeforeOffline = false;
  let offlineRecoveryPending = false;

  const VALID_RATES = [0.75, 1.0, 1.25, 1.5];
  const sanitizePlaybackRate = (rate) => {
    const r = Number(rate);
    if (!Number.isFinite(r)) return 1.0;
    let best = 1.0;
    let bestDiff = Infinity;
    for (const candidate of VALID_RATES) {
      const diff = Math.abs(r - candidate);
      if (diff < bestDiff) {
        bestDiff = diff;
        best = candidate;
      }
    }
    return best;
  };
  let transitionCfg = {
    enabled: true,
    mode: "automix",
    duration_secs: 5.0,
    preserve_album_gapless: true,
    mashup_bars: 12,
    mashup_entry_bias: "early_intro",
    mashup_curve: "drop_mashup",
    automix_bass_swap: true,
  };

  let blend = {
    active: false,
    startedAt: 0,
    playIssuedAt: 0,
    durationMs: 5000,
    desiredDurationMs: 5000,
    mode: "automix",
    automixStyle: "phrase_handoff",
    useBassSwap: false,
    useMashupDsp: false,
    dropImpactFired: false,
    mashupCurve: "drop_mashup",
    verseCutT: 0.72,
    inGainScale: 1.0,
    inNormScale: 1.0,
    tempoRatio: 1.0,
    tempoApplied: false,
    rafId: 0,
    timerId: 0,
    unmuteTimerId: 0,
    progress: 0,
    promoting: false,
    standbyPlaying: false,
    playingSeenAt: 0,
    inBaselinePos: 0,
    waitSince: 0,
  };

  const activeDeck = () => decks[activeIdx];
  const standbyDeck = () => decks[1 - activeIdx];

  const sanitizeNormScale = (s) => {
    const n = Number(s);
    return Number.isFinite(n) ? Math.max(0.71, Math.min(1.15, n)) : 1.0;
  };

  const rawVolume100 = () => (muted ? 0 : Math.round(Math.max(0, Math.min(1, masterVol)) * 100));

  const baseVolume100 = (scaleOverride = null) => {
    if (muted) return 0;
    const clampedVol = Math.max(0, Math.min(1, masterVol));
    if (scaleOverride === null && !loudnessNormEnabled) {
      // Guaranteed 1:1 native YouTube Music / Chrome loudness (100% slider -> literal setVolume(100))!
      return Math.round(clampedVol * 100);
    }
    const rawScale =
      scaleOverride !== null
        ? sanitizeNormScale(scaleOverride)
        : sanitizeNormScale(activeNormScale);
    // Compensate for YouTube IFrame's non-linear setVolume curve so enabling Norm gently
    // evens out quiet/loud tracks (0.75..=1.0 multiplier) without halving app loudness.
    const curvedMult = Math.max(0.75, Math.min(1.0, Math.pow(rawScale, 0.7)));
    return Math.max(0, Math.min(100, Math.round(clampedVol * 100 * curvedMult)));
  };

  const clearNormRamp = () => {
    if (normRampTimer) {
      clearInterval(normRampTimer);
      normRampTimer = 0;
    }
  };

  const clearDeclickFade = () => {
    declickToken += 1;
    if (declickTimer) {
      clearTimeout(declickTimer);
      declickTimer = 0;
    }
  };

  // Silky 35ms anti-click volume micro-fade on Play/Pause & Seek transitions
  const runDeclickRamp = (deck, fromVol, toVol, durationMs = 35, onDone = null) => {
    clearDeclickFade();
    if (!deck || !deck.player || !deck.ready || blend.active) {
      if (typeof onDone === "function") onDone();
      return;
    }
    const token = declickToken;
    const startV = Math.max(0, Math.min(100, Math.round(fromVol)));
    const endV = Math.max(0, Math.min(100, Math.round(toVol)));
    if (Math.abs(endV - startV) <= 1 || durationMs <= 0) {
      setDeckVolume(deck, endV, true);
      if (typeof onDone === "function") onDone();
      return;
    }
    const steps = 3;
    const stepMs = Math.max(8, Math.round(durationMs / steps));
    let step = 0;
    setDeckVolume(deck, startV, true);
    const advance = () => {
      if (token !== declickToken || blend.active || !deck.ready) return;
      step += 1;
      const frac = Math.min(1, step / steps);
      const eased = frac * frac * (3 - 2 * frac);
      setDeckVolume(deck, startV + (endV - startV) * eased, frac >= 1);
      if (frac >= 1) {
        declickTimer = 0;
        if (typeof onDone === "function") onDone();
      } else {
        declickTimer = setTimeout(advance, stepMs);
      }
    };
    declickTimer = setTimeout(advance, stepMs);
  };

  const smoothRampActiveVolume = (targetVol100, durationMs = 300) => {
    clearNormRamp();
    const deck = activeDeck();
    if (!deck || !deck.ready || blend.active) return;
    const startVol = deck.lastVol >= 0 ? deck.lastVol : baseVolume100();
    const target = Math.max(0, Math.min(100, Math.round(targetVol100)));
    if (Math.abs(target - startVol) <= 1) {
      setDeckVolume(deck, target, true);
      return;
    }
    const t0 = performance.now();
    normRampTimer = setInterval(() => {
      if (blend.active) {
        clearNormRamp();
        return;
      }
      const p = Math.max(0, Math.min(1, (performance.now() - t0) / durationMs));
      const s = p * p * (3 - 2 * p);
      setDeckVolume(deck, startVol + (target - startVol) * s);
      if (p >= 1) {
        clearNormRamp();
        setDeckVolume(deck, target, true);
      }
    }, 30);
  };

  const safeCall = (deck, fn, ...args) => {
    if (!deck || !deck.player || !deck.ready) return undefined;
    try {
      if (typeof deck.player[fn] === "function") {
        return deck.player[fn](...args);
      }
    } catch {}
    return undefined;
  };

  // Smooth human-ear volume curve guaranteeing exact `1.0` at 100% and exact `0.0` at 0%.
  const sliderToTrueVol01 = (v0to100) => {
    const x = Math.max(0, Math.min(1, Number(v0to100) / 100));
    if (!Number.isFinite(x) || x <= 0) return 0;
    if (x >= 1) return 1;
    return Math.pow(x, 1.5);
  };

  // Posts exact `<video>.volume` (`0.0..=1.0`) directly to our document-start iframe init script
  // so YouTube's `-14 LUFS` client-side attenuation never squashes loudness below native YTM!
  const postDeckTrueVolume = (deck, linearVol01, force = false) => {
    if (!deck || !deck.player || !deck.ready) return;
    const raw = Number(linearVol01);
    if (!Number.isFinite(raw)) return;
    const clamped01 = Math.max(0, Math.min(1, raw));
    const quantized = Math.round(clamped01 * 10000) / 10000;
    if (!force && deck.lastTrueVol === quantized) return;
    deck.lastTrueVol = quantized;
    try {
      if (typeof deck.player.setTrueVolume === "function") {
        deck.player.setTrueVolume(clamped01);
        return;
      }
      const iframe = typeof deck.player.getIframe === "function" ? deck.player.getIframe() : null;
      if (iframe && iframe.contentWindow) {
        iframe.contentWindow.postMessage({ __ytmTrueVol: clamped01 }, "*");
      }
    } catch {}
  };

  // Posts continuous pitch-preserving tempo ratio (`0.92..=1.08`, or `null` to restore normal speeds)
  // directly to our document-start iframe init script so Automix BPM beatmatch works continuously!
  const postDeckTrueRate = (deck, rateOrNull, force = false) => {
    if (!deck || !deck.player || !deck.ready) return;
    let payload = null;
    if (rateOrNull !== null && rateOrNull !== undefined) {
      const raw = Number(rateOrNull);
      if (!Number.isFinite(raw)) return;
      payload = Math.round(Math.max(0.92, Math.min(1.08, raw)) * 10000) / 10000;
    }
    if (!force && deck.lastTrueRate === payload) return;
    deck.lastTrueRate = payload;
    try {
      if (typeof deck.player.setTrueRate === "function") {
        deck.player.setTrueRate(payload);
        return;
      }
      const iframe = typeof deck.player.getIframe === "function" ? deck.player.getIframe() : null;
      if (iframe && iframe.contentWindow) {
        iframe.contentWindow.postMessage({ __ytmTrueRate: payload }, "*");
      }
    } catch {}
  };

  const shouldArmDsp = () =>
    (transitionCfg.mode === "automix" || transitionCfg.mode === "drop_mashup") &&
    transitionCfg.automix_bass_swap !== false &&
    !playerGameMode;

  const postDeckDspArm = (deck, armed, force = false) => {
    if (!deck || !deck.player || !deck.ready) return;
    const flag = Boolean(armed);
    if (!force && deck.lastDspArmed === flag) return;
    deck.lastDspArmed = flag;
    try {
      if (typeof deck.player.setDspArm === "function") {
        deck.player.setDspArm(flag);
        return;
      }
      const iframe = typeof deck.player.getIframe === "function" ? deck.player.getIframe() : null;
      if (iframe && iframe.contentWindow) {
        iframe.contentWindow.postMessage({ __ytmDspArm: flag }, "*");
      }
    } catch {}
  };

  const syncDeckDspArming = (force = false) => {
    const armed = shouldArmDsp();
    for (let i = 0; i < decks.length; i++) {
      if (decks[i] && decks[i].ready) {
        postDeckDspArm(decks[i], armed, force);
      }
    }
  };

  // Posts DJ Isolator low-shelf gain (`-24..=0` dB, `0` = flat pass-through) to pre-armed DSP chain!
  const postDeckBassDb = (deck, db, force = false) => {
    if (!deck || !deck.player || !deck.ready) return;
    const raw = Number(db);
    const clamped = Number.isFinite(raw) ? Math.max(-24, Math.min(0, raw)) : 0;
    const quantized = Math.abs(clamped) < 0.05 ? 0 : Math.round(clamped * 20) / 20;
    if (!force && deck.lastBassDb === quantized) return;
    deck.lastBassDb = quantized;
    try {
      if (typeof deck.player.setBassDb === "function") {
        deck.player.setBassDb(quantized);
        return;
      }
      const iframe = typeof deck.player.getIframe === "function" ? deck.player.getIframe() : null;
      if (iframe && iframe.contentWindow) {
        iframe.contentWindow.postMessage({ __ytmBassDb: quantized }, "*");
      }
    } catch {}
  };

  // Posts DJ Isolator mid-band dip (`-12..=0` dB at 1200 Hz, Q=0.85) for vocal clarity during blends!
  const postDeckMidDb = (deck, db, force = false) => {
    if (!deck || !deck.player || !deck.ready) return;
    const raw = Number(db);
    const clamped = Number.isFinite(raw) ? Math.max(-12, Math.min(0, raw)) : 0;
    const quantized = Math.abs(clamped) < 0.05 ? 0 : Math.round(clamped * 20) / 20;
    if (!force && deck.lastMidDb === quantized) return;
    deck.lastMidDb = quantized;
    try {
      if (typeof deck.player.setMidDb === "function") {
        deck.player.setMidDb(quantized);
        return;
      }
      const iframe = typeof deck.player.getIframe === "function" ? deck.player.getIframe() : null;
      if (iframe && iframe.contentWindow) {
        iframe.contentWindow.postMessage({ __ytmMidDb: quantized }, "*");
      }
    } catch {}
  };

  // Posts Butterworth High-Pass DJ filter frequency (`20..=2200` Hz, `20` = flat pass-through)!
  const postDeckHpfHz = (deck, hz, force = false) => {
    if (!deck || !deck.player || !deck.ready) return;
    const raw = Number(hz);
    const clamped = Number.isFinite(raw) ? Math.max(20, Math.min(2200, raw)) : 20;
    const quantized = clamped <= 25 ? 20 : Math.round(clamped / 5) * 5;
    if (!force && deck.lastHpfHz === quantized) return;
    deck.lastHpfHz = quantized;
    try {
      if (typeof deck.player.setHpfHz === "function") {
        deck.player.setHpfHz(quantized);
        return;
      }
      const iframe = typeof deck.player.getIframe === "function" ? deck.player.getIframe() : null;
      if (iframe && iframe.contentWindow) {
        iframe.contentWindow.postMessage({ __ytmHpfHz: quantized }, "*");
      }
    } catch {}
  };

  // Posts audio-rate GainNode multiplier (`0..=1`) for silky click-free blends!
  const postDeckBlendGain = (deck, gain01, force = false) => {
    if (!deck || !deck.player || !deck.ready) return;
    const raw = Number(gain01);
    const clamped = Number.isFinite(raw) ? Math.max(0, Math.min(1, raw)) : 1;
    const quantized = Math.round(clamped * 2000) / 2000;
    if (!force && deck.lastBlendGain === quantized) return;
    deck.lastBlendGain = quantized;
    try {
      if (typeof deck.player.setBlendGain === "function") {
        deck.player.setBlendGain(quantized);
        return;
      }
      const iframe = typeof deck.player.getIframe === "function" ? deck.player.getIframe() : null;
      if (iframe && iframe.contentWindow) {
        iframe.contentWindow.postMessage({ __ytmBlendGain: quantized }, "*");
      }
    } catch {}
  };

  const resetDeckDsp = (deck, force = true) => {
    if (!deck || !deck.ready) return;
    postDeckBassDb(deck, 0, force);
    postDeckMidDb(deck, 0, force);
    postDeckHpfHz(deck, 20, force);
    postDeckBlendGain(deck, 1, force);
  };

  // Pure calibrated linear amplitude during Automix & Drop Mashup blends via audio-rate GainNode
  // (keeping <video>.volume steady at master target while falling back cleanly if unarmed)!
  const setDeckBlendGain = (deck, linearGain01, targetBaseVol100, force = false) => {
    if (!deck || !deck.player || !deck.ready) return;
    const g = Math.max(0, Math.min(1, Number(linearGain01) || 0));
    const baseVol = Math.max(0, Math.min(100, Number(targetBaseVol100) || 0));
    const baseAmp = sliderToTrueVol01(baseVol);
    postDeckTrueVolume(deck, baseAmp, force);
    postDeckBlendGain(deck, g, force);
    const coarseYtVol = Math.max(0, Math.min(100, Math.round(perceptualGainToYtVol(g, baseVol))));
    if (!force && deck.lastVol === coarseYtVol) return;
    deck.lastVol = coarseYtVol;
    safeCall(deck, "setVolume", coarseYtVol);
  };

  // Deduplicated integer setVolume + smooth floating-point `__ytmTrueVol` for 60 Hz fades!
  const setDeckVolume = (deck, vol0to100, force = false) => {
    if (!deck || !deck.player || !deck.ready) return;
    const trueVol = sliderToTrueVol01(vol0to100);
    postDeckTrueVolume(deck, trueVol, force);
    const v = Math.max(0, Math.min(100, Math.round(vol0to100)));
    if (!force && deck.lastVol === v) return;
    deck.lastVol = v;
    safeCall(deck, "setVolume", v);
  };

  const applyDeckRate = (deck, rate = userPlaybackRate) => {
    if (!deck || !deck.player || !deck.ready) return;
    safeCall(deck, "setPlaybackRate", rate);
  };

  // Pin hidden audio-only IFrame players to `"small"` (240p — carries the exact same full
  // 160 kbps Opus ITAG 251 studio audio stream as 360p at less than half the video decode RAM/VRAM!).
  // Reserve `"tiny"` (144p / 48 kbps HE-AAC) STRICTLY for Data Saver Mode!
  const targetAudioQuality = () =>
    dataSaverEnabled || qualityPreset === "data_saver" ? "tiny" : "small";

  const forceLowVideoQuality = (deck) => {
    if (!deck || !deck.player || !deck.ready) return;
    if (explicitVideoMode && deck === activeDeck() && !dataSaverEnabled && qualityPreset !== "data_saver") {
      safeCall(deck, "setPlaybackQuality", "default");
      return;
    }
    try {
      if (dataSaverEnabled || qualityPreset === "data_saver") {
        safeCall(deck, "setPlaybackQuality", "tiny");
        return;
      }
      // Never fight YouTube ABR downward shifts to `"tiny"` mid-track!
      // Only clamp downward when quality rises above `"small"` (medium/large/hd720/hd1080/highres).
      const curQ = safeCall(deck, "getPlaybackQuality");
      if (curQ === "tiny" || curQ === "small") {
        return;
      }
      const levels = safeCall(deck, "getAvailableQualityLevels");
      if (Array.isArray(levels) && levels.length > 0) {
        const pick = levels.includes("small")
          ? "small"
          : levels.includes("tiny")
            ? "tiny"
            : levels[levels.length - 1];
        if (pick && pick !== "auto") {
          safeCall(deck, "setPlaybackQuality", pick);
          return;
        }
      }
      safeCall(deck, "setPlaybackQuality", "small");
    } catch {}
  };

  const ensureDeckPlaceholder = (deck) => {
    const stage = document.getElementById("yt-deck-stage");
    if (!stage) return null;
    let el = document.getElementById(deck.elId);
    if (!el || el.tagName.toLowerCase() === "iframe") {
      if (el && el.parentNode) el.parentNode.removeChild(el);
      el = document.createElement("div");
      el.id = deck.elId;
      stage.appendChild(el);
    }
    return el;
  };

  const destroyDeck = (deckIdx) => {
    const d = decks[deckIdx];
    if (!d) return;
    const hadPlayer = Boolean(d.player);
    if (d.mountTimeoutId) {
      clearTimeout(d.mountTimeoutId);
      d.mountTimeoutId = 0;
    }
    d.mountRetries = 0;
    d.readyCallbacks = [];
    d.mounting = false;
    d.ready = false;
    d.lastVol = -1;
    d.lastTrueVol = -1;
    d.lastTrueRate = null;
    d.lastBassDb = 0;
    d.lastMidDb = 0;
    d.lastHpfHz = 20;
    d.lastBlendGain = 1;
    d.lastDspArmed = null;
    d.tracksLoaded = 0;
    if (d.player) {
      let directIframe = null;
      try {
        if (typeof d.player.getIframe === "function") {
          const f = d.player.getIframe();
          if (f && f.id !== "yt-deck-bridge") directIframe = f;
        }
      } catch {}
      try {
        if (typeof d.player.stopVideo === "function") d.player.stopVideo();
      } catch {}
      try {
        if (directIframe) directIframe.src = "about:blank";
      } catch {}
      try {
        if (typeof d.player.destroy === "function") d.player.destroy();
      } catch {}
      if (directIframe && directIframe.parentNode) {
        try {
          directIframe.parentNode.removeChild(directIframe);
        } catch {}
      }
      d.player = null;
    }
    if (hadPlayer) {
      ensureDeckPlaceholder(d);
    }
  };

  const mountDeck = (deckIdx, onReadyCb) => {
    const d = decks[deckIdx];
    if (!d) return;
    if (d.player && d.ready) {
      if (typeof onReadyCb === "function") onReadyCb();
      return;
    }
    if (typeof onReadyCb === "function") {
      d.readyCallbacks.push(onReadyCb);
    }
    if (d.mounting) return;
    if (!window.YT || !window.YT.Player) return;

    ensureDeckPlaceholder(d);
    if (d.mountTimeoutId) {
      clearTimeout(d.mountTimeoutId);
      d.mountTimeoutId = 0;
    }
    d.mounting = true;
    d.ready = false;
    d.lastVol = -1;
    d.lastTrueVol = -1;
    d.lastTrueRate = null;
    d.lastBassDb = 0;
    d.lastMidDb = 0;
    d.lastHpfHz = 20;
    d.lastBlendGain = 1;
    d.lastDspArmed = null;
    d.tracksLoaded = 0;

    d.player = new window.YT.Player(d.elId, {
      width: "200",
      height: "200",
      playerVars: {
        autoplay: 0,
        controls: 0,
        disablekb: 1,
        enablejsapi: 1,
        fs: 0,
        iv_load_policy: 3,
        modestbranding: 1,
        playsinline: 1,
        rel: 0,
        origin: window.location.origin,
      },
      events: {
        onReady: () => {
          if (d.mountTimeoutId) {
            clearTimeout(d.mountTimeoutId);
            d.mountTimeoutId = 0;
          }
          d.mountRetries = 0;
          d.ready = true;
          d.mounting = false;
          postDeckDspArm(d, shouldArmDsp(), true);
          forceLowVideoQuality(d);
          if (deckIdx === activeIdx) {
            const initVol = baseVolume100();
            setDeckVolume(d, initVol, true);
            postDeckTrueVolume(d, sliderToTrueVol01(initVol), true);
            applyDeckRate(d, userPlaybackRate);
          } else {
            safeCall(d, "mute");
            postDeckTrueVolume(d, 0, true);
            setDeckVolume(d, 0, true);
          }
          if (deckIdx === activeIdx && !activeReady) {
            activeReady = true;
            const queued = pendingQueue.splice(0, pendingQueue.length);
            queued.forEach(executeCommand);
          }
          const cbs = d.readyCallbacks.splice(0, d.readyCallbacks.length);
          cbs.forEach((fn) => {
            try {
              fn();
            } catch {}
          });
        },
        onStateChange: (ev) => handleDeckStateChange(deckIdx, ev.data),
        onPlaybackQualityChange: (ev) => {
          const isSaver = dataSaverEnabled || qualityPreset === "data_saver";
          if (ev && ev.data) {
            if (isSaver && ev.data !== "tiny") {
              forceLowVideoQuality(d);
            } else if (
              !isSaver &&
              !explicitVideoMode &&
              (ev.data === "medium" ||
                ev.data === "large" ||
                ev.data === "hd720" ||
                ev.data === "hd1080" ||
                ev.data === "highres")
            ) {
              forceLowVideoQuality(d);
            }
          }
        },
        onError: (ev) => handleDeckError(deckIdx, ev.data),
      },
    });
    try {
      const frame = d.player && typeof d.player.getIframe === "function" ? d.player.getIframe() : null;
      if (frame) frame.setAttribute("referrerpolicy", "strict-origin-when-cross-origin");
    } catch {}

    // 5-second mount watchdog: if YouTube's `onReady` fails to fire while `d.mounting === true`,
    // clean up and retry once so `d.mounting` can NEVER wedge playback permanently!
    const prevRetries = d.mountRetries || 0;
    d.mountTimeoutId = setTimeout(() => {
      d.mountTimeoutId = 0;
      if (!d.mounting || d.ready) return;
      const savedCbs = d.readyCallbacks.slice();
      destroyDeck(deckIdx);
      if (prevRetries < 1) {
        d.mountRetries = prevRetries + 1;
        mountDeck(deckIdx, () => {
          savedCbs.forEach((fn) => {
            try {
              fn();
            } catch {}
          });
        });
      }
    }, 5000);
  };

  const isSmartTransitionMode = (mode = transitionCfg.mode) =>
    mode === "automix" || mode === "drop_mashup";

  const computeStandbyEntrySecs = () => {
    if (standbySameAlbum) return 0;
    if (standbyPlan && Number.isFinite(standbyPlan.in_point_secs) && standbyPlan.in_point_secs >= 0) {
      return standbyPlan.in_point_secs;
    }
    if (isSmartTransitionMode() && standbyIntroEndSecs > 0.5 && standbyIntroEndSecs <= 12.0) {
      return standbyIntroEndSecs;
    }
    return 0;
  };

  const supportsFinePlaybackRate = (deck, targetRatio) => {
    if (!deck || !deck.ready) return false;
    if (!Number.isFinite(targetRatio) || Math.abs(targetRatio - 1.0) < 0.004) return false;
    return targetRatio >= 0.955 && targetRatio <= 1.045;
  };

  const clearPostPromoRamp = () => {
    if (postPromoRampTimer) {
      clearInterval(postPromoRampTimer);
      postPromoRampTimer = 0;
    }
  };

  const clearPostPromoTempo = () => {
    if (postPromoTempoTimer) {
      clearInterval(postPromoTempoTimer);
      postPromoTempoTimer = 0;
    }
  };

  const clearBeatSnapTimer = () => {
    if (beatSnapTimer) {
      clearTimeout(beatSnapTimer);
      beatSnapTimer = 0;
    }
  };

  const clearPrecisionBlendTimer = () => {
    clearBeatSnapTimer();
    if (precisionBlendTimer) {
      clearInterval(precisionBlendTimer);
      precisionBlendTimer = 0;
    }
  };

  const resetLiveAudioCue = () => {
    latestLiveAudio = null;
    latestLiveAudioAtMs = 0;
  };

  const getFreshLiveAudio = () => {
    if (!latestLiveAudio || !latestLiveAudio.available) return null;
    const ageMs = performance.now() - latestLiveAudioAtMs;
    if (ageMs > 1500) return null;
    let adjustedNextBeatMs = Number(latestLiveAudio.next_beat_in_ms) || 0;
    const bpm = Number(latestLiveAudio.live_bpm) || 0;
    if (bpm >= 45 && latestLiveAudio.beat_confidence >= 0.3) {
      const periodMs = Math.max(250, 60000 / bpm);
      const shifted = adjustedNextBeatMs - ageMs;
      if (shifted >= 0) {
        adjustedNextBeatMs = shifted;
      } else {
        const wrap = (-shifted) % periodMs;
        adjustedNextBeatMs = (periodMs - wrap) % periodMs;
      }
    }
    return {
      ...latestLiveAudio,
      adjustedNextBeatMs: Math.round(adjustedNextBeatMs),
    };
  };

  const smoothstep = (x) => {
    const c = Math.max(0, Math.min(1, x));
    return c * c * (3 - 2 * c);
  };

  // Calibrated perceptual taper (`g^0.74`) compensating for YouTube IFrame's volume curve:
  // audible right from t=0.05 WITHOUT bloating the midpoint into a +3..+5 dB bass-mud surge!
  const perceptualGainToYtVol = (linearGain01, targetMaxVol100) => {
    const g = Math.max(0, Math.min(1, Number(linearGain01) || 0));
    if (g <= 0.001) return 0;
    const maxV = Math.max(0, Math.min(100, Number(targetMaxVol100) || 0));
    return Math.min(100, Math.pow(g, 0.74) * maxV);
  };

  const smootherstep = (x) => {
    const c = Math.max(0, Math.min(1, x));
    return c * c * c * (c * (c * 6 - 15) + 10);
  };

  // Mode 1 — Apple Music–Grade Adaptive Equal-Power Crossfade:
  // Quintic S-shaped smootherstep feeding true constant-power `cos / sin` (`gOut^2 + gIn^2 = 1.0`)
  // for silky zero-slope entry/exit and flat acoustic energy across the midpoint!
  const classicCrossfadeCurve = (t) => {
    const s = smootherstep(t);
    return {
      gOut: Math.cos(s * Math.PI * 0.5),
      gIn: Math.sin(s * Math.PI * 0.5),
    };
  };

  // Mode 2 — Spotify-Grade Smart Automix (4 Archetypes + Synchronized DJ Bass-Swap EQ Envelope):
  // Returns `{ gOut, gIn, bassOutDb, bassInDb }` in linear amplitude (`0..1`) & low-shelf dB (`-18..0`).
  const smartAutomixCurve = (t, style = "phrase_handoff") => {
    const c = Math.max(0, Math.min(1, t));

    if (style === "harmonic_beatmatch") {
      // 0..0.30: Deck A 1.00 -> 0.92, Deck B 0.00 -> 0.64 (crisp melodic/hi-hat entry, bass cut -16 dB)
      // 0.30..0.72: Constant-power handoff (0.92 -> 0.42 / 0.64 -> 0.94) + DJ Bass Swap across 0.42..0.58
      // 0.72..1.00: Clean cosine exit (0.42 -> 0.00 / 0.94 -> 1.00)
      let gOut;
      let gIn;
      if (c < 0.3) {
        const p = smoothstep(c / 0.3);
        gOut = 1.0 - 0.08 * p;
        gIn = 0.64 * p;
      } else if (c < 0.72) {
        const p = smoothstep((c - 0.3) / 0.42);
        gOut = 0.92 - 0.5 * p;
        gIn = 0.64 + 0.3 * p;
      } else {
        const p = (c - 0.72) / 0.28;
        gOut = 0.42 * Math.cos(p * Math.PI * 0.5);
        gIn = 0.94 + 0.06 * smoothstep(p);
      }
      let bassOutDb = 0;
      let bassInDb = -16;
      if (c >= 0.58) {
        bassOutDb = -16;
        bassInDb = 0;
      } else if (c > 0.42) {
        const sp = smoothstep((c - 0.42) / 0.16);
        bassOutDb = -16 * sp;
        bassInDb = -16 * (1 - sp);
      }
      return { gOut, gIn, bassOutDb, bassInDb };
    }

    if (style === "smart_clash_dip") {
      // Crisp Spotify-style V-dip: Deck A exits smoothly across 0..0.62, Deck B blooms across 0.38..1.00,
      // gentle -10 dB bass roll-off on Deck A after t=0.30, Deck B enters full-range cleanly by t=0.65!
      const gOut = c >= 0.62 ? 0 : Math.cos(smoothstep(c / 0.62) * Math.PI * 0.5);
      const gIn = c <= 0.38 ? 0 : Math.sin(smoothstep((c - 0.38) / 0.62) * Math.PI * 0.5);
      const bassOutDb = c <= 0.3 ? 0 : c >= 0.62 ? -10 : -10 * smoothstep((c - 0.3) / 0.32);
      const bassInDb = c <= 0.38 ? -10 : c >= 0.65 ? 0 : -10 * (1 - smoothstep((c - 0.38) / 0.27));
      return { gOut, gIn, bassOutDb, bassInDb };
    }

    if (style === "outro_tail_glide") {
      // Deck A glides gently 1.00 -> 0.00 (cosine), Deck B blooms 0.00 -> 1.00 (smoothstep),
      // subtle -8 dB -> 0 dB bass open across 0..0.48.
      const gOut = Math.cos(c * Math.PI * 0.5);
      const gIn = smoothstep(c);
      const bassOutDb = 0;
      const bassInDb = c >= 0.48 ? 0 : -8 * (1 - smoothstep(c / 0.48));
      return { gOut, gIn, bassOutDb, bassInDb };
    }

    // Default: `"phrase_handoff"` — equal-power smootherstep (cos/sin) with gentler -12 dB bass swap (0.40..0.56)
    const s = smootherstep(c);
    const gOut = Math.cos(s * Math.PI * 0.5);
    const gIn = Math.sin(s * Math.PI * 0.5);
    let bassOutDb = 0;
    let bassInDb = -12;
    if (c >= 0.56) {
      bassOutDb = -12;
      bassInDb = 0;
    } else if (c > 0.4) {
      const sp = smoothstep((c - 0.4) / 0.16);
      bassOutDb = -12 * sp;
      bassInDb = -12 * (1 - sp);
    }
    return { gOut, gIn, bassOutDb, bassInDb };
  };

  // Mode 3 — Pro 3-Band DJ Isolator Drop Mashup (ZERO step discontinuities, ZERO clipping!):
  // Returns `{ gOut, gIn, bassOutDb, bassInDb, midOutDb, midInDb, hpfOutHz, hpfInHz }`.
  const dropMashupCurve = (t, curveStyle = "drop_mashup", cutStart = 0.7) => {
    const c = Math.max(0, Math.min(1, t));
    const cut = Math.max(0.62, Math.min(0.82, Number(cutStart) || 0.7));
    let gOut = 1;
    let gIn = 0;
    let bassOutDb = 0;
    let bassInDb = 0;
    let midOutDb = 0;
    let midInDb = 0;
    let hpfOutHz = 20;
    let hpfInHz = 20;

    if (curveStyle === "vocal_ride") {
      // Vocal-Over-Beat Mashup: Deck A carves Low + HPF early keeping Mid crystal clear while Deck B's beat drops early!
      if (c < 0.32) {
        const p = smoothstep(c / 0.32);
        gOut = 1.0 - 0.12 * p;
        hpfOutHz = 20 + 280 * p;
        bassOutDb = -18 * p;
        midOutDb = 0;
      } else if (c < cut) {
        const p = smoothstep((c - 0.32) / (cut - 0.32));
        gOut = 0.88 - 0.14 * p;
        hpfOutHz = 300 + 140 * p;
        bassOutDb = -18;
        midOutDb = 0;
      } else {
        const p = (c - cut) / (1.0 - cut);
        gOut = 0.74 * Math.cos(p * Math.PI * 0.5);
        hpfOutHz = 440 + 960 * smoothstep(p);
        bassOutDb = -18;
        midOutDb = 0;
      }

      if (c < 0.38) {
        const pb = smoothstep(c / 0.38);
        gIn = 0.9 * pb;
        bassInDb = -14 * (1 - pb);
        midInDb = -5;
        hpfInHz = 180 - 160 * pb;
      } else if (c < cut) {
        const pb = smoothstep((c - 0.38) / (cut - 0.38));
        gIn = 0.9 + 0.05 * pb;
        bassInDb = 0;
        midInDb = -5;
        hpfInHz = 20;
      } else {
        const sp = smoothstep((c - cut) / (1.0 - cut));
        gIn = 0.95 + 0.05 * sp;
        bassInDb = 0;
        midInDb = -5 * (1 - sp);
        hpfInHz = 20;
      }
    } else if (curveStyle === "smooth_build") {
      // Club / Festival 3-Band Layered Build: Mid -4 dB overlap space + balanced Low swap (0.44..0.62)
      const p1End = 0.44;
      if (c < p1End) {
        const p = smoothstep(c / p1End);
        gOut = 1.0 - 0.14 * p;
        gIn = 0.64 * p;
        bassOutDb = 0;
        bassInDb = -18;
        midOutDb = -4 * p;
        midInDb = -4;
        hpfOutHz = 20;
        hpfInHz = 180;
      } else if (c < cut) {
        const p = smoothstep((c - p1End) / (cut - p1End));
        gOut = 0.86 - 0.42 * p;
        gIn = 0.64 + 0.3 * p;
        hpfOutHz = 20 + 400 * p;
        hpfInHz = 180 - 160 * p;
        const bs = c <= 0.44 ? 0 : c >= 0.62 ? 1 : smoothstep((c - 0.44) / 0.18);
        bassOutDb = -18 * bs;
        bassInDb = -18 * (1 - bs);
        midOutDb = -4;
        midInDb = -4;
      } else {
        const p = (c - cut) / (1.0 - cut);
        const sp = smoothstep(p);
        gOut = 0.44 * Math.cos(p * Math.PI * 0.5);
        gIn = 0.94 + 0.06 * sp;
        bassOutDb = -18;
        bassInDb = 0;
        midOutDb = -4;
        midInDb = -4 * (1 - sp);
        hpfOutHz = 420 + 580 * sp;
        hpfInHz = 20;
      }
    } else {
      // Default: "drop_mashup" — Smooth 3-Phase Pro DJ Isolator Curve (ZERO step jumps!)
      if (c < 0.38) {
        const p = smoothstep(c / 0.38);
        gOut = 1.0 - 0.08 * p;
        gIn = 0.65 * p;
        bassOutDb = 0;
        midOutDb = 0;
        hpfOutHz = 20;
        bassInDb = -22;
        midInDb = -6;
        hpfInHz = 160;
      } else if (c < cut) {
        const p = (c - 0.38) / (cut - 0.38);
        const sp = smoothstep(p);
        gOut = 0.92 - 0.3 * sp;
        gIn = 0.65 + 0.29 * sp;
        bassOutDb = -14 * sp;
        midOutDb = 0;
        hpfOutHz = 20 + 500 * p * p;
        const bs = c <= 0.5 ? 0 : c >= 0.62 ? 1 : smoothstep((c - 0.5) / 0.12);
        bassInDb = -22 * (1 - bs);
        midInDb = -6 + 2 * sp;
        hpfInHz = 160 - 140 * sp;
      } else {
        const p = (c - cut) / (1.0 - cut);
        const sp = smoothstep(p);
        gOut = 0.62 * Math.cos(p * Math.PI * 0.5);
        gIn = 0.94 + 0.06 * sp;
        bassOutDb = -14 - 8 * sp;
        midOutDb = 0;
        hpfOutHz = 520 + 1080 * sp;
        bassInDb = 0;
        midInDb = -4 * (1 - sp);
        hpfInHz = 20;
      }
    }

    return { gOut, gIn, bassOutDb, bassInDb, midOutDb, midInDb, hpfOutHz, hpfInHz };
  };

  window.__ytmTransitionCurves = {
    perceptualGainToYtVol,
    classicCrossfadeCurve,
    smartAutomixCurve,
    dropMashupCurve,
    getEstimatedDeckWakeMs: () => Math.round(estimatedDeckWakeMs),
  };

  const clearParkTimer = () => {
    if (standbyParkTimer) {
      clearInterval(standbyParkTimer);
      standbyParkTimer = 0;
    }
    standbyReparkInFlight = false;
  };

  const clearWarmTimer = () => {
    clearParkTimer();
    if (standbyWarmTimer) {
      clearInterval(standbyWarmTimer);
      standbyWarmTimer = 0;
    }
    standbyWarmToken += 1;
  };

  // Strict Park Sequence: ALWAYS `seekTo(standbyEntrySecs)` FIRST, confirm position landed
  // within `<= 0.45s`, THEN `pauseVideo()` and verify `YT_STATES.PAUSED` (re-pausing if YouTube
  // auto-resumes after seek!) BEFORE marking `standbyWarmState = "ready"`.
  const parkStandbyDeck = (stby, token, trackId) => {
    if (standbyParkTimer) {
      clearInterval(standbyParkTimer);
      standbyParkTimer = 0;
    }
    standbyWarmState = "warming";
    safeCall(stby, "mute");
    postDeckTrueVolume(stby, 0, true);
    setDeckVolume(stby, 0, true);
    safeCall(stby, "seekTo", standbyEntrySecs, true);

    const parkStartedMs = performance.now();
    let pauseIssued = false;
    let pausedConfirmCount = 0;
    let reSeekCount = 0;

    standbyParkTimer = setInterval(() => {
      if (token !== standbyWarmToken || blend.active || !standbyTrack || standbyTrack.id !== trackId) {
        clearParkTimer();
        return;
      }

      safeCall(stby, "mute");
      postDeckTrueVolume(stby, 0);
      setDeckVolume(stby, 0);

      const curPos = Number(safeCall(stby, "getCurrentTime")) || 0;
      const st = safeCall(stby, "getPlayerState");
      const elapsedMs = performance.now() - parkStartedMs;
      const posDiff = Math.abs(curPos - standbyEntrySecs);
      const landed = posDiff <= 0.45 || (standbyEntrySecs <= 0.05 && curPos <= 0.55 && elapsedMs >= 350);

      if (landed) {
        if (st !== YT_STATES.PAUSED && st !== YT_STATES.CUED) {
          safeCall(stby, "pauseVideo");
          pauseIssued = true;
          pausedConfirmCount = 0;
        } else {
          pauseIssued = true;
          pausedConfirmCount += 1;
        }

        if (pausedConfirmCount >= 2) {
          clearParkTimer();
          safeCall(stby, "mute");
          postDeckTrueVolume(stby, 0, true);
          setDeckVolume(stby, 0, true);
          standbyWarmState = "ready";
          return;
        }
      } else if (pauseIssued && st === YT_STATES.PLAYING && posDiff > 0.45 && reSeekCount < 2) {
        reSeekCount += 1;
        pauseIssued = false;
        pausedConfirmCount = 0;
        safeCall(stby, "seekTo", standbyEntrySecs, true);
      } else if (elapsedMs >= 650 && st === YT_STATES.PLAYING) {
        safeCall(stby, "pauseVideo");
        pauseIssued = true;
      }

      if (elapsedMs >= 2400) {
        clearParkTimer();
        safeCall(stby, "pauseVideo");
        safeCall(stby, "mute");
        postDeckTrueVolume(stby, 0, true);
        setDeckVolume(stby, 0, true);
        standbyWarmState = "ready";
      }
    }, 50);
  };

  const clearStandbyState = (destroyPlayer = true) => {
    clearWarmTimer();
    clearPrecisionBlendTimer();
    testTransitionWaitUntil = 0;
    standbyTrack = null;
    standbyPlaybackId = null;
    standbyForReqId = 0;
    standbySameAlbum = false;
    standbyIntroEndSecs = 0;
    standbyEntrySecs = 0;
    standbyPlan = null;
    standbyWarmState = "idle";
    if (destroyPlayer) {
      destroyDeck(1 - activeIdx);
    }
  };

  // Lazily mounts standby Deck B ONLY when approaching the transition window (or on Test Transition),
  // pre-buffers silently while MUTED, then parks strictly PAUSED at `standbyEntrySecs` with zero drift!
  const startSilentPreWarm = (track, forReqId, sameAlbum, introEndSecs, plan = null, playbackVideoId = null) => {
    clearWarmTimer();
    standbyTrack = track;
    standbyPlaybackId = playbackVideoId || track.id;
    standbyForReqId = forReqId;
    standbySameAlbum = Boolean(sameAlbum);
    standbyIntroEndSecs = Math.max(0, Number(introEndSecs) || 0);
    standbyPlan = plan || null;
    standbyEntrySecs = computeStandbyEntrySecs();
    standbyWarmState = "warming";

    const token = standbyWarmToken;
    const stbyIdx = 1 - activeIdx;
    const stbyVid = standbyPlaybackId;

    mountDeck(stbyIdx, () => {
      if (token !== standbyWarmToken || blend.active || !standbyTrack || standbyTrack.id !== track.id) {
        return;
      }
      const stby = decks[stbyIdx];
      stby.lastVol = -1;
      stby.lastTrueVol = -1;
      safeCall(stby, "mute");
      postDeckTrueVolume(stby, 0, true);
      setDeckVolume(stby, 0, true);
      stby.tracksLoaded = (stby.tracksLoaded || 0) + 1;
      safeCall(stby, "loadVideoById", {
        videoId: stbyVid,
        startSeconds: standbyEntrySecs,
        suggestedQuality: dataSaverEnabled || qualityPreset === "data_saver" ? "tiny" : "small",
      });

      const startedMs = performance.now();
      let playingSinceMs = 0;

      standbyWarmTimer = setInterval(() => {
        if (token !== standbyWarmToken || blend.active || !standbyTrack || standbyTrack.id !== track.id) {
          clearWarmTimer();
          return;
        }

        const st = safeCall(stby, "getPlayerState");
        const curPos = Number(safeCall(stby, "getCurrentTime")) || 0;
        const dur = Number(safeCall(stby, "getDuration")) || track.duration_secs || 0;
        const loadedFrac = Number(safeCall(stby, "getVideoLoadedFraction")) || 0;
        const bufferedSecs = dur > 0 ? loadedFrac * dur : 0;
        const elapsedMs = performance.now() - startedMs;

        // Always keep Deck B strictly muted & at volume 0 while warming!
        safeCall(stby, "mute");
        postDeckTrueVolume(stby, 0);
        setDeckVolume(stby, 0);

        if (st === YT_STATES.PLAYING) {
          if (!playingSinceMs) playingSinceMs = performance.now();
          const playedEnough = curPos >= standbyEntrySecs + 0.18 || performance.now() - playingSinceMs >= 280;
          const bufferedAhead = bufferedSecs >= standbyEntrySecs + 2.2 || elapsedMs >= 1600;
          if (playedEnough && bufferedAhead) {
            clearInterval(standbyWarmTimer);
            standbyWarmTimer = 0;
            // Strict park sequence: seekTo FIRST, confirm landed, THEN pauseVideo & confirm PAUSED!
            parkStandbyDeck(stby, token, track.id);
          }
        } else if (elapsedMs > 9000) {
          clearInterval(standbyWarmTimer);
          standbyWarmTimer = 0;
          // NEVER mark an unplayed/dead standby iframe as `"ready"`!
          if (!playingSinceMs) {
            clearStandbyState(true);
          } else {
            parkStandbyDeck(stby, token, track.id);
          }
        }
      }, 90);
    });
  };

  const stopBlendTimers = () => {
    if (blend.rafId) {
      cancelAnimationFrame(blend.rafId);
      blend.rafId = 0;
    }
    if (blend.timerId) {
      clearTimeout(blend.timerId);
      blend.timerId = 0;
    }
    if (blend.unmuteTimerId) {
      clearInterval(blend.unmuteTimerId);
      blend.unmuteTimerId = 0;
    }
  };

  const abortBlend = (destroyStandby = true) => {
    clearDeclickFade();
    stopBlendTimers();
    clearPrecisionBlendTimer();
    clearPostPromoRamp();
    clearPostPromoTempo();
    clearPostPromoVerify();
    blend.active = false;
    blend.progress = 0;
    blend.promoting = false;
    blend.standbyPlaying = false;
    blend.playingSeenAt = 0;
    blend.useBassSwap = false;
    blend.useMashupDsp = false;
    blend.dropImpactFired = false;
    blend.tempoApplied = false;
    const stby = standbyDeck();
    if (stby && stby.ready) {
      resetDeckDsp(stby, true);
      postDeckTrueRate(stby, null, true);
    }
    if (destroyStandby) {
      clearStandbyState(true);
    }
    const act = activeDeck();
    safeCall(act, "unMute");
    resetDeckDsp(act, true);
    postDeckTrueRate(act, null, true);
    applyDeckRate(act, userPlaybackRate);
    setDeckVolume(act, baseVolume100(), true);
  };

  const promoteStandbyDeck = async () => {
    if (blend.promoting || !standbyTrack) return;
    blend.promoting = true;

    clearWarmTimer();
    clearPrecisionBlendTimer();
    clearPostPromoRamp();
    clearPostPromoTempo();
    clearPostPromoVerify();
    stopBlendTimers();
    resetLiveAudioCue();
    testTransitionWaitUntil = 0;
    blend.active = false;
    blend.progress = 0;

    const fromReqId = activeReqId;
    const promotedTrack = standbyTrack;
    const promotedNormScale = sanitizeNormScale(blend.inNormScale || 1.0);
    const promotedTempoApplied = Boolean(blend.tempoApplied);
    const promotedTempoStart = blend.tempoRatio || 1.0;
    const oldDeckIdx = activeIdx;
    const newDeckIdx = 1 - activeIdx;
    const oldDeck = decks[oldDeckIdx];
    const newDeck = decks[newDeckIdx];

    // Silence, reset EQ/HPF/tempo & stop outgoing deck, then IMMEDIATELY destroy its IFrame so only 1 decoder stays in RAM!
    postDeckBlendGain(oldDeck, 0, true);
    postDeckBassDb(oldDeck, 0, true);
    postDeckMidDb(oldDeck, 0, true);
    postDeckHpfHz(oldDeck, 20, true);
    postDeckTrueRate(oldDeck, null, true);
    setDeckVolume(oldDeck, 0, true);
    safeCall(oldDeck, "setPlaybackRate", 1);
    destroyDeck(oldDeckIdx);

    // Promote Deck B -> Active Deck seamlessly at its exact normalized target (zero volume jump!)
    activeIdx = newDeckIdx;
    activeTrack = promotedTrack;
    activePlaybackId = standbyPlaybackId || promotedTrack.id;
    activeCommitted = true;
    activeOutroStartSecs = null;
    lastIdleReportKey = "";
    const curDeckVol = newDeck.lastVol >= 0 ? newDeck.lastVol : baseVolume100(promotedNormScale);
    activeNormScale = promotedNormScale;
    const targetBaseVol = baseVolume100();
    safeCall(newDeck, "unMute");
    resetDeckDsp(newDeck, true);
    setDeckVolume(newDeck, curDeckVol, true);
    forceLowVideoQuality(newDeck);
    if (safeCall(newDeck, "getPlayerState") !== YT_STATES.PLAYING) {
      safeCall(newDeck, "playVideo");
    }

    if (Math.abs(curDeckVol - targetBaseVol) >= 2) {
      const rampStart = performance.now();
      const rampMs = 900;
      postPromoRampTimer = setInterval(() => {
        const p = Math.max(0, Math.min(1, (performance.now() - rampStart) / rampMs));
        const curTarget = baseVolume100();
        const curV = curDeckVol + (curTarget - curDeckVol) * p;
        setDeckVolume(newDeck, curV);
        if (p >= 1.0) {
          clearPostPromoRamp();
          setDeckVolume(newDeck, baseVolume100(), true);
        }
      }, 45);
    } else {
      setDeckVolume(newDeck, targetBaseVol, true);
      postDeckTrueVolume(newDeck, sliderToTrueVol01(targetBaseVol), true);
    }

    if (promotedTempoApplied && Math.abs(promotedTempoStart - 1.0) >= 0.004) {
      // Artifact-free WSOLA glide: at most 8 gentle steps spaced 420ms apart (~3.36s total) so
      // Chromium's time-stretcher NEVER stutters or warbles from rapid playbackRate mutations!
      const totalSteps = 8;
      let stepIdx = 0;
      const startRate = promotedTempoStart;
      postPromoTempoTimer = setInterval(() => {
        if (activeDeck() !== newDeck || !newDeck.ready) {
          clearPostPromoTempo();
          return;
        }
        stepIdx += 1;
        if (stepIdx >= totalSteps) {
          clearPostPromoTempo();
          postDeckTrueRate(newDeck, null, true);
          applyDeckRate(newDeck, userPlaybackRate);
        } else {
          const p = stepIdx / totalSteps;
          const eased = 1.0 - Math.pow(1.0 - p, 3);
          const curRate = startRate + (1.0 - startRate) * eased;
          postDeckTrueRate(newDeck, curRate);
        }
      }, 420);
    } else {
      postDeckTrueRate(newDeck, null, true);
      applyDeckRate(newDeck, userPlaybackRate);
    }

    const pos = Number(safeCall(newDeck, "getCurrentTime")) || 0;
    const dur = Number(safeCall(newDeck, "getDuration")) || promotedTrack.duration_secs || 0;
    resetMidStallWatchdog(pos);
    syncClock(pos, dur, true, promotedTrack.id);

    // Clear standby metadata (do NOT touch newly promoted active deck!)
    standbyTrack = null;
    standbyPlaybackId = null;
    standbyForReqId = 0;
    standbySameAlbum = false;
    standbyIntroEndSecs = 0;
    standbyEntrySecs = 0;
    standbyPlan = null;
    standbyWarmState = "idle";

    try {
      const nextReqId = await invoke("deck_report_promoted", {
        fromRequestId: fromReqId,
        promotedTrackId: promotedTrack.id,
        positionSecs: pos,
        durationSecs: dur,
        activeDeck: newDeck.label,
      });
      // Guard against track-switch race while invoke() was in flight!
      if (typeof nextReqId === "number" && nextReqId > 0 && activeReqId === fromReqId) {
        activeReqId = nextReqId;
      }
    } catch {}

    blend.promoting = false;

    // 1.5s post-promotion safety verification: if the promoted deck failed to start PLAYING,
    // recover immediately via `loadVideoById` + `playVideo()` so a promoted deck NEVER sits silent!
    const verifyReqId = activeReqId;
    const verifyTrack = promotedTrack;
    const verifyVid = activePlaybackId;
    clearPostPromoVerify();
    postPromoVerifyTimer = setTimeout(() => {
      postPromoVerifyTimer = 0;
      if (
        activeReqId !== verifyReqId ||
        blend.active ||
        !activeTrack ||
        activeTrack.id !== verifyTrack.id
      ) {
        return;
      }
      const act = activeDeck();
      if (!act || !act.ready) return;
      const st = safeCall(act, "getPlayerState");
      if (st !== YT_STATES.PLAYING) {
        if (document.hidden || playerBgThrottled || playerGameMode) {
          invoke("pulse_hidden_playback_wake").catch(() => {});
        }
        safeCall(act, "unMute");
        setDeckVolume(act, baseVolume100(), true);
        safeCall(act, "loadVideoById", {
          videoId: verifyVid || verifyTrack.id,
          startSeconds: 0,
          suggestedQuality: targetAudioQuality(),
        });
        safeCall(act, "playVideo");
        forceLowVideoQuality(act);
        applyDeckRate(act, userPlaybackRate);
        wakeDeckPoll(120);
      }
    }, 1500);
  };

  const getEffectiveTrackEnd = (dur) => {
    if (
      standbyPlan &&
      Number.isFinite(standbyPlan.out_point_secs) &&
      standbyPlan.out_point_secs > 15 &&
      standbyPlan.out_point_secs <= dur
    ) {
      return standbyPlan.out_point_secs;
    }
    if (
      isSmartTransitionMode() &&
      typeof activeOutroStartSecs === "number" &&
      activeOutroStartSecs > 20 &&
      activeOutroStartSecs < dur - 1.0
    ) {
      return activeOutroStartSecs;
    }
    return dur;
  };

  const getEffectiveOverlapSecs = () => {
    if (
      standbyPlan &&
      Number.isFinite(standbyPlan.overlap_secs) &&
      standbyPlan.overlap_secs >= 1.5
    ) {
      const maxCap = transitionCfg.mode === "drop_mashup" ? 18.5 : 12.5;
      return Math.max(1.0, Math.min(maxCap, standbyPlan.overlap_secs));
    }
    if (transitionCfg.mode === "drop_mashup") {
      const bars = Number(transitionCfg.mashup_bars) || 12;
      return bars <= 9 ? 9.0 : bars >= 14 ? 14.5 : 12.0;
    }
    return Math.max(1.0, Math.min(12.0, Number(transitionCfg.duration_secs) || 5.0));
  };

  const reParkStandbyIfNeeded = () => {
    if (!standbyTrack || standbyWarmState !== "ready" || blend.active) return;
    const nextEntry = computeStandbyEntrySecs();
    if (Math.abs(nextEntry - standbyEntrySecs) > 0.05) {
      standbyEntrySecs = nextEntry;
      const stby = standbyDeck();
      if (stby && stby.ready) {
        standbyWarmToken += 1;
        parkStandbyDeck(stby, standbyWarmToken, standbyTrack.id);
      }
    }
  };

  const startBlend = (desiredDurationSecs, allowEmergencyWarm = false) => {
    const inDeck = standbyDeck();
    if (
      blend.active ||
      blend.promoting ||
      !standbyTrack ||
      !inDeck ||
      !inDeck.ready ||
      (standbyWarmState !== "ready" && !(allowEmergencyWarm && standbyWarmState === "warming"))
    ) {
      return;
    }
    clearWarmTimer();
    clearPrecisionBlendTimer();
    clearPostPromoRamp();
    clearPostPromoTempo();
    clearNormRamp();
    testTransitionWaitUntil = 0;

    const outDeck = activeDeck();
    const smartMode = isSmartTransitionMode();
    const isDropMashup = transitionCfg.mode === "drop_mashup";

    const planGainScale =
      standbyPlan && Number.isFinite(standbyPlan.in_gain_scale)
        ? Math.max(0.72, Math.min(1.18, standbyPlan.in_gain_scale))
        : 1.0;
    const planNormScale =
      standbyPlan && Number.isFinite(standbyPlan.in_norm_scale)
        ? sanitizeNormScale(standbyPlan.in_norm_scale)
        : 1.0;
    const planTempoRatio =
      smartMode && standbyPlan && Number.isFinite(standbyPlan.tempo_ratio)
        ? standbyPlan.tempo_ratio
        : 1.0;
    const applyTempo =
      Math.abs(userPlaybackRate - 1.0) < 0.01 && supportsFinePlaybackRate(inDeck, planTempoRatio);

    // For Drop Mashup Phase 3: align Bass Slam onto Track B's detected `in_drop_secs` FIRST,
    // falling back to `in_first_vocal_secs` or default `0.70`!
    let verseCutT = 0.7;
    if (isDropMashup && standbyPlan && desiredDurationSecs > 5.5) {
      let alignedDrop = false;
      if (typeof standbyPlan.in_drop_secs === "number" && Number.isFinite(standbyPlan.in_drop_secs)) {
        const dropOffset = standbyPlan.in_drop_secs - standbyEntrySecs;
        if (dropOffset >= 3.0 && dropOffset <= desiredDurationSecs * 0.92) {
          verseCutT = Math.max(0.62, Math.min(0.82, dropOffset / desiredDurationSecs));
          alignedDrop = true;
        }
      }
      if (
        !alignedDrop &&
        typeof standbyPlan.in_first_vocal_secs === "number" &&
        Number.isFinite(standbyPlan.in_first_vocal_secs)
      ) {
        const vocalOffset = standbyPlan.in_first_vocal_secs - standbyEntrySecs;
        if (vocalOffset > 3.5 && vocalOffset < desiredDurationSecs * 0.94) {
          verseCutT = Math.max(0.66, Math.min(0.8, vocalOffset / desiredDurationSecs - 0.04));
        }
      }
    }

    blend.active = true;
    blend.desiredDurationMs = Math.max(800, Math.round(desiredDurationSecs * 1000));
    blend.durationMs = blend.desiredDurationMs;
    blend.mode = transitionCfg.mode || "automix";
    blend.automixStyle = (standbyPlan && standbyPlan.automix_style) || "phrase_handoff";
    blend.useBassSwap =
      blend.mode === "automix" && transitionCfg.automix_bass_swap !== false && !playerGameMode;
    blend.useMashupDsp =
      isDropMashup && transitionCfg.automix_bass_swap !== false && !playerGameMode;
    blend.dropImpactFired = false;
    blend.mashupCurve =
      (standbyPlan && standbyPlan.mashup_curve) || transitionCfg.mashup_curve || "drop_mashup";
    blend.verseCutT = verseCutT;
    blend.inGainScale = planGainScale;
    blend.inNormScale = planNormScale;
    blend.tempoRatio = applyTempo ? planTempoRatio : userPlaybackRate;
    blend.tempoApplied = applyTempo;
    blend.progress = 0;
    blend.standbyPlaying = false;
    blend.playingSeenAt = 0;
    blend.playIssuedAt = performance.now();
    blend.waitSince = blend.playIssuedAt;
    blend.startedAt = 0;

    if (blend.useBassSwap) {
      const initAmx = smartAutomixCurve(0, blend.automixStyle);
      postDeckBassDb(outDeck, initAmx.bassOutDb, true);
      postDeckMidDb(outDeck, 0, true);
      postDeckHpfHz(outDeck, 20, true);
      postDeckBassDb(inDeck, initAmx.bassInDb, true);
      postDeckMidDb(inDeck, 0, true);
      postDeckHpfHz(inDeck, 20, true);
      postDeckBlendGain(inDeck, 0, true);
    } else if (blend.useMashupDsp) {
      const initDm = dropMashupCurve(0, blend.mashupCurve, blend.verseCutT);
      postDeckBassDb(outDeck, initDm.bassOutDb, true);
      postDeckMidDb(outDeck, initDm.midOutDb, true);
      postDeckHpfHz(outDeck, initDm.hpfOutHz, true);
      postDeckBassDb(inDeck, initDm.bassInDb, true);
      postDeckMidDb(inDeck, initDm.midInDb, true);
      postDeckHpfHz(inDeck, initDm.hpfInHz, true);
      postDeckBlendGain(inDeck, 0, true);
    } else {
      resetDeckDsp(outDeck, true);
      resetDeckDsp(inDeck, true);
      postDeckBlendGain(inDeck, 0, true);
    }

    let neededPreSeek = false;

    const scheduleNext = () => {
      if (!blend.active) return;
      if (document.hidden || playerBgThrottled) {
        blend.timerId = setTimeout(() => {
          blend.timerId = 0;
          step(performance.now());
        }, 40);
      } else {
        blend.rafId = requestAnimationFrame((ts) => {
          blend.rafId = 0;
          step(ts);
        });
      }
    };

    const step = (now) => {
      if (!blend.active) return;

      const outState = safeCall(outDeck, "getPlayerState");
      const outPos = Number(safeCall(outDeck, "getCurrentTime")) || 0;
      const outDur = Number(safeCall(outDeck, "getDuration")) || (activeTrack && activeTrack.duration_secs) || 0;
      const outEffectiveEnd = getEffectiveTrackEnd(outDur);
      const outRem = outDur > 0 ? Math.max(0, outEffectiveEnd - outPos) : 0;

      if (!blend.standbyPlaying) {
        const inState = safeCall(inDeck, "getPlayerState");
        const inPos = Number(safeCall(inDeck, "getCurrentTime")) || 0;

        if (inState === YT_STATES.PLAYING) {
          if (!blend.playingSeenAt) blend.playingSeenAt = now;
          const nearCue = !neededPreSeek || Math.abs(inPos - standbyEntrySecs) <= 1.2 || now - blend.playingSeenAt >= 140;
          const timeAdvanced = nearCue && (inPos > blend.inBaselinePos + 0.02 || now - blend.playingSeenAt >= 75);
          if (timeAdvanced) {
            blend.standbyPlaying = true;
            blend.startedAt = now;
            // Measure actual end-to-end wake latency (handshake + playVideo onset) for next beat-snap!
            if (blend.playIssuedAt > 0) {
              const actualWake = Math.max(90, Math.min(420, now - blend.playIssuedAt));
              estimatedDeckWakeMs = estimatedDeckWakeMs * 0.65 + actualWake * 0.35;
            }
            // Deck B is ALREADY unmuted at volume 0 from the paused handshake — NEVER call unMute() here!
            inDeck.lastVol = -1;
            setDeckVolume(inDeck, 0, true);
            if (outDur > 0 && outRem > 0.6) {
              blend.durationMs = Math.max(700, Math.min(blend.desiredDurationMs, Math.round(outRem * 1000)));
            }
          }
        }

        if (!blend.standbyPlaying) {
          if (outState === YT_STATES.ENDED || (outDur > 0 && outDur - outPos <= 0.25)) {
            promoteStandbyDeck();
            return;
          }
          setDeckVolume(inDeck, 0, true);
          scheduleNext();
          return;
        }
      }

      const elapsedMs = Math.max(0, now - blend.startedAt);
      const t = Math.max(0, Math.min(1, elapsedMs / blend.durationMs));
      blend.progress = t;

      // Crisp 120ms anti-click micro-ramp on Deck B entry (never mutes the opening bars!)
      const entryRamp = Math.min(1, elapsedMs / 120);

      const outBaseVol = baseVolume100();
      // Target Deck B smoothly toward its own loudness-normalized volume (zero volume jump on promotion!)
      const inTargetVol = loudnessNormEnabled
        ? baseVolume100(blend.inNormScale)
        : Math.min(100, outBaseVol * (blend.inGainScale || 1.0));

      if (blend.mode === "automix") {
        // Spotify-Grade Automix: strict Equal-Power Headroom (`sqrt(eOut^2 + eIn^2) <= 1.0`) + audio-rate GainNode + Bass-Swap EQ!
        const { gOut, gIn, bassOutDb, bassInDb } = smartAutomixCurve(t, blend.automixStyle);
        let eOut = gOut;
        let eIn = gIn * entryRamp;
        const norm = Math.sqrt(eOut * eOut + eIn * eIn);
        if (norm > 1.0) {
          eOut /= norm;
          eIn /= norm;
        }
        const overlapEnergy = Math.min(eOut, eIn);
        const ceiling = 1.0 - overlapEnergy * 0.04;

        setDeckBlendGain(outDeck, eOut * ceiling, outBaseVol);
        // Force initial 250ms writes on Deck B so a stale cache can NEVER skip low fade steps!
        setDeckBlendGain(inDeck, eIn * ceiling, inTargetVol, elapsedMs < 250);
        if (blend.useBassSwap) {
          postDeckBassDb(outDeck, bassOutDb);
          postDeckBassDb(inDeck, bassInDb);
        }
      } else if (blend.mode === "drop_mashup") {
        // Pro 3-Band DJ Isolator Drop Mashup: strict Equal-Power Headroom + audio-rate GainNode + 3-band EQ + Soft-Limiter!
        const { gOut, gIn, bassOutDb, bassInDb, midOutDb, midInDb, hpfOutHz, hpfInHz } = dropMashupCurve(
          t,
          blend.mashupCurve,
          blend.verseCutT
        );
        let eOut = gOut;
        let eIn = gIn * entryRamp;
        const norm = Math.sqrt(eOut * eOut + eIn * eIn);
        if (norm > 1.0) {
          eOut /= norm;
          eIn /= norm;
        }
        const overlapEnergy = Math.min(eOut, eIn);
        const ceiling = 1.0 - overlapEnergy * 0.04;

        setDeckBlendGain(outDeck, eOut * ceiling, outBaseVol);
        setDeckBlendGain(inDeck, eIn * ceiling, inTargetVol, elapsedMs < 250);
        if (blend.useMashupDsp) {
          postDeckBassDb(outDeck, bassOutDb);
          postDeckBassDb(inDeck, bassInDb);
          postDeckMidDb(outDeck, midOutDb);
          postDeckMidDb(inDeck, midInDb);
          postDeckHpfHz(outDeck, hpfOutHz);
          postDeckHpfHz(inDeck, hpfInHz);
        }
        if (t >= blend.verseCutT && !blend.dropImpactFired) {
          blend.dropImpactFired = true;
          try {
            window.dispatchEvent(
              new CustomEvent("ytm-drop-impact", { detail: { style: blend.mashupCurve } })
            );
          } catch {}
        }
      } else {
        const { gOut, gIn } = classicCrossfadeCurve(t);

        // Continuous Dual-Deck Combined-Energy Headroom Ducking:
        // Pure trigonometric Equal-Power Crossfade (`cos/sin`) already satisfies `gOut^2 + gIn^2 = 1.0`
        // so it uses only a whisper of headroom (`0.05`) to avoid any midpoint `-3 dB` dip.
        const effectiveInGain = gIn * entryRamp;
        const overlapEnergy = Math.min(gOut, effectiveInGain);
        const duck = 1.0 - overlapEnergy * 0.05;
        const vOut = perceptualGainToYtVol(gOut, outBaseVol) * duck;
        const vIn = perceptualGainToYtVol(effectiveInGain, inTargetVol) * duck;

        setDeckVolume(outDeck, vOut);
        // Force initial 250ms volume writes on Deck B so a stale lastVol cache can NEVER skip low fade steps!
        setDeckVolume(inDeck, vIn, elapsedMs < 250);
      }

      if (t >= 1.0 || outState === YT_STATES.ENDED) {
        postDeckBlendGain(outDeck, 0, true);
        if (blend.useBassSwap || blend.useMashupDsp) {
          resetDeckDsp(inDeck, true);
        } else {
          postDeckBlendGain(inDeck, 1, true);
        }
        setDeckVolume(outDeck, 0);
        setDeckVolume(inDeck, inTargetVol, true);
        promoteStandbyDeck();
        return;
      }

      scheduleNext();
    };

    // CRITICAL FIX #1 — Paused Unmute-Then-Zero Handshake:
    // Calling `unMute()` on a PLAYING YouTube IFrame restores volume to 100% for 30-80ms ("slap").
    // Instead, unmute + force volume 0 + set tempo lock strictly while Deck B is PAUSED, confirm
    // `isMuted() === false` AND `getVolume() === 0` (max 90ms poll), and ONLY THEN seek & call `playVideo()`!
    if (safeCall(inDeck, "getPlayerState") === YT_STATES.PLAYING) {
      safeCall(inDeck, "pauseVideo");
    }
    if (applyTempo) {
      postDeckTrueRate(inDeck, blend.tempoRatio, true);
    } else {
      postDeckTrueRate(inDeck, null, true);
      applyDeckRate(inDeck, userPlaybackRate);
    }
    safeCall(inDeck, "unMute");
    inDeck.lastVol = -1;
    setDeckVolume(inDeck, 0, true);

    const launchDeckBPlayback = () => {
      if (!blend.active) return;
      inDeck.lastVol = -1;
      setDeckVolume(inDeck, 0, true);

      // Pre-Blend Position Assertion: if parked Deck B ever drifted > 0.65s from `standbyEntrySecs`,
      // re-seek cleanly at volume 0 BEFORE launching so Track B ALWAYS enters at the exact cue point!
      const curInPos = Number(safeCall(inDeck, "getCurrentTime")) || 0;
      neededPreSeek = Math.abs(curInPos - standbyEntrySecs) > 0.65;
      if (neededPreSeek) {
        safeCall(inDeck, "seekTo", standbyEntrySecs, true);
        blend.inBaselinePos = standbyEntrySecs;
      } else {
        blend.inBaselinePos = curInPos;
      }

      const curInState = safeCall(inDeck, "getPlayerState");
      if (curInState !== YT_STATES.PLAYING) {
        safeCall(inDeck, "playVideo");
      }
      scheduleNext();
    };

    const handshakeStart = performance.now();
    let handshakePolls = 0;
    blend.unmuteTimerId = setInterval(() => {
      if (!blend.active) {
        if (blend.unmuteTimerId) {
          clearInterval(blend.unmuteTimerId);
          blend.unmuteTimerId = 0;
        }
        return;
      }
      handshakePolls += 1;
      const isM = safeCall(inDeck, "isMuted");
      const curV = Number(safeCall(inDeck, "getVolume")) || 0;
      if (isM !== false) {
        safeCall(inDeck, "unMute");
      }
      if (curV !== 0 || isM !== false) {
        inDeck.lastVol = -1;
        setDeckVolume(inDeck, 0, true);
      }

      const confirmedSilentUnmuted = handshakePolls >= 1 && isM === false && curV === 0;
      if (confirmedSilentUnmuted || performance.now() - handshakeStart >= 90) {
        clearInterval(blend.unmuteTimerId);
        blend.unmuteTimerId = 0;
        launchDeckBPlayback();
      }
    }, 15);
  };

  const handleDeckStateChange = (deckIndex, ytState) => {
    const isActive = deckIndex === activeIdx;
    const deck = decks[deckIndex];

    if (ytState === YT_STATES.PLAYING || ytState === YT_STATES.BUFFERING || ytState === YT_STATES.CUED) {
      forceLowVideoQuality(deck);
    }

    if (isActive) {
      lastIdleReportKey = "";
      wakeDeckPoll(40);
      if (ytState === YT_STATES.PLAYING) {
        clearHiddenLoadWatchdog();
        clearStallWatchdog();
        if (!postPromoRampTimer) {
          applyDeckRate(deck, userPlaybackRate);
        }
        if (!blend.active && !postPromoRampTimer) {
          postDeckTrueVolume(deck, sliderToTrueVol01(baseVolume100()), true);
        }
        if (!activeCommitted && activeReqId > 0 && !coalesceLoadTimer) {
          activeCommitted = true;
          const dur = Number(safeCall(deck, "getDuration")) || (activeTrack && activeTrack.duration_secs) || 0;
          safeCall(deck, "unMute");
          setDeckVolume(deck, baseVolume100(), true);
          invoke("deck_report_active", {
            requestId: activeReqId,
            durationSecs: dur,
            activeDeck: deck.label,
          }).catch(() => {});
        }
      } else if (ytState === YT_STATES.PAUSED) {
        clearStallWatchdog();
      } else if (ytState === YT_STATES.ENDED) {
        clearStallWatchdog();
        if (blend.active && standbyTrack) {
          promoteStandbyDeck();
        } else if (document.hidden || playerBgThrottled || playerGameMode) {
          // While hidden in Tray or Game Mode, NEVER promote an unverified standby iframe —
          // route cleanly through `deck_report_ended` -> `LoadTrack` + `pulse_main_controller_for_deck_load`!
          clearStandbyState(true);
          if (activeReqId > 0) {
            reportActiveEndedIfNeeded();
          }
        } else if (standbyTrack && standbyWarmState !== "idle" && !repeatOne && standbyDeck().ready) {
          promoteStandbyDeck();
        } else if (activeReqId > 0) {
          reportActiveEndedIfNeeded();
        }
      }
    } else {
      if (!blend.active) {
        safeCall(deck, "mute");
        postDeckTrueVolume(deck, 0, true);
        setDeckVolume(deck, 0, true);
        // Hard Parked-Deck Anti-Drift Guard: YouTube IFrame sometimes auto-resumes after `seekTo()`.
        // Immediately re-pause parked Deck B and re-seek once if it ever drifted > 0.6s!
        if (standbyWarmState === "ready" && ytState === YT_STATES.PLAYING) {
          safeCall(deck, "pauseVideo");
          const curPos = Number(safeCall(deck, "getCurrentTime")) || 0;
          if (
            Math.abs(curPos - standbyEntrySecs) > 0.6 &&
            !standbyReparkInFlight &&
            standbyTrack
          ) {
            standbyReparkInFlight = true;
            standbyWarmToken += 1;
            parkStandbyDeck(deck, standbyWarmToken, standbyTrack.id);
          }
        }
      } else if (ytState === YT_STATES.PLAYING && !blend.playingSeenAt) {
        blend.playingSeenAt = performance.now();
      }
    }
  };

  const errorCodeReason = (code) => {
    switch (code) {
      case 2:
        return "Invalid track ID";
      case 5:
        return "HTML5 playback error";
      case 100:
        return "Track not found or removed";
      case 101:
      case 150:
        return "Embedding disabled by rights holder";
      case 153:
        return "Embed referrer rejected";
      default:
        return `Player error ${code}`;
    }
  };

  const handleDeckError = (deckIndex, code) => {
    const errCode = Number(code) || 150;
    if (deckIndex !== activeIdx) {
      const failedStbyTrack = standbyTrack;
      const failedStbyVid = standbyPlaybackId || (failedStbyTrack && failedStbyTrack.id) || "";
      const stbyReqId = standbyForReqId || activeReqId;
      clearStandbyState(true);
      if ((errCode === 101 || errCode === 150) && failedStbyTrack && stbyReqId > 0) {
        invoke("deck_report_embed_error", {
          requestId: stbyReqId,
          trackId: failedStbyTrack.id,
          failedVideoId: failedStbyVid,
          code: errCode,
          reason: errorCodeReason(errCode),
          isStandby: true,
        }).catch(() => {});
      }
      return;
    }
    // Connection-drop resilience: if the browser is offline, preserve track & position cleanly
    // instead of skipping tracks or crashing!
    if (navigator.onLine === false) {
      if (activeTrack) {
        const curPos = Number(safeCall(activeDeck(), "getCurrentTime")) || lastKnownGoodPos || 0;
        lastKnownGoodPos = curPos;
        wasPlayingBeforeOffline = true;
        offlineRecoveryPending = true;
        window.dispatchEvent(
          new CustomEvent("ytm-connection-status", {
            detail: { online: false, trackTitle: activeTrack.title, pos: curPos },
          })
        );
      }
      return;
    }
    abortBlend(true);
    if (activeReqId > 0 && activeTrack) {
      invoke("deck_report_embed_error", {
        requestId: activeReqId,
        trackId: activeTrack.id,
        failedVideoId: activePlaybackId || activeTrack.id,
        code: errCode,
        reason: errorCodeReason(errCode),
        isStandby: false,
      }).catch(() => {});
    }
  };

  // Coalesce rapid consecutive `load_track` commands (0 ms instant execution on first click;
  // subsequent taps within < 140 ms coalesce via a single 110 ms timer so rapid Next/Prev mashing
  // issues only the final `loadVideoById()` instead of hammering YouTube's iframe!).
  let lastLoadTrackAtMs = 0;
  let coalesceLoadTimer = 0;
  let pendingCoalescedLoadCmd = null;

  const clearCoalescedLoad = () => {
    if (coalesceLoadTimer) {
      clearTimeout(coalesceLoadTimer);
      coalesceLoadTimer = 0;
    }
    pendingCoalescedLoadCmd = null;
  };

  // ── Native Zero-Video Android Audio Engine (`window.YtmAndroidAudio`) + Automatic IFrame Fallback ──
  // Guarded behind explicit opt-in (`window.__ytmEnableExperimentalNativeAudio === true`) so Android
  // defaults cleanly to the official PO-Token-authenticated YouTube IFrame Deck A with zero 1 MB 403 restarts.
  const hasNativeAndroidAudio = () =>
    Boolean(
      typeof window !== "undefined" &&
        window.__ytmEnableExperimentalNativeAudio === true &&
        isAndroidPlatform &&
        window.YtmAndroidAudio &&
        typeof window.YtmAndroidAudio.load === "function"
    );

  let nativeModeActive = false;
  let nativeLoadToken = 0;
  let nativeLastLoadCmd = null;
  let nativePollTimer = 0;
  let nativeIdleReportKey = "";
  const nativeFallbackReqIds = new Set();

  const stopNativePoll = () => {
    if (nativePollTimer) {
      clearTimeout(nativePollTimer);
      nativePollTimer = 0;
    }
  };

  const nativeVolume01 = () => sliderToTrueVol01(baseVolume100());

  const readNativeState = () => {
    if (!hasNativeAndroidAudio()) return null;
    try {
      const raw = window.YtmAndroidAudio.getStateJson();
      return raw ? JSON.parse(raw) : null;
    } catch {
      return null;
    }
  };

  const wakeNativePoll = (delayMs = 350) => {
    if (nativePollTimer || !nativeModeActive || activeReqId === 0 || !activeTrack) return;
    nativePollTimer = setTimeout(runNativePollTick, delayMs);
  };

  function runNativePollTick() {
    nativePollTimer = 0;
    if (!nativeModeActive || activeReqId === 0 || !activeTrack) return;
    const st = readNativeState();
    if (!st || Number(st.reqId) !== activeReqId) return;

    const pos = Math.max(0, Number(st.positionSecs) || 0);
    const dur = Math.max(0, Number(st.durationSecs) || activeTrack.duration_secs || 0);
    const isPlaying = st.state === "playing";
    const isBuffering = st.state === "loading" || (!activeCommitted && activeAutoplayExpected);

    if (pos > 0.25) lastKnownGoodPos = pos;
    syncClock(pos, dur, isPlaying, activeTrack.id);

    const shouldKeepPolling = isPlaying || isBuffering;
    if (!shouldKeepPolling) {
      const idleKey = `${activeReqId}:${Math.round(pos * 4)}:${st.state}`;
      if (idleKey === nativeIdleReportKey) return;
      nativeIdleReportKey = idleKey;
    } else {
      nativeIdleReportKey = "";
    }

    invoke("deck_report_progress", {
      requestId: activeReqId,
      positionSecs: pos,
      durationSecs: dur,
      isPlaying,
      isBuffering,
      transitionActive: false,
      transitionProgress: 0,
      activeDeck: "A",
    }).catch(() => {});

    if (shouldKeepPolling) {
      const nextMs = document.hidden || playerBgThrottled ? 750 : 350;
      wakeNativePoll(nextMs);
    }
  }

  const fallbackToIframeForCurrentTrack = (cmd, reason) => {
    if (!cmd || activeReqId !== cmd.request_id) return;
    if (nativeFallbackReqIds.has(cmd.request_id)) return;
    nativeFallbackReqIds.add(cmd.request_id);
    if (nativeFallbackReqIds.size > 32) {
      nativeFallbackReqIds.clear();
      nativeFallbackReqIds.add(cmd.request_id);
    }
    stopNativePoll();
    nativeModeActive = false;
    try {
      if (hasNativeAndroidAudio()) window.YtmAndroidAudio.stop();
    } catch {}
    activeReady = Boolean(activeDeck() && activeDeck().ready);
    const resumeSecs = Math.max(
      Number(cmd.start_secs) || 0,
      Math.floor(Number(deckClock.positionSecs) || 0),
      Math.floor(Number(lastKnownGoodPos) || 0)
    );
    console.warn("[YTM NativeAudio] Falling back to YouTube IFrame:", reason, "at", resumeSecs, "s");
    executeCommand({ ...cmd, start_secs: resumeSecs, __forceIframe: true, __coalesced: true });
  };

  window.__ytmNativeAudioEvent = (ev) => {
    if (!nativeModeActive || !ev || Number(ev.reqId) !== activeReqId) return;
    const type = String(ev.type || "");
    const pos = Math.max(0, Number(ev.positionSecs) || 0);
    const dur = Math.max(0, Number(ev.durationSecs) || (activeTrack && activeTrack.duration_secs) || 0);

    if (type === "playing") {
      nativeIdleReportKey = "";
      if (!activeCommitted) {
        activeCommitted = true;
        invoke("deck_report_active", {
          requestId: activeReqId,
          durationSecs: dur,
          activeDeck: "A",
        }).catch(() => {});
      }
      syncClock(pos, dur, true, activeTrack ? activeTrack.id : undefined);
      invoke("deck_report_progress", {
        requestId: activeReqId,
        positionSecs: pos,
        durationSecs: dur,
        isPlaying: true,
        isBuffering: false,
        transitionActive: false,
        transitionProgress: 0,
        activeDeck: "A",
      }).catch(() => {});
      wakeNativePoll(350);
    } else if (type === "paused") {
      stopNativePoll();
      syncClock(pos, dur, false, activeTrack ? activeTrack.id : undefined);
      invoke("deck_report_progress", {
        requestId: activeReqId,
        positionSecs: pos,
        durationSecs: dur,
        isPlaying: false,
        isBuffering: false,
        transitionActive: false,
        transitionProgress: 0,
        activeDeck: "A",
      }).catch(() => {});
    } else if (type === "buffering") {
      syncClock(pos, dur, false, activeTrack ? activeTrack.id : undefined);
      invoke("deck_report_progress", {
        requestId: activeReqId,
        positionSecs: pos,
        durationSecs: dur,
        isPlaying: false,
        isBuffering: true,
        transitionActive: false,
        transitionProgress: 0,
        activeDeck: "A",
      }).catch(() => {});
      wakeNativePoll(350);
    } else if (type === "ended") {
      stopNativePoll();
      syncClock(dur || pos, dur, false, activeTrack ? activeTrack.id : undefined);
      reportActiveEndedIfNeeded();
    } else if (type === "error") {
      stopNativePoll();
      if (nativeLastLoadCmd && nativeLastLoadCmd.request_id === activeReqId) {
        fallbackToIframeForCurrentTrack(nativeLastLoadCmd, ev.message || `MediaPlayer ${ev.code || ""}`);
      } else if (activeTrack) {
        invoke("deck_report_embed_error", {
          requestId: activeReqId,
          trackId: activeTrack.id,
          failedVideoId: activePlaybackId || activeTrack.id,
          code: Number(ev.code) || 150,
          reason: String(ev.message || "native_audio_error"),
          isStandby: false,
        }).catch(() => {});
      }
    }
  };

  const loadTrackNativeAndroid = (cmd) => {
    const nowLoadMs = performance.now();
    activeAutoplayExpected = cmd.autoplay !== false;
    if (!cmd.__coalesced) {
      if (coalesceLoadTimer || (lastLoadTrackAtMs > 0 && nowLoadMs - lastLoadTrackAtMs < 140)) {
        activeReqId = cmd.request_id;
        activeTrack = cmd.track;
        activePlaybackId = cmd.playback_video_id || cmd.track.id;
        activeCommitted = false;
        pendingCoalescedLoadCmd = cmd;
        lastLoadTrackAtMs = nowLoadMs;
        if (coalesceLoadTimer) clearTimeout(coalesceLoadTimer);
        coalesceLoadTimer = setTimeout(() => {
          coalesceLoadTimer = 0;
          const finalCmd = pendingCoalescedLoadCmd;
          pendingCoalescedLoadCmd = null;
          if (finalCmd) executeCommand({ ...finalCmd, __coalesced: true });
        }, 110);
        return;
      }
      clearCoalescedLoad();
    }
    lastLoadTrackAtMs = nowLoadMs;

    // Ensure any previously mounted fallback IFrame deck is completely stopped & silent.
    stopDeckPoll();
    clearHiddenLoadWatchdog();
    clearStallWatchdog();
    abortBlend(true);
    if (decks[0] && decks[0].player && decks[0].ready) safeCall(decks[0], "stopVideo");
    if (decks[1] && decks[1].player && decks[1].ready) safeCall(decks[1], "stopVideo");

    const startSeconds = Math.max(0, Number(cmd.start_secs) || 0);
    masterVol = typeof cmd.volume === "number" ? cmd.volume : masterVol;
    muted = Boolean(cmd.muted);
    if (typeof cmd.loudness_norm_enabled === "boolean") {
      loudnessNormEnabled = cmd.loudness_norm_enabled;
    }
    if (!loudnessNormEnabled) {
      activeNormScale = 1.0;
    } else if (typeof cmd.norm_gain_scale === "number") {
      activeNormScale = sanitizeNormScale(cmd.norm_gain_scale);
    }
    if (typeof cmd.playback_rate === "number") {
      userPlaybackRate = sanitizePlaybackRate(cmd.playback_rate);
      deckClock.playbackRate = userPlaybackRate;
    }

    stopNativePoll();
    nativeModeActive = true;
    nativeLastLoadCmd = cmd;
    nativeIdleReportKey = "";
    offlineRecoveryPending = false;
    lastKnownGoodPos = startSeconds;
    activeReqId = cmd.request_id;
    activeTrack = cmd.track;
    activePlaybackId = cmd.playback_video_id || cmd.track.id;
    activeCommitted = false;
    activeOutroStartSecs = null;
    endedReportedReqId = 0;
    syncClock(startSeconds, cmd.track.duration_secs || 0, false, cmd.track.id);

    const token = ++nativeLoadToken;
    const reqId = cmd.request_id;
    const videoId = activePlaybackId;

    invoke("resolve_direct_audio_stream", { videoId })
      .then((stream) => {
        if (token !== nativeLoadToken || activeReqId !== reqId || !nativeModeActive) return;
        if (!stream || !stream.url) {
          fallbackToIframeForCurrentTrack(cmd, "empty_stream_url");
          return;
        }
        window.YtmAndroidAudio.load(
          reqId,
          stream.url,
          stream.user_agent || "",
          Number(stream.content_length) || 0,
          startSeconds,
          Boolean(activeAutoplayExpected),
          nativeVolume01(),
          userPlaybackRate
        );
        if (activeAutoplayExpected) {
          wakeNativePoll(300);
        }
      })
      .catch((err) => {
        if (token !== nativeLoadToken || activeReqId !== reqId || !nativeModeActive) return;
        fallbackToIframeForCurrentTrack(cmd, String(err || "resolve_failed"));
      });
  };

  const executeCommand = (cmd) => {
    if (!cmd || !cmd.kind) return;

    // Native Android Audio Primary Engine (zero YouTube IFrame / zero 480x480 video decode!)
    if (hasNativeAndroidAudio()) {
      if (
        cmd.kind === "load_track" &&
        !cmd.__forceIframe &&
        !nativeFallbackReqIds.has(cmd.request_id)
      ) {
        loadTrackNativeAndroid(cmd);
        return;
      }
      if (nativeModeActive) {
        switch (cmd.kind) {
          case "set_playing": {
            nativeIdleReportKey = "";
            activeAutoplayExpected = Boolean(cmd.playing);
            if (cmd.playing) {
              window.YtmAndroidAudio.setVolume(nativeVolume01());
              window.YtmAndroidAudio.play();
              wakeNativePoll(200);
            } else {
              stopNativePoll();
              window.YtmAndroidAudio.pause();
              const st = readNativeState();
              const pos = st ? Math.max(0, Number(st.positionSecs) || 0) : deckClock.positionSecs;
              syncClock(pos, deckClock.durationSecs, false);
            }
            return;
          }
          case "seek": {
            nativeIdleReportKey = "";
            const pos = Math.max(0, Number(cmd.position_secs) || 0);
            syncClock(pos, deckClock.durationSecs, deckClock.isPlaying);
            window.YtmAndroidAudio.seekTo(pos);
            if (deckClock.isPlaying) {
              wakeNativePoll(150);
            } else {
              invoke("deck_report_progress", {
                requestId: activeReqId,
                positionSecs: pos,
                durationSecs: deckClock.durationSecs,
                isPlaying: false,
                isBuffering: false,
                transitionActive: false,
                transitionProgress: 0,
                activeDeck: "A",
              }).catch(() => {});
            }
            return;
          }
          case "set_volume": {
            masterVol = typeof cmd.volume === "number" ? cmd.volume : masterVol;
            muted = Boolean(cmd.muted);
            window.YtmAndroidAudio.setVolume(nativeVolume01());
            return;
          }
          case "set_loudness_norm": {
            loudnessNormEnabled = Boolean(cmd.enabled);
            activeNormScale = loudnessNormEnabled ? sanitizeNormScale(cmd.active_gain_scale) : 1.0;
            window.YtmAndroidAudio.setVolume(nativeVolume01());
            return;
          }
          case "set_playback_rate": {
            userPlaybackRate = sanitizePlaybackRate(cmd.rate);
            deckClock.playbackRate = userPlaybackRate;
            window.YtmAndroidAudio.setPlaybackRate(userPlaybackRate);
            return;
          }
          case "stop": {
            clearCoalescedLoad();
            stopNativePoll();
            activeAutoplayExpected = false;
            nativeIdleReportKey = "";
            window.YtmAndroidAudio.stop();
            syncClock(0, 0, false);
            return;
          }
          case "cue_standby":
          case "clear_standby":
          case "abort_transition":
          case "set_active_segments":
            return;
          case "set_transition_config":
            if (cmd.config) transitionCfg = { ...transitionCfg, ...cmd.config };
            return;
          case "set_repeat_one":
            repeatOne = Boolean(cmd.repeat_one);
            return;
          case "set_data_saver":
            dataSaverEnabled = Boolean(cmd.enabled);
            if (cmd.quality_preset) qualityPreset = String(cmd.quality_preset);
            if (cmd.codec_pref) codecPref = String(cmd.codec_pref);
            return;
          default:
            break;
        }
      }
    }

    if (!activeReady) {
      if (cmd.kind === "load_track") {
        pendingQueue = pendingQueue.filter((c) => c.kind !== "load_track" && c.kind !== "abort_transition");
      }
      pendingQueue.push(cmd);
      const isPlaybackTrigger =
        cmd.kind === "load_track" ||
        (cmd.kind === "set_playing" && Boolean(cmd.playing)) ||
        cmd.kind === "seek" ||
        cmd.kind === "cue_standby";
      if (isPlaybackTrigger) {
        ensurePrimaryDeckRequested();
      }
      return;
    }

    switch (cmd.kind) {
      case "load_track": {
        const nowLoadMs = performance.now();
        activeAutoplayExpected = Boolean(cmd.autoplay);
        if (!cmd.__coalesced) {
          if (coalesceLoadTimer || (lastLoadTrackAtMs > 0 && nowLoadMs - lastLoadTrackAtMs < 140)) {
            // Advance activeReqId/activeTrack/activeCommitted IMMEDIATELY so any in-flight
            // `YT_STATES.PLAYING` from the previous track can NEVER falsely commit!
            activeReqId = cmd.request_id;
            activeTrack = cmd.track;
            activePlaybackId = cmd.playback_video_id || cmd.track.id;
            activeCommitted = false;
            pendingCoalescedLoadCmd = cmd;
            lastLoadTrackAtMs = nowLoadMs;
            clearHiddenLoadWatchdog();
            clearStallWatchdog();
            if (coalesceLoadTimer) clearTimeout(coalesceLoadTimer);
            coalesceLoadTimer = setTimeout(() => {
              coalesceLoadTimer = 0;
              const finalCmd = pendingCoalescedLoadCmd;
              pendingCoalescedLoadCmd = null;
              if (finalCmd) {
                executeCommand({ ...finalCmd, __coalesced: true });
              }
            }, 110);
            break;
          }
          clearCoalescedLoad();
        }
        const prevLoadMs = lastLoadTrackAtMs;
        lastLoadTrackAtMs = nowLoadMs;
        const isRapidSkip = prevLoadMs > 0 && nowLoadMs - prevLoadMs < 5000;

        const startSeconds = Math.max(0, Number(cmd.start_secs) || 0);
        masterVol = typeof cmd.volume === "number" ? cmd.volume : masterVol;
        muted = Boolean(cmd.muted);
        if (typeof cmd.loudness_norm_enabled === "boolean") {
          loudnessNormEnabled = cmd.loudness_norm_enabled;
        }
        if (!loudnessNormEnabled) {
          activeNormScale = 1.0;
        } else if (typeof cmd.norm_gain_scale === "number") {
          activeNormScale = sanitizeNormScale(cmd.norm_gain_scale);
        }
        if (typeof cmd.playback_rate === "number") {
          userPlaybackRate = sanitizePlaybackRate(cmd.playback_rate);
          deckClock.playbackRate = userPlaybackRate;
        }
        clearNormRamp();
        resetLiveAudioCue();
        offlineRecoveryPending = false;
        lastKnownGoodPos = startSeconds;
        lastIdleReportKey = "";

        // FAST-PATH: If standby Deck B ALREADY warm-buffered this exact track, promote it
        // immediately and destroy the old outgoing deck!
        const stby = standbyDeck();
        if (
          cmd.autoplay &&
          standbyTrack &&
          standbyTrack.id === cmd.track.id &&
          standbyWarmState === "ready" &&
          stby &&
          stby.ready
        ) {
          stopBlendTimers();
          clearWarmTimer();
          clearPostPromoRamp();
          clearPostPromoTempo();
          blend.active = false;
          blend.progress = 0;
          blend.promoting = false;
          blend.standbyPlaying = false;
          blend.useBassSwap = false;
          blend.useMashupDsp = false;
          blend.dropImpactFired = false;
          blend.tempoApplied = false;

          const oldDeckIdx = activeIdx;
          const newDeckIdx = 1 - activeIdx;
          const warmDeck = decks[newDeckIdx];
          postDeckBlendGain(decks[oldDeckIdx], 0, true);
          resetDeckDsp(decks[oldDeckIdx], true);
          postDeckTrueRate(decks[oldDeckIdx], null, true);
          setDeckVolume(decks[oldDeckIdx], 0, true);
          safeCall(decks[oldDeckIdx], "setPlaybackRate", 1);
          destroyDeck(oldDeckIdx);

          activeIdx = newDeckIdx;
          activeReqId = cmd.request_id;
          activeTrack = cmd.track;
          activePlaybackId = standbyPlaybackId || cmd.playback_video_id || cmd.track.id;
          activeCommitted = false;
          activeOutroStartSecs = null;
          resetMidStallWatchdog(startSeconds);

          standbyTrack = null;
          standbyPlaybackId = null;
          standbyForReqId = 0;
          standbySameAlbum = false;
          standbyIntroEndSecs = 0;
          standbyEntrySecs = 0;
          standbyPlan = null;
          standbyWarmState = "idle";

          safeCall(warmDeck, "unMute");
          resetDeckDsp(warmDeck, true);
          postDeckTrueRate(warmDeck, null, true);
          applyDeckRate(warmDeck, userPlaybackRate);
          setDeckVolume(warmDeck, baseVolume100(), true);
          forceLowVideoQuality(warmDeck);
          syncClock(startSeconds, cmd.track.duration_secs || 0, true, cmd.track.id);
          if (Math.abs((Number(safeCall(warmDeck, "getCurrentTime")) || 0) - startSeconds) > 0.25) {
            safeCall(warmDeck, "seekTo", startSeconds, true);
          }
          safeCall(warmDeck, "playVideo");
          break;
        }

        abortBlend(true);
        resetMidStallWatchdog(startSeconds);
        activeReqId = cmd.request_id;
        activeTrack = cmd.track;
        activePlaybackId = cmd.playback_video_id || cmd.track.id;
        activeCommitted = false;
        activeOutroStartSecs = null;
        wakeDeckPoll(80);
        if (cmd.autoplay) {
          armHiddenLoadWatchdog(cmd.request_id);
          armStallWatchdog(cmd.request_id, startSeconds);
        } else {
          clearHiddenLoadWatchdog();
          clearStallWatchdog();
        }

        const targetReq = cmd.request_id;
        const loadVid = activePlaybackId;
        // Periodically recycle the YouTube IFrame on non-crossfade loads every 20 tracks so Chromium
        // reclaims leaked `base.js` MSE buffers — NEVER during rapid skips (< 5s) or active Game Mode!
        const recycleAfter = 20;
        if (!playerGameMode && !isRapidSkip && activeDeck() && activeDeck().tracksLoaded >= recycleAfter) {
          destroyDeck(activeIdx);
        }
        mountDeck(activeIdx, () => {
          if (activeReqId !== targetReq) return;
          const deck = activeDeck();
          deck.lastVol = -1;
          safeCall(deck, "unMute");
          postDeckDspArm(deck, shouldArmDsp(), false);
          resetDeckDsp(deck, true);
          postDeckTrueRate(deck, null, true);
          setDeckVolume(deck, baseVolume100(), true);
          syncClock(startSeconds, cmd.track.duration_secs || 0, Boolean(cmd.autoplay), cmd.track.id);
          if (cmd.autoplay) {
            deck.tracksLoaded = (deck.tracksLoaded || 0) + 1;
            safeCall(deck, "loadVideoById", {
              videoId: loadVid,
              startSeconds,
              suggestedQuality: targetAudioQuality(),
            });
          } else {
            safeCall(deck, "cueVideoById", {
              videoId: loadVid,
              startSeconds,
              suggestedQuality: targetAudioQuality(),
            });
          }
          forceLowVideoQuality(deck);
          applyDeckRate(deck, userPlaybackRate);
        });
        break;
      }
      case "cue_standby": {
        if (!transitionCfg.enabled || playerGameMode || playerBgThrottled || document.hidden) {
          if (!blend.active) clearStandbyState(true);
          return;
        }
        // On low-RAM Android TV (1.5 GB Xiaomi MiTV-MOSR4), avoid mounting a second Chromium
        // media decoder until the final 20 seconds of the active track (~30-50 MB RAM saved!).
        if (isAndroidPlatform) {
          const curDeck = decks[activeIdx];
          const dur = curDeck && curDeck.ready && curDeck.player ? Number(curDeck.player.getDuration()) || 0 : 0;
          const pos = curDeck && curDeck.ready && curDeck.player ? Number(curDeck.player.getCurrentTime()) || 0 : 0;
          const rem = dur > 0 ? dur - pos : Infinity;
          if (rem > 20) {
            if (!blend.active) clearStandbyState(true);
            return;
          }
        }
        if (cmd.for_request_id !== activeReqId || !cmd.track) return;
        const nextPlan = cmd.automix_plan || null;
        const stbyPlaybackVid = cmd.playback_video_id || cmd.track.id;
        if (
          standbyTrack &&
          standbyTrack.id === cmd.track.id &&
          standbyPlaybackId === stbyPlaybackVid &&
          standbyForReqId === cmd.for_request_id &&
          standbyWarmState !== "idle"
        ) {
          standbySameAlbum = Boolean(cmd.same_album_gapless);
          standbyIntroEndSecs = Math.max(0, Number(cmd.intro_end_secs) || 0);
          standbyPlan = nextPlan;
          reParkStandbyIfNeeded();
          return;
        }
        startSilentPreWarm(
          cmd.track,
          cmd.for_request_id,
          Boolean(cmd.same_album_gapless),
          Number(cmd.intro_end_secs) || 0,
          nextPlan,
          stbyPlaybackVid
        );
        break;
      }
      case "set_active_segments": {
        if (cmd.for_request_id !== activeReqId) return;
        activeOutroStartSecs =
          typeof cmd.outro_start_secs === "number" && Number.isFinite(cmd.outro_start_secs)
            ? cmd.outro_start_secs
            : null;
        break;
      }
      case "clear_standby": {
        if (!blend.active) {
          clearStandbyState(true);
        }
        break;
      }
      case "abort_transition": {
        clearCoalescedLoad();
        abortBlend(true);
        break;
      }
      case "set_playing": {
        lastIdleReportKey = "";
        clearDeclickFade();
        activeAutoplayExpected = Boolean(cmd.playing);
        const act = activeDeck();
        const targetVol = baseVolume100();
        if (cmd.playing) {
          if (act && act.ready && !blend.active && !muted && targetVol > 0) {
            setDeckVolume(act, 0, true);
            safeCall(act, "playVideo");
            runDeclickRamp(act, 0, targetVol, 35);
          } else {
            safeCall(act, "playVideo");
          }
          syncClock(Number(safeCall(act, "getCurrentTime")) || deckClock.positionSecs, deckClock.durationSecs, true);
        } else {
          resetMidStallWatchdog(Number(safeCall(act, "getCurrentTime")) || deckClock.positionSecs);
          if (blend.active) {
            abortBlend(true);
          }
          syncClock(Number(safeCall(act, "getCurrentTime")) || deckClock.positionSecs, deckClock.durationSecs, false);
          if (act && act.ready && !muted && targetVol > 0) {
            const startVol = act.lastVol >= 0 ? act.lastVol : targetVol;
            runDeclickRamp(act, startVol, 0, 35, () => {
              safeCall(act, "pauseVideo");
              syncClock(Number(safeCall(act, "getCurrentTime")) || deckClock.positionSecs, deckClock.durationSecs, false);
            });
          } else {
            safeCall(act, "pauseVideo");
          }
        }
        break;
      }
      case "seek": {
        lastIdleReportKey = "";
        wakeDeckPoll(60);
        clearDeclickFade();
        resetLiveAudioCue();
        abortBlend(false);
        const pos = Math.max(0, Number(cmd.position_secs) || 0);
        resetMidStallWatchdog(pos);
        const act = activeDeck();
        const targetVol = baseVolume100();
        const wasPlaying = deckClock.isPlaying;
        syncClock(pos, deckClock.durationSecs, wasPlaying);
        if (act && act.ready && wasPlaying && !muted && targetVol > 0) {
          const startVol = act.lastVol >= 0 ? act.lastVol : targetVol;
          runDeclickRamp(act, startVol, 0, 18, () => {
            safeCall(act, "seekTo", pos, true);
            runDeclickRamp(act, 0, baseVolume100(), 35);
          });
        } else {
          safeCall(act, "seekTo", pos, true);
        }
        break;
      }
      case "set_volume": {
        // Cancel any running volume ramp so user volume/mute wins immediately!
        clearDeclickFade();
        clearPostPromoRamp();
        clearNormRamp();
        masterVol = typeof cmd.volume === "number" ? cmd.volume : masterVol;
        muted = Boolean(cmd.muted);
        if (!blend.active) {
          if (!muted) {
            safeCall(activeDeck(), "unMute");
          }
          setDeckVolume(activeDeck(), baseVolume100(), true);
        }
        break;
      }
      case "set_loudness_norm": {
        loudnessNormEnabled = Boolean(cmd.enabled);
        activeNormScale = loudnessNormEnabled ? sanitizeNormScale(cmd.active_gain_scale) : 1.0;
        if (!blend.active && activeDeck().ready) {
          if (!loudnessNormEnabled) {
            clearNormRamp();
            if (!muted) {
              safeCall(activeDeck(), "unMute");
            }
            setDeckVolume(activeDeck(), muted ? 0 : Math.round(Math.max(0, Math.min(1, masterVol)) * 100), true);
          } else {
            smoothRampActiveVolume(baseVolume100(), 300);
          }
        }
        break;
      }
      case "set_data_saver": {
        dataSaverEnabled = Boolean(cmd.enabled);
        if (cmd.quality_preset) qualityPreset = String(cmd.quality_preset);
        if (cmd.codec_pref) codecPref = String(cmd.codec_pref);
        forceLowVideoQuality(activeDeck());
        if (dataSaverEnabled && !blend.active && standbyWarmState === "warming") {
          clearStandbyState(true);
        }
        break;
      }
      case "set_playback_rate": {
        clearPostPromoRamp();
        clearPostPromoTempo();
        userPlaybackRate = sanitizePlaybackRate(cmd.rate);
        deckClock.playbackRate = userPlaybackRate;
        postDeckTrueRate(activeDeck(), null, true);
        resetDeckDsp(activeDeck(), true);
        applyDeckRate(activeDeck(), userPlaybackRate);
        if (blend.active && standbyDeck().ready) {
          postDeckTrueRate(standbyDeck(), null, true);
          resetDeckDsp(standbyDeck(), true);
          applyDeckRate(standbyDeck(), userPlaybackRate);
        }
        break;
      }
      case "set_transition_config": {
        if (cmd.config) {
          transitionCfg = { ...transitionCfg, ...cmd.config };
          syncDeckDspArming(false);
          if (!transitionCfg.enabled && !blend.active) {
            clearStandbyState(true);
          } else if (standbyTrack && !blend.active) {
            if (standbyPlan && cmd.config.mashup_curve) {
              standbyPlan.mashup_curve = cmd.config.mashup_curve;
            }
            reParkStandbyIfNeeded();
          }
        }
        break;
      }
      case "set_repeat_one": {
        repeatOne = Boolean(cmd.repeat_one);
        if (repeatOne && !blend.active) {
          clearStandbyState(true);
        }
        break;
      }
      case "test_transition": {
        if (cmd.for_request_id !== activeReqId || !cmd.next_track) return;
        lastIdleReportKey = "";
        abortBlend(false);
        activeOutroStartSecs =
          typeof cmd.outro_start_secs === "number" && Number.isFinite(cmd.outro_start_secs)
            ? cmd.outro_start_secs
            : activeOutroStartSecs;

        const targetIntro = Number(cmd.intro_end_secs) || 0;
        const testPlan = cmd.automix_plan || null;
        const alreadyWarmSame =
          standbyTrack &&
          standbyTrack.id === cmd.next_track.id &&
          standbyWarmState === "ready" &&
          standbyDeck().ready;

        if (alreadyWarmSame) {
          standbyForReqId = cmd.for_request_id;
          standbySameAlbum = Boolean(cmd.same_album_gapless);
          standbyIntroEndSecs = targetIntro;
          standbyPlan = testPlan;
          testTransitionWaitUntil = 0;
          reParkStandbyIfNeeded();
        } else {
          // Allow up to 3.5s for Deck B to reach `"ready"` before triggering the test blend!
          testTransitionWaitUntil = performance.now() + 3500;
          startSilentPreWarm(
            cmd.next_track,
            cmd.for_request_id,
            Boolean(cmd.same_album_gapless),
            targetIntro,
            testPlan
          );
        }

        const act = activeDeck();
        safeCall(act, "unMute");
        setDeckVolume(act, baseVolume100(), true);
        safeCall(act, "seekTo", Math.max(0, Number(cmd.seek_to_secs) || 0), true);
        safeCall(act, "playVideo");
        break;
      }
      case "stop": {
        clearCoalescedLoad();
        activeAutoplayExpected = false;
        lastIdleReportKey = "";
        clearHiddenLoadWatchdog();
        clearStallWatchdog();
        resetMidStallWatchdog(0);
        resetLiveAudioCue();
        abortBlend(true);
        resetDeckDsp(activeDeck(), true);
        postDeckTrueRate(activeDeck(), null, true);
        safeCall(activeDeck(), "stopVideo");
        break;
      }
    }
  };

  // High-precision 40ms blend trigger (±20ms accuracy) with live WASAPI silence-aware early exit,
  // Smart Automix quiet-outro detection (never chopping active solos!), and live beat-phase snapping!
  const checkBlendTrigger = () => {
    if (
      !activeReady ||
      activeReqId === 0 ||
      !activeTrack ||
      blend.active ||
      blend.promoting ||
      !transitionCfg.enabled ||
      repeatOne ||
      !standbyTrack ||
      standbyForReqId !== activeReqId ||
      standbySameAlbum ||
      !standbyDeck().ready
    ) {
      clearPrecisionBlendTimer();
      return false;
    }
    const deck = activeDeck();
    if (!deck || !deck.ready) return false;
    const ytState = safeCall(deck, "getPlayerState");
    if (ytState !== YT_STATES.PLAYING) return false;
    const pos = Number(safeCall(deck, "getCurrentTime")) || 0;
    const dur = Number(safeCall(deck, "getDuration")) || activeTrack.duration_secs || 0;
    if (dur < 30) return false;

    const effectiveEnd = getEffectiveTrackEnd(dur);
    const remaining = Math.max(0, effectiveEnd - pos);
    const xfSecs = getEffectiveOverlapSecs();
    const mode = transitionCfg.mode || "automix";
    const live = getFreshLiveAudio();

    const triggerWithOptionalBeatSnap = (blendDurSecs, allowBeatSnap) => {
      const safeDur = Math.max(1.2, Math.min(xfSecs, blendDurSecs));
      if (
        allowBeatSnap &&
        live &&
        live.available &&
        live.beat_confidence >= 0.45 &&
        live.adjustedNextBeatMs <= 800 &&
        remaining > Math.max(2.0, xfSecs - 0.65)
      ) {
        if (!beatSnapTimer) {
          // Adaptive IFrame Wake-Latency Calibration: subtract measured handshake + playVideo onset
          // latency (~220ms initial, EMA-tuned per device). If current beat is closer than wakeLeadMs,
          // wrap cleanly onto the NEXT beat so Deck B lands dead-on the kick instead of firing late!
          const bpm = Number(live.live_bpm) || 0;
          const periodMs = bpm >= 45 ? Math.max(250, 60000 / bpm) : 500;
          const wakeLeadMs = Math.max(90, Math.min(420, Math.round(estimatedDeckWakeMs)));
          let rawDelay = live.adjustedNextBeatMs - wakeLeadMs;
          if (rawDelay < -15) {
            rawDelay += periodMs;
          }
          const delayMs = Math.max(0, Math.round(rawDelay));
          if (delayMs <= 20) {
            startBlend(safeDur, false);
            return true;
          }
          const targetReq = activeReqId;
          beatSnapTimer = setTimeout(() => {
            beatSnapTimer = 0;
            if (activeReqId !== targetReq || blend.active || standbyWarmState !== "ready") return;
            const d = activeDeck();
            const curPos = Number(safeCall(d, "getCurrentTime")) || pos;
            const curRem = Math.max(0.8, effectiveEnd - curPos);
            startBlend(Math.max(1.2, Math.min(xfSecs, curRem)), false);
          }, delayMs);
        }
        return false;
      }
      clearBeatSnapTimer();
      startBlend(safeDur, false);
      return true;
    };

    const adaptCrossfadeFadeSecs = (rawSecs) => {
      let durSecs = rawSecs;
      if (
        mode === "crossfade" &&
        live &&
        live.available &&
        Number(live.mid_band_ratio) >= 0.66 &&
        Number(live.rms_db) > -15.0
      ) {
        durSecs = Math.max(2.0, durSecs * 0.72);
      }
      return Math.max(1.2, Math.min(durSecs, remaining));
    };

    // 1. Live Per-Process WASAPI Silence-Aware Early Exit, Tail-Decay & Smart Quiet-Outro Detection
    if (standbyWarmState === "ready" && live && live.available && remaining > 0.35) {
      const lastVocal =
        standbyPlan && typeof standbyPlan.out_last_vocal_secs === "number" && Number.isFinite(standbyPlan.out_last_vocal_secs)
          ? standbyPlan.out_last_vocal_secs
          : null;

      if (mode === "crossfade") {
        // Adaptive Equal-Power Crossfade live tail-aware trigger:
        // Never cuts vocals prematurely; once past last vocal (or inside final 15s), exits smoothly
        // on dead-air silence (>= 350ms) OR confirmed acoustic fade-out tail (tail_decay_ms >= 650ms)!
        const pastLastVocal = lastVocal !== null && pos > lastVocal + 2.5;
        const inTailZone = remaining <= 22.0 && (pastLastVocal || remaining <= 15.0);
        if (inTailZone) {
          if (live.silence_ms >= 350) {
            clearBeatSnapTimer();
            startBlend(adaptCrossfadeFadeSecs(Math.min(xfSecs, Math.max(2.0, remaining))), false);
            return true;
          }
          if (pastLastVocal && Number(live.tail_decay_ms) >= 650) {
            clearBeatSnapTimer();
            startBlend(adaptCrossfadeFadeSecs(Math.min(xfSecs, Math.max(2.2, remaining))), false);
            return true;
          }
        }
      } else {
        const pastLastVocal = lastVocal !== null && pos > lastVocal + 3.0;
        const inOutroZone = lastVocal !== null ? pastLastVocal : remaining <= Math.max(24.0, dur * 0.15);

        // True silence / fadeout tail (< -26 dBFS for >= 450ms) inside final 24s -> exit immediately!
        if (remaining <= 24.0 && inOutroZone && live.silence_ms >= 450) {
          clearBeatSnapTimer();
          startBlend(Math.min(xfSecs, Math.max(2.5, remaining)), false);
          return true;
        }

        // Smart Automix Quiet-Outro Detection (NEVER cuts guitar solos!):
        // Trigger early ONLY when BOTH `pos > last_vocal + 3.0s` AND live RMS < -19 dBFS for >= 600ms!
        if (mode === "automix" && pastLastVocal && remaining <= 24.0 && live.quiet_outro_ms >= 600) {
          return triggerWithOptionalBeatSnap(Math.min(xfSecs, Math.max(3.5, remaining)), true);
        }
      }
    }

    // 2. Standard / Beat-Snapped Overlap Window Trigger
    const beatLeadWindow =
      isSmartTransitionMode(mode) && live && live.available && live.beat_confidence >= 0.45
        ? Math.min(0.85, Math.max(0.55, (estimatedDeckWakeMs + 420) / 1000))
        : 0.0;
    if (remaining <= xfSecs + beatLeadWindow && remaining > 0.35) {
      if (standbyWarmState === "ready") {
        // Never delay past the safety floor (`max(2.0, xfSecs - 0.65)`).
        if (remaining <= Math.max(2.0, xfSecs - 0.65)) {
          clearBeatSnapTimer();
          startBlend(adaptCrossfadeFadeSecs(Math.min(xfSecs, remaining)), false);
          return true;
        }
        if (isSmartTransitionMode(mode) && live && live.available && live.beat_confidence >= 0.45 && live.adjustedNextBeatMs <= 800) {
          return triggerWithOptionalBeatSnap(Math.min(xfSecs, remaining), true);
        }
        if (remaining <= xfSecs) {
          clearBeatSnapTimer();
          startBlend(adaptCrossfadeFadeSecs(Math.min(xfSecs, remaining)), false);
          return true;
        }
      }
      const testWaitExpired = testTransitionWaitUntil > 0 && performance.now() >= testTransitionWaitUntil;
      if (remaining <= xfSecs && standbyWarmState === "warming" && (remaining <= 1.2 || testWaitExpired)) {
        clearBeatSnapTimer();
        startBlend(adaptCrossfadeFadeSecs(Math.min(xfSecs, remaining)), true);
        return true;
      }
    }
    return false;
  };

  const armPrecisionBlendTimer = () => {
    if (precisionBlendTimer) return;
    precisionBlendTimer = setInterval(() => {
      checkBlendTrigger();
    }, 40);
  };

  // Hidden-playback watchdog: if a newly loaded track while hidden/minimized stays
  // UNSTARTED/BUFFERING/CUED for > 3s, nudge `playVideo()` + pulse WebView2 controller visibility
  // so next tracks NEVER stall in taskbar or System Tray!
  let hiddenLoadWatchdogTimer = 0;
  let hiddenLoadWatchdogRetries = 0;

  const clearHiddenLoadWatchdog = () => {
    if (hiddenLoadWatchdogTimer) {
      clearTimeout(hiddenLoadWatchdogTimer);
      hiddenLoadWatchdogTimer = 0;
    }
    hiddenLoadWatchdogRetries = 0;
  };

  function armHiddenLoadWatchdog(reqId) {
    clearHiddenLoadWatchdog();
    const targetReq = reqId;
    const check = () => {
      hiddenLoadWatchdogTimer = 0;
      if (activeReqId !== targetReq || !activeTrack || blend.active) return;
      const deck = activeDeck();
      if (!deck || !deck.ready) {
        if (hiddenLoadWatchdogRetries < 3) {
          hiddenLoadWatchdogRetries += 1;
          invoke("pulse_hidden_playback_wake").catch(() => {});
          hiddenLoadWatchdogTimer = setTimeout(check, 2200);
        }
        return;
      }
      const st = safeCall(deck, "getPlayerState");
      if (st === YT_STATES.PLAYING) {
        clearHiddenLoadWatchdog();
        return;
      }
      if (
        (document.hidden || playerBgThrottled || playerGameMode) &&
        !activeCommitted &&
        (st === YT_STATES.UNSTARTED ||
          st === YT_STATES.BUFFERING ||
          st === YT_STATES.CUED ||
          st === YT_STATES.ENDED ||
          st === YT_STATES.PAUSED ||
          st === undefined)
      ) {
        hiddenLoadWatchdogRetries += 1;
        invoke("pulse_hidden_playback_wake").catch(() => {});
        safeCall(deck, "unMute");
        setDeckVolume(deck, baseVolume100(), true);
        if (st === YT_STATES.ENDED) {
          safeCall(deck, "loadVideoById", {
            videoId: activePlaybackId || activeTrack.id,
            startSeconds: 0,
            suggestedQuality: targetAudioQuality(),
          });
        }
        safeCall(deck, "playVideo");
        wakeDeckPoll(120);
        if (hiddenLoadWatchdogRetries < 3) {
          hiddenLoadWatchdogTimer = setTimeout(check, 3000);
        }
      }
    };
    hiddenLoadWatchdogTimer = setTimeout(check, 3000);
  }

  // Buffering stall watchdog:
  // - Retry #1 at 4.5s for uncommitted tracks (`!activeCommitted`, stuck at `Loading ...`)
  // - Retry #2 at 11.0s (+6.5s)
  // - Surfaces actionable VPN/Proxy guidance if still stalled after both retries!
  let stallWatchdogTimer = 0;
  let stallWatchdogAttempts = 0;

  const clearStallWatchdog = () => {
    if (stallWatchdogTimer) {
      clearTimeout(stallWatchdogTimer);
      stallWatchdogTimer = 0;
    }
    stallWatchdogAttempts = 0;
  };

  function armStallWatchdog(reqId, expectedStartSecs = 0) {
    clearStallWatchdog();
    const targetReq = reqId;
    const baseStart = Math.max(0, Number(expectedStartSecs) || 0);
    const checkStall = () => {
      stallWatchdogTimer = 0;
      if (activeReqId !== targetReq || !activeTrack || blend.active) return;
      if (navigator.onLine === false) return;
      const deck = activeDeck();
      const st = deck && deck.ready ? safeCall(deck, "getPlayerState") : undefined;
      const curPos = deck && deck.ready ? Number(safeCall(deck, "getCurrentTime")) || 0 : 0;
      const progressed =
        (st === YT_STATES.PLAYING && activeCommitted) || curPos > baseStart + 0.15;
      if (progressed || (activeCommitted && (st === YT_STATES.PAUSED || st === YT_STATES.ENDED))) {
        clearStallWatchdog();
        return;
      }
      const isStalled =
        st === YT_STATES.UNSTARTED ||
        st === YT_STATES.BUFFERING ||
        st === YT_STATES.CUED ||
        st === undefined ||
        (!activeCommitted && (st === YT_STATES.PAUSED || st === YT_STATES.ENDED || st === YT_STATES.PLAYING));
      if (!isStalled) return;

      if (stallWatchdogAttempts < 2) {
        stallWatchdogAttempts += 1;
        if (document.hidden || playerBgThrottled || playerGameMode) {
          invoke("pulse_hidden_playback_wake").catch(() => {});
        }
        if (deck && deck.ready) {
          safeCall(deck, "unMute");
          setDeckVolume(deck, baseVolume100(), true);
          safeCall(deck, "loadVideoById", {
            videoId: activePlaybackId || activeTrack.id,
            startSeconds: baseStart,
            suggestedQuality: targetAudioQuality(),
          });
          safeCall(deck, "playVideo");
          forceLowVideoQuality(deck);
          applyDeckRate(deck, userPlaybackRate);
          wakeDeckPoll(120);
        } else {
          ensurePrimaryDeckRequested();
        }
        // Retry #1 fired at 4.5s -> Retry #2 at 11.0s (+6.5s); final error check +6.0s later.
        stallWatchdogTimer = setTimeout(checkStall, stallWatchdogAttempts === 1 ? 6500 : 6000);
      } else {
        window.dispatchEvent(
          new CustomEvent("ytm-player-network-error", {
            detail: { kind: "buffering_stalled", trackTitle: activeTrack.title },
          })
        );
      }
    };
    stallWatchdogTimer = setTimeout(checkStall, 4500);
  }

  // Adaptive telemetry poller:
  // - 0 Hz (timer completely stopped!) while paused/idle (zero getCurrentTime calls & zero IPC)
  // - 250ms (4 Hz) while playing/buffering/blending in foreground
  // - <= 350ms during final 18s (or standby warm) even when hidden/minimized so transitions & ENDED fire on time
  // - 1000ms (1 Hz) during mid-track hidden/minimized/Game Mode playback
  let deckPollTimer = 0;
  let playerBgThrottled = false;
  let playerGameMode = false;

  const stopDeckPoll = () => {
    if (deckPollTimer) {
      clearTimeout(deckPollTimer);
      deckPollTimer = 0;
    }
  };

  const getDeckPollIntervalMs = () => {
    if (blend.active) return 250;
    if (document.hidden || playerBgThrottled || playerGameMode) {
      const dur = deckClock.durationSecs || (activeTrack && activeTrack.duration_secs) || 0;
      const effEnd = dur > 0 ? getEffectiveTrackEnd(dur) : 0;
      const rem = effEnd > 0 ? effEnd - deckClock.positionSecs : 999;
      if (standbyWarmState !== "idle" || (dur > 10 && rem <= 18.0)) {
        return 350;
      }
      return 1000;
    }
    return 250;
  };

  function wakeDeckPoll(delayMs = null) {
    if (deckPollTimer) return;
    if (!activeReady || activeReqId === 0 || !activeTrack) return;
    const ms = delayMs === null ? getDeckPollIntervalMs() : delayMs;
    deckPollTimer = setTimeout(runDeckPollTick, ms);
  }

  window.__ytmSetPlayerBackground = (bg) => {
    const next = Boolean(bg);
    if (next === playerBgThrottled) return;
    playerBgThrottled = next;
    if (playerBgThrottled && !blend.active) {
      clearStandbyState(true);
    }
    if (deckPollTimer && (deckClock.isPlaying || blend.active)) {
      stopDeckPoll();
      wakeDeckPoll(getDeckPollIntervalMs());
    }
  };

  window.__ytmSetGameMode = (active) => {
    const next = Boolean(active);
    if (next === playerGameMode) return;
    playerGameMode = next;
    syncDeckDspArming(false);
    if (playerGameMode && !blend.active) {
      clearStandbyState(true);
    }
    if (deckPollTimer && (deckClock.isPlaying || blend.active)) {
      stopDeckPoll();
      wakeDeckPoll(getDeckPollIntervalMs());
    }
  };

  document.addEventListener("visibilitychange", () => {
    if (deckPollTimer && (deckClock.isPlaying || blend.active)) {
      stopDeckPoll();
      wakeDeckPoll(getDeckPollIntervalMs());
    }
  });

  function runDeckPollTick() {
    deckPollTimer = 0;
    if (!activeReady || activeReqId === 0 || !activeTrack) return;
    if (blend.promoting) {
      wakeDeckPoll(120);
      return;
    }
    const deck = activeDeck();
    if (!deck || !deck.ready) return;

    // Secondary anti-drift safety check on parked standby Deck B (catches any missed onStateChange!)
    if (!blend.active && standbyWarmState === "ready" && !standbyReparkInFlight && standbyTrack) {
      const stby = standbyDeck();
      if (stby && stby.ready && safeCall(stby, "getPlayerState") === YT_STATES.PLAYING) {
        safeCall(stby, "mute");
        setDeckVolume(stby, 0, true);
        safeCall(stby, "pauseVideo");
        const sPos = Number(safeCall(stby, "getCurrentTime")) || 0;
        if (Math.abs(sPos - standbyEntrySecs) > 0.6) {
          standbyReparkInFlight = true;
          standbyWarmToken += 1;
          parkStandbyDeck(stby, standbyWarmToken, standbyTrack.id);
        }
      }
    }

    const ytState = safeCall(deck, "getPlayerState");
    const pos = Number(safeCall(deck, "getCurrentTime")) || 0;
    const dur = Number(safeCall(deck, "getDuration")) || activeTrack.duration_secs || 0;
    const isPlaying = ytState === YT_STATES.PLAYING;
    const isBuffering =
      ytState === YT_STATES.BUFFERING || (!activeCommitted && activeAutoplayExpected);
    if (pos > 0.25) {
      lastKnownGoodPos = pos;
    }

    // Mid-Track Silent-Stall / Frozen-Decoder Watchdog:
    // Detects Chromium MSE audio freezes while YouTube IFrame still reports `YT_STATES.PLAYING`
    // (exposes `deckClock.isStalled` to hold lyric clock steady, nudges at 3.0s, reloads at 6.5s).
    const nowMs = performance.now();

    // End-of-Track fallback detection for Game Mode / hidden tray where Chromium suppresses
    // `BeginMainFrame` and YouTube's `onStateChange(ENDED)` callback can be deferred or dropped!
    if (activeCommitted && activeReqId > 0 && endedReportedReqId !== activeReqId && !blend.active) {
      const nearEnd = dur > 10 && pos >= dur - 0.8;
      const frozenAtEnd =
        dur > 10 &&
        pos >= dur - 0.45 &&
        lastProgressedAtMs > 0 &&
        nowMs - lastProgressedAtMs >= 1400;
      if (ytState === YT_STATES.ENDED || (nearEnd && !isPlaying && !isBuffering) || frozenAtEnd) {
        reportActiveEndedIfNeeded();
      }
    }
    if (isPlaying && !blend.active && !blend.promoting) {
      if (lastProgressedAtMs === 0 || Math.abs(pos - lastProgressedPos) >= 0.05) {
        lastProgressedPos = pos;
        lastProgressedAtMs = nowMs;
        midStallRetries = 0;
        deckClock.isStalled = false;
      } else {
        const frozenMs = nowMs - lastProgressedAtMs;
        deckClock.isStalled = frozenMs >= 650;
        if (frozenMs >= 3000 && midStallRetries === 0) {
          midStallRetries = 1;
          safeCall(deck, "unMute");
          setDeckVolume(deck, baseVolume100(), true);
          safeCall(deck, "seekTo", Math.max(0, pos + 0.12), true);
          safeCall(deck, "playVideo");
        } else if (frozenMs >= 6500 && midStallRetries === 1) {
          midStallRetries = 2;
          lastProgressedAtMs = nowMs;
          const reloadVid = activePlaybackId || activeTrack.id;
          safeCall(deck, "unMute");
          setDeckVolume(deck, baseVolume100(), true);
          safeCall(deck, "loadVideoById", {
            videoId: reloadVid,
            startSeconds: Math.max(0, pos),
            suggestedQuality: dataSaverEnabled || qualityPreset === "data_saver" ? "tiny" : "small",
          });
        }
      }
    } else if (!isPlaying) {
      deckClock.isStalled = false;
    }

    syncClock(pos, dur, isPlaying, activeTrack.id);

    // Arm high-precision 40ms trigger when approaching the overlap or WASAPI silence/outro tail window!
    if (
      isPlaying &&
      !blend.active &&
      transitionCfg.enabled &&
      !repeatOne &&
      dur >= 30 &&
      standbyTrack &&
      standbyWarmState !== "idle" &&
      standbyForReqId === activeReqId &&
      !standbySameAlbum &&
      standbyDeck().ready
    ) {
      const effectiveEnd = getEffectiveTrackEnd(dur);
      const remaining = Math.max(0, effectiveEnd - pos);
      const xfSecs = getEffectiveOverlapSecs();
      const live = getFreshLiveAudio();
      const armWindow = live && live.available ? Math.max(xfSecs + 2.0, 24.5) : xfSecs + 1.5;
      if (remaining <= armWindow) {
        if (!checkBlendTrigger()) {
          armPrecisionBlendTimer();
        }
      } else {
        clearPrecisionBlendTimer();
      }
    } else {
      clearPrecisionBlendTimer();
    }

    // 0 Hz when paused/idle: emit once on state entry, then stop polling completely until resumed!
    const shouldKeepPolling = isPlaying || isBuffering || blend.active;
    if (!shouldKeepPolling) {
      const idleKey = `${activeReqId}:${Math.round(pos * 4)}:${ytState}`;
      if (idleKey === lastIdleReportKey) return;
      lastIdleReportKey = idleKey;
    } else {
      lastIdleReportKey = "";
    }

    invoke("deck_report_progress", {
      requestId: activeReqId,
      positionSecs: pos,
      durationSecs: dur,
      isPlaying,
      isBuffering,
      transitionActive: blend.active,
      transitionProgress: blend.active ? blend.progress : 0,
      activeDeck: deck.label,
    }).catch(() => {});

    if (shouldKeepPolling) {
      wakeDeckPoll(getDeckPollIntervalMs());
    }
  }

  // Mount ONLY Deck A when requested (on Windows at startup; on Linux lazily on first playback
  // command so idle Linux WebKitGTK never allocates YouTube base.js + GStreamer MSE buffers!)
  const initPrimaryDeck = () => {
    if (!primaryDeckRequested) return;
    if (!window.YT || !window.YT.Player) return;
    mountDeck(activeIdx);
  };

  const clearIframeApiTimers = () => {
    if (iframeApiTimeoutId) {
      clearTimeout(iframeApiTimeoutId);
      iframeApiTimeoutId = 0;
    }
    if (iframeApiRetryTimerId) {
      clearTimeout(iframeApiRetryTimerId);
      iframeApiRetryTimerId = 0;
    }
  };

  const ensurePrimaryDeckRequested = () => {
    if (!primaryDeckRequested) {
      primaryDeckRequested = true;
    }
    if (apiLoaded) {
      initPrimaryDeck();
    } else {
      // Instant retry when the user triggers playback after a previous API load failure!
      if (iframeApiFailed && !iframeApiLoading) {
        iframeApiRetries = 0;
        iframeApiFailed = false;
      }
      loadIframeApi();
    }
  };

  window.onYouTubeIframeAPIReady = () => {
    clearIframeApiTimers();
    iframeApiLoading = false;
    iframeApiFailed = false;
    iframeApiRetries = 0;
    apiLoaded = true;
    initPrimaryDeck();
  };

  // Linux WebKitGTK serves the UI from `tauri://localhost`, which YouTube rejects (Error 153).
  // A loopback `http://localhost:<port>/deck.html` bridge hosts the official IFrame API with a
  // genuine HTTP origin; `BridgePlayer` mirrors the subset of `YT.Player` used by this file.
  const installBridgePlayer = async () => {
    let url = null;
    try {
      url = await invoke("get_deck_bridge_url");
    } catch {}
    const stage = document.getElementById("yt-deck-stage");
    if (!url || !stage) return false;

    const frame = document.createElement("iframe");
    frame.id = "yt-deck-bridge";
    frame.src = url;
    frame.width = "200";
    frame.height = "200";
    frame.tabIndex = -1;
    frame.setAttribute("referrerpolicy", "strict-origin-when-cross-origin");
    frame.setAttribute("allow", "autoplay; encrypted-media");
    stage.appendChild(frame);

    const proxies = {};
    const outbox = [];
    let helloSeen = false;
    let genCounter = 0;
    const send = (m) => {
      m.ytmDeck = 1;
      if (!helloSeen) {
        outbox.push(m);
        return;
      }
      try {
        frame.contentWindow.postMessage(m, "*");
      } catch {}
    };

    const RATES = [0.25, 0.5, 0.75, 1, 1.25, 1.5, 1.75, 2];
    class BridgePlayer {
      constructor(elId, opts) {
        this.key = elId === "yt-deck-b" ? "b" : "a";
        this.gen = ++genCounter;
        this.events = (opts && opts.events) || {};
        this.snap = { t: 0, d: 0, st: -1, vol: 100, muted: false, frac: 0, rate: 1, levels: [], rates: RATES, at: performance.now() };
        proxies[this.key] = this;
        send({ type: "create", deck: this.key, gen: this.gen });
      }
      call(fn, ...args) {
        send({ type: "call", deck: this.key, gen: this.gen, fn, args });
      }
      getIframe() {
        return frame;
      }
      getCurrentTime() {
        const s = this.snap;
        if (s.st === YT_STATES.PLAYING) {
          return s.t + ((performance.now() - s.at) / 1000) * (s.rate || 1);
        }
        return s.t;
      }
      getDuration() { return this.snap.d; }
      getPlayerState() { return this.snap.st; }
      getVolume() { return this.snap.vol; }
      isMuted() { return this.snap.muted; }
      getVideoLoadedFraction() { return this.snap.frac; }
      getAvailableQualityLevels() { return this.snap.levels; }
      getAvailablePlaybackRates() { return this.snap.rates; }
      getPlaybackRate() { return this.snap.rate; }
      playVideo() { this.call("playVideo"); }
      pauseVideo() { this.call("pauseVideo"); }
      stopVideo() { this.call("stopVideo"); }
      setVolume(v) { this.snap.vol = v; this.call("setVolume", v); }
      setTrueVolume(v01) { send({ type: "trueVol", deck: this.key, gen: this.gen, v: v01 }); }
      setDspArm(armed) { send({ type: "dspArm", deck: this.key, gen: this.gen, armed: Boolean(armed) }); }
      setTrueRate(r) { send({ type: "trueRate", deck: this.key, gen: this.gen, r }); }
      setBassDb(db) { send({ type: "bassDb", deck: this.key, gen: this.gen, db }); }
      setMidDb(db) { send({ type: "midDb", deck: this.key, gen: this.gen, db }); }
      setHpfHz(hz) { send({ type: "hpfHz", deck: this.key, gen: this.gen, hz }); }
      setBlendGain(g) { send({ type: "blendGain", deck: this.key, gen: this.gen, g }); }
      mute() { this.snap.muted = true; this.call("mute"); }
      unMute() { this.snap.muted = false; this.call("unMute"); }
      setPlaybackRate(r) { this.snap.rate = r; this.call("setPlaybackRate", r); }
      setPlaybackQuality(q) { this.call("setPlaybackQuality", q); }
      seekTo(secs, allowSeekAhead) {
        this.snap.t = Number(secs) || 0;
        this.snap.at = performance.now();
        this.call("seekTo", secs, allowSeekAhead);
      }
      loadVideoById(...args) {
        const a = args[0];
        const start = a && typeof a === "object" ? a.startSeconds : args[1];
        this.snap.t = Number(start) || 0;
        this.snap.at = performance.now();
        this.call("loadVideoById", ...args);
      }
      cueVideoById(...args) {
        const a = args[0];
        const start = a && typeof a === "object" ? a.startSeconds : args[1];
        this.snap.t = Number(start) || 0;
        this.snap.at = performance.now();
        this.call("cueVideoById", ...args);
      }
      destroy() {
        if (proxies[this.key] === this) delete proxies[this.key];
        send({ type: "destroy", deck: this.key, gen: this.gen });
      }
    }

    window.addEventListener("message", (ev) => {
      if (ev.source !== frame.contentWindow) return;
      const m = ev.data;
      if (!m || m.ytmDeck !== 1) return;
      if (m.type === "hello") {
        helloSeen = true;
        outbox.splice(0, outbox.length).forEach(send);
        return;
      }
      const p = proxies[m.deck];
      if (!p || p.gen !== m.gen) return;
      if (m.type === "snap" && m.s) {
        p.snap = { ...p.snap, ...m.s, at: performance.now() };
      } else if (m.type === "ready") {
        if (typeof p.events.onReady === "function") p.events.onReady({ target: p });
      } else if (m.type === "state") {
        p.snap.st = m.data;
        if (typeof p.events.onStateChange === "function") p.events.onStateChange({ data: m.data, target: p });
      } else if (m.type === "quality") {
        if (typeof p.events.onPlaybackQualityChange === "function") p.events.onPlaybackQualityChange({ data: m.data, target: p });
      } else if (m.type === "error") {
        if (typeof p.events.onError === "function") p.events.onError({ data: m.data, target: p });
      }
    });

    window.YT = { Player: BridgePlayer };
    return true;
  };

  const loadIframeApi = () => {
    if (!primaryDeckRequested) return;
    if (apiLoaded) {
      initPrimaryDeck();
      return;
    }
    if (iframeApiLoading) return;
    iframeApiLoading = true;
    if (
      (window.location.protocol === "tauri:" || isAndroidPlatform) &&
      !(window.YT && window.YT.Player)
    ) {
      installBridgePlayer().then((ok) => {
        iframeApiLoading = false;
        if (ok) {
          apiLoaded = true;
          initPrimaryDeck();
        } else {
          loadDirectIframeApi();
        }
      });
      return;
    }
    loadDirectIframeApi();
  };

  const handleIframeApiLoadFailure = (reason) => {
    if (apiLoaded || (window.YT && window.YT.Player)) {
      clearIframeApiTimers();
      iframeApiLoading = false;
      iframeApiFailed = false;
      apiLoaded = true;
      initPrimaryDeck();
      return;
    }
    clearIframeApiTimers();
    iframeApiLoading = false;
    if (iframeApiScriptEl && iframeApiScriptEl.parentNode) {
      try {
        iframeApiScriptEl.parentNode.removeChild(iframeApiScriptEl);
      } catch {}
    }
    iframeApiScriptEl = null;

    if (iframeApiRetries < 2) {
      iframeApiRetries += 1;
      const backoffMs = iframeApiRetries === 1 ? 1500 : 3000;
      iframeApiRetryTimerId = setTimeout(() => {
        iframeApiRetryTimerId = 0;
        if (!apiLoaded) {
          iframeApiLoading = true;
          loadDirectIframeApi();
        }
      }, backoffMs);
    } else {
      iframeApiFailed = true;
      window.dispatchEvent(
        new CustomEvent("ytm-player-network-error", {
          detail: { kind: "iframe_api_unreachable", reason },
        })
      );
    }
  };

  const loadDirectIframeApi = () => {
    if (window.YT && window.YT.Player) {
      clearIframeApiTimers();
      iframeApiLoading = false;
      iframeApiFailed = false;
      apiLoaded = true;
      initPrimaryDeck();
      return;
    }
    if (apiLoaded) return;
    clearIframeApiTimers();
    if (iframeApiScriptEl && iframeApiScriptEl.parentNode) {
      try {
        iframeApiScriptEl.parentNode.removeChild(iframeApiScriptEl);
      } catch {}
    }
    const tag = document.createElement("script");
    tag.src = "https://www.youtube.com/iframe_api";
    tag.async = true;
    tag.onerror = () => handleIframeApiLoadFailure("script_error");
    iframeApiScriptEl = tag;
    document.head.appendChild(tag);
    iframeApiTimeoutId = setTimeout(() => {
      handleIframeApiLoadFailure("timeout");
    }, 10000);
  };

  // Connection-drop resilience: preserve exact position & seamlessly auto-resume when network returns!
  window.addEventListener("offline", () => {
    if (!activeTrack) return;
    if (nativeModeActive) {
      const st = readNativeState();
      const curPos = st ? Math.max(0, Number(st.positionSecs) || 0) : lastKnownGoodPos || 0;
      lastKnownGoodPos = curPos;
      wasPlayingBeforeOffline = Boolean((st && st.state === "playing") || deckClock.isPlaying);
      offlineRecoveryPending = true;
      window.dispatchEvent(
        new CustomEvent("ytm-connection-status", {
          detail: { online: false, trackTitle: activeTrack.title, pos: curPos },
        })
      );
      return;
    }
    const deck = activeDeck();
    const curState = safeCall(deck, "getPlayerState");
    const curPos = Number(safeCall(deck, "getCurrentTime")) || lastKnownGoodPos || 0;
    lastKnownGoodPos = curPos;
    wasPlayingBeforeOffline =
      curState === YT_STATES.PLAYING || curState === YT_STATES.BUFFERING || deckClock.isPlaying;
    offlineRecoveryPending = true;
    window.dispatchEvent(
      new CustomEvent("ytm-connection-status", {
        detail: { online: false, trackTitle: activeTrack.title, pos: curPos },
      })
    );
  });

  window.addEventListener("online", () => {
    if (nativeModeActive && offlineRecoveryPending && activeTrack && nativeLastLoadCmd) {
      const resumeTrack = activeTrack;
      const resumePos = Math.max(0, lastKnownGoodPos || 0);
      const shouldResumePlay = wasPlayingBeforeOffline;
      offlineRecoveryPending = false;
      loadTrackNativeAndroid({
        ...nativeLastLoadCmd,
        start_secs: resumePos,
        autoplay: shouldResumePlay,
        __coalesced: true,
      });
      window.dispatchEvent(
        new CustomEvent("ytm-connection-status", {
          detail: { online: true, trackTitle: resumeTrack.title, pos: resumePos },
        })
      );
      return;
    }
    if (!apiLoaded && primaryDeckRequested && !iframeApiLoading) {
      iframeApiRetries = 0;
      iframeApiFailed = false;
      loadIframeApi();
    }
    if (!offlineRecoveryPending || !activeTrack) return;
    const resumeTrack = activeTrack;
    const resumePos = Math.max(0, lastKnownGoodPos || 0);
    const shouldResumePlay = wasPlayingBeforeOffline;
    offlineRecoveryPending = false;

    const deck = activeDeck();
    if (deck && deck.ready) {
      const curState = safeCall(deck, "getPlayerState");
      if (curState !== YT_STATES.PLAYING || !shouldResumePlay) {
        if (shouldResumePlay) {
          safeCall(deck, "loadVideoById", {
            videoId: activePlaybackId || resumeTrack.id,
            startSeconds: resumePos,
            suggestedQuality: targetAudioQuality(),
          });
        } else {
          safeCall(deck, "cueVideoById", {
            videoId: activePlaybackId || resumeTrack.id,
            startSeconds: resumePos,
            suggestedQuality: targetAudioQuality(),
          });
        }
        forceLowVideoQuality(deck);
        applyDeckRate(deck, userPlaybackRate);
        setDeckVolume(deck, baseVolume100(), true);
      }
    }
    window.dispatchEvent(
      new CustomEvent("ytm-connection-status", {
        detail: { online: true, trackTitle: resumeTrack.title, pos: resumePos },
      })
    );
  });

  listen("deck-cmd", (e) => executeCommand(e.payload));
  listen("player-progress", (e) => {
    const p = e.payload;
    if (!p || (p.request_id > 0 && p.request_id !== activeReqId)) return;
    if (p.live_audio && p.live_audio.available) {
      latestLiveAudio = p.live_audio;
      latestLiveAudioAtMs = performance.now();
    } else {
      latestLiveAudio = null;
    }
  });

  // Sync initial transition/volume/speed/normalization/data-saver settings from Rust before loading IFrame API
  invoke("get_settings")
    .then((s) => {
      if (s) {
        masterVol = typeof s.volume === "number" ? s.volume : masterVol;
        repeatOne = s.repeat === "one";
        loudnessNormEnabled = Boolean(s.loudness_normalization);
        dataSaverEnabled = Boolean(s.data_saver);
        if (s.audio_quality_preset) qualityPreset = String(s.audio_quality_preset);
        if (s.audio_codec_pref) codecPref = String(s.audio_codec_pref);
        if (typeof s.playback_rate === "number") {
          userPlaybackRate = sanitizePlaybackRate(s.playback_rate);
          deckClock.playbackRate = userPlaybackRate;
        }
        if (s.transition) transitionCfg = { ...transitionCfg, ...s.transition };
      }
    })
    .catch(() => {})
    .finally(loadIframeApi);

  // On Android, silently pre-warm #yt-deck-a once in the background 3.5s after startup
  // (only if no track has started loading yet and the page is visible) so the first tap plays cleanly.
  if (isAndroidPlatform) {
    setTimeout(() => {
      if (!primaryDeckRequested && !activeTrack && !document.hidden && !hasNativeAndroidAudio()) {
        ensurePrimaryDeckRequested();
      }
    }, 3500);
  }
})();
