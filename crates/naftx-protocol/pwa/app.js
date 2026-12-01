// Placeholder mobile client: pair, browse threads, read and post messages.
"use strict";

const TOKEN_KEY = "naftx.token";
const $ = (id) => document.getElementById(id);

let token = localStorage.getItem(TOKEN_KEY);
let socket = null;
let current = null;

async function api(path, { method = "GET", body } = {}) {
  const headers = {};
  if (token) headers.authorization = `Bearer ${token}`;
  if (body !== undefined) headers["content-type"] = "application/json";
  const response = await fetch(`/api${path}`, {
    method,
    headers,
    body: body === undefined ? undefined : JSON.stringify(body),
  });
  if (response.status === 401 && token && path !== "/pair/exchange") forget();
  if (!response.ok) {
    const failure = await response.json().catch(() => ({}));
    throw new Error(failure.message || `Request failed (${response.status})`);
  }
  return response.status === 204 ? null : response.json();
}

function fail(error) {
  $("error").textContent = error ? error.message : "";
  $("error").hidden = !error;
}

function show(view, title = "NAFTX Code") {
  for (const id of ["unpaired", "threads", "conversation"]) $(id).hidden = id !== view;
  $("back").hidden = view !== "conversation";
  $("title").textContent = title;
}

function forget() {
  token = null;
  localStorage.removeItem(TOKEN_KEY);
  if (socket) socket.close();
  show("unpaired");
}

async function pair(code, deviceName) {
  const paired = await api("/pair/exchange", {
    method: "POST",
    body: { code, device_name: deviceName },
  });
  token = paired.token;
  localStorage.setItem(TOKEN_KEY, token);
  start();
}

async function loadThreads() {
  const threads = await api("/threads");
  $("thread-list").replaceChildren(...threads.map((thread) => {
    const item = document.createElement("li");
    const button = document.createElement("button");
    const path = document.createElement("small");
    button.type = "button";
    button.textContent = thread.title;
    path.textContent = thread.project_path;
    button.append(path);
    button.addEventListener("click", () => open(thread).catch(fail));
    item.append(button);
    return item;
  }));
  $("no-threads").hidden = threads.length > 0;
}

function appendMessage(message) {
  if (document.querySelector(`[data-id="${CSS.escape(message.id)}"]`)) return;
  const item = document.createElement("li");
  item.dataset.id = message.id;
  item.className = message.role;
  item.textContent = message.body;
  $("messages").append(item);
  item.scrollIntoView({ block: "nearest" });
}

async function open(thread) {
  current = thread;
  $("messages").replaceChildren();
  show("conversation", thread.title);
  const messages = await api(`/threads/${encodeURIComponent(thread.id)}/messages`);
  if (current && current.id === thread.id) messages.forEach(appendMessage);
}

function close() {
  current = null;
  show("threads");
  loadThreads().catch(fail);
}

function onEvent(event) {
  switch (event.type) {
    case "ready":
      $("status").textContent = "Connected";
      $("status").className = "online";
      break;
    case "message_added":
      if (current && event.message.thread_id === current.id) appendMessage(event.message);
      break;
    case "message_deleted": {
      const item = document.querySelector(`[data-id="${CSS.escape(event.message_id)}"]`);
      if (item) item.remove();
      break;
    }
    case "thread_created":
      if (!current) loadThreads().catch(fail);
      break;
    case "thread_deleted":
      if (current && current.id === event.thread_id) close();
      else if (!current) loadThreads().catch(fail);
      break;
    case "lagged":
      if (current) open(current).catch(fail);
      else loadThreads().catch(fail);
      break;
  }
}

function connect() {
  const url = new URL("/api/events", location.href);
  url.protocol = url.protocol === "https:" ? "wss:" : "ws:";
  const next = new WebSocket(url);
  socket = next;
  // The token goes in the first message, never in the URL.
  next.addEventListener("open", () => next.send(JSON.stringify({ type: "authenticate", token })));
  next.addEventListener("message", (message) => onEvent(JSON.parse(message.data)));
  next.addEventListener("close", () => {
    $("status").textContent = "Offline";
    $("status").className = "";
    if (token && socket === next) setTimeout(connect, 3000);
  });
}

function start() {
  fail(null);
  show("threads");
  loadThreads().catch(fail);
  connect();
}

$("back").addEventListener("click", close);

$("pair-form").addEventListener("submit", (event) => {
  event.preventDefault();
  fail(null);
  pair($("pair-code").value.trim(), $("pair-name").value.trim()).catch(fail);
});

$("composer").addEventListener("submit", async (event) => {
  event.preventDefault();
  const body = $("draft").value;
  if (!current || !body.trim()) return;
  try {
    const message = await api(`/threads/${encodeURIComponent(current.id)}/messages`, {
      method: "POST",
      body: { body },
    });
    $("draft").value = "";
    appendMessage(message);
    fail(null);
  } catch (error) {
    fail(error);
  }
});

// A scanned QR code lands on /#pair=<code>. The fragment never reaches a server
// log, and it is removed from history at once.
const scanned = new URLSearchParams(location.hash.slice(1)).get("pair");
if (scanned) {
  history.replaceState(null, "", location.pathname);
  $("pair-code").value = scanned;
}

if (token) start();
else show("unpaired");
