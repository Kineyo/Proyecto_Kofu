# -*- coding: utf-8 -*-
import gzip
import os
import re
from fastapi import FastAPI
from fastapi.middleware.cors import CORSMiddleware
from fastapi.staticfiles import StaticFiles
from fastapi.responses import JSONResponse, RedirectResponse

from config import find_free_port, PREFERRED_PORTS, APP_VERSION
from paths import WEB_DIR, PACKAGES_DIR
from routes import router, set_shutdown_handler

_LOCAL_ORIGIN_RE = re.compile(r"^https?://(127\.0\.0\.1|localhost)(:\d+)?$", re.IGNORECASE)
_MUTATING_METHODS = frozenset({"POST", "PUT", "DELETE", "PATCH"})


class LocalOriginCSRFMiddleware:
    """Protección CSRF local para peticiones mutantes (POST/PUT/DELETE/PATCH)."""

    def __init__(self, app):
        self.app = app

    async def __call__(self, scope, receive, send):
        if scope.get("type") == "http" and scope.get("method", "").upper() in _MUTATING_METHODS:
            origins = []
            sec_fetch_sites = []
            for hk, hv in scope.get("headers", []):
                lk = hk.lower()
                if lk == b"origin":
                    origins.append(hv.decode("latin-1").strip())
                elif lk == b"sec-fetch-site":
                    sec_fetch_sites.append(hv.decode("latin-1").strip().lower())

            invalid_origin = any(not _LOCAL_ORIGIN_RE.match(o) for o in origins)
            cross_site = any(s == "cross-site" for s in sec_fetch_sites)
            if invalid_origin or cross_site:
                resp = JSONResponse(
                    status_code=403,
                    content={"detail": "Origen no autorizado para peticiones mutantes."},
                )
                await resp(scope, receive, send)
                return

        await self.app(scope, receive, send)


class SelectiveGZipMiddleware:
    """Wrapper ASGI GZip selectivo que omite SSE y descargas binarias."""

    _SKIP_EXACT_PATHS = frozenset({
        "/chat/stream",
        "/office/powerpoint/stream",
        "/office/word/stream",
    })
    _SKIP_PREFIXES = (
        "/templates/packages/download/",
        "/files/download/",
    )
    _COMPRESSIBLE_PREFIXES = (
        "text/",
        "application/json",
        "application/javascript",
        "application/xml",
        "image/svg+xml",
    )

    def __init__(self, app, minimum_size: int = 1024):
        self.app = app
        self.minimum_size = minimum_size

    async def __call__(self, scope, receive, send):
        if scope.get("type") != "http" or scope.get("method") == "HEAD":
            await self.app(scope, receive, send)
            return

        path = scope.get("path", "")
        if path in self._SKIP_EXACT_PATHS or path.startswith(self._SKIP_PREFIXES):
            await self.app(scope, receive, send)
            return

        accept_encoding = ""
        for key, val in scope.get("headers", []):
            if key.lower() == b"accept-encoding":
                accept_encoding = val.decode("latin-1").lower()
                break
        if "gzip" not in accept_encoding:
            await self.app(scope, receive, send)
            return

        start_message = None
        passthrough = False
        body_chunks = []

        async def send_wrapper(message):
            nonlocal start_message, passthrough
            msg_type = message.get("type")

            if msg_type == "http.response.start":
                status = message.get("status", 200)
                headers = message.get("headers", [])
                content_type = ""
                has_encoding = False
                content_length = None
                for hk, hv in headers:
                    lk = hk.lower()
                    if lk == b"content-type":
                        content_type = hv.decode("latin-1").split(";")[0].strip().lower()
                    elif lk == b"content-encoding":
                        has_encoding = True
                    elif lk == b"content-length":
                        try:
                            content_length = int(hv.decode("latin-1"))
                        except ValueError:
                            content_length = None

                if (
                    status in (204, 304)
                    or has_encoding
                    or content_type == "text/event-stream"
                    or (content_length is not None and content_length < self.minimum_size)
                    or (content_type and not content_type.startswith(self._COMPRESSIBLE_PREFIXES))
                ):
                    passthrough = True
                    await send(message)
                    return

                start_message = message
                return

            if msg_type == "http.response.body":
                if passthrough:
                    await send(message)
                    return

                body = message.get("body", b"")
                if body:
                    body_chunks.append(body)

                if message.get("more_body", False):
                    return

                raw_body = b"".join(body_chunks)
                if len(raw_body) < self.minimum_size:
                    await send(start_message)
                    await send({"type": "http.response.body", "body": raw_body, "more_body": False})
                    return

                compressed = gzip.compress(raw_body, compresslevel=5)
                new_headers = []
                has_vary = False
                for hk, hv in start_message.get("headers", []):
                    lk = hk.lower()
                    if lk in (b"content-length", b"content-encoding"):
                        continue
                    if lk == b"vary":
                        has_vary = True
                        existing = hv.decode("latin-1")
                        if "accept-encoding" not in existing.lower():
                            hv = f"{existing}, Accept-Encoding".encode("latin-1")
                    new_headers.append((hk, hv))

                if not has_vary:
                    new_headers.append((b"vary", b"Accept-Encoding"))
                new_headers.append((b"content-encoding", b"gzip"))
                new_headers.append((b"content-length", str(len(compressed)).encode("ascii")))

                start_message["headers"] = new_headers
                await send(start_message)
                await send({"type": "http.response.body", "body": compressed, "more_body": False})
                return

            await send(message)

        await self.app(scope, receive, send_wrapper)


app = FastAPI(title="Kofu AI API", version=APP_VERSION)

# Compresión selectiva para JSON y estáticos >= 1 KB (omite SSE y descargas binarias)
app.add_middleware(SelectiveGZipMiddleware, minimum_size=1024)

# Guardián CSRF para peticiones mutantes (bloquea Origin externo o Sec-Fetch-Site: cross-site)
app.add_middleware(LocalOriginCSRFMiddleware)

# Configuración CORS restringida a orígenes locales
app.add_middleware(
    CORSMiddleware,
    allow_origins=[],
    allow_origin_regex=r"^https?://(127\.0\.0\.1|localhost)(:\d+)?$",
    allow_credentials=False,
    allow_methods=["*"],
    allow_headers=["*"],
)

app.include_router(router)

# Montar Paquetes de Plantillas
if PACKAGES_DIR.exists():
    app.mount("/templates/packages/static", StaticFiles(directory=str(PACKAGES_DIR)), name="templates_packages")

# Montar Frontend Web
if WEB_DIR.exists():
    app.mount("/web", StaticFiles(directory=str(WEB_DIR)), name="web")

    @app.get("/")
    def read_root():
        return RedirectResponse(url="/web/index.html")

if __name__ == "__main__":
    import signal
    import uvicorn

    set_shutdown_handler(lambda: signal.raise_signal(signal.SIGTERM))
    port = find_free_port(PREFERRED_PORTS)
    print(f"Iniciando Kofu AI v{APP_VERSION} en http://127.0.0.1:{port}")
    uvicorn.run(app, host="127.0.0.1", port=port, log_level="info")
