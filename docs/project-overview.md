# Project Overview — YouTube Music Dual-Mode Mobile/TV + AI Mood DJ

## 1. Problem Statement & Industry
- **Industry:** Entertainment / Audio Media & AI-Assisted Music Personalization.
- **Problem:** Listeners often know their *current situation or mood* (e.g., *"вечірня пробіжка під дощем"*, *"спокійний фокус для кодингу"*, *"драйвовий рок у дорогу"*) rather than an exact song or playlist title. Standard music apps require manual keyword search and trial-and-error skipping, and rarely explain *why* a set of tracks fits the moment or how a specific song's lyrics/mood match a context.
- **Solution:** A dual-mode Android application built on **Rust + Tauri v2** (automatically serving a **Portrait Touch Smartphone UI** on phones/emulators and a **Landscape Leanback UI** on Android TVs from one APK, while keeping Desktop Windows/Linux intact) integrated with a clean-architecture **FastAPI AI Mood DJ & Track Analyzer** backend and local **SQLite** persistent history.

## 2. Target User
- Everyday mobile music listeners (Android smartphone users, students, commuters, developers) who want instant mood-to-music discovery, quick lyrics/track vibe analysis, and persistent local history of AI sessions that works reliably even when connectivity drops.

## 3. Core End-to-End Scenario
1. User opens the app on an Android smartphone (portrait touch UI auto-activates via `YtmAndroidPlatform.isTv() == false`).
2. User taps the **AI DJ** tab in the bottom 5-tab navigation bar, enters a free-form mood/activity description (or picks a quick preset chip), and optionally toggles **"Врахувати мої вподобання" (Lab 6)**.
3. The app sends a validated HTTP request (`POST /api/v1/ai/recommend`) to the FastAPI backend (or uses the injected `MockLocalAiRepository` in Offline Demo mode).
4. The backend classifies the vibe via `ytm-vibe-clf-v2.0` (multilingual TF-IDF + cosine similarity + energy/BPM regressor), applies optional personalization based on the user's liked/recent artists, and returns mood label, energy %, target BPM, calibrated confidence + honest explanation, and clickable track seeds.
5. User taps any recommended track seed (or taps a live YouTube Music vibe playlist card fetched from `playlist_queries`) -> the app immediately searches YouTube Music (`search_music`) and starts playback (`play_track_radio` via pre-warmed official YouTube IFrame Deck A with PO-Token support, keeping opt-in native `MediaPlayer` guarded behind an experimental flag), updating the Floating Liquid Glass Mini-Player and Full-Screen Touch Now Playing Sheet.
6. The successful result is automatically saved to local SQLite (`ai_history`, status `"готово"`) and remains accessible in the **AI History** tab after full app restarts. If the backend is unavailable, the user can retry without losing input or save the request to the **offline queue (`"очікує"`)** and send it manually once back online.

## 4. MVP Boundaries & Evolution (Lab 2 -> Lab 7)
| Stage | Scope Implemented |
| --- | --- |
| **Lab 1–2 (Core MVP)** | Single end-to-end AI Mood DJ vertical slice (input -> FastAPI `/api/v1/ai/recommend` -> explicit `Idle / Loading / Success / Unusable / Error` states -> real YTM playback). |
| **Lab 3 (Knowledge Base)** | Structured 9-file engineering Knowledge Base in `docs/` grounded strictly in implemented code and agent guardrails (`docs/ai-instructions.md`). |
| **Lab 4 (Local Persistence)** | Persistent SQLite `ai_history` table in `src-tauri/src/cache.rs` + 7 Tauri commands + reverse-chronological **AI History** tab + Detail Sheet + Delete/Clear confirmations + **Advanced Offline Queue (`"очікує"`)** with manual `"Надіслати зараз"`. |
| **Lab 5 (Refactoring & DI)** | **Variant A (Mobile):** `AiRepository` abstraction with injected `RemoteFastApiAiRepository` and `MockLocalAiRepository` + Source Switcher. **Variant B (Backend):** Clean layering (`routes -> services -> domain/AiMusicProvider -> infrastructure/providers`), FastAPI `Depends()` composition root, and `FallbackAiMusicProvider` with timeout + `fallback_used` flag. |
| **Lab 6 (Second AI Feature & Personalization)** | **Variant A:** Personalization toggle passing user's liked/recent artists to shift mood weights & inject personalized track seeds with an explicit `personalization_delta` explanation. **Variant B:** Second AI feature & endpoint (`POST /api/v1/ai/analyze-track`) analyzing track metadata + lyrics (including a 1-tap `"AI Analyze"` shortcut from Now Playing). |
| **Lab 7 (Hardening & Release Verification)** | Dual-mode Phone/TV universal APK (`arm64-v8a`, `armeabi-v7a`, `x86_64`), 12 automated `pytest` tests, 107 Rust unit tests, 10+5 live-measured AI control evaluations, 10-check functional matrix, reproducible `README.md`, and defense guide. |

### Out of Scope (Consciously Excluded)
- Cloud user accounts for the AI backend (history is strictly local SQLite on device).
- Paid external LLM API keys bundled in the APK or repository.
- On-device neural network training or background push notifications.
