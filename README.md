# YouTube Music — Cross-Platform Rust + Tauri v2 Player & AI Mood DJ (Desktop · Android Phone · Android TV)

A standalone native **YouTube Music** player written in **Rust + Tauri v2** featuring:
- **Dual-Mode Universal Android APK** — automatically serves a **Portrait Touch Smartphone UI** (`body.platform-mobile`) on Android phones/emulators and a **Landscape Leanback D-Pad UI** (`body.platform-tv`) on Android TVs from the exact same signed APK (`arm64-v8a`, `armeabi-v7a`, `x86_64`).
- **AI Mood DJ & Track Analyzer (Mobile App Dev Labs 1–7)** — clean-architecture **FastAPI** backend (`backend/`) with local offline multilingual TF-IDF + cosine classifier (`ytm-vibe-clf-v2.0`), Lab 6 taste personalization, Real/Mock/Fallback DI providers, persistent local **SQLite** `ai_history` + offline queue (`"очікує"`), and 1-tap playback of recommended seeds directly in YouTube Music.
- **Native Desktop Player (Windows / Linux)** — zero persistent YouTube web tab, OS Credential Vault Google Sign-In, Dual-Deck Automix / Crossfade transitions, synced lyrics, Connect device handoff, and frameless Mini-Player.

> **Security note:** Zero API keys, cookies, or signing keystores are stored in Git or bundled in the APK. See [`backend/.env.example`](backend/.env.example) for optional server environment variables.

---

## Knowledge Base (`docs/`)

- [Project Overview](docs/project-overview.md) — problem statement, target user, core scenario, Lab 2 -> Lab 7 evolution
- [Requirements & Storage Rules](docs/requirements.md) — functional/non-functional requirements, Lab 4 SQLite rules, acceptance criteria
- [Architecture & Lab 5 Refactoring](docs/architecture.md) — Mermaid system diagram, DI boundaries (Variant A + B), fallback extension
- [API Contract](docs/api-contract.md) — `GET /health`, `POST /api/v1/ai/recommend`, `POST /api/v1/ai/analyze-track`, error codes
- [AI Component (`ytm-vibe-clf-v2.0`)](docs/ai-component.md) — TF-IDF + cosine algorithm, confidence interpretation, unusable-input handling
- [Testing & Verification](docs/testing.md) — `pytest` / `cargo test` commands, 10+5 live-measured AI evaluations, 10-check Lab 7 matrix
- [Known Limitations](docs/known-limitations.md) — honest technical limits, compromises, next steps
- [Architecture Decisions (ADRs)](docs/decisions.md) — key engineering decisions
- [AI Agent Instructions](docs/ai-instructions.md) — repository engineering guardrails
- [Lab 7 Defense Guide (UA)](docs/lab7-defense-guide.md) — 7–10 minute live defense script & Q&A

---

## Prerequisites

- **Python 3.10+** (tested on Python 3.13) — for the FastAPI AI backend (`backend/`)
- **Android SDK / `adb`** — for installing the APK onto an Android smartphone or emulator
- **Rust + Cargo + Node.js** (only needed if rebuilding the desktop binary or Android APK from source)

---

## Step 1: Start the FastAPI AI Backend (`backend/`)

```powershell
cd backend
python -m venv .venv
.\.venv\Scripts\pip.exe install -r requirements.txt
.\.venv\Scripts\uvicorn.exe app.main:app --host 0.0.0.0 --port 8000 --reload
```

Verify the server is live in a browser or terminal:
- Health check: `http://127.0.0.1:8000/health`
- Interactive Swagger docs: `http://127.0.0.1:8000/docs`

Optional configuration: copy `backend/.env.example` to `backend/.env` if you want to override `AI_PROVIDER_MODE`, `AI_TIMEOUT_SECS`, or `AI_CONFIDENCE_THRESHOLD`. Leave `AI_API_KEY` empty to run 100% locally with zero paid API keys.

---

## Step 2: Install & Launch the Dual-Mode Android APK

The signed universal APK supports 64-bit phones (`arm64-v8a`), 32-bit Android TVs (`armeabi-v7a`), and x86_64 emulators (`x86_64`):

```powershell
# Verify connected phone / emulator
adb devices

# Install (or update cleanly) the signed dual-mode universal APK
adb install -r "dist\mobile\YouTube-Music_1.0.7_android-mobile-universal.apk"
```

### Connecting the App to the FastAPI Backend
1. Open **YouTube Music** on the phone/emulator -> tap the **AI DJ** tab in the bottom navigation bar -> tap **Налаштувати** on the **Підключення AI** card.
2. Choose your connection URL:
   - **Android Studio Emulator:** keep the pre-filled default `http://10.0.2.2:8000`.
   - **Physical Android Phone (same Wi-Fi as your laptop):**
     1. Run `ipconfig` on your Windows laptop and find your Wi-Fi **IPv4 Address** (e.g., `192.168.1.104`).
     2. Enter `http://192.168.1.104:8000` in the **URL бекенда (FastAPI)** input.
     3. Make sure Windows Firewall allows inbound TCP port `8000` on your private Wi-Fi network.
3. Tap **Health** -> you should see a green badge **`OK (ytm-vibe-clf-v2.0)`**.
4. *(Offline Demo without server)* Switch the source toggle to **Mock (Offline Demo)** to verify full UI + SQLite history with zero network dependency.

### Quick Verification Checklist (After Launch)
1. **Home / Search / Library:** Browse shelves, search a song, tap to play -> Floating Mini-Player appears above the 5-tab bottom bar; tapping it opens the Full-Screen Touch Now Playing Sheet (with Lyrics, Up Next, and **AI Analyze**).
2. **AI DJ Happy Path:** Enter `"вечірня пробіжка спорт і енергія"`, tap **Підібрати вайб**, tap any recommended track seed to play it immediately.
3. **Lab 6 Personalization & Track Analyzer:** Toggle **Врахувати мої вподобання (Lab 6)** to compare baseline vs personalized output; switch to **Аналіз треку / тексту** and tap **Поточний трек**.
4. **Lab 4 Persistent SQLite History & Offline Queue:** Open **AI History** -> verify records persist after force-closing & reopening the app. Enable **Симулювати помилку провайдера (Lab 7)** -> submit -> tap **Зберегти в чергу («очікує»)** -> disable simulation -> open the item in **AI History** -> tap **Надіслати зараз**.

---

## Automated Tests & Source Builds

```powershell
# 1. FastAPI backend pytest suite (12 automated tests, zero network)
cd backend
.\.venv\Scripts\pytest.exe -v

# 2. Rust clippy + unit tests (107 tests, including SQLite ai_history persistence)
cargo clippy --manifest-path src-tauri/Cargo.toml --all-targets -- -D warnings
cargo test --manifest-path src-tauri/Cargo.toml

# 3. JavaScript syntax verification
foreach ($f in @('ui/tv-nav.js','ui/winter.js','ui/aurora.js','ui/player.js','ui/app.js','ui/ai-lab.js','ui/mobile.js')) { node --check $f }

# 4. Build Desktop Windows release binary
cargo build --manifest-path src-tauri/Cargo.toml --release
```

## Desktop Keyboard Shortcuts

| Shortcut | Action |
| --- | --- |
| `MediaPlayPause` / `Ctrl+Alt+Space` | Global Play / Pause |
| `MediaTrackNext` / `Ctrl+Alt+Right` | Global Next Track |
| `MediaTrackPrevious` / `Ctrl+Alt+Left` | Global Previous Track |
| `Ctrl+Alt+M` | Toggle Dedicated Mini-Player |
| `Ctrl+K` or `/` | Focus Search |
| `Space` | Play / Pause (in-app) |
| `Left` / `Right` | Seek -5s / +5s |
| `L` / `Q` / `F` | Lyrics / Up Next Queue / Cinema Mode |
| `Esc` | Close active menu / popover / Now Playing |
