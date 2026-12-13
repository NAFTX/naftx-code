const TOKEN_KEY = "naftx.token";
const MIN_RETRY_MS = 500;
const MAX_RETRY_MS = 30_000;

export function createClient({ onStatus, onEvent }) {
  let token = localStorage.getItem(TOKEN_KEY);
  let socket = null;
  let retryTimer;
  let retryMs = MIN_RETRY_MS;

  function forget() {
    token = null;
    localStorage.removeItem(TOKEN_KEY);
    clearTimeout(retryTimer);
    socket?.close();
    socket = null;
    onStatus("Unpaired");
  }

  async function request(path, method = "GET", body) {
    const bearer = token;
    const headers = {};
    if (bearer) headers.authorization = `Bearer ${bearer}`;
    if (body !== undefined) headers["content-type"] = "application/json";
    const response = await fetch(`/api${path}`, {
      method,
      headers,
      body: body === undefined ? undefined : JSON.stringify(body),
    });
    if (response.status === 401 && bearer && token === bearer && path !== "/pair/exchange") {
      forget();
    }
    if (!response.ok) {
      const failure = await response.json().catch(() => ({}));
      throw Object.assign(new Error(failure.message || `Request failed (${response.status})`), {
        status: response.status,
      });
    }
    return response.status === 204 ? null : response.json();
  }

  function retry() {
    onStatus("Reconnecting");
    retryTimer = setTimeout(connect, retryMs);
    retryMs = Math.min(retryMs * 2, MAX_RETRY_MS);
  }

  function connect() {
    if (!token || socket) return;
    const url = new URL("/api/events", location.href);
    url.protocol = url.protocol === "https:" ? "wss:" : "ws:";
    let next;
    try {
      next = new WebSocket(url);
    } catch {
      retry();
      return;
    }
    socket = next;
    onStatus("Connecting");
    const handshake = setTimeout(() => next.close(), 10_000);
    let heartbeat;
    let awaitingPong = false;

    next.addEventListener("open", () => {
      // The token goes in the first message, never in the URL.
      if (socket === next) next.send(JSON.stringify({ type: "authenticate", token }));
    });
    next.addEventListener("message", (message) => {
      if (socket !== next) return;
      let event;
      try {
        event = JSON.parse(message.data);
      } catch {
        next.close();
        return;
      }
      if (event.type === "error" && event.error.code === "unauthorized") {
        forget();
        return;
      }
      if (event.type === "pong") {
        awaitingPong = false;
        return;
      }
      if (event.type === "ready") {
        clearTimeout(handshake);
        onStatus("Connected");
        heartbeat = setInterval(() => {
          if (awaitingPong || next.readyState !== WebSocket.OPEN) {
            next.close();
            return;
          }
          awaitingPong = true;
          next.send(JSON.stringify({ type: "ping" }));
        }, 20_000);
      }
      onEvent(event);
    });
    next.addEventListener("close", () => {
      clearTimeout(handshake);
      clearInterval(heartbeat);
      if (socket !== next) return;
      socket = null;
      if (token) retry();
    });
  }

  // A phone that wakes up or regains a network should not wait out the backoff.
  function reconnectNow() {
    if (!token || socket) return;
    if (document.visibilityState !== "visible") return;
    clearTimeout(retryTimer);
    retryMs = MIN_RETRY_MS;
    connect();
  }
  addEventListener("online", reconnectNow);
  document.addEventListener("visibilitychange", reconnectNow);

  return {
    request,
    connect,
    restart: () => socket?.close(),
    synced: () => { retryMs = MIN_RETRY_MS; },
    get paired() { return Boolean(token); },
    async pair(code, deviceName) {
      const paired = await request("/pair/exchange", "POST", { code, device_name: deviceName });
      token = paired.token;
      localStorage.setItem(TOKEN_KEY, token);
      retryMs = MIN_RETRY_MS;
      connect();
    },
  };
}
