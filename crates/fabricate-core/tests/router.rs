use fabricate_core::config::RouteConfig;
use fabricate_core::router::Router;

fn route(kind: &str, lane: &str) -> RouteConfig {
    RouteConfig {
        kind: kind.into(),
        lane: lane.into(),
    }
}

#[test]
fn exact_kind_routes_to_its_lane() {
    let r = Router::new(&[route("spec.saved", "coder")]);
    assert_eq!(r.lane_for("spec.saved"), Some("coder"));
}

#[test]
fn unknown_kind_has_no_lane() {
    let r = Router::new(&[route("spec.saved", "coder")]);
    assert_eq!(r.lane_for("spec.deleted"), None);
}

#[test]
fn prefix_glob_matches_whole_segments_only() {
    let r = Router::new(&[route("ci.*", "ci")]);
    assert_eq!(r.lane_for("ci.finished"), Some("ci"));
    assert_eq!(r.lane_for("ci.run.finished"), Some("ci"));
    assert_eq!(r.lane_for("ci"), None);
    assert_eq!(r.lane_for("circle.finished"), None);
}

#[test]
fn exact_beats_glob_and_longer_glob_beats_shorter() {
    let r = Router::new(&[
        route("*", "catchall"),
        route("ci.*", "ci"),
        route("ci.train.*", "train"),
        route("ci.train.bisect", "bisect"),
    ]);
    assert_eq!(r.lane_for("ci.train.bisect"), Some("bisect"));
    assert_eq!(r.lane_for("ci.train.merged"), Some("train"));
    assert_eq!(r.lane_for("ci.finished"), Some("ci"));
    assert_eq!(r.lane_for("spec.saved"), Some("catchall"));
}

#[test]
fn earlier_route_wins_a_tie() {
    let r = Router::new(&[route("spec.saved", "first"), route("spec.saved", "second")]);
    assert_eq!(r.lane_for("spec.saved"), Some("first"));
}
