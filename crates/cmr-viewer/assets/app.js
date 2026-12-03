// cmr viewer. Plain JS, no build step, no network beyond this worker.
// Text from records is always set with textContent, never as HTML.
"use strict";

const state = {
  page: "feed",
  project: "",
  feed: [],
  oldest: null,
  stream: null,
};

const $ = (sel) => document.querySelector(sel);

function el(tag, attrs, ...children) {
  const n = document.createElement(tag);
  for (const [k, v] of Object.entries(attrs || {})) {
    if (v === null || v === undefined || v === false) continue;
    if (k === "class") n.className = v;
    else if (k === "text") n.textContent = v;
    else if (k.startsWith("on")) n.addEventListener(k.slice(2), v);
    else n.setAttribute(k, v === true ? "" : v);
  }
  for (const c of children.flat()) {
    if (c === null || c === undefined) continue;
    n.append(c instanceof Node ? c : document.createTextNode(String(c)));
  }
  return n;
}

async function api(path, opts) {
  const r = await fetch(path, Object.assign({ credentials: "same-origin" }, opts || {}));
  if (r.status === 401) {
    showMessage("Not signed in. Open the viewer with `cmr viewer`, which prints a link with the token.");
    throw new Error("unauthorized");
  }
  if (!r.ok) throw new Error(path + ": HTTP " + r.status);
  const type = r.headers.get("content-type") || "";
  return type.includes("json") ? r.json() : r.text();
}

function q(params) {
  const p = new URLSearchParams();
  for (const [k, v] of Object.entries(params)) if (v !== "" && v !== null && v !== undefined) p.set(k, v);
  const s = p.toString();
  return s ? "?" + s : "";
}

function when(epoch) {
  if (!epoch) return "";
  const d = new Date(epoch);
  return d.toLocaleString(undefined, { dateStyle: "medium", timeStyle: "short" });
}

function main() { return $("#main"); }

function showMessage(text) {
  main().replaceChildren(el("p", { class: "empty", text }));
}

function recordId(item) {
  if (item.kind === "summary") return "S" + item.id;
  if (item.kind === "prompt") return "P" + item.id;
  return String(item.id);
}

function titleOf(item) {
  if (item.kind === "summary") return item.request || item.completed || "Session summary";
  if (item.kind === "prompt") return item.prompt_text || "(private prompt)";
  return item.title || item.subtitle || "(untitled observation)";
}

function card(item, fresh) {
  const badge = item.kind === "observation" ? item.type : item.kind;
  const meta = el("span", { class: "meta" },
    el("span", { class: "badge", text: badge }),
    el("span", { text: "#" + recordId(item) }),
    item.project ? el("span", { text: item.project }) : null,
    el("time", { datetime: new Date(item.epoch || 0).toISOString(), text: when(item.epoch) }),
  );
  const sub = item.kind === "observation" && item.subtitle ? el("div", { class: "muted", text: item.subtitle }) : null;
  const b = el("button", {
    type: "button",
    class: "card" + (fresh ? " fresh" : ""),
    "data-id": recordId(item),
    onclick: () => openRecord(recordId(item)),
  }, el("div", { class: "title", text: titleOf(item) }), sub, meta);
  return el("li", {}, b);
}

// ---- pages ----

async function pageFeed() {
  state.feed = [];
  state.oldest = null;
  const list = el("ul", { class: "list", id: "feed-list", "aria-live": "polite", "aria-relevant": "additions" });
  const more = el("button", { type: "button", onclick: () => loadFeed(list, more) }, "Load older");
  main().replaceChildren(
    el("h2", { text: "Live feed" }),
    el("p", { class: "muted", text: "New observations, summaries and prompts appear here as they are stored." }),
    list,
    el("div", { class: "toolbar" }, more),
  );
  await loadFeed(list, more);
}

async function loadFeed(list, more) {
  const data = await api("api/v1/viewer/feed" + q({ project: state.project, before: state.oldest, limit: 50 }));
  for (const item of data.items) {
    list.append(card(item, false));
    if (state.oldest === null || item.epoch < state.oldest) state.oldest = item.epoch;
  }
  if (!data.items.length) {
    more.disabled = true;
    if (!list.children.length) list.replaceWith(el("p", { class: "empty", text: "Nothing stored yet for this project." }));
  }
}

function onStreamRecord(item) {
  if (state.page !== "feed") return;
  if (state.project && item.project !== state.project && item.merged_into_project !== state.project) return;
  const list = $("#feed-list");
  if (list) list.prepend(card(item, true));
}

async function pageSessions() {
  const data = await api("api/v1/viewer/sessions" + q({ project: state.project, limit: 100 }));
  const list = el("ul", { class: "list" });
  for (const s of data.sessions) {
    const title = s.custom_title || s.user_prompt || s.content_session_id;
    list.append(el("li", {}, el("button", {
      type: "button", class: "card", onclick: () => openSession(s.id),
    },
    el("div", { class: "title", text: title }),
    el("span", { class: "meta" },
      el("span", { class: "badge", text: s.status }),
      el("span", { text: s.project }),
      el("span", { text: s.observation_count + " observations" }),
      el("time", { text: when(s.started_at_epoch) })))));
  }
  main().replaceChildren(el("h2", { text: "Sessions" }),
    data.sessions.length ? list : el("p", { class: "empty", text: "No sessions yet." }));
}

async function pageSearch(initial) {
  const input = el("input", { type: "search", id: "search-input", "aria-label": "Search memory", placeholder: "Words to search for", value: initial || "" });
  const results = el("div", { "aria-live": "polite" });
  const run = async (ev) => {
    if (ev) ev.preventDefault();
    const text = input.value.trim();
    if (!text) { results.replaceChildren(); return; }
    const data = await api("api/v1/viewer/search" + q({ q: text, project: state.project, limit: 50 }));
    const list = el("ul", { class: "list" }, data.items.map((i) => card(i, false)));
    results.replaceChildren(
      el("p", { class: "muted", text: data.items.length + " result(s), " + (data.strategy || "keyword") + " search" }),
      data.items.length ? list : el("p", { class: "empty", text: "No matches." }));
  };
  const form = el("form", { class: "toolbar", role: "search", onsubmit: run }, input, el("button", { type: "submit", class: "primary" }, "Search"));
  main().replaceChildren(el("h2", { text: "Search" }), form, results);
  input.focus();
  if (initial) run();
}

async function pageContext() {
  if (!state.project) {
    showMessage("Choose a project above to see the context a new session in it would start with.");
    return;
  }
  const text = await api("api/v1/viewer/context" + q({ project: state.project }));
  main().replaceChildren(
    el("h2", { text: "Context for " + state.project }),
    el("p", { class: "muted", text: "What SessionStart injects into a new Claude Code session in this project." }),
    el("pre", { text: text || "(empty)" }));
}

async function pageHealth() {
  const [status, overview, queue] = await Promise.all([
    api("api/v1/status"), api("api/v1/viewer/overview"), api("api/v1/viewer/queue"),
  ]);
  const t = overview.totals;
  const qs = status.queue;
  const paused = Object.entries(status.paused || {});
  const providers = el("dl", { class: "grid" },
    el("dt", { text: "Worker" }), el("dd", { text: "pid " + status.pid + ", version " + status.version }),
    el("dt", { text: "Provider chain" }), el("dd", { text: (status.providers || []).join(" → ") || "none" }),
    el("dt", { text: "Busy" }), el("dd", { text: String(status.busy) }),
    el("dt", { text: "Paused" }), el("dd", { class: paused.length ? "warn" : "ok",
      text: paused.length ? paused.map(([k, until]) => k + " until " + when(until)).join(", ") : "no" }),
    el("dt", { text: "Embedder" }), el("dd", { text: status.embedder || "off" }),
    el("dt", { text: "Waiting for a vector" }), el("dd", { text: status.embed_backlog < 0 ? "-" : String(status.embed_backlog) }),
    el("dt", { text: "Queue" }), el("dd", { class: qs.failed ? "bad" : "ok",
      text: qs.pending + " pending, " + qs.processing + " processing, " + qs.failed + " failed" }),
    el("dt", { text: "Stored" }), el("dd", { text: t.sessions + " sessions, " + t.observations + " observations, " + t.summaries + " summaries, " + t.prompts + " prompts" }),
  );
  const notes = (status.notes || []).map((n) => el("li", { text: n }));
  const rows = queue.items.map((i) => el("tr", {},
    el("td", { text: String(i.id) }), el("td", { text: i.status }), el("td", { text: i.kind }),
    el("td", { text: String(i.attempts) }), el("td", { text: i.what || "" }), el("td", { text: i.last_error || "" }),
    el("td", {}, i.status === "failed" ? el("button", { type: "button", onclick: () => retry([i.id]) }, "Retry") : null)));
  const failed = queue.items.filter((i) => i.status === "failed").map((i) => i.id);
  main().replaceChildren(
    el("h2", { text: "Queue and providers" }), providers,
    notes.length ? el("ul", {}, notes) : null,
    el("h2", { text: "Open and failed items" }),
    rows.length ? el("table", {},
      el("thead", {}, el("tr", {}, ["Id", "Status", "Kind", "Attempts", "What", "Last error", ""].map((h) => el("th", { scope: "col", text: h })))),
      el("tbody", {}, rows)) : el("p", { class: "empty", text: "The queue is empty." }),
    failed.length ? el("div", { class: "toolbar" }, el("button", { type: "button", onclick: () => retry(failed) }, "Retry all failed")) : null);
}

async function retry(ids) {
  await api("api/v1/viewer/queue/retry", {
    method: "POST", headers: { "content-type": "application/json" }, body: JSON.stringify({ ids }),
  });
  pageHealth();
}

async function pageSettings() {
  const text = await api("api/v1/viewer/settings");
  main().replaceChildren(el("h2", { text: "Settings" }),
    el("p", { class: "muted", text: "Read-only. Change settings in config.toml or with `cmr config set`, then restart the worker." }),
    el("pre", { text }));
}

async function pageLogs() {
  const text = await api("api/v1/viewer/logs" + q({ n: 300 }));
  const pre = el("pre", { text: text || "(empty)" });
  main().replaceChildren(el("h2", { text: "Worker log" }),
    el("div", { class: "toolbar" }, el("button", { type: "button", onclick: pageLogs }, "Refresh")), pre);
}

// ---- detail ----

function field(name, value) {
  if (value === null || value === undefined || value === "" || (Array.isArray(value) && !value.length)) return [];
  const body = Array.isArray(value) ? el("ul", {}, value.map((v) => el("li", { text: String(v) }))) : el("p", { text: String(value) });
  return [el("h3", { text: name }), body];
}

async function openRecord(id) {
  const r = await api("api/v1/viewer/record/" + encodeURIComponent(id));
  const parts = [el("p", { class: "muted", text: "#" + id + " · " + (r.project || "") + " · " + when(r.epoch) })];
  if (r.kind === "observation") {
    parts.push(...field("Type", r.type), ...field("Subtitle", r.subtitle), ...field("Narrative", r.narrative),
      ...field("Facts", r.facts), ...field("Concepts", r.concepts), ...field("Files read", r.files_read),
      ...field("Files changed", r.files_modified), ...field("Text", r.text), ...field("Written by", r.generated_by));
    if (r.tool_events && r.tool_events.length) {
      parts.push(el("h3", { text: "Tool events" }));
      for (const ev of r.tool_events) parts.push(el("pre", { text: ev.tool_name + "\n" + (ev.tool_input || "") + "\n---\n" + (ev.tool_response || "") }));
    }
  } else if (r.kind === "summary") {
    parts.push(...field("Request", r.request), ...field("Investigated", r.investigated), ...field("Learned", r.learned),
      ...field("Completed", r.completed), ...field("Next steps", r.next_steps), ...field("Notes", r.notes),
      ...field("Files read", r.files_read), ...field("Files edited", r.files_edited));
  } else {
    parts.push(...field("Prompt #" + r.prompt_number, r.prompt_text));
  }
  showDialog(titleOf(r), parts);
}

async function openSession(id) {
  const d = await api("api/v1/viewer/session/" + id);
  const s = d.session;
  const items = [];
  for (const p of d.prompts) if (!p.is_private) items.push(Object.assign({ kind: "prompt", epoch: p.created_at_epoch }, p));
  for (const o of d.observations) items.push(Object.assign({ kind: "observation", epoch: o.created_at_epoch }, o));
  for (const x of d.summaries) items.push(Object.assign({ kind: "summary", epoch: x.created_at_epoch }, x));
  items.sort((a, b) => a.epoch - b.epoch);
  const list = el("ul", { class: "list" }, items.map((i) => card(i, false)));
  showDialog(s.custom_title || s.user_prompt || "Session " + s.id, [
    el("dl", { class: "grid" },
      el("dt", { text: "Project" }), el("dd", { text: s.project }),
      el("dt", { text: "Status" }), el("dd", { text: s.status }),
      el("dt", { text: "Started" }), el("dd", { text: when(s.started_at_epoch) }),
      el("dt", { text: "Claude Code session" }), el("dd", { text: s.content_session_id })),
    items.length ? list : el("p", { class: "empty", text: "No records in this session." }),
  ]);
}

function showDialog(title, children) {
  const dlg = $("#detail");
  $("#detail-title").textContent = title;
  $("#detail-body").replaceChildren(...children);
  if (!dlg.open) dlg.showModal();
  $("#detail-close").focus();
}

// ---- navigation ----

const pages = {
  feed: pageFeed, sessions: pageSessions, search: pageSearch, context: pageContext,
  health: pageHealth, settings: pageSettings, logs: pageLogs,
};

async function go(page, focusTab) {
  state.page = page;
  for (const t of document.querySelectorAll('[role="tab"]')) {
    const on = t.dataset.page === page;
    t.setAttribute("aria-selected", on ? "true" : "false");
    t.tabIndex = on ? 0 : -1;
    if (on) {
      main().setAttribute("aria-labelledby", t.id);
      if (focusTab) t.focus();
    }
  }
  try { localStorage.setItem("cmr.page", page); } catch (_) { /* storage may be off */ }
  try { await pages[page](); } catch (e) { if (e.message !== "unauthorized") showMessage("Could not load: " + e.message); }
}

function moveInList(step) {
  const cards = Array.from(main().querySelectorAll(".card"));
  if (!cards.length) return;
  let i = cards.indexOf(document.activeElement);
  i = i < 0 ? 0 : Math.min(cards.length - 1, Math.max(0, i + step));
  cards[i].focus();
  cards[i].scrollIntoView({ block: "nearest" });
}

function setTheme(theme) {
  if (theme) document.documentElement.dataset.theme = theme;
  else delete document.documentElement.dataset.theme;
  $("#theme").setAttribute("aria-pressed", theme === "dark" ? "true" : "false");
  $("#theme").textContent = theme ? (theme === "dark" ? "Dark" : "Light") : "Theme: system";
  try { theme ? localStorage.setItem("cmr.theme", theme) : localStorage.removeItem("cmr.theme"); } catch (_) { /* ignore */ }
}

function cycleTheme() {
  const cur = document.documentElement.dataset.theme;
  setTheme(cur === undefined ? "dark" : cur === "dark" ? "light" : null);
}

document.addEventListener("keydown", (ev) => {
  const typing = /^(INPUT|SELECT|TEXTAREA)$/.test(document.activeElement.tagName);
  if (ev.key === "Escape") return; // <dialog> closes itself
  if (typing || ev.metaKey || ev.ctrlKey || ev.altKey || $("#detail").open) return;
  const names = Object.keys(pages);
  if (/^[1-7]$/.test(ev.key)) { ev.preventDefault(); go(names[Number(ev.key) - 1], true); }
  else if (ev.key === "/") { ev.preventDefault(); go("search"); }
  else if (ev.key === "j") { ev.preventDefault(); moveInList(1); }
  else if (ev.key === "k") { ev.preventDefault(); moveInList(-1); }
  else if (ev.key === "t") { cycleTheme(); }
});

$("#tabs").addEventListener("keydown", (ev) => {
  const tabs = Array.from(document.querySelectorAll('[role="tab"]'));
  const i = tabs.indexOf(document.activeElement);
  if (i < 0) return;
  let n = null;
  if (ev.key === "ArrowRight") n = (i + 1) % tabs.length;
  else if (ev.key === "ArrowLeft") n = (i - 1 + tabs.length) % tabs.length;
  else if (ev.key === "Home") n = 0;
  else if (ev.key === "End") n = tabs.length - 1;
  if (n !== null) { ev.preventDefault(); go(tabs[n].dataset.page, true); }
});
for (const t of document.querySelectorAll('[role="tab"]')) t.addEventListener("click", () => go(t.dataset.page));
$("#detail-close").addEventListener("click", () => $("#detail").close());
$("#theme").addEventListener("click", cycleTheme);
$("#project").addEventListener("change", (ev) => {
  state.project = ev.target.value;
  try { localStorage.setItem("cmr.project", state.project); } catch (_) { /* ignore */ }
  go(state.page);
});

// ---- live stream ----

function connect() {
  const live = $("#live");
  const es = new EventSource("stream");
  state.stream = es;
  es.onopen = () => { live.textContent = "live"; live.className = "live on"; };
  es.onerror = () => { live.textContent = "reconnecting"; live.className = "live off"; };
  for (const name of ["new_observation", "new_summary", "new_prompt"]) {
    es.addEventListener(name, (ev) => onStreamRecord(JSON.parse(ev.data)));
  }
  es.addEventListener("processing_status", (ev) => {
    const s = JSON.parse(ev.data);
    live.textContent = "live · queue " + s.pending + " pending" + (s.failed ? ", " + s.failed + " failed" : "");
  });
}

async function init() {
  let theme = null, page = "feed", project = "";
  try {
    theme = localStorage.getItem("cmr.theme");
    page = localStorage.getItem("cmr.page") || "feed";
    project = localStorage.getItem("cmr.project") || "";
  } catch (_) { /* ignore */ }
  setTheme(theme);
  try {
    const o = await api("api/v1/viewer/overview");
    const sel = $("#project");
    sel.replaceChildren(el("option", { value: "", text: "All projects" }),
      ...o.projects.map((p) => el("option", { value: p.name, text: p.name + " (" + p.observations + ")" })));
    if (o.projects.some((p) => p.name === project)) { sel.value = project; state.project = project; }
  } catch (_) { return; }
  connect();
  go(pages[page] ? page : "feed");
}

init();
