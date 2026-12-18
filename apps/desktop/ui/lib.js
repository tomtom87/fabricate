// Pure view-model helpers for the Fabricate desktop UI. No DOM, no Tauri,
// no timers: every function is a plain JSON-in/JSON-out transformation,
// unit-tested in tests/lib.test.mjs.

const HTML_ESCAPES = {
  "&": "&amp;",
  "<": "&lt;",
  ">": "&gt;",
  '"': "&quot;",
  "'": "&#39;",
};

/** Escape the five HTML special characters; null/undefined become "". */
export function escapeHtml(s) {
  if (s === null || s === undefined) return "";
  return String(s).replace(/[&<>"']/g, (c) => HTML_ESCAPES[c]);
}

/**
 * A millisecond span as a short human duration.
 * null/undefined -> "—"; < 1s -> "<1s"; then "45s", "3m 20s", "2h 5m",
 * "3d 4h" (the smaller unit is dropped when it is zero).
 */
export function humanDuration(ms) {
  if (ms === null || ms === undefined) return "—";
  const n = Number(ms);
  if (!Number.isFinite(n) || n < 0) return "—";
  if (n < 1000) return "<1s";
  const s = Math.floor(n / 1000);
  if (s < 60) return `${s}s`;
  const m = Math.floor(s / 60);
  if (m < 60) return s % 60 ? `${m}m ${s % 60}s` : `${m}m`;
  const h = Math.floor(m / 60);
  if (h < 24) return m % 60 ? `${h}h ${m % 60}m` : `${h}h`;
  const d = Math.floor(h / 24);
  return h % 24 ? `${d}d ${h % 24}h` : `${d}d`;
}

/**
 * The portfolio badge of one list_projects_status entry:
 * an error entry is "unavailable" (bad); a status with attention is
 * "needs you" (warn); anything else is "healthy" (ok).
 */
export function projectBadge(entry) {
  if (!entry || entry.error) return { label: "unavailable", tone: "bad" };
  const attention = entry.status && entry.status.attention;
  if (typeof attention === "number" && attention > 0) {
    return { label: "needs you", tone: "warn" };
  }
  return { label: "healthy", tone: "ok" };
}

const PIPELINE = ["ticket", "spec", "plan", "code", "pr", "gate", "pm"];
const STAGE_LABEL = {
  ticket: "Ticket",
  spec: "Spec",
  plan: "Plan",
  code: "Code",
  pr: "PR",
  gate: "Gate",
  pm: "PM",
  other: "Other",
};

function num(v) {
  return typeof v === "number" && Number.isFinite(v) ? v : 0;
}

/**
 * The Factory Floor view of one gui_project_status result
 * ({project, config, status, summary}). Field names are the real
 * project_view JSON: status.tickets.{open,in_progress,awaiting_pm,
 * held_gates,escalated,closed,items[]}, status.timing.{stages[],
 * tickets[]}, status.attention[], status.failing_checks[] and
 * status.coverage.{min_percent, project.percent}.
 */
export function floorModel(statusResult) {
  const status = (statusResult && statusResult.status) || {};
  const t = status.tickets || {};
  const items = Array.isArray(t.items) ? t.items : [];
  const attention = Array.isArray(status.attention) ? status.attention : [];
  const failing = Array.isArray(status.failing_checks) ? status.failing_checks : [];
  const timing = status.timing || {};
  const timingTickets = Array.isArray(timing.tickets) ? timing.tickets : [];
  const timingStages = Array.isArray(timing.stages) ? timing.stages : [];
  const cov = status.coverage || {};

  const counts = {
    open: num(t.open),
    in_progress: num(t.in_progress),
    awaiting_pm: num(t.awaiting_pm),
    held_gates: num(t.held_gates),
    escalated: num(t.escalated),
    closed: num(t.closed),
  };
  const coveragePercent =
    cov.project && typeof cov.project.percent === "number"
      ? cov.project.percent
      : null;
  const coverageMin = typeof cov.min_percent === "number" ? cov.min_percent : null;

  const byTicket = new Map(timingTickets.map((x) => [x.ticket, x]));
  const failingByTicket = new Map();
  for (const f of failing) {
    if (!failingByTicket.has(f.ticket)) failingByTicket.set(f.ticket, []);
    failingByTicket.get(f.ticket).push(f.check);
  }

  const card = (i) => {
    const tt = byTicket.get(i.ticket) || {};
    const flags = [];
    if (Array.isArray(i.active) && i.active.length > 0) flags.push("in progress");
    if (i.pm === "awaiting") flags.push("waiting for your review");
    if (i.gate === "held") flags.push("gate held");
    if (
      i.gate === "escalated" ||
      (typeof i.status === "string" && i.status.endsWith(".escalated"))
    ) {
      flags.push("escalated");
    }
    for (const c of failingByTicket.get(i.ticket) || []) flags.push(`failing: ${c}`);
    return {
      ticket: i.ticket ?? "",
      title: i.title ?? null,
      stage: i.stage ?? null,
      etaText: humanDuration(tt.eta_ms ?? null),
      overdue: tt.overdue === true,
      flags,
    };
  };

  const medianText = (stage) => {
    const s = timingStages.find((x) => x.stage === stage);
    return humanDuration(s && s.median_ms !== undefined ? s.median_ms : null);
  };

  const openItems = items.filter((i) => i.open === true);
  const lanes = PIPELINE.map((stage) => ({
    stage,
    label: STAGE_LABEL[stage],
    medianText: medianText(stage),
    tickets: openItems.filter((i) => i.stage === stage).map(card),
  }));
  const other = openItems.filter((i) => !PIPELINE.includes(i.stage));
  if (other.length > 0) {
    lanes.push({
      stage: "other",
      label: STAGE_LABEL.other,
      medianText: "—",
      tickets: other.map(card),
    });
  }

  const attentionOut = attention.map((a) => ({
    ticket: a.ticket ?? "",
    text: `${a.ticket ?? ""}${a.title ? ` (${a.title})` : ""}: ${a.reason ?? ""}`,
  }));
  const failingOut = failing.map((f) => ({
    ticket: f.ticket ?? "",
    check: f.check ?? "",
    text: f.reason ?? "",
  }));

  const repo =
    status.repo && typeof status.repo.full_name === "string"
      ? status.repo.full_name
      : "—";

  return {
    project: statusResult ? statusResult.project ?? null : null,
    factory: status.factory ?? null,
    version: status.version ?? null,
    repo,
    counts,
    coveragePercent,
    coverageMin,
    lanes,
    attention: attentionOut,
    failingChecks: failingOut,
  };
}

/**
 * The Review & Gates queue of one gui_project_status result: every open
 * ticket awaiting a plant manager decision (kind "pm") and every open
 * ticket with a held gate (kind "gate"), in ticket order.
 */
export function reviewQueue(statusResult) {
  const status = (statusResult && statusResult.status) || {};
  const items = Array.isArray(status.tickets && status.tickets.items)
    ? status.tickets.items
    : [];
  const out = [];
  for (const i of items) {
    if (i.open !== true) continue;
    const head = `${i.ticket ?? ""}${i.title ? ` (${i.title})` : ""}`;
    if (i.pm === "awaiting") {
      out.push({
        ticket: i.ticket ?? "",
        kind: "pm",
        text: `${head}: plant manager decision pending`,
      });
    }
    if (i.gate === "held") {
      out.push({
        ticket: i.ticket ?? "",
        kind: "gate",
        text: `${head}: gate held, waiting for a pass/fail resolve`,
      });
    }
  }
  return out;
}

const LANG_BADGE = { rust: "RS", python: "PY", javascript: "JS", go: "GO" };
const NODE_W = 160;
const NODE_H = 44;
const GAP_X = 60;
const GAP_Y = 24;
const PAD = 20;

/**
 * The Code Graph drawing model of one gui_code_graph result.
 *
 * Nodes get a language badge (rust/python/javascript/go -> RS/PY/JS/GO,
 * anything else -> "?"; Rust nodes carry no language field and count as
 * rust). At level "crate" only crate and package nodes are kept and
 * every edge touching a dropped node goes with it.
 *
 * The layout is a deterministic layered one: columns are the
 * longest-path depth over the non-"contains" edges (relaxed to a fixed
 * point, so cycles terminate), and within a column the rows are sorted
 * by node id. The same input always gives the same coordinates.
 */
export function graphModel(graph, level) {
  const nodes0 = graph && Array.isArray(graph.nodes) ? graph.nodes : [];
  const edges0 = graph && Array.isArray(graph.edges) ? graph.edges : [];
  const languages =
    graph && Array.isArray(graph.languages) ? graph.languages.slice() : [];

  const kept = nodes0.filter(
    (n) =>
      level !== "crate" || n.kind === "crate" || n.kind === "package",
  );
  const ids = new Set(kept.map((n) => n.id));
  const keptEdges = edges0.filter(
    (e) => ids.has(e.from) && ids.has(e.to),
  );

  if (kept.length === 0) {
    return {
      nodes: [],
      edges: [],
      languages,
      counts: { nodes: 0, edges: 0 },
      width: 0,
      height: 0,
    };
  }

  // Longest-path depth over the non-"contains" edges, relaxed in sorted
  // id order for at most kept.length passes: exact for DAGs, bounded
  // (and therefore deterministic) for cycles.
  const depth = new Map(kept.map((n) => [n.id, 0]));
  const preds = new Map(kept.map((n) => [n.id, []]));
  for (const e of keptEdges) {
    if (e.kind === "contains") continue;
    if (preds.has(e.to)) preds.get(e.to).push(e.from);
  }
  const sorted = [...kept].sort((a, b) =>
    a.id < b.id ? -1 : a.id > b.id ? 1 : 0,
  );
  for (let pass = 0; pass < kept.length; pass++) {
    for (const n of sorted) {
      for (const p of preds.get(n.id)) {
        const d = depth.get(p) + 1;
        if (d > depth.get(n.id)) depth.set(n.id, d);
      }
    }
  }

  // Column per depth, rows within a column sorted by id.
  const pos = new Map();
  const byCol = new Map();
  for (const n of sorted) {
    const d = depth.get(n.id);
    if (!byCol.has(d)) byCol.set(d, []);
    byCol.get(d).push(n);
  }
  let maxCol = 0;
  let maxRows = 0;
  const ordered = [];
  for (const d of [...byCol.keys()].sort((a, b) => a - b)) {
    maxCol = Math.max(maxCol, d);
    const list = byCol.get(d);
    maxRows = Math.max(maxRows, list.length);
    list.forEach((n, row) => {
      pos.set(n.id, {
        x: PAD + d * (NODE_W + GAP_X),
        y: PAD + row * (NODE_H + GAP_Y),
      });
      ordered.push(n);
    });
  }

  const nodes = ordered.map((n) => {
    const language = typeof n.language === "string" ? n.language : "rust";
    const p = pos.get(n.id);
    return {
      id: n.id ?? "",
      name: n.name ?? n.id ?? "",
      kind: n.kind ?? "module",
      language,
      badge: LANG_BADGE[language] ?? "?",
      path: n.path ?? "",
      package: n.package ?? null,
      x: p.x,
      y: p.y,
      w: NODE_W,
      h: NODE_H,
    };
  });
  const edges = keptEdges.map((e) => {
    const a = pos.get(e.from);
    const b = pos.get(e.to);
    return {
      from: e.from,
      to: e.to,
      kind: e.kind ?? "normal",
      x1: a.x + NODE_W,
      y1: a.y + NODE_H / 2,
      x2: b.x,
      y2: b.y + NODE_H / 2,
    };
  });

  return {
    nodes,
    edges,
    languages,
    counts: { nodes: nodes.length, edges: edges.length },
    width: PAD * 2 + maxCol * (NODE_W + GAP_X) + NODE_W,
    height: PAD * 2 + (maxRows - 1) * (NODE_H + GAP_Y) + NODE_H,
  };
}

/**
 * Flatten one config_view object into display rows
 * [{key: "a.b.c", value: display string}], sorted by key. Only plain
 * objects are descended into; arrays and objects are shown as one row
 * of compact JSON, and null as "null".
 */
export function configRows(config) {
  const rows = [];
  const walk = (obj, prefix) => {
    if (obj === null || typeof obj !== "object") {
      rows.push({ key: prefix, value: obj === null ? "null" : String(obj) });
      return;
    }
    if (Array.isArray(obj)) {
      rows.push({ key: prefix, value: JSON.stringify(obj) });
      return;
    }
    for (const k of Object.keys(obj)) {
      walk(obj[k], prefix ? `${prefix}.${k}` : k);
    }
  };
  if (config && typeof config === "object" && !Array.isArray(config)) {
    walk(config, "");
  }
  rows.sort((a, b) => (a.key < b.key ? -1 : a.key > b.key ? 1 : 0));
  return rows;
}

function displayLines(v) {
  if (v === null || v === undefined) return ["null"];
  if (typeof v === "object") return JSON.stringify(v, null, 2).split("\n");
  return [String(v)];
}

/**
 * One gui_set_config dry-run result ({old, new, ...}) as displayable
 * diff lines [{sign: "+"|"-"|" ", text}]: identical old and new render
 * as context lines; otherwise every old line is a "-" line followed by
 * every new line as a "+" line.
 */
export function diffPreview(result) {
  if (!result || typeof result !== "object") return [];
  const oldLines = displayLines(result.old);
  const newLines = displayLines(result.new);
  if (
    oldLines.length === newLines.length &&
    oldLines.every((l, i) => l === newLines[i])
  ) {
    return oldLines.map((text) => ({ sign: " ", text }));
  }
  return [
    ...oldLines.map((text) => ({ sign: "-", text })),
    ...newLines.map((text) => ({ sign: "+", text })),
  ];
}

/**
 * Parse a config value typed by a person: valid JSON parses (3 -> 3,
 * true -> true, "abc" -> "abc"), anything else stays the raw string.
 */
export function parseValue(text) {
  const s = text === null || text === undefined ? "" : String(text);
  try {
    return JSON.parse(s);
  } catch {
    return s;
  }
}

/**
 * One gui_list_plugins result as table rows
 * [{name, kind, source, version, enabled}].
 */
export function pluginRows(plugins) {
  const list =
    plugins && Array.isArray(plugins.plugins) ? plugins.plugins : [];
  return list.map((p) => ({
    name: p.name ?? "",
    kind: p.kind ?? "",
    source: p.source ?? "",
    version: p.version ?? null,
    enabled: p.enabled === true,
  }));
}

/**
 * The Wizard hardware probe of one gui_probe_hardware result
 * ({hardware, tier, machine, tools, summary}): a summary line, one
 * label/value row per fact, the tools list and the tier warnings.
 */
export function probeModel(result) {
  const r = result && typeof result === "object" ? result : {};
  const hw = r.hardware && typeof r.hardware === "object" ? r.hardware : {};
  const cpu = hw.cpu && typeof hw.cpu === "object" ? hw.cpu : {};
  const ram = hw.ram && typeof hw.ram === "object" ? hw.ram : {};
  const disk = hw.disk && typeof hw.disk === "object" ? hw.disk : {};
  const gpu = hw.gpu && typeof hw.gpu === "object" ? hw.gpu : {};
  const tier = r.tier && typeof r.tier === "object" ? r.tier : {};
  const machine = r.machine && typeof r.machine === "object" ? r.machine : {};
  const tools = Array.isArray(r.tools) ? r.tools : [];

  const text = (v) =>
    v === null || v === undefined || v === "" ? "—" : String(v);
  const ramMiB = typeof ram.total_mb === "number" ? ram.total_mb : null;
  const freeGb = typeof disk.free_gb === "number" ? disk.free_gb : null;

  return {
    summary: typeof r.summary === "string" ? r.summary : "",
    rows: [
      { label: "Tier", value: `${text(tier.name)} · level ${num(tier.level)}` },
      { label: "Coder slots", value: String(num(tier.coder_slots)) },
      { label: "Grill slots", value: String(num(tier.grill_slots)) },
      { label: "Local model", value: text(tier.local_model) },
      {
        label: "CPU",
        value: `${text(cpu.model)} · ${num(cpu.logical_cores)} logical cores`,
      },
      { label: "RAM", value: ramMiB === null ? "—" : `${ramMiB} MiB` },
      { label: "Disk", value: freeGb === null ? "—" : `${freeGb} GB free` },
      {
        label: "GPU",
        value: `${num(gpu.count)} / ${
          gpu.detected === true ? "detected" : "not detected"
        }`,
      },
      { label: "Git", value: text(machine.git_version) },
      { label: "Filesystem", value: text(machine.fs_type) },
      { label: "Backend", value: text(machine.backend) },
    ],
    tools: tools.map((t) => ({
      name: t && typeof t.name === "string" ? t.name : "",
      found: t && t.found === true,
      path: t && typeof t.path === "string" && t.path !== "" ? t.path : null,
    })),
    warnings: Array.isArray(tier.warnings)
      ? tier.warnings.filter((w) => typeof w === "string")
      : [],
  };
}

const CHECK_TONE = { pass: "ok", warn: "warn", fail: "bad" };

/**
 * The Wizard readiness check of one gui_wizard_check result
 * ({project, config, verdict, checks[]}): the overall verdict with a
 * badge tone (ok/warn/bad, the tone-* classes in styles.css) and one
 * row per check.
 */
export function checkModel(result) {
  const r = result && typeof result === "object" ? result : {};
  const verdict = typeof r.verdict === "string" ? r.verdict : "";
  const checks = Array.isArray(r.checks) ? r.checks : [];
  return {
    verdict,
    tone: CHECK_TONE[verdict] ?? "warn",
    project: typeof r.project === "string" ? r.project : null,
    checks: checks.map((c) => {
      const status = c && typeof c.status === "string" ? c.status : "";
      return {
        label: c && typeof c.label === "string" ? c.label : "",
        status,
        tone: CHECK_TONE[status] ?? "warn",
        detail: c && typeof c.detail === "string" ? c.detail : "",
        hint: c && typeof c.hint === "string" ? c.hint : "",
      };
    }),
  };
}

/**
 * One gui_onboard_repo result ({ok, dry_run, project, repo, config,
 * created_config, config_text, registry}) as a preview: the title,
 * whether the config was created, its path and text.
 */
export function onboardModel(result) {
  if (!result || typeof result !== "object") {
    return {
      title: "",
      createdConfig: false,
      configPath: "",
      configText: "",
      dryRun: false,
    };
  }
  return {
    title: result.dry_run === true ? "Dry run preview" : "Onboarded",
    createdConfig: result.created_config === true,
    configPath: typeof result.config === "string" ? result.config : "",
    configText: typeof result.config_text === "string" ? result.config_text : "",
    dryRun: result.dry_run === true,
  };
}
