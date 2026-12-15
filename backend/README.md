# YTM AI Mood DJ & Track Analyzer Backend (FastAPI)

Clean-architecture FastAPI backend serving the mobile & desktop **AI Mood DJ** and **Track / Lyrics Analyzer** features (Mobile App Dev Labs 2, 5, 6, 7).

## Architecture
- `app/core/` — centralized env-var config (`config.py`) and structured JSON logging (`logging.py`, redacting secrets).
- `app/domain/` — pure domain models (`models.py`), domain errors (`errors.py`), and `AiMusicProvider` protocol (`interfaces.py`).
- `app/infrastructure/providers/` — `RealAiMusicProvider` (local offline multilingual TF-IDF + cosine classifier `ytm-vibe-clf-v2.0`, zero paid API keys needed), `MockAiMusicProvider` (deterministic + failure/timeout injection), and `FallbackAiMusicProvider` (timeout + controlled fallback with `fallback_used=True`).
- `app/services/` — `AiMusicService` separating input preprocessing, provider execution, and post-processing.
- `app/api/` — FastAPI `Depends()` composition root (`dependencies.py`), centralized error mapping (`error_handlers.py`), and versioned routes (`GET /health`, `POST /api/v1/ai/recommend`, `POST /api/v1/ai/analyze-track`).

## Quick Start
```bash
cd backend
pip install -r requirements.txt
uvicorn app.main:app --host 0.0.0.0 --port 8000 --reload
```

- Android Emulator reaches host backend via `http://10.0.2.2:8000` (pre-configured default!).
- Physical phone on the same Wi-Fi reaches host backend via `http://<YOUR_PC_LAN_IP>:8000`.

## Automated Tests
```bash
cd backend
pytest -v
```
