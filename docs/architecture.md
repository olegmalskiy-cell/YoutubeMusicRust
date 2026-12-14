# Архітектура проєкту YouTube Music Rust

## 1. Багатошарова структура системи
Система побудована за принципом чіткого розділення відповідальностей на 4 незалежні рівні:

1. **Presentation Layer (Mobile / Android TV UI + Kotlin Host):**
   - `src-tauri/gen/android/app/src/main/java/com/ytmdesktop/app/MainActivity.kt` — хост-активність (`TauriActivity`), керування життєвим циклом (`onCreate`, `onResume`, `onPause`, `onTrimMemory`), нативні мости `YtmAndroidAudio`, `YtmAndroidAuth`, `TvSnowView`.
   - `ui/` (`index.html`, `app.js`, `player.js`, `tv-nav.js`, `aurora.js`, `i18n.js`) — реактивний інтерфейс зі станами `idle / loading / success / error / empty`, викликає Rust IPC-команди через `window.__TAURI__.core.invoke(...)`.

2. **Application / Use-Case Layer (`src-tauri/src/commands.rs`, `lib.rs`, `deck_bridge.rs`):**
   - 162 типізовані `#[tauri::command]` обробники, валідація вхідних аргументів, координація між `AudioEngine`, `AppCache`, `YtmClient`, `ConnectManager`, `ScrobbleManager`.
   - Централізоване перетворення внутрішніх помилок у безпечні для UI повідомлення без витоку стектрейсів або секретів.

3. **Domain & AI/DSP Engine (`src-tauri/src/audio/analyzer.rs`, `audio/mod.rs`, `models.rs`):**
   - `DspAnalyzer` — детермінований реальний аналізатор аудіо без алокацій у гарячому циклі: 48 резонаторів Goertzel → 12-класна хромаграма → Krumhansl–Schmuckler кореляція (Camelot `1A..12B`), детекція BPM (`72..176`), Mid/Side вокальний центр, детектор тиші/затухання кінцівки.
   - `compute_automix_cue_plan`, `score_dj_transition_5factor`, `curate_dj_set_tail`, `rank_dj_set_candidates` — чисті доменні функції планування переходів і курування DJ-сету.

4. **Infrastructure / Data & Cloud Layer:**
   - **Локальне сховище (`src-tauri/src/cache.rs`):** SQLite у режимі WAL (`cache.db`), таблиці `play_history`, `scrobble_queue`, `kv_cache`, `liked_tracks_v2`, `palette_cache_v3`, відкладений фоновий запис налаштувань (400 ms debounce `ytm-settings-flush`).
   - **Зовнішні клієнти (`ytm.rs`, `connect.rs`, `scrobble.rs`, `auth.rs`):** YouTube Music InnerTube API (`rustypipe`), LRCLIB, Last.fm/ListenBrainz, AES-256-GCM криптографія.
   - **Хмарний Backend (`connect-relay/src/worker.js`):** Cloudflare Worker + Durable Object (`ConnectRoom`), WebSocket-гібернація, HTTP `/health` та `/ws`.

## 2. Потоки даних (Data Flow)
- **Сценарій AI-аналізу та Automix:** `UI -> invoke("set_dj_set_mode" / "set_dj_set_vibe") -> commands.rs -> AudioEngine -> AppCache (TrackAudioFeatures + rms_map_v1) + DspAnalyzer -> score_dj_transition_5factor() + compute_automix_cue_plan() -> PlayerSnapshot -> UI`.
- **Сценарій локальної історії та офлайн-черги:** `Завершення прослуховування -> AppCache::record_play_history() -> SQLite WAL (play_history) -> за відсутності мережі запис у scrobble_queue -> автоматичний повтор за next_retry_at після відновлення зв'язку`.
- **Сценарій Connect Relay:** `Mobile Client -> HTTPS GET /health -> WS /ws?room=<sha256>&device=<id> -> Cloudflare Durable Object ConnectRoom -> E2E AES-256-GCM frame -> Desktop/TV Peer`.
