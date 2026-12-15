# Requirements & Storage Rules

## 1. Functional Requirements (Implemented)
1. **Dual-Mode Android Platform Detection:**
   - Single universal APK (`arm64-v8a`, `armeabi-v7a`, `x86_64`) detects TV (`UI_MODE_TYPE_TELEVISION || FEATURE_LEANBACK`) vs Phone at runtime in `MainActivity.kt`.
   - Phones launch in portrait touch mode (`body.platform-mobile`) with safe-area insets, 5-tab bottom navigation (`Home`, `Search`, `AI DJ`, `Library`, `AI History`), Floating Mini-Player, and Full-Screen Touch Now Playing Sheet.
   - Android TVs launch in landscape Leanback mode (`body.platform-tv`) with D-pad navigation and hardware `SurfaceView` snow overlay untouched.
2. **AI Mood DJ (`POST /api/v1/ai/recommend`):**
   - Accepts a Ukrainian/English/Russian text description of mood or activity (`2..400` chars) and optional Lab 6 personalization (`personalize`, `user_top_genres`, `recent_artists`).
   - Returns structured vibe classification, energy (`0.0..1.0`), target BPM, calibrated cosine confidence (`0.0..1.0`) with honest explanation, personalization delta, and clickable YouTube Music track seeds.
3. **AI Track & Lyrics Analyzer (`POST /api/v1/ai/analyze-track`):**
   - Accepts track `title`, optional `artist`, and optional `lyrics_excerpt` (with 1-tap auto-fill from the currently playing track & loaded lyrics).
   - Returns mood classification, energy, estimated BPM, emotional valence, listening context, tags, and similar playable seeds.
4. **Explicit UI State Machine & Resilience:**
   - Distinct states: `Idle`, `Loading` (disabled Submit to prevent double-tap + `Cancel` via `AbortController`), `Success`, `No suitable result` (`usable === false`), and `Error` (user-friendly Ukrainian text, `Retry` without losing input, and `Save to offline queue`).
   - Source switcher between `Real Backend (FastAPI)` and `Mock (Offline Demo)` + controlled failure simulation toggle (`X-Simulate-Failure: true`) for defense verification.
5. **Persistent Local SQLite History (Lab 4):**
   - Automatically stores valid `"готово"` results in SQLite `ai_history` (`src-tauri/src/cache.rs`).
   - Supports offline queueing (`"очікує"`), manual `"Надіслати зараз"` dispatch (`"очікує"` -> `"готово"` or `"помилка"`), reverse-chronological listing, Detail Sheet (explicitly labeled as a local historical record), single-entry delete with confirmation, and full clear with confirmation.

## 2. Non-Functional Requirements
- **Latency:** Local FastAPI TF-IDF inference `< 10 ms` server-side (`1 ms` measured in-process); client HTTP timeout `8.5 s` with abort support; backend provider timeout configurable via `AI_TIMEOUT_SECS` (default `8.0 s`).
- **Security & Secret Hygiene:** Zero API keys, tokens, or signing keystores committed to Git or bundled into APK/JS. Backend secrets (optional `AI_API_KEY`) are read exclusively from environment variables and redacted in structured logs (`backend/app/core/logging.py`).
- **Error Isolation:** Backend error handlers (`backend/app/api/error_handlers.py`) map all domain, validation, and unexpected exceptions to clean JSON (`{ ok: false, error, code, request_id }`) without leaking Python tracebacks.
- **No Regression Guarantee:** Desktop (Windows/Linux) and Android TV Leanback behavior remain untouched (`mobile.css` strictly scoped to `body.platform-mobile`; `mobile.js` exits immediately when `!isMobile`; `tv-nav.js` exits immediately when `!isAndroidTv`).

## 3. Lab 4 Data Storage Rules (`ai_history` in SQLite)
| Category | Stored in SQLite `ai_history`? | Rationale |
| --- | --- | --- |
| Valid AI recommendations & track analyses (`usable == true`) | **YES** (`status = "готово"`) | Core history feature; persists across full app restarts. |
| Offline queued user requests | **YES** (`status = "очікує"`) | Allows manual sending once backend/network returns. |
| Failed send attempts for queued items | **YES** (`status = "помилка"`) | Transparently shows why a queued send failed and allows manual retry. |
| Failed live requests or `usable == false` responses as `"готово"` | **NO** (enforced in Rust `validate_ready_ai_result`) | Prevents polluting ready history with invalid or error outputs. |
| API keys, Google auth cookies, bearer tokens | **NO** | Never written to `ai_history` or frontend `localStorage`. |
| Raw HTTP stack traces / server exception dumps | **NO** | Only sanitized user-readable summaries are stored. |

## 4. Measurable Acceptance Criteria
1. **End-to-End AI -> Playback Flow:** Submitting `"вечірня пробіжка спорт і енергія"` returns HTTP `200`, `usable: true`, `mood: "energetic_workout"`, `confidence >= 0.28`, `>= 3` seeds in `< 500 ms` on LAN, and tapping a seed starts native audio playback.
2. **Persistence & Integrity:** Saving a `"готово"` entry or `"очікує"` offline entry persists across full app restart (`cache::tests::ai_history_persists_validates_ready_results_and_supports_offline_queue`), and attempting to save `{"usable":false}` or `{"error":"..."}` as `"готово"` is rejected by Rust.
3. **Fault Resilience:** Enabling `"Симулювати помилку"` or stopping FastAPI displays a clean Ukrainian error card (zero crash, zero raw stack trace), preserves user input, allows immediate retry after recovery without restarting the app, and allows queueing to `"очікує"`.
4. **Automated Test Coverage:** `pytest -v` in `backend/` passes `12/12` tests with zero network calls; `cargo test` passes `107/107` Rust unit tests; `cargo clippy --all-targets -- -D warnings` passes with `0` warnings.
5. **Dual-Mode Packaging:** Single signed Universal APK (`dist/mobile/YouTube-Music_1.0.7_android-mobile-universal.apk`) contains `arm64-v8a`, `armeabi-v7a`, and `x86_64`, passes `apksigner verify`, opens Portrait Touch UI on phones/emulators, and opens Landscape Leanback UI on Android TVs.
