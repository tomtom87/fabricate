import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";

import {
  escapeHtml,
  humanDuration,
  projectBadge,
  floorModel,
  reviewQueue,
  ciModel,
  mergeTrainModel,
  graphModel,
  configRows,
  diffPreview,
  parseValue,
  pluginRows,
  probeModel,
  checkModel,
  onboardModel,
  resolveTheme,
  nextTheme,
  readStoredTheme,
  writeStoredTheme,
  modalModel,
  validateModal,
  addProjectModal,
  openTicketModal,
  addPluginModal,
  addRemoteModal,
  isGithubUrl,
  remoteHostModel,
  LOCAL_ONLY_COMMANDS,
  routeCommand,
  resetProjectScopedState,
  githubRepoUrl,
  githubIssueUrl,
  githubPrUrl,
  ticketLinks,
  statusRepoUrl,
  prLabel,
  configFormModel,
  configFieldValue,
  configFormChanges,
  isPrivateHostUrl,
  remoteDraftWarning,
  validateRemoteDraft,
  isValidEnvVarName,
  ENV_VAR_NAME_WARNING,
  remoteEnvVarFieldModel,
  remoteEnvSetupGuide,
  remoteEnvVarNameErrors,
  remoteTestErrorHint,
  networkProbeModel,
  parseSseFrames,
  reduceSseEvent,
  reconnectState,
  streamTarget,
} from "../lib.js";

const fixture = (name) =>
  JSON.parse(readFileSync(new URL(`./fixtures/${name}`, import.meta.url)));

const projects = fixture("projects.json");
const status = fixture("status.json");
const statusReal = fixture("project-status-real.json");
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
  assert.equal(m.repoUrl, "https://github.com/tom/alpha");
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
  assert.equal(m.repoUrl, null);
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
      { ticket: "GH-9", title: "Mystery", stage: "wiring", etaText: "—", overdue: false, flags: [], issueUrl: null, prUrl: null, prText: null },
    ],
  });
});

test("floorModel: ticket cards carry issue and PR links from the fixture", () => {
  const m = floorModel(status);
  const card = (ticket) =>
    m.lanes.flatMap((l) => l.tickets).find((t) => t.ticket === ticket);
  assert.equal(card("GH-103").issueUrl, "https://github.com/tom/alpha/issues/103");
  assert.equal(card("GH-103").prUrl, null);
  assert.equal(card("GH-103").prText, null);
  // A PR given as a URL string links and is labelled from the URL.
  assert.equal(card("GH-101").prUrl, "https://github.com/tom/alpha/pull/41");
  assert.equal(card("GH-101").prText, "PR #41");
  // A PR given as an object {number, url} links to its url.
  assert.equal(card("GH-105").prUrl, "https://github.com/tom/alpha/pull/45");
  assert.equal(card("GH-105").prText, "PR #45");
});

test("reviewQueue: held gates and PM reviews, in ticket order", () => {
  assert.deepEqual(reviewQueue(status), [
    {
      ticket: "GH-102",
      kind: "gate",
      text: "GH-102 (Fix the flaky merge job): gate held, waiting for a pass/fail resolve",
      issueUrl: "https://github.com/tom/alpha/issues/102",
    },
    {
      ticket: "GH-105",
      kind: "pm",
      text: "GH-105 (Add retry to the webhook): plant manager decision pending",
      issueUrl: "https://github.com/tom/alpha/issues/105",
    },
  ]);
});

test("reviewQueue: null input is an empty queue", () => {
  assert.deepEqual(reviewQueue(null), []);
});

// ---- CI result (ci-review-view) ----

const NO_CI_MODEL = { status: null, text: "No CI result recorded.", tone: "none" };

// One `ci` section entry, the shape of `ci_result` in project_view.
const CI_ENTRY = {
  ticket: "GH-1",
  status: "pending",
  event: "ci.pending",
  number: 7,
  commit: "deadbeef",
  missing: [],
  failing: [],
  timed_out: [],
  refused: false,
  reason: null,
};

const withCi = (items) => ({ project: "alpha", status: { ci: { items } } });

test("ciModel: a passed entry gives CI passed with tone ok", () => {
  const m = ciModel(
    withCi([{ ...CI_ENTRY, ticket: "GH-105", status: "passed", event: "ci.passed" }]),
    "GH-105",
  );
  assert.deepEqual(m, { status: "passed", text: "CI passed", tone: "ok" });
});

test("ciModel: a failed entry with failing names the failing checks with tone bad", () => {
  const m = ciModel(
    withCi([
      {
        ...CI_ENTRY,
        ticket: "GH-102",
        status: "failed",
        event: "ci.failed",
        failing: [
          { name: "ci/build", url: "https://ci.example.com/build/7" },
          { name: "CI / test", url: "https://github.com/tom/alpha/runs/7" },
        ],
      },
    ]),
    "GH-102",
  );
  assert.deepEqual(m, {
    status: "failed",
    text: "CI failed · failing: ci/build, CI / test",
    tone: "bad",
  });
});

test("ciModel: a pending entry with missing names the missing checks with tone warn", () => {
  const m = ciModel(
    withCi([
      {
        ...CI_ENTRY,
        ticket: "GH-104",
        status: "pending",
        event: "ci.pending",
        missing: ["CI / docs", "CI / lint"],
      },
    ]),
    "GH-104",
  );
  assert.deepEqual(m, {
    status: "pending",
    text: "CI pending · missing: CI / docs, CI / lint",
    tone: "warn",
  });
});

test("ciModel: a timed-out entry names the timed-out checks with tone bad", () => {
  const m = ciModel(
    withCi([
      {
        ...CI_ENTRY,
        ticket: "GH-101",
        status: "timed_out",
        event: "ci.timed_out",
        timed_out: [{ name: "CI / test", url: "https://github.com/tom/alpha/runs/7" }],
      },
    ]),
    "GH-101",
  );
  assert.deepEqual(m, {
    status: "timed_out",
    text: "CI timed out · timed out: CI / test",
    tone: "bad",
  });
});

test("ciModel: a refused entry mentions the refusal reason", () => {
  const m = ciModel(
    withCi([
      {
        ...CI_ENTRY,
        ticket: "GH-103",
        status: "failed",
        event: "ci.failed",
        refused: true,
        reason: "403 Forbidden",
      },
    ]),
    "GH-103",
  );
  assert.deepEqual(m, {
    status: "failed",
    text: "CI failed · refused: 403 Forbidden",
    tone: "bad",
  });
});

test("ciModel: a ticket without an entry gives No CI result recorded. without throwing", () => {
  const r = withCi([
    { ...CI_ENTRY, ticket: "GH-102", status: "passed", event: "ci.passed" },
  ]);
  assert.deepEqual(ciModel(r, "GH-999"), NO_CI_MODEL);
});

test("ciModel: a missing ci section and null or undefined input give No CI result recorded. without throwing", () => {
  for (const r of [
    null,
    undefined,
    {},
    { project: "alpha" },
    { project: "alpha", status: null },
    { project: "alpha", status: {} },
    { project: "alpha", status: { ci: null } },
    { project: "alpha", status: { ci: "nope" } },
    { project: "alpha", status: { ci: { items: null } } },
    { project: "alpha", status: { ci: { items: "nope" } } },
  ]) {
    assert.deepEqual(ciModel(r, "GH-102"), NO_CI_MODEL, JSON.stringify(r));
  }
});

test("floorModel: real project_status items (no per-item open field) fill the lanes", () => {
  const m = floorModel(statusReal);
  const all = m.lanes.flatMap((l) => l.tickets.map((t) => t.ticket));
  assert.equal(all.length, 6);
  assert.deepEqual(
    [...all].sort(),
    ["ACME-42", "ACME-43", "ACME-44", "ACME-45", "ACME-46", "ACME-47"],
  );
  const byStage = new Map(m.lanes.map((l) => [l.stage, l]));
  assert.deepEqual(byStage.get("code").tickets.map((t) => t.ticket), ["ACME-44"]);
  assert.deepEqual(byStage.get("pm").tickets.map((t) => t.ticket), ["ACME-42"]);
  assert.deepEqual(byStage.get("gate").tickets.map((t) => t.ticket), ["ACME-43"]);
  // The real shape flags in-progress work with in_progress, not active[].
  assert.ok(byStage.get("code").tickets[0].flags.includes("in progress"));
});

test("reviewQueue: real project_status items list the PM review and the held gate", () => {
  assert.deepEqual(reviewQueue(statusReal), [
    {
      ticket: "ACME-42",
      kind: "pm",
      text: "ACME-42 (health-uptime: Report uptime on the health endpoint): plant manager decision pending",
      issueUrl: null,
    },
    {
      ticket: "ACME-43",
      kind: "gate",
      text: "ACME-43 (deploy-manifest: Add the staging deploy manifest): gate held, waiting for a pass/fail resolve",
      issueUrl: null,
    },
  ]);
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
  assert.equal(byLabel.get("LAN interfaces"), "—");
  assert.deepEqual(m.lan, []);
  assert.equal(m.lanQuickFill, "");
});

test("probeModel: hardware.lan fills the LAN row and lanQuickFill", () => {
  const lan = [
    { name: "eth0", ip: "192.168.1.42", prefix_len: 24, network_cidr: "192.168.1.0/24" },
    { name: "tailscale0", ip: "100.64.0.5", prefix_len: 32, network_cidr: "100.64.0.5/32" },
  ];
  const m = probeModel({ ...probe, hardware: { ...probe.hardware, lan } });
  const byLabel = new Map(m.rows.map((r) => [r.label, r.value]));
  assert.equal(
    byLabel.get("LAN interfaces"),
    "eth0 192.168.1.42/24 (network 192.168.1.0/24), tailscale0 100.64.0.5/32 (network 100.64.0.5/32)",
  );
  assert.deepEqual(m.lan, lan);
  assert.equal(m.lanQuickFill, "192.168.1.0/24, 100.64.0.5/32");
});

test("probeModel: machine.lan is the fallback and non-objects are dropped", () => {
  const m = probeModel({
    hardware: {},
    machine: {
      lan: [
        null,
        "nope",
        { name: "wlan0", ip: "10.0.0.9", prefix_len: 8, network_cidr: "10.0.0.0/8" },
      ],
    },
  });
  const byLabel = new Map(m.rows.map((r) => [r.label, r.value]));
  assert.equal(byLabel.get("LAN interfaces"), "wlan0 10.0.0.9/8 (network 10.0.0.0/8)");
  assert.equal(m.lan.length, 1);
  assert.equal(m.lanQuickFill, "10.0.0.0/8");
});

test("networkProbeModel: reachable services, LAN interfaces and counts", () => {
  const m = networkProbeModel({
    targets_spec: "192.168.1.0/24",
    hosts_scanned: 254,
    ports_probed: 254,
    lan_interfaces: [
      { name: "eth0", ip: "192.168.1.42", prefix_len: 24, network_cidr: "192.168.1.0/24" },
    ],
    reachable: [
      { host: "192.168.1.10", port: 7742, service: "fabricate" },
      { host: "192.168.1.11", port: 7742, service: "fabricate" },
    ],
    note: "254 hosts scanned",
  });
  assert.equal(m.hostsScanned, 254);
  assert.equal(m.portsProbed, 254);
  assert.deepEqual(m.reachable, [
    { host: "192.168.1.10", port: 7742, service: "fabricate" },
    { host: "192.168.1.11", port: 7742, service: "fabricate" },
  ]);
  assert.equal(m.lanInterfaces.length, 1);
  assert.equal(m.lanInterfaces[0].name, "eth0");
  assert.equal(m.note, "254 hosts scanned");
});

test("networkProbeModel: null and partial input give safe defaults", () => {
  assert.deepEqual(networkProbeModel(null), {
    hostsScanned: 0,
    portsProbed: 0,
    reachable: [],
    lanInterfaces: [],
    note: "",
  });
  const m = networkProbeModel({ reachable: [null, { host: "1.2.3.4", port: "7742", service: "" }] });
  assert.deepEqual(m.reachable, [{ host: "1.2.3.4", port: 7742, service: "" }]);
  assert.equal(m.note, "");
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

// ---------------------------------------------------------------------------
// theme
// ---------------------------------------------------------------------------

function memoryStorage() {
  const store = new Map();
  return {
    getItem: (k) => (store.has(k) ? store.get(k) : null),
    setItem: (k, v) => store.set(k, v),
  };
}

test("resolveTheme: only the exact string 'light' is light, default dark", () => {
  assert.equal(resolveTheme("light"), "light");
  assert.equal(resolveTheme("dark"), "dark");
  assert.equal(resolveTheme(null), "dark");
  assert.equal(resolveTheme(undefined), "dark");
  assert.equal(resolveTheme("Light"), "dark");
  assert.equal(resolveTheme("blue"), "dark");
});

test("nextTheme flips between light and dark", () => {
  assert.equal(nextTheme("light"), "dark");
  assert.equal(nextTheme("dark"), "light");
});

test("readStoredTheme: missing storage, empty storage and invalid values are dark", () => {
  assert.equal(readStoredTheme(null), "dark");
  assert.equal(readStoredTheme(undefined), "dark");
  const storage = memoryStorage();
  assert.equal(readStoredTheme(storage), "dark");
  storage.setItem("fabricate.theme", "light");
  assert.equal(readStoredTheme(storage), "light");
  storage.setItem("fabricate.theme", "nonsense");
  assert.equal(readStoredTheme(storage), "dark");
});

test("readStoredTheme: a throwing storage falls back to dark", () => {
  const bad = { getItem: () => { throw new Error("denied"); } };
  assert.equal(readStoredTheme(bad), "dark");
});

test("writeStoredTheme: stores the resolved theme and returns it", () => {
  const store = new Map();
  const storage = {
    getItem: (k) => (store.has(k) ? store.get(k) : null),
    setItem: (k, v) => store.set(k, v),
  };
  assert.equal(writeStoredTheme(storage, "light"), "light");
  assert.equal(store.get("fabricate.theme"), "light");
  assert.equal(writeStoredTheme(storage, "bogus"), "dark");
  assert.equal(store.get("fabricate.theme"), "dark");
  // Round trip.
  assert.equal(readStoredTheme(storage), "dark");
  writeStoredTheme(storage, "light");
  assert.equal(readStoredTheme(storage), "light");
});

test("writeStoredTheme: missing or throwing storage is ignored", () => {
  assert.equal(writeStoredTheme(null, "light"), "light");
  assert.equal(writeStoredTheme(null, "bogus"), "dark");
  assert.equal(writeStoredTheme(undefined, "dark"), "dark");
  const bad = { setItem: () => { throw new Error("full"); } };
  assert.equal(writeStoredTheme(bad, "light"), "light");
});

// ---------------------------------------------------------------------------
// modal
// ---------------------------------------------------------------------------

test("modalModel: normalizes labels, defaults and field shapes", () => {
  const m = modalModel({
    title: "T",
    fields: [
      { name: "a", label: "A", type: "text", required: true, placeholder: "p", value: "v", hint: "h" },
      { name: "b", label: "B", type: "select", options: ["x", { value: "y", label: "Why" }] },
      { name: "c", label: "C", type: "weird" },
      { name: "d", label: "D", type: "checkbox", value: true },
    ],
  });
  assert.equal(m.title, "T");
  assert.equal(m.submitLabel, "Save");
  assert.equal(m.cancelLabel, "Cancel");
  assert.deepEqual(m.fields[0], {
    name: "a",
    label: "A",
    type: "text",
    required: true,
    placeholder: "p",
    value: "v",
    options: null,
    hint: "h",
  });
  assert.deepEqual(m.fields[1].options, [
    { value: "x", label: "x" },
    { value: "y", label: "Why" },
  ]);
  // Unknown field types become "text".
  assert.deepEqual(m.fields[2], { name: "c", label: "C", type: "text", required: false, placeholder: "", value: "", options: null, hint: "" });
  assert.equal(m.fields[3].type, "checkbox");
  assert.equal(m.fields[3].value, true);
});

test("modalModel: label defaults, missing fields, null input", () => {
  const m = modalModel({ title: "t", fields: [], submitLabel: "Go", cancelLabel: "No" });
  assert.equal(m.submitLabel, "Go");
  assert.equal(m.cancelLabel, "No");
  assert.deepEqual(m.fields, []);
  assert.deepEqual(modalModel(null), { title: "", submitLabel: "Save", cancelLabel: "Cancel", fields: [] });
});

test("validateModal: required empty or whitespace fails, strings are trimmed", () => {
  const m = addProjectModal();
  const bad = validateModal(m, { name: "   ", config: "" });
  assert.equal(bad.ok, false);
  assert.deepEqual(bad.errors, { name: "Name is required", config: "Config path is required" });
  const good = validateModal(m, { name: "  alpha ", config: "/x/fabricate.toml" });
  assert.equal(good.ok, true);
  assert.deepEqual(good.errors, {});
  assert.deepEqual(good.values, { name: "alpha", config: "/x/fabricate.toml" });
});

test("validateModal: optional fields may be empty; checkbox becomes a boolean", () => {
  const m = addPluginModal();
  const v = validateModal(m, { name: "p", kind: "npm", source: "s", version: "  ", enabled: false });
  assert.equal(v.ok, true);
  assert.deepEqual(v.values, { name: "p", kind: "npm", source: "s", version: "", enabled: false });
  const v2 = validateModal(m, { name: "p", kind: "npm", source: "s", enabled: true });
  assert.equal(v2.values.enabled, true);
});

test("validateModal: missing values and null model are safe", () => {
  assert.deepEqual(validateModal(null, null), { ok: true, errors: {}, values: {} });
  const v = validateModal(openTicketModal(), {});
  assert.equal(v.ok, false);
  assert.deepEqual(v.errors, { ticket: "Ticket is required" });
  assert.deepEqual(v.values, { ticket: "", base: "" });
});

test("preset builders return the documented fields", () => {
  const ap = addProjectModal();
  assert.deepEqual(ap.fields.map((f) => [f.name, f.type, f.required]), [
    ["name", "text", true],
    ["config", "path", true],
  ]);
  assert.equal(ap.fields[1].placeholder, "/abs/path/fabricate.toml");

  const ot = openTicketModal();
  assert.deepEqual(ot.fields.map((f) => [f.name, f.type, f.required]), [
    ["ticket", "text", true],
    ["base", "text", false],
  ]);
  assert.equal(ot.fields[0].placeholder, "GH-123");
  assert.equal(ot.fields[1].placeholder, "origin/main");

  const pl = addPluginModal();
  assert.deepEqual(pl.fields.map((f) => [f.name, f.type, f.required]), [
    ["name", "text", true],
    ["kind", "select", true],
    ["source", "text", true],
    ["version", "text", false],
    ["enabled", "checkbox", false],
  ]);
  assert.deepEqual(pl.fields[1].options, [
    { value: "github", label: "github" },
    { value: "npm", label: "npm" },
    { value: "homebrew", label: "homebrew" },
    { value: "apt", label: "apt" },
    { value: "graphify", label: "graphify" },
  ]);
  assert.equal(pl.fields[4].value, true);
});

// ---------------------------------------------------------------------------
// GitHub links
// ---------------------------------------------------------------------------

test("githubRepoUrl: object form, github forge only, safe segments", () => {
  assert.equal(
    githubRepoUrl({ forge: "github", owner: "tom", name: "alpha" }),
    "https://github.com/tom/alpha",
  );
  // A missing forge counts as github.
  assert.equal(githubRepoUrl({ owner: "tom", name: "alpha" }), "https://github.com/tom/alpha");
  assert.equal(
    githubRepoUrl({ forge: "GitHub", owner: "tom", name: "alpha" }),
    "https://github.com/tom/alpha",
  );
  assert.equal(githubRepoUrl({ forge: "gitlab", owner: "tom", name: "alpha" }), null);
  assert.equal(githubRepoUrl({ forge: "github", owner: "", name: "alpha" }), null);
  assert.equal(githubRepoUrl({ forge: "github", owner: "tom", name: "" }), null);
  assert.equal(githubRepoUrl({ forge: "github", owner: "to/m", name: "alpha" }), null);
  assert.equal(githubRepoUrl({ forge: "github", owner: "to m", name: "alpha" }), null);
  assert.equal(githubRepoUrl({ forge: "github", owner: "to_m-1.x", name: "a.b-c" }), "https://github.com/to_m-1.x/a.b-c");
  assert.equal(githubRepoUrl(null), null);
  assert.equal(githubRepoUrl("tom/alpha"), null);
});

test("githubRepoUrl: string form only accepts github.com URLs", () => {
  assert.equal(githubRepoUrl("https://github.com/tom/alpha/"), "https://github.com/tom/alpha");
  assert.equal(githubRepoUrl("https://github.com/tom/alpha"), "https://github.com/tom/alpha");
  assert.equal(githubRepoUrl("https://gitlab.com/tom/alpha"), null);
  assert.equal(githubRepoUrl("tom/alpha"), null);
  assert.equal(githubRepoUrl(null), null);
});

test("githubIssueUrl: positive integers and numeric strings only", () => {
  const repo = { forge: "github", owner: "tom", name: "alpha" };
  assert.equal(githubIssueUrl(repo, 42), "https://github.com/tom/alpha/issues/42");
  assert.equal(githubIssueUrl(repo, "42"), "https://github.com/tom/alpha/issues/42");
  assert.equal(githubIssueUrl(repo, 0), null);
  assert.equal(githubIssueUrl(repo, -3), null);
  assert.equal(githubIssueUrl(repo, 4.5), null);
  assert.equal(githubIssueUrl(repo, "x"), null);
  assert.equal(githubIssueUrl(repo, null), null);
  assert.equal(githubIssueUrl(null, 42), null);
});

test("githubPrUrl: prefers a github pull URL, else builds from the number", () => {
  const repo = { forge: "github", owner: "tom", name: "alpha" };
  assert.equal(
    githubPrUrl(repo, { number: 7, url: "https://github.com/tom/alpha/pull/7" }),
    "https://github.com/tom/alpha/pull/7",
  );
  assert.equal(githubPrUrl(repo, { number: 7 }), "https://github.com/tom/alpha/pull/7");
  // A non-github pr url is ignored in favour of the built URL.
  assert.equal(
    githubPrUrl(repo, { number: 7, url: "https://gitlab.com/tom/alpha/pull/7" }),
    "https://github.com/tom/alpha/pull/7",
  );
  assert.equal(githubPrUrl(repo, "https://github.com/tom/alpha/pull/9"), "https://github.com/tom/alpha/pull/9");
  assert.equal(githubPrUrl(repo, "https://github.com/tom/alpha/issues/9"), null);
  assert.equal(githubPrUrl(repo, 12), "https://github.com/tom/alpha/pull/12");
  assert.equal(githubPrUrl(repo, 0), null);
  assert.equal(githubPrUrl(repo, null), null);
  assert.equal(githubPrUrl(null, { number: 7 }), null);
});

test("ticketLinks: github_url wins, issue_number falls back, pr handled", () => {
  const repo = { forge: "github", owner: "tom", name: "alpha" };
  assert.deepEqual(
    ticketLinks(repo, {
      github_url: "https://github.com/tom/alpha/issues/5",
      issue_number: 5,
      pr: "https://github.com/tom/alpha/pull/3",
    }),
    { issue: "https://github.com/tom/alpha/issues/5", pr: "https://github.com/tom/alpha/pull/3" },
  );
  assert.deepEqual(
    ticketLinks(repo, { issue_number: 8, pr: { number: 4 } }),
    { issue: "https://github.com/tom/alpha/issues/8", pr: "https://github.com/tom/alpha/pull/4" },
  );
  // An unsafe github_url is ignored in favour of the issue number.
  assert.deepEqual(
    ticketLinks(repo, { github_url: "https://gitlab.com/tom/alpha/issues/9", issue_number: 9 }),
    { issue: "https://github.com/tom/alpha/issues/9", pr: null },
  );
  assert.deepEqual(ticketLinks(repo, {}), { issue: null, pr: null });
  assert.deepEqual(ticketLinks(null, null), { issue: null, pr: null });
});

test("statusRepoUrl: top-level repo_url wins, then the repo object", () => {
  assert.equal(
    statusRepoUrl({
      repo_url: "https://github.com/tom/alpha/",
      status: { repo: { forge: "github", owner: "x", name: "y" } },
    }),
    "https://github.com/tom/alpha",
  );
  assert.equal(
    statusRepoUrl({ status: { repo: { forge: "github", owner: "tom", name: "alpha" } } }),
    "https://github.com/tom/alpha",
  );
  assert.equal(
    statusRepoUrl({ repo_url: "https://gitlab.com/tom/alpha", status: { repo: { forge: "github", owner: "tom", name: "alpha" } } }),
    "https://github.com/tom/alpha",
  );
  assert.equal(statusRepoUrl({ status: { repo: { forge: "gitlab", owner: "t", name: "a" } } }), null);
  assert.equal(statusRepoUrl(null), null);
});

test("prLabel: object, URL string, number and legacy strings", () => {
  assert.equal(prLabel({ number: 45, url: "u" }), "PR #45");
  assert.equal(prLabel("https://github.com/t/a/pull/9"), "PR #9");
  assert.equal(prLabel(12), "PR #12");
  assert.equal(prLabel("GH-41"), "GH-41");
  assert.equal(prLabel(null), null);
  assert.equal(prLabel(""), null);
});

// ---------------------------------------------------------------------------
// structured config form
// ---------------------------------------------------------------------------

const cfgFields = [
  { key: "factory.name", section: "factory", label: "Factory name", type: "string", value: "alpha-factory", editable: true, options: null },
  { key: "ci.max_failures", section: "ci", label: "Max failures", type: "number", value: 2, editable: true, options: null },
  { key: "ci.readiness.require_ready", section: "ci", label: "Require ready", type: "boolean", value: true, editable: true, options: null },
  { key: "system1.adapter", section: "system1", label: "Adapter", type: "enum", value: "qwen", editable: true, options: ["qwen", "claude"] },
  { key: "webhook.secret", section: "webhook", label: "Webhook secret", type: "secret_ref", value: null, editable: false, options: null },
  { key: "secrets.count", section: "secrets", label: "Secrets count", type: "secret_ref", value: 2, editable: false, options: null },
];

test("configFormModel: groups by section in first-appearance order with inputType mapping", () => {
  const sections = configFormModel({ fields: cfgFields });
  assert.deepEqual(
    sections.map((s) => [s.section, s.label]),
    [
      ["factory", "Factory"],
      ["ci", "Ci"],
      ["system1", "System1"],
      ["webhook", "Webhook"],
      ["secrets", "Secrets"],
    ],
  );
  assert.deepEqual(
    sections[1].fields.map((f) => [f.key, f.inputType]),
    [
      ["ci.max_failures", "number"],
      ["ci.readiness.require_ready", "checkbox"],
    ],
  );
  const adapter = sections[2].fields[0];
  assert.equal(adapter.inputType, "select");
  assert.deepEqual(adapter.options, ["qwen", "claude"]);
  assert.equal(sections[3].fields[0].inputType, "badge");
  assert.equal(sections[3].fields[0].editable, false);
  assert.equal(sections[4].fields[0].inputType, "badge");
});

test("configFormModel: missing or non-array fields give no sections", () => {
  assert.deepEqual(configFormModel(null), []);
  assert.deepEqual(configFormModel({}), []);
  assert.deepEqual(configFormModel({ fields: "nope" }), []);
});

test("configFormModel: preserves descriptions and distinct worker lane labels", () => {
  const fields = [
    {
      key: "factory.name",
      section: "factory",
      label: "Factory name",
      type: "string",
      value: "alpha-factory",
      editable: true,
      options: null,
      description: "Display name of this factory, shown in the UI and in reports.",
    },
    {
      key: "workers.lanes.coder.slots",
      section: "workers",
      label: "Coder workers",
      type: "number",
      value: 2,
      editable: true,
      options: null,
      description: "Maximum concurrent jobs for the Coder lane (0 pauses this lane).",
    },
    {
      key: "workers.lanes.grill.slots",
      section: "workers",
      label: "Grill (plan review) workers",
      type: "number",
      value: 1,
      editable: true,
      options: null,
      description: "Maximum concurrent jobs for the Grill (plan review) lane (0 pauses this lane).",
    },
    {
      key: "webhook.path",
      section: "webhook",
      label: "Webhook path",
      type: "string",
      value: "/hook",
      editable: true,
      options: null,
    },
  ];
  const all = configFormModel({ fields }).flatMap((s) => s.fields);
  assert.equal(
    all[0].description,
    "Display name of this factory, shown in the UI and in reports.",
  );
  // A missing description becomes the empty string.
  assert.equal(all[3].description, "");
  const laneLabels = all
    .filter((f) => f.key.startsWith("workers.lanes."))
    .map((f) => f.label);
  assert.deepEqual(laneLabels, ["Coder workers", "Grill (plan review) workers"]);
  assert.notEqual(laneLabels[0], laneLabels[1]);
});

test("configFieldValue: type-aware conversion", () => {
  assert.equal(configFieldValue({ type: "boolean" }, true), true);
  assert.equal(configFieldValue({ type: "boolean" }, false), false);
  assert.equal(configFieldValue({ type: "number" }, "3"), 3);
  assert.equal(configFieldValue({ type: "number" }, "2.5"), 2.5);
  // An invalid number stays a string so the backend rejects it.
  assert.equal(configFieldValue({ type: "number" }, "abc"), "abc");
  assert.equal(configFieldValue({ type: "number" }, ""), "");
  assert.equal(configFieldValue({ type: "string" }, "x"), "x");
  assert.equal(configFieldValue({ type: "enum" }, "qwen"), "qwen");
  assert.equal(configFieldValue({ type: "string" }, null), "");
});

test("configFormChanges: only edited, editable, changed fields", () => {
  const changes = configFormChanges(cfgFields, {
    "factory.name": "alpha-factory", // unchanged
    "ci.max_failures": "5", // number change
    "ci.readiness.require_ready": false, // boolean toggle
    "system1.adapter": "qwen", // unchanged
    "webhook.secret": "x", // not editable
    "secrets.count": 9, // not editable
  });
  assert.deepEqual(changes, [
    { key: "ci.max_failures", value: 5 },
    { key: "ci.readiness.require_ready", value: false },
  ]);
});

test("configFormChanges: a null current value edited to '' is not a change", () => {
  const fields = [
    { key: "a.b", section: "a", label: "B", type: "string", value: null, editable: true, options: null },
  ];
  assert.deepEqual(configFormChanges(fields, { "a.b": "" }), []);
  assert.deepEqual(configFormChanges(fields, { "a.b": "set" }), [{ key: "a.b", value: "set" }]);
  assert.deepEqual(configFormChanges(fields, {}), []);
});

// ---------------------------------------------------------------------------
// remote hosts (s48b)
// ---------------------------------------------------------------------------

test("isGithubUrl: only github.com URLs with a safe non-empty remainder", () => {
  assert.equal(isGithubUrl("https://github.com/tomtom87/fabricate"), true);
  assert.equal(isGithubUrl("https://github.com/o/n/issues/1"), true);
  assert.equal(isGithubUrl("https://github.com/o/n/pull/2"), true);
  assert.equal(isGithubUrl("http://github.com/o/n"), false);
  assert.equal(isGithubUrl("https://github.com.evil.com/o/n"), false);
  assert.equal(isGithubUrl("https://evil.com/o/n"), false);
  assert.equal(isGithubUrl("javascript:alert(1)"), false);
  assert.equal(isGithubUrl("file:///etc/passwd"), false);
  assert.equal(isGithubUrl("https://github.com/"), false);
  assert.equal(isGithubUrl("https://github.com/o n"), false);
  assert.equal(isGithubUrl("https://github.com/o\nn"), false);
  assert.equal(isGithubUrl("https://github.com/o\\n"), false);
  assert.equal(isGithubUrl(null), false);
  assert.equal(isGithubUrl(42), false);
});

test("addRemoteModal: the documented fields and their validation", () => {
  const m = addRemoteModal();
  assert.equal(m.title, "Add remote daemon");
  assert.equal(m.submitLabel, "Add remote");
  assert.deepEqual(
    m.fields.map((f) => [f.name, f.type, f.required]),
    [
      ["name", "text", true],
      ["url", "text", true],
      ["auth_mode", "select", false],
      ["token_env", "text", false],
      ["basic_user_env", "text", false],
    ],
  );
  assert.equal(m.fields[0].placeholder, "gpu-box");
  assert.equal(m.fields[1].label, "Daemon URL");
  assert.equal(m.fields[2].value, "bearer");
  assert.equal(m.fields[3].label, "Environment variable holding the token");
  assert.equal(m.fields[3].placeholder, "FABRICATE_REMOTE_TOKEN");
  assert.equal(
    m.fields[3].hint,
    "Type the NAME of a variable you set in your shell, e.g. FABRICATE_REMOTE_TOKEN — never the token itself.",
  );
  assert.equal(m.fields[4].label, "Environment variable holding the username");
  assert.equal(m.fields[4].placeholder, "FABRICATE_REMOTE_USER");

  // Only name and url are generically required; the env vars are
  // required per auth mode by validateRemoteDraft.
  const bad = validateModal(m, { name: "   ", url: "", auth_mode: "bearer" });
  assert.equal(bad.ok, false);
  assert.deepEqual(bad.errors, {
    name: "Name is required",
    url: "Daemon URL is required",
  });
  const good = validateModal(m, {
    name: " gpu-box ",
    url: "http://100.1.2.3:7742",
    auth_mode: "bearer",
    token_env: "FABRICATE_REMOTE_TOKEN",
  });
  assert.equal(good.ok, true);
  assert.deepEqual(good.values, {
    name: "gpu-box",
    url: "http://100.1.2.3:7742",
    auth_mode: "bearer",
    token_env: "FABRICATE_REMOTE_TOKEN",
    basic_user_env: "",
  });
});

test("addRemoteModal: every field carries a plain-English hint", () => {
  const m = addRemoteModal();
  for (const f of m.fields) {
    assert.ok(f.hint.length > 10, `field ${f.name} has a plain-English hint`);
  }
  assert.deepEqual(
    m.fields.find((f) => f.name === "auth_mode").options,
    [
      { value: "bearer", label: "Bearer token (recommended)" },
      { value: "basic", label: "HTTP Basic (public route / reverse proxy)" },
      { value: "none", label: "None (trusted private network only)" },
    ],
  );
});

test("gui_test_remote_draft is a local-only command", () => {
  assert.ok(LOCAL_ONLY_COMMANDS.has("gui_test_remote_draft"));
  assert.deepEqual(routeCommand("staging", "gui_test_remote_draft", { url: "u" }), {
    cmd: "gui_test_remote_draft",
    args: { url: "u" },
  });
});

test("isPrivateHostUrl: private hosts are true, public hosts are false", () => {
  assert.equal(isPrivateHostUrl("http://localhost:7742"), true);
  assert.equal(isPrivateHostUrl("http://127.0.0.1:7742"), true);
  assert.equal(isPrivateHostUrl("http://10.0.0.5"), true);
  assert.equal(isPrivateHostUrl("http://192.168.1.42/"), true);
  assert.equal(isPrivateHostUrl("http://172.16.0.1"), true);
  assert.equal(isPrivateHostUrl("http://172.31.255.254"), true);
  assert.equal(isPrivateHostUrl("http://100.64.0.10"), true);
  assert.equal(isPrivateHostUrl("http://100.127.9.9"), true);
  assert.equal(isPrivateHostUrl("http://[::1]:7742"), true);
  assert.equal(isPrivateHostUrl("http://gpu-box.local"), true);
  assert.equal(isPrivateHostUrl("http://gpu-box.ts.net:7742"), true);
  assert.equal(isPrivateHostUrl("https://fabricate.example.com"), false);
  assert.equal(isPrivateHostUrl("http://172.15.0.1"), false);
  assert.equal(isPrivateHostUrl("http://172.32.0.1"), false);
  assert.equal(isPrivateHostUrl("http://100.63.0.1"), false);
  assert.equal(isPrivateHostUrl("http://100.128.0.1"), false);
  assert.equal(isPrivateHostUrl("http://8.8.8.8"), false);
  assert.equal(isPrivateHostUrl("not a url"), false);
  assert.equal(isPrivateHostUrl(""), false);
  assert.equal(isPrivateHostUrl(null), false);
});

test("remoteDraftWarning: warns on http:// plus public host only", () => {
  const bearer = remoteDraftWarning({
    url: "http://fabricate.example.com",
    auth_mode: "bearer",
  });
  assert.ok(bearer.includes("unencrypted"), bearer);
  assert.ok(bearer.includes("https://"), bearer);
  const none = remoteDraftWarning({
    url: "http://fabricate.example.com",
    auth_mode: "none",
  });
  assert.ok(none.includes("no TLS"), none);
  assert.ok(none.includes("no authentication"), none);
  // https:// is silent even with no auth.
  assert.equal(remoteDraftWarning({ url: "https://fabricate.example.com", auth_mode: "none" }), "");
  // Private Tailscale and LAN hosts are silent.
  assert.equal(remoteDraftWarning({ url: "http://100.64.0.5:7742", auth_mode: "none" }), "");
  assert.equal(remoteDraftWarning({ url: "http://192.168.1.10:7742", auth_mode: "bearer" }), "");
  assert.equal(remoteDraftWarning({ url: "http://localhost:7742", auth_mode: "none" }), "");
  // Not http at all.
  assert.equal(remoteDraftWarning({ url: "ftp://fabricate.example.com", auth_mode: "none" }), "");
  assert.equal(remoteDraftWarning({}), "");
});

test("validateRemoteDraft: per-auth-mode requirements", () => {
  const bearer = validateRemoteDraft({
    name: "box",
    url: "http://10.0.0.5:7742",
    auth_mode: "bearer",
    token_env: "",
    basic_user_env: "",
  });
  assert.equal(bearer.ok, false);
  assert.deepEqual(bearer.errors, { token_env: "Token / password env var is required" });

  const basic = validateRemoteDraft({
    name: "box",
    url: "https://fabricate.example.com",
    auth_mode: "basic",
    token_env: "FABRICATE_REMOTE_TOKEN",
    basic_user_env: "",
  });
  assert.equal(basic.ok, false);
  assert.deepEqual(basic.errors, { basic_user_env: "Basic username env var is required" });

  const none = validateRemoteDraft({
    name: "box",
    url: "http://192.168.1.5:7742",
    auth_mode: "none",
    token_env: "",
    basic_user_env: "",
  });
  assert.equal(none.ok, true);
  assert.deepEqual(none.errors, {});

  const good = validateRemoteDraft({
    name: " box ",
    url: "  http://10.0.0.5:7742 ",
    auth_mode: "basic",
    token_env: "T",
    basic_user_env: "U",
  });
  assert.equal(good.ok, true);
  assert.deepEqual(good.values, {
    name: "box",
    url: "http://10.0.0.5:7742",
    auth_mode: "basic",
    token_env: "T",
    basic_user_env: "U",
  });

  const badUrl = validateRemoteDraft({ name: "box", url: "ftp://x", auth_mode: "none" });
  assert.equal(badUrl.ok, false);
  assert.equal(badUrl.errors.url, "Daemon URL must start with http:// or https://");

  const noName = validateRemoteDraft({ name: "  ", url: "http://10.0.0.5:7742", auth_mode: "none" });
  assert.deepEqual(noName.errors, { name: "Name is required" });

  // A missing auth_mode defaults to bearer, which requires a token env.
  const noMode = validateRemoteDraft({ name: "box", url: "http://10.0.0.5:7742" });
  assert.deepEqual(noMode.errors, { token_env: "Token / password env var is required" });
});

test("isValidEnvVarName: shell variable names only", () => {
  for (const ok of ["FABRICATE_REMOTE_TOKEN", "_x", "a1"]) {
    assert.equal(isValidEnvVarName(ok), true, ok);
  }
  for (const bad of ["1abc", "a:b", "a=b", "a b", '"tok"', "x/y", "", "user:pass", "sk-abc", null, 42]) {
    assert.equal(isValidEnvVarName(bad), false, String(bad));
  }
});

test("ENV_VAR_NAME_WARNING names the expected format", () => {
  assert.equal(
    ENV_VAR_NAME_WARNING,
    "Enter an environment variable name (letters, numbers, underscores, e.g. FABRICATE_REMOTE_TOKEN) — do not paste the secret value itself.",
  );
});

test("remoteEnvVarFieldModel: bearer, basic and none per mode", () => {
  assert.deepEqual(remoteEnvVarFieldModel("bearer"), {
    visible: true,
    label: "Environment variable holding the token",
    placeholder: "FABRICATE_REMOTE_TOKEN",
    tip: "The name of a shell environment variable that holds the remote daemon's token. Fabricate reads the token from it when connecting; only the name is saved in remotes.toml.",
  });
  // Unknown and empty modes behave like bearer.
  assert.deepEqual(remoteEnvVarFieldModel(""), remoteEnvVarFieldModel("bearer"));
  assert.deepEqual(remoteEnvVarFieldModel("weird"), remoteEnvVarFieldModel("bearer"));
  // Basic: the field holds the password; the username has its own variable.
  assert.deepEqual(remoteEnvVarFieldModel("basic"), {
    visible: true,
    label: "Environment variable holding the password",
    placeholder: "FABRICATE_REMOTE_PASSWORD",
    tip: "The name of a shell environment variable that holds the HTTP Basic password. The username goes in its own variable below. Only the names are saved in remotes.toml.",
  });
  assert.deepEqual(remoteEnvVarFieldModel("none"), { visible: false, label: "", placeholder: "", tip: "" });
});

test("remoteEnvSetupGuide: bearer defaults to FABRICATE_REMOTE_TOKEN when blank", () => {
  const g = remoteEnvSetupGuide({ auth_mode: "bearer", token_env: "", basic_user_env: "" });
  assert.equal(g.title, "How to set this up");
  assert.deepEqual(g.commands, ['export FABRICATE_REMOTE_TOKEN="your-secret-token"']);
  assert.equal(g.note, "Must match the token configured on the remote fabricated daemon.");
  assert.equal(g.steps[0], "Set the secret in your shell before launching Fabricate:");
  assert.equal(
    g.steps[1],
    "Type only the variable name (FABRICATE_REMOTE_TOKEN) in the box above — never paste the secret itself. Fabricate reads the secret from your environment when connecting and only saves the variable name in remotes.toml.",
  );
});

test("remoteEnvSetupGuide: bearer uses a valid typed name, never an invalid one", () => {
  const typed = remoteEnvSetupGuide({ auth_mode: "bearer", token_env: "  MY_TOKEN " });
  assert.deepEqual(typed.commands, ['export MY_TOKEN="your-secret-token"']);
  assert.ok(typed.steps[1].includes("(MY_TOKEN)"), typed.steps[1]);
  // A pasted secret falls back to the default name in the command.
  const invalid = remoteEnvSetupGuide({ auth_mode: "bearer", token_env: "sk-abc:def" });
  assert.deepEqual(invalid.commands, ['export FABRICATE_REMOTE_TOKEN="your-secret-token"']);
  assert.ok(!invalid.commands[0].includes("sk-abc"), "never echo a pasted secret");
});

test("remoteEnvSetupGuide: basic shows one export per variable with defaults", () => {
  const g = remoteEnvSetupGuide({ auth_mode: "basic", token_env: "", basic_user_env: "" });
  assert.deepEqual(g.commands, [
    'export FABRICATE_REMOTE_USER="username"',
    'export FABRICATE_REMOTE_PASSWORD="password"',
  ]);
  assert.equal(g.note, "Must match your reverse proxy's HTTP Basic credentials.");
  assert.equal(g.steps[0], "Set the secret in your shell before launching Fabricate:");
  assert.equal(
    g.steps[1],
    "Type only each variable name (FABRICATE_REMOTE_USER, FABRICATE_REMOTE_PASSWORD) in the boxes above — never paste the secret itself. Fabricate reads the secrets from your environment when connecting and only saves the variable names in remotes.toml.",
  );
});

test("remoteEnvSetupGuide: basic uses valid typed names, falls back per field", () => {
  const g = remoteEnvSetupGuide({
    auth_mode: "basic",
    token_env: "PROXY_PASS",
    basic_user_env: "PROXY_USER",
  });
  assert.deepEqual(g.commands, ['export PROXY_USER="username"', 'export PROXY_PASS="password"']);
  const g2 = remoteEnvSetupGuide({
    auth_mode: "basic",
    token_env: "user:pass",
    basic_user_env: "PROXY_USER",
  });
  assert.deepEqual(g2.commands, [
    'export PROXY_USER="username"',
    'export FABRICATE_REMOTE_PASSWORD="password"',
  ]);
});

test("remoteEnvSetupGuide: none gives no guide", () => {
  assert.equal(
    remoteEnvSetupGuide({ auth_mode: "none", token_env: "T", basic_user_env: "U" }),
    null,
  );
  assert.equal(remoteEnvSetupGuide({ auth_mode: "none" }), null);
});

test("remoteEnvVarNameErrors: per-mode relevance, only non-empty invalid names", () => {
  assert.deepEqual(
    remoteEnvVarNameErrors({ auth_mode: "bearer", token_env: "abc:def" }),
    { token_env: ENV_VAR_NAME_WARNING },
  );
  assert.deepEqual(
    remoteEnvVarNameErrors({ auth_mode: "basic", token_env: "a b", basic_user_env: "x=y" }),
    { token_env: ENV_VAR_NAME_WARNING, basic_user_env: ENV_VAR_NAME_WARNING },
  );
  // Valid or empty names produce no entry.
  assert.deepEqual(
    remoteEnvVarNameErrors({
      auth_mode: "basic",
      token_env: "FABRICATE_REMOTE_PASSWORD",
      basic_user_env: "",
    }),
    {},
  );
  // basic_user_env is not relevant in bearer mode.
  assert.deepEqual(
    remoteEnvVarNameErrors({ auth_mode: "bearer", token_env: "T", basic_user_env: "a:b" }),
    {},
  );
  // none is silent, and missing values are safe.
  assert.deepEqual(
    remoteEnvVarNameErrors({ auth_mode: "none", token_env: "a:b", basic_user_env: "c:d" }),
    {},
  );
  assert.deepEqual(remoteEnvVarNameErrors(null), {});
});

test("validateRemoteDraft: invalid env var names are rejected with the warning", () => {
  const bad = validateRemoteDraft({
    name: "box",
    url: "http://10.0.0.5:7742",
    auth_mode: "bearer",
    token_env: "abc:def",
  });
  assert.equal(bad.ok, false);
  assert.deepEqual(bad.errors, { token_env: ENV_VAR_NAME_WARNING });

  const badBasic = validateRemoteDraft({
    name: "box",
    url: "http://10.0.0.5:7742",
    auth_mode: "basic",
    token_env: "FABRICATE_REMOTE_PASSWORD",
    basic_user_env: "user:pass",
  });
  assert.equal(badBasic.ok, false);
  assert.deepEqual(badBasic.errors, { basic_user_env: ENV_VAR_NAME_WARNING });

  // Valid names still pass.
  const good = validateRemoteDraft({
    name: "box",
    url: "http://10.0.0.5:7742",
    auth_mode: "basic",
    token_env: "FABRICATE_REMOTE_PASSWORD",
    basic_user_env: "FABRICATE_REMOTE_USER",
  });
  assert.equal(good.ok, true);
  assert.deepEqual(good.errors, {});
});

test("remoteTestErrorHint: appends the export fix for unset or empty env vars", () => {
  const unset =
    "the environment variable FABRICATE_REMOTE_TOKEN named by remote gpu-box is not set";
  assert.equal(
    remoteTestErrorHint(unset),
    unset +
      ' — Fix: run export FABRICATE_REMOTE_TOKEN="<secret>" in your shell, then restart Fabricate from that shell.',
  );
  const backticked = "the environment variable `PROD_TOKEN` named by remote draft is empty";
  assert.equal(
    remoteTestErrorHint(backticked),
    backticked +
      ' — Fix: run export PROD_TOKEN="<secret>" in your shell, then restart Fabricate from that shell.',
  );
});

test("remoteTestErrorHint: other messages pass through, non-strings are empty", () => {
  assert.equal(remoteTestErrorHint("connection refused"), "connection refused");
  assert.equal(
    remoteTestErrorHint("the environment variable X is unset"),
    "the environment variable X is unset",
  );
  assert.equal(remoteTestErrorHint(""), "");
  assert.equal(remoteTestErrorHint(null), "");
  assert.equal(remoteTestErrorHint(42), "");
});

test("remoteHostModel: local default with no remotes", () => {
  const m = remoteHostModel({ remotes: [] }, null, null);
  assert.deepEqual(m.options, [{ value: "", label: "Local" }]);
  assert.equal(m.active, "");
  assert.equal(m.isRemote, false);
  assert.equal(m.activeEntry, null);
  assert.equal(m.statusLabel, "Local");
  assert.equal(m.statusKind, "local");
  // A missing remotes result is safe too.
  assert.equal(remoteHostModel(null, "", null).statusKind, "local");
});

test("remoteHostModel: remotes become options and the active entry is found", () => {
  const remotes = {
    remotes: [
      { name: "staging", url: "http://100.1.2.3:7742", token_env: "FABRICATE_REMOTE_TOKEN", token_set: true },
      { name: "prod", url: "http://100.1.2.4:7742", token_env: "PROD_TOKEN", token_set: false },
    ],
  };
  const m = remoteHostModel(remotes, "prod", null);
  assert.deepEqual(m.options, [
    { value: "", label: "Local" },
    { value: "staging", label: "staging" },
    { value: "prod", label: "prod" },
  ]);
  assert.equal(m.active, "prod");
  assert.equal(m.isRemote, true);
  assert.equal(m.activeEntry.name, "prod");
  // Untested with an unset token warns.
  assert.equal(m.statusLabel, "Token unset");
  assert.equal(m.statusKind, "warn");
});

test("remoteHostModel: an untested remote with a set token is plain remote", () => {
  const remotes = {
    remotes: [{ name: "staging", url: "u", token_env: "T", token_set: true }],
  };
  const m = remoteHostModel(remotes, "staging", null);
  assert.equal(m.statusLabel, "Remote");
  assert.equal(m.statusKind, "remote");
});

test("remoteHostModel: test results win over the token state", () => {
  const remotes = {
    remotes: [{ name: "staging", url: "u", token_env: "T", token_set: false }],
  };
  const ok = remoteHostModel(remotes, "staging", { ok: true, version: "0.9.4" });
  assert.equal(ok.statusLabel, "Connected v0.9.4");
  assert.equal(ok.statusKind, "ok");
  const noVersion = remoteHostModel(remotes, "staging", { ok: true, version: null });
  assert.equal(noVersion.statusLabel, "Connected");
  assert.equal(noVersion.statusKind, "ok");
  const bad = remoteHostModel(remotes, "staging", { ok: false, error: "nope" });
  assert.equal(bad.statusLabel, "Unreachable");
  assert.equal(bad.statusKind, "err");
});

test("routeCommand: local-only and non-gui commands are never routed", () => {
  for (const cmd of LOCAL_ONLY_COMMANDS) {
    assert.deepEqual(routeCommand("staging", cmd, { a: 1 }), { cmd, args: { a: 1 } });
  }
  assert.deepEqual(routeCommand("staging", "refresh", {}), { cmd: "refresh", args: {} });
  assert.deepEqual(routeCommand("staging", "use_project", {}), {
    cmd: "use_project",
    args: {},
  });
});

test("routeCommand: no active remote is the identity", () => {
  assert.deepEqual(routeCommand(null, "gui_list_projects", { project: null }), {
    cmd: "gui_list_projects",
    args: { project: null },
  });
  assert.deepEqual(routeCommand("", "gui_list_projects", {}), {
    cmd: "gui_list_projects",
    args: {},
  });
});

test("routeCommand: an active remote rewrites gui_* commands to gui_remote_call", () => {
  assert.deepEqual(routeCommand("staging", "gui_list_projects", { project: null }), {
    cmd: "gui_remote_call",
    args: { remote: "staging", method: "list_projects", params: { project: null } },
  });
  assert.deepEqual(
    routeCommand("staging", "gui_set_config", { project: "a", key: "k", value: 1, dryRun: true }),
    {
      cmd: "gui_remote_call",
      args: {
        remote: "staging",
        method: "set_config",
        params: { project: "a", key: "k", value: 1, dryRun: true },
      },
    },
  );
  // The default args object.
  assert.deepEqual(routeCommand("staging", "gui_probe_hardware"), {
    cmd: "gui_remote_call",
    args: { remote: "staging", method: "probe_hardware", params: {} },
  });
});

test("resetProjectScopedState: clears unsaved config edits and the review", () => {
  const state = {
    activeProject: "alpha",
    configEdits: { "ci.max_failures": "5" },
    review: { ticket: "GH-1", kind: "pm" },
  };
  const out = resetProjectScopedState(state);
  assert.equal(out, state);
  assert.deepEqual(state.configEdits, {});
  assert.equal(state.review, null);
  // Project identity and other state survive the reset.
  assert.equal(state.activeProject, "alpha");
});

test("app.js uses no timers", () => {
  const src = readFileSync(new URL("../app.js", import.meta.url), "utf8");
  assert.ok(!src.includes("setTimeout"), "app.js must not use setTimeout");
  assert.ok(!src.includes("setInterval"), "app.js must not use setInterval");
});

// Extract a top-level function's body (from its opening brace to the
// matching closing brace) so the static check below targets only
// attachHelpTip and not the rest of app.js.
function functionBody(src, name) {
  const start = src.indexOf(`function ${name}`);
  assert.notEqual(start, -1, `${name} must exist in app.js`);
  const bodyStart = src.indexOf("{", start);
  let depth = 0;
  for (let i = bodyStart; i < src.length; i++) {
    if (src[i] === "{") depth++;
    else if (src[i] === "}") {
      depth--;
      if (depth === 0) return src.slice(bodyStart, i + 1);
    }
  }
  throw new Error(`unbalanced braces in ${name}`);
}

test("attachHelpTip inserts the label row before moving the text node", () => {
  const src = readFileSync(new URL("../app.js", import.meta.url), "utf8");
  const body = functionBody(src, "attachHelpTip");
  // The row must be inserted into the label while the text node is still a
  // child of it; moving the text node first (row.append) detaches it, and a
  // later label.replaceChild(row, textNode) throws a NotFoundError DOM
  // Exception that aborts wireRemoteDraftModal.
  assert.ok(body.includes("insertBefore(row"), "attachHelpTip must insertBefore(row, textNode)");
  assert.ok(!body.includes("replaceChild(row"), "attachHelpTip must not replaceChild(row, ...)");
});

// ---- merge train (merge-train-floor) ----

const EMPTY_MERGE_TRAIN = {
  queue: [],
  queued: 0,
  deploy: null,
  queueText: "The merge-train queue is empty.",
  deployText: "No deploy recorded.",
};

const withMergeTrain = (merge_train) => ({
  project: "alpha",
  status: { merge_train },
});

test("mergeTrainModel: three queue entries give three rows in queue order with the head state on position 1", () => {
  const m = mergeTrainModel(
    withMergeTrain({
      queue: [
        { position: 1, ticket: "GH-12", number: 34, commit: "c34", state: "head" },
        { position: 2, ticket: "GH-13", number: 35, commit: null, state: "queued" },
        { position: 3, ticket: "GH-14", number: 36, commit: "c36", state: "queued" },
      ],
      queued: 3,
      head: { ticket: "GH-12", number: 34, commit: "c34" },
      deploy: null,
      failed: [],
    }),
  );
  assert.deepEqual(m.queue, [
    { position: 1, ticket: "GH-12", number: 34, state: "head", label: "#1 GH-12 · PR #34 · head" },
    { position: 2, ticket: "GH-13", number: 35, state: "queued", label: "#2 GH-13 · PR #35 · queued" },
    { position: 3, ticket: "GH-14", number: 36, state: "queued", label: "#3 GH-14 · PR #36 · queued" },
  ]);
  assert.equal(m.queued, 3);
  assert.equal(m.queueText, "");
  assert.equal(m.deployText, "No deploy recorded.");
});

test("mergeTrainModel: an ok deploy record gives a passing line naming the pull request and the ticket", () => {
  const m = mergeTrainModel(
    withMergeTrain({
      queue: [],
      queued: 0,
      head: null,
      deploy: {
        ticket: "GH-12",
        number: 34,
        commit: "c34",
        ok: true,
        exit_code: 0,
        timed_out: false,
      },
      failed: [],
    }),
  );
  assert.deepEqual(m.deploy, {
    ok: true,
    text: "Last deploy: ok (PR #34, GH-12)",
    tone: "ok",
  });
  assert.equal(m.deployText, "");
});

test("mergeTrainModel: a failed deploy that timed out gives a failing line naming the exit code and the timeout", () => {
  const m = mergeTrainModel(
    withMergeTrain({
      queue: [],
      queued: 0,
      head: null,
      deploy: {
        ticket: "GH-12",
        number: 34,
        commit: "c34",
        ok: false,
        exit_code: 1,
        timed_out: true,
      },
      failed: [],
    }),
  );
  assert.deepEqual(m.deploy, {
    ok: false,
    text: "Last deploy: failed (exit 1, timed out)",
    tone: "bad",
  });
});

test("mergeTrainModel: an output field on the deploy record never reaches the model text", () => {
  const m = mergeTrainModel(
    withMergeTrain({
      queue: [],
      queued: 0,
      head: null,
      deploy: {
        ticket: "GH-12",
        number: 34,
        commit: "c34",
        ok: false,
        exit_code: 1,
        timed_out: false,
        output: "RAW-DEPLOY-OUTPUT-NEVER-SHOWN",
      },
      failed: [],
    }),
  );
  assert.ok(m.deploy, "the deploy line is still built from the safe fields");
  assert.equal(m.deploy.ok, false);
  assert.equal(m.deploy.tone, "bad");
  assert.ok(
    !m.deploy.text.includes("RAW-DEPLOY-OUTPUT-NEVER-SHOWN"),
    `the text carries the raw output: ${m.deploy.text}`,
  );
  assert.ok(
    !JSON.stringify(m).includes("RAW-DEPLOY-OUTPUT-NEVER-SHOWN"),
    "no model field carries the raw output",
  );
});

test("mergeTrainModel: a missing merge_train section gives the empty model without throwing", () => {
  assert.deepEqual(
    mergeTrainModel({ project: "alpha", status: { tickets: {} } }),
    EMPTY_MERGE_TRAIN,
  );
});

test("mergeTrainModel: an empty queue with a null deploy gives the empty-queue and no-deploy texts", () => {
  const m = mergeTrainModel(
    withMergeTrain({ queue: [], queued: 0, head: null, deploy: null, failed: [] }),
  );
  assert.deepEqual(m.queue, []);
  assert.equal(m.queued, 0);
  assert.equal(m.deploy, null);
  assert.equal(m.queueText, "The merge-train queue is empty.");
  assert.equal(m.deployText, "No deploy recorded.");
});

test("mergeTrainModel: null and undefined input give the empty model without throwing", () => {
  assert.deepEqual(mergeTrainModel(null), EMPTY_MERGE_TRAIN);
  assert.deepEqual(mergeTrainModel(undefined), EMPTY_MERGE_TRAIN);
});

// ---- SSE live updates (sse-desktop-live-updates, GH-139) ----

// One parsed SSE frame, shaped as parseSseFrames returns it.
const sseFrame = (id, kind, data) => ({ id, event: kind, data });
// A scrubbed data payload as the 1A SSE endpoint emits it.
const sseData = (over = {}) => ({
  project: "alpha",
  kind: "ticket.updated",
  ticket: "GH-1",
  ts_ms: 1000,
  summary: "{}",
  ...over,
});

test("parseSseFrames: a complete frame with id, event and JSON data parses to its fields", () => {
  const buffer = [
    ": keep-alive comment lines are ignored",
    "id: 00000000-0000-4000-8000-000000000042",
    "event: qa.finished",
    'data: {"project":"alpha","kind":"qa.finished","ticket":"GH-139","ts_ms":1234,"summary":"{}","request_id":"qa-000001"}',
    "",
  ].join("\n") + "\n";
  const { frames, rest } = parseSseFrames(buffer);
  assert.equal(frames.length, 1);
  assert.equal(frames[0].id, "00000000-0000-4000-8000-000000000042");
  assert.equal(frames[0].event, "qa.finished");
  assert.deepEqual(frames[0].data, {
    project: "alpha",
    kind: "qa.finished",
    ticket: "GH-139",
    ts_ms: 1234,
    summary: "{}",
    request_id: "qa-000001",
  });
  assert.equal(rest, "");
});

test("parseSseFrames: an incomplete trailing frame stays in rest for the next chunk", () => {
  const buffer = 'id: 1\nevent: a\ndata: {"x":1}\n\nid: 2\nevent: b\ndata: {"y":2}\n';
  const first = parseSseFrames(buffer);
  assert.equal(first.frames.length, 1);
  assert.equal(first.frames[0].id, "1");
  assert.equal(first.frames[0].event, "a");
  assert.deepEqual(first.frames[0].data, { x: 1 });
  // The trailing incomplete frame is kept verbatim for the next chunk.
  assert.equal(first.rest, 'id: 2\nevent: b\ndata: {"y":2}\n');
  // The next chunk completes frame 2 with its terminating blank line.
  const second = parseSseFrames(first.rest + "\n");
  assert.equal(second.frames.length, 1);
  assert.equal(second.frames[0].id, "2");
  assert.equal(second.frames[0].event, "b");
  assert.deepEqual(second.frames[0].data, { y: 2 });
  assert.equal(second.rest, "");
});

test("parseSseFrames: several frames in one buffer and chunked splits across calls", () => {
  const buffer = [
    "id: 1",
    "event: a",
    'data: {"x":1}',
    "",
    "id: 2",
    "event: b",
    "data: line one",
    "data: line two",
    "",
    "id: 3",
    "event: c",
    "data: not-json",
    "",
  ].join("\n") + "\n";
  const { frames, rest } = parseSseFrames(buffer);
  assert.equal(frames.length, 3);
  assert.deepEqual(frames.map((f) => f.id), ["1", "2", "3"]);
  assert.deepEqual(frames[0].data, { x: 1 });
  // Multi-line data: the data: fields are joined with a newline.
  assert.equal(frames[1].data, "line one\nline two");
  // Data that is not JSON stays the raw string.
  assert.equal(frames[2].data, "not-json");
  assert.equal(rest, "");

  // The same buffer delivered in awkward chunks yields the same frames.
  let pending = "";
  const collected = [];
  for (const chunk of [buffer.slice(0, 9), buffer.slice(9, 33), buffer.slice(33)]) {
    pending += chunk;
    const r = parseSseFrames(pending);
    collected.push(...r.frames);
    pending = r.rest;
  }
  assert.deepEqual(collected.map((f) => f.id), ["1", "2", "3"]);
  assert.equal(collected[1].data, "line one\nline two");
  assert.equal(pending, "");
});

test("reduceSseEvent: records the latest event and keeps the recent list bounded to the last 50", () => {
  let state = { latest: null, recent: [] };
  for (let i = 1; i <= 55; i++) {
    state = reduceSseEvent(
      state,
      sseFrame(String(i), "ticket.updated", sseData({ ticket: `GH-${i}`, ts_ms: i })),
    );
  }
  assert.equal(state.latest.id, "55");
  assert.equal(state.latest.kind, "ticket.updated");
  assert.equal(state.latest.project, "alpha");
  assert.equal(state.latest.ticket, "GH-55");
  assert.equal(state.latest.ts_ms, 55);
  assert.equal(state.recent.length, 50);
  assert.equal(state.recent[0].id, "6");
  assert.equal(state.recent[49].id, "55");
});

test("reduceSseEvent: a duplicate id is ignored", () => {
  let state = { latest: null, recent: [] };
  state = reduceSseEvent(state, sseFrame("1", "a", sseData({ kind: "a", ts_ms: 1 })));
  state = reduceSseEvent(state, sseFrame("2", "b", sseData({ kind: "b", ts_ms: 2 })));
  const before = state;
  // Replaying the id that is already the latest is ignored.
  const afterLatest = reduceSseEvent(
    before,
    sseFrame("2", "b", sseData({ kind: "b", ts_ms: 2 })),
  );
  assert.deepEqual(afterLatest, before);
  // Replaying an id that is only in the recent list is ignored too.
  const afterRecent = reduceSseEvent(
    before,
    sseFrame("1", "a", sseData({ kind: "a", ts_ms: 1 })),
  );
  assert.deepEqual(afterRecent, before);
  assert.equal(afterRecent.recent.length, 2);
});

test("reduceSseEvent: the input state is not mutated", () => {
  const event1 = {
    id: "1",
    kind: "a",
    project: "alpha",
    ticket: "GH-1",
    request_id: null,
    ts_ms: 1,
    summary: "{}",
  };
  const state = { latest: event1, recent: [event1] };
  const snapshot = JSON.parse(JSON.stringify(state));
  const next = reduceSseEvent(
    state,
    sseFrame("2", "b", sseData({ kind: "b", ticket: "GH-2", ts_ms: 2 })),
  );
  // The input state is untouched.
  assert.deepEqual(state, snapshot);
  assert.equal(state.latest.id, "1");
  assert.equal(state.recent.length, 1);
  // A new state is returned carrying the new latest event.
  assert.notEqual(next, state);
  assert.equal(next.latest.id, "2");
  assert.equal(next.recent.length, 2);
});

test("reconnectState: the backoff grows exponentially up to the cap and resets after a successful connection", () => {
  let s = reconnectState(null, "error");
  const base = s.delayMs;
  assert.ok(base > 0, "the base delay is positive");
  // Each failure doubles the delay.
  s = reconnectState(s, "error");
  assert.equal(s.delayMs, base * 2);
  s = reconnectState(s, "error");
  assert.equal(s.delayMs, base * 4);
  // It keeps growing until it reaches the cap, where it stays pinned.
  for (let i = 0; i < 30; i++) s = reconnectState(s, "error");
  const capped = s.delayMs;
  s = reconnectState(s, "error");
  assert.equal(s.delayMs, capped, "the delay stays pinned at the cap");
  // A successful connection resets to the base.
  s = reconnectState(s, "connected");
  assert.equal(s.delayMs, base);
  // The next failure after the reset starts at the base again.
  s = reconnectState(s, "error");
  assert.equal(s.delayMs, base);
});

test("streamTarget: a named remote with an active project streams that project, and the local host with no selected project streams *", () => {
  const remotes = [{ name: "prod" }, { name: "staging" }];
  // A named remote with an active project streams that project.
  assert.deepEqual(streamTarget("prod", remotes, "alpha"), {
    remote: "prod",
    project: "alpha",
  });
  // The local host (null) with no selected project streams *.
  assert.deepEqual(streamTarget(null, remotes, null), { remote: "", project: "*" });
  // The local host (empty string) with no selected project streams *.
  assert.deepEqual(streamTarget("", remotes, ""), { remote: "", project: "*" });
  // A named remote that is not in the remotes list falls back to the local host.
  assert.deepEqual(streamTarget("ghost", remotes, "alpha"), {
    remote: "",
    project: "alpha",
  });
});

test("the sse helpers use no setInterval", () => {
  const src = readFileSync(new URL("../lib.js", import.meta.url), "utf8");
  for (const name of ["parseSseFrames", "reduceSseEvent", "reconnectState", "streamTarget"]) {
    const body = functionBody(src, name);
    assert.ok(!body.includes("setInterval"), `${name} must not use setInterval`);
  }
});
