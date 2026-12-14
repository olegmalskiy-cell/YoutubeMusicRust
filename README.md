# YouTube Music Desktop — Standalone Native Rust + Tauri v2 Player

A true **standalone native desktop music player** for **YouTube Music** written in **Rust + Tauri v2** — **zero persistent YouTube Music web tab**, **zero Electron**, **zero Google Cloud API keys**, and **zero mock data**.

## Architecture & Key Features

- **Zero Persistent YouTube Web Tab in RAM:** Does NOT wrap or keep `https://music.youtube.com` loaded in a browser tab. All catalog queries, library sync, lyrics, ambient color extraction, and audio decoding run natively in Rust (~31 MB Rust core active memory; instant cold start from local SQLite WAL cache).
- **Real Google Sign-In Without API Keys:** Clicking **Sign in with Google** opens an async, non-modal, standard closable Google Sign-In window ONLY for authentication. Once signed in, session cookies are stored securely in the native OS Credential Vault (`keyring` — Windows Credential Manager), and the temporary login window closes cleanly off-callback so it consumes **0 MB RAM** afterward.
- **Full Real YouTube Music Catalog (Rust Backend):** Powered by `rustypipe` + authenticated YouTube Music InnerTube (`SAPISIDHASH`) — Home, Quick Picks, Trending, Explore, Moods & Genres, New Releases, Live Search & Suggestions, Library, Liked Songs, User Playlists, Albums, Artists, History, Up Next / Radio Autoplay, Like/Unlike sync, and Synced Lyrics (LRCLIB + official YouTube Music lyrics).
- **First-Click Stream Reliability & Monotonic Request IDs:** IPv4-pinned HTTP/1.1 single-stream delivery with automatic expiry validation and 3-strategy transparent retry (`IOS 20.10.4` -> `rustypipe IOS` -> fresh edge retry). Monotonic `AtomicU64` request IDs + cancellation tokens guarantee displayed track metadata and active audio can never desync.
- **Native Dual-Deck Rust Audio Engine & Studio-Grade Transitions:** Built with `symphonia` (SIMD AAC/M4A/Vorbis/MP3/FLAC/WAV) + `cpal` WASAPI output + lock-free `rtrb` ring buffers:
  - Independent **Deck A** and **Deck B** with automatic 18s standby pre-buffering (0 ms gapless handoff).
  - **Classic Crossfade Mode:** Perceptual equal-power S-curve (`0.5 - 0.5*cos(pi*t)` into `cos/sin`), trailing dead-silence trim (`< -45 dBFS`), and soft-clip safety limiter.
  - **Automix / DJ Bass-Swap Blend Mode:** 3-phase musical DJ blend — trims leading silence (`< -40 dBFS`, up to 6s), brings in Deck B with `< 180 Hz` bass ducked `-12 dB` via stereo Low-Shelf biquad, smoothly swaps low-end from Deck A to Deck B while warming Deck A highs, then plays Deck B at 100% fidelity as Deck A melts smoothly to `-60 dB`.
  - **Test Transition (-12s):** Built directly into the Smooth Transitions popover to pre-buffer the next song and jump to 12 seconds before the end.
  - Decoupled transition settings (`1s – 12s`, default `5s`) persisted in SQLite with zero slider snap-back.
- **Authentic YouTube Music `#030303` Design + Pure-Code Winter Vibe:** Frameless dark desktop titlebar, virtualized track tables (60–120 FPS even at 10,000+ tracks), full-width clickable bottom player bar, mouse-wheel volume (`±5%`) with `%` tooltip pill, right-click track context menu, GPU-composited `transform`/`opacity` animations, procedural Canvas snow/bokeh Winter Vibe (zero emojis; automatically pauses at 0% CPU/GPU when hidden/disabled), Windows SMTC (`souvlaki`), fail-safe System Tray, Global Media Hotkeys, and optional Discord Rich Presence.
- **Dedicated Frameless Always-on-Top Mini-Player (`392×136` px):** Separate lightweight native window with atomic show-before-hide rollback, fail-safe main-window restoration on Expand / Close (`X`) / `Esc` / Tray click, mouse-wheel volume, loading indicator, and synced Winter frost styling.

## Keyboard Shortcuts

| Shortcut | Action |
| --- | --- |
| `MediaPlayPause` / `Ctrl+Alt+Space` | Global Play / Pause (works when minimized to tray) |
| `MediaTrackNext` / `Ctrl+Alt+Right` | Global Next Track |
| `MediaTrackPrevious` / `Ctrl+Alt+Left` | Global Previous Track |
| `MediaStop` | Global Stop / Pause |
| `Ctrl+Alt+M` | Toggle Dedicated Mini-Player |
| `Ctrl+K` or `/` | Focus Search |
| `Space` | Play / Pause (in-app) |
| `Left` / `Right` | Seek -5s / +5s |
| `Shift+Left` / `Shift+Right` | Previous / Next Track |
| `Up` / `Down` | Volume +5% / -5% |
| `M` | Mute / Unmute |
| `L` / `Q` | Toggle Now Playing (Lyrics / Up Next Queue) |
| `Esc` | Close active menu / popover / Now Playing (or exit Mini-Player) |

## Build, Test & Run

```powershell
# Strict Clippy + unit tests
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace

# Live end-to-end test against real YouTube Music + Symphonia AAC decode + Automix DSP
cargo test --test live_ytm_e2e -- --ignored --nocapture

# Build optimized release binary + portable ZIP + Windows MSIX
powershell -NoProfile -ExecutionPolicy Bypass -File .\packaging\windows\build-release.ps1

# Launch release desktop app
.\target\release\ytm-desktop.exe
```

## Key Source Files

- [src-tauri/src/lib.rs](file:///c:/All/Youtube%20Music%20Rust/src-tauri/src/lib.rs) — App bootstrap, Dual-Deck engine wiring, background keyring auth restore
- [src-tauri/src/ytm.rs](file:///c:/All/Youtube%20Music%20Rust/src-tauri/src/ytm.rs) — Async YouTube Music catalog, `SAPISIDHASH` InnerTube Home/Like, LRCLIB + YTM lyrics, 3-strategy stream resolver
- [src-tauri/src/auth.rs](file:///c:/All/Youtube%20Music%20Rust/src-tauri/src/auth.rs) — OS Credential Vault (`keyring`) + async non-modal closable Google Sign-In popup
- [src-tauri/src/cache.rs](file:///c:/All/Youtube%20Music%20Rust/src-tauri/src/cache.rs) — SQLite WAL metadata cache, session persistence, bounded LRU artwork & dominant ambient color cache
- [src-tauri/src/audio/dsp.rs](file:///c:/All/Youtube%20Music%20Rust/src-tauri/src/audio/dsp.rs) — Equal-power S-curve crossfade, 3-phase Automix Low-Shelf bass-swap EQ, RMS meter, micro-fade, soft limiter
- [src-tauri/src/audio/decoder.rs](file:///c:/All/Youtube%20Music%20Rust/src-tauri/src/audio/decoder.rs) — Fast ranged HTTP progressive source + Symphonia SIMD decoder + linear resampler
- [src-tauri/src/audio/mod.rs](file:///c:/All/Youtube%20Music%20Rust/src-tauri/src/audio/mod.rs) — Lock-free Dual-Deck mixer thread, monotonic request IDs, Test Transition (-12s), `cpal` output, radio expansion
- [src-tauri/src/windows.rs](file:///c:/All/Youtube%20Music%20Rust/src-tauri/src/windows.rs) — Frameless Main Window + Dedicated Always-on-Top Mini-Player with atomic show-before-hide & fail-safes
- [src-tauri/src/os.rs](file:///c:/All/Youtube%20Music%20Rust/src-tauri/src/os.rs) — Windows SMTC (`souvlaki`), fail-safe System Tray, async Global Hotkeys, Discord Rich Presence
- [ui/winter.js](file:///c:/All/Youtube%20Music%20Rust/ui/winter.js) — Pure-code procedural Canvas snow/bokeh engine (0% background CPU when hidden/off)
- [ui/index.html](file:///c:/All/Youtube%20Music%20Rust/ui/index.html), [ui/styles.css](file:///c:/All/Youtube%20Music%20Rust/ui/styles.css), [ui/app.js](file:///c:/All/Youtube%20Music%20Rust/ui/app.js) — Standalone authentic `#030303` YouTube Music UI
- [ui/mini.html](file:///c:/All/Youtube%20Music%20Rust/ui/mini.html), [ui/mini.css](file:///c:/All/Youtube%20Music%20Rust/ui/mini.css), [ui/mini.js](file:///c:/All/Youtube%20Music%20Rust/ui/mini.js) — Dedicated frameless Mini-Player UI
