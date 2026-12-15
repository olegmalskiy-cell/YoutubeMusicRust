from __future__ import annotations

import logging
import uuid

from fastapi import FastAPI, Request
from fastapi.exceptions import RequestValidationError
from fastapi.responses import JSONResponse

from app.core.logging import configure_logging, log_event
from app.domain.errors import DomainError
from app.schemas.ai import ErrorResponseSchema


def _extract_request_id(request: Request) -> str:
    rid = getattr(request.state, "request_id", None)
    if isinstance(rid, str) and rid:
        return rid
    return request.headers.get("X-Request-Id") or str(uuid.uuid4())[:12]


def register_error_handlers(app: FastAPI) -> None:
    logger = configure_logging()

    @app.exception_handler(DomainError)
    async def handle_domain_error(request: Request, exc: DomainError) -> JSONResponse:
        rid = _extract_request_id(request)
        log_event(
            logger,
            logging.WARNING,
            "domain_error",
            request_id=rid,
            code=exc.code,
            status=exc.http_status,
            path=request.url.path,
        )
        body = ErrorResponseSchema(error=exc.message, code=exc.code, request_id=rid)
        return JSONResponse(status_code=exc.http_status, content=body.model_dump())

    @app.exception_handler(RequestValidationError)
    async def handle_validation_error(request: Request, exc: RequestValidationError) -> JSONResponse:
        rid = _extract_request_id(request)
        first = exc.errors()[0] if exc.errors() else None
        msg = "Некоректні вхідні дані запиту."
        if isinstance(first, dict) and first.get("msg"):
            msg = str(first["msg"]).replace("Value error, ", "")
        log_event(
            logger,
            logging.WARNING,
            "validation_error",
            request_id=rid,
            path=request.url.path,
            detail=msg,
        )
        body = ErrorResponseSchema(error=msg, code="VALIDATION_ERROR", request_id=rid)
        return JSONResponse(status_code=422, content=body.model_dump())

    @app.exception_handler(Exception)
    async def handle_unexpected_error(request: Request, exc: Exception) -> JSONResponse:
        rid = _extract_request_id(request)
        log_event(
            logger,
            logging.ERROR,
            "unexpected_server_error",
            request_id=rid,
            path=request.url.path,
            error_type=type(exc).__name__,
        )
        # Never leak raw Python tracebacks or secrets to clients!
        body = ErrorResponseSchema(
            error="Внутрішня помилка AI-сервісу. Спробуйте повторити запит пізніше.",
            code="INTERNAL_SERVER_ERROR",
            request_id=rid,
        )
        return JSONResponse(status_code=500, content=body.model_dump())
