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
 * A tickets.items[] entry counts as open unless it is explicitly
 * closed: the real project_status lists only open tickets and carries
 * no per-item open field, while the ticket_view shape does
 * (open: true|false).
 */
function isOpenItem(i) {
  return i !== null && typeof i === "object" && i.open !== false;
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
    if (
      i.in_progress === true ||
      (Array.isArray(i.active) && i.active.length > 0)
    ) {
      flags.push("in progress");
    }
    if (i.pm === "awaiting") flags.push("waiting for your review");
    if (i.gate === "held") flags.push("gate held");
    if (
      i.gate === "escalated" ||
      (typeof i.status === "string" && i.status.endsWith(".escalated"))
    ) {
      flags.push("escalated");
    }
    for (const c of failingByTicket.get(i.ticket) || []) flags.push(`failing: ${c}`);
    const links = ticketLinks(status.repo, i);
    return {
      ticket: i.ticket ?? "",
      title: i.title ?? null,
      stage: i.stage ?? null,
      etaText: humanDuration(tt.eta_ms ?? null),
      overdue: tt.overdue === true,
      flags,
      issueUrl: links.issue,
      prUrl: links.pr,
      prText: prLabel(i.pr),
    };
  };

  const medianText = (stage) => {
    const s = timingStages.find((x) => x.stage === stage);
    return humanDuration(s && s.median_ms !== undefined ? s.median_ms : null);
  };

  const openItems = items.filter(isOpenItem);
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
    repoUrl: statusRepoUrl(statusResult),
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
    if (!isOpenItem(i)) continue;
    const head = `${i.ticket ?? ""}${i.title ? ` (${i.title})` : ""}`;
    const issueUrl = ticketLinks(status.repo, i).issue;
    if (i.pm === "awaiting") {
      out.push({
        ticket: i.ticket ?? "",
        kind: "pm",
        text: `${head}: plant manager decision pending`,
        issueUrl,
      });
    }
    if (i.gate === "held") {
      out.push({
        ticket: i.ticket ?? "",
        kind: "gate",
        text: `${head}: gate held, waiting for a pass/fail resolve`,
        issueUrl,
      });
    }
  }
  return out;
}

const CI_STATUS_TEXT = {
  passed: "CI passed",
  pending: "CI pending",
  failed: "CI failed",
  timed_out: "CI timed out",
};
const CI_STATUS_TONE = {
  passed: "ok",
  pending: "warn",
  failed: "bad",
  timed_out: "bad",
};

/**
 * The check names of one missing/failing/timed_out list: each
 * entry's `name`, an entry that is a plain string being its own
 * name; malformed entries are skipped, a non-array list is empty.
 */
function ciCheckNames(list) {
  if (!Array.isArray(list)) return [];
  const names = [];
  for (const c of list) {
    if (typeof c === "string") names.push(c);
    else if (c !== null && typeof c === "object" && typeof c.name === "string")
      names.push(c.name);
  }
  return names;
}

/**
 * The CI result of one ticket in the Review & Gates view, read from
 * the `ci` section of one gui_project_status result (ci-status): the
 * entry of `status.ci.items` whose `ticket` equals `ticket`, as
 * {status, text, tone}. `status` is the entry's status (`"pending"`,
 * `"passed"`, `"failed"` or `"timed_out"`); `text` is the status line
 * (`CI passed`, `CI pending`, `CI failed` or `CI timed out`) followed,
 * when non-empty, by ` · missing: <names>`, ` · failing: <names>` and
 * ` · timed out: <names>` — the check names from each entry's `name`
 * (an entry that is a plain string is its own name), joined with `, `
 * — and, when `refused` is true, by ` · refused: <reason>`; `tone` is
 * `"ok"` for passed, `"warn"` for pending and `"bad"` for failed and
 * timed out. A ticket with no entry, a missing statusResult, a missing
 * status, a missing or non-object ci, or malformed fields give
 * {status: null, text: "No CI result recorded.", tone: "none"} and
 * never throw.
 */
export function ciModel(statusResult, ticket) {
  const none = { status: null, text: "No CI result recorded.", tone: "none" };
  const sr =
    statusResult !== null && typeof statusResult === "object" ? statusResult : null;
  const status =
    sr !== null && sr.status !== null && typeof sr.status === "object"
      ? sr.status
      : null;
  const ci =
    status !== null &&
    status.ci !== null &&
    typeof status.ci === "object" &&
    !Array.isArray(status.ci)
      ? status.ci
      : null;
  const items = ci !== null && Array.isArray(ci.items) ? ci.items : [];
  const entry = items.find(
    (e) =>
      e !== null && typeof e === "object" && !Array.isArray(e) && e.ticket === ticket,
  );
  if (entry === undefined) return none;
  const line = CI_STATUS_TEXT[entry.status];
  const tone = CI_STATUS_TONE[entry.status];
  if (line === undefined || tone === undefined) return none;
  let text = line;
  const append = (label, list) => {
    const names = ciCheckNames(list);
    if (names.length > 0) text += ` · ${label}: ${names.join(", ")}`;
  };
  append("missing", entry.missing);
  append("failing", entry.failing);
  append("timed out", entry.timed_out);
  if (entry.refused === true) {
    const reason = typeof entry.reason === "string" ? entry.reason : "";
    text += ` · refused: ${reason}`;
  }
  return { status: entry.status, text, tone };
}

/**
 * The Factory Floor merge-train section of one gui_project_status
 * result: the queue in queue order (position 1 is the head) and the
 * latest deploy record as a short line built only from its safe
 * fields (ok, exit_code, timed_out, number, ticket) — never from its
 * output. A missing statusResult, a missing status, a missing or
 * non-object merge_train section, or malformed fields give the empty
 * model and never throw.
 */
export function mergeTrainModel(statusResult) {
  const status =
    statusResult && typeof statusResult === "object"
      ? statusResult.status
      : null;
  const mt = status && typeof status === "object" ? status.merge_train : null;
  if (mt === null || typeof mt !== "object" || Array.isArray(mt)) {
    return {
      queue: [],
      queued: 0,
      deploy: null,
      queueText: "The merge-train queue is empty.",
      deployText: "No deploy recorded.",
    };
  }
  const rawQueue = Array.isArray(mt.queue) ? mt.queue : [];
  const queue = rawQueue
    .filter((e) => e !== null && typeof e === "object" && !Array.isArray(e))
    .map((e, i) => {
      const position =
        typeof e.position === "number" && Number.isFinite(e.position)
          ? e.position
          : i + 1;
      const state = position === 1 ? "head" : "queued";
      const ticket = typeof e.ticket === "string" ? e.ticket : "";
      const number =
        typeof e.number === "number" && Number.isFinite(e.number)
          ? e.number
          : null;
      return {
        position,
        ticket,
        number,
        state,
        label: `#${position} ${ticket} · PR #${number ?? "?"} · ${state}`,
      };
    });
  const d = mt.deploy;
  let deploy = null;
  if (
    d !== null &&
    typeof d === "object" &&
    !Array.isArray(d) &&
    typeof d.ok === "boolean"
  ) {
    const ticket = typeof d.ticket === "string" ? d.ticket : "";
    const number =
      typeof d.number === "number" && Number.isFinite(d.number)
        ? d.number
        : null;
    const exitCode =
      typeof d.exit_code === "number" && Number.isFinite(d.exit_code)
        ? d.exit_code
        : null;
    const timedOut = d.timed_out === true;
    deploy = d.ok
      ? {
          ok: true,
          text: `Last deploy: ok (PR #${number ?? "?"}, ${ticket})`,
          tone: "ok",
        }
      : {
          ok: false,
          text: `Last deploy: failed (exit ${exitCode ?? "?"}${
            timedOut ? ", timed out" : ""
          })`,
          tone: "bad",
        };
  }
  return {
    queue,
    queued: queue.length,
    deploy,
    queueText: queue.length === 0 ? "The merge-train queue is empty." : "",
    deployText: deploy === null ? "No deploy recorded." : "",
  };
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
  const lanRaw = Array.isArray(hw.lan)
    ? hw.lan
    : Array.isArray(machine.lan)
      ? machine.lan
      : [];
  const lan = lanRaw.filter((i) => i && typeof i === "object");
  const lanText = (i) => {
    const name = typeof i.name === "string" ? i.name : "";
    const ip = typeof i.ip === "string" ? i.ip : "";
    const prefix = typeof i.prefix_len === "number" ? `/${i.prefix_len}` : "";
    const net =
      typeof i.network_cidr === "string" && i.network_cidr !== ""
        ? ` (network ${i.network_cidr})`
        : "";
    return `${name} ${ip}${prefix}${net}`.trim();
  };
  const lanQuickFill = [
    ...new Set(
      lan
        .map((i) => (typeof i.network_cidr === "string" ? i.network_cidr : ""))
        .filter((c) => c !== ""),
    ),
  ].join(", ");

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
      {
        label: "LAN interfaces",
        value: lan.length === 0 ? "—" : lan.map(lanText).join(", "),
      },
    ],
    tools: tools.map((t) => ({
      name: t && typeof t.name === "string" ? t.name : "",
      found: t && t.found === true,
      path: t && typeof t.path === "string" && t.path !== "" ? t.path : null,
    })),
    warnings: Array.isArray(tier.warnings)
      ? tier.warnings.filter((w) => typeof w === "string")
      : [],
    lan,
    lanQuickFill,
  };
}

/**
 * The Wizard network probe of one gui_probe_network result
 * ({targets_spec, hosts_scanned, ports_probed, lan_interfaces[],
 * reachable[], note}): the scan counts, the reachable services, the
 * detected LAN interfaces and the note ("" when absent).
 */
export function networkProbeModel(result) {
  const r = result && typeof result === "object" ? result : {};
  const reachableRaw = Array.isArray(r.reachable) ? r.reachable : [];
  const lanRaw = Array.isArray(r.lan_interfaces) ? r.lan_interfaces : [];
  return {
    hostsScanned: num(r.hosts_scanned),
    portsProbed: num(r.ports_probed),
    reachable: reachableRaw
      .filter((x) => x && typeof x === "object")
      .map((x) => {
        const port =
          typeof x.port === "number"
            ? x.port
            : typeof x.port === "string" && x.port !== ""
              ? Number(x.port)
              : null;
        return {
          host: typeof x.host === "string" ? x.host : "",
          port: port !== null && Number.isFinite(port) ? port : null,
          service: typeof x.service === "string" ? x.service : "",
        };
      }),
    lanInterfaces: lanRaw.filter((i) => i && typeof i === "object"),
    note: typeof r.note === "string" ? r.note : "",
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

// ---------------------------------------------------------------------------
// theme
// ---------------------------------------------------------------------------

const THEME_KEY = "fabricate.theme";

/** "light" only when stored is exactly "light"; the default is dark. */
export function resolveTheme(stored) {
  return stored === "light" ? "light" : "dark";
}

/** The other theme. */
export function nextTheme(theme) {
  return theme === "light" ? "dark" : "light";
}

/**
 * The stored theme from a localStorage-like object. A missing
 * (null/undefined) or throwing storage yields the dark default.
 */
export function readStoredTheme(storage) {
  try {
    if (storage === null || storage === undefined) return "dark";
    return resolveTheme(storage.getItem(THEME_KEY));
  } catch {
    return "dark";
  }
}

/**
 * Store the theme (resolved: anything but "light" is stored as "dark")
 * and return the resolved theme. A missing or throwing storage is
 * ignored.
 */
export function writeStoredTheme(storage, theme) {
  const resolved = resolveTheme(theme);
  try {
    if (storage !== null && storage !== undefined) {
      storage.setItem(THEME_KEY, resolved);
    }
  } catch {
    // storage unavailable (headless, private mode) — the theme still applies
  }
  return resolved;
}

// ---------------------------------------------------------------------------
// reusable modal
// ---------------------------------------------------------------------------

const MODAL_FIELD_TYPES = ["text", "path", "select", "checkbox", "textarea"];

function normalizeOptions(options) {
  if (!Array.isArray(options)) return null;
  return options.map((o) => {
    if (o && typeof o === "object") {
      const value = String(o.value ?? "");
      return {
        value,
        label: typeof o.label === "string" && o.label !== "" ? o.label : value,
      };
    }
    const value = String(o ?? "");
    return { value, label: value };
  });
}

/**
 * Normalize a modal input ({title, fields, submitLabel, cancelLabel})
 * into a render-ready model. submitLabel defaults to "Save",
 * cancelLabel to "Cancel"; unknown field types become "text"; select
 * options are normalized to [{value, label}].
 */
export function modalModel(input) {
  const in0 = input && typeof input === "object" ? input : {};
  const fields = Array.isArray(in0.fields) ? in0.fields : [];
  return {
    title: typeof in0.title === "string" ? in0.title : "",
    submitLabel:
      typeof in0.submitLabel === "string" && in0.submitLabel !== ""
        ? in0.submitLabel
        : "Save",
    cancelLabel:
      typeof in0.cancelLabel === "string" && in0.cancelLabel !== ""
        ? in0.cancelLabel
        : "Cancel",
    fields: fields.map((f) => {
      const field = f && typeof f === "object" ? f : {};
      const type = MODAL_FIELD_TYPES.includes(field.type) ? field.type : "text";
      return {
        name: typeof field.name === "string" ? field.name : "",
        label: typeof field.label === "string" ? field.label : "",
        type,
        required: field.required === true,
        placeholder: typeof field.placeholder === "string" ? field.placeholder : "",
        value: field.value === undefined ? "" : field.value,
        options: type === "select" ? normalizeOptions(field.options) : null,
        hint: typeof field.hint === "string" ? field.hint : "",
      };
    }),
  };
}

/**
 * Validate the raw control values of a modal model. Required
 * text/path/select/textarea fields must be non-empty after trimming
 * (error "<label> is required"); checkboxes become booleans; all
 * other values are trimmed strings.
 */
export function validateModal(model, values) {
  const fields = model && Array.isArray(model.fields) ? model.fields : [];
  const vals = values && typeof values === "object" ? values : {};
  const errors = {};
  const out = {};
  for (const f of fields) {
    const raw = vals[f.name];
    if (f.type === "checkbox") {
      out[f.name] = raw === true;
      continue;
    }
    const s = raw === null || raw === undefined ? "" : String(raw).trim();
    out[f.name] = s;
    if (f.required === true && s === "") errors[f.name] = `${f.label} is required`;
  }
  return { ok: Object.keys(errors).length === 0, errors, values: out };
}

/** Modal input for the "Add project" flow. */
export function addProjectModal() {
  return modalModel({
    title: "Add project",
    submitLabel: "Add",
    fields: [
      { name: "name", label: "Name", type: "text", required: true },
      {
        name: "config",
        label: "Config path",
        type: "path",
        required: true,
        placeholder: "/abs/path/fabricate.toml",
      },
    ],
  });
}

/** Modal input for the "Open ticket" flow. */
export function openTicketModal() {
  return modalModel({
    title: "Open ticket",
    submitLabel: "Open",
    fields: [
      {
        name: "ticket",
        label: "Ticket",
        type: "text",
        required: true,
        placeholder: "GH-123",
      },
      { name: "base", label: "Base", type: "text", placeholder: "origin/main" },
    ],
  });
}

/** Modal input for the "Add plugin" flow. */
export function addPluginModal() {
  return modalModel({
    title: "Add plugin",
    submitLabel: "Add",
    fields: [
      { name: "name", label: "Name", type: "text", required: true },
      {
        name: "kind",
        label: "Kind",
        type: "select",
        required: true,
        options: ["github", "npm", "homebrew", "apt", "graphify"],
      },
      { name: "source", label: "Source", type: "text", required: true },
      { name: "version", label: "Version", type: "text" },
      { name: "enabled", label: "Enabled", type: "checkbox", value: true },
    ],
  });
}

/** Modal input for the "Add remote daemon" flow. */
export function addRemoteModal() {
  return modalModel({
    title: "Add remote daemon",
    submitLabel: "Add remote",
    fields: [
      {
        name: "name",
        label: "Name",
        type: "text",
        required: true,
        placeholder: "gpu-box",
        hint: "Short nickname shown in the top-bar host switcher.",
      },
      {
        name: "url",
        label: "Daemon URL",
        type: "text",
        required: true,
        placeholder: "http://100.x.y.z:7742 or https://fabricate.example.com",
        hint: "Use http:// over Tailscale/LAN/SSH tunnel, or https:// for a public route.",
      },
      {
        name: "auth_mode",
        label: "Authentication",
        type: "select",
        value: "bearer",
        options: [
          { value: "bearer", label: "Bearer token (recommended)" },
          { value: "basic", label: "HTTP Basic (public route / reverse proxy)" },
          { value: "none", label: "None (trusted private network only)" },
        ],
        hint: "How this desktop app authenticates to the remote daemon or reverse proxy.",
      },
      {
        name: "token_env",
        label: "Environment variable holding the token",
        type: "text",
        required: false,
        placeholder: "FABRICATE_REMOTE_TOKEN",
        hint: "Type the NAME of a variable you set in your shell, e.g. FABRICATE_REMOTE_TOKEN — never the token itself.",
      },
      {
        name: "basic_user_env",
        label: "Environment variable holding the username",
        type: "text",
        required: false,
        placeholder: "FABRICATE_REMOTE_USER",
        hint: "Local environment variable NAME holding the HTTP Basic username (only used when Authentication is Basic).",
      },
    ],
  });
}

/**
 * The host part of a URL: scheme, path, port and IPv6 brackets
 * stripped, lower-cased. Non-strings give "".
 */
function urlHost(url) {
  if (typeof url !== "string") return "";
  let h = url.trim();
  const scheme = h.indexOf("://");
  if (scheme !== -1) h = h.slice(scheme + 3);
  const slash = h.indexOf("/");
  if (slash !== -1) h = h.slice(0, slash);
  if (h.startsWith("[")) {
    // An IPv6 literal: the port follows the closing bracket.
    const close = h.indexOf("]");
    h = close !== -1 ? h.slice(1, close) : h.slice(1);
  } else {
    const colon = h.indexOf(":");
    if (colon !== -1) h = h.slice(0, colon);
  }
  return h.toLowerCase();
}

/**
 * True when the URL's host is private: localhost, 127.*, 10.*,
 * 192.168.*, 172.16-31.*, 100.64-127.* (Tailscale CGNAT), ::1,
 * *.local (mDNS) or *.ts.net (Tailscale). False otherwise, including
 * for unparseable input.
 */
export function isPrivateHostUrl(url) {
  const host = urlHost(url);
  if (host === "") return false;
  if (host === "localhost" || host === "::1") return true;
  if (host.endsWith(".local") || host.endsWith(".ts.net")) return true;
  if (
    host.startsWith("127.") ||
    host.startsWith("10.") ||
    host.startsWith("192.168.")
  ) {
    return true;
  }
  const parts = host.split(".");
  if (parts.length >= 2) {
    const a = Number(parts[0]);
    const b = Number(parts[1]);
    if (a === 172 && Number.isInteger(b) && b >= 16 && b <= 31) return true;
    if (a === 100 && Number.isInteger(b) && b >= 64 && b <= 127) return true;
  }
  return false;
}

/**
 * A plain-English warning for an Add-remote draft: non-empty when the
 * URL is plain http:// on a public (non-private) host. With auth mode
 * "none" it warns the endpoint has no TLS and no authentication;
 * otherwise it warns the credentials would travel unencrypted. "" for
 * https:// URLs and for private hosts.
 */
export function remoteDraftWarning(values) {
  const v = values && typeof values === "object" ? values : {};
  const url = typeof v.url === "string" ? v.url.trim() : "";
  if (!url.startsWith("http://")) return "";
  if (isPrivateHostUrl(url)) return "";
  if (v.auth_mode === "none") {
    return "This is a public endpoint with no TLS and no authentication — anyone on the network could read traffic or reach the daemon. Use a private network, a tunnel, or https:// with authentication.";
  }
  return "This is a public endpoint over plain http:// — your credentials would travel unencrypted. Use https:// for a public route.";
}

/** True iff s is a valid shell environment variable name. */
export function isValidEnvVarName(s) {
  return typeof s === "string" && /^[A-Za-z_][A-Za-z0-9_]*$/.test(s);
}

/** The field error for an env var field holding a pasted secret, not a name. */
export const ENV_VAR_NAME_WARNING =
  "Enter an environment variable name (letters, numbers, underscores, e.g. FABRICATE_REMOTE_TOKEN) — do not paste the secret value itself.";

/**
 * The token_env field's label/placeholder per auth mode. In basic mode
 * the field holds the HTTP Basic PASSWORD (the username lives in its
 * own variable, basic_user_env); bearer and unknown modes hold the
 * token. "none" hides the field.
 */
export function remoteEnvVarFieldModel(authMode) {
  if (authMode === "basic") {
    return {
      visible: true,
      label: "Environment variable holding the password",
      placeholder: "FABRICATE_REMOTE_PASSWORD",
      tip: "The name of a shell environment variable that holds the HTTP Basic password. The username goes in its own variable below. Only the names are saved in remotes.toml.",
    };
  }
  if (authMode === "none") {
    return { visible: false, label: "", placeholder: "", tip: "" };
  }
  return {
    visible: true,
    label: "Environment variable holding the token",
    placeholder: "FABRICATE_REMOTE_TOKEN",
    tip: "The name of a shell environment variable that holds the remote daemon's token. Fabricate reads the token from it when connecting; only the name is saved in remotes.toml.",
  };
}

const ENV_GUIDE_STEP1 = "Set the secret in your shell before launching Fabricate:";

/**
 * The "How to set this up" guide for the Add-remote env var fields.
 * null for auth mode "none". A typed name is used in the export
 * commands only when it is a valid env var name; a blank or invalid
 * (e.g. pasted-secret) value falls back to the default name, so the
 * guide never echoes a secret.
 */
export function remoteEnvSetupGuide(values) {
  const v = values && typeof values === "object" ? values : {};
  const mode = typeof v.auth_mode === "string" ? v.auth_mode : "";
  if (mode === "none") return null;
  const pick = (raw, fallback) => {
    const s = typeof raw === "string" ? raw.trim() : "";
    return s !== "" && isValidEnvVarName(s) ? s : fallback;
  };
  if (mode === "basic") {
    const userVar = pick(v.basic_user_env, "FABRICATE_REMOTE_USER");
    const passVar = pick(v.token_env, "FABRICATE_REMOTE_PASSWORD");
    return {
      title: "How to set this up",
      commands: [
        `export ${userVar}="username"`,
        `export ${passVar}="password"`,
      ],
      note: "Must match your reverse proxy's HTTP Basic credentials.",
      steps: [
        ENV_GUIDE_STEP1,
        `Type only each variable name (${userVar}, ${passVar}) in the boxes above — never paste the secret itself. Fabricate reads the secrets from your environment when connecting and only saves the variable names in remotes.toml.`,
      ],
    };
  }
  const tokenVar = pick(v.token_env, "FABRICATE_REMOTE_TOKEN");
  return {
    title: "How to set this up",
    commands: [`export ${tokenVar}="your-secret-token"`],
    note: "Must match the token configured on the remote fabricated daemon.",
    steps: [
      ENV_GUIDE_STEP1,
      `Type only the variable name (${tokenVar}) in the box above — never paste the secret itself. Fabricate reads the secret from your environment when connecting and only saves the variable name in remotes.toml.`,
    ],
  };
}

/**
 * ENV_VAR_NAME_WARNING for each env var field that is relevant to the
 * auth mode, non-empty after trimming, and not a valid env var name.
 * bearer: token_env; basic: token_env and basic_user_env; none: {}.
 * Empty fields produce no entry.
 */
export function remoteEnvVarNameErrors(values) {
  const v = values && typeof values === "object" ? values : {};
  const mode = typeof v.auth_mode === "string" ? v.auth_mode : "";
  const relevant = {
    token_env: mode !== "none",
    basic_user_env: mode === "basic",
  };
  const errors = {};
  for (const field of ["token_env", "basic_user_env"]) {
    if (!relevant[field]) continue;
    const s = typeof v[field] === "string" ? v[field].trim() : "";
    if (s !== "" && !isValidEnvVarName(s)) errors[field] = ENV_VAR_NAME_WARNING;
  }
  return errors;
}

/**
 * The error text shown after "Test connection", with a plain-English
 * fix appended when the daemon reports an environment variable that is
 * not set or empty. Other strings pass through unchanged; non-strings
 * give "".
 */
export function remoteTestErrorHint(message) {
  if (typeof message !== "string") return "";
  const m = message.match(
    /environment variable (`?)([A-Za-z_][A-Za-z0-9_]*)\1? .*is (not set|empty)/,
  );
  if (!m) return message;
  return (
    message +
    ` — Fix: run export ${m[2]}="<secret>" in your shell, then restart Fabricate from that shell.`
  );
}

/**
 * Validate an Add-remote-daemon draft. Name is required; the URL is
 * required and must start with http:// or https://; token_env is
 * required for bearer and basic; basic_user_env is required for basic;
 * none requires neither. A relevant env var field that is non-empty
 * but not a valid env var name is rejected with ENV_VAR_NAME_WARNING.
 * Returns {ok, errors, values} with trimmed values and a default
 * auth_mode of "bearer".
 */
export function validateRemoteDraft(values) {
  const v = values && typeof values === "object" ? values : {};
  const name = typeof v.name === "string" ? v.name.trim() : "";
  const url = typeof v.url === "string" ? v.url.trim() : "";
  const authMode =
    typeof v.auth_mode === "string" && v.auth_mode !== "" ? v.auth_mode : "bearer";
  const tokenEnv = typeof v.token_env === "string" ? v.token_env.trim() : "";
  const basicUserEnv =
    typeof v.basic_user_env === "string" ? v.basic_user_env.trim() : "";

  const errors = {};
  if (name === "") errors.name = "Name is required";
  if (url === "") {
    errors.url = "Daemon URL is required";
  } else if (!url.startsWith("http://") && !url.startsWith("https://")) {
    errors.url = "Daemon URL must start with http:// or https://";
  }
  if ((authMode === "bearer" || authMode === "basic") && tokenEnv === "") {
    errors.token_env = "Token / password env var is required";
  }
  if (authMode === "basic" && basicUserEnv === "") {
    errors.basic_user_env = "Basic username env var is required";
  }
  for (const [field, msg] of Object.entries(
    remoteEnvVarNameErrors({
      auth_mode: authMode,
      token_env: tokenEnv,
      basic_user_env: basicUserEnv,
    }),
  )) {
    errors[field] = msg;
  }

  return {
    ok: Object.keys(errors).length === 0,
    errors,
    values: {
      name,
      url,
      auth_mode: authMode,
      token_env: tokenEnv,
      basic_user_env: basicUserEnv,
    },
  };
}

// ---------------------------------------------------------------------------
// remote hosts (s48b)
// ---------------------------------------------------------------------------

/**
 * The top-bar Remote Host Switcher view model. `remotesResult` is one
 * gui_list_remotes result ({path, remotes[]}), `activeRemote` the
 * selected remote name (null/"" = local), `testStatus` the last
 * gui_test_remote outcome ({ok, version} or {ok: false, error}) or
 * null when the active remote is untested.
 */
export function remoteHostModel(remotesResult, activeRemote, testStatus) {
  const remotes =
    remotesResult && Array.isArray(remotesResult.remotes) ? remotesResult.remotes : [];
  const active =
    activeRemote === null || activeRemote === undefined ? "" : String(activeRemote);
  const isRemote = active !== "";
  const activeEntry = isRemote
    ? remotes.find((r) => r && r.name === active) ?? null
    : null;

  let statusLabel;
  let statusKind;
  if (!isRemote) {
    statusLabel = "Local";
    statusKind = "local";
  } else if (testStatus && testStatus.ok === true) {
    const version = testStatus.version;
    statusLabel =
      version === null || version === undefined || version === ""
        ? "Connected"
        : `Connected v${version}`;
    statusKind = "ok";
  } else if (testStatus && testStatus.ok === false) {
    statusLabel = "Unreachable";
    statusKind = "err";
  } else if (activeEntry && activeEntry.token_set === false) {
    statusLabel = "Token unset";
    statusKind = "warn";
  } else {
    statusLabel = "Remote";
    statusKind = "remote";
  }

  return {
    options: [
      { value: "", label: "Local" },
      ...remotes.map((r) => ({
        value: r && typeof r.name === "string" ? r.name : "",
        label: r && typeof r.name === "string" ? r.name : "",
      })),
    ],
    active,
    isRemote,
    activeEntry,
    statusLabel,
    statusKind,
  };
}

/** Commands that always run against the local daemon, never routed. */
export const LOCAL_ONLY_COMMANDS = new Set([
  "gui_list_remotes",
  "gui_add_remote",
  "gui_remove_remote",
  "gui_test_remote",
  "gui_test_remote_draft",
  "gui_remote_call",
  "gui_open_external_url",
  "gui_registry_path",
  // The live SSE stream bridge: the stream is read on the Rust side for
  // the active host, so these must never be rewritten to gui_remote_call
  // (the remote dispatch table has no events method).
  "gui_events_subscribe",
  "gui_events_unsubscribe",
]);

/**
 * Route one command for the active host. With an active remote, every
 * "gui_*" command that is not local-only goes over the wire as
 * gui_remote_call with the remote name, the method (the command
 * without the "gui_" prefix) and the original args as params.
 * Everything else is returned unchanged.
 */
export function routeCommand(activeRemote, cmd, args = {}) {
  if (
    activeRemote === null ||
    activeRemote === undefined ||
    activeRemote === "" ||
    LOCAL_ONLY_COMMANDS.has(cmd) ||
    typeof cmd !== "string" ||
    !cmd.startsWith("gui_")
  ) {
    return { cmd, args };
  }
  return {
    cmd: "gui_remote_call",
    args: { remote: activeRemote, method: cmd.slice(4), params: args },
  };
}

/**
 * Clear the state scoped to one project (or one host): the unsaved
 * Config form edits and the in-flight review selection. Returns the
 * same state object.
 */
export function resetProjectScopedState(state) {
  if (state && typeof state === "object") {
    state.configEdits = {};
    state.review = null;
  }
  return state;
}

// ---------------------------------------------------------------------------
// SSE live updates (sse-desktop-live-updates)
// ---------------------------------------------------------------------------

/** How many recent live events reduceSseEvent keeps. */
const SSE_RECENT_LIMIT = 50;

/** The base delay of the reconnect backoff, in milliseconds. */
export const SSE_RECONNECT_BASE_MS = 1000;

/** The cap of the reconnect backoff delay, in milliseconds. */
export const SSE_RECONNECT_CAP_MS = 60000;

/** Parse one joined data payload as JSON, keeping the raw string on failure. */
function parseSseData(raw) {
  try {
    return JSON.parse(raw);
  } catch {
    return raw;
  }
}

/**
 * Split a text buffer of SSE data into the complete frames — the ones
 * terminated by a blank line — and the trailing incomplete frame kept
 * verbatim for the next chunk. `:`-prefixed comment lines are ignored,
 * multi-line `data:` fields are joined with a newline, and `data` is
 * parsed as JSON when possible (the raw string otherwise).
 */
export function parseSseFrames(buffer) {
  const text = typeof buffer === "string" ? buffer : "";
  const cut = text.lastIndexOf("\n\n");
  const complete = cut === -1 ? "" : text.slice(0, cut + 2);
  const rest = cut === -1 ? text : text.slice(cut + 2);
  const frames = [];
  for (const block of complete.split("\n\n")) {
    const frame = { id: null, event: null, data: null };
    const dataLines = [];
    let hasField = false;
    for (const line of block.split("\n")) {
      if (line === "" || line.startsWith(":")) continue;
      const colon = line.indexOf(":");
      if (colon === -1) continue;
      const field = line.slice(0, colon);
      let value = line.slice(colon + 1);
      if (value.startsWith(" ")) value = value.slice(1);
      hasField = true;
      if (field === "id") frame.id = value;
      else if (field === "event") frame.event = value;
      else if (field === "data") dataLines.push(value);
    }
    if (!hasField) continue;
    if (dataLines.length > 0) frame.data = parseSseData(dataLines.join("\n"));
    frames.push(frame);
  }
  return { frames, rest };
}

/**
 * Fold one parsed SSE frame into the live-update state, returning a
 * new state — the input is never mutated. `latest` records the newest
 * applied event (id, kind, project, ticket, request_id when present,
 * ts_ms, summary) and `recent` keeps the last SSE_RECENT_LIMIT events.
 * A frame whose id was already applied — already the latest or present
 * in the recent list — is ignored and the same state returned.
 */
export function reduceSseEvent(state, frame) {
  const s = state !== null && typeof state === "object" ? state : {};
  const latest = s.latest !== null && typeof s.latest === "object" ? s.latest : null;
  const recent = Array.isArray(s.recent) ? s.recent : [];
  const f = frame !== null && typeof frame === "object" ? frame : {};
  const id = f.id === null || f.id === undefined ? null : String(f.id);
  if (id !== null) {
    if (latest !== null && latest.id === id) return state;
    if (recent.some((e) => e !== null && typeof e === "object" && e.id === id)) {
      return state;
    }
  }
  const data =
    f.data !== null && typeof f.data === "object" && !Array.isArray(f.data)
      ? f.data
      : {};
  const event = {
    id,
    kind:
      typeof data.kind === "string" && data.kind !== ""
        ? data.kind
        : f.event === null || f.event === undefined
          ? null
          : String(f.event),
    project: typeof data.project === "string" ? data.project : null,
    ticket: typeof data.ticket === "string" ? data.ticket : null,
    ts_ms: typeof data.ts_ms === "number" ? data.ts_ms : null,
    summary: typeof data.summary === "string" ? data.summary : null,
  };
  if (data.request_id !== undefined && data.request_id !== null) {
    event.request_id = data.request_id;
  }
  return {
    latest: event,
    recent: [...recent, event].slice(-SSE_RECENT_LIMIT),
  };
}

/**
 * The next pure backoff state after one stream outcome: on "error" the
 * attempt grows and the delay doubles from the base up to the cap,
 * where it stays pinned; on "connected" it resets to the base. This
 * only computes the next state — it never schedules anything.
 */
export function reconnectState(prev, outcome) {
  const attempt =
    prev !== null &&
    typeof prev === "object" &&
    typeof prev.attempt === "number" &&
    Number.isFinite(prev.attempt) &&
    prev.attempt > 0
      ? Math.floor(prev.attempt)
      : 0;
  if (outcome === "connected") {
    return { attempt: 0, delayMs: SSE_RECONNECT_BASE_MS };
  }
  const next = attempt + 1;
  const delayMs = Math.min(
    SSE_RECONNECT_BASE_MS * 2 ** (next - 1),
    SSE_RECONNECT_CAP_MS,
  );
  return { attempt: next, delayMs };
}

/**
 * The stream parameters for the live SSE subscription: the remote name
 * (the local host — the empty string — when activeRemote is null or
 * empty, a named remote only when it is in the remotes list) and the
 * project (the active project name, or "*" when none is selected).
 */
export function streamTarget(activeRemote, remotes, activeProject) {
  let remote = "";
  if (typeof activeRemote === "string" && activeRemote !== "") {
    const list = Array.isArray(remotes) ? remotes : [];
    if (list.some((r) => r !== null && typeof r === "object" && r.name === activeRemote)) {
      remote = activeRemote;
    }
  }
  const project =
    typeof activeProject === "string" && activeProject !== "" ? activeProject : "*";
  return { remote, project };
}

// ---------------------------------------------------------------------------
// GitHub links
// ---------------------------------------------------------------------------

const SAFE_SEGMENT = /^[A-Za-z0-9._-]+$/;
const GITHUB_URL_PREFIX = "https://github.com/";
// ASCII whitespace (0x09-0x0d, 0x20), ASCII control characters
// (0x00-0x1f, 0x7f) and the backslash.
const GITHUB_URL_BAD_CHAR = /[\u0000-\u0020\u007f\\]/;

/**
 * True iff s is a GitHub URL: a string starting with
 * "https://github.com/" with a non-empty remainder and no ASCII
 * whitespace, ASCII control or backslash characters anywhere.
 */
export function isGithubUrl(s) {
  if (typeof s !== "string" || !s.startsWith(GITHUB_URL_PREFIX)) return false;
  if (s.length === GITHUB_URL_PREFIX.length) return false;
  return !GITHUB_URL_BAD_CHAR.test(s);
}

function positiveInt(n) {
  if (typeof n === "number") {
    return Number.isInteger(n) && n > 0 ? n : null;
  }
  if (typeof n === "string" && /^\d+$/.test(n.trim())) {
    const v = Number(n.trim());
    return v > 0 ? v : null;
  }
  return null;
}

/**
 * The GitHub repo URL of a repo given as a "https://github.com/…"
 * string (returned trimmed of trailing slashes) or as
 * {forge, owner, name} (only when the forge is missing or "github",
 * case-insensitive, and owner and name are non-empty safe segments of
 * letters, digits, '-', '_' or '.'). Anything else is null.
 */
export function githubRepoUrl(repo) {
  if (typeof repo === "string") {
    const s = repo.trim();
    return isGithubUrl(s) ? s.replace(/\/+$/, "") : null;
  }
  if (repo && typeof repo === "object") {
    const forge = repo.forge;
    if (
      forge !== undefined &&
      forge !== null &&
      String(forge).toLowerCase() !== "github"
    ) {
      return null;
    }
    const owner = typeof repo.owner === "string" ? repo.owner : "";
    const name = typeof repo.name === "string" ? repo.name : "";
    if (!SAFE_SEGMENT.test(owner) || !SAFE_SEGMENT.test(name)) return null;
    return `https://github.com/${owner}/${name}`;
  }
  return null;
}

/** repo URL + "/issues/<n>" for a positive integer (or numeric string), else null. */
export function githubIssueUrl(repo, issueNumber) {
  const base = githubRepoUrl(repo);
  const n = positiveInt(issueNumber);
  if (base === null || n === null) return null;
  return `${base}/issues/${n}`;
}

/**
 * The PR URL for a ticket's pr field (an object {number, url}, a URL
 * string, or a number). A pr url that is a GitHub pull URL wins;
 * otherwise repo URL + "/pull/<number>"; otherwise null.
 */
export function githubPrUrl(repo, pr) {
  let url = null;
  let number = null;
  if (pr && typeof pr === "object") {
    const u = typeof pr.url === "string" ? pr.url.trim() : "";
    if (isGithubUrl(u) && u.includes("/pull/")) url = u;
    number = positiveInt(pr.number);
  } else if (typeof pr === "string") {
    const s = pr.trim();
    if (isGithubUrl(s) && s.includes("/pull/")) url = s;
  } else if (typeof pr === "number") {
    number = positiveInt(pr);
  }
  if (url !== null) return url;
  if (number !== null) {
    const base = githubRepoUrl(repo);
    if (base !== null) return `${base}/pull/${number}`;
  }
  return null;
}

/**
 * {issue, pr} links for one ticket summary item. The issue uses
 * item.github_url when it is a GitHub URL, else the repo URL built
 * from item.issue_number.
 */
export function ticketLinks(repo, item) {
  const i = item && typeof item === "object" ? item : {};
  const u = typeof i.github_url === "string" ? i.github_url.trim() : "";
  const issue = isGithubUrl(u) ? u : githubIssueUrl(repo, i.issue_number);
  return { issue, pr: githubPrUrl(repo, i.pr) };
}

/**
 * The GitHub repo URL of one gui_project_status result: the
 * top-level repo_url when it is a GitHub URL, else the repo object.
 */
export function statusRepoUrl(statusResult) {
  const r = statusResult && typeof statusResult === "object" ? statusResult : {};
  return githubRepoUrl(r.repo_url) ?? githubRepoUrl(r.status && r.status.repo);
}

/** A short display label for a ticket's pr field, or null when absent. */
export function prLabel(pr) {
  if (pr === null || pr === undefined) return null;
  if (typeof pr === "number") {
    return Number.isInteger(pr) ? `PR #${pr}` : null;
  }
  if (typeof pr === "string") {
    const s = pr.trim();
    if (s === "") return null;
    const m = s.match(/\/pull\/(\d+)/);
    return m ? `PR #${m[1]}` : s;
  }
  if (typeof pr === "object" && pr.number !== null && pr.number !== undefined) {
    return `PR #${pr.number}`;
  }
  return "PR";
}

// ---------------------------------------------------------------------------
// structured config form
// ---------------------------------------------------------------------------

const CONFIG_INPUT_TYPE = {
  boolean: "checkbox",
  number: "number",
  enum: "select",
  secret_ref: "badge",
};

function humanize(s) {
  return String(s)
    .replace(/[\._-]+/g, " ")
    .trim()
    .split(/\s+/)
    .map((w) => (w === "" ? w : w[0].toUpperCase() + w.slice(1)))
    .join(" ");
}

/**
 * Group one config view's fields into sections in order of first
 * appearance: [{section, label, fields: [{key, label, type, value,
 * editable, description, options, inputType}]}]. inputType maps
 * boolean -> "checkbox", number -> "number", enum -> "select",
 * secret_ref -> "badge", anything else -> "text". description is the
 * field's plain-English helper text ("" when absent). Missing or
 * non-array fields give no sections.
 */
export function configFormModel(config) {
  const fields = config && Array.isArray(config.fields) ? config.fields : [];
  const sections = [];
  const bySection = new Map();
  for (const f of fields) {
    if (!f || typeof f !== "object") continue;
    const section =
      typeof f.section === "string" && f.section !== "" ? f.section : "general";
    if (!bySection.has(section)) {
      const sec = { section, label: humanize(section), fields: [] };
      bySection.set(section, sec);
      sections.push(sec);
    }
    const type = typeof f.type === "string" ? f.type : "string";
    const key = typeof f.key === "string" ? f.key : "";
    bySection.get(section).fields.push({
      key,
      label: typeof f.label === "string" && f.label !== "" ? f.label : key,
      type,
      value: f.value,
      editable: f.editable === true,
      description: typeof f.description === "string" ? f.description : "",
      options: Array.isArray(f.options) ? f.options : null,
      inputType: CONFIG_INPUT_TYPE[type] ?? "text",
    });
  }
  return sections;
}

/**
 * Convert a raw form value for one config field into the JSON value
 * to send: boolean -> bool; number -> Number (an invalid number stays
 * a string so the backend can reject it with a message); anything
 * else -> string.
 */
export function configFieldValue(field, raw) {
  const type = field && typeof field.type === "string" ? field.type : "string";
  if (type === "boolean") return raw === true;
  if (type === "number") {
    const s = raw === null || raw === undefined ? "" : String(raw).trim();
    if (s === "") return "";
    const n = Number(s);
    return Number.isFinite(n) ? n : s;
  }
  if (raw === null || raw === undefined) return "";
  return String(raw);
}

/**
 * [{key, value}] for the editable fields of `fields` whose edited
 * value (from `edits`, keyed by field key) differs from the current
 * value (deep-equal via JSON). A null current value edited to "" is
 * not a change; non-editable fields are ignored.
 */
export function configFormChanges(fields, edits) {
  const list = Array.isArray(fields) ? fields : [];
  const e = edits && typeof edits === "object" ? edits : {};
  const out = [];
  for (const f of list) {
    if (!f || f.editable !== true) continue;
    const key = typeof f.key === "string" ? f.key : "";
    if (key === "" || !(key in e)) continue;
    const value = configFieldValue(f, e[key]);
    if (f.value === null && value === "") continue;
    if (JSON.stringify(f.value) === JSON.stringify(value)) continue;
    out.push({ key, value });
  }
  return out;
}
