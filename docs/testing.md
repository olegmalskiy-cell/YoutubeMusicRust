# Testing & Verification Report (Labs 4, 5, 6, 7)

## 1. Automated Test Commands & Verified Results

```powershell
# 1. Backend FastAPI automated tests (12 tests, zero network, DI Mock/Real/Fallback)
cd backend
.\.venv\Scripts\pytest.exe -v

# 2. Rust static analysis + unit tests (107 passed, 0 failed — includes SQLite ai_history persistence test)
cargo clippy --manifest-path src-tauri/Cargo.toml --all-targets -- -D warnings
cargo test --manifest-path src-tauri/Cargo.toml

# 3. Frontend JavaScript syntax verification (7 files)
foreach ($f in @('ui/tv-nav.js','ui/winter.js','ui/aurora.js','ui/player.js','ui/app.js','ui/ai-lab.js','ui/mobile.js')) { node --check $f }
```

| Suite | Command | Result |
| --- | --- | --- |
| FastAPI Backend (`backend/tests/test_ai_service.py`) | `pytest -v` | **12 passed, 0 failed** (`~1.06 s`) |
| Rust Core + SQLite (`src-tauri/`) | `cargo test` | **107 passed, 0 failed, 1 ignored (live net)** |
| Rust Linter | `cargo clippy --all-targets -- -D warnings` | **0 warnings, 0 errors** |
| Frontend JS | `node --check` (7 files) | **7/7 PASS** |
| Android Universal APK Signature | `apksigner verify --print-certs` | **PASS** (`arm64-v8a`, `armeabi-v7a`, `x86_64`) |

---

## 2. AI Control Evaluation Table (10 Live-Measured Cases)
Executed live against `create_app()` via FastAPI `TestClient` (`ytm-vibe-clf-v2.0`, `AI_CONFIDENCE_THRESHOLD=0.28`):

| # | Category | Endpoint & Input | Expected Outcome | Actual Measured Output | Latency | Verdict |
| --- | --- | --- | --- | --- | --- | --- |
| **T1** | Typical | `POST /recommend`: `"вечірня пробіжка спорт і енергія"` | `200`, `usable=true`, `energetic_workout`, high BPM | `200`, `usable=true`, `energetic_workout`, `156 BPM`, energy `0.98`, conf `0.858`, seed `Blinding Lights` | `1 ms` | **PASS** |
| **T2** | Typical | `POST /recommend`: `"спокійний фокус для кодингу і навчання"` | `200`, `usable=true`, `calm_focus`, low energy/BPM | `200`, `usable=true`, `calm_focus`, `80 BPM`, energy `0.29`, conf `0.950`, seed `Snowfall` | `1 ms` | **PASS** |
| **T3** | Typical | `POST /recommend`: `"нічна поїздка авто по місту під неон"` | `200`, `usable=true`, `night_drive`, synthwave seeds | `200`, `usable=true`, `night_drive`, `112 BPM`, energy `0.64`, conf `0.910`, seed `Nightcall` | `1 ms` | **PASS** |
| **T4** | Typical | `POST /recommend`: `"дощ осінь меланхолія і сумна лірика"` | `200`, `usable=true`, `melancholic_rain`, slow BPM | `200`, `usable=true`, `melancholic_rain`, `76 BPM`, energy `0.33`, conf `0.950`, seed `Обійми` | `1 ms` | **PASS** |
| **T5** | Typical | `POST /recommend`: `"драйвовий рок гітари в дорогу"` | `200`, `usable=true`, `rock_drive`, high energy | `200`, `usable=true`, `rock_drive`, `126 BPM`, energy `0.84`, conf `0.719`, seed `Numb` | `1 ms` | **PASS** |
| **T6** | Typical (Feature 2) | `POST /analyze-track`: `title="Обійми"`, `artist="Океан Ельзи"`, `lyrics="дощ і тиша, меланхолія, лірика та надія"` | `200`, `usable=true`, `melancholic_rain` + tags & context | `200`, `usable=true`, `melancholic_rain`, `76 BPM`, energy `0.33`, conf `0.878`, seed `Обійми` | `1 ms` | **PASS** |
| **E1** | Edge (Mixed Mood) | `POST /recommend`: `"вечірня пробіжка під дощем"` | `200`, `usable=true`, moderate honest confidence (competing workout/rain cues) | `200`, `usable=true`, `melancholic_rain`, `88 BPM`, energy `0.43`, conf `0.386`, seed `Обійми` | `1 ms` | **PASS** |
| **E2** | Edge (Metadata Only) | `POST /analyze-track`: `title="Midnight Signal"`, `artist="Unknown Synth"`, `lyrics=""` | `200`, `usable=true`, conservative confidence with suggestion to add lyrics | `200`, `usable=true`, `night_drive`, `112 BPM`, energy `0.64`, conf `0.329`, seed `Nightcall` | `1 ms` | **PASS** |
| **I1** | Invalid (Empty) | `POST /recommend`: `{"prompt": "   "}` | `422 VALIDATION_ERROR`, clean Ukrainian message, zero stack trace | `422`, `code="VALIDATION_ERROR"`, `"Запит має містити щонайменше 2 значущі символи."` | `< 1 ms` | **PASS** |
| **I2** | Invalid (Gibberish) | `POST /recommend`: `{"prompt": "xqzwvplkmnjhgf"}` | `200`, `usable=false`, `mood="unknown"`, empty seeds, NOT saved as `"готово"` | `200`, `usable=false`, `mood="unknown"`, conf `0.080`, `recommended_seeds=[]` | `1 ms` | **PASS** |

---

## 3. Lab 6 Baseline vs Personalized Comparison (5 Explicit Control Cases)
Comparing `personalize=false` (**Baseline**) vs `personalize=true` (**Lab 6 Personalized** with user genres + recent artists), executed live against FastAPI:

| # | Prompt | User Taste Context | Baseline Output (`personalize=false`) | Personalized Output (`personalize=true`) | Latency (Base / Pers) | Verdict |
| --- | --- | --- | --- | --- | --- | --- |
| **B1** | `"вечірня поїздка під драйвову музику"` | `genres=["rock","alternative"]`, `artists=["Linkin Park","Skillet"]` | `night_drive` (`0.552`), top seed: `Nightcall` | `rock_drive` (`0.707`), top seed: `Персональний мікс: Linkin Park` (mood shifted + delta shown) | `1 ms / 1 ms` | **PASS** |
| **B2** | `"спокійний вечірній настрій"` | `genres=["lofi","ambient"]`, `artists=["Øneheart","Ludovico Einaudi"]` | `party_upbeat` (`0.436`), top seed: `Levitating` | `calm_focus` (`0.471`), top seed: `Персональний мікс: Øneheart` (mood shifted + delta shown) | `1 ms / 1 ms` | **PASS** |
| **B3** | `"літня дорога і гарний настрій"` | `genres=["pop","dance"]`, `artists=["Dua Lipa","Daft Punk"]` | `night_drive` (`0.347`), top seed: `Nightcall` | `party_upbeat` (`0.660`), top seed: `Персональний мікс: Dua Lipa` (mood shifted + delta shown) | `1 ms / 1 ms` | **PASS** |
| **B4** | `"ранкове тренування енергія"` | `genres=["hip-hop","electronic"]`, `artists=["Eminem","The Weeknd"]` | `energetic_workout` (`0.728`), top seed: `Blinding Lights` | `energetic_workout` (`0.980`), top seed: `Персональний мікс: Eminem` (boosted + custom mix) | `1 ms / 1 ms` | **PASS** |
| **B5** | `"осінній вечір і тиша"` | `genres=["indie","acoustic"]`, `artists=["Океан Ельзи","Radiohead"]` | `night_drive` (`0.352`), top seed: `Nightcall` | `melancholic_rain` (`0.704`), top seed: `Персональний мікс: Океан Ельзи` (mood shifted + delta shown) | `1 ms / 1 ms` | **PASS** |

---

## 4. Lab 7 Functional Test Matrix (10 Required Checks)

| # | Check Scenario | Steps to Reproduce | Expected & Verified Behavior | Status |
| --- | --- | --- | --- | --- |
| **1** | **Main Happy Path** | Open **AI DJ**, enter `"вечірня пробіжка спорт і енергія"`, tap **Підібрати вайб**, tap top seed `Blinding Lights` (or live vibe playlist card), open **AI History** | Returns `Енергійний драйв` + live YouTube Music vibe playlists (`playlist_queries`), plays audio via pre-warmed YouTube IFrame Deck A (`search_music` + `play_track_radio`), saves `"готово"` row to SQLite `ai_history`, persists after full restart. | **PASS** |
| **2** | **Empty / Invalid Input** | Leave prompt blank or enter `" "` and tap **Підібрати вайб** | Client validates cleanly and backend returns `422 VALIDATION_ERROR`; user sees friendly Ukrainian message; nothing saved to SQLite. | **PASS** |
| **3** | **Offline / No Network (+ Offline Queue)** | Stop FastAPI or disable Wi-Fi -> submit prompt -> tap **Зберегти в чергу («очікує»)** -> restore backend -> open **AI History** -> tap item -> **Надіслати зараз** | Shows clean network error without crash; saves `"очікує"` record in SQLite; persists across restart; manual send updates row to `"готово"`. | **PASS** |
| **4** | **Service / Provider Failure** | Expand **Налаштувати**, enable **Симулювати помилку провайдера (Lab 7)** (`X-Simulate-Failure: true`), submit | Backend returns clean HTTP `503 PROVIDER_UNAVAILABLE` (zero stack trace); UI displays red error card with **Повторити** and **Зберегти в чергу**; error never saved as `"готово"`. | **PASS** |
| **5** | **Rapid Double-Tap on Submit** | Tap **Підібрати вайб** 3× rapidly (or tap **Надіслати зараз** twice in History Detail) | Submit button locks immediately (`disabled = true`, `uiState.phase === "loading"`) and `sendingIds.has(entry.id)` guards queued sends — strictly 1 request sent; **Скасувати запит** aborts via `AbortController`. | **PASS** |
| **6** | **Background & Resume** | Press Android Home button while on AI DJ / playing track, then resume app | Native `MediaPlayer` keeps state cleanly; `MainActivity` `onPause`/`onResume` pauses/resumes TV overlays; UI & SQLite history remain intact with zero crash. | **PASS** |
| **7** | **Permission / Optional Feature Denial** | App does **not** require camera, microphone, or location permissions (`AndroidManifest.xml` requests only `INTERNET`, `ACCESS_NETWORK_STATE`, `WAKE_LOCK`, and optional `REQUEST_INSTALL_PACKAGES` for in-app OTA). If optional `REQUEST_INSTALL_PACKAGES` is denied or user cancels Google Sign-In (`Cancel`), app continues working normally. | App explains cleanly (*"Enable Install Unknown Apps..."*) or stays in guest/local mode with AI DJ, Search, Playback, and SQLite History 100% functional. | **PASS** |
| **8** | **Unusable / Low-Confidence AI Result** | Enter `"xqzwvplkmnjhgf"` and submit | Backend returns `200` with `usable: false`, `confidence: 0.08`; UI shows amber **"Немає придатного результату"** card with rephrasing hint and does **not** save as `"готово"`. | **PASS** |
| **9** | **Retry After Error Without Restart** | Trigger error (Check 4 or stop server), turn off simulation / start server, tap **Повторити** without restarting app | Original prompt text is preserved; **Повторити** succeeds immediately, displays recommendations, and saves `"готово"` to SQLite. | **PASS** |
| **10** | **APK Install & Launch via README** | Run `adb install -r dist/mobile/YouTube-Music_1.0.7_android-mobile-universal.apk` on phone/emulator and follow root `README.md` | Signed APK installs cleanly (`apksigner verify` PASS), auto-detects Portrait Phone mode (`body.platform-mobile`), connects to FastAPI at `10.0.2.2:8000` / LAN IP. | **PASS** |
