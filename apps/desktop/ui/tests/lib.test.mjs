import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";

import {
  escapeHtml,
  humanDuration,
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
} from "../lib.js";

const fixture = (name) =>
  JSON.parse(readFileSync(new URL(`./fixtures/${name}`, import.meta.url)));

const projects = fixture("projects.json");
const status = fixture("status.json");
const graph = fixture("graph.json");
const config = fixture("config.json");
const plugins = fixture("plugins.json");

test("escapeHtml escapes the five special characters", () => {
  assert.equal(
    escapeHtml('<a href="x">&\'</a>'),
    "&lt;a href=&quot;x&quot;&gt;&amp;&#39;&lt;/a&gt;",
  );
});

test("escapeHtml of null/undefined is the empty string", () => {
  assert.equal(escapeHtml(null), "");
  assert.equal(escapeHtml(undefined), "");
});

test("escapeHtml leaves plain text alone", () => {
  assert.equal(escapeHtml("GH-101 is fine"), "GH-101 is fine");
});

test("humanDuration formats the documented cases", () => {
  assert.equal(humanDuration(null), "—");
  assert.equal(humanDuration(undefined), "—");
  assert.equal(humanDuration(0), "<1s");
  assert.equal(humanDuration(999), "<1s");
  assert.equal(humanDuration(45000), "45s");
  assert.equal(humanDuration(200000), "3m 20s");
  assert.equal(humanDuration(180000), "3m");
  assert.equal(humanDuration(7500000), "2h 5m");
  assert.equal(humanDuration(7200000), "2h");
  assert.equal(humanDuration(273600000), "3d 4h");
  assert.equal(humanDuration(259200000), "3d");
});

test("projectBadge: an error entry is unavailable", () => {
  const broken = projects.projects.find((p) => p.name === "broken");
  assert.deepEqual(projectBadge(broken), { label: "unavailable", tone: "bad" });
  assert.deepEqual(projectBadge(null), { label: "unavailable", tone: "bad" });
});

test("projectBadge: attention marks a project as needing you", () => {
  const alpha = projects.projects.find((p) => p.name === "alpha");
  assert.equal(alpha.status.attention, 3);
  assert.deepEqual(projectBadge(alpha), { label: "needs you", tone: "warn" });
});

test("projectBadge: no attention and no error is healthy", () => {
  assert.deepEqual(
    projectBadge({ name: "calm", status: { attention: 0 } }),
    { label: "healthy", tone: "ok" },
  );
  // A missing attention field counts as zero.
  assert.deepEqual(
    projectBadge({ name: "calm", status: {} }),
    { label: "healthy", tone: "ok" },
  );
});

test("floorModel: header, counts and coverage from the status fixture", () => {
  const m = floorModel(status);
  assert.equal(m.project, "alpha");
  assert.equal(m.factory, "alpha-factory");
  assert.equal(m.version, "0.9.3");
  assert.equal(m.repo, "tom/alpha");
  assert.deepEqual(m.counts, {
    open: 5,
    in_progress: 2,
    awaiting_pm: 1,
    held_gates: 1,
    escalated: 1,
    closed: 3,
  });
  assert.equal(m.coveragePercent, 87);
  assert.equal(m.coverageMin, 80);
});

test("floorModel: lanes are in pipeline order with the open tickets in them", () => {
  const m = floorModel(status);
  assert.deepEqual(
    m.lanes.map((l) => l.stage),
    ["ticket", "spec", "plan", "code", "pr", "gate", "pm"],
  );
  assert.deepEqual(m.lanes.map((l) => l.label), [
    "Ticket",
    "Spec",
    "Plan",
    "Code",
    "PR",
    "Gate",
    "PM",
  ]);
  const byStage = new Map(m.lanes.map((l) => [l.stage, l]));
  assert.deepEqual(byStage.get("ticket").tickets.map((t) => t.ticket), ["GH-103"]);
  assert.deepEqual(byStage.get("spec").tickets.map((t) => t.ticket), ["GH-104"]);
  assert.deepEqual(byStage.get("plan").tickets, []);
  assert.deepEqual(byStage.get("code").tickets.map((t) => t.ticket), ["GH-102"]);
  assert.deepEqual(byStage.get("pr").tickets, []);
  assert.deepEqual(byStage.get("gate").tickets.map((t) => t.ticket), ["GH-101"]);
  assert.deepEqual(byStage.get("pm").tickets.map((t) => t.ticket), ["GH-105"]);
  // The closed ticket is not on the floor.
  assert.ok(!m.lanes.some((l) => l.tickets.some((t) => t.ticket === "GH-100")));
});

test("floorModel: lane medians and ticket ETAs are human durations", () => {
  const m = floorModel(status);
  const byStage = new Map(m.lanes.map((l) => [l.stage, l]));
  assert.equal(byStage.get("ticket").medianText, "1m");
  assert.equal(byStage.get("code").medianText, "1h 30m");
  assert.equal(byStage.get("gate").medianText, "15m");
  const gh103 = byStage.get("ticket").tickets[0];
  assert.equal(gh103.etaText, "5h 10m");
  assert.equal(gh103.overdue, false);
  assert.equal(gh103.title, "Add a watchdog probe");
  const gh101 = byStage.get("gate").tickets[0];
  assert.equal(gh101.etaText, "1h 15m");
  assert.equal(gh101.overdue, true);
  const gh105 = byStage.get("pm").tickets[0];
  assert.equal(gh105.etaText, "<1s");
  assert.equal(gh105.overdue, true);
});

test("floorModel: ticket flags are human-readable strings", () => {
  const m = floorModel(status);
  const card = (ticket) =>
    m.lanes.flatMap((l) => l.tickets).find((t) => t.ticket === ticket);
  assert.deepEqual(card("GH-103").flags, []);
  assert.deepEqual(card("GH-104").flags, ["in progress"]);
  assert.deepEqual(card("GH-102").flags, [
    "in progress",
    "gate held",
    "failing: test",
  ]);
  assert.deepEqual(card("GH-101").flags, ["escalated"]);
  assert.deepEqual(card("GH-105").flags, ["waiting for your review"]);
});

test("floorModel: attention is human sentences and failing checks are rows", () => {
  const m = floorModel(status);
  assert.deepEqual(m.attention, [
    { ticket: "GH-101", text: "GH-101 (Refactor the lane reader): escalated: gate.escalated" },
    { ticket: "GH-102", text: "GH-102 (Fix the flaky merge job): gate held, waiting for a pass/fail resolve" },
    { ticket: "GH-105", text: "GH-105 (Add retry to the webhook): plant manager decision pending" },
  ]);
  assert.deepEqual(m.failingChecks, [
    {
      ticket: "GH-102",
      check: "test",
      text: "2 tests failed: merge::retry, merge::timeout",
    },
  ]);
});

test("floorModel: null input gives an empty floor, never a crash", () => {
  const m = floorModel(null);
  assert.equal(m.project, null);
  assert.equal(m.factory, null);
  assert.equal(m.version, null);
  assert.equal(m.repo, "—");
  assert.deepEqual(m.counts, {
    open: 0,
    in_progress: 0,
    awaiting_pm: 0,
    held_gates: 0,
    escalated: 0,
    closed: 0,
  });
  assert.equal(m.coveragePercent, null);
  assert.equal(m.coverageMin, null);
  assert.equal(m.lanes.length, 7);
  assert.ok(m.lanes.every((l) => l.tickets.length === 0));
  assert.deepEqual(m.attention, []);
  assert.deepEqual(m.failingChecks, []);
});

test("floorModel: a ticket at an unknown stage goes to the other lane", () => {
  const r = {
    project: "p",
    status: {
      factory: "f",
      version: "1",
      repo: null,
      tickets: {
        total: 1,
        open: 1,
        closed: 0,
        in_progress: 0,
        held_gates: 0,
        escalated: 0,
        awaiting_pm: 0,
        items: [
          {
            ticket: "GH-9",
            title: "Mystery",
            open: true,
            stage: "wiring",
            status: "wiring.started",
            gate: null,
            pm: null,
            pr: null,
            active: [],
          },
        ],
      },
      attention: [],
      timing: { stages: [], tickets: [] },
      failing_checks: [],
      coverage: {},
    },
  };
  const m = floorModel(r);
  assert.equal(m.repo, "—");
  assert.equal(m.lanes.length, 8);
  assert.deepEqual(m.lanes[7], {
    stage: "other",
    label: "Other",
    medianText: "—",
    tickets: [
      { ticket: "GH-9", title: "Mystery", stage: "wiring", etaText: "—", overdue: false, flags: [] },
    ],
  });
});

test("reviewQueue: held gates and PM reviews, in ticket order", () => {
  assert.deepEqual(reviewQueue(status), [
    {
      ticket: "GH-102",
      kind: "gate",
      text: "GH-102 (Fix the flaky merge job): gate held, waiting for a pass/fail resolve",
    },
    {
      ticket: "GH-105",
      kind: "pm",
      text: "GH-105 (Add retry to the webhook): plant manager decision pending",
    },
  ]);
});

test("reviewQueue: null input is an empty queue", () => {
  assert.deepEqual(reviewQueue(null), []);
});

test("graphModel: crate level keeps crate and package nodes only", () => {
  const m = graphModel(graph, "crate");
  assert.deepEqual(
    m.nodes.map((n) => n.id),
    ["fabricate-daemon", "fabricate-watchdog", "py:alpha", "fabricate-core"],
  );
  assert.equal(m.nodes.length, 4);
  assert.equal(m.edges.length, 2);
  assert.ok(m.edges.every((e) => e.kind === "normal"));
  assert.deepEqual(m.languages, ["rust", "python"]);
  assert.deepEqual(m.counts, { nodes: 4, edges: 2 });
});

test("graphModel: deterministic layered coordinates at crate level", () => {
  const m = graphModel(graph, "crate");
  const pos = (id) => m.nodes.find((n) => n.id === id);
  // Sources (no incoming dependency edges) sit in the first column,
  // rows sorted by id; fabricate-core depends on two sources, so it is
  // in the second column.
  assert.deepEqual([pos("fabricate-daemon").x, pos("fabricate-daemon").y], [20, 20]);
  assert.deepEqual([pos("fabricate-watchdog").x, pos("fabricate-watchdog").y], [20, 88]);
  assert.deepEqual([pos("py:alpha").x, pos("py:alpha").y], [20, 156]);
  assert.deepEqual([pos("fabricate-core").x, pos("fabricate-core").y], [240, 20]);
  assert.equal(m.width, 420);
  assert.equal(m.height, 220);
  // Every kept edge runs left to right.
  for (const e of m.edges) assert.ok(e.x2 > e.x1);
  assert.deepEqual(
    m.edges.find((e) => e.from === "fabricate-daemon"),
    { from: "fabricate-daemon", to: "fabricate-core", kind: "normal", x1: 180, y1: 42, x2: 240, y2: 42 },
  );
});

test("graphModel: module level keeps everything and is deterministic", () => {
  const a = graphModel(graph, "module");
  const b = graphModel(graph, "module");
  assert.deepStrictEqual(a, b);
  assert.equal(a.nodes.length, 9);
  assert.equal(a.edges.length, 9);
  for (const n of a.nodes) {
    assert.ok(Number.isFinite(n.x) && Number.isFinite(n.y));
  }
  // Dependency edges run left to right; "contains" edges are excluded
  // from the depth and may point either way.
  for (const e of a.edges) {
    if (e.kind !== "contains") assert.ok(e.x2 > e.x1);
  }
  // Rows within a column are sorted by id.
  const col0 = a.nodes
    .filter((n) => n.x === a.nodes[0].x)
    .sort((p, q) => p.y - q.y)
    .map((n) => n.id);
  assert.deepEqual(col0, [...col0].sort());
});

test("graphModel: language badges, with ? for unknown languages", () => {
  const m = graphModel(graph, "module");
  const badge = (id) => m.nodes.find((n) => n.id === id).badge;
  assert.equal(badge("fabricate-core"), "RS");
  assert.equal(badge("fabricate_core::project_view"), "RS");
  assert.equal(badge("py:alpha"), "PY");
  assert.equal(badge("py:alpha.report"), "PY");
  const odd = graphModel(
    {
      nodes: [{ id: "x", name: "x", kind: "package", language: "ruby", path: "." }],
      edges: [],
      languages: ["ruby"],
    },
    "crate",
  );
  assert.equal(odd.nodes[0].badge, "?");
});

test("graphModel: cycles terminate and stay deterministic", () => {
  const cyclic = {
    nodes: [
      { id: "a", name: "a", kind: "crate" },
      { id: "b", name: "b", kind: "crate" },
      { id: "c", name: "c", kind: "crate" },
    ],
    edges: [
      { from: "a", to: "b", kind: "normal" },
      { from: "b", to: "a", kind: "normal" },
      { from: "b", to: "c", kind: "normal" },
    ],
    languages: ["rust"],
  };
  const m1 = graphModel(cyclic, "module");
  const m2 = graphModel(cyclic, "module");
  assert.deepStrictEqual(m1, m2);
  for (const n of m1.nodes) {
    assert.ok(Number.isFinite(n.x) && Number.isFinite(n.y));
  }
});

test("graphModel: empty or missing input gives an empty drawing", () => {
  for (const g of [null, {}, { nodes: [], edges: [] }]) {
    const m = graphModel(g, "crate");
    assert.deepEqual(m, {
      nodes: [],
      edges: [],
      languages: [],
      counts: { nodes: 0, edges: 0 },
      width: 0,
      height: 0,
    });
  }
});

test("configRows: flattens the config view into sorted key/value rows", () => {
  const rows = configRows(config);
  const byKey = new Map(rows.map((r) => [r.key, r.value]));
  assert.equal(byKey.get("factory.name"), "alpha-factory");
  assert.equal(byKey.get("repo.checkout"), "/home/tom/checkouts/alpha");
  assert.equal(byKey.get("webhook.listen"), "127.0.0.1:8765");
  assert.equal(byKey.get("secrets.count"), "2");
  assert.equal(byKey.get("coders.grill.reviewer_name"), "null");
  assert.equal(byKey.get("ci.max_failures"), "2");
  assert.equal(byKey.get("ci.readiness.require_ready"), "true");
  // Arrays are one row of compact JSON, not flattened.
  assert.equal(byKey.get("workers.lanes"), JSON.stringify(config.workers.lanes));
  assert.equal(byKey.get("ci.checks"), JSON.stringify(config.ci.checks));
  assert.equal(byKey.get("system1.hold_paths"), "[]");
  // Sorted by key.
  const keys = rows.map((r) => r.key);
  assert.deepEqual(keys, [...keys].sort());
});

test("configRows: empty and missing input give no rows", () => {
  assert.deepEqual(configRows({}), []);
  assert.deepEqual(configRows(null), []);
  assert.deepEqual(configRows(undefined), []);
});

test("diffPreview: a changed scalar is one minus and one plus line", () => {
  assert.deepEqual(
    diffPreview({
      ok: true,
      key: "webhook.seen_limit",
      old: 1000,
      new: 2000,
      restart_required: false,
      dry_run: true,
    }),
    [
      { sign: "-", text: "1000" },
      { sign: "+", text: "2000" },
    ],
  );
});

test("diffPreview: an unchanged value is context lines", () => {
  assert.deepEqual(
    diffPreview({ ok: true, key: "k", old: 5, new: 5, dry_run: true }),
    [{ sign: " ", text: "5" }],
  );
});

test("diffPreview: an object change is pretty-printed before/after lines", () => {
  const lines = diffPreview({
    ok: true,
    key: "ci",
    old: { a: 1, b: 2 },
    new: { a: 1, b: 3 },
    dry_run: true,
  });
  assert.equal(lines[0].sign, "-");
  assert.equal(lines[0].text, "{");
  assert.equal(lines.at(-1).sign, "+");
  assert.equal(lines.at(-1).text, "}");
  assert.ok(lines.some((l) => l.sign === "-" && l.text.includes('"b": 2')));
  assert.ok(lines.some((l) => l.sign === "+" && l.text.includes('"b": 3')));
});

test("diffPreview: null input is no lines", () => {
  assert.deepEqual(diffPreview(null), []);
});

test("parseValue: valid JSON parses, everything else stays a string", () => {
  assert.equal(parseValue("3"), 3);
  assert.equal(parseValue("true"), true);
  assert.equal(parseValue("abc"), "abc");
  assert.equal(parseValue('"abc"'), "abc");
  assert.deepEqual(parseValue("[1, 2]"), [1, 2]);
  assert.equal(parseValue(""), "");
  assert.equal(parseValue("null"), null);
});

test("pluginRows: one row per plugin, in order", () => {
  assert.deepEqual(pluginRows(plugins), [
    { name: "graphify", kind: "graphify", source: "/opt/graphify", version: "1.2.0", enabled: true },
    { name: "gh-clone", kind: "github", source: "tom/gh-clone", version: null, enabled: false },
  ]);
});

test("pluginRows: null or missing list is no rows", () => {
  assert.deepEqual(pluginRows(null), []);
  assert.deepEqual(pluginRows({}), []);
  assert.deepEqual(pluginRows({ plugins: null }), []);
});

const probe = {
  hardware: {
    cpu: { model: "Ryzen 9", logical_cores: 16 },
    ram: { total_mb: 32768 },
    disk: { free_gb: 512 },
    gpu: { detected: true, count: 2 },
  },
  tier: {
    name: "multi-gpu",
    level: 4,
    coder_slots: 4,
    grill_slots: 2,
    local_model: "70B",
    warnings: ["watch the RAM"],
  },
  machine: { git_version: "2.45.0", fs_type: "ext4", backend: "reflink" },
  tools: [
    { name: "git", path: "/usr/bin/git", found: true },
    { name: "gh", path: null, found: false },
  ],
  summary: "multi-gpu: 16 cores, 32 GiB RAM, 2 GPU(s)",
};

test("probeModel: rows, tools and warnings from the probe result", () => {
  const m = probeModel(probe);
  assert.equal(m.summary, "multi-gpu: 16 cores, 32 GiB RAM, 2 GPU(s)");
  const byLabel = new Map(m.rows.map((r) => [r.label, r.value]));
  assert.equal(byLabel.get("Tier"), "multi-gpu · level 4");
  assert.equal(byLabel.get("Coder slots"), "4");
  assert.equal(byLabel.get("Grill slots"), "2");
  assert.equal(byLabel.get("Local model"), "70B");
  assert.equal(byLabel.get("CPU"), "Ryzen 9 · 16 logical cores");
  assert.equal(byLabel.get("RAM"), "32768 MiB");
  assert.equal(byLabel.get("Disk"), "512 GB free");
  assert.equal(byLabel.get("GPU"), "2 / detected");
  assert.equal(byLabel.get("Git"), "2.45.0");
  assert.equal(byLabel.get("Filesystem"), "ext4");
  assert.equal(byLabel.get("Backend"), "reflink");
  assert.deepEqual(m.tools, [
    { name: "git", found: true, path: "/usr/bin/git" },
    { name: "gh", found: false, path: null },
  ]);
  assert.deepEqual(m.warnings, ["watch the RAM"]);
});

test("probeModel: null input gives safe defaults, never a crash", () => {
  const m = probeModel(null);
  assert.equal(m.summary, "");
  assert.deepEqual(m.tools, []);
  assert.deepEqual(m.warnings, []);
  assert.ok(m.rows.length > 0);
  assert.ok(m.rows.every((r) => typeof r.label === "string" && typeof r.value === "string"));
  const byLabel = new Map(m.rows.map((r) => [r.label, r.value]));
  assert.equal(byLabel.get("RAM"), "—");
  assert.equal(byLabel.get("Disk"), "—");
  assert.equal(byLabel.get("GPU"), "0 / not detected");
  assert.equal(byLabel.get("Local model"), "—");
});

const checkResult = {
  project: "a",
  config: "/x/a/fabricate.toml",
  verdict: "warn",
  checks: [
    { id: "config", label: "Configuration", status: "pass", detail: "/x/a/fabricate.toml", hint: "loaded" },
    { id: "inbox", label: "Inbox", status: "warn", detail: "1 rejected event(s)", hint: "look" },
    { id: "git_repo", label: "Git repository", status: "fail", detail: "not a repo", hint: "clone it" },
  ],
};

test("checkModel: verdict and per-check tones map to the badge classes", () => {
  const m = checkModel(checkResult);
  assert.equal(m.project, "a");
  assert.equal(m.verdict, "warn");
  assert.equal(m.tone, "warn");
  assert.deepEqual(m.checks, [
    { label: "Configuration", status: "pass", tone: "ok", detail: "/x/a/fabricate.toml", hint: "loaded" },
    { label: "Inbox", status: "warn", tone: "warn", detail: "1 rejected event(s)", hint: "look" },
    { label: "Git repository", status: "fail", tone: "bad", detail: "not a repo", hint: "clone it" },
  ]);
});

test("checkModel: null input is an empty model; pass and fail map to ok and bad", () => {
  assert.deepEqual(checkModel(null), {
    verdict: "",
    tone: "warn",
    project: null,
    checks: [],
  });
  assert.equal(checkModel({ verdict: "pass", checks: [] }).tone, "ok");
  assert.equal(checkModel({ verdict: "fail", checks: [] }).tone, "bad");
});

test("onboardModel: a dry run preview keeps the config text and path", () => {
  const m = onboardModel({
    ok: true,
    dry_run: true,
    project: "newrepo",
    repo: "/x/newrepo",
    config: "/x/newrepo/fabricate.toml",
    created_config: true,
    config_text: '[factory]\nname = "newrepo"\n',
    registry: { dry_run: true },
  });
  assert.deepEqual(m, {
    title: "Dry run preview",
    createdConfig: true,
    configPath: "/x/newrepo/fabricate.toml",
    configText: '[factory]\nname = "newrepo"\n',
    dryRun: true,
  });
});

test("onboardModel: a real onboard and null input", () => {
  const m = onboardModel({
    ok: true,
    dry_run: false,
    config: "/x/a/fabricate.toml",
    created_config: false,
    config_text: "[factory]",
  });
  assert.equal(m.title, "Onboarded");
  assert.equal(m.createdConfig, false);
  assert.equal(m.dryRun, false);
  assert.deepEqual(onboardModel(null), {
    title: "",
    createdConfig: false,
    configPath: "",
    configText: "",
    dryRun: false,
  });
});
