use fabricate_core::config::{Config, RouteConfig};
use fabricate_core::dispatcher::{Dispatcher, Outcome};
use fabricate_core::event::Event;
use fabricate_core::lanes::FinishStatus;
use serde_json::json;

fn setup() -> (tempfile::TempDir, Dispatcher) {
    setup_with(1, "")
}

fn setup_with(slots: u32, extra_routes: &str) -> (tempfile::TempDir, Dispatcher) {
    let dir = tempfile::tempdir().unwrap();
    let toml = format!(
        r#"
[factory]
name = "t"
state_root = "{}"

[[lanes]]
name = "coder"
slots = {slots}

[[routes]]
kind = "spec.saved"
lane = "coder"
{extra_routes}
"#,
        dir.path().display()
    );
    let cfg = Config::from_toml_str(&toml).unwrap();
    let d = Dispatcher::open(&cfg).unwrap();
    (dir, d)
}

#[test]
fn routed_event_becomes_a_job_and_is_archived() {
    let (_d, disp) = setup();
    let ev = Event::new("spec.saved", "t", json!({"spec": "001"})).unwrap();
    let path = disp.inbox().emit(&ev).unwrap();
    let out = disp.handle(&path).unwrap();
    assert_eq!(
        out,
        Outcome::Routed {
            event_id: ev.id.clone(),
            lane: "coder".into(),
            new_job: true
        }
    );
    assert!(!path.exists());
    assert!(disp.inbox().processed_dir().join(ev.file_name()).exists());
    assert_eq!(
        disp.lanes().load("coder").unwrap().queued[0].event_id,
        ev.id
    );
}

#[test]
fn unroutable_event_is_rejected_with_reason() {
    let (_d, disp) = setup();
    let ev = Event::new("issue.opened", "t", json!({})).unwrap();
    let path = disp.inbox().emit(&ev).unwrap();
    let out = disp.handle(&path).unwrap();
    assert!(matches!(out, Outcome::Rejected { ref reason, .. } if reason.contains("issue.opened")));
    let rej = disp.inbox().rejected_dir().join(ev.file_name());
    assert!(rej.exists());
    assert!(disp.lanes().load("coder").unwrap().queued.is_empty());
}

#[test]
fn malformed_file_is_rejected_not_fatal() {
    let (_d, disp) = setup();
    let path = disp.inbox().events_dir().join("event-0000-bad.json");
    std::fs::write(&path, "{nope").unwrap();
    let out = disp.handle(&path).unwrap();
    assert!(matches!(out, Outcome::Rejected { .. }));
    assert!(disp
        .inbox()
        .rejected_dir()
        .join("event-0000-bad.json")
        .exists());
}

#[test]
fn replayed_event_does_not_duplicate_the_job() {
    let (_d, disp) = setup();
    let ev = Event::new("spec.saved", "t", json!({})).unwrap();
    let p = disp.inbox().emit(&ev).unwrap();
    disp.handle(&p).unwrap();
    let p = disp.inbox().emit(&ev).unwrap();
    let out = disp.handle(&p).unwrap();
    assert_eq!(
        out,
        Outcome::Routed {
            event_id: ev.id,
            lane: "coder".into(),
            new_job: false
        }
    );
    assert_eq!(disp.lanes().load("coder").unwrap().queued.len(), 1);
    assert_eq!(
        pending_events(&disp).len(),
        1,
        "a replay must not raise a second job.queued"
    );
}

#[test]
fn drain_handles_every_pending_event_in_order() {
    let (_d, disp) = setup();
    let a = Event::new("spec.saved", "t", json!({})).unwrap();
    let b = Event::new("nobody.cares", "t", json!({})).unwrap();
    let c = Event::new("spec.saved", "t", json!({})).unwrap();
    for e in [&a, &b, &c] {
        disp.inbox().emit(e).unwrap();
    }
    let outs = disp.drain().unwrap();
    assert!(matches!(outs[0], Outcome::Routed { .. }));
    assert!(matches!(outs[1], Outcome::Rejected { .. }));
    assert!(matches!(outs[2], Outcome::Routed { .. }));
    // One slot: the first job runs, the second waits, in emit order.
    let st = disp.lanes().load("coder").unwrap();
    assert_eq!(
        st.running
            .iter()
            .map(|r| r.job.event_id.clone())
            .collect::<Vec<_>>(),
        vec![a.id]
    );
    assert_eq!(
        st.queued
            .iter()
            .map(|j| j.event_id.clone())
            .collect::<Vec<_>>(),
        vec![c.id]
    );
    assert!(
        disp.inbox().pending().unwrap().is_empty(),
        "drain runs until the inbox is empty"
    );
}

#[test]
fn handle_of_a_vanished_file_is_skipped() {
    let (_d, disp) = setup();
    let path = disp.inbox().events_dir().join("event-gone.json");
    assert_eq!(disp.handle(&path).unwrap(), Outcome::Gone);
}

// ---- scheduling: job.queued / job.finished drive claims ----

fn pending_events(disp: &Dispatcher) -> Vec<Event> {
    disp.inbox()
        .pending()
        .unwrap()
        .iter()
        .map(|p| disp.inbox().read(p).unwrap())
        .collect()
}

fn processed_kinds(disp: &Dispatcher) -> Vec<String> {
    let mut files: Vec<_> = std::fs::read_dir(disp.inbox().processed_dir())
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    files.sort();
    files
        .iter()
        .map(|p| disp.inbox().read(p).unwrap().kind)
        .collect()
}

fn emit_spec(disp: &Dispatcher) -> String {
    let ev = Event::new("spec.saved", "t", json!({})).unwrap();
    disp.inbox().emit(&ev).unwrap();
    ev.id
}

fn running_ids(disp: &Dispatcher, lane: &str) -> Vec<String> {
    disp.lanes()
        .load(lane)
        .unwrap()
        .running
        .into_iter()
        .map(|r| r.job.event_id)
        .collect()
}

fn queued_ids(disp: &Dispatcher, lane: &str) -> Vec<String> {
    disp.lanes()
        .load(lane)
        .unwrap()
        .queued
        .iter()
        .map(|j| j.event_id.clone())
        .collect()
}

#[test]
fn a_queued_job_is_claimed_when_the_slot_is_free() {
    let (_d, disp) = setup();
    let id = emit_spec(&disp);
    disp.drain().unwrap();
    assert_eq!(running_ids(&disp, "coder"), vec![id.clone()]);
    assert!(disp.lanes().load("coder").unwrap().queued.is_empty());
    // The claim is announced as an event, and the whole chain is archived.
    assert_eq!(
        processed_kinds(&disp),
        vec!["spec.saved", "job.queued", "job.claimed"]
    );
}

#[test]
fn job_queued_reports_the_claim() {
    let (_d, disp) = setup();
    let id = emit_spec(&disp);
    let routed = disp.drain().unwrap();
    let claimed: Vec<_> = routed
        .iter()
        .filter_map(|o| match o {
            Outcome::Scheduled { lane, claimed } => Some((lane.clone(), claimed.clone())),
            _ => None,
        })
        .collect();
    assert_eq!(claimed.len(), 1);
    assert_eq!(claimed[0].0, "coder");
    assert_eq!(claimed[0].1.len(), 1);
    assert_eq!(claimed[0].1[0].event_id, id);
    assert_eq!(claimed[0].1[0].slot, 0);
}

#[test]
fn a_second_job_waits_for_the_slot_then_runs_when_the_first_finishes() {
    let (_d, disp) = setup();
    let a = emit_spec(&disp);
    let b = emit_spec(&disp);
    disp.drain().unwrap();
    assert_eq!(running_ids(&disp, "coder"), vec![a.clone()]);
    assert_eq!(disp.lanes().load("coder").unwrap().queued[0].event_id, b);

    disp.inbox()
        .emit(&Event::job_finished("coder", &a, FinishStatus::Ok))
        .unwrap();
    let outs = disp.drain().unwrap();
    assert!(outs.iter().any(|o| matches!(
        o,
        Outcome::Finished { lane, event_id, status: FinishStatus::Ok, claimed }
            if lane == "coder" && *event_id == a && claimed.len() == 1 && claimed[0].event_id == b
    )));
    assert_eq!(running_ids(&disp, "coder"), vec![b]);
    assert!(disp.lanes().load("coder").unwrap().queued.is_empty());
}

#[test]
fn a_lane_with_two_slots_runs_two_jobs_at_once() {
    let (_d, disp) = setup_with(2, "");
    let ids: Vec<_> = (0..3).map(|_| emit_spec(&disp)).collect();
    disp.drain().unwrap();
    assert_eq!(
        running_ids(&disp, "coder"),
        vec![ids[0].clone(), ids[1].clone()]
    );
    assert_eq!(disp.lanes().load("coder").unwrap().queued.len(), 1);
    // Finishing the second frees slot 1; the third takes it.
    disp.inbox()
        .emit(&Event::job_finished("coder", &ids[1], FinishStatus::Failed))
        .unwrap();
    disp.drain().unwrap();
    let st = disp.lanes().load("coder").unwrap();
    let slots: Vec<_> = st
        .running
        .iter()
        .map(|r| (r.job.event_id.clone(), r.slot))
        .collect();
    assert_eq!(slots, vec![(ids[0].clone(), 0), (ids[2].clone(), 1)]);
}

#[test]
fn finishing_a_job_that_is_not_running_is_rejected() {
    let (_d, disp) = setup();
    let ev = Event::job_finished("coder", "no-such-job", FinishStatus::Ok);
    let p = disp.inbox().emit(&ev).unwrap();
    let out = disp.handle(&p).unwrap();
    assert!(matches!(out, Outcome::Rejected { ref reason, .. } if reason.contains("not running")));
    assert!(disp.inbox().rejected_dir().join(ev.file_name()).exists());
}

#[test]
fn a_finish_replayed_after_it_was_handled_is_rejected_and_changes_nothing() {
    let (_d, disp) = setup();
    let a = emit_spec(&disp);
    disp.drain().unwrap();
    disp.inbox()
        .emit(&Event::job_finished("coder", &a, FinishStatus::Ok))
        .unwrap();
    disp.drain().unwrap();
    let again = Event::job_finished("coder", &a, FinishStatus::Ok);
    let p = disp.inbox().emit(&again).unwrap();
    assert!(matches!(disp.handle(&p).unwrap(), Outcome::Rejected { .. }));
    assert!(disp.lanes().load("coder").unwrap().running.is_empty());
}

#[test]
fn job_events_naming_an_unknown_lane_or_a_bad_payload_are_rejected() {
    let (_d, disp) = setup();
    for ev in [
        Event::job_finished("nope", "x", FinishStatus::Ok),
        Event::new("job.queued", "t", json!({"lane": "nope", "event_id": "x"})).unwrap(),
        Event::new("job.queued", "t", json!({"wrong": 1})).unwrap(),
        Event::new(
            "job.finished",
            "t",
            json!({"lane": "coder", "event_id": "x"}),
        )
        .unwrap(),
    ] {
        let p = disp.inbox().emit(&ev).unwrap();
        assert!(
            matches!(disp.handle(&p).unwrap(), Outcome::Rejected { .. }),
            "{:?}",
            ev.payload
        );
    }
}

#[test]
fn job_kinds_belong_to_the_scheduler_even_if_a_route_would_match() {
    let (_d, disp) = setup_with(1, "[[routes]]\nkind = \"*\"\nlane = \"coder\"\n");
    let a = emit_spec(&disp);
    disp.drain().unwrap();
    disp.inbox()
        .emit(&Event::job_finished("coder", &a, FinishStatus::Ok))
        .unwrap();
    disp.drain().unwrap();
    // Had the catch-all captured job.finished, it would be queued as work.
    let st = disp.lanes().load("coder").unwrap();
    assert!(st.running.is_empty() && st.queued.is_empty(), "{st:?}");
}

#[test]
fn reconcile_wakes_lanes_whose_jobs_were_left_waiting() {
    // A restart (or a config change that adds slots) is itself an event:
    // jobs still queued with a free slot get a job.queued each.
    let (_d, disp) = setup();
    let ev = Event::new("spec.saved", "t", json!({})).unwrap();
    disp.lanes().enqueue("coder", &ev).unwrap(); // queued, but no job.queued was raised
    assert!(disp.inbox().pending().unwrap().is_empty());
    assert_eq!(disp.reconcile().unwrap(), 1);
    disp.drain().unwrap();
    assert_eq!(running_ids(&disp, "coder"), vec![ev.id]);
    assert_eq!(
        disp.reconcile().unwrap(),
        0,
        "nothing queued, nothing to wake"
    );
}

// ---- hot config reload (s28) ----

/// A dispatcher whose config is file-loaded (with a `source_path`), the
/// way the daemon loads it, so `config.changed` can reload it.
fn setup_file() -> (tempfile::TempDir, std::path::PathBuf, Dispatcher) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("fabricate.toml");
    std::fs::write(
        &path,
        format!(
            r#"
[factory]
name = "t"
state_root = "{}"

[[lanes]]
name = "coder"
slots = 1

[[routes]]
kind = "spec.saved"
lane = "coder"
"#,
            dir.path().display()
        ),
    )
    .unwrap();
    let cfg = Config::load_resolved(&path).unwrap();
    let d = Dispatcher::open(&cfg).unwrap();
    (dir, path, d)
}

#[test]
fn reload_adds_a_route_and_new_events_are_routed() {
    let (_dir, _path, mut disp) = setup_file();
    // Before the reload the kind has no route.
    let ev = Event::new("forge.issue.opened", "t", json!({})).unwrap();
    let p = disp.inbox().emit(&ev).unwrap();
    assert!(
        matches!(disp.handle(&p).unwrap(), Outcome::Rejected { ref reason, .. } if reason.contains("no route")),
        "before the reload the kind is unroutable"
    );

    let mut new = disp.config().clone();
    new.routes.push(RouteConfig {
        kind: "forge.issue.opened".into(),
        lane: "coder".into(),
    });
    disp.reload(new).expect("the reload succeeds");

    let ev = Event::new("forge.issue.opened", "t", json!({})).unwrap();
    let p = disp.inbox().emit(&ev).unwrap();
    assert!(
        matches!(disp.handle(&p).unwrap(), Outcome::Routed { ref lane, .. } if lane == "coder"),
        "after the reload the new route works"
    );
}

#[test]
fn reload_adds_lane_slots() {
    let (_dir, _path, mut disp) = setup_file();
    let mut new = disp.config().clone();
    new.lanes[0].slots = 3;
    disp.reload(new).expect("the reload succeeds");
    assert_eq!(disp.lanes().load("coder").unwrap().slots, 3);
}

#[test]
fn reload_refuses_a_moved_state_root_and_keeps_the_config() {
    let (dir, _path, mut disp) = setup_file();
    let mut new = disp.config().clone();
    new.factory.state_root = dir.path().join("elsewhere");
    let e = disp.reload(new).expect_err("the state root cannot move");
    assert!(e.to_string().contains("state root"), "{e}");

    // The old routes still work.
    let ev = Event::new("spec.saved", "t", json!({})).unwrap();
    let p = disp.inbox().emit(&ev).unwrap();
    assert!(matches!(disp.handle(&p).unwrap(), Outcome::Routed { .. }));
}

#[test]
fn apply_config_changed_reloads_and_processes_the_event() {
    let (_dir, path, mut disp) = setup_file();
    // A hot change in the file.
    let mut text = std::fs::read_to_string(&path).unwrap();
    text.push_str("\n[coder]\nmax_attempts = 4\n");
    std::fs::write(&path, text).unwrap();

    let ev = Event::new("config.changed", "config", json!({})).unwrap();
    let p = disp.inbox().emit(&ev).unwrap();
    let v = disp
        .apply_config_changed(&p)
        .expect("the reload succeeds")
        .expect("a status");
    assert_eq!(v["status"], "reloaded");
    assert_eq!(v["pending_restart"], json!([]));
    assert_eq!(v["factory"], "t");
    assert_eq!(disp.config().coder.max_attempts(), 4);
    // The event is archived as processed.
    assert!(disp.inbox().processed_dir().join(ev.file_name()).exists());
}

#[test]
fn apply_config_changed_with_an_invalid_file_rejects_and_keeps_the_config() {
    let (_dir, path, mut disp) = setup_file();
    std::fs::write(&path, "not [toml").unwrap();

    let ev = Event::new("config.changed", "config", json!({})).unwrap();
    let p = disp.inbox().emit(&ev).unwrap();
    let e = disp
        .apply_config_changed(&p)
        .expect_err("an invalid file is refused");
    assert!(!e.is_empty());
    // The event is rejected with a reason.
    assert!(disp.inbox().rejected_dir().join(ev.file_name()).exists());
    // The old config still routes.
    let old = Event::new("spec.saved", "t", json!({})).unwrap();
    let p = disp.inbox().emit(&old).unwrap();
    assert!(matches!(disp.handle(&p).unwrap(), Outcome::Routed { .. }));
}

// ---- GH-18: an unrouted watchdog.stuck falls back to a stageless operator lane ----

const CODE_LANE: &str = "[[lanes]]\nname = \"coder\"\nslots = 1";
const OPERATOR_LANE: &str = "[[lanes]]\nname = \"operator\"\nslots = 1";
const STAGED_OPERATOR_LANE: &str = "[[lanes]]\nname = \"operator\"\nslots = 1\nstage = \"code\"";
const SPEC_ROUTE: &str = "[[routes]]\nkind = \"spec.saved\"\nlane = \"coder\"";

/// A dispatcher built from arbitrary lane and route TOML, so the fallback
/// can be tested with or without an operator lane, staged or not.
fn setup_lanes(lanes: &str, routes: &str) -> (tempfile::TempDir, Dispatcher) {
    let dir = tempfile::tempdir().unwrap();
    let toml = format!(
        r#"
[factory]
name = "t"
state_root = "{}"

{lanes}

{routes}
"#,
        dir.path().display()
    );
    let cfg = Config::from_toml_str(&toml).unwrap();
    let d = Dispatcher::open(&cfg).unwrap();
    (dir, d)
}

/// Every job id on `lane`, running or queued.
fn lane_job_ids(disp: &Dispatcher, lane: &str) -> Vec<String> {
    let st = disp.lanes().load(lane).unwrap();
    st.running
        .iter()
        .map(|r| r.job.event_id.clone())
        .chain(st.queued.iter().map(|j| j.event_id.clone()))
        .collect()
}

#[test]
fn unrouted_watchdog_stuck_defaults_to_operator() {
    let (_d, disp) = setup_lanes(&format!("{CODE_LANE}\n{OPERATOR_LANE}"), SPEC_ROUTE);
    let ev = Event::new("watchdog.stuck", "watchdog", json!({"count": 1})).unwrap();
    disp.inbox().emit(&ev).unwrap();
    let outs = disp.drain().unwrap();
    assert!(
        outs.iter()
            .any(|o| matches!(o, Outcome::Routed { ref lane, .. } if lane == "operator")),
        "an unrouted watchdog.stuck falls back to the operator lane: {outs:?}"
    );
    // Archived as processed, not rejected.
    assert!(disp.inbox().processed_dir().join(ev.file_name()).exists());
    assert!(!disp.inbox().rejected_dir().join(ev.file_name()).exists());
    // Visible on the operator lane.
    assert!(lane_job_ids(&disp, "operator").contains(&ev.id));
}

#[test]
fn an_explicit_route_wins_over_the_operator_fallback() {
    let (_d, disp) = setup_lanes(
        &format!("{CODE_LANE}\n{OPERATOR_LANE}"),
        &format!("{SPEC_ROUTE}\n[[routes]]\nkind = \"watchdog.stuck\"\nlane = \"coder\""),
    );
    let ev = Event::new("watchdog.stuck", "watchdog", json!({})).unwrap();
    disp.inbox().emit(&ev).unwrap();
    let outs = disp.drain().unwrap();
    assert!(
        outs.iter()
            .any(|o| matches!(o, Outcome::Routed { ref lane, .. } if lane == "coder")),
        "an explicit route wins over the fallback: {outs:?}"
    );
    assert!(lane_job_ids(&disp, "operator").is_empty());
    assert!(lane_job_ids(&disp, "coder").contains(&ev.id));
}

#[test]
fn a_glob_route_wins_over_the_operator_fallback() {
    let (_d, disp) = setup_lanes(
        &format!("{CODE_LANE}\n{OPERATOR_LANE}"),
        &format!("{SPEC_ROUTE}\n[[routes]]\nkind = \"watchdog.*\"\nlane = \"coder\""),
    );
    let ev = Event::new("watchdog.stuck", "watchdog", json!({})).unwrap();
    disp.inbox().emit(&ev).unwrap();
    let outs = disp.drain().unwrap();
    assert!(
        outs.iter()
            .any(|o| matches!(o, Outcome::Routed { ref lane, .. } if lane == "coder")),
        "a glob route wins over the fallback: {outs:?}"
    );
    assert!(lane_job_ids(&disp, "operator").is_empty());
    assert!(lane_job_ids(&disp, "coder").contains(&ev.id));
}

#[test]
fn watchdog_stuck_is_rejected_without_an_operator_lane() {
    let (_d, disp) = setup(); // only a coder lane, no operator
    let ev = Event::new("watchdog.stuck", "watchdog", json!({})).unwrap();
    let path = disp.inbox().emit(&ev).unwrap();
    let out = disp.handle(&path).unwrap();
    assert!(
        matches!(out, Outcome::Rejected { ref reason, .. } if reason.contains("no route")),
        "without an operator lane watchdog.stuck is still rejected: {out:?}"
    );
    assert!(disp.inbox().rejected_dir().join(ev.file_name()).exists());
}

#[test]
fn watchdog_stuck_is_rejected_when_the_operator_lane_has_a_stage() {
    let (_d, disp) = setup_lanes(&format!("{CODE_LANE}\n{STAGED_OPERATOR_LANE}"), SPEC_ROUTE);
    let ev = Event::new("watchdog.stuck", "watchdog", json!({})).unwrap();
    let path = disp.inbox().emit(&ev).unwrap();
    let out = disp.handle(&path).unwrap();
    assert!(
        matches!(out, Outcome::Rejected { ref reason, .. } if reason.contains("no route")),
        "a staged operator lane does not take the fallback: {out:?}"
    );
    assert!(disp.inbox().rejected_dir().join(ev.file_name()).exists());
}

#[test]
fn other_unrouted_kinds_stay_rejected_even_with_an_operator_lane() {
    let (_d, disp) = setup_lanes(&format!("{CODE_LANE}\n{OPERATOR_LANE}"), SPEC_ROUTE);
    let ev = Event::new("issue.opened", "t", json!({})).unwrap();
    let path = disp.inbox().emit(&ev).unwrap();
    let out = disp.handle(&path).unwrap();
    assert!(
        matches!(out, Outcome::Rejected { ref reason, .. } if reason.contains("no route")),
        "only watchdog.stuck falls back: {out:?}"
    );
    assert!(lane_job_ids(&disp, "operator").is_empty());
}

// ---- GH-19: plan.approved / plan.saved clear superseded plan jobs from operator ----

const PLAN_A: &str = "plans/a.md";
const PLAN_B: &str = "plans/b.md";

/// Routes that send the superseded plan kinds to the operator lane.
const PLAN_ROUTES: &str = "\
[[routes]]
kind = \"plan.escalated\"
lane = \"operator\"
[[routes]]
kind = \"plan.revise\"
lane = \"operator\"";

fn emit_plan(disp: &Dispatcher, kind: &str, plan: &str) -> String {
    let ev = Event::new(kind, "grill", json!({ "plan": plan })).unwrap();
    disp.inbox().emit(&ev).unwrap();
    ev.id
}

#[test]
fn approval_clears_superseded_plan_jobs_from_operator() {
    let routes = format!(
        "{PLAN_ROUTES}\n\
         [[routes]]\nkind = \"pm.review.requested\"\nlane = \"operator\"\n\
         [[routes]]\nkind = \"plan.approved\"\nlane = \"coder\""
    );
    let (_d, disp) = setup_lanes(&format!("{CODE_LANE}\n{OPERATOR_LANE}"), &routes);
    let esc_a = emit_plan(&disp, "plan.escalated", PLAN_A);
    let rev_a = emit_plan(&disp, "plan.revise", PLAN_A);
    let rev_b = emit_plan(&disp, "plan.revise", PLAN_B);
    let pm_a = emit_plan(&disp, "pm.review.requested", PLAN_A);
    disp.drain().unwrap();
    // One slot: the first runs, the rest wait, in emit order.
    assert_eq!(running_ids(&disp, "operator"), vec![esc_a.clone()]);
    assert_eq!(
        queued_ids(&disp, "operator"),
        vec![rev_a.clone(), rev_b.clone(), pm_a.clone()]
    );

    let app_id = emit_plan(&disp, "plan.approved", PLAN_A);
    disp.drain().unwrap();

    // A's stale jobs are gone; B's revise and the pm.review job remain.
    let jobs = lane_job_ids(&disp, "operator");
    assert!(
        !jobs.contains(&esc_a),
        "the escalated job is gone: {jobs:?}"
    );
    assert!(!jobs.contains(&rev_a), "the revise job is gone: {jobs:?}");
    assert!(jobs.contains(&rev_b), "plan B's revise remains: {jobs:?}");
    assert!(
        jobs.contains(&pm_a),
        "pm.review.requested remains: {jobs:?}"
    );
    // The freed slot is filled through the normal scheduler.
    assert_eq!(running_ids(&disp, "operator"), vec![rev_b.clone()]);
    assert_eq!(queued_ids(&disp, "operator"), vec![pm_a.clone()]);
    // The approval itself is routed to the coder lane, untouched.
    assert!(lane_job_ids(&disp, "coder").contains(&app_id));
}

#[test]
fn plan_saved_clears_the_same_way_even_without_a_route() {
    let (_d, disp) = setup_lanes(&format!("{CODE_LANE}\n{OPERATOR_LANE}"), PLAN_ROUTES);
    let esc_a = emit_plan(&disp, "plan.escalated", PLAN_A);
    let rev_a = emit_plan(&disp, "plan.revise", PLAN_A);
    disp.drain().unwrap();
    assert_eq!(running_ids(&disp, "operator"), vec![esc_a.clone()]);
    assert_eq!(queued_ids(&disp, "operator"), vec![rev_a.clone()]);

    // plan.saved has no route: it is rejected, but the cleanup still runs.
    let saved = Event::new("plan.saved", "grill", json!({ "plan": PLAN_A })).unwrap();
    disp.inbox().emit(&saved).unwrap();
    disp.drain().unwrap();
    assert!(disp.inbox().rejected_dir().join(saved.file_name()).exists());
    // A's stale jobs are gone.
    assert!(lane_job_ids(&disp, "operator").is_empty());
}

#[test]
fn an_approval_missing_a_plan_clears_nothing() {
    let (_d, disp) = setup_lanes(&format!("{CODE_LANE}\n{OPERATOR_LANE}"), PLAN_ROUTES);
    let esc_a = emit_plan(&disp, "plan.escalated", PLAN_A);
    let rev_a = emit_plan(&disp, "plan.revise", PLAN_A);
    disp.drain().unwrap();
    assert_eq!(running_ids(&disp, "operator"), vec![esc_a.clone()]);
    assert_eq!(queued_ids(&disp, "operator"), vec![rev_a.clone()]);

    // An approval with no plan in the payload clears nothing.
    let app = Event::new("plan.approved", "grill", json!({})).unwrap();
    disp.inbox().emit(&app).unwrap();
    disp.drain().unwrap();
    // Both jobs are still there.
    assert_eq!(running_ids(&disp, "operator"), vec![esc_a.clone()]);
    assert_eq!(queued_ids(&disp, "operator"), vec![rev_a.clone()]);
}
