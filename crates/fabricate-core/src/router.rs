//! Routing: event kind -> lane. Exact kinds beat globs; longer globs beat
//! shorter ones; on a tie the earlier route in `fabricate.toml` wins.

use crate::config::RouteConfig;

#[derive(Debug, Clone)]
pub struct Router {
    routes: Vec<RouteConfig>,
}

/// Higher is more specific. `None` means no match.
fn specificity(pattern: &str, kind: &str) -> Option<usize> {
    if pattern == "*" {
        return Some(0);
    }
    if let Some(prefix) = pattern.strip_suffix(".*") {
        let rest = kind.strip_prefix(prefix)?.strip_prefix('.')?;
        return (!rest.is_empty()).then_some(1 + prefix.len());
    }
    (pattern == kind).then_some(usize::MAX)
}

impl Router {
    pub fn new(routes: &[RouteConfig]) -> Self {
        Router {
            routes: routes.to_vec(),
        }
    }

    pub fn lane_for(&self, kind: &str) -> Option<&str> {
        let mut best: Option<(usize, &str)> = None;
        for r in &self.routes {
            if let Some(s) = specificity(&r.kind, kind) {
                if best.is_none_or(|(b, _)| s > b) {
                    best = Some((s, r.lane.as_str()));
                }
            }
        }
        best.map(|(_, lane)| lane)
    }
}
