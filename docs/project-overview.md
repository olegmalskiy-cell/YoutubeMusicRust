# Огляд проєкту — YouTube Music Rust (Mobile & Cross-Platform AI Player)

## 1. Загальні відомості
- **Назва продукту:** YouTube Music Rust (`ytm-desktop`, Android package `com.ytmdesktop.app`)
- **Версія релізу:** `v1.0.7`
- **Репозиторій GitHub:** https://github.com/olegmalskiy-cell/YoutubeMusicRust
- **Цільова індустрія:** Цифрові медіа та інтелектуальний аудіостримінг (мобільний Android / Android TV + десктопний клієнт).
- **Стек технологій:**
  - **Мобільний клієнт (Android / Android TV):** Tauri v2 Android (`minSdk = 24`, `targetSdk = 36`, `compileSdk = 36`), Kotlin (`MainActivity.kt` з `YtmAndroidAudio`, `YtmAndroidAuth`, `TvSnowView`), WebView UI (`ui/index.html`, `ui/app.js`, `ui/player.js`, `ui/tv-nav.js`, `ui/i18n.js`).
  - **Нативне ядро (Rust):** `ytm_desktop_lib` (`src-tauri/src/`), `tokio` async runtime, `reqwest` + `rustypipe` (YouTube Music InnerTube API), `rusqlite` (SQLite WAL), `aes-gcm` (AES-256-GCM).
  - **Хмарний Relay Backend API:** Cloudflare Worker + Durable Object (`connect-relay/src/worker.js`, `GET /health`, `GET /ws?room=...&device=...`) для E2E-шифрованої синхронізації та дистанційного керування між мобільним і десктопним пристроями.
  - **Інтелектуальний (AI/DSP) модуль:** `src-tauri/src/audio/analyzer.rs` (`DspAnalyzer` — 12-класна хромаграма Goertzel + корелятор Krumhansl–Schmuckler для тональності Camelot `1A..12B`, детекція BPM/біт-фази, Mid/Side вокальна мапа `rms_map_v1`) та `src-tauri/src/audio/mod.rs` (5-факторний AI DJ-куратор `score_dj_transition_5factor`, планувальник переходів `compute_automix_cue_plan`, автоматична детекція подкастів).

## 2. Проблема та цінність для користувача
Стандартні клієнти потокової музики на мобільних пристроях та Android TV не забезпечують інтелектуального гармонійного зведення треків (Automix/DJ-сет із урахуванням BPM, тональності Camelot і вокальних накладань), часто споживають надмірний обсяг оперативної пам’яті на пристроях з обмеженим ОЗП (1.4–2 ГБ) і не мають автономної локальної історії з офлайн-чергою синхронізації. YouTube Music Rust вирішує ці проблеми через легке нативне ядро на Rust, локальну БД SQLite WAL, хмарний E2E-relay та вбудований інтелектуальний модуль аналізу аудіо й курування черги.

## 3. Зібрані артефакти Android
- `release/v1.0.7/YouTube-Music_1.0.7_android-tv-universal.apk` (40.23 МБ — `arm64-v8a`, `armeabi-v7a`, `x86_64`)
- `release/v1.0.7/YouTube-Music_1.0.7_android-tv-armv7.apk` (10.84 МБ — оптимізована збірка для ARMv7 Android TV / смартфонів)
