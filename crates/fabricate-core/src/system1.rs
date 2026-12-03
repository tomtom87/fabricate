//! System 1 (docs/system1.md): a fast, local classifier or decision engine
//! the factory can ask, in the spirit of Jev. Fabricate defines the
//! interface ([`System1`]) and ships two adapters:
//!
//! - [`RulesEngine`] (`adapter = "rules"`, the default): a few deterministic
//!   rules. It is not a model and says so in every reason.
//! - [`CommandEngine`] (`adapter = "command"`): any local engine behind a
//!   program that reads one question as JSON on stdin and prints a decision
//!   as JSON (protocol `fabricate.system1.v1`). This is where a local-hosted
//!   engine plugs in.
//!
//! No model is bundled: whether one ever is, is an open decision (PLAN §8).
//! An engine that errors is an error, never a pass; the gate decides what
//! that means (hold, by default).

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::config::Config;

/// The wire protocol name, sent with every question.
pub const PROTOCOL: &str = "fabricate.system1.v1";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ChangeStats {
    pub files: usize,
    pub code_files: usize,
    pub test_files: usize,
    pub lines_added: u64,
    pub lines_removed: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckSummary {
    pub name: String,
    /// `pass`, `fail` or `hold`.
    pub status: String,
}

/// What System 1 is asked. `task` is `gate` for now; the interface is
/// general so other fast decisions (classifying an issue, routing a ticket)
/// can use it later.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Question {
    pub task: String,
    pub ticket: Option<String>,
    pub spec: Option<String>,
    /// The files the spec lists.
    pub spec_files: Vec<String>,
    /// The files the change touches.
    pub changed: Vec<String>,
    pub stats: ChangeStats,
    /// The gate checks that ran before this one, in order.
    pub checks: Vec<CheckSummary>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum S1Verdict {
    Pass,
    Fail,
    /// Hold for a person to decide.
    Hold,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Decision {
    pub verdict: S1Verdict,
    /// 0 to 100.
    pub confidence: u8,
    pub reason: String,
    /// The adapter that decided (`rules`, `command`).
    pub engine: String,
}

/// A System 1 engine. Implement this to add an in-process adapter; for a
/// separate local engine, use [`CommandEngine`] and its JSON protocol.
pub trait System1 {
    fn name(&self) -> &str;
    fn decide(&self, q: &Question) -> Result<Decision, String>;
}

/// The configured adapter.
pub fn engine_for(cfg: &Config) -> Result<Box<dyn System1>, String> {
    let s = &cfg.system1;
    match s.adapter() {
        "rules" => Ok(Box::new(RulesEngine {
            hold_paths: s.hold_paths.clone(),
            hold_over_lines: s.hold_over_lines(),
        })),
        "command" => {
            if s.command.is_empty() {
                return Err("`[system1] adapter = \"command\"` needs `command`".into());
            }
            Ok(Box::new(CommandEngine::new(s.command.clone())))
        }
        other => Err(format!(
            "no System 1 adapter `{other}` (only `rules` and `command`; a local engine plugs in \
             through `command`, see docs/system1.md)"
        )),
    }
}

// ---- rules -----------------------------------------------------------

/// Deterministic rules, no model. The thresholds are Fabricate defaults.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RulesEngine {
    pub hold_paths: Vec<String>,
    pub hold_over_lines: u64,
}

impl System1 for RulesEngine {
    fn name(&self) -> &str {
        "rules"
    }

    fn decide(&self, q: &Question) -> Result<Decision, String> {
        let d = |verdict, confidence, reason: String| Decision {
            verdict,
            confidence,
            reason: format!("rule-based: {reason}"),
            engine: "rules".into(),
        };
        let failed: Vec<&str> = q
            .checks
            .iter()
            .filter(|c| c.status == "fail")
            .map(|c| c.name.as_str())
            .collect();
        if !failed.is_empty() {
            return Ok(d(
                S1Verdict::Fail,
                100,
                format!("earlier checks failed: {}", failed.join(", ")),
            ));
        }
        let sensitive: Vec<&str> = q
            .changed
            .iter()
            .filter(|f| self.hold_paths.iter().any(|p| f.starts_with(p.as_str())))
            .map(String::as_str)
            .collect();
        if !sensitive.is_empty() {
            return Ok(d(
                S1Verdict::Hold,
                90,
                format!("touches held paths: {}", sensitive.join(", ")),
            ));
        }
        let lines = q.stats.lines_added + q.stats.lines_removed;
        if lines > self.hold_over_lines {
            return Ok(d(
                S1Verdict::Hold,
                70,
                format!(
                    "{lines} lines changed, over the default of {}",
                    self.hold_over_lines
                ),
            ));
        }
        if q.stats.lines_added == 0 && q.stats.lines_removed > 0 && q.stats.code_files > 0 {
            return Ok(d(
                S1Verdict::Hold,
                70,
                format!(
                    "the change only removes code ({} lines)",
                    q.stats.lines_removed
                ),
            ));
        }
        Ok(d(
            S1Verdict::Pass,
            60,
            "no rule matched; rules cannot judge intent, only shape".into(),
        ))
    }
}

// ---- command ---------------------------------------------------------

/// A local engine behind a program: one question as JSON on stdin, one
/// decision as a JSON line on stdout (the last line that parses wins).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandEngine {
    command: Vec<String>,
}

impl CommandEngine {
    pub fn new(command: Vec<String>) -> Self {
        CommandEngine { command }
    }
}

#[derive(Deserialize)]
struct Wire {
    verdict: S1Verdict,
    #[serde(default)]
    confidence: Option<u64>,
    #[serde(default)]
    reason: Option<String>,
}

impl System1 for CommandEngine {
    fn name(&self) -> &str {
        "command"
    }

    fn decide(&self, q: &Question) -> Result<Decision, String> {
        let mut msg = serde_json::to_value(q).map_err(|e| e.to_string())?;
        if let Some(m) = msg.as_object_mut() {
            m.insert("protocol".into(), json!(PROTOCOL));
        }
        let input = serde_json::to_string(&msg).map_err(|e| e.to_string())?;
        let dir = std::env::current_dir().map_err(|e| e.to_string())?;
        let (ok, out) = crate::coder::run(&self.command, &dir, &input, &[]);
        if !ok {
            return Err(format!(
                "the System 1 engine failed: {}",
                crate::coder::tail_of(out.trim())
            ));
        }
        let wire = out
            .lines()
            .rev()
            .filter(|l| l.trim_start().starts_with('{'))
            .find_map(|l| serde_json::from_str::<Value>(l).ok())
            .ok_or_else(|| {
                format!(
                    "the System 1 engine printed no JSON decision: {}",
                    crate::coder::tail_of(out.trim())
                )
            })?;
        let w: Wire = serde_json::from_value(wire.clone())
            .map_err(|e| format!("the System 1 engine's decision is not valid ({e}): {wire}"))?;
        Ok(Decision {
            verdict: w.verdict,
            confidence: w.confidence.unwrap_or(0).min(100) as u8,
            reason: w.reason.unwrap_or_default(),
            engine: "command".into(),
        })
    }
}
