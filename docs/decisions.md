# Architecture Decision Records (ADRs)

## ADR-001: Dual-Mode Single Android APK (Phone Portrait + TV Landscape)
- **Context:** The project already had a tuned Rust + Tauri v2 Android TV Leanback app (`body.platform-tv`), and Labs 1–7 require a native-feeling Portrait Touch Smartphone experience without breaking TV or Desktop.
- **Decision:** Remove hardcoded `android:screenOrientation="landscape"` from `AndroidManifest.xml` and dynamically detect TV (`UI_MODE_TYPE_TELEVISION || FEATURE_LEANBACK`) vs Phone in `MainActivity.kt`, locking orientation and exposing `window.YtmAndroidPlatform` (`isTv()`, `isPhone()`, `getSafeInsetsJson()`). Load `ui/mobile.css` + `ui/mobile.js` strictly under `body.platform-mobile` while `ui/tv-nav.js` and `TvSnowView` exit/skip completely on phones.
- **Consequences:** One signed universal APK (`arm64-v8a`, `armeabi-v7a`, `x86_64`) installs cleanly on Android smartphones, emulators, and Android TVs with zero regressions on TV or Windows/Linux Desktop.

## ADR-002: Local Persistent SQLite `ai_history` in Rust Core (`src-tauri/src/cache.rs`)
- **Context:** Lab 4 requires reliable local persistence across restarts, reverse-chronological history, offline request queueing (`"очікує"`), and strict prevention of saving errors as `"готово"`.
- **Decision:** Add the `ai_history` table directly inside the existing Rust SQLite WAL database (`AppCache`) and expose 7 typed Tauri commands (`ai_history_list`, `ai_history_get`, `ai_history_save`, `ai_history_queue_offline`, `ai_history_update_result`, `ai_history_delete`, `ai_history_clear`), with server-side Rust validation (`validate_ready_ai_result`) rejecting any error or `usable: false` payload marked `"готово"`.
- **Consequences:** Rock-solid ACID persistence on Android and Desktop, zero WebView `localStorage` eviction risk, and unit-tested restart durability (`cargo test`).

## ADR-003: Zero-Key Local Multilingual TF-IDF + Cosine Classifier (`ytm-vibe-clf-v2.0`)
- **Context:** Mobile labs require a real, verifiable AI component on a FastAPI backend with honest confidence scores, unusable-input handling, and Lab 6 personalization — without committing paid API keys or failing when external quotas expire during defense.
- **Decision:** Implement `RealAiMusicProvider` using deterministic multilingual (Ukrainian/English/Russian) word + prefix + 3-gram TF-IDF vectors, calibrated cosine similarity (`threshold = 0.28`), energy/BPM lexical regression, and explicit Lab 6 taste boosting (`+0.14` mood weight + personalized artist mixes), while keeping optional env-var hooks (`AI_API_KEY`) ready for external LLMs.
- **Consequences:** `~1 ms` inference latency, 100% reproducible offline defense & automated `pytest` execution, zero secrets in repo, and transparent explainability of confidence and personalization deltas.

## ADR-004: Clean Dependency Inversion on Both Mobile (Variant A) and Backend (Variant B)
- **Context:** Lab 5 requires eliminating tight coupling between UI/routes and concrete network/AI implementations, enabling isolated unit testing and controlled fault tolerance.
- **Decision:**
  - **Mobile (`ui/ai-lab.js`):** Inject `RemoteFastApiAiRepository` or `MockLocalAiRepository` into `AiMusicUseCases`, selectable live via the Source Switcher.
  - **Backend (`backend/app/`):** Depend on `AiMusicProvider` `Protocol` inside `AiMusicService`, wire concrete providers solely in `api/dependencies.py` (`Depends()`), and wrap primary providers with `FallbackAiMusicProvider` (async timeout + controlled fallback + `fallback_used: true` + `request_id`).
- **Consequences:** FastAPI routes contain zero provider instantiation; 12 `pytest` tests run offline in `~1 s`; Lab 7 error & recovery demonstrations take one toggle click.

## ADR-005: Chunked HTTP `Range:` `MediaDataSource` for Zero-IFrame Android Audio
- **Context:** Embedding a hidden YouTube `<iframe>` on Android caused 480×480 hardware video decoding overhead and high RAM usage, while direct `googlevideo.com` URLs returned `403` to non-Range requests.
- **Decision:** Resolve direct adaptive audio streams via `IOS 20.10.4` + cached `visitorData` (with `ANDROID_VR` fallback) in Rust (`src-tauri/src/ytm.rs`) and stream them through a 512 KB chunked `RangeHttpMediaDataSource` (6-chunk LRU cache, manual 3-hop redirect handling) inside native `android.media.MediaPlayer` (`MainActivity.kt`), retaining lazy YouTube IFrame fallback only if native playback fails.
- **Consequences:** Instant audio playback when tapping AI DJ recommended seeds on phones and TVs with minimal RAM and CPU footprint.
