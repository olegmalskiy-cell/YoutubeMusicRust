# API Contract — FastAPI AI Backend

Base URL defaults:
- **Android Emulator:** `http://10.0.2.2:8000`
- **Physical Android Phone (same Wi-Fi):** `http://<LAPTOP_LAN_IP>:8000`
- **Desktop local dev:** `http://127.0.0.1:8000`

Interactive OpenAPI docs when running locally: `GET /docs` (Swagger UI).

## Common Headers & Timeouts
| Header | Direction | Purpose |
| --- | --- | --- |
| `Content-Type: application/json` | Request | Required for all `POST` endpoints. |
| `X-Request-Id` | Request / Response | Optional client correlation ID (max 48 chars); generated automatically if omitted and echoed in response header & JSON body. |
| `X-Simulate-Failure: true` | Request (optional) | Controlled failure injection (Lab 7) -> triggers HTTP `503 PROVIDER_UNAVAILABLE` (or fallback if `X-Use-Fallback: true`). |
| `X-Simulate-Timeout: true` | Request (optional) | Controlled timeout injection -> triggers HTTP `504 PROVIDER_TIMEOUT`. |
| `X-Use-Fallback: true` | Request (optional) | Activates `FallbackAiMusicProvider` recovery during failure simulation (Lab 5 Variant B). |
| `X-Provider-Mode: real \| mock` | Request (optional) | Per-request provider override in DI root. |

- **Backend provider timeout:** `AI_TIMEOUT_SECS` env var (default `8.0` seconds).
- **Mobile client HTTP timeout:** `8.5` seconds (`AbortController` in `RemoteFastApiAiRepository`).

---

## 1. `GET /health`
Verifies backend availability and reports active provider/model configuration.

**Response `200 OK`:**
```json
{
  "ok": true,
  "service": "YTM AI Mood DJ Backend",
  "version": "1.0.7",
  "provider_mode": "real",
  "model_version": "ytm-vibe-clf-v2.0",
  "fallback_enabled": true,
  "request_id": "req-health-01"
}
```

---

## 2. `POST /api/v1/ai/recommend`
Classifies a mood/activity prompt (Ukrainian/English/Russian), estimates energy & target BPM, optionally applies Lab 6 user personalization, and returns playable YouTube Music seeds.

**Request Body (`MoodRecommendRequestSchema`, `extra="forbid"`):**
```json
{
  "prompt": "вечірня поїздка під драйвову музику",
  "personalize": true,
  "user_top_genres": ["rock", "alternative"],
  "recent_artists": ["Linkin Park", "Skillet"]
}
```
- `prompt`: string, `min_length=2`, `max_length=400` (whitespace-normalized; must have `>= 2` non-space chars).
- `personalize`: boolean (default `false`).
- `user_top_genres`: list of strings (max 12 items, each max 64 chars).
- `recent_artists`: list of strings (max 12 items, each max 64 chars).

**Response `200 OK` (Usable Result):**
```json
{
  "usable": true,
  "mood": "rock_drive",
  "mood_label_uk": "Рок-драйв / Альтернатива",
  "energy": 0.89,
  "target_bpm": 132,
  "confidence": 0.707,
  "confidence_note": "Оцінка схожості моделі 71% (TF-IDF cosine, ytm-vibe-clf-v2.0). Це орієнтовний прогноз, а не абсолютна гарантія.",
  "explanation": "За запитом «вечірня поїздка під драйвову музику» визначено категорію «Рок-драйв / Альтернатива» (цільовий темп ~132 BPM, енергія 89%). Рекомендовано для сценарію: довга поїздка, заряд рішучості, живий гітарний саунд.",
  "model_version": "ytm-vibe-clf-v2.0",
  "provider_used": "real:ytm-vibe-clf-v2.0",
  "recommended_seeds": [
    {
      "title": "Персональний мікс: Linkin Park",
      "artist": "Linkin Park",
      "search_query": "Linkin Park mix top songs",
      "reason": "Додано на основі ваших нещодавніх прослуховувань (Linkin Park)"
    }
  ],
  "personalization_applied": true,
  "personalization_delta": "Персоналізація змістила акцент із «Нічна поїздка / Синтвейв» на «Рок-драйв / Альтернатива» відповідно до ваших уподобань (rock, alternative, Linkin Park).",
  "fallback_used": false,
  "request_id": "a46f5e3770b4",
  "latency_ms": 1
}
```

**Response `200 OK` (Unusable / Low-Confidence Input, e.g. `"xqzwvplkmnjhgf"`):**
```json
{
  "usable": false,
  "mood": "unknown",
  "mood_label_uk": "Невизначений запит",
  "energy": 0.0,
  "target_bpm": 0,
  "confidence": 0.08,
  "confidence_note": "Низька схожість (8% < 28%): модель не впевнена у музичному контексті запиту — уточніть настрій або активність.",
  "explanation": "Запит схожий на випадковий набір символів або не містить музичного контексту...",
  "model_version": "ytm-vibe-clf-v2.0",
  "provider_used": "real:ytm-vibe-clf-v2.0",
  "recommended_seeds": [],
  "personalization_applied": false,
  "personalization_delta": null,
  "fallback_used": false,
  "request_id": "5be3301d2c3f",
  "latency_ms": 1
}
```

---

## 3. `POST /api/v1/ai/analyze-track`
Analyzes a track's title, artist, and optional lyrics excerpt (Lab 5 second endpoint + Lab 6 Variant B second AI feature).

**Request Body (`TrackAnalyzeRequestSchema`, `extra="forbid"`):**
```json
{
  "title": "Обійми",
  "artist": "Океан Ельзи",
  "lyrics_excerpt": "дощ і тиша, меланхолія, лірика та надія",
  "personalize": false,
  "user_top_genres": [],
  "recent_artists": []
}
```
- `title`: string, `min_length=1`, `max_length=180`.
- `artist`: string, `max_length=140`.
- `lyrics_excerpt`: string, `max_length=2400`.

**Response `200 OK`:**
```json
{
  "usable": true,
  "title": "Обійми",
  "artist": "Океан Ельзи",
  "mood": "melancholic_rain",
  "mood_label_uk": "Меланхолія / Дощовий вайб",
  "energy": 0.33,
  "estimated_bpm": 76,
  "valence": 0.26,
  "confidence": 0.878,
  "confidence_note": "Оцінка схожості моделі 88% (TF-IDF cosine, ytm-vibe-clf-v2.0). Це орієнтовний прогноз, а не абсолютна гарантія.",
  "summary": "Трек «Обійми» — Океан Ельзи має виражений настрій «Меланхолія / Дощовий вайб» (енергія 33%, емоційність 26%, ~76 BPM).",
  "best_listening_context": "Дощовий вечір, осіння прогулянка, рефлексія та емоційне перезавантаження",
  "tags": ["дощ", "меланхолія", "лірика", "інді"],
  "similar_seeds": [
    {
      "title": "Обійми",
      "artist": "Океан Ельзи",
      "search_query": "Океан Ельзи Обійми",
      "reason": "Глибока українська лірика та емоційна динаміка"
    }
  ],
  "model_version": "ytm-vibe-clf-v2.0",
  "provider_used": "real:ytm-vibe-clf-v2.0",
  "personalization_applied": false,
  "personalization_delta": null,
  "fallback_used": false,
  "request_id": "d14cbcdb9b67",
  "latency_ms": 1
}
```

---

## 4. Standardized Error Responses
All error responses follow `ErrorResponseSchema` and **never** expose stack traces:
```json
{
  "ok": false,
  "error": "AI-провайдер тимчасово недоступний (simulated failure).",
  "code": "PROVIDER_UNAVAILABLE",
  "request_id": "req-err-01"
}
```

| HTTP Status | `code` | Trigger |
| --- | --- | --- |
| `400` | `DOMAIN_ERROR` | Generic domain rule violation. |
| `422` | `VALIDATION_ERROR` | Empty/whitespace prompt, missing title, unknown extra JSON fields, or length overflow. |
| `503` | `PROVIDER_UNAVAILABLE` | Primary provider unavailable or `X-Simulate-Failure: true` without fallback. |
| `504` | `PROVIDER_TIMEOUT` | Provider exceeded `AI_TIMEOUT_SECS` or `X-Simulate-Timeout: true`. |
| `500` | `INTERNAL_SERVER_ERROR` | Unexpected server error (sanitized message only). |
