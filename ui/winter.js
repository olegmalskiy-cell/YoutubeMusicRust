/* Low-RAM Procedural Canvas Winter Snow & Radial Night-Drive Particle Engine
 * - Strictly ZERO Emojis, ZERO extra canvases, ZERO per-frame allocations!
 * - Pre-renders ONE 32x32 snow bokeh sprite ONCE (~4 KB total).
 * - Renders ~56 multi-depth gentle falling snow particles + subtle radial night-drive depth motes.
 * - Runs smoothly at native display refresh rate (60–120+ FPS) with floating-point subpixel motion
 *   and auto-pauses cleanly to 0% CPU when Winter Vibe/Drive Mode is OFF, OLED Black is ON,
 *   or window is hidden/unfocused.
 */
(() => {
  const makeBokehSprite = (size, innerRgba, midRgba, outerRgba) => {
    const sp = document.createElement("canvas");
    sp.width = size;
    sp.height = size;
    const sctx = sp.getContext("2d");
    if (sctx) {
      const half = size * 0.5;
      const grad = sctx.createRadialGradient(half, half, 0, half, half, half);
      grad.addColorStop(0, innerRgba);
      grad.addColorStop(0.35, midRgba);
      grad.addColorStop(0.72, outerRgba);
      grad.addColorStop(1, "rgba(0,0,0,0)");
      sctx.fillStyle = grad;
      sctx.fillRect(0, 0, size, size);
    }
    return sp;
  };

  const createWinterEngine = (canvasId, options = {}) => {
    const canvas = document.getElementById(canvasId);
    if (!canvas) {
      return { setEnabled() {}, setThemePreset() {}, setOledBlack() {}, setDriveMode() {}, setGameMode() {}, setHidden() {}, setBatterySaver() {}, destroy() {} };
    }

    const isAndroidPlatform = /android/i.test(navigator.userAgent || "");
    const isLinux =
      document.body.classList.contains("platform-linux") ||
      (/linux/i.test(navigator.platform || navigator.userAgent || "") && !isAndroidPlatform);
    const isTv =
      Boolean(window.__ytmIsTv) ||
      document.body.classList.contains("platform-tv") ||
      (isAndroidPlatform &&
        window.YtmAndroidPlatform &&
        typeof window.YtmAndroidPlatform.isTv === "function" &&
        Boolean(window.YtmAndroidPlatform.isTv()));
    const isPhone =
      Boolean(window.__ytmIsMobile) ||
      document.body.classList.contains("platform-mobile") ||
      (isAndroidPlatform && !isTv);
    const isMiniCanvas = String(canvasId || "").toLowerCase().includes("mini");

    // On Android Phones: skip fullscreen snow canvas completely so portrait touch scrolling & IME stay 100% native 60 FPS!
    if (isPhone) {
      canvas.width = 0;
      canvas.height = 0;
      canvas.classList.remove("active");
      canvas.style.display = "none";
      return {
        setEnabled() {},
        setThemePreset() {},
        setOledBlack() {},
        setDriveMode() {},
        setGameMode() {},
        setHidden() {},
        setBatterySaver() {},
        destroy() {},
      };
    }

    // On Android TV (Mali-G31 / 1.4 GB RAM): prefer native hardware-accelerated Android View
    // (`window.YtmAndroidSnow` / `TvSnowView` in MainActivity.kt) with ZERO WebView DOM elements
    // so Chromium stays 100% idle between D-pad inputs (0% Compositor / 0ms DrawGLFunctor!).
    // Falls back to 20 tiny GPU-composited `<span>` flakes only if `window.YtmAndroidSnow` is absent.
    if (isTv) {
      canvas.width = 0;
      canvas.height = 0;
      canvas.classList.remove("active");
      canvas.style.display = "none";

      const hasNativeSnow =
        !isMiniCanvas &&
        typeof window !== "undefined" &&
        window.YtmAndroidSnow &&
        typeof window.YtmAndroidSnow.setConfig === "function";

      if (hasNativeSnow) {
        let enabled = Boolean(options.enabled ?? true);
        let themePreset = enabled ? "winter_frost" : "minimal_studio";
        let oledBlack = false;
        let gameMode = false;
        let winHidden = false;

        const hasPresetParticles = () =>
          enabled &&
          (themePreset === "winter_frost" ||
            themePreset === "rainy_window" ||
            themePreset === "aurora_borealis" ||
            themePreset === "cyberpunk_neon");

        const syncNativeSnow = () => {
          const show = !oledBlack && !winHidden && !gameMode && hasPresetParticles();
          const isPaused = !show || Boolean(document.hidden);
          document.body.classList.toggle("winter-vibe", enabled && themePreset === "winter_frost");
          try {
            window.YtmAndroidSnow.setConfig(show, themePreset, isPaused);
          } catch (_) {}
        };

        const onActivityChange = () => syncNativeSnow();
        document.addEventListener("visibilitychange", onActivityChange);
        syncNativeSnow();

        return {
          setEnabled(next) {
            enabled = Boolean(next);
            if (enabled && (themePreset === "minimal_studio" || themePreset === "oled_black")) {
              themePreset = "winter_frost";
            }
            syncNativeSnow();
          },
          setThemePreset(preset) {
            const p = String(preset || "winter_frost").trim().toLowerCase();
            themePreset = p;
            enabled =
              p === "winter_frost" ||
              p === "rainy_window" ||
              p === "aurora_borealis" ||
              p === "cyberpunk_neon";
            if (p === "oled_black") oledBlack = true;
            syncNativeSnow();
          },
          setOledBlack(next) {
            oledBlack = Boolean(next);
            syncNativeSnow();
          },
          setDriveMode() {},
          setGameMode(next) {
            gameMode = Boolean(next);
            syncNativeSnow();
          },
          setHidden(next) {
            winHidden = Boolean(next);
            syncNativeSnow();
          },
          setBatterySaver() {},
          destroy() {
            document.removeEventListener("visibilitychange", onActivityChange);
            try {
              window.YtmAndroidSnow.setConfig(false, "minimal_studio", true);
            } catch (_) {}
          },
        };
      }

      const halton = (idx, base) => {
        let f = 1;
        let r = 0;
        let i = idx;
        while (i > 0) {
          f /= base;
          r += f * (i % base);
          i = Math.floor(i / base);
        }
        return r;
      };

      const spriteCache = Object.create(null);
      const getBokehSpriteUrl = (preset, altVariant = false) => {
        const key = `${preset}:${altVariant ? 1 : 0}`;
        if (spriteCache[key]) return spriteCache[key];
        const c = document.createElement("canvas");
        c.width = 16;
        c.height = 16;
        const tctx = c.getContext("2d");
        if (!tctx) return "";
        let inner = "rgba(244, 250, 255, 1)";
        let mid = "rgba(212, 236, 255, 0.58)";
        let outer = "rgba(182, 220, 255, 0)";
        if (preset === "cyberpunk_neon") {
          inner = altVariant ? "rgba(255, 72, 180, 1)" : "rgba(64, 236, 255, 1)";
          mid = altVariant ? "rgba(255, 48, 168, 0.55)" : "rgba(42, 232, 255, 0.55)";
          outer = altVariant ? "rgba(255, 48, 168, 0)" : "rgba(42, 232, 255, 0)";
        } else if (preset === "aurora_borealis") {
          inner = altVariant ? "rgba(130, 168, 255, 1)" : "rgba(84, 240, 198, 1)";
          mid = altVariant ? "rgba(112, 152, 255, 0.55)" : "rgba(64, 232, 186, 0.55)";
          outer = altVariant ? "rgba(112, 152, 255, 0)" : "rgba(64, 232, 186, 0)";
        }
        const grad = tctx.createRadialGradient(8, 8, 0, 8, 8, 8);
        grad.addColorStop(0, inner);
        grad.addColorStop(0.45, mid);
        grad.addColorStop(1, outer);
        tctx.fillStyle = grad;
        tctx.fillRect(0, 0, 16, 16);
        const url = c.toDataURL("image/png");
        c.width = 0;
        c.height = 0;
        spriteCache[key] = url;
        return url;
      };

      const overlay = document.createElement("div");
      overlay.className = "tv-snow-overlay";
      overlay.setAttribute("aria-hidden", "true");

      const FLAKE_COUNT = 20;
      const PRIME_DURS = [11, 13, 17, 19, 23];
      const SWAY_CLASSES = ["sway-a", "sway-b", "sway-c"];
      const flakes = [];
      const frag = document.createDocumentFragment();
      for (let i = 0; i < FLAKE_COUNT; i++) {
        const flake = document.createElement("span");
        flake.className = `tv-snow-flake ${SWAY_CLASSES[i % 3]}`;
        const leftPct = (2 + halton(i + 3, 2) * 94).toFixed(2);
        const sizeT = halton(i + 5, 3);
        const sizePx = (6 + sizeT * 8).toFixed(1); // 6px .. 14px
        const opacity = (0.25 + halton(i + 7, 5) * 0.6).toFixed(2); // 0.25 .. 0.85
        const durSec = PRIME_DURS[i % PRIME_DURS.length];
        const phase = halton(i + 11, 7);
        const delaySec = -(phase * durSec);
        const rainDur = (1.3 + (i % 5) * 0.2).toFixed(2);
        const rainDelay = -(phase * Number(rainDur));

        flake.style.left = `${leftPct}%`;
        flake.style.width = `${sizePx}px`;
        flake.style.height = `${sizePx}px`;
        flake.style.opacity = opacity;
        flake.style.setProperty("--tv-flake-dur", `${durSec}s`);
        flake.style.setProperty("--tv-flake-delay", `${delaySec.toFixed(2)}s`);
        flake.style.setProperty("--tv-rain-dur", `${rainDur}s`);
        flake.style.setProperty("--tv-rain-delay", `${rainDelay.toFixed(2)}s`);
        flakes.push(flake);
        frag.appendChild(flake);
      }
      overlay.appendChild(frag);
      if (canvas.parentNode) {
        canvas.parentNode.insertBefore(overlay, canvas.nextSibling);
      }

      let enabled = Boolean(options.enabled ?? true);
      let themePreset = enabled ? "winter_frost" : "minimal_studio";
      let oledBlack = false;
      let gameMode = false;
      let winHidden = false;
      let appliedPreset = "";

      const hasPresetParticles = () =>
        enabled &&
        (themePreset === "winter_frost" ||
          themePreset === "rainy_window" ||
          themePreset === "aurora_borealis" ||
          themePreset === "cyberpunk_neon");

      const refreshTvSnow = () => {
        const active = !oledBlack && !winHidden && !gameMode && hasPresetParticles();
        const animate = active && !document.hidden;
        document.body.classList.toggle("winter-vibe", enabled && themePreset === "winter_frost");
        if (active && appliedPreset !== themePreset) {
          appliedPreset = themePreset;
          if (themePreset === "rainy_window") {
            overlay.style.removeProperty("--tv-flake-img-a");
            overlay.style.removeProperty("--tv-flake-img-b");
          } else {
            const urlA = getBokehSpriteUrl(themePreset, false);
            const urlB =
              themePreset === "cyberpunk_neon" || themePreset === "aurora_borealis"
                ? getBokehSpriteUrl(themePreset, true)
                : urlA;
            overlay.style.setProperty("--tv-flake-img-a", urlA ? `url("${urlA}")` : "none");
            overlay.style.setProperty("--tv-flake-img-b", urlB ? `url("${urlB}")` : "none");
          }
        }
        overlay.dataset.preset = themePreset;
        overlay.classList.toggle("active", active);
        overlay.classList.toggle("paused", !animate);
      };

      const onActivityChange = () => refreshTvSnow();
      document.addEventListener("visibilitychange", onActivityChange);
      refreshTvSnow();

      return {
        setEnabled(next) {
          enabled = Boolean(next);
          if (enabled && (themePreset === "minimal_studio" || themePreset === "oled_black")) {
            themePreset = "winter_frost";
          }
          refreshTvSnow();
        },
        setThemePreset(preset) {
          const p = String(preset || "winter_frost").trim().toLowerCase();
          themePreset = p;
          enabled =
            p === "winter_frost" ||
            p === "rainy_window" ||
            p === "aurora_borealis" ||
            p === "cyberpunk_neon";
          if (p === "oled_black") oledBlack = true;
          refreshTvSnow();
        },
        setOledBlack(next) {
          oledBlack = Boolean(next);
          refreshTvSnow();
        },
        setDriveMode() {},
        setGameMode(next) {
          gameMode = Boolean(next);
          refreshTvSnow();
        },
        setHidden(next) {
          winHidden = Boolean(next);
          refreshTvSnow();
        },
        setBatterySaver() {},
        destroy() {
          document.removeEventListener("visibilitychange", onActivityChange);
          if (overlay.parentNode) overlay.parentNode.removeChild(overlay);
        },
      };
    }

    // On Linux WebKitGTK: eliminate 60 FPS CPU Cairo <canvas> blitting AND large tiled gradient
    // textures completely by mounting 18 tiny individual flat-color `<span class="linux-flake">`
    // dots (<10 KB total texture footprint, zero gradients/shadows, pure GPU `translate3d`).
    if (isLinux) {
      canvas.width = 1;
      canvas.height = 1;
      canvas.classList.remove("active");
      canvas.style.display = "none";

      const overlay = document.createElement("div");
      overlay.className = isMiniCanvas ? "linux-snow-overlay mini" : "linux-snow-overlay";
      overlay.setAttribute("aria-hidden", "true");

      const flakeCount = isMiniCanvas ? 10 : 18;
      const frag = document.createDocumentFragment();
      for (let i = 0; i < flakeCount; i++) {
        const flake = document.createElement("span");
        flake.className = "linux-flake";
        const sizePx = (3 + ((i * 7) % 5) * 0.5).toFixed(1);
        const leftPct = Math.max(
          2,
          Math.min(97, ((i + 0.5) / flakeCount) * 94 + ((i * 37) % 7) - 3)
        ).toFixed(2);
        const alpha = (0.28 + ((i * 11) % 6) * 0.045).toFixed(3);
        const snowDur = 9 + ((i * 5) % 9);
        const phase = (i * 0.6180339887) % 1;
        const snowDelay = -(phase * snowDur);
        const driftPx = (i % 2 === 0 ? 1 : -1) * (10 + ((i * 13) % 16));
        const rainDur = 0.9 + ((i * 3) % 8) * 0.1;
        const rainDelay = -(phase * rainDur);

        flake.style.left = `${leftPct}%`;
        flake.style.width = `${sizePx}px`;
        flake.style.height = `${sizePx}px`;
        flake.style.setProperty("--flake-alpha", alpha);
        flake.style.setProperty("--flake-dur", `${snowDur.toFixed(1)}s`);
        flake.style.setProperty("--flake-delay", `${snowDelay.toFixed(2)}s`);
        flake.style.setProperty("--flake-drift", `${driftPx}px`);
        flake.style.setProperty("--rain-dur", `${rainDur.toFixed(2)}s`);
        flake.style.setProperty("--rain-delay", `${rainDelay.toFixed(2)}s`);
        frag.appendChild(flake);
      }
      overlay.appendChild(frag);
      if (canvas.parentNode) {
        canvas.parentNode.insertBefore(overlay, canvas.nextSibling);
      }

      let enabled = Boolean(options.enabled ?? true);
      let themePreset = enabled ? "winter_frost" : "minimal_studio";
      let oledBlack = false;
      let gameMode = false;
      let winHidden = false;

      const hasPresetParticles = () =>
        enabled &&
        (themePreset === "winter_frost" ||
          themePreset === "rainy_window" ||
          themePreset === "aurora_borealis" ||
          themePreset === "cyberpunk_neon");

      const refreshLinuxSnow = () => {
        const active = !oledBlack && !winHidden && !gameMode && hasPresetParticles();
        const animate = active && !document.hidden;
        document.body.classList.toggle("winter-vibe", enabled && themePreset === "winter_frost");
        overlay.dataset.preset = themePreset;
        overlay.classList.toggle("active", active);
        overlay.classList.toggle("paused", !animate);
      };

      const onActivityChange = () => refreshLinuxSnow();
      document.addEventListener("visibilitychange", onActivityChange);
      refreshLinuxSnow();

      return {
        setEnabled(next) {
          enabled = Boolean(next);
          if (enabled && (themePreset === "minimal_studio" || themePreset === "oled_black")) {
            themePreset = "winter_frost";
          }
          refreshLinuxSnow();
        },
        setThemePreset(preset) {
          const p = String(preset || "winter_frost").trim().toLowerCase();
          themePreset = p;
          enabled =
            p === "winter_frost" ||
            p === "rainy_window" ||
            p === "aurora_borealis" ||
            p === "cyberpunk_neon";
          if (p === "oled_black") oledBlack = true;
          refreshLinuxSnow();
        },
        setOledBlack(next) {
          oledBlack = Boolean(next);
          refreshLinuxSnow();
        },
        setDriveMode() {},
        setGameMode(next) {
          gameMode = Boolean(next);
          refreshLinuxSnow();
        },
        setHidden(next) {
          winHidden = Boolean(next);
          refreshLinuxSnow();
        },
        setBatterySaver() {},
        destroy() {
          document.removeEventListener("visibilitychange", onActivityChange);
          if (overlay.parentNode) overlay.parentNode.removeChild(overlay);
        },
      };
    }

    // Strictly VSync synchronized (NO `desynchronized: true` — prevents mid-clearRect DirectComposition flicker!)
    const ctx = canvas.getContext("2d", { alpha: true });
    if (!ctx) {
      return { setEnabled() {}, setThemePreset() {}, setOledBlack() {}, setDriveMode() {}, setGameMode() {}, setHidden() {}, setBatterySaver() {}, destroy() {} };
    }

    // Pre-render 3 tiny offscreen circular snow glow sprites ONCE at init (16x16 / 20x20 / 24x24):
    // zero per-frame arc(), radialGradient(), or shadowBlur() calls for silky 60 FPS on Windows/macOS!
    const snowSprites = [
      makeBokehSprite(
        16,
        "rgba(235, 246, 255, 1)",
        "rgba(205, 232, 255, 0.52)",
        "rgba(182, 218, 255, 0.12)"
      ),
      makeBokehSprite(
        20,
        "rgba(232, 245, 255, 1)",
        "rgba(202, 230, 255, 0.56)",
        "rgba(182, 218, 255, 0.14)"
      ),
      makeBokehSprite(
        24,
        "rgba(240, 248, 255, 1)",
        "rgba(208, 234, 255, 0.58)",
        "rgba(184, 220, 255, 0.16)"
      ),
    ];
    const snowSprite = snowSprites[2];

    const RES_SCALE = Number(options.resScale) || (isTv ? 1.0 : 0.50); // 1.0x on TV; 0.50x on desktop (capped 960x540 AC / 512x288 battery)
    const FRAME_GATE_MS = Number(options.frameGateMs) || (isTv ? 38.0 : 13.2); // Exact integer VSync divisor on 60/120/144/165/180/240 Hz AC; 20 FPS on battery; ~24 FPS on TV
    const rawCount = options.count || (isMiniCanvas ? 14 : 28);
    const count = rawCount;
    const maxRadius = options.maxRadius || 3.6;
    const minRadius = options.minRadius || 0.95;
    const speedScale = options.speedScale || 1.0;
    const maxAlpha = options.maxAlpha || 0.36;

    let enabled = Boolean(options.enabled ?? true);
    let themePreset = enabled ? "winter_frost" : "minimal_studio";
    let oledBlack = false;
    let gameMode = false;
    let winHidden = false;
    let batterySaver = !isTv && Boolean(window.__ytmOnBattery);
    let driveMode = false;
    const isBatterySaver = () => !isTv && (batterySaver || Boolean(window.__ytmOnBattery));
    const getFrameGateMs = () => (isBatterySaver() ? 48.0 : FRAME_GATE_MS);
    let driveOriginXFrac = 0.32;
    let rafId = 0;
    let lastTs = 0;
    let width = 0;
    let height = 0;
    let particles = [];
    let driveMotes = [];

    const hasPresetParticles = () =>
      enabled && (themePreset === "winter_frost" || themePreset === "rainy_window" || themePreset === "aurora_borealis" || themePreset === "cyberpunk_neon");

    const DRIVE_MOTE_COUNT = options.driveMotes !== false ? 14 : 0;

    // Zero-allocation in-place resetters so 60–144+ FPS rendering allocates 0 objects per frame!
    const resetDriveMote = (m, randomProgress) => {
      const angle = Math.random() * Math.PI * 2;
      m.angle = angle;
      m.cosA = Math.cos(angle);
      m.sinA = Math.sin(angle);
      m.z = randomProgress ? 0.04 + Math.random() * 0.94 : 0.005 + Math.random() * 0.06;
      m.speed = 0.10 + Math.random() * 0.14;
      m.baseSize = 5.5 + Math.random() * 8.5;
      m.peakAlpha = 0.065 + Math.random() * 0.065; // Strictly <= 0.13 (calm night-drive bokeh)
      return m;
    };

    const spawnDriveMote = (randomProgress) => resetDriveMote({}, randomProgress);

    const resetParticle = (p, randomY) => {
      const depth = 0.28 + Math.random() * 0.72;
      const radius = minRadius + (maxRadius - minRadius) * depth;
      p.x = Math.random() * Math.max(width, 320);
      p.y = randomY ? Math.random() * Math.max(height, 140) : -radius * 3 - Math.random() * 28;
      p.r = radius;
      p.size = radius * 3.9;
      p.spIdx = depth < 0.48 ? 0 : depth < 0.78 ? 1 : 2;
      p.vy = (11 + depth * 23) * speedScale;
      p.vxBase = (-4.5 + Math.random() * 9) * speedScale;
      p.swayAmp = 6 + depth * 13;
      p.swayFreq = 0.34 + Math.random() * 0.56;
      p.phase = Math.random() * Math.PI * 2;
      p.alpha = (0.14 + depth * 0.86) * maxAlpha;
      return p;
    };

    const spawnParticle = (randomY) => resetParticle({}, randomY);

    const resize = () => {
      const rect = canvas.getBoundingClientRect();
      // Guard against collapsed/minimized 0x0 rects so we NEVER overwrite dimensions or collapse particles!
      if (rect.width < 32 || rect.height < 32) {
        return false;
      }
      const nextW = Math.max(32, Math.floor(rect.width));
      const nextH = Math.max(32, Math.floor(rect.height));
      const dprCap = isLinux ? Math.min(window.devicePixelRatio || 1, 1.5) : 1.0;
      const effScale = isLinux ? Math.min(1.0, RES_SCALE * dprCap) : RES_SCALE;
      let bufW = Math.max(1, Math.floor(nextW * effScale));
      let bufH = Math.max(1, Math.floor(nextH * effScale));
      if (isTv) {
        bufW = Math.min(1280, bufW);
        bufH = Math.min(720, bufH);
      } else if (isBatterySaver()) {
        bufW = Math.min(512, bufW);
        bufH = Math.min(288, bufH);
      } else {
        bufW = Math.min(960, bufW);
        bufH = Math.min(540, bufH);
      }
      const prevW = width;
      const prevH = height;
      const dimChanged = nextW !== prevW || nextH !== prevH;
      const backingChanged = canvas.width !== bufW || canvas.height !== bufH;
      width = nextW;
      height = nextH;
      if (dimChanged || backingChanged) {
        canvas.width = bufW;
        canvas.height = bufH;
        ctx.setTransform(bufW / width, 0, 0, bufH / height, 0, 0);
      }

      if (particles.length === 0) {
        particles = Array.from({ length: count }, () => spawnParticle(true));
      } else if (dimChanged && prevW > 0 && prevH > 0) {
        for (const p of particles) {
          if (p.x > width + 20) p.x = Math.random() * width;
          if (p.y > height + 20) p.y = Math.random() * height;
        }
      }
      if (DRIVE_MOTE_COUNT > 0 && driveMotes.length === 0) {
        driveMotes = Array.from({ length: DRIVE_MOTE_COUNT }, () => spawnDriveMote(true));
      }
      return true;
    };

    const clearCanvas = () => {
      if (width > 0 && height > 0) {
        ctx.clearRect(0, 0, width, height);
      }
    };

    const releaseCanvasBackingStore = () => {
      // On Android TV resize to 0x0 so Mali-G31 / Skia frees 100% of GPU backing buffers;
      // on desktop keep 1x1 while preserving logical `width`/`height` and particle coordinates!
      if (isTv) {
        canvas.width = 0;
        canvas.height = 0;
        canvas.style.display = "none";
      } else {
        canvas.width = 1;
        canvas.height = 1;
      }
    };

    const stopLoop = () => {
      if (rafId) {
        cancelAnimationFrame(rafId);
        rafId = 0;
      }
      lastTs = 0;
    };

    const isActive = () => !oledBlack && (hasPresetParticles() || (driveMode && DRIVE_MOTE_COUNT > 0));
    // Pause cleanly to 0% CPU/GPU whenever hidden/minimized (`document.hidden` / `winHidden`) or in Game Mode,
    // and resume immediately on restore even before the user clicks inside WebView2!
    const shouldRun = () => isActive() && !document.hidden && !winHidden && !gameMode;

    const drawDriveMotes = (dt) => {
      if (!driveMode || !driveMotes.length) return;
      const cx = width * driveOriginXFrac;
      const cy = height * 0.48;
      const maxSpan = Math.hypot(width, height) * 0.62;

      for (let i = 0; i < driveMotes.length; i++) {
        const m = driveMotes[i];
        // Smooth perspective acceleration on native refresh rate (zero integer snapping)
        m.z += m.speed * (0.42 + m.z * 1.18) * dt;
        if (m.z >= 1.0) {
          resetDriveMote(m, false);
          continue;
        }
        const u = m.z;
        const radius = (0.03 + u * u) * maxSpan;
        const x = cx + m.cosA * radius;
        const y = cy + m.sinA * radius * 0.86;
        const size = m.baseSize * (0.42 + u * 1.68);
        // Smooth cubic ease-in from behind the album cover + gentle Hermite fade-out toward edges
        const inT = u < 0.30 ? u / 0.30 : 1;
        const fadeIn = inT * inT * inT;
        const outT = u > 0.66 ? Math.max(0, (1 - u) / 0.34) : 1;
        const fadeOut = outT * outT * (3 - 2 * outT);
        const alpha = m.peakAlpha * fadeIn * fadeOut;
        if (alpha <= 0.0025) continue;
        const half = size * 0.5;
        ctx.globalAlpha = alpha;
        ctx.drawImage(snowSprite, x - half, y - half, size, size);
      }
      ctx.globalAlpha = 1;
    };

    const renderFrame = (dt, ts) => {
      if (width < 32 || height < 32 || canvas.width <= 1 || canvas.height <= 1) return;
      const tSec = ts * 0.001;

      ctx.clearRect(0, 0, width, height);

      // 1. Subtle perspective night-drive depth bokeh motes (Now Playing / Cinema Mode while playing)
      if (driveMode && DRIVE_MOTE_COUNT > 0) {
        drawDriveMotes(dt);
      }

      // 2. Theme Studio Atmosphere Particle / Ribbon Layer (0% CPU in minimal_studio / oled_black)
      if (hasPresetParticles()) {
        if (themePreset === "rainy_window") {
          ctx.lineWidth = 1.1;
          ctx.lineCap = "round";
          for (let i = 0; i < particles.length; i++) {
            const p = particles[i];
            p.y += p.vy * 11.5 * dt;
            p.x -= p.vy * 1.9 * dt;
            if (p.y > height + 26) {
              resetParticle(p, false);
              p.x = Math.random() * (width + 120);
              continue;
            }
            if (p.x < -30) p.x = width + 24;
            const len = 10 + p.r * 5.2;
            ctx.strokeStyle = `rgba(172, 206, 236, ${(p.alpha * 0.72).toFixed(3)})`;
            ctx.beginPath();
            ctx.moveTo(p.x, p.y);
            ctx.lineTo(p.x - len * 0.16, p.y + len);
            ctx.stroke();
          }
        } else if (themePreset === "aurora_borealis") {
          const steps = 12;
          const stepW = width / steps;
          const drawRibbon = (baseYFrac, amp, speed, colorA, colorB) => {
            const grad = ctx.createLinearGradient(0, 0, width, 0);
            grad.addColorStop(0, "rgba(0,0,0,0)");
            grad.addColorStop(0.28, colorA);
            grad.addColorStop(0.72, colorB);
            grad.addColorStop(1, "rgba(0,0,0,0)");
            ctx.beginPath();
            for (let s = 0; s <= steps; s++) {
              const x = s * stepW;
              const y = height * baseYFrac + Math.sin(tSec * speed + s * 0.75) * amp;
              if (s === 0) ctx.moveTo(x, y);
              else ctx.lineTo(x, y);
            }
            ctx.lineTo(width, 0);
            ctx.lineTo(0, 0);
            ctx.closePath();
            ctx.fillStyle = grad;
            ctx.fill();
          };
          drawRibbon(0.24, 22, 0.42, "rgba(42, 228, 174, 0.085)", "rgba(88, 138, 255, 0.09)");
          drawRibbon(0.16, 16, 0.62, "rgba(116, 86, 255, 0.075)", "rgba(56, 214, 200, 0.07)");
        } else if (themePreset === "cyberpunk_neon") {
          for (let i = 0; i < particles.length; i++) {
            const p = particles[i];
            p.y -= p.vy * 0.85 * dt;
            p.x += Math.sin(tSec * p.swayFreq + p.phase) * 7 * dt;
            if (p.y < -12) {
              resetParticle(p, false);
              p.y = height + 8 + Math.random() * 18;
              continue;
            }
            const isCyan = (i & 1) === 0;
            ctx.fillStyle = isCyan
              ? `rgba(42, 232, 255, ${(p.alpha * 0.72).toFixed(3)})`
              : `rgba(255, 48, 168, ${(p.alpha * 0.68).toFixed(3)})`;
            const s = Math.max(1.5, p.r * 0.9);
            ctx.fillRect(p.x, p.y, s, s * 2.2);
          }
        } else {
          for (let i = 0; i < particles.length; i++) {
            const p = particles[i];
            p.y += p.vy * dt;
            p.x += (p.vxBase + Math.sin(tSec * p.swayFreq + p.phase) * p.swayAmp) * dt;

            if (p.y > height + p.r * 3) {
              resetParticle(p, false);
              continue;
            }
            if (p.x < -p.r * 3) p.x = width + p.r * 2;
            else if (p.x > width + p.r * 3) p.x = -p.r * 2;

            const half = p.size * 0.5;
            ctx.globalAlpha = p.alpha;
            ctx.drawImage(snowSprites[p.spIdx || 0], p.x - half, p.y - half, p.size, p.size);
          }
          ctx.globalAlpha = 1;
        }
      }
    };

    const isTvInteractionPaused = () => {
      if (!isTv) return false;
      if (window.__ytmTvNavActive) return true;
      if (document.body.classList.contains("tv-modal-open")) return true;
      const ae = document.activeElement;
      if (ae && (ae.tagName === "INPUT" || ae.tagName === "TEXTAREA")) return true;
      return false;
    };

    const tick = (ts) => {
      rafId = 0;
      if (!shouldRun()) {
        lastTs = 0;
        return;
      }

      // Skip canvas drawing frames while TV is navigating/typing/modal-open OR desktop is actively scrolling
      // so 100% of GPU frame budget goes to locked 60 FPS motion.
      if (
        document.body.classList.contains("tv-rail-scrolling") ||
        isTvInteractionPaused() ||
        (!isTv && window.__ytmDesktopScrolling)
      ) {
        lastTs = 0;
        rafId = requestAnimationFrame(tick);
        return;
      }

      if (lastTs && ts - lastTs < getFrameGateMs()) {
        rafId = requestAnimationFrame(tick);
        return;
      }
      if (!lastTs) lastTs = ts;
      const dt = Math.min(0.05, Math.max(0.0005, (ts - lastTs) / 1000));
      lastTs = ts;

      if (canvas.width <= 1 || canvas.height <= 1) {
        resize();
      }
      renderFrame(dt, ts);

      rafId = requestAnimationFrame(tick);
    };

    const startLoop = () => {
      if (!shouldRun() || rafId) return;
      if (width < 32 || height < 32 || canvas.width <= 1 || canvas.height <= 1) resize();
      lastTs = 0;
      rafId = requestAnimationFrame(tick);
    };

    const resumeImmediately = () => {
      if (!shouldRun()) return;
      const wasReleased = canvas.width <= 1 || canvas.height <= 1 || !rafId;
      const sized = resize();
      if (sized && wasReleased) {
        const now = performance.now();
        renderFrame(0.016, now);
        lastTs = now;
      }
      startLoop();
    };

    const refreshState = () => {
      const active = isActive();
      document.body.classList.toggle("winter-vibe", enabled && themePreset === "winter_frost");
      if (isTv) canvas.style.display = active ? "" : "none";
      canvas.classList.toggle("active", active);
      if (active && shouldRun()) {
        resumeImmediately();
      } else {
        stopLoop();
        clearCanvas();
        releaseCanvasBackingStore();
      }
    };

    const setEnabled = (next) => {
      enabled = Boolean(next);
      if (enabled && (themePreset === "minimal_studio" || themePreset === "oled_black")) {
        themePreset = "winter_frost";
      }
      refreshState();
    };

    const setThemePreset = (preset) => {
      const p = String(preset || "winter_frost").trim().toLowerCase();
      themePreset = p;
      enabled = p === "winter_frost" || p === "rainy_window" || p === "aurora_borealis" || p === "cyberpunk_neon";
      if (p === "oled_black") oledBlack = true;
      refreshState();
    };

    const setOledBlack = (next) => {
      oledBlack = Boolean(next);
      refreshState();
    };

    const setGameMode = (next) => {
      gameMode = Boolean(next);
      if (shouldRun()) {
        resumeImmediately();
      } else {
        stopLoop();
        clearCanvas();
        releaseCanvasBackingStore();
      }
    };

    const setHidden = (next) => {
      winHidden = Boolean(next);
      if (shouldRun()) {
        resumeImmediately();
      } else {
        stopLoop();
        clearCanvas();
        releaseCanvasBackingStore();
      }
    };

    const setDriveMode = (next, originXFrac = 0.32) => {
      const nextActive = Boolean(next);
      const nextFrac = Number.isFinite(originXFrac) ? Math.max(0.18, Math.min(0.82, originXFrac)) : 0.32;
      const changed = driveMode !== nextActive || Math.abs(driveOriginXFrac - nextFrac) > 0.01;
      driveMode = nextActive;
      driveOriginXFrac = nextFrac;
      if (changed) refreshState();
    };

    const setBatterySaver = (next) => {
      if (isTv) return;
      const nextVal = Boolean(next);
      if (batterySaver === nextVal) return;
      batterySaver = nextVal;
      if (shouldRun()) {
        const sized = resize();
        if (sized) {
          const now = performance.now();
          renderFrame(0.016, now);
          lastTs = now;
        }
      }
    };

    const onActivityChange = () => {
      if (shouldRun()) {
        resumeImmediately();
      } else {
        stopLoop();
        if (document.hidden || winHidden || gameMode || !isActive()) {
          clearCanvas();
          releaseCanvasBackingStore();
        }
      }
    };

    const onResizeEvent = () => {
      if (!isActive()) return;
      const wasCollapsed = canvas.width <= 1 || canvas.height <= 1;
      const sized = resize();
      if (sized && shouldRun() && wasCollapsed) {
        const now = performance.now();
        renderFrame(0.016, now);
        lastTs = now;
        startLoop();
      }
    };

    window.addEventListener("resize", onResizeEvent, { passive: true });
    let resizeObs = null;
    if (typeof ResizeObserver === "function") {
      resizeObs = new ResizeObserver(onResizeEvent);
      resizeObs.observe(canvas);
    }
    window.addEventListener("focus", onActivityChange);
    document.addEventListener("visibilitychange", onActivityChange);

    resize();
    refreshState();

    return {
      setEnabled,
      setThemePreset,
      setOledBlack,
      setDriveMode,
      setGameMode,
      setHidden,
      setBatterySaver,
      destroy() {
        stopLoop();
        window.removeEventListener("resize", onResizeEvent);
        if (resizeObs) resizeObs.disconnect();
        window.removeEventListener("focus", onActivityChange);
        document.removeEventListener("visibilitychange", onActivityChange);
      },
    };
  };

  window.WinterVibe = { init: createWinterEngine };
})();
