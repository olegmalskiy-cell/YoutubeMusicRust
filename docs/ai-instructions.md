# Coding-Agent Engineering Rules (`docs/ai-instructions.md`)

These concrete rules govern any AI coding assistant working in this repository (Mobile App Development Lab 3–7 standard):

1. **Architecture & Boundaries:**
   - Keep UI presentation (`ui/mobile.js`, `ui/ai-lab.js`), repository/use-case logic (`RemoteFastApiAiRepository`, `MockLocalAiRepository`, `SqliteAiHistoryRepository`, `AiMusicUseCases`), Rust SQLite/audio core (`src-tauri/src/`), and FastAPI backend layers (`backend/app/{core,domain,schemas,services,infrastructure,api}`) strictly separated.
   - Never instantiate concrete AI providers inside FastAPI route handlers (`routes/ai.py`) — always resolve through `app/api/dependencies.py` (`Depends()`).
   - Never execute raw SQL or embed hardcoded backend URLs inside UI button callbacks.

2. **Platform Isolation (Zero Regressions):**
   - Strictly scope smartphone touch CSS to `body.platform-mobile` (`ui/mobile.css`) and Android TV Leanback CSS to `body.platform-tv` (`ui/tv.css`).
   - Do not modify Windows/Linux desktop layout, audio DSP, or Connect behavior when changing mobile/TV code.
   - Keep `ui/tv-nav.js` exiting immediately when `!isAndroidTv` and `ui/mobile.js` exiting immediately when `!isMobile`.

3. **Security & Secret Hygiene:**
   - Never commit API keys, Google cookies, signing keystores (`.jks` / `.properties`), or `.env` files to Git.
   - Read optional backend secrets strictly from environment variables (`backend/app/core/config.py`) and redact secret keys in structured logs (`backend/app/core/logging.py`).

4. **Error Handling & Honesty:**
   - Backend must return sanitized JSON (`ErrorResponseSchema`: `{ ok: false, error, code, request_id }`) on all `4xx`/`5xx` responses — never leak raw Python tracebacks.
   - Never present AI `confidence` as a 100% guarantee; always surface honest low-confidence / `usable: false` states cleanly.

5. **SQLite History Integrity (Lab 4):**
   - Never save failed requests or `usable: false` outputs with status `"готово"` (enforced in both `ui/ai-lab.js` and Rust `validate_ready_ai_result`).
   - Always require explicit user confirmation before deleting a history record or clearing all history.

6. **UI State & Concurrency Rules:**
   - Disable Submit buttons while a request is in flight (`phase === "loading"`) and guard queued-entry sends (`sendingIds`) to prevent duplicate submissions on double-tap.
   - Support request cancellation via `AbortController` and preserve user input on error so retry works without restarting the app.

7. **Truthful Documentation:**
   - Document only endpoints, schemas, commands, and test numbers that actually exist and have been executed in this repository. Never invent unverified metrics or placeholder APIs.

8. **Mandatory Verification Before Completion:**
   - After Python edits: run `pytest -v` inside `backend/`.
   - After Rust edits: run `cargo clippy --manifest-path src-tauri/Cargo.toml --all-targets -- -D warnings` and `cargo test --manifest-path src-tauri/Cargo.toml`.
   - After JS edits: run `node --check` on every modified JS file.

9. **Safe Git Operations:**
   - Never push to GitHub or overwrite release signing files unless explicitly instructed by the user.
