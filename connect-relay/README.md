# YouTube Music Connect — Free E2E-Encrypted Cloud Relay

A zero-dependency Cloudflare Worker + SQLite-backed Durable Object WebSocket relay that lets your signed-in **Windows, Linux, and Android TV** devices discover and control each other across different routers, Double NAT, 4G, or different houses.

- **100% Free Cloudflare Workers Plan compatible** (`new_sqlite_classes` + WebSocket Hibernation API with zero `setInterval`/`setTimeout` wakeups).
- **End-to-End Encrypted (AES-256-GCM)**: The relay only forwards opaque base64 ciphertext (`enc`) keyed from your signed-in Google account ID. Track names, artists, queues, and device names are never readable by the relay.

## 3-Step Deploy Guide

1. **Log in to Cloudflare Wrangler:**
   ```bash
   npx wrangler login
   ```
2. **Deploy the Worker from this folder:**
   ```bash
   cd connect-relay
   npx wrangler deploy
   ```
   Wrangler will print your live relay URL, e.g.:
   `https://ytm-connect-relay.<your-subdomain>.workers.dev`
   You can verify it anytime by opening `https://ytm-connect-relay.<your-subdomain>.workers.dev/health` (returns `{"ok":true,"version":1}`).
3. **Paste the URL into YouTube Music Desktop / Android TV:**
   - Open **Settings → Cross-Device Connect** on PC and paste your `https://...workers.dev` URL, then click **Save**.
   - On **Android TV**, either paste it in Settings or open the **Phone Wi-Fi Remote** (`http://<tv-ip>:8765`) from your phone/laptop and save it there in one tap.
