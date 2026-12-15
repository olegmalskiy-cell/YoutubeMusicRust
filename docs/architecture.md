# System Architecture & Lab 5 Refactoring

## 1. High-Level Architecture

```mermaid
flowchart TD
    subgraph AndroidAPK["Dual-Mode Android APK (Rust + Tauri v2 + Kotlin MainActivity)"]
        DET["MainActivity.kt<br/>TV vs Phone Auto-Detect + YtmAndroidPlatform"]
        UI_MOB["Smartphone Portrait UI<br/>ui/mobile.js + ui/mobile.css"]
        UI_TV["Android TV Leanback UI<br/>ui/tv-nav.js + ui/tv.css + TvSnowView"]
        AILAB["AI Lab Presentation + UseCases<br/>ui/ai-lab.js"]
        REPO_REM["RemoteFastApiAiRepository<br/>fetch + AbortController + timeout"]
        REPO_MOCK["MockLocalAiRepository<br/>Offline deterministic demo"]
        REPO_HIST["SqliteAiHistoryRepository<br/>Tauri invoke bridge"]
        RUST["Rust Core (src-tauri/src)<br/>commands.rs + cache.rs (SQLite WAL) + ytm.rs"]
        AUDIO["Native Android Audio<br/>YtmAndroidAudio + RangeHttpMediaDataSource"]
    end

    subgraph Backend["Clean-Architecture FastAPI Backend (backend/)"]
        ROUTES["API Routes (app/api/routes/ai.py)<br/>GET /health · POST /recommend · POST /analyze-track"]
        DI["DI Composition Root<br/>app/api/dependencies.py (FastAPI Depends)"]
        ERR["Centralized Error Handlers<br/>app/api/error_handlers.py"]
        SVC["Application Service<br/>app/services/ai_music_service.py"]
        IFACE["Domain Protocol<br/>AiMusicProvider (app/domain/interfaces.py)"]
        P_FB["FallbackAiMusicProvider<br/>timeout + controlled fallback"]
        P_REAL["RealAiMusicProvider<br/>ytm-vibe-clf-v2.0 TF-IDF + Cosine"]
        P_MOCK["MockAiMusicProvider<br/>Deterministic + failure injection"]
    end

    DET -->|Phone| UI_MOB
    DET -->|TV| UI_TV
    UI_MOB --> AILAB
    AILAB --> REPO_REM
    AILAB --> REPO_MOCK
    AILAB --> REPO_HIST
    REPO_HIST --> RUST
    UI_MOB --> RUST
    RUST --> AUDIO
    REPO_REM -->|HTTP JSON + X-Request-Id| ROUTES
    ROUTES --> DI
    ROUTES --> ERR
    DI --> SVC
    SVC --> IFACE
    IFACE -.-> P_FB
    P_FB --> P_REAL
    P_FB --> P_MOCK
```

## 2. Layer Responsibilities
### Mobile Client (`ui/` + `src-tauri/`)
- **Platform Layer (`MainActivity.kt`):** Detects TV vs Phone via `UiModeManager` + `FEATURE_LEANBACK`, locks orientation dynamically, delivers system bar safe-area insets (`YtmAndroidPlatform`), handles native audio (`RangeHttpMediaDataSource` + `MediaPlayer`), and handles in-app Google OAuth (`YtmAndroidAuth`).
- **Presentation (`ui/mobile.js`, `ui/ai-lab.js`):** Renders touch views, bottom 5-tab navigation, floating mini-player, full-screen Now Playing sheet, and AI DJ / History UI state machines. Contains zero raw HTTP URL construction or SQL queries.
- **UseCases & Repositories (`ui/ai-lab.js`):** `AiMusicUseCases` orchestrates `activeAiRepo()` (`RemoteFastApiAiRepository` or `MockLocalAiRepository`) and `SqliteAiHistoryRepository`, enforcing the rule that only `usable === true` results are saved as `"готово"`.
- **Persistence & Catalog (`src-tauri/src/cache.rs`, `commands.rs`, `ytm.rs`):** Owns the SQLite WAL database (`ai_history`, `play_history`, `kv_cache`), validates `"готово"` writes, resolves YouTube Music search/streams, and manages audio state.

### FastAPI Backend (`backend/app/`)
- **`core/`:** Centralized environment configuration (`config.py`) and structured JSON logging (`logging.py`) with automatic secret redaction.
- **`domain/`:** Pure Python domain models (`models.py`), typed domain errors (`errors.py`), and `AiMusicProvider` protocol (`interfaces.py`) with zero FastAPI/HTTP dependencies.
- **`schemas/`:** Strict Pydantic v2 DTOs (`ai.py`) with `extra="forbid"`, whitespace normalization, and min/max length bounds.
- **`services/`:** `AiMusicService` separates input preprocessing/validation, timeout-guarded provider execution, and post-processing (latency + structured telemetry).
- **`infrastructure/providers/`:** Concrete `RealAiMusicProvider`, `MockAiMusicProvider`, and `FallbackAiMusicProvider`.
- **`api/`:** `dependencies.py` (single DI composition root), `error_handlers.py` (domain/validation/500 -> clean JSON), and thin `routes/ai.py` handlers.

## 3. Lab 5 Refactoring Summary (Variant A + Variant B)
### Initial Architectural Issues Identified & Fixed
1. **Tight coupling between Android platform detection and TV Leanback UI:** Previously, `/android/i.test(navigator.userAgent)` forced all Android devices into landscape TV mode and always loaded D-pad interception (`ui/tv-nav.js`) and `TvSnowView`. **Fix:** Introduced `YtmAndroidPlatform` bridge in `MainActivity.kt` with clean `isAndroidTv` vs `isAndroidPhone` split so `tv-nav.js` exits immediately on phones and `mobile.js` exits immediately on TV/desktop.
2. **Risk of direct `fetch()` & hardcoded providers inside UI views and API routes:** Embedding HTTP calls directly inside button handlers or constructing concrete AI models inside FastAPI routes prevents offline testing and failure simulation. **Fix:** Separated client `RemoteFastApiAiRepository` / `MockLocalAiRepository` behind `AiMusicUseCases` (Lab 5 Variant A) and separated backend `RealAiMusicProvider` / `MockAiMusicProvider` / `FallbackAiMusicProvider` behind `AiMusicProvider` Protocol + FastAPI `Depends()` (Lab 5 Variant B).
3. **Uncontrolled failures & lack of graceful degradation:** Without timeout guards and centralized exception mapping, slow/failing providers could hang requests or leak tracebacks. **Fix:** Added `FallbackAiMusicProvider` (`asyncio.wait_for` + automatic secondary provider recovery + `fallback_used: true` + `request_id` propagation) and centralized `register_error_handlers` mapping `DomainError` / `RequestValidationError` / `Exception` to clean JSON.
4. **Inconsistent history saving of errors/unusable responses:** **Fix:** Enforced validation in both `AiMusicUseCases` (JS) and `validate_ready_ai_result` (`src-tauri/src/cache.rs`) so invalid or error payloads can never be stored with status `"готово"`.

### Control Extension Implemented
- **Client (Variant A):** Live Source Switcher (`Real Backend (FastAPI)` <-> `Mock (Offline Demo)`) in the AI DJ connection card swaps the injected repository at runtime without changing UI or UseCase code.
- **Backend (Variant B):** `FallbackAiMusicProvider` wraps the primary provider with an async timeout and recovers via secondary provider while logging the fallback reason with `request_id` and setting `fallback_used: true` in the response (verified by `test_fallback_provider_recovers_when_primary_fails_and_marks_fallback_used` and `test_service_timeout_raises_domain_timeout_error_and_fallback_handles_slow_primary`).
