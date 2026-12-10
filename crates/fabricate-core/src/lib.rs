//! Fabricate core: config, secrets by reference, events, the inbox
//! contract, routing and lanes. Event-driven; no timers (docs/RULES.md §1).

pub mod atomic;
pub mod bench;
pub mod coder;
pub mod config;
pub mod control;
pub mod dispatcher;
pub mod event;
pub mod forge;
pub mod gate;
pub mod grill;
pub mod hardware;
pub mod hmac;
pub mod inbox;
pub mod lanes;
pub mod lock;
pub mod merge;
pub mod planner;
pub mod planwriter;
pub mod pm;
pub mod probe;
pub mod procinfo;
pub mod readiness;
pub mod recipe;
pub mod router;
pub mod scaffold;
pub mod secrets;
pub mod sha256;
pub mod spec;
pub mod system1;
pub mod tickets;
pub mod webhook;
pub mod webhook_server;
pub mod wizard;
pub mod worker;
pub mod worktree;
