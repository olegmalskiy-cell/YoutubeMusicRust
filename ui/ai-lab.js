/* ============================================================================
 * Clean-Architecture AI Mood DJ, Track Analyzer & Local SQLite History (Labs 2–7)
 * Apple Music iOS 27 Liquid Glass Edition
 * Layers:
 *   1. Data/Repositories: RemoteFastApiAiRepository (Native Rust HTTP proxy + fetch fallback),
 *                         MockLocalAiRepository, SqliteAiHistoryRepository
 *   2. Domain/UseCases:   AiMusicUseCases (DI container — zero concrete repo coupling in UI!)
 *   3. Presentation:      mountAiDjView() & mountAiHistoryView() with explicit UI states
 * ============================================================================ */
(() => {
  "use strict";

  const tauri = window.__TAURI__;
  const invoke = tauri && tauri.core ? tauri.core.invoke : null;

  const LS_BACKEND_URL = "ytm_ai_backend_url_v1";
  const LS_PROVIDER_MODE = "ytm_ai_provider_mode_v1"; // "real" | "mock"
  const LS_HISTORY_FALLBACK = "ytm_ai_history_local_fb_v1";

  const isAndroid = /android/i.test((typeof navigator !== "undefined" && navigator.userAgent) || "");
  const DEFAULT_BACKEND_URL = isAndroid ? "http://10.0.2.2:8000" : "http://127.0.0.1:8000";

  const esc = (s) =>
    String(s ?? "")
      .replace(/&/g, "&amp;")
      .replace(/</g, "&lt;")
      .replace(/>/g, "&gt;")
      .replace(/"/g, "&quot;");

  const makeReqId = () => `mob-${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 7)}`;

  const formatIsoDate = (iso) => {
    try {
      const d = new Date(iso);
      if (Number.isNaN(d.getTime())) return String(iso || "");
      return d.toLocaleString("uk-UA", {
        day: "2-digit",
        month: "2-digit",
        year: "numeric",
        hour: "2-digit",
        minute: "2-digit",
      });
    } catch (_) {
      return String(iso || "");
    }
  };

  const statusBadgeMeta = (status) => {
    if (status === "готово") return { cls: "ok", label: "Готово" };
    if (status === "очікує") return { cls: "pending", label: "Очікує" };
    return { cls: "err", label: "Помилка" };
  };

  // ── 1. Repositories (DI Abstractions) ────────────────────────────────────────

  class RemoteFastApiAiRepository {
    constructor(getConfig) {
      this.getConfig = getConfig;
    }

    get id() {
      return "real";
    }

    _baseUrl() {
      const raw = (this.getConfig().backendUrl || DEFAULT_BACKEND_URL).trim().replace(/\/+$/, "");
      return raw || DEFAULT_BACKEND_URL;
    }

    _parseProxyPayload(status, rawBody) {
      let data = null;
      try {
        data = JSON.parse(rawBody || "");
      } catch (_) {
        const err = new Error("Сервер повернув некоректний формат відповіді (не JSON).");
        err.code = "INVALID_JSON";
        throw err;
      }
      if (status < 200 || status >= 300) {
        const msg =
          (data && typeof data.error === "string" && data.error) ||
          `Сервер повернув помилку (HTTP ${status}). Спробуйте пізніше.`;
        const err = new Error(msg);
        err.code = (data && data.code) || `HTTP_${status}`;
        err.httpStatus = status;
        throw err;
      }
      return data;
    }

    async _requestViaRustProxy(fullUrl, method, bodyObj, headers, timeoutMs, externalSignal) {
      if (externalSignal && externalSignal.aborted) {
        const err = new Error("Запит скасовано користувачем.");
        err.code = "CANCELLED";
        throw err;
      }

      const invokePromise = invoke("ai_backend_request", {
        url: fullUrl,
        method,
        bodyJson: bodyObj ? JSON.stringify(bodyObj) : null,
        headers,
        timeoutMs,
      });

      let proxyResp;
      if (externalSignal) {
        let onAbort;
        const abortPromise = new Promise((_, reject) => {
          onAbort = () => {
            const cErr = new Error("Запит скасовано користувачем.");
            cErr.code = "CANCELLED";
            reject(cErr);
          };
          externalSignal.addEventListener("abort", onAbort, { once: true });
        });
        try {
          proxyResp = await Promise.race([invokePromise, abortPromise]);
        } finally {
          if (onAbort) externalSignal.removeEventListener("abort", onAbort);
        }
      } else {
        proxyResp = await invokePromise;
      }

      return this._parseProxyPayload(Number(proxyResp.status) || 0, proxyResp.body || "");
    }

    async _request(path, method, bodyObj, externalSignal) {
      const cfg = this.getConfig();
      const timeoutMs = 8500;
      const fullUrl = `${this._baseUrl()}${path}`;
      const headers = {
        "Content-Type": "application/json",
        "X-Request-Id": makeReqId(),
      };
      if (cfg.simulateError && path !== "/health") {
        headers["X-Simulate-Failure"] = "true";
      }

      // Primary transport on Android & Desktop: native Rust HTTP proxy (100% immune to
      // Chromium WebView Mixed Content, CORS, and Private Network Access blocks!).
      if (invoke) {
        try {
          return await this._requestViaRustProxy(
            fullUrl,
            method,
            bodyObj,
            headers,
            timeoutMs,
            externalSignal
          );
        } catch (err) {
          if (err && err.code) throw err;
          const msgStr = String(err || "");
          if (msgStr.startsWith("TIMEOUT:")) {
            const tErr = new Error("Перевищено час очікування відповіді від FastAPI-сервера (8.5 с).");
            tErr.code = "TIMEOUT";
            throw tErr;
          }
          if (msgStr.includes("URL бекенда")) {
            const vErr = new Error(msgStr);
            vErr.code = "INVALID_URL";
            throw vErr;
          }
          const nErr = new Error(
            `Не вдалося підключитися до сервера (${this._baseUrl()}). Перевірте Wi-Fi IP ноутбука та чи запущений FastAPI, або збережіть запит у чергу.`
          );
          nErr.code = "NETWORK_ERROR";
          throw nErr;
        }
      }

      // Fallback outside Tauri (browser preview)
      const ctrl = new AbortController();
      let timedOut = false;
      const timer = setTimeout(() => {
        timedOut = true;
        ctrl.abort();
      }, timeoutMs);

      const onExternalAbort = () => ctrl.abort();
      if (externalSignal) {
        if (externalSignal.aborted) {
          clearTimeout(timer);
          const err = new Error("Запит скасовано користувачем.");
          err.code = "CANCELLED";
          throw err;
        }
        externalSignal.addEventListener("abort", onExternalAbort, { once: true });
      }

      try {
        const resp = await fetch(fullUrl, {
          method,
          headers,
          body: bodyObj ? JSON.stringify(bodyObj) : undefined,
          signal: ctrl.signal,
        });
        const rawBody = await resp.text();
        return this._parseProxyPayload(resp.status, rawBody);
      } catch (err) {
        if (err && err.code) throw err;
        if (timedOut) {
          const tErr = new Error("Перевищено час очікування відповіді від FastAPI-сервера (8.5 с).");
          tErr.code = "TIMEOUT";
          throw tErr;
        }
        if (ctrl.signal.aborted) {
          const cErr = new Error("Запит скасовано користувачем.");
          cErr.code = "CANCELLED";
          throw cErr;
        }
        const nErr = new Error(
          `Не вдалося підключитися до сервера (${this._baseUrl()}). Перевірте, чи запущений FastAPI сервер або збережіть запит у чергу.`
        );
        nErr.code = "NETWORK_ERROR";
        throw nErr;
      } finally {
        clearTimeout(timer);
        if (externalSignal) externalSignal.removeEventListener("abort", onExternalAbort);
      }
    }

    health(signal) {
      return this._request("/health", "GET", null, signal);
    }

    recommend(payload, signal) {
      return this._request("/api/v1/ai/recommend", "POST", payload, signal);
    }

    analyzeTrack(payload, signal) {
      return this._request("/api/v1/ai/analyze-track", "POST", payload, signal);
    }
  }

  class MockLocalAiRepository {
    constructor(getConfig) {
      this.getConfig = getConfig;
    }

    get id() {
      return "mock";
    }

    async _delay(ms, signal) {
      await new Promise((resolve, reject) => {
        const t = setTimeout(resolve, ms);
        if (signal) {
          if (signal.aborted) {
            clearTimeout(t);
            const e = new Error("Запит скасовано користувачем.");
            e.code = "CANCELLED";
            reject(e);
            return;
          }
          signal.addEventListener(
            "abort",
            () => {
              clearTimeout(t);
              const e = new Error("Запит скасовано користувачем.");
              e.code = "CANCELLED";
              reject(e);
            },
            { once: true }
          );
        }
      });
    }

    async health(signal) {
      await this._delay(120, signal);
      return {
        ok: true,
        service: "Mock Local AI Repository (Offline Demo)",
        version: "1.0.7",
        provider_mode: "mock",
        model_version: "mock-offline-v1",
        fallback_enabled: true,
        request_id: makeReqId(),
      };
    }

    async recommend(payload, signal) {
      await this._delay(380, signal);
      if (this.getConfig().simulateError) {
        const err = new Error("Контрольована помилка AI-сервера (симуляція збою).");
        err.code = "SIMULATED_ERROR";
        throw err;
      }
      const prompt = String(payload.prompt || "").trim();
      const low = prompt.toLowerCase();
      if (!/[aeiouyаеєиіїоуюяёэы]/i.test(low) || prompt.length < 3) {
        return {
          usable: false,
          mood: "unknown",
          mood_label_uk: "Невизначений запит",
          energy: 0,
          target_bpm: 0,
          confidence: 0.11,
          confidence_note: "Низька схожість (11% < 28%): додайте опис настрою або активності.",
          explanation: "Офлайн-перевірка виявила недостатній музичний контекст. Спробуйте описати настрій словами.",
          model_version: "mock-offline-v1",
          provider_used: "mock:offline-demo",
          recommended_seeds: [],
          personalization_applied: false,
          personalization_delta: null,
          fallback_used: false,
          request_id: makeReqId(),
          latency_ms: 380,
        };
      }
      const isFocus = /фокус|кодинг|спок|навча|focus|calm|coding|lofi/i.test(low);
      const isRock = /рок|гітар|rock|metal|numb|skillet/i.test(low);
      const isRun = /пробіж|біг|спорт|трену|run|workout|gym/i.test(low);
      const pers = Boolean(payload.personalize && Array.isArray(payload.recent_artists) && payload.recent_artists.length);
      const seeds = isFocus
        ? [
            { title: "Snowfall", artist: "Øneheart", search_query: "Oneheart Snowfall", reason: "М'який фокус без вокалу" },
            { title: "Experience", artist: "Ludovico Einaudi", search_query: "Ludovico Einaudi Experience", reason: "Неокласика для концентрації" },
          ]
        : isRock
        ? [
            { title: "Numb", artist: "Linkin Park", search_query: "Linkin Park Numb", reason: "Класичний рок-драйв" },
            { title: "Hero", artist: "Skillet", search_query: "Skillet Hero", reason: "Потужні гітарні рифи" },
          ]
        : isRun
        ? [
            { title: "Blinding Lights", artist: "The Weeknd", search_query: "The Weeknd Blinding Lights", reason: "Високий темп для пробіжки" },
            { title: "Believer", artist: "Imagine Dragons", search_query: "Imagine Dragons Believer", reason: "Ритмічний драйв" },
          ]
        : [
            { title: "Nightcall", artist: "Kavinsky", search_query: "Kavinsky Nightcall", reason: "Атмосферний нічний вайб" },
            { title: "Обійми", artist: "Океан Ельзи", search_query: "Океан Ельзи Обійми", reason: "Глибокий емоційний настрій" },
          ];
      if (pers) {
        const topArt = payload.recent_artists[0];
        seeds.unshift({
          title: `Персональний мікс: ${topArt}`,
          artist: topArt,
          search_query: `${topArt} top tracks`,
          reason: `Враховано ваші нещодавні вподобання (${topArt})`,
        });
      }
      const mockPlaylistQueries = isFocus
        ? ["lofi focus study playlist", "ambient deep focus mix"]
        : isRock
        ? ["rock driving playlist", "alternative rock road trip mix"]
        : isRun
        ? ["running workout cardio mix", "energetic synthwave running playlist"]
        : ["night drive synthwave playlist", "midnight city cruise mix"];
      if (pers) {
        mockPlaylistQueries.unshift(`${payload.recent_artists[0]} mix playlist`);
      }
      return {
        usable: true,
        mood: isFocus ? "calm_focus" : isRock ? "rock_drive" : isRun ? "energetic_workout" : "night_drive",
        mood_label_uk: isFocus
          ? "Спокійний фокус (Mock)"
          : isRock
          ? "Рок-драйв (Mock)"
          : isRun
          ? "Енергійний драйв (Mock)"
          : "Нічна атмосфера (Mock)",
        energy: isFocus ? 0.34 : isRun || isRock ? 0.86 : 0.65,
        target_bpm: isFocus ? 86 : isRun ? 140 : isRock ? 126 : 112,
        confidence: 0.79,
        confidence_note: "Офлайн Mock-оцінка (79%): детермінована демонстрація без мережі.",
        explanation: `Офлайн Mock-режим підібрав вайб для запиту «${prompt}».`,
        model_version: "mock-offline-v1",
        provider_used: "mock:offline-demo",
        recommended_seeds: seeds,
        playlist_queries: mockPlaylistQueries.slice(0, 3),
        personalization_applied: pers,
        personalization_delta: pers
          ? `Персоналізація додала стартовий мікс на основі ваших виконавців (${payload.recent_artists.slice(0, 2).join(", ")}).`
          : null,
        fallback_used: false,
        request_id: makeReqId(),
        latency_ms: 380,
      };
    }

    async analyzeTrack(payload, signal) {
      await this._delay(360, signal);
      if (this.getConfig().simulateError) {
        const err = new Error("Контрольована помилка аналізатора треку (симуляція збою).");
        err.code = "SIMULATED_ERROR";
        throw err;
      }
      return {
        usable: true,
        title: payload.title,
        artist: payload.artist || "",
        mood: "rock_drive",
        mood_label_uk: "Виразний драйв / Атмосфера (Mock)",
        energy: 0.76,
        estimated_bpm: 118,
        valence: 0.54,
        confidence: 0.77,
        confidence_note: "Офлайн Mock-оцінка (77%) для демонстрації аналізатора треків.",
        summary: `Mock-аналіз треку «${payload.title}» (${payload.artist || "виконавець не вказаний"}): енергія 76%, ~118 BPM.`,
        best_listening_context: "Вечірня дорога, прогулянка або активна робота",
        tags: ["mock", "атмосфера", "драйв"],
        similar_seeds: [
          { title: "Numb", artist: "Linkin Park", search_query: "Linkin Park Numb", reason: "Схожа емоційна динаміка" },
          { title: "Nightcall", artist: "Kavinsky", search_query: "Kavinsky Nightcall", reason: "Схожий атмосферний баланс" },
        ],
        playlist_queries: payload.artist
          ? [`${payload.artist} mix playlist`, "rock driving playlist"]
          : ["rock driving playlist", "alternative rock road trip mix"],
        model_version: "mock-offline-v1",
        provider_used: "mock:offline-demo",
        personalization_applied: Boolean(payload.personalize),
        personalization_delta: payload.personalize ? "Персоналізовано Mock-профілем." : null,
        fallback_used: false,
        request_id: makeReqId(),
        latency_ms: 360,
      };
    }
  }

  class SqliteAiHistoryRepository {
    _readLs() {
      try {
        return JSON.parse(localStorage.getItem(LS_HISTORY_FALLBACK) || "[]");
      } catch (_) {
        return [];
      }
    }
    _writeLs(arr) {
      try {
        localStorage.setItem(LS_HISTORY_FALLBACK, JSON.stringify(arr.slice(0, 100)));
      } catch (_) {}
    }

    async list(limit = 100) {
      if (invoke) return await invoke("ai_history_list", { limit });
      return this._readLs().slice(0, limit);
    }

    async save(entry) {
      if (invoke) return await invoke("ai_history_save", { entry });
      const arr = this._readLs();
      const item = { id: Date.now(), created_at: new Date().toISOString(), ...entry };
      arr.unshift(item);
      this._writeLs(arr);
      return item;
    }

    async queueOffline(featureType, inputSummary, inputPayloadJson) {
      if (invoke) {
        return await invoke("ai_history_queue_offline", {
          featureType,
          inputSummary,
          inputPayloadJson,
        });
      }
      return this.save({
        feature_type: featureType,
        input_summary: inputSummary,
        input_payload_json: inputPayloadJson,
        result_summary: "Очікує відправлення (офлайн-черга)",
        result_json: "{}",
        status: "очікує",
        confidence: null,
        provider_used: null,
      });
    }

    async updateResult(id, resultSummary, resultJson, status, confidence, providerUsed) {
      if (invoke) {
        return await invoke("ai_history_update_result", {
          id,
          resultSummary,
          resultJson,
          status,
          confidence,
          providerUsed,
        });
      }
      const arr = this._readLs();
      const idx = arr.findIndex((x) => x.id === id);
      if (idx >= 0) {
        arr[idx] = {
          ...arr[idx],
          result_summary: resultSummary,
          result_json: resultJson,
          status,
          confidence,
          provider_used: providerUsed,
        };
        this._writeLs(arr);
        return arr[idx];
      }
      return null;
    }

    async delete(id) {
      if (invoke) return await invoke("ai_history_delete", { id });
      this._writeLs(this._readLs().filter((x) => x.id !== id));
      return true;
    }

    async clear() {
      if (invoke) return await invoke("ai_history_clear");
      this._writeLs([]);
      return 0;
    }
  }

  // ── 2. UseCases & DI Composition Root ────────────────────────────────────────

  const config = {
    backendUrl: localStorage.getItem(LS_BACKEND_URL) || DEFAULT_BACKEND_URL,
    providerMode: localStorage.getItem(LS_PROVIDER_MODE) === "mock" ? "mock" : "real",
    simulateError: false,
    connExpanded: false,
  };

  const remoteRepo = new RemoteFastApiAiRepository(() => config);
  const mockRepo = new MockLocalAiRepository(() => config);
  const historyRepo = new SqliteAiHistoryRepository();
  const activeAiRepo = () => (config.providerMode === "mock" ? mockRepo : remoteRepo);

  const summarizeRecommendResult = (res) =>
    `${res.mood_label_uk} · ${res.target_bpm} BPM · ${Math.round((res.confidence || 0) * 100)}%`;

  const summarizeTrackResult = (res) =>
    `${res.mood_label_uk} · ${res.estimated_bpm} BPM · ${Math.round((res.confidence || 0) * 100)}%`;

  const useCases = {
    checkHealth(signal) {
      return activeAiRepo().health(signal);
    },
    async runRecommend(payload, signal) {
      const res = await activeAiRepo().recommend(payload, signal);
      if (res && res.usable === true) {
        await historyRepo.save({
          feature_type: "recommend",
          input_summary: payload.prompt,
          input_payload_json: JSON.stringify(payload),
          result_summary: summarizeRecommendResult(res),
          result_json: JSON.stringify(res),
          status: "готово",
          confidence: Number(res.confidence) || 0,
          provider_used: res.provider_used || config.providerMode,
        });
      }
      return res;
    },
    async runAnalyzeTrack(payload, signal) {
      const res = await activeAiRepo().analyzeTrack(payload, signal);
      if (res && res.usable === true) {
        const inputSummary = payload.artist ? `${payload.artist} — ${payload.title}` : payload.title;
        await historyRepo.save({
          feature_type: "analyze_track",
          input_summary: inputSummary,
          input_payload_json: JSON.stringify(payload),
          result_summary: summarizeTrackResult(res),
          result_json: JSON.stringify(res),
          status: "готово",
          confidence: Number(res.confidence) || 0,
          provider_used: res.provider_used || config.providerMode,
        });
      }
      return res;
    },
    queueOffline(featureType, inputSummary, payload) {
      return historyRepo.queueOffline(featureType, inputSummary, JSON.stringify(payload));
    },
    async sendQueuedEntry(entry, signal) {
      let payload = {};
      try {
        payload = JSON.parse(entry.input_payload_json || "{}");
      } catch (_) {}
      try {
        const res =
          entry.feature_type === "analyze_track"
            ? await activeAiRepo().analyzeTrack(payload, signal)
            : await activeAiRepo().recommend(payload, signal);
        if (res && res.usable === true) {
          const summary =
            entry.feature_type === "analyze_track"
              ? summarizeTrackResult(res)
              : summarizeRecommendResult(res);
          return await historyRepo.updateResult(
            entry.id,
            summary,
            JSON.stringify(res),
            "готово",
            Number(res.confidence) || 0,
            res.provider_used || config.providerMode
          );
        }
        return await historyRepo.updateResult(
          entry.id,
          (res && (res.explanation || res.summary)) || "Недостатньо контексту для результату",
          JSON.stringify(res || { usable: false }),
          "помилка",
          res ? Number(res.confidence) || 0 : null,
          res ? res.provider_used || config.providerMode : null
        );
      } catch (err) {
        await historyRepo.updateResult(
          entry.id,
          err && err.message ? err.message : "Не вдалося надіслати запит",
          JSON.stringify({ error: (err && err.message) || "failed" }),
          "помилка",
          null,
          null
        );
        throw err;
      }
    },
  };

  // ── 3. UI State & Presentation Layer ─────────────────────────────────────────

  const uiState = {
    mode: "recommend", // "recommend" | "analyze"
    prompt: "",
    personalize: true,
    trackTitle: "",
    trackArtist: "",
    lyricsExcerpt: "",
    phase: "idle", // "idle" | "loading" | "success" | "unusable" | "error"
    lastResult: null,
    lastError: "",
    lastPayload: null,
    healthStatus: null, // { ok, text }
    inFlightAbort: null,
    activeModalEl: null,
    vibeKey: "",
    vibeStatus: "idle", // "idle" | "loading" | "ready" | "empty" | "error"
    vibeItems: [],
  };

  let vibeFetchSeq = 0;

  const getUserTasteContext = () => {
    if (typeof window.__ytmGetAiUserTaste === "function") {
      try {
        const t = window.__ytmGetAiUserTaste();
        if (t && typeof t === "object") return t;
      } catch (_) {}
    }
    return { user_top_genres: [], recent_artists: [] };
  };

  const upgradeVibeArt = (url) => {
    const raw = String(url || "").trim();
    if (!raw) return "";
    if (/lh3\.googleusercontent\.com|yt3\.ggpht\.com/i.test(raw)) {
      return raw.replace(/=w\d+-h\d+[^&\s]*/i, "=w360-h360-l90-rj");
    }
    return raw;
  };

  const getPlaylistQueriesForResult = (res, mode) => {
    if (!res || res.usable === false) return [];
    if (Array.isArray(res.playlist_queries) && res.playlist_queries.length) {
      return res.playlist_queries.filter((q) => typeof q === "string" && q.trim()).slice(0, 3);
    }
    const fallbackByMood = {
      energetic_workout: ["running workout cardio mix", "energetic workout playlist"],
      calm_focus: ["lofi focus study playlist", "ambient deep focus mix"],
      night_drive: ["night drive synthwave playlist", "midnight city cruise mix"],
      melancholic_rain: ["rainy evening indie melancholy playlist", "sad acoustic chill mix"],
      rock_drive: ["rock driving playlist", "alternative rock road trip mix"],
      party_upbeat: ["upbeat pop dance party playlist", "summer feel good hits mix"],
    };
    const queries = [...(fallbackByMood[res.mood] || ["chill vibes playlist", "music discovery mix"])];
    const seeds = mode === "analyze" ? res.similar_seeds || [] : res.recommended_seeds || [];
    if (mode === "analyze" && res.artist) {
      queries.unshift(`${res.artist} mix playlist`);
    } else if (seeds.length && seeds[0].artist) {
      queries.unshift(`${seeds[0].artist} mix playlist`);
    }
    return queries.slice(0, 2);
  };

  const renderVibeCollectionsInnerHtml = (status, items) => {
    if (status === "loading") {
      return `
        <div class="ai-vibe-status-line">
          <span class="ai-orb-spinner sm" aria-hidden="true"></span>
          <span>Шукаємо живі підбірки в YouTube Music…</span>
        </div>
        <div class="ai-vibe-carousel" aria-busy="true">
          <div class="ai-vibe-skel"></div>
          <div class="ai-vibe-skel"></div>
          <div class="ai-vibe-skel"></div>
        </div>`;
    }
    if (status === "ready" && Array.isArray(items) && items.length) {
      return `
        <div class="ai-vibe-carousel">
          ${items
            .map(
              (item, idx) => `
            <button type="button" class="ai-vibe-card" data-vibe-idx="${idx}">
              <div class="ai-vibe-art-wrap">
                ${
                  item.artwork_url
                    ? `<img class="ai-vibe-art" src="${esc(item.artwork_url)}" loading="lazy" decoding="async" alt="" />`
                    : `<div class="ai-vibe-art ai-vibe-art-empty"></div>`
                }
                <span class="ai-vibe-badge">${esc(item.badge || "Playlist")}</span>
              </div>
              <div class="ai-vibe-title">${esc(item.title)}</div>
              <div class="ai-vibe-sub">${esc(item.subtitle || (item.kind === "album" ? "Album" : "YouTube Music"))}</div>
            </button>`
            )
            .join("")}
        </div>`;
    }
    if (status === "error") {
      return `<div class="ai-card-sub">Живі підбірки тимчасово недоступні (офлайн або обмежений доступ). Запускайте треки нижче або скористайтесь пошуком.</div>`;
    }
    if (status === "empty") {
      return `<div class="ai-card-sub">Підбірки за цим запитом не знайдено — спробуйте запустити вайб-мікс або будь-який трек нижче.</div>`;
    }
    return "";
  };

  const wireVibeCardClicks = (containerEl, items, onBeforeOpen) => {
    if (!containerEl || !Array.isArray(items)) return;
    containerEl.querySelectorAll("[data-vibe-idx]").forEach((btn) => {
      btn.addEventListener("click", () => {
        const idx = Number(btn.dataset.vibeIdx);
        const item = items[idx];
        if (!item || !item.id) return;
        if (typeof onBeforeOpen === "function") onBeforeOpen();
        if (typeof window.__ytmOpenDetail === "function") {
          window.__ytmOpenDetail(item.kind || "playlist", item.id);
        } else if (typeof window.__ytmOpenMobileTab === "function") {
          window.__ytmOpenMobileTab("search", { query: item.title });
        }
      });
    });
  };

  const fetchLiveVibeCollections = async (queries) => {
    if (!invoke || !Array.isArray(queries) || !queries.length) {
      return { status: "error", items: [] };
    }
    const capped = queries.slice(0, 2);
    const settled = await Promise.allSettled(
      capped.map((q) => invoke("search_music", { query: q }))
    );

    const playlists = [];
    const albums = [];
    const seen = new Set();
    let anySucceeded = false;

    for (const s of settled) {
      if (s.status !== "fulfilled" || !s.value) continue;
      anySucceeded = true;
      const res = s.value;
      const pls = Array.isArray(res.playlists) ? res.playlists : [];
      for (const p of pls) {
        if (!p || !p.id || seen.has(`pl:${p.id}`)) continue;
        seen.add(`pl:${p.id}`);
        const isMix = /\bmix\b|мікс|radio|радіо/i.test(String(p.title || ""));
        playlists.push({
          kind: "playlist",
          id: p.id,
          title: p.title || "Playlist",
          subtitle: p.subtitle || "YouTube Music",
          artwork_url: upgradeVibeArt(p.artwork_url),
          badge: isMix ? "Mix" : "Playlist",
        });
      }
      const albs = Array.isArray(res.albums) ? res.albums : [];
      for (const a of albs) {
        if (!a || !a.id || seen.has(`al:${a.id}`)) continue;
        seen.add(`al:${a.id}`);
        albums.push({
          kind: "album",
          id: a.id,
          title: a.title || "Album",
          subtitle: a.artist || "Album",
          artwork_url: upgradeVibeArt(a.artwork_url),
          badge: "Album",
        });
      }
    }

    if (!anySucceeded) {
      return { status: "error", items: [] };
    }
    let combined = playlists.slice(0, 10);
    if (combined.length < 4 && albums.length) {
      combined = combined.concat(albums.slice(0, Math.max(0, 8 - combined.length)));
    }
    return {
      status: combined.length ? "ready" : "empty",
      items: combined,
    };
  };

  const playSeedInYtm = async (seed, triggerBtn = null, toastPrefix = "Грає") => {
    const query = String((seed && (seed.search_query || `${seed.artist || ""} ${seed.title || ""}`)) || "").trim();
    if (!query) return;

    const orb = triggerBtn ? triggerBtn.querySelector(".ai-seed-play-orb") : null;
    const origOrbHtml = orb ? orb.innerHTML : "";
    const origBtnHtml = !orb && triggerBtn ? triggerBtn.innerHTML : "";
    if (triggerBtn) {
      if (triggerBtn.dataset.busy === "1") return;
      triggerBtn.dataset.busy = "1";
      triggerBtn.disabled = true;
      if (orb) {
        orb.innerHTML = `<span class="ai-orb-spinner" aria-hidden="true"></span>`;
      } else {
        triggerBtn.innerHTML = `<span class="ai-orb-spinner sm" aria-hidden="true"></span><span>Запускаємо вайб-мікс…</span>`;
      }
    }

    try {
      if (invoke) {
        const res = await invoke("search_music", { query });
        const tracks = (res && Array.isArray(res.tracks) && res.tracks) || [];
        if (tracks.length > 0) {
          await invoke("play_track_radio", { track: tracks[0] });
          if (typeof window.__ytmShowToast === "function") {
            window.__ytmShowToast(`${toastPrefix}: ${tracks[0].title} — ${tracks[0].artist}`);
          }
          return;
        }
      }
      if (typeof window.__ytmOpenMobileTab === "function") {
        window.__ytmOpenMobileTab("search", { query });
      } else if (typeof window.__ytmRunSearch === "function") {
        window.__ytmRunSearch(query);
      }
    } catch (_) {
      if (typeof window.__ytmShowToast === "function") {
        window.__ytmShowToast("Не вдалося запустити трек — відкриваємо пошук.");
      }
      if (typeof window.__ytmOpenMobileTab === "function") {
        window.__ytmOpenMobileTab("search", { query });
      }
    } finally {
      if (triggerBtn) {
        delete triggerBtn.dataset.busy;
        triggerBtn.disabled = false;
        if (orb) orb.innerHTML = origOrbHtml;
        else triggerBtn.innerHTML = origBtnHtml;
      }
    }
  };

  const closeActiveModal = () => {
    if (uiState.activeModalEl && uiState.activeModalEl.parentNode) {
      uiState.activeModalEl.parentNode.removeChild(uiState.activeModalEl);
      uiState.activeModalEl = null;
      return true;
    }
    return false;
  };

  const showConfirmDialog = (title, message, confirmLabel, onConfirm) => {
    closeActiveModal();
    const ov = document.createElement("div");
    ov.className = "ai-modal-overlay";
    ov.innerHTML = `
      <div class="ai-modal-sheet" role="dialog" aria-modal="true">
        <div class="ai-modal-grabber" aria-hidden="true"></div>
        <div class="ai-card-title">${esc(title)}</div>
        <div class="ai-card-sub" style="font-size:14px;line-height:1.45;">${esc(message)}</div>
        <div class="ai-row" style="margin-top:6px;">
          <button type="button" class="ai-btn-secondary" data-act="cancel" style="flex:1;">Скасувати</button>
          <button type="button" class="ai-btn-danger" data-act="ok" style="flex:1;">${esc(confirmLabel)}</button>
        </div>
      </div>
    `;
    ov.addEventListener("click", (e) => {
      if (e.target === ov) closeActiveModal();
    });
    ov.querySelector('[data-act="cancel"]').addEventListener("click", closeActiveModal);
    ov.querySelector('[data-act="ok"]').addEventListener("click", () => {
      closeActiveModal();
      onConfirm();
    });
    document.body.appendChild(ov);
    uiState.activeModalEl = ov;
  };

  const renderResultCardHtml = (res, mode, opts = {}) => {
    if (!res) return "";
    const confPct = Math.round((Number(res.confidence) || 0) * 100);
    const energyPct = Math.round((Number(res.energy) || 0) * 100);
    const bpm = mode === "analyze" ? res.estimated_bpm : res.target_bpm;
    const bpmPct = bpm ? Math.max(15, Math.min(100, Math.round(((bpm - 60) / 130) * 100))) : 0;
    const seeds = mode === "analyze" ? res.similar_seeds || [] : res.recommended_seeds || [];
    const playlistQueries = getPlaylistQueriesForResult(res, mode);
    const mainText = mode === "analyze" ? res.summary : res.explanation;
    const showLiveCollections = Boolean(opts.showLiveCollections && res.usable !== false && playlistQueries.length);
    const vibeStatus = opts.vibeStatus || "loading";
    const vibeItems = opts.vibeItems || [];

    return `
      <div class="ai-card">
        <div class="ai-card-head">
          <div class="ai-row" style="gap:6px;">
            <span class="ai-badge accent">${esc(res.mood_label_uk || res.mood)}</span>
            ${res.fallback_used ? `<span class="ai-badge pending">Fallback</span>` : ""}
          </div>
          <span class="ai-badge ok">${confPct}%</span>
        </div>

        <div class="ai-metrics-grid">
          <div class="ai-metric">
            <div class="ai-metric-val">${energyPct}%</div>
            <div class="ai-metric-lbl">Енергія</div>
            <div class="ai-metric-bar"><div class="ai-metric-bar-fill" style="width:${Math.max(8, energyPct)}%"></div></div>
          </div>
          <div class="ai-metric">
            <div class="ai-metric-val">${bpm || "—"}</div>
            <div class="ai-metric-lbl">Темп BPM</div>
            <div class="ai-metric-bar"><div class="ai-metric-bar-fill" style="width:${bpmPct}%"></div></div>
          </div>
          <div class="ai-metric">
            <div class="ai-metric-val">${confPct}%</div>
            <div class="ai-metric-lbl">Схожість</div>
            <div class="ai-metric-bar"><div class="ai-metric-bar-fill" style="width:${Math.max(8, confPct)}%;background:linear-gradient(90deg,#ff9f0a,#30d158);"></div></div>
          </div>
        </div>

        <div>
          <div class="ai-conf-bar"><div class="ai-conf-fill" style="width:${Math.max(6, Math.min(100, confPct))}%"></div></div>
          <div class="ai-card-sub" style="margin-top:6px;">${esc(res.confidence_note || "")}</div>
        </div>

        <div class="ai-note">${esc(mainText || "")}</div>

        ${
          mode === "analyze" && res.best_listening_context
            ? `<div class="ai-note"><strong>Найкращий контекст:</strong> ${esc(res.best_listening_context)}</div>`
            : ""
        }

        ${
          res.personalization_applied && res.personalization_delta
            ? `<div class="ai-note pers"><strong>Персоналізація:</strong> ${esc(res.personalization_delta)}</div>`
            : ""
        }

        ${
          res.usable !== false && (seeds.length || playlistQueries.length)
            ? `
          <button type="button" class="ai-vibe-mix-btn" data-act="play-vibe-mix">
            <svg width="16" height="16" viewBox="0 0 24 24" fill="currentColor" aria-hidden="true"><polygon points="6,4 20,12 6,20"/></svg>
            <span>Запустити вайб-мікс</span>
          </button>`
            : ""
        }

        ${
          showLiveCollections
            ? `
          <div class="ai-vibe-section">
            <div class="ai-card-head" style="margin-bottom:9px;">
              <div class="ai-card-sub" style="font-weight:700;color:#fff;font-size:13.5px;">Живі підбірки під цей вайб</div>
              <span class="ai-card-sub" style="font-size:11px;">YouTube Music</span>
            </div>
            <div class="ai-vibe-collections-slot">
              ${renderVibeCollectionsInnerHtml(vibeStatus, vibeItems)}
            </div>
          </div>`
            : ""
        }

        ${
          seeds.length
            ? `
          <div>
            <div class="ai-card-sub" style="margin-bottom:9px;font-weight:700;color:#fff;">Рекомендовані треки</div>
            <div class="ai-seed-list">
              ${seeds
                .map(
                  (s, idx) => `
                <button type="button" class="ai-seed-btn" data-seed-idx="${idx}">
                  <div style="min-width:0;flex:1;">
                    <div class="ai-seed-title">${esc(s.title)} — ${esc(s.artist)}</div>
                    <div class="ai-seed-sub">${esc(s.reason || "")}</div>
                  </div>
                  <span class="ai-seed-play-orb" aria-hidden="true">
                    <svg width="14" height="14" viewBox="0 0 24 24" fill="#ffffff"><polygon points="7,4 20,12 7,20"/></svg>
                  </span>
                </button>`
                )
                .join("")}
            </div>
          </div>`
            : ""
        }

        <div class="ai-card-sub" style="font-size:11.5px;opacity:0.78;">
          ${esc(res.model_version || "")} · ${esc(res.provider_used || "")} · ${esc(res.latency_ms || 0)} мс · ${esc(res.request_id || "")}
        </div>
      </div>
    `;
  };

  const mountAiDjView = (hostEl, opts = {}) => {
    if (!hostEl) return;
    if (opts.mode === "analyze" || opts.mode === "recommend") {
      uiState.mode = opts.mode;
    }
    if (typeof opts.trackTitle === "string") uiState.trackTitle = opts.trackTitle;
    if (typeof opts.trackArtist === "string") uiState.trackArtist = opts.trackArtist;
    if (typeof opts.lyricsExcerpt === "string") uiState.lyricsExcerpt = opts.lyricsExcerpt;

    const persistUrl = (raw) => {
      const clean = String(raw || "").trim() || DEFAULT_BACKEND_URL;
      config.backendUrl = clean;
      localStorage.setItem(LS_BACKEND_URL, clean);
    };

    const render = () => {
      const taste = getUserTasteContext();
      const tasteHint =
        taste.recent_artists && taste.recent_artists.length
          ? `На основі: ${taste.recent_artists.slice(0, 3).join(", ")}`
          : "Адаптує добірку під ваші лайки та недавні треки";

      const providerBadge =
        config.providerMode === "mock"
          ? `<span class="ai-badge pending">Офлайн Mock</span>`
          : `<span class="ai-badge ok">FastAPI</span>`;

      let stateSectionHtml = "";
      if (uiState.phase === "idle") {
        stateSectionHtml = `
          <div class="ai-card ai-card-compact">
            <div class="ai-card-title" style="font-size:15.5px;">Готовий до підбору</div>
            <div class="ai-card-sub">
              ${
                uiState.mode === "recommend"
                  ? "Опишіть настрій або активність — AI визначить вайб, темп BPM та підбере треки для миттєвого запуску в YouTube Music."
                  : "Введіть назву треку, виконавця та уривок тексту, або натисніть «Поточний трек»."
              }
            </div>
          </div>`;
      } else if (uiState.phase === "loading") {
        stateSectionHtml = `
          <div class="ai-card" style="align-items:center;text-align:center;padding:26px 18px;">
            <div class="ai-spinner"></div>
            <div class="ai-card-title">Аналізуємо запит…</div>
            <div class="ai-card-sub">${config.providerMode === "mock" ? "Локальний офлайн-демо провайдер" : esc(config.backendUrl)}</div>
            <button type="button" id="ai-btn-cancel" class="ai-btn-secondary" style="margin-top:6px;">Скасувати запит</button>
          </div>`;
      } else if (uiState.phase === "success" && uiState.lastResult) {
        stateSectionHtml = renderResultCardHtml(uiState.lastResult, uiState.mode, {
          showLiveCollections: true,
          vibeStatus: uiState.vibeStatus,
          vibeItems: uiState.vibeItems,
        });
      } else if (uiState.phase === "unusable" && uiState.lastResult) {
        stateSectionHtml = `
          <div class="ai-card ai-card-warn">
            <div class="ai-card-head">
              <span class="ai-badge pending">Немає придатного результату</span>
              <span class="ai-card-sub">${Math.round((uiState.lastResult.confidence || 0) * 100)}% схожості</span>
            </div>
            <div class="ai-note warn">${esc(uiState.lastResult.explanation || uiState.lastResult.summary || "Не вдалося підібрати вайб.")}</div>
            <div class="ai-card-sub">Запит не збережено як «Готово». Спробуйте додати 1–2 слова про настрій чи темп.</div>
            <button type="button" id="ai-btn-retry" class="ai-btn-secondary">Спробувати ще раз</button>
          </div>`;
      } else if (uiState.phase === "error") {
        stateSectionHtml = `
          <div class="ai-card ai-card-error">
            <div class="ai-card-head">
              <span class="ai-badge err">Не вдалося виконати запит</span>
            </div>
            <div class="ai-note err">${esc(uiState.lastError || "Сталася помилка з'єднання.")}</div>
            <div class="ai-row">
              <button type="button" id="ai-btn-retry" class="ai-btn-primary">Повторити</button>
              <button type="button" id="ai-btn-queue-offline" class="ai-btn-secondary" style="flex:1;">Зберегти в чергу</button>
            </div>
          </div>`;
      }

      hostEl.innerHTML = `
        <div class="ai-lab-wrap">
          <div class="ai-card ai-card-compact">
            <div class="ai-card-head">
              <div class="ai-row" style="gap:7px;">
                <span class="ai-card-title" style="font-size:15px;">AI-двигун</span>
                ${providerBadge}
                ${
                  uiState.healthStatus
                    ? `<span class="ai-badge ${uiState.healthStatus.ok ? "ok" : "err"}">${esc(uiState.healthStatus.text)}</span>`
                    : ""
                }
              </div>
              <button type="button" id="ai-conn-toggle" class="ai-conn-toggle">${config.connExpanded ? "Згорнути" : "Налаштувати"}</button>
            </div>
            <div id="ai-conn-body" class="ai-conn-body ${config.connExpanded ? "" : "hidden"}">
              <div>
                <div class="ai-card-sub" style="margin-bottom:6px;">URL сервера (FastAPI):</div>
                <div class="ai-row" style="flex-wrap:nowrap;">
                  <input id="ai-backend-url" class="ai-input" type="url" value="${esc(config.backendUrl)}" placeholder="http://192.168.x.x:8000" />
                  <button type="button" id="ai-btn-health" class="ai-btn-secondary" style="flex-shrink:0;">Health</button>
                </div>
                <div class="ai-chips" style="margin-top:8px;">
                  <button type="button" class="ai-chip" data-quick-url="http://10.0.2.2:8000">Emulator: 10.0.2.2:8000</button>
                  <button type="button" class="ai-chip" data-quick-url="http://127.0.0.1:8000">Localhost: 127.0.0.1:8000</button>
                </div>
                <div class="ai-card-sub" style="margin-top:7px;">
                  Для BlueStacks або телефону вкажіть Wi-Fi IP ноутбука (напр. http://192.168.x.x:8000)
                </div>
              </div>
              <div class="ai-seg">
                <button type="button" class="ai-seg-btn ${config.providerMode === "real" ? "active" : ""}" data-src="real">FastAPI Сервер</button>
                <button type="button" class="ai-seg-btn ${config.providerMode === "mock" ? "active" : ""}" data-src="mock">Mock (Офлайн)</button>
              </div>
              <label class="ai-switch-row">
                <span>Симулювати помилку сервера</span>
                <span class="ai-ios-switch">
                  <input id="ai-sim-err" type="checkbox" ${config.simulateError ? "checked" : ""} />
                  <span class="ai-ios-slider"></span>
                </span>
              </label>
            </div>
          </div>

          <div class="ai-seg">
            <button type="button" class="ai-seg-btn ${uiState.mode === "recommend" ? "active" : ""}" data-mode="recommend">Підбір вайбу</button>
            <button type="button" class="ai-seg-btn ${uiState.mode === "analyze" ? "active" : ""}" data-mode="analyze">Аналіз треку</button>
          </div>

          <div class="ai-card">
            ${
              uiState.mode === "recommend"
                ? `
              <div class="ai-card-title">Який у вас зараз настрій?</div>
              <textarea id="ai-prompt-input" class="ai-textarea" placeholder="Наприклад: вечірня пробіжка під дощем, спокійний фокус для кодингу...">${esc(uiState.prompt)}</textarea>
              <div class="ai-chips">
                <button type="button" class="ai-chip" data-preset="вечірня пробіжка під дощем">Пробіжка під дощем</button>
                <button type="button" class="ai-chip" data-preset="спокійний фокус для кодингу">Фокус для кодингу</button>
                <button type="button" class="ai-chip" data-preset="драйвовий рок у дорогу">Рок у дорогу</button>
                <button type="button" class="ai-chip" data-preset="нічна поїздка містом під неон">Нічна поїздка</button>
              </div>
            `
                : `
              <div class="ai-card-head">
                <div class="ai-card-title">Аналіз треку та тексту</div>
                <button type="button" id="ai-fill-current" class="ai-conn-toggle">Поточний трек</button>
              </div>
              <input id="ai-track-title" class="ai-input" type="text" placeholder="Назва треку (обов'язково)" value="${esc(uiState.trackTitle)}" />
              <input id="ai-track-artist" class="ai-input" type="text" placeholder="Виконавець" value="${esc(uiState.trackArtist)}" />
              <textarea id="ai-track-lyrics" class="ai-textarea" placeholder="Уривок тексту пісні (необов'язково, підвищує точність)...">${esc(uiState.lyricsExcerpt)}</textarea>
            `
            }
            <label class="ai-switch-row">
              <div>
                <div style="font-weight:700;">Врахувати мої вподобання</div>
                <div class="ai-card-sub">${esc(tasteHint)}</div>
              </div>
              <span class="ai-ios-switch green">
                <input id="ai-personalize" type="checkbox" ${uiState.personalize ? "checked" : ""} />
                <span class="ai-ios-slider"></span>
              </span>
            </label>

            <div class="ai-row">
              <button type="button" id="ai-btn-submit" class="ai-btn-primary" ${uiState.phase === "loading" ? "disabled" : ""}>
                ${uiState.phase === "loading" ? "Обробка…" : uiState.mode === "recommend" ? "Підібрати вайб" : "Проаналізувати трек"}
              </button>
            </div>
          </div>

          ${stateSectionHtml}
        </div>
      `;

      // Wire events
      hostEl.querySelector("#ai-conn-toggle")?.addEventListener("click", () => {
        config.connExpanded = !config.connExpanded;
        render();
      });

      const urlInpEl = hostEl.querySelector("#ai-backend-url");
      if (urlInpEl) {
        urlInpEl.addEventListener("input", (e) => persistUrl(e.target.value));
        urlInpEl.addEventListener("change", (e) => persistUrl(e.target.value));
      }

      hostEl.querySelectorAll("[data-quick-url]").forEach((pill) => {
        pill.addEventListener("click", () => {
          persistUrl(pill.dataset.quickUrl);
          uiState.healthStatus = null;
          render();
        });
      });

      hostEl.querySelector("#ai-btn-health")?.addEventListener("click", async () => {
        if (urlInpEl) persistUrl(urlInpEl.value);
        uiState.healthStatus = { ok: true, text: "Перевірка…" };
        render();
        try {
          const h = await useCases.checkHealth();
          uiState.healthStatus = { ok: Boolean(h && h.ok), text: h && h.ok ? `OK (${h.model_version})` : "Помилка" };
        } catch (_) {
          uiState.healthStatus = { ok: false, text: "Недоступний" };
        }
        render();
      });

      hostEl.querySelectorAll("[data-src]").forEach((btn) => {
        btn.addEventListener("click", () => {
          config.providerMode = btn.dataset.src === "mock" ? "mock" : "real";
          localStorage.setItem(LS_PROVIDER_MODE, config.providerMode);
          uiState.healthStatus = null;
          render();
        });
      });

      hostEl.querySelector("#ai-sim-err")?.addEventListener("change", (e) => {
        config.simulateError = Boolean(e.target.checked);
      });

      hostEl.querySelectorAll("[data-mode]").forEach((btn) => {
        btn.addEventListener("click", () => {
          if (uiState.phase === "loading") return;
          uiState.mode = btn.dataset.mode === "analyze" ? "analyze" : "recommend";
          uiState.phase = "idle";
          uiState.lastResult = null;
          uiState.lastError = "";
          uiState.vibeKey = "";
          uiState.vibeStatus = "idle";
          uiState.vibeItems = [];
          render();
        });
      });

      hostEl.querySelector("#ai-prompt-input")?.addEventListener("input", (e) => {
        uiState.prompt = e.target.value;
      });
      hostEl.querySelector("#ai-track-title")?.addEventListener("input", (e) => {
        uiState.trackTitle = e.target.value;
      });
      hostEl.querySelector("#ai-track-artist")?.addEventListener("input", (e) => {
        uiState.trackArtist = e.target.value;
      });
      hostEl.querySelector("#ai-track-lyrics")?.addEventListener("input", (e) => {
        uiState.lyricsExcerpt = e.target.value;
      });
      hostEl.querySelector("#ai-personalize")?.addEventListener("change", (e) => {
        uiState.personalize = Boolean(e.target.checked);
      });

      hostEl.querySelectorAll("[data-preset]").forEach((chip) => {
        chip.addEventListener("click", () => {
          uiState.prompt = chip.dataset.preset || "";
          render();
        });
      });

      hostEl.querySelector("#ai-fill-current")?.addEventListener("click", () => {
        const cur = typeof window.__ytmGetCurrentTrackForAi === "function" ? window.__ytmGetCurrentTrackForAi() : null;
        if (!cur || !cur.title) {
          if (typeof window.__ytmShowToast === "function") {
            window.__ytmShowToast("Зараз нічого не грає — введіть назву треку вручну.");
          }
          return;
        }
        uiState.trackTitle = cur.title || "";
        uiState.trackArtist = cur.artist || "";
        uiState.lyricsExcerpt = cur.lyricsExcerpt || "";
        render();
      });

      const runSubmit = async () => {
        if (uiState.phase === "loading") return;
        const latestUrlInp = hostEl.querySelector("#ai-backend-url");
        if (latestUrlInp) persistUrl(latestUrlInp.value);

        const tasteNow = getUserTasteContext();
        let payload;
        if (uiState.mode === "recommend") {
          const clean = String(uiState.prompt || "").trim();
          if (clean.length < 2) {
            uiState.phase = "error";
            uiState.lastError = "Введіть щонайменше 2 символи для опису настрою або оберіть пресет.";
            render();
            return;
          }
          payload = {
            prompt: clean,
            personalize: uiState.personalize,
            user_top_genres: uiState.personalize ? tasteNow.user_top_genres || [] : [],
            recent_artists: uiState.personalize ? tasteNow.recent_artists || [] : [],
          };
        } else {
          const cleanTitle = String(uiState.trackTitle || "").trim();
          if (!cleanTitle) {
            uiState.phase = "error";
            uiState.lastError = "Введіть назву треку або натисніть «Поточний трек».";
            render();
            return;
          }
          payload = {
            title: cleanTitle,
            artist: String(uiState.trackArtist || "").trim(),
            lyrics_excerpt: String(uiState.lyricsExcerpt || "").trim(),
            personalize: uiState.personalize,
            user_top_genres: uiState.personalize ? tasteNow.user_top_genres || [] : [],
            recent_artists: uiState.personalize ? tasteNow.recent_artists || [] : [],
          };
        }

        uiState.lastPayload = payload;
        uiState.phase = "loading";
        uiState.lastError = "";
        const abortCtrl = new AbortController();
        uiState.inFlightAbort = abortCtrl;
        render();

        try {
          const res =
            uiState.mode === "recommend"
              ? await useCases.runRecommend(payload, abortCtrl.signal)
              : await useCases.runAnalyzeTrack(payload, abortCtrl.signal);
          if (uiState.inFlightAbort !== abortCtrl) return;
          uiState.inFlightAbort = null;
          uiState.lastResult = res;
          uiState.phase = res && res.usable === false ? "unusable" : "success";
          if (uiState.phase === "success") {
            const pq = getPlaylistQueriesForResult(res, uiState.mode);
            const nextKey = `${res.request_id || ""}|${res.mood || ""}|${pq.join("|")}`;
            uiState.vibeKey = nextKey;
            uiState.vibeStatus = pq.length ? "loading" : "empty";
            uiState.vibeItems = [];
          } else {
            uiState.vibeKey = "";
            uiState.vibeStatus = "idle";
            uiState.vibeItems = [];
          }
        } catch (err) {
          if (uiState.inFlightAbort !== abortCtrl) return;
          uiState.inFlightAbort = null;
          if (err && err.code === "CANCELLED") {
            uiState.phase = "idle";
            uiState.lastError = "";
          } else {
            uiState.phase = "error";
            uiState.lastError = (err && err.message) || "Сталася непередбачена помилка.";
          }
        }
        render();
      };

      hostEl.querySelector("#ai-btn-submit")?.addEventListener("click", runSubmit);
      hostEl.querySelector("#ai-btn-retry")?.addEventListener("click", runSubmit);
      hostEl.querySelector("#ai-btn-cancel")?.addEventListener("click", () => {
        if (uiState.inFlightAbort) uiState.inFlightAbort.abort();
      });

      hostEl.querySelector("#ai-btn-queue-offline")?.addEventListener("click", async () => {
        if (!uiState.lastPayload) return;
        const featureType = uiState.mode === "analyze" ? "analyze_track" : "recommend";
        const inputSummary =
          uiState.mode === "analyze"
            ? uiState.lastPayload.artist
              ? `${uiState.lastPayload.artist} — ${uiState.lastPayload.title}`
              : uiState.lastPayload.title
            : uiState.lastPayload.prompt;
        try {
          await useCases.queueOffline(featureType, inputSummary, uiState.lastPayload);
          if (typeof window.__ytmShowToast === "function") {
            window.__ytmShowToast("Запит збережено в офлайн-чергу («очікує») у SQLite.");
          }
          uiState.phase = "idle";
          render();
        } catch (err) {
          if (typeof window.__ytmShowToast === "function") {
            window.__ytmShowToast(`Не вдалося зберегти в чергу: ${err}`);
          }
        }
      });

      hostEl.querySelectorAll("[data-seed-idx]").forEach((btn) => {
        btn.addEventListener("click", () => {
          const idx = Number(btn.dataset.seedIdx);
          const seeds =
            uiState.mode === "analyze"
              ? (uiState.lastResult && uiState.lastResult.similar_seeds) || []
              : (uiState.lastResult && uiState.lastResult.recommended_seeds) || [];
          if (seeds[idx]) playSeedInYtm(seeds[idx], btn);
        });
      });

      hostEl.querySelector('[data-act="play-vibe-mix"]')?.addEventListener("click", (e) => {
        const res = uiState.lastResult;
        if (!res) return;
        const seeds = uiState.mode === "analyze" ? res.similar_seeds || [] : res.recommended_seeds || [];
        const pq = getPlaylistQueriesForResult(res, uiState.mode);
        const topSeed =
          seeds[0] ||
          (pq[0] ? { title: res.mood_label_uk || pq[0], artist: "", search_query: pq[0] } : null);
        if (topSeed) playSeedInYtm(topSeed, e.currentTarget, "Вайб-мікс");
      });

      const vibeSlot = hostEl.querySelector(".ai-vibe-collections-slot");
      if (vibeSlot && uiState.phase === "success" && uiState.lastResult) {
        const pq = getPlaylistQueriesForResult(uiState.lastResult, uiState.mode);
        const expectedKey = `${uiState.lastResult.request_id || ""}|${uiState.lastResult.mood || ""}|${pq.join("|")}`;
        if (uiState.vibeStatus === "ready" && uiState.vibeKey === expectedKey) {
          wireVibeCardClicks(vibeSlot, uiState.vibeItems);
        } else if (pq.length && (uiState.vibeStatus === "loading" || uiState.vibeKey !== expectedKey)) {
          uiState.vibeKey = expectedKey;
          uiState.vibeStatus = "loading";
          uiState.vibeItems = [];
          const mySeq = ++vibeFetchSeq;
          fetchLiveVibeCollections(pq).then((fetched) => {
            if (mySeq !== vibeFetchSeq || uiState.vibeKey !== expectedKey) return;
            uiState.vibeStatus = fetched.status;
            uiState.vibeItems = fetched.items;
            const liveSlot = hostEl.querySelector(".ai-vibe-collections-slot");
            if (liveSlot) {
              liveSlot.innerHTML = renderVibeCollectionsInnerHtml(fetched.status, fetched.items);
              wireVibeCardClicks(liveSlot, fetched.items);
            }
          });
        }
      }
    };

    render();
  };

  // ── AI History Screen (Persistent SQLite History + Offline Queue) ────────────

  const mountAiHistoryView = (hostEl) => {
    if (!hostEl) return;
    let items = [];
    let sendingIds = new Set();

    const openDetailSheet = (entry) => {
      closeActiveModal();
      let parsedRes = null;
      try {
        parsedRes = JSON.parse(entry.result_json || "{}");
      } catch (_) {}
      const badge = statusBadgeMeta(entry.status);
      const canSend = entry.status === "очікує" || entry.status === "помилка";
      const isSending = sendingIds.has(entry.id);
      const mode = entry.feature_type === "analyze_track" ? "analyze" : "recommend";

      const ov = document.createElement("div");
      ov.className = "ai-modal-overlay";
      ov.innerHTML = `
        <div class="ai-modal-sheet" role="dialog" aria-modal="true">
          <div class="ai-modal-grabber" aria-hidden="true"></div>
          <div class="ai-card-head">
            <span class="ai-badge ${badge.cls}">${badge.label}</span>
            <span class="ai-card-sub">${esc(formatIsoDate(entry.created_at))}</span>
          </div>
          <div class="ai-note" style="font-size:12px;">
            Історичний запис · збережено локально у SQLite (#${entry.id})
          </div>
          <div>
            <div class="ai-card-sub">Запит (${entry.feature_type === "analyze_track" ? "Аналіз треку" : "Підбір вайбу"}):</div>
            <div class="ai-card-title" style="margin-top:3px;">${esc(entry.input_summary)}</div>
          </div>
          ${
            entry.status === "готово" && parsedRes && parsedRes.usable
              ? renderResultCardHtml(parsedRes, mode, { showLiveCollections: true, vibeStatus: "loading", vibeItems: [] })
              : `<div class="ai-note ${entry.status === "помилка" ? "err" : "warn"}">${esc(entry.result_summary)}</div>`
          }
          <div class="ai-row" style="margin-top:4px;">
            ${
              canSend
                ? `<button type="button" class="ai-btn-primary" data-act="send" ${isSending ? "disabled" : ""}>${isSending ? "Надсилання…" : "Надіслати зараз"}</button>`
                : ""
            }
            <button type="button" class="ai-btn-danger" data-act="delete">Видалити</button>
            <button type="button" class="ai-btn-secondary" data-act="close">Закрити</button>
          </div>
        </div>
      `;
      ov.addEventListener("click", (e) => {
        if (e.target === ov) closeActiveModal();
      });
      ov.querySelector('[data-act="close"]')?.addEventListener("click", closeActiveModal);
      ov.querySelector('[data-act="delete"]')?.addEventListener("click", () => {
        showConfirmDialog(
          "Видалити запис?",
          "Цей історичний запис буде остаточно видалено з локальної бази SQLite.",
          "Видалити",
          async () => {
            await historyRepo.delete(entry.id);
            await reload();
          }
        );
      });
      ov.querySelector('[data-act="send"]')?.addEventListener("click", async (e) => {
        if (sendingIds.has(entry.id)) return;
        sendingIds.add(entry.id);
        e.target.disabled = true;
        e.target.textContent = "Надсилання…";
        try {
          const updated = await useCases.sendQueuedEntry(entry);
          sendingIds.delete(entry.id);
          await reload();
          if (updated) openDetailSheet(updated);
          if (typeof window.__ytmShowToast === "function") {
            window.__ytmShowToast("Запит із черги успішно виконано та оновлено!");
          }
        } catch (err) {
          sendingIds.delete(entry.id);
          await reload();
          if (typeof window.__ytmShowToast === "function") {
            window.__ytmShowToast((err && err.message) || "Помилка відправлення запиту.");
          }
        }
      });
      ov.querySelectorAll("[data-seed-idx]").forEach((btn) => {
        btn.addEventListener("click", () => {
          const idx = Number(btn.dataset.seedIdx);
          const seeds = mode === "analyze" ? (parsedRes && parsedRes.similar_seeds) || [] : (parsedRes && parsedRes.recommended_seeds) || [];
          if (seeds[idx]) {
            playSeedInYtm(seeds[idx], btn);
          }
        });
      });
      ov.querySelector('[data-act="play-vibe-mix"]')?.addEventListener("click", (e) => {
        if (!parsedRes) return;
        const seeds = mode === "analyze" ? parsedRes.similar_seeds || [] : parsedRes.recommended_seeds || [];
        const pq = getPlaylistQueriesForResult(parsedRes, mode);
        const topSeed =
          seeds[0] ||
          (pq[0] ? { title: parsedRes.mood_label_uk || pq[0], artist: "", search_query: pq[0] } : null);
        if (topSeed) playSeedInYtm(topSeed, e.currentTarget, "Вайб-мікс");
      });
      const modalVibeSlot = ov.querySelector(".ai-vibe-collections-slot");
      if (modalVibeSlot && parsedRes && parsedRes.usable) {
        const pq = getPlaylistQueriesForResult(parsedRes, mode);
        if (pq.length) {
          fetchLiveVibeCollections(pq).then((fetched) => {
            if (!ov.isConnected) return;
            modalVibeSlot.innerHTML = renderVibeCollectionsInnerHtml(fetched.status, fetched.items);
            wireVibeCardClicks(modalVibeSlot, fetched.items, closeActiveModal);
          });
        }
      }
      document.body.appendChild(ov);
      uiState.activeModalEl = ov;
    };

    const renderList = () => {
      hostEl.innerHTML = `
        <div class="ai-lab-wrap">
          <div class="ai-card ai-card-compact">
            <div class="ai-card-head">
              <div>
                <div class="ai-card-title">Історія AI-запитів</div>
                <div class="ai-card-sub">Локальна база SQLite · записів: ${items.length}</div>
              </div>
              ${
                items.length
                  ? `<button type="button" id="ai-hist-clear" class="ai-btn-danger" style="min-height:36px;padding:0 14px;font-size:12.5px;">Очистити</button>`
                  : ""
              }
            </div>
          </div>

          ${
            items.length === 0
              ? `
            <div class="ai-card" style="text-align:center;padding:30px 18px;">
              <div class="ai-card-title">Історія поки що порожня</div>
              <div class="ai-card-sub" style="line-height:1.5;">
                Перейдіть у вкладку «AI DJ», щоб підібрати музичний вайб або проаналізувати трек. Успішні результати та офлайн-черги зберігатимуться тут автоматично.
              </div>
            </div>`
              : items
                  .map((it) => {
                    const b = statusBadgeMeta(it.status);
                    const typeLbl = it.feature_type === "analyze_track" ? "Аналіз треку" : "Підбір вайбу";
                    return `
                      <button type="button" class="ai-hist-item" data-hid="${it.id}">
                        <div class="ai-card-head">
                          <div class="ai-row" style="gap:6px;">
                            <span class="ai-badge accent">${typeLbl}</span>
                            <span class="ai-badge ${b.cls}">${b.label}</span>
                          </div>
                          <span class="ai-card-sub" style="font-size:11.5px;">${esc(formatIsoDate(it.created_at))}</span>
                        </div>
                        <div style="font-size:15.5px;font-weight:700;color:#fff;letter-spacing:-0.015em;">${esc(it.input_summary)}</div>
                        <div class="ai-card-sub" style="font-size:13px;">${esc(it.result_summary)}</div>
                      </button>`;
                  })
                  .join("")
          }
        </div>
      `;

      hostEl.querySelector("#ai-hist-clear")?.addEventListener("click", () => {
        showConfirmDialog(
          "Очистити всю історію?",
          `Буде видалено всі ${items.length} локальних записів AI-історії з SQLite.`,
          "Очистити історію",
          async () => {
            await historyRepo.clear();
            await reload();
          }
        );
      });

      hostEl.querySelectorAll("[data-hid]").forEach((btn) => {
        btn.addEventListener("click", () => {
          const id = Number(btn.dataset.hid);
          const found = items.find((x) => x.id === id);
          if (found) openDetailSheet(found);
        });
      });
    };

    const reload = async () => {
      try {
        items = (await historyRepo.list(100)) || [];
      } catch (_) {
        items = [];
      }
      renderList();
    };

    reload();
  };

  window.YtmAiLab = {
    mountAiDjView,
    mountAiHistoryView,
    closeActiveModal,
    getConfig: () => ({ ...config }),
  };
})();
