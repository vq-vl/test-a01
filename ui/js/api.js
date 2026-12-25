// CodeNova REST & WebSocket API client (100% loopback same-origin, cookie auth).

export class ApiError extends Error {
  constructor(status, message, code = "HTTP_ERROR") {
    super(message);
    this.name = "ApiError";
    this.status = status;
    this.code = code;
  }
}

let toastFn = null;
export function registerToastHandler(fn) {
  toastFn = fn;
}

export function notify(message, type = "info", timeoutMs = 4200) {
  if (toastFn) toastFn(message, type, timeoutMs);
}

export async function apiRequest(method, url, body, { silent = false } = {}) {
  const init = {
    method,
    credentials: "same-origin",
    headers: {},
  };
  if (body !== undefined) {
    init.headers["Content-Type"] = "application/json";
    init.body = JSON.stringify(body);
  }
  let res;
  try {
    res = await fetch(url, init);
  } catch (err) {
    if (!silent) notify(`Network error contacting backend: ${err.message}`, "error");
    throw new ApiError(0, err.message || "Network error", "NETWORK_ERROR");
  }

  let data = null;
  const ct = res.headers.get("content-type") || "";
  if (ct.includes("application/json")) {
    try {
      data = await res.json();
    } catch {
      data = null;
    }
  } else {
    const text = await res.text();
    data = text ? { text } : null;
  }

  if (!res.ok) {
    const msg = (data && data.error) || `Request failed (${res.status})`;
    const code = (data && data.code) || `HTTP_${res.status}`;
    if (!silent) notify(msg, "error");
    throw new ApiError(res.status, msg, code);
  }
  return data;
}

export const api = {
  get: (url, opts) => apiRequest("GET", url, undefined, opts),
  post: (url, body, opts) => apiRequest("POST", url, body ?? {}, opts),
  put: (url, body, opts) => apiRequest("PUT", url, body ?? {}, opts),
  del: (url, opts) => apiRequest("DELETE", url, undefined, opts),
};

function wsUrl(path) {
  const proto = location.protocol === "https:" ? "wss:" : "ws:";
  return `${proto}//${location.host}${path}`;
}

export class EventsClient {
  constructor(onEvent) {
    this.onEvent = onEvent;
    this.ws = null;
    this.closed = false;
    this.pingTimer = null;
    this.retryTimer = null;
    this.retryMs = 1000;
  }

  connect() {
    if (this.closed) return;
    if (this.ws && (this.ws.readyState === WebSocket.OPEN || this.ws.readyState === WebSocket.CONNECTING)) {
      return;
    }
    try {
      const ws = new WebSocket(wsUrl("/ws/events"));
      this.ws = ws;

      ws.addEventListener("open", () => {
        this.retryMs = 1000;
        this.startPing();
      });

      ws.addEventListener("message", (ev) => {
        try {
          const msg = JSON.parse(ev.data);
          if (msg && msg.type !== "pong") this.onEvent(msg);
        } catch {
          // Ignore malformed frame
        }
      });

      ws.addEventListener("close", () => {
        this.stopPing();
        if (!this.closed) this.scheduleReconnect();
      });

      ws.addEventListener("error", () => {
        try {
          ws.close();
        } catch {
          // Ignore
        }
      });
    } catch {
      this.scheduleReconnect();
    }
  }

  send(obj) {
    if (this.ws && this.ws.readyState === WebSocket.OPEN) {
      this.ws.send(JSON.stringify(obj));
      return true;
    }
    return false;
  }

  startPing() {
    this.stopPing();
    this.pingTimer = setInterval(() => {
      this.send({ type: "ping" });
    }, 15000);
  }

  stopPing() {
    if (this.pingTimer !== null) {
      clearInterval(this.pingTimer);
      this.pingTimer = null;
    }
  }

  scheduleReconnect() {
    if (this.retryTimer !== null || this.closed) return;
    const delay = this.retryMs;
    this.retryMs = Math.min(this.retryMs * 1.5, 10000);
    this.retryTimer = setTimeout(() => {
      this.retryTimer = null;
      this.connect();
    }, delay);
  }

  close() {
    this.closed = true;
    this.stopPing();
    if (this.retryTimer !== null) clearTimeout(this.retryTimer);
    if (this.ws) {
      try {
        this.ws.close();
      } catch {
        // Ignore
      }
    }
  }
}

export class TerminalSocket {
  constructor(id, { onData, onExit, onOpen, onClose }) {
    this.id = id;
    this.onData = onData;
    this.onExit = onExit;
    this.onOpen = onOpen;
    this.onClose = onClose;
    this.ws = null;
    this.closed = false;
    this.pending = [];
  }

  connect() {
    if (this.closed) return;
    const ws = new WebSocket(wsUrl(`/ws/terminal?id=${encodeURIComponent(this.id)}`));
    this.ws = ws;

    ws.addEventListener("open", () => {
      while (this.pending.length > 0 && ws.readyState === WebSocket.OPEN) {
        ws.send(this.pending.shift());
      }
      if (this.onOpen) this.onOpen();
    });

    ws.addEventListener("message", (ev) => {
      let msg;
      try {
        msg = JSON.parse(ev.data);
      } catch {
        return;
      }
      if (!msg) return;
      if (msg.type === "data" && typeof msg.data === "string" && this.onData) {
        this.onData(msg.data);
      } else if (msg.type === "exit" && this.onExit) {
        this.onExit(msg.code ?? 0);
      }
    });

    ws.addEventListener("close", () => {
      if (this.onClose) this.onClose();
    });
  }

  sendRaw(obj) {
    const payload = JSON.stringify(obj);
    if (this.ws && this.ws.readyState === WebSocket.OPEN) {
      this.ws.send(payload);
    } else if (!this.closed) {
      this.pending.push(payload);
    }
  }

  sendData(data) {
    this.sendRaw({ type: "data", data });
  }

  sendResize(cols, rows) {
    this.sendRaw({
      type: "resize",
      cols: Math.max(10, Math.floor(cols)),
      rows: Math.max(4, Math.floor(rows)),
    });
  }

  close() {
    this.closed = true;
    this.pending = [];
    if (this.ws) {
      try {
        this.ws.close();
      } catch {
        // Ignore
      }
      this.ws = null;
    }
  }
}
