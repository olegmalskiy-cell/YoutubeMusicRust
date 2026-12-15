from __future__ import annotations


class DomainError(Exception):
    """Base error for domain and AI provider failures."""

    code: str = "DOMAIN_ERROR"
    http_status: int = 400

    def __init__(self, message: str, *, code: str | None = None, http_status: int | None = None) -> None:
        super().__init__(message)
        self.message = message
        if code is not None:
            self.code = code
        if http_status is not None:
            self.http_status = http_status


class ValidationDomainError(DomainError):
    code = "VALIDATION_ERROR"
    http_status = 422


class ProviderUnavailableError(DomainError):
    code = "PROVIDER_UNAVAILABLE"
    http_status = 503


class ProviderTimeoutError(DomainError):
    code = "PROVIDER_TIMEOUT"
    http_status = 504


class UnusableResultError(DomainError):
    code = "UNUSABLE_RESULT"
    http_status = 422
