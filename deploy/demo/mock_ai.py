#!/usr/bin/env python3
"""Minimal mock OpenAI-compatible AI gateway for local VeloGate Docker quickstart."""

import hashlib
import json
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer


class MockAiHandler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, fmt, *args):
        return

    def do_GET(self):
        if self.path == "/healthz":
            body = b"ok\n"
            self.send_response(200)
            self.send_header("Content-Type", "text/plain")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)
            return

        if self.path.startswith("/v1/models"):
            body = json.dumps(
                {"object": "list", "data": [{"id": "velogate-demo-model", "object": "model"}]}
            ).encode()
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)
            return

        self.send_response(404)
        self.send_header("Content-Length", "0")
        self.end_headers()

    def do_POST(self):
        length = int(self.headers.get("Content-Length", "0"))
        raw = self.rfile.read(length) if length > 0 else b""
        digest = hashlib.sha256(raw).hexdigest()[:16]

        try:
            payload = json.loads(raw.decode("utf-8")) if raw else {}
        except Exception:
            payload = {}

        stream = bool(payload.get("stream", False))
        if stream:
            self.send_response(200)
            self.send_header("Content-Type", "text/event-stream; charset=utf-8")
            self.send_header("Cache-Control", "no-cache")
            self.send_header("Transfer-Encoding", "chunked")
            self.end_headers()

            tokens = [
                f"VeloGate demo received {len(raw)} bytes ",
                f"(sha256={digest}) ",
                "losslessly verified end-to-end ",
                "over QUIC origin-link!",
            ]
            for i, tok in enumerate(tokens):
                chunk_obj = {
                    "id": f"chatcmpl-demo-{digest}",
                    "object": "chat.completion.chunk",
                    "created": int(time.time()),
                    "model": payload.get("model", "velogate-demo-model"),
                    "choices": [{"index": 0, "delta": {"content": tok}, "finish_reason": None}],
                }
                data = f"data: {json.dumps(chunk_obj)}\n\n".encode("utf-8")
                self.wfile.write(f"{len(data):x}\r\n".encode("ascii") + data + b"\r\n")
                self.wfile.flush()
                if i < len(tokens) - 1:
                    time.sleep(0.03)

            done = b"data: [DONE]\n\n"
            self.wfile.write(f"{len(done):x}\r\n".encode("ascii") + done + b"\r\n0\r\n\r\n")
            self.wfile.flush()
            return

        resp = json.dumps(
            {
                "id": f"chatcmpl-demo-{digest}",
                "object": "chat.completion",
                "created": int(time.time()),
                "model": payload.get("model", "velogate-demo-model"),
                "choices": [
                    {
                        "index": 0,
                        "message": {
                            "role": "assistant",
                            "content": f"VeloGate demo verified {len(raw)} bytes (sha256={digest}).",
                        },
                        "finish_reason": "stop",
                    }
                ],
            }
        ).encode("utf-8")
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(resp)))
        self.end_headers()
        self.wfile.write(resp)


if __name__ == "__main__":
    ThreadingHTTPServer(("0.0.0.0", 8000), MockAiHandler).serve_forever()
