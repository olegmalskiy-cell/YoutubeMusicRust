# Known Limitations & Future Improvements

## Technical Limitations (Honest Assessment)
1. **Fixed 6-Mood Lexicon in Offline Classifier (`ytm-vibe-clf-v2.0`):**
   - The zero-key local TF-IDF + cosine model accurately covers 6 major listening archetypes across Ukrainian, English, and Russian, but cannot deeply reason about niche cultural references (e.g., *"soundtrack like 1990s Polish sci-fi movies"*) unless an external LLM key (`AI_API_KEY`) is configured.
2. **Text-Only Track Analysis on Backend:**
   - `POST /api/v1/ai/analyze-track` infers mood/BPM/valence from track title, artist, and lyrics excerpt. If a song has no lyrics and an obscure title/artist, the analyzer transparently falls back to a low-to-moderate confidence (`~33%`) metadata baseline and prompts the user to add lyrics.
3. **Local LAN / Emulator Connectivity for FastAPI Backend:**
   - By default, the FastAPI backend runs locally on the student's laptop (`uvicorn --host 0.0.0.0 --port 8000`). A physical phone must be on the same Wi-Fi network (and Windows Firewall must allow inbound TCP port `8000`) to reach `http://<LAPTOP_IP>:8000`. The Android Emulator reaches it out-of-the-box at `http://10.0.2.2:8000`.
4. **Universal APK Size (~41.88 MB):**
   - Packaging `arm64-v8a`, `armeabi-v7a`, and `x86_64` native Rust shared libraries into one universal APK maximizes compatibility across modern phones, BlueStacks/Android Studio emulators, and 32-bit Android TVs at the cost of a larger APK compared to the 11.21 MB slim `armv7`-only TV build.
5. **Manual Offline Queue Dispatch:**
   - Queued `"очікує"` items in SQLite are sent manually by the user (**"Надіслати зараз"**) rather than via a background Android `WorkManager` job, keeping execution explicit, predictable, and easy to verify during Lab 4/7 demonstration.

## Architectural Compromises
- **Hybrid Tauri v2 + WebView UI (`ui/mobile.js`, `ui/ai-lab.js`) vs Native Jetpack Compose:** Reusing the existing Rust SQLite/YouTube Music/Audio core via Tauri v2 allowed shipping a single dual-mode Phone + TV APK with zero duplicate backend logic, while keeping native Android Kotlin bridges (`MainActivity.kt`) specifically for performance-critical tasks (`RangeHttpMediaDataSource` audio playback, `TvSnowView` `SurfaceView`, safe-area insets, and Google OAuth).
- **Cleartext HTTP Enabled (`android:usesCleartextTraffic="true"`):** Required so the mobile app can connect to a local development FastAPI server (`http://10.0.2.2:8000` or `http://192.168.x.x:8000`) and local LAN Connect peers without self-signed TLS certificate friction. Production cloud deployments should enforce HTTPS.

## Planned Next Steps
1. Optional cloud deployment of `backend/` over HTTPS (e.g., Render / Railway / Fly.io) with rate limiting and API authentication.
2. Expand `RealAiMusicProvider` with an optional async OpenAI/Gemini adapter activated only when `AI_API_KEY` is present in the server environment, keeping TF-IDF `ytm-vibe-clf-v2.0` as the automatic zero-cost fallback.
3. Add automatic background sync toggle for `"очікує"` queue items when network connectivity transitions from offline to online.
4. Add swipe-down gesture on the Full-Screen Touch Now Playing Sheet and playlist export directly from AI DJ recommended seeds.
