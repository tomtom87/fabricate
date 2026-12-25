# The forge webhook source

`fabricated webhook` is a long-running process that takes signed GitHub
webhook deliveries over HTTP and lands them in the inbox as `forge.*`
events. From there the running daemon (or the next `fabricated drain`)
routes them onto lanes like any other event. It takes no lock, so it runs
next to the daemon.

```toml
[webhook]
listen = "127.0.0.1:8787"   # default; loopback only
secret = "webhook_secret"   # name of a [secrets.*] entry (required)
path   = "/webhook"         # default
read_timeout_ms = 30000     # default; how long a connection may stall before it is closed
seen_limit = 1000           # default; how many delivery records the seen store keeps

[secrets.webhook_secret]
env = "FABRICATE_WEBHOOK_SECRET"
```

On start it prints one JSON line
`{"status":"listening","addr":"<actual addr>","path":"<path>"}` (so
`127.0.0.1:0` works for tests) and then blocks in `accept()` until killed.
Each connection is handled on its own thread. There are no timers and no
polling (RULES §1).

## Read timeout

Every accepted connection gets a read timeout (`[webhook] read_timeout_ms`,
default 30000; 0 is refused at startup with
`fabricated: [webhook] read_timeout_ms must be at least 1`). A client that
stalls without finishing its request is closed when a read waits longer than
that, so it cannot hold its handler thread forever. Tom approved this on
2026-12-13 as the one exception to the no-timers rule, at the HTTP listener
boundary only; the daemon core stays timer-free, and the no-timers guard is
unchanged.

The timeout applies to each read, not to the whole request: a client that
sends a byte just before every timeout can still hold its thread. Loopback
and a proxy in front limit that.

## What is accepted

- Only `POST` to the configured path (a GET is 405, another path 404).
- A `Content-Length` is required (411 without it); GitHub's
  `application/x-www-form-urlencoded` form is not supported, use
  `application/json`.
- A body over 1 MiB is refused with 413 before it is read; an over-long
  request or header line, or too many headers, is 431.
- The `X-Hub-Signature-256` HMAC-SHA-256 of the raw body is checked in
  constant time against the `[webhook] secret`. A missing or wrong
  signature is 401 and nothing is written.
- A signed body that is not JSON is 400.

## What becomes an event

| GitHub event / action | Inbox event |
|---|---|
| `issues`: `opened`, `reopened`, `closed`, `labeled` | `forge.issue.<action>` |
| `pull_request`: `opened`, `reopened`, `synchronize` | `forge.pr.<action>` |
| `pull_request`: `closed`, merged | `forge.pr.merged` |
| `pull_request`: `closed`, not merged | `forge.pr.closed` |
| `ping`, anything else | ignored: 204, nothing written |

An accepted delivery is answered 202 with `{"event_id":"..."}`. The event
payload carries `repo`, `number`, `title`, `labels`, `url`, `sender` and
`delivery` (the `X-GitHub-Delivery` id); the source is `forge`. Nothing
is de-duplicated by `X-GitHub-Delivery` id, as below.

## Redeliveries

Each accepted delivery id is remembered as one small file,
`<state_root>/webhook/seen/<id>`, holding the id of the event it produced.
A signed delivery whose id is already there is answered 202 with
`{"event_id":"<the first event's id>","duplicate":true}` and writes no second
inbox event. The record survives a restart of the listener. One process-wide
lock covers check, emit and record, so two simultaneous deliveries of the same
id make one event.

- **Order and the crash window.** The event is written first, then the id is
  recorded. That order favours not losing events: a crash between the two
  leaves an event with no record, so a redelivery of that id after the crash
  can still make a second event (one duplicate, never a lost event). If the
  record cannot be written the delivery is still answered 202.
- **No id, or an unsafe one.** An empty `X-GitHub-Delivery` is not
  de-duplicated: each such delivery is an event. Only ids of 1 to 128
  characters of `[A-Za-z0-9_-]` are remembered; any other id (path
  separators, dots, too long) is treated like a missing one and never used
  in a path.
- Ignored events (204) and every error status record nothing.
- **Pruning.** The seen store is capped at `[webhook] seen_limit` records
  (default 1000; 0 is refused at startup with
  `fabricated: [webhook] seen_limit must be at least 1`). Each time a record
  is written, the oldest records beyond the limit are deleted (by file
  modified time, ties by name); the record just written is always kept, and
  dot-files such as temp names are never touched. It runs inside the same
  lock, with no timer or background task, and a failed prune never changes the
  202 answer. A redelivery of a retained id is still skipped; a redelivery of a
  pruned id is accepted as a new event, so keep the limit well above the number
  of deliveries GitHub could redeliver.
- The dedupe is per state root, not across hosts.

Route the `forge.*` kinds you care about. To have a new issue start the
planner, route `forge.issue.opened` to a lane with `stage = "issue-source"`:

```toml
[[lanes]]
name = "issue-source"
slots = 1
stage = "issue-source"

[[routes]]
kind = "forge.issue.opened"
lane = "issue-source"
[[routes]]
kind = "issue.fetched"
lane = "planner"
```

The `issue-source` stage does what `fabricated issue <n>` does: it fetches the
issue into `<state_root>/issues/<n>.md`, opens the ticket with `ticket.opened`
for `GH-<n>`, and announces the `issue.fetched` the planner lane reads. A
delivery whose `repo` is another repository ends as `issue.skipped`
(`other-repo`), and so does one whose issue file already exists
(`already-fetched`, from a manual `fabricated issue` or an earlier delivery
that announced `issue.fetched`); neither calls the forge. If the file exists
but no `issue.fetched` for it is in the inbox (a crash left the fetch half
done), a later job completes it from the file with no forge call: the missing
`ticket.opened` (never a second one) and the `issue.fetched`. That needs a new
job, i.e. a delivery with a new id; a repeated id is still dropped by the
webhook. Other `forge.issue.*` kinds (`reopened`, `closed`,
`labeled`) are simply not routed to it. No timers, no polling.

## The backlog feed

`fabricate.toml` takes an optional `[backlog]` section; without it the
defaults apply, and the feed is off by default.

```toml
[backlog]
enabled = false   # default; the feeder is off unless turned on
label   = "ready" # optional; only open issues carrying it are candidates,
                  # none means every open issue
order   = "oldest" # default; `newest` or `milestone`
```

- `enabled` (bool, default `false`): the feeder is off unless turned on.
- `label` (optional string, default none): only open issues carrying the
  label are candidates; without one, every open issue is.
- `order` (default `oldest`): `oldest` lists the lowest created time
  first, `newest` the highest created time first, and `milestone` puts
  issues with a milestone first, by milestone due date, issues without a
  due date after those with one, then issues without a milestone, ties by
  oldest first. An unknown `order` value, or an unknown key in
  `[backlog]`, is a config parse error.

The feed reads its candidates through `Forge::list_issues(repo, label)`,
a read-only trait method whose default reports `Unsupported` for forges
that cannot list issues. The GitHub adapter implements it with one
read-only call, `gh issue list --repo <owner>/<name> --state open
--limit 1000 --json number,title,labels,createdAt,milestone`, plus
`--label <label>` when a label is set; `gh issue list` lists issues only,
never pull requests. A 401/403 is a refusal, any other `gh` failure or
unreadable JSON is a failure, and the token is never printed.

The `backlog` stage (`stage = "backlog"`) is the feeder. It runs on a
`backlog.check` job — a job of any other kind is an error naming the kind —
and routes like any other stage:

```toml
[[lanes]]
name = "backlog"
slots = 1
stage = "backlog"

[[routes]]
kind = "backlog.check"
lane = "backlog"
[[routes]]
kind = "forge.issue.opened"
lane = "issue-source"
```

When `[backlog] enabled` is false (the default), the job makes no forge
call, emits nothing and announces `backlog.disabled`. Otherwise it lists
the open issues through `Forge::list_issues(repo, label)`, orders them by
`[backlog] order`, skips the issues already taken, and picks the first
left: it emits `forge.issue.opened` for the pick to the inbox directly,
with `number`, `title` and `repo` (`<owner>/<name>`), and announces
`backlog.picked` with the pick's `number` and `title`. The `forge.issue.opened`
routes on to the `issue-source` stage above, which fetches the issue and
opens the ticket. An issue is taken when its file
(`<state_root>/issues/<n>.md`) exists, its ticket (`GH-<n>`) exists, or the
inbox history holds an `issue.fetched`, `ticket.opened` or `pr.opened` for
it, or a `forge.issue.opened` or `backlog.picked` for its number. When
nothing is left, the job announces `backlog.empty` and emits nothing else.
A forge refusal or failure fails the job with the scrubbed reason and
emits no `forge.issue.opened`. One pick per `backlog.check`; no timers,
no polling (RULES.md §1, §5).

The merge train wakes the feeder after a head is merged (after the
checkout sync): when `[backlog] enabled` and a route matches
`backlog.check`, it emits `backlog.check` to the inbox directly (an empty
payload, unrouted in this slice — the route above sends it to the
`backlog` lane); otherwise it emits nothing. A dropped head never emits
it, and the train's announced result is unchanged.

## Exposure

The listener is plain HTTP and refuses any listen address that is not
loopback (`fabricated: the webhook listens on loopback only; put a reverse
proxy in front`). GitHub cannot reach a loopback port on its own: put a
reverse proxy or a tunnel in front that terminates TLS, or use a hook
relay. A connection that never finishes its request is closed after the read
timeout (see above).

The secret and the signature are never printed in a response or a log line.

Code: `crates/fabricate-core/src/hmac.rs`, `webhook.rs`,
`webhook_server.rs`; the command is in `crates/fabricate-daemon/src/main.rs`.
Flow: [F18](flow/F18-webhook.md). The issue-source stage is shown in
[F20](flow/F20-issue-webhook.md): signed POSTs from the test to the loopback
listener, with a fake `gh` and a scripted planner, not a real GitHub delivery. One F20 test
keeps a live `fabricated run` daemon and live `work` processes up, so the delivery
reaches `spec.saved` with no drain by hand.

## All projects in one listener

`fabricated --all-projects webhook [--listen <addr>]` serves every project in the registry from one loopback listener (default `127.0.0.1:8787`; `--listen` must be loopback). It prints one JSON line `{"status":"listening","addr":...,"path":"/webhook/<project>","projects":<registry path>}` and then blocks until killed. It takes no lock.

A delivery goes to `POST /webhook/<project>`, where `<project>` is the registered name (percent-encoding allowed, a query string ignored). Each project verifies the signature with its own `[webhook] secret`, and accepted deliveries land in that project's inbox and are de-duplicated in that project's `<state_root>/webhook/seen`, through the same delivery handling as `fabricated webhook`. The project's own `[webhook] path` and `[webhook] listen` are not used. The registry is read on every request, so projects added to or removed from it are served or refused on the next delivery without a restart.

Errors are JSON and never stop the listener:

| Case | Status | `reason` |
|---|---|---|
| project not registered | 404 | `unknown_project` |
| path is not `/webhook/<project>` | 404 | (none) |
| registry unreadable or invalid | 503 | `registry_unreadable` |
| project config does not load | 503 | `config_unloadable` |
| project has no usable `[webhook] secret`, or `seen_limit` 0 | 503 | `webhook_unconfigured` |
| inbox cannot be opened | 500 | (none) |
| method is not POST | 405, `Allow: POST` | (none) |

`--all-projects` cannot be combined with `--config` or `--project`, and works only with `run` and `webhook`. A missing or invalid registry does not stop startup; its deliveries answer 404 or 503.
