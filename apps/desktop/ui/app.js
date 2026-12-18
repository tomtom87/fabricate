// Fabricate desktop UI. ES module loaded by index.html; all data shaping
// goes through the pure helpers in lib.js. No timers, no network: the only
// I/O is the Tauri invoke bridge, driven by user actions.

import {
  projectBadge,
  floorModel,
  reviewQueue,
  graphModel,
  configRows,
  diffPreview,
  parseValue,
  pluginRows,
  probeModel,
  checkModel,
  onboardModel,
} from "./lib.js";

const SVG_NS = "http://www.w3.org/2000/svg";
const invoke = window.__TAURI__?.core?.invoke;

const state = {
  registryPath: null,
  projects: null,
  activeProject: null, // null = the registry's selected project
  view: "floor",
  status: null,
  graph: null,
  graphLevel: "crate",
  config: null,
  plugins: null,
  review: null, // {ticket, kind, brief, shareable, note, result, loaded}
  configForm: { preview: null, previewKey: null, previewValue: null },
  wizard: { probe: null, onboard: null, onboarded: false, check: null },
};

// ---------------------------------------------------------------------------
// DOM helpers (textContent only; no innerHTML of data)
// ---------------------------------------------------------------------------

function el(tag, attrs = {}, ...children) {
  const node = document.createElement(tag);
  for (const [k, v] of Object.entries(attrs)) {
    if (k === "class") node.className = v;
    else if (k === "value") node.value = v;
    else if (k === "checked") node.checked = !!v;
    else if (k === "disabled") node.disabled = !!v;
    else if (k.startsWith("on") && typeof v === "function")
      node.addEventListener(k.slice(2), v);
    else if (v !== null && v !== undefined && v !== false)
      node.setAttribute(k, String(v));
  }
  for (const c of children) {
    if (c === null || c === undefined || c === false) continue;
    node.append(c.nodeType ? c : document.createTextNode(String(c)));
  }
  return node;
}

function svgEl(tag, attrs = {}, ...children) {
  const node = document.createElementNS(SVG_NS, tag);
  for (const [k, v] of Object.entries(attrs)) {
    if (v !== null && v !== undefined) node.setAttribute(k, String(v));
  }
  for (const c of children) {
    if (c === null || c === undefined) continue;
    node.append(c.nodeType ? c : document.createTextNode(String(c)));
  }
  return node;
}

// ---------------------------------------------------------------------------
// invoke wrapper
// ---------------------------------------------------------------------------

async function call(cmd, args) {
  if (!invoke) return null;
  try {
    return await invoke(cmd, args);
  } catch (err) {
    showError(err instanceof Error ? err.message : String(err));
    return null;
  }
}

function showError(message) {
  document.getElementById("error-text").textContent = message;
  document.getElementById("error-banner").classList.remove("hidden");
}

// ---------------------------------------------------------------------------
// data loading
// ---------------------------------------------------------------------------

async function loadRegistry() {
  state.registryPath = await call("gui_registry_path", {});
  document.getElementById("registry-path").textContent =
    state.registryPath?.path ?? "";
}

async function loadProjects() {
  state.projects = await call("gui_list_projects", {});
  renderSidebar();
}

async function loadStatus() {
  state.status = await call("gui_project_status", {
    project: state.activeProject,
  });
}

async function loadGraph() {
  state.graph = await call("gui_code_graph", {
    project: state.activeProject,
    level: state.graphLevel,
  });
}

async function loadConfig() {
  state.config = await call("gui_get_config", {
    project: state.activeProject,
  });
  state.plugins = await call("gui_list_plugins", {
    project: state.activeProject,
  });
}

async function refreshView() {
  if (state.view === "floor" || state.view === "review") {
    await loadStatus();
    if (state.view === "floor") renderFloor();
    else renderReview();
  } else if (state.view === "graph") {
    await loadGraph();
    renderGraph();
  } else if (state.view === "config") {
    await loadConfig();
    renderConfig();
  } else if (state.view === "wizard") {
    renderWizard();
  }
}

// ---------------------------------------------------------------------------
// sidebar
// ---------------------------------------------------------------------------

function renderSidebar() {
  const list = document.getElementById("project-list");
  list.replaceChildren();
  const projects = (state.projects && state.projects.projects) || [];
  const activeName = state.activeProject ?? (state.projects && state.projects.selected) ?? null;

  if (projects.length === 0) {
    list.append(el("p", { class: "empty" }, "No projects registered."));
  }
  for (const p of projects) {
    const badge = projectBadge(p);
    const name = el("span", { class: "project-name" }, p.name ?? "");
    const remove = el(
      "button",
      { class: "remove-btn", type: "button", title: `Remove ${p.name}` },
      "\u00d7",
    );
    remove.addEventListener("click", (e) => {
      e.stopPropagation();
      removeProject(p.name);
    });
    const item = el(
      "div",
      { class: "project" + (p.name === activeName ? " active" : "") },
      name,
      el("span", { class: `badge tone-${badge.tone}` }, badge.label),
      remove,
    );
    item.addEventListener("click", () => selectProject(p.name));
    list.append(item);
  }
}

async function selectProject(name) {
  state.activeProject = name;
  state.review = null;
  await call("gui_use_project", { name });
  await loadProjects();
  await refreshView();
}

async function removeProject(name) {
  if (!window.confirm(`Remove project "${name}"?`)) return;
  await call("gui_remove_project", { name });
  if (state.activeProject === name) state.activeProject = null;
  await loadProjects();
  await refreshView();
}

async function addProject(name, config) {
  await call("gui_add_project", { name, config });
  await loadProjects();
}

// ---------------------------------------------------------------------------
// Factory Floor
// ---------------------------------------------------------------------------

function coverageBar(m) {
  if (m.coveragePercent === null) {
    return el(
      "div",
      { class: "coverage" },
      el("span", { class: "coverage-label" }, "Coverage: no data yet"),
    );
  }
  const pct = m.coveragePercent;
  const min = m.coverageMin;
  const ok = min === null || pct >= min;
  const bar = svgEl(
    "svg",
    {
      class: "coverage-svg",
      viewBox: "0 0 100 10",
      preserveAspectRatio: "none",
      role: "img",
      "aria-label": `coverage ${pct}%`,
    },
    svgEl("rect", {
      class: "coverage-track",
      x: 0,
      y: 0,
      width: 100,
      height: 10,
    }),
    svgEl("rect", {
      class: `coverage-fill ${ok ? "ok" : "warn"}`,
      x: 0,
      y: 0,
      width: Math.max(0, Math.min(100, pct)),
      height: 10,
    }),
  );
  if (min !== null) {
    bar.append(
      svgEl("line", {
        class: "coverage-min",
        x1: Math.max(0, Math.min(100, min)),
        y1: 0,
        x2: Math.max(0, Math.min(100, min)),
        y2: 10,
      }),
    );
  }
  return el(
    "div",
    { class: "coverage" },
    el(
      "span",
      { class: "coverage-label" },
      `Coverage ${pct}%` + (min !== null ? ` (minimum ${min}%)` : ""),
    ),
    bar,
  );
}

function renderFloor() {
  const main = document.getElementById("main");
  main.replaceChildren();
  const m = floorModel(state.status);

  main.append(
    el(
      "header",
      { class: "view-header" },
      el("h2", {}, m.factory ?? "Factory"),
      el("div", { class: "view-sub" }, `${m.repo} · version ${m.version ?? "—"}`),
    ),
  );

  if (m.attention.length > 0) {
    const banner = el("div", { class: "attention" }, el("strong", {}, "Needs your attention"));
    for (const a of m.attention) {
      banner.append(el("div", { class: "attention-line" }, a.text));
    }
    main.append(banner);
  }

  main.append(coverageBar(m));

  const counts = [
    ["Open", m.counts.open],
    ["In progress", m.counts.in_progress],
    ["Awaiting PM", m.counts.awaiting_pm],
    ["Held gates", m.counts.held_gates],
    ["Escalated", m.counts.escalated],
    ["Closed", m.counts.closed],
  ];
  const countsRow = el("div", { class: "counts" });
  for (const [label, value] of counts) {
    countsRow.append(
      el(
        "div",
        { class: "count" },
        el("span", { class: "count-value" }, String(value)),
        el("span", { class: "count-label" }, label),
      ),
    );
  }
  main.append(countsRow);

  const totalOpen = m.lanes.reduce((s, l) => s + l.tickets.length, 0);
  if (totalOpen === 0) {
    main.append(el("p", { class: "empty" }, "No open tickets — the floor is quiet."));
  } else {
    const lanes = el("div", { class: "lanes" });
    for (const lane of m.lanes) {
      const laneEl = el(
        "div",
        { class: "lane" },
        el(
          "div",
          { class: "lane-head" },
          el("span", { class: "lane-label" }, lane.label),
          el("span", { class: "lane-meta" }, `median ${lane.medianText}`),
        ),
      );
      if (lane.tickets.length === 0) {
        laneEl.append(el("div", { class: "lane-empty" }, "—"));
      }
      for (const t of lane.tickets) {
        const card = el("div", { class: "card" });
        card.append(
          el(
            "div",
            { class: "card-top" },
            el("span", { class: "card-ticket" }, t.ticket),
            t.overdue ? el("span", { class: "badge tone-bad" }, "overdue") : null,
          ),
        );
        if (t.title) card.append(el("div", { class: "card-title" }, t.title));
        card.append(el("div", { class: "card-eta" }, `ETA ${t.etaText}`));
        for (const f of t.flags) card.append(el("div", { class: "card-flag" }, f));
        laneEl.append(card);
      }
      lanes.append(laneEl);
    }
    main.append(lanes);
  }

  if (m.failingChecks.length > 0) {
    const fc = el("div", { class: "failing" }, el("h3", {}, "Failing checks"));
    const ul = el("ul");
    for (const f of m.failingChecks) {
      ul.append(el("li", {}, `${f.ticket} · ${f.check}: ${f.text}`));
    }
    fc.append(ul);
    main.append(fc);
  }
}

// ---------------------------------------------------------------------------
// Review & Gates
// ---------------------------------------------------------------------------

function preserveReviewNote() {
  if (state.review) {
    const ta = document.getElementById("review-note");
    if (ta) state.review.note = ta.value;
  }
}

function renderReview() {
  const main = document.getElementById("main");
  main.replaceChildren();
  main.append(el("h2", {}, "Review & Gates"));

  const queue = reviewQueue(state.status);
  const layout = el("div", { class: "review-layout" });
  const list = el("div", { class: "review-list" });

  if (queue.length === 0) {
    list.append(el("p", { class: "empty" }, "Nothing is waiting for you."));
  }
  for (const item of queue) {
    const active =
      state.review &&
      state.review.ticket === item.ticket &&
      state.review.kind === item.kind;
    const row = el(
      "button",
      { class: "review-item" + (active ? " active" : ""), type: "button" },
      el(
        "span",
        { class: `kind-tag kind-${item.kind}` },
        item.kind === "pm" ? "PM" : "Gate",
      ),
      el("span", { class: "review-text" }, item.text),
    );
    row.addEventListener("click", () => selectReview(item));
    list.append(row);
  }

  layout.append(list, el("div", { class: "review-detail", id: "review-detail" }));
  main.append(layout);
  renderReviewDetail();
}

function resultText(kind, res) {
  if (!res) return "No result returned.";
  if (kind === "pm") {
    let t = `Recorded "${res.decision ?? ""}" for ${res.ticket ?? ""}.`;
    if (res.post_error) t += ` The GitHub comment failed: ${res.post_error}`;
    else if (res.posted) t += ` Posted as ${res.posted}.`;
    return t;
  }
  return `Recorded gate outcome for ${res.ticket ?? ""}.`;
}

function renderReviewDetail() {
  const wrap = document.getElementById("review-detail");
  if (!wrap) return;
  wrap.replaceChildren();
  const r = state.review;
  if (!r) {
    wrap.append(
      el("p", { class: "empty" }, "Select an item from the list to see its briefing."),
    );
    return;
  }

  if (r.kind === "pm") {
    wrap.append(el("h3", {}, `Briefing — ${r.ticket}`));
    let briefText;
    if (!r.loaded) briefText = "Loading briefing…";
    else if (r.brief && typeof r.brief.briefing === "string")
      briefText = r.brief.briefing;
    else briefText = "No briefing available.";
    wrap.append(el("pre", { class: "briefing" }, briefText));

    const share = el(
      "label",
      { class: "share" },
      el("input", { type: "checkbox", checked: r.shareable }),
      el("span", {}, "Shareable"),
    );
    share.querySelector("input").addEventListener("change", (e) =>
      toggleShareable(e.target.checked),
    );
    wrap.append(share);

    wrap.append(
      el(
        "label",
        { class: "note-label" },
        "Note",
        el("textarea", { id: "review-note", rows: "3", value: r.note ?? "" }),
      ),
    );

    const actions = el(
      "div",
      { class: "actions" },
      el("button", { class: "btn ok", type: "button" }, "Approve"),
      el("button", { class: "btn", type: "button" }, "Revise"),
      el("button", { class: "btn", type: "button" }, "Respec"),
    );
    actions.children[0].addEventListener("click", () => decidePm("approve"));
    actions.children[1].addEventListener("click", () => decidePm("revise"));
    actions.children[2].addEventListener("click", () => decidePm("respec"));
    wrap.append(actions);

    if (r.result) wrap.append(el("div", { class: "result" }, resultText("pm", r.result)));
  } else {
    wrap.append(el("h3", {}, `Gate — ${r.ticket}`));
    wrap.append(
      el(
        "label",
        { class: "note-label" },
        "Reason",
        el("textarea", { id: "review-note", rows: "3", value: r.note ?? "" }),
      ),
    );
    const actions = el(
      "div",
      { class: "actions" },
      el("button", { class: "btn ok", type: "button" }, "Pass"),
      el("button", { class: "btn bad", type: "button" }, "Fail"),
    );
    actions.children[0].addEventListener("click", () => resolveGate("pass"));
    actions.children[1].addEventListener("click", () => resolveGate("fail"));
    wrap.append(actions);

    if (r.result)
      wrap.append(el("div", { class: "result" }, resultText("gate", r.result)));
  }
}

async function selectReview(item) {
  state.review = {
    ticket: item.ticket,
    kind: item.kind,
    brief: null,
    shareable: false,
    note: "",
    result: null,
    loaded: false,
  };
  renderReview();
  if (item.kind === "pm") {
    state.review.brief = await call("gui_pm_brief", {
      project: state.activeProject,
      ticket: item.ticket,
      shareable: false,
    });
    state.review.loaded = true;
    renderReviewDetail();
  }
}

async function toggleShareable(shareable) {
  if (!state.review) return;
  preserveReviewNote();
  state.review.shareable = shareable;
  state.review.brief = await call("gui_pm_brief", {
    project: state.activeProject,
    ticket: state.review.ticket,
    shareable,
  });
  renderReviewDetail();
}

async function decidePm(decision) {
  if (!state.review) return;
  const note = document.getElementById("review-note")?.value.trim() ?? "";
  const res = await call("gui_pm_decide", {
    project: state.activeProject,
    ticket: state.review.ticket,
    decision,
    note: note || null,
  });
  state.review.result = res;
  state.review.note = "";
  await loadStatus();
  renderReview();
}

async function resolveGate(outcome) {
  if (!state.review) return;
  const note = document.getElementById("review-note")?.value.trim() ?? "";
  const res = await call("gui_gate_resolve", {
    project: state.activeProject,
    ticket: state.review.ticket,
    outcome,
    note: note || null,
  });
  state.review.result = res;
  state.review.note = "";
  await loadStatus();
  renderReview();
}

// ---------------------------------------------------------------------------
// Code Graph
// ---------------------------------------------------------------------------

function buildGraphSvg(m) {
  const svg = svgEl("svg", {
    class: "graph-svg",
    viewBox: `0 0 ${m.width} ${m.height}`,
    width: m.width,
    height: m.height,
  });

  const defs = svgEl("defs");
  const marker = svgEl("marker", {
    id: "arrowhead",
    viewBox: "0 0 10 10",
    refX: 10,
    refY: 5,
    markerWidth: 8,
    markerHeight: 8,
    orient: "auto",
  });
  marker.append(svgEl("path", { d: "M 0 0 L 10 5 L 0 10 z", class: "arrowhead" }));
  defs.append(marker);
  svg.append(defs);

  for (const e of m.edges) {
    svg.append(
      svgEl("line", {
        class: "edge" + (e.kind === "contains" ? " contains" : ""),
        x1: e.x1,
        y1: e.y1,
        x2: e.x2,
        y2: e.y2,
        "marker-end": "url(#arrowhead)",
      }),
    );
  }

  for (const n of m.nodes) {
    const g = svgEl("g", { class: "node" });
    const title = svgEl("title");
    title.textContent = `${n.id}\n${n.path}`;
    g.append(
      svgEl("rect", {
        class: "node-rect",
        x: n.x,
        y: n.y,
        width: n.w,
        height: n.h,
        rx: 8,
      }),
      svgEl("text", { class: "node-name", x: n.x + 10, y: n.y + n.h / 2 }, n.name),
      svgEl("text", {
        class: "node-badge",
        x: n.x + n.w - 10,
        y: n.y + n.h / 2,
        "text-anchor": "end",
      }, n.badge),
      title,
    );
    svg.append(g);
  }

  return svg;
}

function renderGraph() {
  const main = document.getElementById("main");
  main.replaceChildren();
  main.append(el("h2", {}, "Code Graph"));

  const toggle = el("div", { class: "graph-toggle" });
  const crateBtn = el(
    "button",
    {
      class: "toggle-btn" + (state.graphLevel === "crate" ? " active" : ""),
      type: "button",
    },
    "Crates & packages",
  );
  const moduleBtn = el(
    "button",
    {
      class: "toggle-btn" + (state.graphLevel === "module" ? " active" : ""),
      type: "button",
    },
    "Modules",
  );
  crateBtn.addEventListener("click", () => setGraphLevel("crate"));
  moduleBtn.addEventListener("click", () => setGraphLevel("module"));
  toggle.append(crateBtn, moduleBtn);
  main.append(toggle);

  if (state.graph && state.graph.error) {
    main.append(el("div", { class: "attention" }, state.graph.error));
    return;
  }

  const m = graphModel(state.graph, state.graphLevel);

  // Language legend with per-language node counts (badges from the model).
  const counts = {};
  const badgeByLang = {};
  for (const n of m.nodes) {
    counts[n.language] = (counts[n.language] ?? 0) + 1;
    if (!(n.language in badgeByLang)) badgeByLang[n.language] = n.badge;
  }
  const legend = el("div", { class: "legend" });
  for (const lang of Object.keys(counts).sort()) {
    legend.append(
      el(
        "span",
        { class: "legend-item" },
        el("span", { class: "lang-badge" }, badgeByLang[lang] ?? "?"),
        el("span", {}, `${lang} (${counts[lang]})`),
      ),
    );
  }
  main.append(legend);

  if (m.nodes.length === 0) {
    main.append(el("p", { class: "empty" }, "No nodes to draw."));
    return;
  }
  main.append(el("div", { class: "graph-scroll" }, buildGraphSvg(m)));
}

async function setGraphLevel(level) {
  if (state.graphLevel === level) return;
  state.graphLevel = level;
  await loadGraph();
  renderGraph();
}

// ---------------------------------------------------------------------------
// Config & Plugins
// ---------------------------------------------------------------------------

function renderConfigTable() {
  const wrap = document.getElementById("config-table-wrap");
  if (!wrap) return;
  wrap.replaceChildren();
  const rows = configRows(state.config);
  if (rows.length === 0) {
    wrap.append(el("p", { class: "empty" }, "No configuration loaded."));
    return;
  }
  const table = el(
    "table",
    {},
    el("thead", {}, el("tr", {}, el("th", {}, "Key"), el("th", {}, "Value"))),
  );
  const tbody = el("tbody");
  for (const r of rows) {
    tbody.append(
      el(
        "tr",
        {},
        el("td", { class: "key" }, r.key),
        el("td", { class: "value" }, r.value),
      ),
    );
  }
  table.append(tbody);
  wrap.append(table);
}

function renderConfigDiff() {
  const diff = document.getElementById("config-diff");
  if (!diff) return;
  diff.replaceChildren();
  const p = state.configForm;
  const lines = p.preview ? diffPreview(p.preview) : [];
  if (lines.length === 0) {
    diff.classList.add("hidden");
    return;
  }
  for (const line of lines) {
    const cls = line.sign === "+" ? "add" : line.sign === "-" ? "del" : "ctx";
    const prefix = line.sign === " " ? "  " : line.sign + " ";
    diff.append(el("span", { class: `diff-line ${cls}` }, prefix + line.text));
  }
  diff.classList.remove("hidden");
}

function updateApplyEnabled() {
  const applyBtn = document.getElementById("cfg-apply");
  const keyInput = document.getElementById("cfg-key");
  const valueInput = document.getElementById("cfg-value");
  if (!applyBtn || !keyInput || !valueInput) return;
  const key = keyInput.value.trim();
  const value = parseValue(valueInput.value);
  const p = state.configForm;
  const same =
    p.previewKey !== null &&
    p.previewKey === key &&
    JSON.stringify(p.previewValue) === JSON.stringify(value);
  applyBtn.disabled = !same;
}

function renderConfigForm() {
  const form = el("div", { class: "config-form" });
  form.append(
    el(
      "div",
      { class: "config-form-row" },
      el(
        "label",
        { class: "field" },
        "Key",
        el("input", {
          id: "cfg-key",
          type: "text",
          autocomplete: "off",
          placeholder: "e.g. webhook.seen_limit",
        }),
      ),
      el(
        "label",
        { class: "field" },
        "Value",
        el("input", {
          id: "cfg-value",
          type: "text",
          autocomplete: "off",
          placeholder: "e.g. 2000",
        }),
      ),
    ),
    el(
      "div",
      { class: "actions" },
      el("button", { class: "btn", id: "cfg-preview", type: "button" }, "Preview"),
      el("button", { class: "btn ok", id: "cfg-apply", type: "button", disabled: true }, "Apply"),
    ),
    el("div", { class: "diff hidden", id: "config-diff" }),
    el("div", { class: "result hidden", id: "config-result" }),
  );

  document.getElementById("cfg-preview").addEventListener("click", previewConfig);
  document.getElementById("cfg-apply").addEventListener("click", applyConfig);
  document.getElementById("cfg-key").addEventListener("input", updateApplyEnabled);
  document.getElementById("cfg-value").addEventListener("input", updateApplyEnabled);
  return form;
}

function showConfigResult(text) {
  const r = document.getElementById("config-result");
  if (!r) return;
  r.textContent = text;
  r.classList.remove("hidden");
}

async function previewConfig() {
  const key = document.getElementById("cfg-key").value.trim();
  const value = parseValue(document.getElementById("cfg-value").value);
  const res = await call("gui_set_config", {
    project: state.activeProject,
    key,
    value,
    dryRun: true,
  });
  state.configForm.preview = res;
  state.configForm.previewKey = key;
  state.configForm.previewValue = value;
  renderConfigDiff();
  updateApplyEnabled();
}

async function applyConfig() {
  const key = document.getElementById("cfg-key").value.trim();
  const value = parseValue(document.getElementById("cfg-value").value);
  const res = await call("gui_set_config", {
    project: state.activeProject,
    key,
    value,
    dryRun: false,
  });
  if (res === null) {
    showConfigResult("Apply failed — see the error banner.");
    return;
  }
  state.config = await call("gui_get_config", { project: state.activeProject });
  state.plugins = await call("gui_list_plugins", { project: state.activeProject });
  renderConfigTable();
  renderPlugins();
  showConfigResult(`Applied ${key}.`);
  state.configForm.preview = null;
  state.configForm.previewKey = null;
  state.configForm.previewValue = null;
  renderConfigDiff();
  updateApplyEnabled();
}

function renderPlugins() {
  const wrap = document.getElementById("plugins-wrap");
  if (!wrap) return;
  wrap.replaceChildren();
  const rows = pluginRows(state.plugins);
  if (rows.length === 0) {
    wrap.append(el("p", { class: "empty" }, "No plugins configured."));
    return;
  }
  const table = el(
    "table",
    {},
    el(
      "thead",
      {},
      el(
        "tr",
        {},
        el("th", {}, "Name"),
        el("th", {}, "Kind"),
        el("th", {}, "Source"),
        el("th", {}, "Version"),
        el("th", {}, "Enabled"),
      ),
    ),
  );
  const tbody = el("tbody");
  for (const p of rows) {
    const toggle = el(
      "button",
      { class: "toggle" + (p.enabled ? " on" : ""), type: "button" },
      p.enabled ? "enabled" : "disabled",
    );
    toggle.addEventListener("click", () => togglePlugin(p.name, !p.enabled));
    tbody.append(
      el(
        "tr",
        {},
        el("td", {}, p.name),
        el("td", {}, p.kind),
        el("td", { class: "value" }, p.source),
        el("td", {}, p.version ?? "—"),
        el("td", {}, toggle),
      ),
    );
  }
  table.append(tbody);
  wrap.append(table);
}

async function togglePlugin(name, enabled) {
  const res = await call("gui_set_plugin_enabled", {
    project: state.activeProject,
    name,
    enabled,
  });
  if (res === null) return;
  const plugins = await call("gui_list_plugins", { project: state.activeProject });
  if (plugins !== null) {
    state.plugins = plugins;
    renderPlugins();
  }
}

function renderConfig() {
  const main = document.getElementById("main");
  main.replaceChildren();
  main.append(el("h2", {}, "Config & Plugins"));

  main.append(
    el(
      "div",
      { class: "config-section" },
      el("h3", {}, "Configuration"),
      el("div", { id: "config-table-wrap" }),
    ),
  );
  renderConfigTable();

  const formSection = el(
    "div",
    { class: "config-section" },
    el("h3", {}, "Edit a value"),
    renderConfigForm(),
  );
  main.append(formSection);
  renderConfigDiff();
  updateApplyEnabled();

  main.append(
    el(
      "div",
      { class: "config-section" },
      el("h3", {}, "Plugins"),
      el("div", { id: "plugins-wrap" }),
    ),
  );
  renderPlugins();
}

// ---------------------------------------------------------------------------
// Wizard
// ---------------------------------------------------------------------------

function renderWizardProbe() {
  const wrap = document.getElementById("wiz-probe");
  if (!wrap) return;
  wrap.replaceChildren();
  if (!state.wizard.probe) {
    wrap.append(
      el(
        "p",
        { class: "empty" },
        "Run the probe to see this machine's hardware and tier.",
      ),
    );
    return;
  }
  const m = probeModel(state.wizard.probe);
  if (m.summary) wrap.append(el("p", { class: "view-sub" }, m.summary));

  const table = el(
    "table",
    {},
    el("thead", {}, el("tr", {}, el("th", {}, "Item"), el("th", {}, "Value"))),
  );
  const tbody = el("tbody");
  for (const r of m.rows) {
    tbody.append(
      el("tr", {}, el("td", {}, r.label), el("td", { class: "value" }, r.value)),
    );
  }
  table.append(tbody);
  wrap.append(table);

  if (m.warnings.length > 0) {
    const w = el("div", { class: "attention" }, el("strong", {}, "Warnings"));
    for (const line of m.warnings) {
      w.append(el("div", { class: "attention-line" }, line));
    }
    wrap.append(w);
  }

  if (m.tools.length > 0) {
    const tools = el(
      "table",
      {},
      el(
        "thead",
        {},
        el(
          "tr",
          {},
          el("th", {}, "Tool"),
          el("th", {}, "Found"),
          el("th", {}, "Path"),
        ),
      ),
    );
    const tbody = el("tbody");
    for (const t of m.tools) {
      tbody.append(
        el(
          "tr",
          {},
          el("td", {}, t.name),
          el("td", {}, t.found ? "yes" : "no"),
          el("td", { class: "value" }, t.path ?? "not found"),
        ),
      );
    }
    tools.append(tbody);
    wrap.append(tools);
  }
}

function renderWizardOnboard() {
  const wrap = document.getElementById("wiz-onboard");
  if (!wrap) return;
  wrap.replaceChildren();
  if (!state.wizard.onboard) {
    wrap.append(
      el(
        "p",
        { class: "empty" },
        "Enter a repo to preview or onboard it.",
      ),
    );
    return;
  }
  const m = onboardModel(state.wizard.onboard);
  wrap.append(
    el(
      "p",
      {},
      `${m.title} — config ${m.createdConfig ? "created" : "existing"}: ${m.configPath}`,
    ),
  );
  if (m.configText) wrap.append(el("pre", { class: "briefing" }, m.configText));
  if (state.wizard.onboarded) {
    wrap.append(
      el(
        "div",
        { class: "result" },
        "Onboarded — the project list is up to date.",
      ),
    );
  }
}

function renderWizardCheck() {
  const wrap = document.getElementById("wiz-check");
  if (!wrap) return;
  wrap.replaceChildren();
  if (!state.wizard.check) {
    wrap.append(
      el(
        "p",
        { class: "empty" },
        "Run the checks to see how ready this project is.",
      ),
    );
    return;
  }
  const m = checkModel(state.wizard.check);
  const head = el(
    "div",
    { class: "wizard-verdict" },
    el("span", { class: `badge tone-${m.tone}` }, m.verdict || "unknown"),
  );
  if (m.project) head.append(el("span", { class: "view-sub" }, `project ${m.project}`));
  wrap.append(head);

  const table = el(
    "table",
    {},
    el(
      "thead",
      {},
      el(
        "tr",
        {},
        el("th", {}, "Check"),
        el("th", {}, "Status"),
        el("th", {}, "Detail"),
        el("th", {}, "Hint"),
      ),
    ),
  );
  const tbody = el("tbody");
  for (const c of m.checks) {
    tbody.append(
      el(
        "tr",
        {},
        el("td", {}, c.label),
        el("td", {}, el("span", { class: `badge tone-${c.tone}` }, c.status || "—")),
        el("td", { class: "value" }, c.detail),
        el("td", {}, c.hint),
      ),
    );
  }
  table.append(tbody);
  wrap.append(table);
}

async function runProbe() {
  state.wizard.probe = await call("gui_probe_hardware", {});
  renderWizardProbe();
}

async function runOnboard(dryRun) {
  const name = document.getElementById("wiz-name").value.trim();
  const repoPath = document.getElementById("wiz-repo").value.trim();
  const stateRoot = document.getElementById("wiz-state-root").value.trim();
  if (!name || !repoPath) {
    showError("A project name and a repo path are required.");
    return;
  }
  const res = await call("gui_onboard_repo", {
    name,
    repoPath,
    stateRoot: stateRoot || null,
    dryRun,
  });
  if (res === null) return;
  state.wizard.onboard = res;
  state.wizard.onboarded = !dryRun;
  if (!dryRun) await loadProjects();
  renderWizardOnboard();
}

async function runChecks() {
  state.wizard.check = await call("gui_wizard_check", {
    project: state.activeProject,
  });
  renderWizardCheck();
}

function renderWizard() {
  const main = document.getElementById("main");
  main.replaceChildren();
  main.append(el("h2", {}, "Wizard"));

  main.append(
    el(
      "div",
      { class: "config-section" },
      el("h3", {}, "1. Hardware probe"),
      el(
        "div",
        { class: "actions" },
        el("button", { class: "btn", id: "wiz-probe-btn", type: "button" }, "Probe hardware"),
      ),
      el("div", { id: "wiz-probe" }),
    ),
  );
  document.getElementById("wiz-probe-btn").addEventListener("click", runProbe);

  const form = el(
    "div",
    { class: "config-form" },
    el(
      "label",
      { class: "field" },
      "Project name",
      el("input", {
        id: "wiz-name",
        type: "text",
        autocomplete: "off",
        placeholder: "e.g. myrepo",
      }),
    ),
    el(
      "label",
      { class: "field" },
      "Local repo path",
      el("input", {
        id: "wiz-repo",
        type: "text",
        autocomplete: "off",
        placeholder: "/abs/path/to/repo",
      }),
    ),
    el(
      "label",
      { class: "field" },
      "State root (optional)",
      el("input", {
        id: "wiz-state-root",
        type: "text",
        autocomplete: "off",
        placeholder: "default: .fabricate",
      }),
    ),
    el(
      "div",
      { class: "actions" },
      el("button", { class: "btn", id: "wiz-preview", type: "button" }, "Preview (dry run)"),
      el("button", { class: "btn ok", id: "wiz-onboard-btn", type: "button" }, "Onboard"),
    ),
  );
  document.getElementById("wiz-preview").addEventListener("click", () => runOnboard(true));
  document.getElementById("wiz-onboard-btn").addEventListener("click", () => runOnboard(false));

  main.append(
    el(
      "div",
      { class: "config-section" },
      el("h3", {}, "2. Onboard a repo"),
      form,
      el("div", { id: "wiz-onboard" }),
    ),
  );

  main.append(
    el(
      "div",
      { class: "config-section" },
      el("h3", {}, "3. Readiness check"),
      el(
        "div",
        { class: "actions" },
        el("button", { class: "btn", id: "wiz-check-btn", type: "button" }, "Run checks"),
      ),
      el("div", { id: "wiz-check" }),
    ),
  );
  document.getElementById("wiz-check-btn").addEventListener("click", runChecks);

  renderWizardProbe();
  renderWizardOnboard();
  renderWizardCheck();
}

// ---------------------------------------------------------------------------
// wiring & init
// ---------------------------------------------------------------------------

function switchView(view) {
  state.view = view;
  state.review = null;
  document
    .querySelectorAll("#tabs .tab")
    .forEach((b) => b.classList.toggle("active", b.dataset.view === view));
  refreshView();
}

function init() {
  if (!invoke) {
    document.getElementById("fatal-banner").classList.remove("hidden");
  }
  document.getElementById("error-dismiss").addEventListener("click", () => {
    document.getElementById("error-banner").classList.add("hidden");
  });

  document.querySelectorAll("#tabs .tab").forEach((btn) => {
    btn.addEventListener("click", () => switchView(btn.dataset.view));
  });
  document.getElementById("refresh").addEventListener("click", async () => {
    await loadProjects();
    await refreshView();
  });

  document.getElementById("add-project").addEventListener("submit", async (e) => {
    e.preventDefault();
    const name = document.getElementById("add-name").value.trim();
    const config = document.getElementById("add-config").value.trim();
    if (!name || !config) return;
    await addProject(name, config);
    e.target.reset();
  });

  (async () => {
    await loadRegistry();
    await loadProjects();
    await refreshView();
  })();
}

init();
