from __future__ import annotations

import os
from dataclasses import dataclass
from functools import lru_cache


@dataclass(frozen=True)
class AppSettings:
    """Centralized runtime settings loaded strictly from environment variables."""

    app_name: str = "YTM AI Mood DJ Backend"
    app_version: str = "1.0.7"
    provider_mode: str = "real"  # "real" | "mock"
    timeout_secs: float = 8.0
    model_version: str = "ytm-vibe-clf-v2.0"
    confidence_threshold: float = 0.28
    enable_fallback: bool = True
    api_key: str = ""
    api_base_url: str = ""

    @property
    def has_external_api_key(self) -> bool:
        return bool(self.api_key.strip())


def _parse_float(raw: str | None, default: float, lo: float, hi: float) -> float:
    if raw is None or not raw.strip():
        return default
    try:
        val = float(raw.strip())
        return max(lo, min(hi, val))
    except ValueError:
        return default


def _parse_bool(raw: str | None, default: bool) -> bool:
    if raw is None or not raw.strip():
        return default
    return raw.strip().lower() in {"1", "true", "yes", "on"}


@lru_cache(maxsize=1)
def get_settings() -> AppSettings:
    mode = (os.getenv("AI_PROVIDER_MODE") or "real").strip().lower()
    if mode not in {"real", "mock"}:
        mode = "real"
    return AppSettings(
        provider_mode=mode,
        timeout_secs=_parse_float(os.getenv("AI_TIMEOUT_SECS"), 8.0, 0.5, 60.0),
        model_version=(os.getenv("AI_MODEL_VERSION") or "ytm-vibe-clf-v2.0").strip(),
        confidence_threshold=_parse_float(os.getenv("AI_CONFIDENCE_THRESHOLD"), 0.28, 0.05, 0.9),
        enable_fallback=_parse_bool(os.getenv("AI_ENABLE_FALLBACK"), True),
        api_key=(os.getenv("AI_API_KEY") or "").strip(),
        api_base_url=(os.getenv("AI_API_BASE_URL") or "").strip(),
    )
