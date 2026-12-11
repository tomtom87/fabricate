# F18: a signed webhook delivery is routed like any event

`crates/fabricate-daemon/tests/flow_webhook.rs`: a real `fabricated webhook`
child process on `127.0.0.1:0`, with the secret from an environment variable
through the `[secrets]` env form, and a raw `TcpStream` client. Written by
Qwen Code from a spec on 2026-12-11.

1. A signed `issues`/`opened` delivery is POSTed to the listener, which
   answers 202 and writes `forge.issue.opened` to the inbox.
2. `fabricated drain`, with a route `forge.issue.opened` -> operator lane,
   puts that event on the operator lane.
3. A delivery with a bad signature is answered 401 and nothing is queued.
4. The same signed delivery id sent twice is answered 202 both times, the
   second reply says `"duplicate":true` with the first event's id, and the inbox
   holds one event; distinct ids make distinct events; a missing id or an
   unsafe one (`../x`) is not de-duplicated and writes no file; the record
   survives a restart of the listener. (Added 2026-12-11, written by Qwen Code.)
5. No `[webhook] secret` is an error before anything listens; a listen
   address that is not loopback is refused.

Not shown: a real GitHub delivery, TLS or a reverse proxy, a running daemon
reacting on its own (this test drains by hand; the live daemon carrying a
webhook delivery on is shown in [F20](F20-issue-webhook.md), item 9). The de-dup writes the event
before it records the id, so a crash between the two can still duplicate one
event; that window is not tested.
