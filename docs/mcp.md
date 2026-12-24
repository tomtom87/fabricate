# The MCP server

`fabricated --config fabricate.toml mcp` speaks the [Model Context
Protocol](https://modelcontextprotocol.io) over **stdio** so an MCP client
(Claude Code, Claude Desktop, Cursor, Qwen Code CLI, OpenCode, Grok, ...) can read and steer the factory
without a bespoke chat client.

- Transport: newline-delimited JSON-RPC 2.0. One message per line on stdin, one
  response per line on stdout. Nothing else is ever written to stdout
  (diagnostics go to stderr). It exits 0 when stdin closes.
- Protocol: it answers `initialize` with the client's `protocolVersion` when it is
  one of `2025-06-18`, `2025-03-26`, `2024-11-05`, else `2025-06-18`. Capabilities:
  `tools` and `resources`. `ping`, `tools/list`, `resources/list` and `resources/read` work;
  notifications are never answered.
- No network listener, no timers, no threads, no new dependencies, and no lock
  (like `state`), so it is safe next to a running daemon.
- Reads (`factory_status`, `get_metrics`, `tail_logs`, `list_tickets`, `get_ticket`, `get_config`, `project_status`, `code_graph`) use the same
  code as `fabricated state`, `metrics` and `log`, plus one read-only ticket view. Changes
  (`emit_event`, `open_ticket`, `close_ticket`, `pm_decide`, `resolve_gate`) go over the existing [control socket](control.md), so its
  invariants (dispatcher-owned kinds refused, ticket name checks) stay the single
  source of truth. They need `fabricated control` to be running (Unix only);
  otherwise the tool returns an error that says the control channel is "not running".

## Tools

| Tool | Arguments | Result |
|---|---|---|
| `factory_status` | none | the JSON `fabricated state` prints |
| `get_metrics` | `since_ms?` integer >= 0 | the [metrics](metrics.md) summary |
| `tail_logs` | `last?` integer >= 0 (default 20), `kind?` string (`gate.*` is a prefix match) | the last events, oldest first |
| `emit_event` | `kind` string, `payload?` object, `source?` string (default `mcp`) | the control reply (`ok`, `event_id`, `kind`) |
| `open_ticket` | `ticket` string, `base?` string | the control reply for `ticket.opened` |
| `close_ticket` | `ticket` string | the control reply for `ticket.closed` |
| `list_tickets` | none | every tracked ticket in plain context (see below) |
| `get_ticket` | `ticket` string | one ticket in full (see below); an unknown ticket is a tool error |
| `get_config` | none | the factory's configuration, with no secret values (see below); the JSON `fabricated config` prints |
| `project_status` | none | version, repo, ticket counts, gate pass rate and what waits on a human (see below); the JSON `fabricated project-status` prints |
| `code_graph` | `level` (optional) | the managed repo's dependency graph: crate level by default, module level with `level: "module"` (see below); the JSON `fabricated graph [--modules]` prints |
| `set_config` | `key` string, `value` any JSON, `dry_run?` boolean (default false) | the result of changing one setting in `fabricate.toml` (see below); the JSON `fabricated config set` prints |
| `list_plugins` | `kind?` string | the plugin/source registry from `fabricate.toml` with the known kinds (see below); the JSON `fabricated plugins` prints |
| `add_plugin` | `name`, `kind`, `source` strings, `version?` string, `enabled?` boolean (default true), `dry_run?` boolean | the result of registering one plugin (see below) |
| `remove_plugin` | `name` string, `dry_run?` boolean | the result of removing one plugin (see below) |
| `enable_plugin` | `name` string, `dry_run?` boolean | the result of enabling one plugin (see below) |
| `disable_plugin` | `name` string, `dry_run?` boolean | the result of disabling one plugin (see below) |
| `list_projects` | `include_status` (boolean, default false; s37) | the registered projects of this install: registry path, `selected`, and each project's `name`, `config`, `selected` and `exists`, with `counts.total` (s31, see below) |
| `add_project` | `name`, `config` (both required), `dry_run` (bool, default false) | adds a project to the user-level project registry: the name is validated, `config` (absolute path to a `fabricate.toml`) is canonicalized and loaded, and the entry is appended; the first project added to an empty registry becomes `selected`. Returns the same JSON as `fabricated projects add`. Unknown or invalid input is a tool error (s32) |
| `remove_project` | `name` (required), `dry_run` (bool, default false) | removes a project from the registry by name; removing the selected project clears `selected`. An unknown name is a tool error (s32) |
| `use_project` | `name` (required), `dry_run` (bool, default false) | selects a project in the registry by name. An unknown name is a tool error (s32) |
| `pm_decide` | `ticket` string, `decision` one of `approve`, `revise`, `respec`, `note?` string, `by?` string (default `mcp`) | the control reply for the plant manager's decision (`ok`, `event_id`, `kind`, `revision`, `decision`, `posted`, `post_error?`) |
| `resolve_gate` | `ticket` string, `decision` one of `pass`, `fail`, `reason?` string, `by?` string (default `mcp`) | the control reply for `gate.resolve`; refused unless the ticket's gate is held |

A tool result is one text content item holding the JSON value, with `isError`
false. A failure at run time (no control socket, a refused kind, an inbox error)
is `isError` true with the message as text, not a JSON-RPC error. An unknown tool,
a missing or wrongly typed argument, or an unknown argument is a JSON-RPC
`-32602 Invalid params`.

## Ticket context

The CLI equivalents are `fabricated --config fabricate.toml tickets` and `fabricated --config fabricate.toml ticket <id>`, which print the same JSON (s47).

`list_tickets` and `get_ticket` answer in words, not bare ticket numbers. A ticket is tracked
when it has a ticket record or appears in the inbox history. Each entry has `ticket`, `title`
(the first heading of its spec, else the fetched issue's title), `open`, `branch`, `stage` and
`status` (from its last event), `last_event`, `plan`, `code`, `gate`, `pm` and `pr` status, and
`active`: the lane jobs running for it. `get_ticket` adds the full `record`, `spec` text (first
16000 bytes), `plan_record`, `code_record`, `gate_record`, `pm_record`, `merge_record` and its last
20 `events`. Both are read-only and take no lock.

## Configuration and project status

`get_config` (`fabricated config`) returns the effective values: `factory` (`name`, `state_root`), `repo`
(null, or `forge`, `owner`, `name`, `full_name`, `checkout`), `paths`, `workers` (`lanes`, `routes`, `watchdog`),
`coders` (`coder`, `planner`, `plan_writer`, `grill`), `ci` (`checks`, `max_failures`, `base`, `readiness`, `hooks`,
`merge`), `system1`, `specs` (`limits`), `webhook`, `plant_manager` and `secrets`. It never contains a secret:
`webhook.secret_configured`, `ci.merge.token_configured` and `secrets.count` are only booleans and a count.

`project_status` (`fabricated project-status`) returns `version` (the workspace semver), `factory`, `repo`, `tickets`
(`total`, `open`, `closed`, `in_progress`, `held_gates`, `escalated`, `awaiting_pm` and `items` for every open ticket),
`gates` (`passed`, `failed`, `pass_rate_percent`, null with no results), `code` (`done`, `failed`, `rejected`,
`escalated`) and `attention`: one entry per reason (`awaiting_pm`, `held_gate`, `escalated`) per open ticket, which is
everything waiting on a human. Both are read-only and take no lock.

Added 2026-12-14 (s24): `project_status` also returns four fields for the Project Status surface:
- `timing`: `stages` (one `{stage, samples, median_ms}` per pipeline stage, in the order `ticket`, `spec`, `plan`, `code`,
  `pr`, `gate`, `pm`; medians over the durations of the 20 most recently closed tickets, null with no samples), `tickets`
  (one `{ticket, title, stage, in_stage_ms, remaining_stages, eta_ms, overdue}` per open ticket; `eta_ms` is the time left in the current stage, `max(0, median -
  in_stage_ms)` (since s29; it used to be the whole current-stage median), plus the sum of the medians of every later
  stage, null when the stage is unknown or any of those medians is null. `overdue` (s29) is true when `in_stage_ms` is
  strictly greater than the current stage's median, otherwise false) and `now_ms` (the
  latest event time in the history, so no clock is read). A stage's time runs from its first event for a ticket to the first
  later event of a later stage, or to `ticket.closed`.
- `failing_checks`: for each open ticket, the checks with status fail in its latest gate report, as `{ticket, title, check, reason}`.
- `bugs`: `{open, items: [{ticket, title, labels}]}` for open forge tickets (`GH-<n>`) whose issue file
  `<state_root>/issues/<n>.md` has a `Labels:` line containing `bug` (any case). Gap: tickets not opened from a forge issue,
  or whose issue file is missing, have no stored labels, so they are never counted as bugs.
- `open_questions`: the `attention` entries whose kind is `awaiting_pm` or `held_gate`, the same objects.

Added 2026-12-14 (s26): `project_status` also returns `coverage` for the Logs & Coverage surface (fourteen tools, seven resources
unchanged; no new tool or command):
- `configured` (a gate check of kind `coverage` is configured), `min_percent` (that check's minimum, default 50) and `history_len` (10).
- `project`: the latest coverage result across all gate records, open or closed tickets, as
  `{ticket, check, percent, min_percent, status, passed, event_id, at_ms}`, or null when no gate run recorded coverage.
- `tickets`: one entry per open ticket, in open-ticket order, with the same fields plus `title` and `history`, the `percent` of its
  last 10 coverage results, oldest first (nulls kept), for a sparkline. All null with `history` [] when the ticket has no coverage result.
- A coverage result is a gate check of kind `coverage` in a gate report. `percent` is the total covered lines over the total lines of
  the changed code files in its detail (integer), null when there are no files or lines. `min_percent` comes from the result's detail,
  else the configured coverage check. `status` is `pass`, `fail` or `hold`; `passed` is true only for pass. `at_ms` is the time of the
  gated event named by the report's `event_id`, null when that event is not in the history; the latest project sample is the one with
  the greatest `at_ms` (null counts as 0), ties by the later report, then ticket name ascending.
- `gap`: coverage is measured per gate run over the changed code files only; there is no whole-repo coverage.

Added 2026-12-24 (merge-train-status): `project_status` also returns `merge_train`, computed
read-only from the files the merge-train stage writes under `<state_root>/state/merge-train/`
([merge.md](merge.md)):
- `queue`: the entries of `queue.json` in queue order, each `{position, ticket, number, commit, state}`
  with `position` 1-based (1 is the head), `commit` the recorded head SHA or null, and `state` `head`
  for position 1 and `queued` for the rest; empty when the queue is empty or the file is absent.
- `queued`: the number of queue entries.
- `head`: `{ticket, number, commit}` of position 1, or null when the queue is empty.
- `deploy`: the most recently written record in `deploy/` (latest modification time, ties broken by
  the higher pull request number) as `{ticket, number, commit, ok, exit_code, timed_out}` — without
  its `output` — or null when no deploy record exists; an unreadable or malformed latest record is
  null.
- `failed`: the entries of `failed.json` (`ticket`, `number`, `reason`, `refused`), empty when absent.

A missing, unreadable or malformed directory or file gives the empty/null values, never an error, so
the status stays available. Read-only: no lock, no write, no new event, no new config key, and no
timers, no polling, no sleeps (RULES.md §1).

Added 2026-12-24 (ci-status): `project_status` also returns `ci`, computed read-only from the inbox
history ([ci-module.md](ci-module.md)): `{"items": [...]}` with one entry per open ticket that has a CI
result, in the same order as `tickets.items`, each entry the ticket's latest `ci.*` event (kind
`ci.pending`, `ci.passed`, `ci.failed` or `ci.timed_out`, payload `ticket` naming the ticket) — a later
`ci.*` event for the same ticket replaces the earlier result. Each entry is `{ticket, status, event,
number, commit, missing, failing, timed_out, refused, reason}`: `ticket` is the payload `ticket`, the
ticket the entry was found for; `status` is the part of the kind after `ci.`, `event` is the kind,
`number`, `commit` and `reason` are the payload values (null when absent),
`missing`, `failing` and `timed_out` are the payload arrays (empty when absent), and `refused` is true
only when the payload has `refused: true`. A ticket without a `ci.*` event is left out, closed tickets
are left out, and with no `ci.*` events at all `ci` is `{"items": []}`. Read-only: no lock, no write, no
new event, no new config key, and no timers, no polling, no sleeps (RULES.md §1).

## Changing the configuration

Added 2026-12-14 (s25): `set_config` (fourteen tools) changes one factory setting in `fabricate.toml` by its
`get_config` key, for example `workers.lanes.code.slots`, `ci.max_failures` or `plant_manager.post_decisions`.
The CLI form is `fabricated --config F config set <key> <json-value> [--dry-run]`; a value that is not valid JSON is
taken as a string, so `config set factory.name demo` works, and plain `config` still prints the read-only view.
Missing arguments are a usage error.

- Result: `{"ok": true, "key", "old", "new", "restart_required", "dry_run"}`, where `old` and `new` are the key's values
  in the `get_config` view before and after. `restart_required` is true only when the file changed and the key is one
  of the restart-only keys (see Hot config reload below); hot keys give false because a running `fabricated run`
  applies them, and false when `old` equals `new` (then nothing is written). `audit_error` is added when the
  change was written but its audit event could not be recorded.
- `dry_run` true validates everything and reports the result, but writes nothing and records no event.
- The edit uses `toml_edit`, so comments and formatting in the file survive; missing tables such as `[gates]` are
  created. The whole resulting file is re-parsed with the normal config loader before writing; if it would no longer
  load, the call fails with `config would no longer load: ...` and the file is untouched. The write is atomic
  (temp file and rename).
- Accepted values: a string, a boolean, a non-negative integer, an array of strings, or an array of arrays of strings.
- Secret keys are refused before anything else, with an error that mentions "secret" and never echoes any value:
  `webhook.secret`, `ci.merge.token`, anything under `secrets`, and keys ending in `secret_configured` or
  `token_configured`. An unknown key fails with `unknown config key <key>`; a lane or check that does not exist fails
  with `unknown lane <name>` or `unknown check <name>`.
- After a successful write, a `config.changed` event (source `config`, payload `key`, `old`, `new`) is recorded in the
  inbox history.
- Adding or removing lanes or checks, worker routes and `ci.checks.<name>.kind` are not supported yet. Over MCP the
  config file is the one the server was started with.

Dependency: `toml_edit` 0.22 is now a direct dependency of `fabricate-core`. It was already in `Cargo.lock` as a
dependency of `toml` 0.8, so no new crate is downloaded; it is used because it edits the TOML document in place and
keeps comments and formatting, which the plain `toml` parser would drop on rewrite.

## Plugins and repos

Added 2026-12-14 (s27): a registry of plugins and sources in `fabricate.toml` (seventeen tools, eight resources). It records
configuration only: nothing is installed, downloaded, executed or contacted. Each entry is a `[[plugins]]` table with
`name` (unique, 1-64 chars of `[a-z0-9._-]`, starting with a letter or digit), `kind`, `source`, optional `version`
(charset `[A-Za-z0-9._+~:-]`, max 64) and optional `enabled` (default true).

- Kinds live in one table in `plugins.rs`, so a new kind is one row: `github` (`owner/repo` or an https://github.com URL),
  `npm` (package name, optional `@scope/` prefix), `homebrew` (formula, or `user/tap/formula`), `apt` (package name) and
  `graphify` (an absolute path, an https URL or `owner/repo`).
- Every source is 1-200 chars with no whitespace, no control characters, none of the shell metacharacters
  (`; | & $`, backtick, quotes, `< > \ ( ) { } * ? !`), and no URL userinfo, so no credential can be stored. A rejected
  source is never echoed in the error.
- `list_plugins` (`fabricated --config F plugins [list [--kind K]]`) returns `{"plugins": [{name, kind, source, version,
  enabled}], "kinds": [{name, summary, source_hint}], "counts": {"total", "enabled"}}`; an unknown kind filter is an error.
  `get_config` and `fabricate://config` also carry the `plugins` array.
- `add_plugin` (`plugins add <name> <kind> <source> [--version V] [--disabled] [--dry-run]`) and `remove_plugin`
  (`plugins remove <name> [--dry-run]`) return `{"ok": true, "action": "added"|"removed", "plugin", "restart_required",
  "dry_run"}`. A duplicate name fails with `plugin <name> already exists`, an unknown one with `unknown plugin <name>`.
- `enable_plugin` and `disable_plugin` (`plugins enable|disable <name> [--dry-run]`, added 2026-12-15, s34; twenty-three tools, eight resources) set `enabled` on one entry through the same pipeline (one `set_plugin_enabled` behind the CLI and MCP) and return the same shape with `action` `enabled`, `disabled` or `unchanged`. Toggling to the state a plugin already has is `unchanged`: nothing is written and no `config.changed` event is recorded. An unknown name is `unknown plugin <name>`. `list_plugins` and `fabricate://plugins` show the new `enabled` after the write. Nothing is installed or executed.
- Edits share the `set_config` pipeline (one `apply_edit` function): comments are kept, the whole file is re-validated
  before an atomic write, `dry_run` writes and records nothing, and a `config.changed` event with key `plugins.<name>`
  (`old` or `new` null) is recorded after a write. `restart_required` is false: plugin edits are hot.
- Over MCP the config file is the one the server was started with.

## Hot config reload

Added 2026-12-14 (s28): a running `fabricated run` applies config edits without a restart. Every real edit through
`set_config`, `add_plugin`, `remove_plugin`, `fabricated config set` or `fabricated plugins` records a `config.changed`
event; the daemon's existing filesystem watcher delivers it (no timers, no file polling). The daemon re-reads
`fabricate.toml` through the same loader and validation as at start (`Config::load_resolved`), rebuilds its router and
lanes (added slots wake waiting jobs) and leaves in-flight jobs alone.

- Hot keys (applied at once): lanes and slots, routes, gates/ci, coders, watchdog, specs limits and paths, worktrees
  root, `repo.checkout`, `factory.name`, `plugins.*`.
- Restart-only keys (read only at start by the webhook listener, the control socket or the MCP server):
  `factory.state_root`, `webhook.*` (including `webhook.secret`), `plant_manager.*`, `repo.forge`, `repo.owner`,
  `repo.name`. A reload keeps their current values, so nothing is half-applied, and lists the changed ones in
  `pending_restart`; restart those processes to apply them.
- On success the daemon prints `{"status":"reloaded","pending_restart":[...],"factory":name}` and marks the event
  processed. If the file is invalid or unreadable, or would move `factory.state_root`, the old config stays, the event
  is rejected with the reason, and the daemon prints `{"status":"reload_failed","error":...}` and keeps serving.
- A hand-edited file is picked up by emitting the event: `fabricated emit config.changed` (an empty payload is fine).
- `fabricated drain`, the `webhook`, `control` and `mcp` processes, and the startup backlog drain of `run` read config
  at start and do not apply `config.changed` themselves.

## Code graph

`code_graph` (`fabricated graph`) returns the managed repo's crate dependency graph, built from
`cargo metadata --format-version 1 --no-deps` run in `repo.checkout`: `repo`, `checkout`, `ok`, `error`,
`nodes`, `edges` and `counts` (`nodes`, `edges`). Each node is a workspace crate: `id` and `name` (the crate name),
`kind` (`crate`), `version` and `path` (its directory relative to the workspace root, `.` for a root package).
Each edge is `from`, `to` (crate names; `from` depends on `to`) and `kind` (`normal`, `dev` or `build`);
dependencies on crates outside the workspace are left out. Nodes are sorted by name, edges by (from, to, kind).
When no checkout is configured, the checkout has no `Cargo.toml`, or `cargo metadata` fails, the result is the same
object with `ok` false, an `error` text and empty `nodes`/`edges` (the CLI still exits 0). Read-only, takes no lock.

Added 2026-12-14 (s30): module level. `code_graph` with `level: "module"` (`fabricated graph --modules`) returns the same
object with the crates' modules added: each module node has `id` (`<crate ident>::<module path>`, the crate ident with `-`
written as `_`), `name`, `kind` (`module`), `crate` (the package name) and `path` (its file relative to the workspace root).
Nodes are the crate nodes followed by the module nodes sorted by id. Edges add `contains` (from a crate or module to its
child module) and `uses` (from the module or crate holding a `use` statement to the deepest known module or crate the path
resolves to; paths to external crates and self-edges are left out); duplicates are removed and edges are sorted by
(from, to, kind). Module files are found by following `mod NAME;` declarations from each crate's lib root (or its bin root
when it has no lib), trying `NAME.rs` then `NAME/mod.rs`. The scan is line-based: macros, `cfg` gating, `#[path]` and
`include!` are not understood, and mods inside functions belong to the enclosing module. A `mod` cycle cannot recurse
forever: a file already read or scanned is not followed again, and the module reached through the cycle keeps its node and
`contains` edge. `level: "crate"` or no `level` gives the crate graph exactly as before; any other `level` is a tool error
naming the allowed values. The resource `fabricate://graph` stays crate level. `fabricated graph` with any argument other
than `--modules` is a usage error.

Added 2026-12-18 (s44): multi-language code graph. `code_graph` and `fabricated graph [--modules]` now cover Rust,
Python, JavaScript/TypeScript and Go, and polyglot repos get one merged graph. The result gains a `languages` array:
the languages found, in the fixed order `rust`, `python`, `javascript`, `go` (empty on every error). Rust keeps its
crate and module output exactly as before. When the checkout root has no `Cargo.toml`, the topmost nested
`Cargo.toml` directories (for example `src-tauri/` in a Tauri app) are read as the Rust roots, and their node paths
are written relative to the checkout. One shared walker (`lang_graph::walk_files`) lists the files, skipping symlinks
and the directories `.git`, `.venv`, `venv`, `__pycache__`, `node_modules`, `target`, `dist`, `build`, `.tox`, `.pytest_cache`, `vendor`
and any other directory whose name starts with a dot. Each language has its own extractor over that file map, and one
shared helper builds the package and module views:

- Python (`.py`): a directory with `__init__.py` is a package. Packages and modules get ids `py:<dotted name>`, with
  names relative to the first non-package directory above them. A top-level package's `__init__.py` is the package
  node itself. `import`, `from ... import` (absolute, and relative `.`/`..`), parenthesized and backslash-continued
  lists are read; `#` comments and triple-quoted strings are skipped. A target resolves to the deepest known module
  or package; stdlib and external imports give no edge.
- JavaScript/TypeScript (`.js`, `.jsx`, `.ts`, `.tsx`, `.mjs`, `.cjs`; `.d.ts` skipped): every `package.json` is a
  package `js:<name>` (the directory name when it has no name, `root` at the checkout root). Each source file is a
  module `js:<path>` owned by the nearest package. ES `import`/`export ... from`, bare `import '...'`, dynamic
  `import('...')` and `require('...')` are read. Relative specifiers resolve with the extensions and `index.*`;
  bare specifiers naming a workspace package resolve to it.
- Go (`.go`; `_test.go` skipped): each `go.mod` gives a module path, including nested modules. Each directory of
  `.go` files is a package `go:<import path>`, and each file is a module `go:<path>`. Single and grouped
  `import ( ... )` specs resolve only to internal packages.

Non-Rust package nodes are `id`, `name`, `kind` (`package`), `language` and `path`. Non-Rust module nodes are `id`,
`name`, `kind` (`module`), `language`, `package` (the owning package id or null) and `path`. At crate level the nodes
are the Rust crates followed by the Python, JavaScript and Go packages, and each internal import is lifted to a package
edge `imports`. At module level the language's packages, then its modules, follow the Rust nodes, with `contains`
edges from a package to its modules and `imports` edges between modules (or to a package). All edges are sorted by
(from, to, kind) with duplicates removed. Only when the checkout has no supported source file at all is the result
`ok` false with the error `no supported source files in <checkout> (Rust, Python, JavaScript/TypeScript, Go)`. A
`cargo metadata` failure is still reported as before. The graph is still read-only and uses no timer.

## Projects

Added 2026-12-14 (s31): one Fabricate install can manage several repos through a user-level project registry (twenty-one
tools, eight resources since s32). The registry file is `FABRICATE_PROJECTS` when set, else `$XDG_CONFIG_HOME/fabricate/projects.toml`,
else `$HOME/.config/fabricate/projects.toml`. It holds an optional `selected = "<name>"` and `[[projects]]` entries with
`name` (unique, 1-64 chars of `[a-z0-9._-]`, starting with a letter or digit) and `config` (an absolute path to that
project's `fabricate.toml`). A missing file is an empty registry. A `selected` that names no project is rejected.

- `fabricated projects [list]` prints `{"registry", "selected", "projects": [{name, config, selected, exists}], "counts": {"total"}}`.
  The MCP tool `list_projects` returns the same JSON.
- Portfolio view (s37): `list_projects` with `include_status: true` adds to each project a compact `status`, computed from that project's own config and state root by `project_view::summarize` over the same `project_status` result: `factory`, `tickets` (the counts `total`, `open`, `closed`, `in_progress`, `held_gates`, `escalated`, `awaiting_pm`), `stages` (open tickets counted per stage), `overdue` (the overdue ticket ids), `attention` (count), `coverage_percent` (the project's latest coverage percent, or null) and `merge_train` (merge-train-status: `queued`, the number of queue entries, `head`, the head's ticket or null, and `deploy_ok`, the last deploy's `ok` or null). A project whose config will not load gets `"status": null` and `"error": {"reason": "config_unloadable", "message"}`; a project whose config loads but whose status summary fails gets the same shape with `"reason": "status_failed"` (s38, `projects::REASON_STATUS_FAILED`). Either way the call still succeeds. Without `include_status` the output is unchanged.
- `fabricated projects status` prints the same portfolio as a table (columns SELECTED, NAME, OPEN, IN_PROGRESS, ATTENTION, OVERDUE, COVERAGE, STAGES, MERGE_TRAIN; a project that fails shows `error: <reason>` in STAGES and `-` in MERGE_TRAIN); the MERGE_TRAIN cell is `<queued>/<head or ->/<ok|failed|->` — the number of queued merge-train entries, the head's ticket, and the last deploy's result (`ok`, `failed`, or `-` when none is recorded), built from the compact `status.merge_train` (a missing object or field renders that part as `-`); `--json` prints the same JSON as `list_projects` with `include_status: true`. Both are read-only: the status views attach to the inbox without creating it (`Inbox::attach`), so a missing `state_root` is never created.
- `fabricated projects add <name> <config> [--dry-run]` stores a relative config path made absolute against the current
  directory, then canonicalizes it (s32: `..` segments and symlinks are resolved) before storing it. The config must be absolute and load as a valid fabricate config. A duplicate name fails with
  `project <name> already exists`. The first project added to an empty registry becomes `selected`.
- `fabricated projects remove <name> [--dry-run]` removes exactly that entry (comments elsewhere are kept) and clears
  `selected` when it named that project. `fabricated projects use <name> [--dry-run]` sets `selected`. An unknown name
  fails with `unknown project <name>`.
- Edits keep comments, re-validate the whole file, write atomically, and `--dry-run` writes nothing. Since s42 each real edit holds an exclusive lock for its whole read-modify-write, so concurrent edits from several processes all succeed and none is lost; config edits do the same. Since s43 the lock file is not kept beside the edited file: it lives in a dedicated lock directory (`$XDG_RUNTIME_DIR/fabricate/locks`, or `<temp dir>/fabricate-locks` when `XDG_RUNTIME_DIR` is unset) and is named by the sha256 of the normalized absolute path of the target, so editing `fabricate.toml` or `projects.toml` leaves no `.lock` file in a git checkout, and different spellings of the same file (relative, `./`, through a symlink, or not yet created) share one lock. An edit through a symlink writes the symlink's target. Dry runs take no lock and create nothing.
- Since s32 every registry edit that really writes, from the CLI or MCP, records one `projects.changed` event (source
  `projects`) in the affected project's own inbox, through the same audit helper as the `config.changed` events of config
  edits. Payload: `{"action": "added"|"removed"|"selected", "name", "config", "selected", "previous_selected"}`.
  `dry_run` and a no-op edit (for example `use` of the already-selected project) record nothing. If the event cannot be
  written, the edit still succeeds and the result has `audit_error`.
- The MCP tools `add_project`, `remove_project` and `use_project` call the same registry edit functions as the CLI, with a
  `dry_run` argument; an unknown name or an invalid config is a tool error (`isError` true).
- Global `--project <name>` is an alternative to `--config`: it resolves to that project's config. Giving both is an error
  (`use either --config or --project`), and so is `--project` together with the `projects` command. With neither flag, a
  `./fabricate.toml` in the current directory is used as before; only when it does not exist is the selected project's
  config used; otherwise the old error stands.
- `project_status`, `code_graph` and `get_config` accept an optional `project` argument: the name of a registered project,
  read from its own config. Without it they behave exactly as before. An unknown project or an unloadable config is a tool
  error. Since s35 that tool error also carries `data`: `{"reason": "unknown_project" | "registry_unreadable" | "config_unloadable", "project":
  <requested name>}`, so the two cases can be told apart; other tool errors carry no `data`. The resources take the same
  selector as a `?project=<name>` query (see Resources).
- Gap: there is no daemon multiplexing yet; run one daemon per project.

## Resources

Eight fixed JSON resources read through the same code as the tools (`resources/list`,
`resources/templates/list`, `resources/read`; `mimeType` `application/json`): `fabricate://state` (`factory_status`),
`fabricate://metrics` (`get_metrics`), `fabricate://logs/recent` (`tail_logs`, last 20) and
`fabricate://tickets` (`list_tickets`), `fabricate://config` (`get_config`), `fabricate://project` (`project_status`) `fabricate://graph` (`code_graph`) and `fabricate://plugins` (`list_plugins`). An unknown or missing uri is `-32602`; a read that fails at
run time is `-32603`.

Every resource also accepts an optional `?project=<name>` query, e.g. `fabricate://state?project=beta`, which reads the
named registered project (via the same `projects.rs` registry and the same resolution as the `project` tool argument)
instead of the server's own config; the result's `contents[0].uri` echoes the full requested uri. Without the query
behaviour is unchanged. A malformed query (unknown key, empty or repeated `project`, or since s35 a malformed
percent-encoding), an unknown project and a config that will not load are all `-32602` with `data.uri`. Since s35 the
`?project=` value is percent-decoded (`%HH`, either hex case; `+` stays a literal plus), and `data.reason` tells the cases
apart: `bad_query` for a malformed query, `unknown_project` for an unregistered name, `config_unloadable` for a registered
project whose config will not load, and since s36 `registry_unreadable` when the registry file itself
cannot be read or parsed; the last three also carry `data.project` with the decoded name. The
same `data` helper builds the tool errors above. `resources/templates/list` returns one `<uri>{?project}` template per
resource (eight, built from the same table). Tool and resource counts are 23 and 8 (since s34).

## Quick setup

Use absolute paths. The server needs the factory's `fabricate.toml`; to use the
change tools also run `fabricated --config /abs/fabricate.toml control` in another terminal.

### Claude Code

```sh
claude mcp add fabricate -- fabricated --config /abs/path/fabricate.toml mcp
```

### Qwen Code CLI

```sh
qwen mcp add fabricate fabricated -- --config /abs/path/fabricate.toml mcp
```

(or add the same entry under `mcpServers` in `~/.qwen/settings.json`, shown below).

### Cursor, Claude Desktop and other JSON-config clients

Cursor: `.cursor/mcp.json` (project) or `~/.cursor/mcp.json`. Claude Desktop:
`claude_desktop_config.json`. Qwen Code: `~/.qwen/settings.json`.

```json
{
  "mcpServers": {
    "fabricate": {
      "command": "fabricated",
      "args": ["--config", "/abs/path/fabricate.toml", "mcp"]
    }
  }
}
```

## Try it by hand

```sh
printf '%s\n' \
  '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18"}}' \
  '{"jsonrpc":"2.0","method":"notifications/initialized"}' \
  '{"jsonrpc":"2.0","id":2,"method":"tools/list"}' \
| fabricated --config fabricate.toml mcp
```
- s39: `fabricated --all-projects run` serves every registered project from one daemon process (see [PLAN.md](PLAN.md)). MCP itself is unchanged: `fabricated mcp` still serves one project per process (`--config`, `--project` or the selected project), and tools reach other projects through the `project` argument. Gap: no multiplexed MCP, control socket or webhook routing yet.
- s40: `fabricated --all-projects run` re-reads the project registry when it changes and adds, removes or repoints projects without a restart (see [PLAN.md](PLAN.md)). MCP itself is unchanged. Gap: no multiplexed MCP, control socket or webhook routing yet.
- s41: `fabricated --all-projects webhook [--listen <addr>]` routes `POST /webhook/<project>` to the registered project, re-reading the registry on every request (see [webhook.md](webhook.md) and [PLAN.md](PLAN.md)). MCP itself is unchanged. Gap: no multiplexed MCP or control socket yet.
- s42: registry and config edits (CLI and MCP) are serialized by a per-file edit lock and atomic writes use unique temp names, so concurrent `add_project`, `set_config` or plugin edits no longer fail with ENOENT or silently lose updates (see [PLAN.md](PLAN.md)). Tool and resource counts unchanged.
