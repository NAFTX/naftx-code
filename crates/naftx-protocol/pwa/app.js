import { applyChange } from "./agent-state.js";
import { markdown } from "./markdown.js";
import { createClient } from "./transport.js";

const $ = (id) => document.getElementById(id);
const part = encodeURIComponent;
const sessionPath = ({ session }) => `/sessions/${part(session.id)}`;
const transcript = $("transcript");
const draft = $("draft");
const drafts = new Map();
const actions = new Set();
const choiceLabels = new Map([
  ["allow_once", "Allow once"],
  ["allow_always", "Always allow"],
  ["reject_once", "Reject once"],
  ["reject_always", "Always reject"],
]);
const outcomeLabels = new Map([
  ["cancelled", "Turn cancelled"],
  ["limit_reached", "Turn limit reached"],
  ["refused", "Agent declined the request"],
  ["failed", "Turn failed"],
]);

let threads = new Map();
let agents = new Map();
let current = null;
let connected = false;
let catalogUpdates = null;
let catalogReady = false;
let renderFrame;
let lastReply;
let lastTools;
let lastPermissions;
let reviewTarget = null;

const client = createClient({ onStatus, onEvent });
const api = client.request;

function node(tag, content, className) {
  const element = document.createElement(tag);
  if (content !== undefined) element.textContent = content;
  if (className) element.className = className;
  return element;
}

function status(element, text) {
  if (element.textContent !== text) element.textContent = text;
}

function fail(error) {
  $("error").textContent = error?.message ?? "";
  $("error").hidden = !error;
}

function show(view) {
  for (const id of ["unpaired", "threads", "conversation"]) $(id).hidden = id !== view;
  $("back").hidden = view !== "conversation";
  $("title").textContent = threads.get(current?.id)?.title ?? "NAFTX Code";
}

function renderThreads() {
  if (current || !client.paired) return;
  const ordered = [...threads.values()].sort((a, b) => b.updated_at_ms - a.updated_at_ms);
  $("thread-list").replaceChildren(...ordered.map((thread) => {
    const item = node("li");
    const button = node("button", thread.title);
    button.type = "button";
    button.append(node("small", thread.project_path));
    button.addEventListener("click", () => openThread(thread.id));
    item.append(button);
    return item;
  }));
  $("no-threads").hidden = !catalogReady || ordered.length > 0;
}

function followLatest(update) {
  const nearBottom = transcript.scrollHeight - transcript.scrollTop - transcript.clientHeight < 72;
  update();
  if (nearBottom) transcript.scrollTop = transcript.scrollHeight;
}

function renderMessages() {
  if (!current) return;
  const messages = [...current.messages.values()].sort((a, b) => a.created_at_ms - b.created_at_ms);
  followLatest(() => {
    $("messages").replaceChildren(...messages.map((message) => {
      const author = message.role === "user" ? "You" : message.role === "agent" ? "Agent" : "System";
      const item = node("li", undefined, `message message-${author.toLowerCase()}`);
      const body = node("div", undefined, message.role === "agent" ? "markdown" : "plain");
      if (message.role === "agent") body.append(markdown(message.body));
      else body.textContent = message.body;
      item.append(node("span", author, "message-author"), body);
      return item;
    }));
    const note = current.loading ? "Loading messages…" : !current.loaded ? "Waiting for connection…" :
      messages.length ? "" : "No messages yet.";
    status($("history-status"), note);
    $("history-status").hidden = !note;
  });
}

function renderTools(tools) {
  $("tool-list").replaceChildren(...tools.map((tool) => {
    const item = node("li", undefined, "tool");
    const title = node("span", tool.title);
    const label = node("span", tool.status, "tool-status");
    label.dataset.status = tool.status;
    item.append(title, label);
    return item;
  }));
  $("tool-list").hidden = tools.length === 0;
}

function renderPermissions(agent, permissions) {
  $("permission-list").replaceChildren(...permissions.map((request) => {
    const card = node("section", undefined, "permission");
    const choices = node("div", undefined, "choices");
    for (const choice of request.choices) {
      const label = choiceLabels.get(choice.kind);
      const button = node("button", label ?? choice.name, "choice");
      button.type = "button";
      button.dataset.request = request.id;
      if (label) {
        button.classList.add(choice.kind.startsWith("allow_") ? "choice-allow" : "choice-reject");
        if (choice.name && choice.name !== label) button.append(node("small", choice.name));
      }
      button.addEventListener("click", () => answer(agent, request.id, choice.id));
      choices.append(button);
    }
    card.append(node("h3", request.title));
    if (request.detail) card.append(node("pre", request.detail));
    card.append(choices);
    return card;
  }));
  $("approvals").hidden = permissions.length === 0;
}

function activeAgent() {
  return [...agents.values()].find(({ session }) => session.thread_id === current?.id);
}

function review(agent) {
  if (current?.id !== agent.session.thread_id) openThread(agent.session.thread_id);
  reviewTarget = agent.session.id;
  scheduleRender();
}

function renderAgent() {
  renderFrame = undefined;
  const agent = activeAgent();
  const state = agent?.state;
  const busy = Boolean(state?.busy);
  const canAct = connected && catalogReady && !catalogUpdates;
  const working = actions.has(current?.id);
  const agentReady = canAct && state && !agent.updates && !working;
  const pending = [...agents.values()].filter((entry) => entry.state?.permissions.length);
  const count = pending.reduce((total, entry) => total + entry.state.permissions.length, 0);
  const next = pending.find((entry) => entry === agent) ?? pending[0];
  $("approval-banner").hidden = count === 0;
  const waiting = count === 1 ? "Approval needed" : `${count} approvals needed`;
  const waitingThread = threads.get(next?.session.thread_id)?.title;
  status($("approval-count"), waitingThread ? `${waiting} · ${waitingThread}` : waiting);
  $("review-approvals").disabled = !next || !threads.has(next.session.thread_id);

  if (!current) return;
  const label = !connected ? "Waiting for connection…" :
    !canAct || agent?.updates || (agent && !state) ? "Syncing session…" :
    working ? "Updating session…" : !state ? "No agent session" :
      state.permissions.length ? "Waiting for approval" : busy ? "Agent is working…" : "Agent is ready";
  status($("agent-status"), label);
  $("start-agent").hidden = Boolean(agent);
  $("start-agent").disabled = !canAct || working;
  $("cancel-turn").hidden = !busy;
  $("cancel-turn").disabled = !agentReady;
  $("stop-agent").hidden = !agent;
  $("stop-agent").disabled = !agentReady;
  $("send").disabled = !agentReady || busy || !draft.value.trim();

  followLatest(() => {
    const text = state?.text ?? "";
    const tools = state?.tools;
    const permissions = state?.permissions;
    if (text !== lastReply) {
      lastReply = text;
      $("live-reply").replaceChildren(markdown(text));
      $("live-reply").hidden = !text;
    }
    if (tools !== lastTools) {
      lastTools = tools;
      renderTools(tools ?? []);
    }
    if (permissions !== lastPermissions) {
      lastPermissions = permissions;
      renderPermissions(agent, permissions ?? []);
    }
    for (const button of $("permission-list").querySelectorAll("button")) {
      button.disabled = !agentReady || actions.has(permissionKey(agent, button.dataset.request));
    }
    status($("turn-outcome"), agent?.outcome ?? "");
    $("turn-outcome").hidden = !agent?.outcome;
    $("live-turn").hidden = !text && !tools?.length && !permissions?.length && !agent?.outcome;
  });

  if (reviewTarget === agent?.session.id && state?.permissions.length) {
    const heading = $("approvals-heading");
    heading.focus({ preventScroll: true });
    heading.scrollIntoView({ block: "start" });
    reviewTarget = null;
  }
}

function scheduleRender() {
  if (renderFrame === undefined) renderFrame = requestAnimationFrame(renderAgent);
}

function openThread(id) {
  if (!threads.has(id) || current?.id === id) return;
  current = { id, messages: new Map(), loaded: false, loading: null };
  draft.value = drafts.get(id) ?? "";
  fail(null);
  show("conversation");
  renderMessages();
  scheduleRender();
  if (connected) syncMessages(current);
}

function closeThread() {
  current = null;
  reviewTarget = null;
  fail(null);
  show("threads");
  renderThreads();
}

function updateMessages(messages, event) {
  if (event.type === "message_added") messages.set(event.message.id, event.message);
  else messages.delete(event.message_id);
}

function recover(error) {
  if (!client.paired || !connected) return;
  fail(error);
  client.restart();
}

async function syncMessages(view) {
  const updates = [];
  view.loading = updates;
  renderMessages();
  try {
    const rows = await api(`/threads/${part(view.id)}/messages`);
    if (current !== view || view.loading !== updates) return;
    view.messages = new Map(rows.map((message) => [message.id, message]));
    for (const event of updates) updateMessages(view.messages, event);
    view.loaded = true;
  } catch (error) {
    if (current !== view || view.loading !== updates) return;
    if (error.status === 404) {
      threads.delete(view.id);
      drafts.delete(view.id);
      closeThread();
    } else recover(error);
  } finally {
    if (current === view && view.loading === updates) {
      view.loading = null;
      renderMessages();
    }
  }
}

function updateCatalog(threadMap, agentMap, event) {
  switch (event.type) {
    case "thread_created":
      threadMap.set(event.thread.id, event.thread);
      return true;
    case "thread_deleted":
      threadMap.delete(event.thread_id);
      for (const [id, agent] of agentMap) {
        if (agent.session.thread_id === event.thread_id) agentMap.delete(id);
      }
      return true;
    case "message_added": {
      const thread = threadMap.get(event.message.thread_id);
      if (!thread || thread.updated_at_ms >= event.message.created_at_ms) return false;
      threadMap.set(thread.id, { ...thread, updated_at_ms: event.message.created_at_ms });
      return true;
    }
    case "session_started": {
      const session = event.session;
      if (session.interface === "agent" && !agentMap.has(session.id)) {
        agentMap.set(session.id, { session, state: null, updates: null });
      }
      break;
    }
    case "session_exited":
      agentMap.delete(event.session_id);
      break;
  }
  return false;
}

async function syncCatalog() {
  // Subscribe first, then replay events delivered while the snapshots load.
  const updates = [];
  catalogUpdates = updates;
  scheduleRender();
  try {
    const [threadRows, sessions] = await Promise.all([api("/threads"), api("/sessions")]);
    if (catalogUpdates !== updates) return;
    threads = new Map(threadRows.map((thread) => [thread.id, thread]));
    const refreshedAgents = new Map();
    for (const session of sessions) {
      updateCatalog(threads, refreshedAgents, { type: "session_started", session });
    }
    for (const event of updates) updateCatalog(threads, refreshedAgents, event);
    // Threads deleted while this client was away take their drafts with them.
    for (const id of drafts.keys()) if (!threads.has(id)) drafts.delete(id);
    // Keep known approvals visible while each surviving session is verified.
    for (const [id, agent] of refreshedAgents) refreshedAgents.set(id, agents.get(id) ?? agent);
    agents = refreshedAgents;
    catalogUpdates = null;
    catalogReady = true;
    if (current && !threads.has(current.id)) closeThread();
    renderThreads();
    for (const agent of agents.values()) syncAgent(agent);
    client.synced();
    fail(null);
    scheduleRender();
  } catch (error) {
    if (catalogUpdates === updates) recover(error);
  }
}

function applyAgentEvent(agent, event) {
  const fresh = event.seq > agent.state.seq;
  if (!applyChange(agent.state, event)) return false;
  if (fresh && event.change.kind === "turn_started") agent.outcome = "";
  if (fresh && event.change.kind === "turn_ended") {
    agent.outcome = event.change.detail || outcomeLabels.get(event.change.outcome) || "";
  }
  return true;
}

const MAX_SYNC_ATTEMPTS = 3;

async function syncAgent(agent, firstEvent) {
  const id = agent.session.id;
  const updates = firstEvent ? [firstEvent] : [];
  agent.updates = updates;
  scheduleRender();
  const stillTracked = () => connected && !catalogUpdates &&
    agents.get(id) === agent && agent.updates === updates;
  try {
    for (let attempt = 1; ; attempt++) {
      const snapshot = await api(`${sessionPath(agent)}/agent`);
      if (!stillTracked()) return;
      agent.state = snapshot;
      agent.outcome = "";
      // The snapshot may already include the end of a turn whose outcome only
      // the buffered event carries.
      const covered = updates.filter((event) => event.seq <= snapshot.seq &&
        (event.change.kind === "turn_started" || event.change.kind === "turn_ended")).pop();
      if (covered?.change.kind === "turn_ended" && !snapshot.busy) {
        agent.outcome = covered.change.detail || outcomeLabels.get(covered.change.outcome) || "";
      }
      const gap = updates.findIndex((event) => !applyAgentEvent(agent, event));
      if (gap === -1) break;
      if (attempt >= MAX_SYNC_ATTEMPTS) throw new Error("Could not sync the agent's state");
      // The update may have arrived after the snapshot was taken.
      updates.splice(0, gap);
    }
  } catch (error) {
    if (!stillTracked()) return;
    // A session can exit between the catalog request and its snapshot.
    if (error.status === 404) agents.delete(id);
    else recover(error);
  } finally {
    if (agent.updates === updates) agent.updates = null;
    scheduleRender();
  }
}

function onStatus(label) {
  connected = label === "Connected";
  status($("status"), label === "Unpaired" ? "Offline" : label);
  $("status").classList.toggle("online", connected);
  if (!connected) {
    catalogUpdates = null;
    if (current) current.loading = null;
    for (const agent of agents.values()) agent.updates = null;
    if (label === "Unpaired") {
      current = null;
      catalogReady = false;
      threads.clear();
      agents.clear();
      drafts.clear();
      reviewTarget = null;
      draft.value = "";
      for (const id of ["thread-list", "messages", "live-reply", "tool-list", "permission-list"]) {
        $(id).replaceChildren();
      }
      lastReply = lastTools = lastPermissions = undefined;
      show("unpaired");
    } else {
      renderMessages();
    }
  }
  scheduleRender();
}

function onEvent(event) {
  switch (event.type) {
    case "ready":
    case "lagged":
      syncCatalog();
      if (current) syncMessages(current);
      break;
    case "agent": {
      if (catalogUpdates) return;
      const agent = agents.get(event.session_id);
      if (!agent) return;
      if (agent.updates) agent.updates.push(event);
      else if (!agent.state || !applyAgentEvent(agent, event)) syncAgent(agent, event);
      scheduleRender();
      break;
    }
    case "message_added":
    case "message_deleted":
      if (current && (event.message?.thread_id ?? event.thread_id) === current.id) {
        current.loading?.push(event);
        updateMessages(current.messages, event);
        renderMessages();
      }
      if (event.type === "message_deleted") break;
      // Message additions also move a thread up in the list.
    case "thread_created":
    case "thread_deleted":
    case "session_started":
    case "session_exited": {
      if (catalogUpdates) {
        catalogUpdates.push(event);
        break;
      }
      const changed = updateCatalog(threads, agents, event);
      if (event.type === "thread_deleted") {
        drafts.delete(event.thread_id);
        if (current?.id === event.thread_id) closeThread();
      }
      if (event.type === "session_started") {
        const agent = agents.get(event.session.id);
        if (agent && !agent.state && !agent.updates) syncAgent(agent);
      }
      if (changed) renderThreads();
      scheduleRender();
      break;
    }
    case "error":
      fail(new Error(event.error.message));
      break;
  }
}

async function act(key, effect) {
  if (!connected || !catalogReady || catalogUpdates || actions.has(key)) return;
  actions.add(key);
  fail(null);
  scheduleRender();
  try {
    await effect();
  } catch (error) {
    fail(error);
  } finally {
    actions.delete(key);
    scheduleRender();
  }
}

async function withActiveAgent(effect) {
  const agent = activeAgent();
  if (!agent?.state || agent.updates) return;
  await act(agent.session.thread_id, () => effect(agent));
}

const permissionKey = (agent, id) => `${agent.session.id}/${id}`;

function answer(agent, id, choiceId) {
  if (!agent || agent !== activeAgent() || agent.updates || actions.has(current.id)) return;
  const isPending = () => agent.state?.permissions.some((request) => request.id === id);
  if (!isPending()) return;
  act(permissionKey(agent, id), async () => {
    await api(`${sessionPath(agent)}/permissions/${part(id)}`, "POST", { choice_id: choiceId });
    if (isPending() && !agent.updates && agents.has(agent.session.id)) await syncAgent(agent);
  });
}

$("back").addEventListener("click", closeThread);
$("review-approvals").addEventListener("click", () => {
  const pending = [...agents.values()].filter((agent) => agent.state?.permissions.length);
  const agent = pending.find((entry) => entry === activeAgent()) ?? pending[0];
  if (agent) review(agent);
});

$("pair-form").addEventListener("submit", async (event) => {
  event.preventDefault();
  const submit = event.submitter;
  if (submit) submit.disabled = true;
  fail(null);
  try {
    await client.pair($("pair-code").value.trim(), $("pair-name").value.trim());
    $("pair-code").value = "";
    show("threads");
  } catch (error) {
    fail(error);
  } finally {
    if (submit) submit.disabled = false;
  }
});

draft.addEventListener("input", () => {
  if (current) drafts.set(current.id, draft.value);
  scheduleRender();
});

$("start-agent").addEventListener("click", () => {
  if (!current || activeAgent()) return;
  const { id } = current;
  act(id, () => api(`/threads/${part(id)}/sessions`, "POST", {
    agent: { kind: "claude" },
    rows: 0,
    cols: 0,
  }));
});

$("cancel-turn").addEventListener("click", () => withActiveAgent((agent) =>
  api(`${sessionPath(agent)}/cancel`, "POST")));

$("stop-agent").addEventListener("click", () => withActiveAgent((agent) =>
  api(sessionPath(agent), "DELETE")));

$("composer").addEventListener("submit", (event) => {
  event.preventDefault();
  const text = draft.value;
  if (!text.trim()) return;
  withActiveAgent(async (agent) => {
    if (agent.state.busy) return;
    await api(`${sessionPath(agent)}/prompt`, "POST", { text });
    const id = agent.session.thread_id;
    if (drafts.get(id) === text) {
      drafts.delete(id);
      if (current?.id === id) draft.value = "";
    }
  });
});

// A scanned QR code uses a fragment so the code never reaches a server log.
const scanned = new URLSearchParams(location.hash.slice(1)).get("pair");
if (scanned) {
  history.replaceState(null, "", location.pathname);
  if (!client.paired) $("pair-code").value = scanned;
}
show(client.paired ? "threads" : "unpaired");
client.connect();
