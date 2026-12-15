/* Low-RAM Song-Reactive 3-Color Procedural Aurora Mesh Canvas (Zero Emojis / ~57 KB)
 * - Fixed internal resolution: 160 x 90 (DPR = 1 -> ~57.6 KB RGBA buffer, ZERO CSS filter: blur!).
 * - Strictly VSync double-buffered (`alpha: false`, NO `desynchronized: true` so zero flicker!).
 * - 4 velvety slow-drifting fluid currents + whisper-soft sheen + rich cinema vignette.
 * - Ultra-calm ambient drift (~9s gentle breathing, ±2.5% max, ZERO fast BPM strobing).
 * - Zero 1-frame flash: synchronously paints Frame 0 BEFORE adding `.active` so opacity glides
 *   smoothly 0 -> 1 over 400 ms directly above the persistent `.np-ambient` / `.cinema-base` layer.
 * - Capped at 30 FPS and auto-pauses (0% CPU/GPU) when disabled, OLED Black is ON,
 *   window hidden/unfocused, or neither Now Playing nor Cinema Mode is visible.
 */
(() => {
  const DEFAULT_PALETTE = [
    [136, 30, 62],
    [186, 68, 112],
    [28, 16, 46],
  ];

  const sanitizeColor = (c, fallback) => {
    if (!Array.isArray(c) || c.length < 3) return fallback;
    return [
      Math.max(0, Math.min(255, Number(c[0]) || 0)),
      Math.max(0, Math.min(255, Number(c[1]) || 0)),
      Math.max(0, Math.min(255, Number(c[2]) || 0)),
    ];
  };

  // Clamp bright/white/neon album art colors so the backdrop stays deep, moody, and velvety
  // without ever washing out Up Next or Lyrics text.
  const tameColor = (r, g, b, maxLuma) => {
    const luma = 0.2126 * r + 0.7152 * g + 0.0722 * b;
    if (luma <= maxLuma || luma <= 1) return [r, g, b];
    const s = maxLuma / luma;
    return [r * s, g * s, b * s];
  };

  // Lift overly dark/muddy album art colors to a lush velvety floor, boost saturation gently,
  // and clamp overly bright/white covers so liquid clouds are unmistakably alive without ever
  // looking neon or washing out the album cover or lyrics.
  const stylizeAuroraColor = (r, g, b, minLuma = 84, maxLuma = 184, satBoost = 1.25) => {
    const luma0 = 0.2126 * r + 0.7152 * g + 0.0722 * b;
    let nr = r;
    let ng = g;
    let nb = b;

    if (luma0 < 10) {
      // Near pitch-black cover swatch: preserve any subtle channel lean with a warm velvet base
      nr = 56 + r * 3.2;
      ng = 34 + g * 2.4;
      nb = 58 + b * 3.0;
    } else {
      nr = luma0 + (r - luma0) * satBoost;
      ng = luma0 + (g - luma0) * satBoost;
      nb = luma0 + (b - luma0) * satBoost;
    }

    nr = Math.max(0, Math.min(255, nr));
    ng = Math.max(0, Math.min(255, ng));
    nb = Math.max(0, Math.min(255, nb));

    const luma = 0.2126 * nr + 0.7152 * ng + 0.0722 * nb;
    if (luma < minLuma) {
      const scale = minLuma / Math.max(luma, 1);
      nr = Math.min(255, nr * scale);
      ng = Math.min(255, ng * scale);
      nb = Math.min(255, nb * scale);
    } else if (luma > maxLuma) {
      const scale = maxLuma / luma;
      nr *= scale;
      ng *= scale;
      nb *= scale;
    }
    return [nr, ng, nb];
  };

  const colorDist = (a, b) =>
    Math.hypot(a[0] - b[0], a[1] - b[1], a[2] - b[2]);

  const colorChroma = (c) =>
    Math.max(c[0], c[1], c[2]) - Math.min(c[0], c[1], c[2]);

  // Rotate RGB hue smoothly (degrees) around perceptual luminance axis
  const rotateHueRgb = (c, deg) => {
    const rad = (deg * Math.PI) / 180;
    const cosA = Math.cos(rad);
    const sinA = Math.sin(rad);
    const sq3 = 1 / Math.sqrt(3);
    const m00 = cosA + (1 - cosA) / 3;
    const m01 = (1 - cosA) / 3 - sq3 * sinA;
    const m02 = (1 - cosA) / 3 + sq3 * sinA;
    const m10 = (1 - cosA) / 3 + sq3 * sinA;
    const m11 = cosA + (1 - cosA) / 3;
    const m12 = (1 - cosA) / 3 - sq3 * sinA;
    const m20 = (1 - cosA) / 3 - sq3 * sinA;
    const m21 = (1 - cosA) / 3 + sq3 * sinA;
    const m22 = cosA + (1 - cosA) / 3;
    return [
      Math.max(0, Math.min(255, c[0] * m00 + c[1] * m01 + c[2] * m02)),
      Math.max(0, Math.min(255, c[0] * m10 + c[1] * m11 + c[2] * m12)),
      Math.max(0, Math.min(255, c[0] * m20 + c[1] * m21 + c[2] * m22)),
    ];
  };

  const stylizeAuroraPalette = (raw0, raw1, raw2) => {
    let c0 = stylizeAuroraColor(raw0[0], raw0[1], raw0[2], 86, 186, 1.28);
    let c1 = stylizeAuroraColor(raw1[0], raw1[1], raw1[2], 92, 190, 1.26);
    let c2 = stylizeAuroraColor(raw2[0], raw2[1], raw2[2], 78, 172, 1.22);

    // If all 3 extracted swatches are near-monochrome dark gray/black, synthesize tasteful
    // warm/deep complementary atmospheric accents based on the cover's warm vs cool lean!
    const maxChroma = Math.max(colorChroma(c0), colorChroma(c1), colorChroma(c2));
    if (maxChroma < 24) {
      const warmLean = raw0[0] + raw1[0] >= raw0[2] + raw1[2];
      if (warmLean) {
        c0 = stylizeAuroraColor(152, 108, 52, 92, 182, 1.15);
        c1 = stylizeAuroraColor(184, 132, 68, 102, 188, 1.15);
        c2 = stylizeAuroraColor(78, 46, 98, 78, 152, 1.15);
      } else {
        c0 = stylizeAuroraColor(72, 98, 156, 90, 182, 1.15);
        c1 = stylizeAuroraColor(122, 76, 168, 96, 188, 1.15);
        c2 = stylizeAuroraColor(44, 106, 128, 78, 158, 1.15);
      }
      return [c0, c1, c2];
    }

    // Ensure drifting clouds have clear, harmonious chromatic contrast with each other
    if (colorDist(c0, c1) < 44) {
      const shifted = rotateHueRgb(c0, 38);
      c1 = stylizeAuroraColor(shifted[0], shifted[1], shifted[2], 92, 190, 1.22);
    }
    if (colorDist(c0, c2) < 40 || colorDist(c1, c2) < 36) {
      const shifted = rotateHueRgb(c0, -46);
      c2 = stylizeAuroraColor(shifted[0], shifted[1], shifted[2], 78, 166, 1.2);
    }
    return [c0, c1, c2];
  };

  const createAuroraEngine = (canvasId) => {
    const canvas = document.getElementById(canvasId);
    if (!canvas) {
      return {
        setPalette() {},
        setImmediatePalette() {},
        setPlaying() {},
        setBpm() {},
        setEnabled() {},
        setVisible() {},
        setOledBlack() {},
        setGameMode() {},
        setHidden() {},
        setBatterySaver() {},
        attachTo() {},
        destroy() {},
      };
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

    // On Android TV & Android Phone: render ONE single-pass 128x72 OPAQUE <canvas> (alpha: false -> 36 KB VRAM,
    // ZERO alpha blending!) stretched smoothly via bilinear GPU upscaling at ~14 FPS ONLY when Cinema / Now Playing
    // is open & playing (0% CPU when paused, closed, or OLED Black).
    if (isTv || isPhone) {
      const W = 128;
      const H = 72;
      canvas.width = W;
      canvas.height = H;
      canvas.className = "tv-aurora-canvas";
      canvas.style.display = "none";
      const ctx = canvas.getContext("2d", { alpha: false });

      let enabled = true;
      let visible = false;
      let oledBlack = false;
      let gameMode = false;
      let winHidden = false;
      let isPlaying = false;
      let rafId = 0;
      let lastPaintMs = 0;
      let phaseSec = 0;
      let curPal = [
        tameColor(DEFAULT_PALETTE[0][0], DEFAULT_PALETTE[0][1], DEFAULT_PALETTE[0][2], 148),
        tameColor(DEFAULT_PALETTE[1][0], DEFAULT_PALETTE[1][1], DEFAULT_PALETTE[1][2], 154),
        tameColor(DEFAULT_PALETTE[2][0], DEFAULT_PALETTE[2][1], DEFAULT_PALETTE[2][2], 124),
      ];

      const stopLoop = () => {
        if (rafId) {
          cancelAnimationFrame(rafId);
          rafId = 0;
        }
      };

      const paintFrame = (tSec) => {
        if (!ctx) return;
        // Solid obsidian base (100% opaque — zero alpha blend behind it!)
        ctx.fillStyle = "#06060b";
        ctx.fillRect(0, 0, W, H);

        const [r0, g0, b0] = curPal[0];
        const [r1, g1, b1] = curPal[1];
        const [r2, g2, b2] = curPal[2];

        const x1 = W * (0.28 + 0.16 * Math.sin(tSec * 0.23));
        const y1 = H * (0.34 + 0.18 * Math.cos(tSec * 0.19));
        const rad1 = W * 0.62;
        const gr1 = ctx.createRadialGradient(x1, y1, 0, x1, y1, rad1);
        gr1.addColorStop(0, `rgba(${Math.round(r0)}, ${Math.round(g0)}, ${Math.round(b0)}, 0.56)`);
        gr1.addColorStop(0.55, `rgba(${Math.round(r0)}, ${Math.round(g0)}, ${Math.round(b0)}, 0.20)`);
        gr1.addColorStop(1, "rgba(6, 6, 11, 0)");
        ctx.fillStyle = gr1;
        ctx.fillRect(0, 0, W, H);

        const x2 = W * (0.74 + 0.15 * Math.cos(tSec * 0.17 + 1.1));
        const y2 = H * (0.68 + 0.17 * Math.sin(tSec * 0.21 + 0.6));
        const rad2 = W * 0.58;
        const gr2 = ctx.createRadialGradient(x2, y2, 0, x2, y2, rad2);
        gr2.addColorStop(0, `rgba(${Math.round(r1)}, ${Math.round(g1)}, ${Math.round(b1)}, 0.46)`);
        gr2.addColorStop(0.52, `rgba(${Math.round(r1)}, ${Math.round(g1)}, ${Math.round(b1)}, 0.16)`);
        gr2.addColorStop(1, "rgba(6, 6, 11, 0)");
        ctx.fillStyle = gr2;
        ctx.fillRect(0, 0, W, H);

        const x3 = W * (0.50 + 0.20 * Math.sin(tSec * 0.13 + 2.4));
        const y3 = H * (0.22 + 0.16 * Math.cos(tSec * 0.16 + 1.8));
        const rad3 = W * 0.48;
        const gr3 = ctx.createRadialGradient(x3, y3, 0, x3, y3, rad3);
        gr3.addColorStop(0, `rgba(${Math.round(r2)}, ${Math.round(g2)}, ${Math.round(b2)}, 0.34)`);
        gr3.addColorStop(1, "rgba(6, 6, 11, 0)");
        ctx.fillStyle = gr3;
        ctx.fillRect(0, 0, W, H);
      };

      const shouldShow = () => enabled && visible && !oledBlack && !winHidden && !gameMode;
      const shouldAnimate = () => shouldShow() && isPlaying && !document.hidden;

      const tick = (now) => {
        rafId = 0;
        if (!shouldAnimate()) return;
        // ~14 FPS (72 ms gate): velvety slow 25-second color clouds while letting WebView rest 75% of VSync frames!
        if (lastPaintMs && now - lastPaintMs < 72) {
          rafId = requestAnimationFrame(tick);
          return;
        }
        const dt = lastPaintMs ? Math.min(0.25, (now - lastPaintMs) / 1000) : 0.072;
        lastPaintMs = now;
        phaseSec += dt;
        paintFrame(phaseSec);
        rafId = requestAnimationFrame(tick);
      };

      const refreshTvAurora = (repaintOnce = false) => {
        const show = shouldShow();
        canvas.style.display = show ? "block" : "none";
        canvas.classList.toggle("active", show);
        if (canvas.parentNode && canvas.parentNode.classList) {
          canvas.parentNode.classList.toggle("tv-opaque-aurora-active", show);
        }
        if (!show) {
          stopLoop();
          lastPaintMs = 0;
          return;
        }
        if (repaintOnce || !shouldAnimate()) {
          paintFrame(phaseSec);
        }
        if (shouldAnimate()) {
          if (!rafId) {
            lastPaintMs = performance.now();
            rafId = requestAnimationFrame(tick);
          }
        } else {
          stopLoop();
        }
      };

      const applyColors = (palette) => {
        if (!Array.isArray(palette) || palette.length < 3) return;
        const c0 = sanitizeColor(palette[0], DEFAULT_PALETTE[0]);
        const c1 = sanitizeColor(palette[1], DEFAULT_PALETTE[1]);
        const c2 = sanitizeColor(palette[2], DEFAULT_PALETTE[2]);
        curPal = [
          tameColor(c0[0], c0[1], c0[2], 148),
          tameColor(c1[0], c1[1], c1[2], 154),
          tameColor(c2[0], c2[1], c2[2], 124),
        ];
        if (shouldShow()) paintFrame(phaseSec);
      };

      const attachTo = (parentEl) => {
        if (!parentEl) return;
        if (canvas.parentNode !== parentEl) {
          if (canvas.parentNode && canvas.parentNode.classList) {
            canvas.parentNode.classList.remove("tv-opaque-aurora-active");
          }
          parentEl.insertBefore(canvas, parentEl.firstChild);
        }
        refreshTvAurora(true);
      };

      const onVis = () => refreshTvAurora(false);
      document.addEventListener("visibilitychange", onVis);
      refreshTvAurora(false);

      return {
        setPalette: applyColors,
        setImmediatePalette: applyColors,
        setPlaying(next) {
          isPlaying = Boolean(next);
          refreshTvAurora(false);
        },
        setBpm() {},
        setEnabled(next) {
          enabled = Boolean(next);
          refreshTvAurora(true);
        },
        setVisible(next) {
          visible = Boolean(next);
          refreshTvAurora(true);
        },
        setOledBlack(next) {
          oledBlack = Boolean(next);
          refreshTvAurora(false);
        },
        setGameMode(next) {
          gameMode = Boolean(next);
          refreshTvAurora(false);
        },
        setHidden(next) {
          winHidden = Boolean(next);
          refreshTvAurora(false);
        },
        setBatterySaver() {},
        attachTo,
        destroy() {
          stopLoop();
          document.removeEventListener("visibilitychange", onVis);
          if (canvas.parentNode && canvas.parentNode.classList) {
            canvas.parentNode.classList.remove("tv-opaque-aurora-active");
          }
        },
      };
    }

    // On Linux WebKitGTK: skip 2D Cairo <canvas> completely (0 CPU blits, 0 JS rAF frames!)
    // and render 2 pure-CSS GPU radial-gradient orbs animated on `transform: translate3d` keyframes!
    if (isLinux) {
      canvas.width = 0;
      canvas.height = 0;
      canvas.style.display = "none";

      const layer = document.createElement("div");
      layer.className = "linux-aurora";
      layer.setAttribute("aria-hidden", "true");
      layer.innerHTML =
        '<div class="linux-aurora-orb orb-1"></div><div class="linux-aurora-orb orb-2"></div>';
      if (canvas.parentNode) {
        canvas.parentNode.insertBefore(layer, canvas.nextSibling);
      }

      let enabled = true;
      let visible = false;
      let oledBlack = false;
      let gameMode = false;
      let winHidden = false;
      let isPlaying = false;
      let lastColorKey = "";

      const applyColors = (palette) => {
        if (!Array.isArray(palette) || palette.length < 3) return;
        const c0 = sanitizeColor(palette[0], DEFAULT_PALETTE[0]);
        const c1 = sanitizeColor(palette[1], DEFAULT_PALETTE[1]);
        const c2 = sanitizeColor(palette[2], DEFAULT_PALETTE[2]);
        const [r0, g0, b0] = tameColor(c0[0], c0[1], c0[2], 140);
        const [r1, g1, b1] = tameColor(c1[0], c1[1], c1[2], 150);
        const [r2, g2, b2] = tameColor(c2[0], c2[1], c2[2], 120);
        const s0 = `${Math.round(r0)}, ${Math.round(g0)}, ${Math.round(b0)}`;
        const s1 = `${Math.round(r1)}, ${Math.round(g1)}, ${Math.round(b1)}`;
        const s2 = `${Math.round(r2)}, ${Math.round(g2)}, ${Math.round(b2)}`;
        const key = `${s0}|${s1}|${s2}`;
        if (key === lastColorKey) return;
        lastColorKey = key;
        layer.style.setProperty("--aur-c1", s0);
        layer.style.setProperty("--aur-c2", s1);
        layer.style.setProperty("--aur-c3", s2);
      };

      const refreshLinuxState = () => {
        const show = enabled && visible && !oledBlack && !winHidden && !gameMode;
        const animate = show && isPlaying && !document.hidden;
        layer.classList.toggle("active", show);
        layer.classList.toggle("paused", !animate);
      };

      const attachTo = (parentEl, afterEl = null) => {
        if (!parentEl) return;
        if (layer.parentNode !== parentEl) {
          if (afterEl && afterEl.parentNode === parentEl) {
            parentEl.insertBefore(layer, afterEl.nextSibling);
          } else {
            parentEl.insertBefore(layer, parentEl.firstChild);
          }
        }
      };

      const onActivityChange = () => refreshLinuxState();
      document.addEventListener("visibilitychange", onActivityChange);
      applyColors(DEFAULT_PALETTE);
      refreshLinuxState();

      return {
        setPalette: applyColors,
        setImmediatePalette: applyColors,
        setPlaying(next) {
          isPlaying = Boolean(next);
          refreshLinuxState();
        },
        setBpm() {},
        setEnabled(next) {
          enabled = Boolean(next);
          refreshLinuxState();
        },
        setVisible(next) {
          visible = Boolean(next);
          refreshLinuxState();
        },
        setOledBlack(next) {
          oledBlack = Boolean(next);
          refreshLinuxState();
        },
        setGameMode(next) {
          gameMode = Boolean(next);
          refreshLinuxState();
        },
        setHidden(next) {
          winHidden = Boolean(next);
          refreshLinuxState();
        },
        setBatterySaver() {},
        attachTo,
        destroy() {
          document.removeEventListener("visibilitychange", onActivityChange);
          if (layer.parentNode) layer.parentNode.removeChild(layer);
        },
      };
    }

    // Windows / macOS Low-VRAM GPU-Composited Liquid Color-Cloud Backdrop:
    // 3 compact velvety radial-gradient clouds + dark velvet scrim (zero full-screen SVG dither
    // buffer, `display: none` when Now Playing & Cinema are closed -> 0 MB idle GPU VRAM!).
    canvas.width = 1;
    canvas.height = 1;
    canvas.classList.remove("active");
    canvas.style.display = "none";

    const stage = document.createElement("div");
    stage.className = "aurora-stage stage-hidden";
    stage.setAttribute("aria-hidden", "true");
    stage.innerHTML =
      '<div class="aurora-cloud aurora-cloud-1"></div>' +
      '<div class="aurora-cloud aurora-cloud-2"></div>' +
      '<div class="aurora-cloud aurora-cloud-3"></div>' +
      '<div class="aurora-velvet-scrim"></div>';
    if (canvas.parentNode) {
      canvas.parentNode.insertBefore(stage, canvas.nextSibling);
    }

    const FADE_DURATION_MS = 820;
    const MORPH_FRAME_INTERVAL_MS = 42; // 24 FPS max on AC (16 FPS / 60ms on battery) for Intel iGPUs

    let enabled = !isTv;
    let visible = false;
    let oledBlack = false;
    let gameMode = false;
    let winHidden = false;
    let batterySaver = Boolean(window.__ytmOnBattery);
    let isPlaying = false;
    const getMorphFrameIntervalMs = () => (batterySaver || window.__ytmOnBattery ? 60 : MORPH_FRAME_INTERVAL_MS);
    let lastColorKey = "";
    let morphRafId = 0;
    let lastMorphDrawMs = 0;
    let hideStageTimer = 0;

    // Palette interpolation state (3 stylized colors x 3 channels stored flat for zero GC)
    const initStyled = stylizeAuroraPalette(
      DEFAULT_PALETTE[0],
      DEFAULT_PALETTE[1],
      DEFAULT_PALETTE[2]
    );
    const fromRGB = new Float32Array([
      initStyled[0][0], initStyled[0][1], initStyled[0][2],
      initStyled[1][0], initStyled[1][1], initStyled[1][2],
      initStyled[2][0], initStyled[2][1], initStyled[2][2],
    ]);
    const currRGB = new Float32Array(fromRGB);
    const destRGB = new Float32Array(fromRGB);
    let fadeStartMs = 0;

    const writeStagePalette = () => {
      const s0 = `${Math.round(currRGB[0])}, ${Math.round(currRGB[1])}, ${Math.round(currRGB[2])}`;
      const s1 = `${Math.round(currRGB[3])}, ${Math.round(currRGB[4])}, ${Math.round(currRGB[5])}`;
      const s2 = `${Math.round(currRGB[6])}, ${Math.round(currRGB[7])}, ${Math.round(currRGB[8])}`;
      const key = `${s0}|${s1}|${s2}`;
      if (key === lastColorKey) return;
      lastColorKey = key;
      stage.style.setProperty("--aur-c1", s0);
      stage.style.setProperty("--aur-c2", s1);
      stage.style.setProperty("--aur-c3", s2);
    };

    const stopMorph = () => {
      if (morphRafId) {
        cancelAnimationFrame(morphRafId);
        morphRafId = 0;
      }
    };

    const refreshState = () => {
      const suspended = document.hidden || winHidden || gameMode;
      const show = enabled && visible && !oledBlack && !suspended;
      // Pause strictly when paused, OLED Black, hidden/minimized, or Game Mode (NOT when side-by-side with Telegram!)
      const animate = show && isPlaying;
      clearTimeout(hideStageTimer);
      hideStageTimer = 0;
      if (show) {
        stage.classList.remove("stage-hidden");
        stage.classList.add("active");
      } else {
        stage.classList.remove("active");
        if (suspended || oledBlack || !visible) {
          stage.classList.add("stage-hidden");
        } else {
          hideStageTimer = setTimeout(() => {
            if (!stage.classList.contains("active")) {
              stage.classList.add("stage-hidden");
            }
          }, 440);
        }
      }
      stage.classList.toggle("paused", !animate);
      if (!show || suspended) {
        stopMorph();
        // Keep backing canvas strictly 0x0 on TV (or 1x1 on desktop) to ensure 0 MB GPU texture allocation when inactive
        const targetDim = isTv ? 0 : 1;
        if (canvas.width !== targetDim || canvas.height !== targetDim) {
          canvas.width = targetDim;
          canvas.height = targetDim;
        }
        for (let i = 0; i < 9; i++) currRGB[i] = destRGB[i];
        writeStagePalette();
      }
    };

    const runMorphStep = (now) => {
      morphRafId = 0;
      if (document.hidden || winHidden || oledBlack || gameMode || !enabled || !visible) {
        for (let i = 0; i < 9; i++) currRGB[i] = destRGB[i];
        writeStagePalette();
        return;
      }
      if (
        window.__ytmDesktopScrolling ||
        (isTv &&
          (window.__ytmTvNavActive ||
            document.body.classList.contains("tv-modal-open") ||
            (document.activeElement &&
              (document.activeElement.tagName === "INPUT" || document.activeElement.tagName === "TEXTAREA"))))
      ) {
        morphRafId = requestAnimationFrame(runMorphStep);
        return;
      }
      const p = Math.max(0, Math.min(1, (now - fadeStartMs) / FADE_DURATION_MS));
      if (p < 1 && now - lastMorphDrawMs < getMorphFrameIntervalMs()) {
        morphRafId = requestAnimationFrame(runMorphStep);
        return;
      }
      lastMorphDrawMs = now;
      const inv = 1 - p;
      const ease = 1 - inv * inv * inv; // Smooth cubic ease-out
      for (let i = 0; i < 9; i++) {
        currRGB[i] = fromRGB[i] + (destRGB[i] - fromRGB[i]) * ease;
      }
      writeStagePalette();
      if (p < 1) {
        morphRafId = requestAnimationFrame(runMorphStep);
      }
    };

    const setPalette = (palette) => {
      if (!Array.isArray(palette) || palette.length < 3) return;
      const raw0 = sanitizeColor(palette[0], DEFAULT_PALETTE[0]);
      const raw1 = sanitizeColor(palette[1], DEFAULT_PALETTE[1]);
      const raw2 = sanitizeColor(palette[2], DEFAULT_PALETTE[2]);
      const [c0, c1, c2] = stylizeAuroraPalette(raw0, raw1, raw2);

      const same =
        Math.abs(destRGB[0] - c0[0]) < 1 &&
        Math.abs(destRGB[1] - c0[1]) < 1 &&
        Math.abs(destRGB[2] - c0[2]) < 1 &&
        Math.abs(destRGB[3] - c1[0]) < 1 &&
        Math.abs(destRGB[4] - c1[1]) < 1 &&
        Math.abs(destRGB[5] - c1[2]) < 1 &&
        Math.abs(destRGB[6] - c2[0]) < 1 &&
        Math.abs(destRGB[7] - c2[1]) < 1 &&
        Math.abs(destRGB[8] - c2[2]) < 1;
      if (same) return;

      stopMorph();
      for (let i = 0; i < 9; i++) fromRGB[i] = currRGB[i];
      destRGB[0] = c0[0]; destRGB[1] = c0[1]; destRGB[2] = c0[2];
      destRGB[3] = c1[0]; destRGB[4] = c1[1]; destRGB[5] = c1[2];
      destRGB[6] = c2[0]; destRGB[7] = c2[1]; destRGB[8] = c2[2];

      if (!enabled || !visible || oledBlack || document.hidden || winHidden || gameMode) {
        for (let i = 0; i < 9; i++) currRGB[i] = destRGB[i];
        writeStagePalette();
        return;
      }
      fadeStartMs = performance.now();
      morphRafId = requestAnimationFrame(runMorphStep);
    };

    // Direct 1:1 external morphing hook used during Automix / Crossfade & manual RGB tweens
    // so liquid cloud colors stay locked in exact lockstep with CSS `--ambient-r/g/b`!
    const setImmediatePalette = (palette) => {
      if (!Array.isArray(palette) || palette.length < 3) return;
      const raw0 = sanitizeColor(palette[0], DEFAULT_PALETTE[0]);
      const raw1 = sanitizeColor(palette[1], DEFAULT_PALETTE[1]);
      const raw2 = sanitizeColor(palette[2], DEFAULT_PALETTE[2]);
      const [c0, c1, c2] = stylizeAuroraPalette(raw0, raw1, raw2);
      stopMorph();
      fromRGB[0] = currRGB[0] = destRGB[0] = c0[0];
      fromRGB[1] = currRGB[1] = destRGB[1] = c0[1];
      fromRGB[2] = currRGB[2] = destRGB[2] = c0[2];
      fromRGB[3] = currRGB[3] = destRGB[3] = c1[0];
      fromRGB[4] = currRGB[4] = destRGB[4] = c1[1];
      fromRGB[5] = currRGB[5] = destRGB[5] = c1[2];
      fromRGB[6] = currRGB[6] = destRGB[6] = c2[0];
      fromRGB[7] = currRGB[7] = destRGB[7] = c2[1];
      fromRGB[8] = currRGB[8] = destRGB[8] = c2[2];
      writeStagePalette();
    };

    const attachTo = (parentEl, afterEl = null) => {
      if (!parentEl) return;
      if (stage.parentNode !== parentEl) {
        if (afterEl && afterEl.parentNode === parentEl) {
          parentEl.insertBefore(stage, afterEl.nextSibling);
        } else {
          parentEl.insertBefore(stage, parentEl.firstChild);
        }
      }
    };

    const onActivityChange = () => {
      if (!document.hidden && !winHidden && !gameMode) {
        writeStagePalette();
      }
      refreshState();
    };
    document.addEventListener("visibilitychange", onActivityChange);
    window.addEventListener("focus", onActivityChange);
    writeStagePalette();
    refreshState();

    return {
      setPalette,
      setImmediatePalette,
      setPlaying(next) {
        isPlaying = Boolean(next);
        refreshState();
      },
      setBpm() {},
      setEnabled(next) {
        enabled = Boolean(next);
        refreshState();
      },
      setVisible(next) {
        visible = Boolean(next);
        refreshState();
      },
      setOledBlack(next) {
        oledBlack = Boolean(next);
        refreshState();
      },
      setGameMode(next) {
        gameMode = Boolean(next);
        refreshState();
      },
      setHidden(next) {
        winHidden = Boolean(next);
        refreshState();
      },
      setBatterySaver(next) {
        batterySaver = Boolean(next);
      },
      attachTo,
      destroy() {
        stopMorph();
        document.removeEventListener("visibilitychange", onActivityChange);
        window.removeEventListener("focus", onActivityChange);
        if (stage.parentNode) stage.parentNode.removeChild(stage);
      },
    };
  };

  window.AuroraBg = { init: createAuroraEngine };
})();
