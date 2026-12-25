"""Pure-stdlib RFC 6455 WebSocket client for opaque-box CodeNova E2E tests.

Supports:
- ws:// loopback connections with custom Host, Origin, Cookie, headers, and ?token= query params
- Sec-WebSocket-Key / Sec-WebSocket-Accept SHA-1 handshake verification
- Structured WebSocketHandshakeError carrying exact HTTP status code (e.g. 401/403)
- Mandatory 4-byte random client-to-server masking on every outgoing frame
- Payload length encoding/decoding for <126, 126 (16-bit), and 127 (64-bit) bytes
- Fragmented message reassembly (FIN=0 + continuation opcode 0x0)
- Interleaved control frame handling (auto-pong on ping, clean close handshake)
- JSON send/receive, deadline-bounded recv_until(), and abrupt_close() for orphan tests
"""

from __future__ import annotations

import base64
import hashlib
import hmac
import json
import os
import re
import socket
import struct
import threading
import time
from typing import Any, Callable, Dict, Iterable, List, Optional, Tuple
from urllib.parse import urlsplit

WS_GUID = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11"

OP_CONT = 0x0
OP_TEXT = 0x1
OP_BINARY = 0x2
OP_CLOSE = 0x8
OP_PING = 0x9
OP_PONG = 0xA


class WebSocketError(Exception):
    """Base error for WebSocket protocol or transport failures."""


class WebSocketHandshakeError(WebSocketError):
    """Raised when the HTTP Upgrade handshake does not return 101 Switching Protocols."""

    def __init__(
        self,
        status_code: int,
        reason: str,
        headers: Dict[str, str],
        body: bytes = b"",
    ) -> None:
        self.status_code = status_code
        self.reason = reason
        self.headers = headers
        self.body = body
        preview = body.decode("utf-8", errors="replace")[:200]
        super().__init__(f"WebSocket handshake failed: HTTP {status_code} {reason} {preview}".strip())

    def json(self) -> Any:
        return json.loads(self.body.decode("utf-8"))


class WebSocketClosedError(WebSocketError):
    """Raised when the peer closes the WebSocket connection."""

    def __init__(self, code: Optional[int] = None, reason: str = "") -> None:
        self.code = code
        self.reason = reason
        super().__init__(f"WebSocket closed (code={code}, reason={reason!r})")


def compute_accept_key(client_key: str) -> str:
    digest = hashlib.sha1((client_key + WS_GUID).encode("ascii")).digest()
    return base64.b64encode(digest).decode("ascii")


def _apply_mask(payload: bytes, mask_key: bytes) -> bytes:
    if not payload:
        return b""
    key_len = len(mask_key)
    out = bytearray(len(payload))
    for idx, byte in enumerate(payload):
        out[idx] = byte ^ mask_key[idx % key_len]
    return bytes(out)


def _encode_frame(
    opcode: int,
    payload: bytes,
    *,
    fin: bool = True,
    mask: bool = True,
) -> bytes:
    first_byte = (0x80 if fin else 0x00) | (opcode & 0x0F)
    length = len(payload)
    mask_bit = 0x80 if mask else 0x00
    header = bytearray([first_byte])
    if length < 126:
        header.append(mask_bit | length)
    elif length <= 0xFFFF:
        header.append(mask_bit | 126)
        header.extend(struct.pack("!H", length))
    else:
        header.append(mask_bit | 127)
        header.extend(struct.pack("!Q", length))
    if mask:
        mask_key = os.urandom(4)
        header.extend(mask_key)
        return bytes(header) + _apply_mask(payload, mask_key)
    return bytes(header) + payload


def _truncate_utf8(text: str, max_bytes: int) -> bytes:
    """Truncate `text` encoded as UTF-8 to at most `max_bytes` on a codepoint boundary."""
    if max_bytes <= 0:
        return b""
    encoded = text.encode("utf-8")
    if len(encoded) <= max_bytes:
        return encoded
    cut_len = max_bytes
    while cut_len > 0 and (encoded[cut_len] & 0xC0) == 0x80:
        cut_len -= 1
    return encoded[:cut_len]


def _validate_header(name: str, val: str) -> None:
    if not name or any(ch in name for ch in ("\r", "\n", "\x00", ":")):
        raise ValueError(f"Invalid HTTP header name: {name!r}")
    if any(ch in val for ch in ("\r", "\n", "\x00")):
        raise ValueError(f"Invalid HTTP header value for {name!r}: {val!r}")


_HTTP_VERSION_RE = re.compile(r"^HTTP/\d+(?:\.\d+)?$")


class WebSocketClient:
    """Minimal RFC 6455 client built solely on Python standard library sockets."""

    def __init__(
        self,
        url: str,
        *,
        host: Optional[str] = None,
        origin: Optional[str] = None,
        cookie: Optional[str] = None,
        headers: Optional[Dict[str, str]] = None,
        timeout: float = 10.0,
    ) -> None:
        if any(ch in url for ch in ("\r", "\n", "\x00")):
            raise ValueError(f"WebSocket URL contains forbidden control character: {url!r}")
        parts = urlsplit(url)
        if parts.scheme != "ws":
            raise ValueError(f"Unsupported WebSocket scheme {parts.scheme!r}; expected 'ws'")
        if not parts.hostname:
            raise ValueError(f"Missing hostname in WebSocket URL: {url!r}")

        self.url = url
        self.hostname = parts.hostname
        self.port = parts.port or 80
        self.path = parts.path or "/"
        if parts.query:
            self.path = f"{self.path}?{parts.query}"
        self.timeout = timeout

        self._sock: Optional[socket.socket] = None
        self._rx_buf = bytearray()
        self._send_lock = threading.Lock()
        self._close_lock = threading.Lock()
        self._closed = False
        self._close_sent = False
        self._frag_opcode: Optional[int] = None
        self._frag_chunks: List[bytes] = []
        self.response_headers: Dict[str, str] = {}
        self.received_pongs: List[bytes] = []

        self._connect(host=host, origin=origin, cookie=cookie, extra_headers=headers)

    def _connect(
        self,
        *,
        host: Optional[str],
        origin: Optional[str],
        cookie: Optional[str],
        extra_headers: Optional[Dict[str, str]],
    ) -> None:
        key = base64.b64encode(os.urandom(16)).decode("ascii")
        expected_accept = compute_accept_key(key)
        default_host = (
            f"[{self.hostname}]:{self.port}"
            if ":" in self.hostname
            else f"{self.hostname}:{self.port}"
        )

        hdrs: Dict[str, str] = {}
        hdr_case: Dict[str, str] = {}

        def set_hdr(name: str, val: str) -> None:
            _validate_header(name, val)
            low = name.lower()
            hdrs[low] = val
            hdr_case[low] = name

        set_hdr("Host", host if host is not None else default_host)
        set_hdr("Upgrade", "websocket")
        set_hdr("Connection", "Upgrade")
        set_hdr("Sec-WebSocket-Key", key)
        set_hdr("Sec-WebSocket-Version", "13")
        if origin is not None:
            set_hdr("Origin", origin)
        if cookie is not None:
            set_hdr("Cookie", cookie)
        if extra_headers:
            for k, v in extra_headers.items():
                set_hdr(k, v)

        lines = [f"GET {self.path} HTTP/1.1"]
        for low, val in hdrs.items():
            lines.append(f"{hdr_case[low]}: {val}")
        request_bytes = ("\r\n".join(lines) + "\r\n\r\n").encode("latin-1")

        sock = socket.create_connection((self.hostname, self.port), timeout=self.timeout)
        sock.settimeout(self.timeout)
        try:
            sock.sendall(request_bytes)

            self._sock = sock
            status_code, reason, resp_headers, remainder = self._read_http_response()
            self.response_headers = resp_headers
            if status_code != 101:
                body = self._read_error_body(resp_headers, remainder)
                self._dispose_socket()
                raise WebSocketHandshakeError(status_code, reason, resp_headers, body)

            upgrade_val = resp_headers.get("upgrade", "").lower()
            conn_val = resp_headers.get("connection", "").lower()
            accept_val = resp_headers.get("sec-websocket-accept", "")
            if upgrade_val != "websocket":
                self._dispose_socket()
                raise WebSocketError(f"Invalid Upgrade header in 101 response: {upgrade_val!r}")
            if "upgrade" not in [tok.strip() for tok in conn_val.split(",")]:
                self._dispose_socket()
                raise WebSocketError(f"Invalid Connection header in 101 response: {conn_val!r}")
            if not accept_val.isascii() or not hmac.compare_digest(accept_val, expected_accept):
                self._dispose_socket()
                raise WebSocketError(
                    f"Sec-WebSocket-Accept mismatch: got {accept_val!r}, expected {expected_accept!r}"
                )

            self._rx_buf = bytearray(remainder)
        except Exception:
            if self._sock is sock:
                self._dispose_socket()
            else:
                try:
                    sock.close()
                except OSError:
                    pass
            raise

    def _read_http_response(self) -> Tuple[int, str, Dict[str, str], bytes]:
        assert self._sock is not None
        deadline = time.monotonic() + self.timeout
        data = bytearray()
        while True:
            idx = data.find(b"\r\n\r\n")
            if idx != -1:
                head_bytes = bytes(data[:idx])
                remainder = bytes(data[idx + 4 :])
                break
            if len(data) > 65536:
                raise WebSocketError("HTTP handshake response headers exceeded 64 KiB")
            remaining = deadline - time.monotonic()
            if remaining <= 0:
                raise TimeoutError("Timed out reading WebSocket handshake response")
            self._sock.settimeout(remaining)
            chunk = self._sock.recv(4096)
            if not chunk:
                raise WebSocketError("Connection closed during WebSocket HTTP handshake")
            data.extend(chunk)

        lines = head_bytes.decode("latin-1").split("\r\n")
        if not lines:
            raise WebSocketError("Empty HTTP handshake response")
        status_parts = lines[0].split(" ", 2)
        if (
            len(status_parts) < 2
            or not _HTTP_VERSION_RE.fullmatch(status_parts[0])
            or len(status_parts[1]) != 3
            or not (status_parts[1].isascii() and status_parts[1].isdigit())
        ):
            raise WebSocketError(f"Malformed HTTP status line: {lines[0]!r}")
        status_code = int(status_parts[1])
        reason = status_parts[2] if len(status_parts) >= 3 else ""
        headers: Dict[str, str] = {}
        for line in lines[1:]:
            if ":" not in line:
                continue
            k, v = line.split(":", 1)
            key = k.strip().lower()
            val = v.strip()
            headers[key] = f"{headers[key]}, {val}" if key in headers else val
        return status_code, reason, headers, remainder

    def _read_chunked_error_body(self, remainder: bytes, deadline: float, max_bytes: int = 65536) -> bytes:
        """Decode RFC 9112 chunked transfer-coding up to `max_bytes` within `deadline`."""
        assert self._sock is not None
        raw = bytearray(remainder)
        decoded = bytearray()
        pos = 0

        def _read_more() -> bool:
            remaining = deadline - time.monotonic()
            if remaining <= 0 or len(raw) >= max_bytes + 4096:
                return False
            self._sock.settimeout(remaining)
            try:
                chunk = self._sock.recv(4096)
            except (OSError, TimeoutError):
                return False
            if not chunk:
                return False
            raw.extend(chunk)
            return True

        while len(decoded) < max_bytes:
            while True:
                line_end = raw.find(b"\r\n", pos)
                if line_end != -1:
                    break
                if not _read_more():
                    return bytes(decoded)
            size_line = bytes(raw[pos:line_end]).decode("latin-1")
            size_hex = size_line.split(";", 1)[0].strip()
            if not size_hex or not all(ch in "0123456789abcdefABCDEF" for ch in size_hex):
                return bytes(decoded)
            chunk_size = int(size_hex, 16)
            pos = line_end + 2
            if chunk_size == 0:
                return bytes(decoded)

            take = min(chunk_size, max_bytes - len(decoded))
            need = pos + take if take < chunk_size else pos + chunk_size + 2
            while len(raw) < need:
                if not _read_more():
                    available = max(0, min(take, len(raw) - pos))
                    if available:
                        decoded.extend(raw[pos : pos + available])
                    return bytes(decoded)
            decoded.extend(raw[pos : pos + take])
            if take < chunk_size:
                return bytes(decoded)
            pos += chunk_size
            if raw[pos : pos + 2] != b"\r\n":
                return bytes(decoded)
            pos += 2
            del raw[:pos]
            pos = 0
        return bytes(decoded)

    def _read_error_body(self, headers: Dict[str, str], remainder: bytes) -> bytes:
        assert self._sock is not None
        max_bytes = 65536
        # RFC 9112 §6.3 Rule 3: Transfer-Encoding takes precedence over Content-Length.
        te_raw = headers.get("transfer-encoding", "").lower()
        te_tokens = [tok.strip() for tok in te_raw.split(",") if tok.strip()]
        if "chunked" in te_tokens:
            return self._read_chunked_error_body(
                remainder,
                deadline=time.monotonic() + self.timeout,
                max_bytes=max_bytes,
            )

        data = bytearray(remainder)
        cl_raw = headers.get("content-length")
        if cl_raw is not None:
            cl_parts = [p.strip() for p in cl_raw.split(",") if p.strip()]
            if cl_parts and all(p.isascii() and p.isdigit() for p in cl_parts):
                cl_vals = {int(p) for p in cl_parts}
                if len(cl_vals) > 1:
                    raise WebSocketError(
                        f"Conflicting Content-Length headers in handshake response: {cl_raw!r}"
                    )
                target = min(next(iter(cl_vals)), max_bytes)
                deadline = time.monotonic() + self.timeout
                while len(data) < target:
                    remaining = deadline - time.monotonic()
                    if remaining <= 0:
                        break
                    self._sock.settimeout(remaining)
                    try:
                        chunk = self._sock.recv(min(4096, target - len(data)))
                    except (OSError, TimeoutError):
                        break
                    if not chunk:
                        break
                    data.extend(chunk)
                return bytes(data[:target])

        if not data:
            self._sock.settimeout(min(self.timeout, 0.15))
            try:
                chunk = self._sock.recv(4096)
                if chunk:
                    data.extend(chunk)
            except (OSError, TimeoutError):
                pass
        return bytes(data)

    def _dispose_socket(self) -> None:
        with self._close_lock:
            self._closed = True
            self._rx_buf.clear()
            sock = self._sock
            self._sock = None
        if sock is not None:
            try:
                sock.shutdown(socket.SHUT_RDWR)
            except OSError:
                pass
            try:
                sock.close()
            except OSError:
                pass

    def _fail_protocol(self, message: str) -> None:
        self._dispose_socket()
        raise WebSocketError(message)

    def _decode_utf8_or_fail(self, data: bytes, context: str, *, dispose: bool = True) -> str:
        try:
            return data.decode("utf-8")
        except UnicodeDecodeError as exc:
            if dispose:
                self._dispose_socket()
            raise WebSocketError(f"Invalid UTF-8 in WebSocket {context}: {exc}") from exc

    def _send_bytes(self, raw: bytes) -> None:
        with self._send_lock:
            sock = self._sock
            if sock is None or self._closed:
                raise WebSocketClosedError(None, "socket already closed")
            sock.settimeout(self.timeout)
            sock.sendall(raw)

    def send_frame(self, opcode: int, payload: bytes, *, fin: bool = True) -> None:
        self._send_bytes(_encode_frame(opcode, payload, fin=fin, mask=True))

    def send_text(self, text: str) -> None:
        self.send_frame(OP_TEXT, text.encode("utf-8"), fin=True)

    def send_binary(self, data: bytes) -> None:
        self.send_frame(OP_BINARY, data, fin=True)

    def send_json(self, obj: Any) -> None:
        self.send_text(json.dumps(obj))

    def send_ping(self, payload: bytes = b"") -> None:
        if len(payload) > 125:
            raise ValueError("WebSocket control frame payload must be <= 125 bytes")
        self.send_frame(OP_PING, payload, fin=True)

    def send_pong(self, payload: bytes = b"") -> None:
        if len(payload) > 125:
            raise ValueError("WebSocket control frame payload must be <= 125 bytes")
        self.send_frame(OP_PONG, payload, fin=True)

    def _read_into_buf(self, deadline: float) -> None:
        sock = self._sock
        if sock is None or self._closed:
            raise WebSocketClosedError(None, "connection closed")
        remaining = deadline - time.monotonic()
        if remaining <= 0:
            raise TimeoutError("Timed out waiting for WebSocket frame")
        sock.settimeout(remaining)
        chunk = sock.recv(65536)
        if not chunk:
            self._dispose_socket()
            raise WebSocketClosedError(None, "unexpected EOF")
        self._rx_buf.extend(chunk)

    def _try_pop_frame(self) -> Optional[Tuple[bool, int, bytes]]:
        buf = self._rx_buf
        if len(buf) < 2:
            return None
        b0 = buf[0]
        b1 = buf[1]
        fin = bool(b0 & 0x80)
        rsv = b0 & 0x70
        if rsv != 0:
            self._fail_protocol(f"Unsupported RSV bits set: 0x{rsv:x}")
        opcode = b0 & 0x0F
        masked = bool(b1 & 0x80)
        if masked:
            self._fail_protocol("Protocol violation: server sent masked WebSocket frame")
        length = b1 & 0x7F
        offset = 2
        if length == 126:
            if len(buf) < offset + 2:
                return None
            (length,) = struct.unpack("!H", bytes(buf[offset : offset + 2]))
            if length < 126:
                self._fail_protocol(f"Protocol violation: non-minimal 16-bit payload length {length}")
            offset += 2
        elif length == 127:
            if len(buf) < offset + 8:
                return None
            (length,) = struct.unpack("!Q", bytes(buf[offset : offset + 8]))
            if length & (1 << 63):
                self._fail_protocol("Protocol violation: invalid 64-bit payload length MSB")
            if length <= 0xFFFF:
                self._fail_protocol(f"Protocol violation: non-minimal 64-bit payload length {length}")
            offset += 8
        if opcode >= 0x8 and (not fin or length > 125):
            self._fail_protocol(
                f"Protocol violation: invalid control frame opcode={opcode} fin={fin} len={length}"
            )
        if opcode == OP_CLOSE and length == 1:
            self._fail_protocol("Protocol violation: 1-byte close frame payload")
        end = offset + length
        if len(buf) < end:
            return None
        payload = bytes(buf[offset:end])
        del buf[:end]
        return fin, opcode, payload

    def recv_frame(self, timeout: Optional[float] = None) -> Tuple[bool, int, bytes]:
        eff_timeout = self.timeout if timeout is None else timeout
        deadline = time.monotonic() + eff_timeout
        while True:
            frame = self._try_pop_frame()
            if frame is not None:
                return frame
            self._read_into_buf(deadline)

    def recv(self, timeout: Optional[float] = None) -> Any:
        """Receive one complete text (str) or binary (bytes) message.

        Handles fragmented messages and responds automatically to ping frames.
        """
        eff_timeout = self.timeout if timeout is None else timeout
        deadline = time.monotonic() + eff_timeout
        while True:
            remaining = deadline - time.monotonic()
            if remaining <= 0:
                raise TimeoutError("Timed out waiting for WebSocket message")
            fin, opcode, payload = self.recv_frame(timeout=remaining)

            if opcode == OP_PING:
                try:
                    self.send_pong(payload)
                except WebSocketError:
                    pass
                continue
            if opcode == OP_PONG:
                self.received_pongs.append(payload)
                continue
            if opcode == OP_CLOSE:
                if len(payload) == 1:
                    self._fail_protocol("Protocol violation: 1-byte close frame payload")
                code: Optional[int] = None
                reason = ""
                if len(payload) >= 2:
                    (code,) = struct.unpack("!H", payload[:2])
                    reason = self._decode_utf8_or_fail(payload[2:], "close reason", dispose=True)
                echo_payload = payload[:2] if len(payload) >= 2 else b""
                if not self._close_sent:
                    try:
                        self._close_sent = True
                        self.send_frame(OP_CLOSE, echo_payload, fin=True)
                    except WebSocketError:
                        pass
                self._dispose_socket()
                raise WebSocketClosedError(code, reason)

            if opcode in (OP_TEXT, OP_BINARY):
                if self._frag_opcode is not None:
                    self._fail_protocol("Protocol violation: new data frame during fragmentation")
                if fin:
                    return (
                        self._decode_utf8_or_fail(payload, "text frame", dispose=True)
                        if opcode == OP_TEXT
                        else payload
                    )
                self._frag_opcode = opcode
                self._frag_chunks = [payload]
                continue

            if opcode == OP_CONT:
                if self._frag_opcode is None:
                    self._fail_protocol("Protocol violation: unexpected continuation frame")
                self._frag_chunks.append(payload)
                if fin:
                    msg_op = self._frag_opcode
                    full = b"".join(self._frag_chunks)
                    self._frag_opcode = None
                    self._frag_chunks = []
                    return (
                        self._decode_utf8_or_fail(full, "fragmented text frame", dispose=True)
                        if msg_op == OP_TEXT
                        else full
                    )
                continue

            self._fail_protocol(f"Unsupported WebSocket opcode: 0x{opcode:x}")

    def recv_json(self, timeout: Optional[float] = None) -> Dict[str, Any]:
        msg = self.recv(timeout=timeout)
        if isinstance(msg, bytes):
            msg = self._decode_utf8_or_fail(msg, "binary JSON message", dispose=False)
        return json.loads(msg)

    def recv_until(
        self,
        predicate: Callable[[Any], bool],
        timeout: float = 10.0,
        *,
        parse_json: bool = True,
    ) -> Tuple[Any, List[Any]]:
        """Read messages until predicate(msg) is truthy; returns (matched, all_seen)."""
        deadline = time.monotonic() + timeout
        seen: List[Any] = []
        while True:
            remaining = deadline - time.monotonic()
            if remaining <= 0:
                raise TimeoutError(
                    f"Timed out after {timeout:.1f}s waiting for matching WebSocket message "
                    f"(seen {len(seen)} messages: {seen[-5:]!r})"
                )
            msg = self.recv_json(timeout=remaining) if parse_json else self.recv(timeout=remaining)
            seen.append(msg)
            if predicate(msg):
                return msg, seen

    def close(self, code: int = 1000, reason: str = "", timeout: float = 1.5) -> None:
        if self._closed:
            return
        try:
            with self._close_lock:
                already_sent = self._close_sent
                self._close_sent = True
            if not already_sent:
                payload = struct.pack("!H", code) + _truncate_utf8(reason, 123)
                self.send_frame(OP_CLOSE, payload, fin=True)
            deadline = time.monotonic() + timeout
            while not self._closed:
                remaining = deadline - time.monotonic()
                if remaining <= 0:
                    break
                _, opcode, _ = self.recv_frame(timeout=remaining)
                if opcode == OP_CLOSE:
                    break
        except (WebSocketError, OSError, TimeoutError):
            pass
        finally:
            self._dispose_socket()

    def abrupt_close(self) -> None:
        """Close underlying TCP socket immediately without sending a WebSocket Close frame."""
        self._dispose_socket()

    @property
    def closed(self) -> bool:
        return self._closed

    def __enter__(self) -> "WebSocketClient":
        return self

    def __exit__(self, exc_type: Any, exc: Any, tb: Any) -> None:
        self.close()


def connect(
    url: str,
    *,
    host: Optional[str] = None,
    origin: Optional[str] = None,
    cookie: Optional[str] = None,
    headers: Optional[Dict[str, str]] = None,
    timeout: float = 10.0,
) -> WebSocketClient:
    """Open and return an RFC 6455 WebSocketClient."""
    return WebSocketClient(
        url,
        host=host,
        origin=origin,
        cookie=cookie,
        headers=headers,
        timeout=timeout,
    )
