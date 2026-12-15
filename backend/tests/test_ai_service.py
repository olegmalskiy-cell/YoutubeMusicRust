from __future__ import annotations

import asyncio
import logging

import pytest
from fastapi.testclient import TestClient

from app.api.dependencies import get_ai_provider
from app.core.config import AppSettings
from app.domain.errors import ProviderTimeoutError
from app.domain.models import MoodRequest
from app.infrastructure.providers.fallback_provider import FallbackAiMusicProvider
from app.infrastructure.providers.mock_provider import MockAiMusicProvider
from app.infrastructure.providers.real_provider import RealAiMusicProvider
from app.main import create_app
from app.services.ai_music_service import AiMusicService


@pytest.fixture()
def client() -> TestClient:
    app = create_app()
    return TestClient(app)


def test_health_endpoint_returns_service_metadata_and_request_id(client: TestClient) -> None:
    resp = client.get("/health", headers={"X-Request-Id": "req-health-01"})
    assert resp.status_code == 200
    data = resp.json()
    assert data["ok"] is True
    assert data["model_version"] == "ytm-vibe-clf-v2.0"
    assert data["request_id"] == "req-health-01"
    assert resp.headers.get("X-Request-Id") == "req-health-01"


def test_recommend_typical_ukrainian_workout_prompt(client: TestClient) -> None:
    resp = client.post(
        "/api/v1/ai/recommend",
        json={"prompt": "вечірня пробіжка спорт і енергія"},
    )
    assert resp.status_code == 200
    data = resp.json()
    assert data["usable"] is True
    assert data["mood"] == "energetic_workout"
    assert data["target_bpm"] >= 120
    assert 0.28 <= data["confidence"] <= 1.0
    assert len(data["recommended_seeds"]) >= 3
    assert len(data["playlist_queries"]) >= 2
    assert data["request_id"]
    assert data["latency_ms"] >= 1


def test_recommend_calm_focus_coding_prompt(client: TestClient) -> None:
    resp = client.post(
        "/api/v1/ai/recommend",
        json={"prompt": "спокійний фокус для кодингу і навчання"},
    )
    assert resp.status_code == 200
    data = resp.json()
    assert data["usable"] is True
    assert data["mood"] == "calm_focus"
    assert data["energy"] <= 0.45
    assert data["target_bpm"] <= 95


def test_lab6_personalized_vs_baseline_comparison(client: TestClient) -> None:
    prompt = "вечірня поїздка під драйвову музику"
    base_resp = client.post(
        "/api/v1/ai/recommend",
        json={"prompt": prompt, "personalize": False},
    )
    pers_resp = client.post(
        "/api/v1/ai/recommend",
        json={
            "prompt": prompt,
            "personalize": True,
            "user_top_genres": ["rock", "alternative"],
            "recent_artists": ["Linkin Park", "Skillet"],
        },
    )
    assert base_resp.status_code == 200
    assert pers_resp.status_code == 200
    base = base_resp.json()
    pers = pers_resp.json()
    assert base["personalization_applied"] is False
    assert pers["personalization_applied"] is True
    assert pers["personalization_delta"] is not None
    # Personalized top seed should incorporate the user's recent artist!
    assert "Linkin Park" in pers["recommended_seeds"][0]["artist"]
    assert pers["recommended_seeds"] != base["recommended_seeds"]
    assert any("Linkin Park" in q for q in pers["playlist_queries"])


def test_analyze_track_with_lyrics_returns_vibe_and_tags(client: TestClient) -> None:
    resp = client.post(
        "/api/v1/ai/analyze-track",
        json={
            "title": "Обійми",
            "artist": "Океан Ельзи",
            "lyrics_excerpt": "Коли настане день, закінчиться війна, дощ і тиша, меланхолія та надія",
        },
    )
    assert resp.status_code == 200
    data = resp.json()
    assert data["usable"] is True
    assert data["mood"] == "melancholic_rain"
    assert len(data["tags"]) >= 2
    assert data["best_listening_context"]
    assert data["confidence"] >= 0.28


def test_empty_or_whitespace_prompt_rejected_with_clean_422(client: TestClient) -> None:
    resp = client.post("/api/v1/ai/recommend", json={"prompt": "   "})
    assert resp.status_code == 422
    data = resp.json()
    assert data["ok"] is False
    assert data["code"] == "VALIDATION_ERROR"
    assert data["request_id"]
    assert "Traceback" not in data["error"]


def test_gibberish_input_returns_honest_unusable_result(client: TestClient) -> None:
    resp = client.post("/api/v1/ai/recommend", json={"prompt": "xqzwvplkmnjhgf"})
    assert resp.status_code == 200
    data = resp.json()
    assert data["usable"] is False
    assert data["mood"] == "unknown"
    assert data["confidence"] < 0.28
    assert data["recommended_seeds"] == []
    assert data["playlist_queries"] == []
    assert data["explanation"]


def test_controlled_provider_failure_returns_clean_503_without_stack_trace(client: TestClient) -> None:
    resp = client.post(
        "/api/v1/ai/recommend",
        json={"prompt": "спокійний вечір"},
        headers={"X-Simulate-Failure": "true"},
    )
    assert resp.status_code == 503
    data = resp.json()
    assert data["ok"] is False
    assert data["code"] == "PROVIDER_UNAVAILABLE"
    assert data["request_id"]
    assert "Traceback" not in data["error"]


def test_controlled_timeout_returns_clean_504(client: TestClient) -> None:
    resp = client.post(
        "/api/v1/ai/recommend",
        json={"prompt": "нічна поїздка"},
        headers={"X-Simulate-Timeout": "true"},
    )
    assert resp.status_code == 504
    data = resp.json()
    assert data["ok"] is False
    assert data["code"] == "PROVIDER_TIMEOUT"
    assert data["request_id"]


def test_fallback_provider_recovers_when_primary_fails_and_marks_fallback_used(client: TestClient) -> None:
    resp = client.post(
        "/api/v1/ai/recommend",
        json={"prompt": "драйвовий рок у дорогу"},
        headers={"X-Simulate-Failure": "true", "X-Use-Fallback": "true", "X-Request-Id": "req-fb-77"},
    )
    assert resp.status_code == 200
    data = resp.json()
    assert data["usable"] is True
    assert data["fallback_used"] is True
    assert "(fallback)" in data["provider_used"]
    assert data["request_id"] == "req-fb-77"


def test_dependency_override_with_mock_provider_in_fastapi() -> None:
    app = create_app()
    app.dependency_overrides[get_ai_provider] = lambda: MockAiMusicProvider()
    tc = TestClient(app)
    resp = tc.post("/api/v1/ai/recommend", json={"prompt": "будь-який тест"})
    assert resp.status_code == 200
    data = resp.json()
    assert data["provider_used"] == "mock:deterministic-v1"
    assert data["usable"] is True


def test_service_timeout_raises_domain_timeout_error_and_fallback_handles_slow_primary() -> None:
    settings = AppSettings(timeout_secs=0.05)
    logger = logging.getLogger("test_ai_timeout")
    slow_provider = MockAiMusicProvider(artificial_delay_secs=0.25)
    svc = AiMusicService(provider=slow_provider, settings=settings, logger=logger)

    with pytest.raises(ProviderTimeoutError):
        asyncio.run(svc.recommend_mood(MoodRequest(prompt="нічна дорога", request_id="t-1")))

    fb = FallbackAiMusicProvider(
        primary=slow_provider,
        fallback=RealAiMusicProvider(AppSettings()),
        timeout_secs=0.05,
        logger=logger,
    )
    fb_res = asyncio.run(fb.recommend(MoodRequest(prompt="нічна дорога авто", request_id="t-2")))
    assert fb_res.usable is True
    assert fb_res.fallback_used is True
    assert fb_res.request_id == "t-2"
