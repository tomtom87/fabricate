//! Fabricate core: config, secrets by reference, events, the inbox
//! contract, routing and lanes. Event-driven; no timers (docs/RULES.md §1).

pub mod config;
pub mod dispatcher;
pub mod event;
pub mod inbox;
pub mod lanes;
pub mod lock;
pub mod probe;
pub mod router;
pub mod secrets;
pub mod worktree;
