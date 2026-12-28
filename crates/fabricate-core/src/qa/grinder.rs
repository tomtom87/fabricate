//! The QA grinder job (specs/qa-grinder-job.md, GH-131, L17): the static
//! call-tree/DRY scan of the scratch worktree, plus the coverage, bench,
//! and defensive security audit. Pure file reading; no timers
//! (docs/RULES.md §1, §5).

use std::collections::{HashMap, HashSet};
use std::path::Path;

use crate::config::Config;
use crate::qa::{
    QaGrinderBenchRegression, QaGrinderDryDupe, QaGrinderResult, QaGrinderSecurityFinding,
};

/// The bench metrics the grinder compares against the saved main
/// baseline, in the fixed order they are reported.
const BENCH_METRICS: &[&str] = &[
    "p50_latency_ms",
    "p95_latency_ms",
    "p99_latency_ms",
    "peak_rss_kb",
    "cpu_pct",
];

/// The maximum allowed bench regression, as a percentage: a metric
/// regresses when `actual * 100.0 > baseline * (100.0 +
/// BENCH_MAX_REGRESSION_PCT)` (the threshold is strict).
const BENCH_MAX_REGRESSION_PCT: f64 = 10.0;

/// The file extensions the static scan reads.
const SCAN_EXTENSIONS: &[&str] = &[
    "rs", "go", "js", "jsx", "ts", "tsx", "py", "c", "h", "cpp", "sh",
];

/// The keywords that are never calls.
const CALL_KEYWORDS: &[&str] = &[
    "if", "for", "while", "match", "switch", "catch", "return", "fn", "function", "def",
];

/// The four headers the `headers` security check requires, in the fixed
/// order they are reported.
const REQUIRED_HEADERS: &[&str] = &[
    "Content-Security-Policy",
    "X-Content-Type-Options",
    "X-Frame-Options",
    "Strict-Transport-Security",
];

/// The secret-named keys the `secrets` security check looks for
/// (case-insensitive).
const SECRET_KEYS: &[&str] = &[
    "password",
    "passwd",
    "secret",
    "api_key",
    "apikey",
    "access_key",
    "private_key",
    "token",
];

/// The placeholder values the `secrets` security check does not flag
/// (compared case-insensitively).
const SECRET_PLACEHOLDERS: &[&str] = &[
    "changeme",
    "change_me",
    "example",
    "redacted",
    "dummy",
    "placeholder",
];

/// The SQL keywords the `owasp` security check's concatenation pattern
/// looks for (case-insensitive, word boundary).
const SQL_KEYWORDS: &[&str] = &["select", "insert", "update", "delete"];

/// One token of a scanned file: its text and its 1-based line.
struct Token {
    text: String,
    line: u32,
}

/// Run the grinder job over `scratch` (the scratch worktree): the
/// static call-tree/DRY scan, the coverage, the bench comparison, and
/// the defensive security audit. `[qa.grinder] enabled = false` (the
/// default) returns `skipped` with reason `grinder disabled` and every
/// detail field absent; otherwise `ran` with the detail fields set and
/// the reason absent.
pub(crate) fn run(cfg: &Config, scratch: &Path) -> QaGrinderResult {
    let grinder = &cfg.qa.grinder;
    if !grinder.enabled {
        return QaGrinderResult {
            status: "skipped".to_owned(),
            coverage_pct: None,
            hotspots: None,
            deep_calls: None,
            dry_dupes: None,
            bench_regressions: None,
            security_findings: None,
            reason: Some("grinder disabled".to_owned()),
        };
    }
    // The scanned files (relative path, raw text), in relative-path
    // order.
    let files = scan_files(scratch);
    // The token streams, with comments stripped.
    let tokenized: Vec<(String, Vec<Token>)> = files
        .iter()
        .map(|(rel, text)| (rel.clone(), tokenize(&strip_comments(text))))
        .collect();
    // The static call-tree/DRY analysis.
    let (deep_calls, hotspots, dry_dupes) = analyze(
        &tokenized,
        grinder.max_call_depth(),
        grinder.dry_min_tokens(),
    );
    // The coverage, only when `coverage` is true.
    let coverage_pct = if grinder.coverage {
        parse_coverage(scratch)
    } else {
        None
    };
    // The bench regressions against the saved main baseline.
    let bench_regressions = bench_regressions(cfg, scratch);
    // The defensive security audit for the configured checks.
    let security_findings = security_findings(&grinder.security_checks, &files, scratch);
    QaGrinderResult {
        status: "ran".to_owned(),
        coverage_pct,
        hotspots: Some(hotspots),
        deep_calls: Some(deep_calls),
        dry_dupes: Some(dry_dupes),
        bench_regressions: Some(bench_regressions),
        security_findings: Some(security_findings),
        reason: None,
    }
}

/// The scanned files: every regular file under `scratch` whose
/// extension is one of [`SCAN_EXTENSIONS`], skipping the `.git` entry
/// and files that are not valid UTF-8, as `(relative path, raw text)`
/// in relative-path order.
fn scan_files(scratch: &Path) -> Vec<(String, String)> {
    let mut rels: Vec<String> = Vec::new();
    walk(scratch, scratch, &mut rels);
    rels.sort();
    let mut out = Vec::new();
    for rel in rels {
        let Ok(bytes) = std::fs::read(scratch.join(&rel)) else {
            continue;
        };
        let Ok(text) = std::str::from_utf8(&bytes) else {
            continue;
        };
        out.push((rel, text.to_owned()));
    }
    out
}

/// Append the relative paths of the scanned files under `dir` to `out`,
/// skipping the `.git` entry.
fn walk(root: &Path, dir: &Path, out: &mut Vec<String>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        if path.is_dir() {
            if name == ".git" {
                continue;
            }
            walk(root, &path, out);
        } else if path.is_file() {
            let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");
            if SCAN_EXTENSIONS.contains(&ext) {
                if let Ok(rel) = path.strip_prefix(root) {
                    out.push(rel.to_string_lossy().into_owned());
                }
            }
        }
    }
}

/// Strip `//` line comments and `/* */` block comments from `text`,
/// preserving newlines (so line numbers stay stable).
fn strip_comments(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    let mut in_line = false;
    let mut in_block = false;
    while let Some(c) = chars.next() {
        if in_line {
            if c == '\n' {
                in_line = false;
                out.push(c);
            }
            continue;
        }
        if in_block {
            if c == '\n' {
                out.push(c);
            }
            if c == '*' && chars.peek() == Some(&'/') {
                chars.next();
                in_block = false;
            }
            continue;
        }
        if c == '/' && chars.peek() == Some(&'/') {
            chars.next();
            in_line = true;
            continue;
        }
        if c == '/' && chars.peek() == Some(&'*') {
            chars.next();
            in_block = true;
            continue;
        }
        out.push(c);
    }
    out
}

/// Whether `c` is a word character for the grinder's tokenizer.
fn is_word(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_' || c == '.' || c == '$'
}

/// Tokenize `text` as maximal runs of word characters ([`is_word`])
/// plus one token per remaining non-whitespace character; each token
/// carries its 1-based line.
fn tokenize(text: &str) -> Vec<Token> {
    let mut tokens = Vec::new();
    let mut line = 1u32;
    let mut chars = text.chars().peekable();
    while let Some(&c) = chars.peek() {
        if c == '\n' {
            line += 1;
            chars.next();
            continue;
        }
        if c.is_whitespace() {
            chars.next();
            continue;
        }
        if is_word(c) {
            let start_line = line;
            let mut word = String::new();
            while let Some(&d) = chars.peek() {
                if is_word(d) {
                    word.push(d);
                    chars.next();
                } else {
                    break;
                }
            }
            tokens.push(Token {
                text: word,
                line: start_line,
            });
        } else {
            tokens.push(Token {
                text: c.to_string(),
                line,
            });
            chars.next();
        }
    }
    tokens
}

/// One extracted function definition: its name and the distinct called
/// names in its body.
struct ExtractedFunction {
    name: String,
    calls: Vec<String>,
}

/// Extract every function definition from `tokens`: a token `fn`,
/// `function`, or `def` followed by an identifier and `(`. Nested
/// definitions are extracted too. Only the definition-name token itself
/// (the identifier immediately after `fn`, `function`, or `def`, of any
/// definition) is excluded from being a call; any later occurrence of
/// the name in the body, including a recursive call on the definition
/// line, is a call.
fn extract_functions(tokens: &[Token]) -> Vec<ExtractedFunction> {
    // Every definition's name-token index and body range, in file order.
    let n = tokens.len();
    let mut defs: Vec<(usize, usize, usize)> = Vec::new();
    let mut i = 0;
    while i + 2 < n {
        let kw = tokens[i].text.as_str();
        if (kw == "fn" || kw == "function" || kw == "def")
            && is_identifier(&tokens[i + 1])
            && tokens[i + 2].text == "("
        {
            if let Some(close_paren) = find_matching_paren(tokens, i + 2) {
                let body_start = close_paren + 1;
                let body_end = find_body_end(tokens, body_start);
                defs.push((i + 1, body_start, body_end));
            }
        }
        i += 1;
    }
    // The definition-name tokens, of every definition (nested ones
    // included), are never calls.
    let name_idxs: HashSet<usize> = defs.iter().map(|(idx, _, _)| *idx).collect();
    let mut out = Vec::new();
    for (name_idx, body_start, body_end) in &defs {
        let mut calls: Vec<String> = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();
        let mut j = *body_start;
        while j + 1 < *body_end {
            let tok = &tokens[j];
            if is_identifier(tok)
                && tokens[j + 1].text == "("
                && !name_idxs.contains(&j)
                && !CALL_KEYWORDS.contains(&tok.text.as_str())
                && seen.insert(tok.text.clone())
            {
                calls.push(tok.text.clone());
            }
            j += 1;
        }
        out.push(ExtractedFunction {
            name: tokens[*name_idx].text.clone(),
            calls,
        });
    }
    out
}

/// The index of the `)` matching the `(` at `open_idx`, counting nested
/// parens; `None` when unbalanced.
fn find_matching_paren(tokens: &[Token], open_idx: usize) -> Option<usize> {
    let mut depth = 0;
    let mut i = open_idx;
    while i < tokens.len() {
        match tokens[i].text.as_str() {
            "(" => depth += 1,
            ")" => {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => {}
        }
        i += 1;
    }
    None
}

/// The exclusive end of the function body starting at `body_start`: the
/// index just past the `}` matching the first `{` at or after
/// `body_start`, or `tokens.len()` when there is no `{` (the body runs
/// to end of file).
fn find_body_end(tokens: &[Token], body_start: usize) -> usize {
    let mut open_brace = None;
    let mut i = body_start;
    while i < tokens.len() {
        if tokens[i].text == "{" {
            open_brace = Some(i);
            break;
        }
        i += 1;
    }
    let Some(ob) = open_brace else {
        return tokens.len();
    };
    let mut depth = 0;
    i = ob;
    while i < tokens.len() {
        match tokens[i].text.as_str() {
            "{" => depth += 1,
            "}" => {
                depth -= 1;
                if depth == 0 {
                    return i + 1;
                }
            }
            _ => {}
        }
        i += 1;
    }
    tokens.len()
}

/// Whether `tok` is an identifier token (a non-empty run of word
/// characters).
fn is_identifier(tok: &Token) -> bool {
    !tok.text.is_empty() && tok.text.chars().all(is_word)
}

/// The static call-tree/DRY analysis over the tokenized files:
/// `deep_calls` (the functions whose call-chain depth exceeds
/// `max_call_depth` and the recursive functions, direct or mutual),
/// `hotspots` (`deep_calls` plus the functions with fan-out >= 10), and
/// `dry_dupes` (the duplicated token blocks of >= `min_tokens` tokens).
fn analyze(
    tokenized: &[(String, Vec<Token>)],
    max_call_depth: u32,
    min_tokens: u32,
) -> (Vec<String>, Vec<String>, Vec<QaGrinderDryDupe>) {
    // The call graph: name -> distinct called names.
    let mut defs: HashMap<String, HashSet<String>> = HashMap::new();
    for (_rel, tokens) in tokenized {
        for def in extract_functions(tokens) {
            defs.entry(def.name.clone())
                .or_default()
                .extend(def.calls.iter().cloned());
        }
    }
    // The call-chain depths.
    let depths = compute_depths(&defs);
    // The deep calls: over the depth limit, or on a cycle.
    let mut deep: HashSet<String> = HashSet::new();
    for name in defs.keys() {
        if depths.get(name).copied().unwrap_or(0) > max_call_depth as u64 {
            deep.insert(name.clone());
        }
        if on_cycle(name, &defs) {
            deep.insert(name.clone());
        }
    }
    // The hotspots: the deep calls plus the fan-out >= 10.
    let mut hotspots: HashSet<String> = deep.clone();
    for (name, calls) in &defs {
        if calls.len() >= 10 {
            hotspots.insert(name.clone());
        }
    }
    let deep_calls = sorted_unique(deep);
    let hotspots = sorted_unique(hotspots);
    let dry_dupes = find_dry_dupes(tokenized, min_tokens);
    (deep_calls, hotspots, dry_dupes)
}

/// The call-chain depth of every defined function: `1 +` the maximum
/// depth of the defined functions it calls (unknown names contribute
/// 0), a memoized DFS with an on-stack cycle guard (a function already
/// on the stack contributes 0, so a cycle terminates).
fn compute_depths(defs: &HashMap<String, HashSet<String>>) -> HashMap<String, u64> {
    let mut memo: HashMap<String, u64> = HashMap::new();
    let mut on_stack: HashSet<String> = HashSet::new();
    for name in defs.keys() {
        dfs_depth(name, defs, &mut memo, &mut on_stack);
    }
    memo
}

fn dfs_depth(
    name: &str,
    defs: &HashMap<String, HashSet<String>>,
    memo: &mut HashMap<String, u64>,
    on_stack: &mut HashSet<String>,
) -> u64 {
    if let Some(&d) = memo.get(name) {
        return d;
    }
    if !on_stack.insert(name.to_owned()) {
        // A cycle: this function is already on the stack. Contribute 0
        // to break it; cycle membership is handled separately.
        return 0;
    }
    let mut max_child = 0u64;
    if let Some(calls) = defs.get(name) {
        for c in calls {
            if defs.contains_key(c) {
                let d = dfs_depth(c, defs, memo, on_stack);
                if d > max_child {
                    max_child = d;
                }
            }
        }
    }
    on_stack.remove(name);
    let depth = 1 + max_child;
    memo.insert(name.to_owned(), depth);
    depth
}

/// Whether `name` is on a call-graph cycle: it calls itself, or it can
/// reach itself through defined functions.
fn on_cycle(name: &str, defs: &HashMap<String, HashSet<String>>) -> bool {
    if defs.get(name).is_some_and(|c| c.contains(name)) {
        return true;
    }
    let mut visited: HashSet<String> = HashSet::new();
    let mut stack: Vec<String> = defs
        .get(name)
        .map(|c| c.iter().cloned().collect())
        .unwrap_or_default();
    while let Some(cur) = stack.pop() {
        if cur == name {
            return true;
        }
        if !visited.insert(cur.clone()) {
            continue;
        }
        if let Some(calls) = defs.get(&cur) {
            stack.extend(calls.iter().cloned());
        }
    }
    false
}

/// `set` as a sorted, deduplicated `Vec`.
fn sorted_unique(set: HashSet<String>) -> Vec<String> {
    let mut v: Vec<String> = set.into_iter().collect();
    v.sort();
    v.dedup();
    v
}

/// The duplicated token blocks: over every file's token stream, every
/// window of exactly `min_tokens` tokens whose exact token sequence
/// occurs at two or more distinct `(file, start)` positions across all
/// files. One entry per distinct sequence, with `tokens` the window
/// size and `places` the sorted, deduplicated `<relpath>:<line>` of
/// every occurrence (the line of the window's first token), entries in
/// first-place order.
fn find_dry_dupes(tokenized: &[(String, Vec<Token>)], min_tokens: u32) -> Vec<QaGrinderDryDupe> {
    let w = min_tokens as usize;
    if w == 0 {
        return Vec::new();
    }
    // Each distinct window sequence -> its occurrences (file, start,
    // first line).
    let mut windows: HashMap<Vec<String>, Vec<(String, usize, u32)>> = HashMap::new();
    for (rel, tokens) in tokenized {
        if tokens.len() < w {
            continue;
        }
        for start in 0..=(tokens.len() - w) {
            let seq: Vec<String> = tokens[start..start + w]
                .iter()
                .map(|t| t.text.clone())
                .collect();
            let first_line = tokens[start].line;
            windows
                .entry(seq)
                .or_default()
                .push((rel.clone(), start, first_line));
        }
    }
    let mut entries: Vec<QaGrinderDryDupe> = Vec::new();
    for (_seq, occ) in windows {
        let distinct: HashSet<(String, usize)> =
            occ.iter().map(|(r, s, _)| (r.clone(), *s)).collect();
        if distinct.len() < 2 {
            continue;
        }
        let mut places: Vec<String> = occ.iter().map(|(r, _, l)| format!("{r}:{l}")).collect();
        places.sort();
        places.dedup();
        entries.push(QaGrinderDryDupe {
            tokens: w as u32,
            places,
        });
    }
    entries.sort_by(|a, b| {
        a.places
            .first()
            .map(String::as_str)
            .unwrap_or("")
            .cmp(b.places.first().map(String::as_str).unwrap_or(""))
    });
    entries
}

/// The coverage percentage parsed from `<scratch>/grinder-coverage.json`:
/// first as a JSON object's numeric `coverage_pct` (else its numeric
/// `line_rate`), else the first line carrying a `coverage_pct` or
/// `line_rate` key followed by `:` or `=` and a number; `None` when the
/// file is missing or unreadable, or no number is found.
fn parse_coverage(scratch: &Path) -> Option<f64> {
    let text = std::fs::read_to_string(scratch.join("grinder-coverage.json")).ok()?;
    if let Ok(value) = serde_json::from_str::<serde_json::Value>(&text) {
        if let Some(obj) = value.as_object() {
            if let Some(n) = obj.get("coverage_pct").and_then(|v| v.as_f64()) {
                return Some(n);
            }
            if let Some(n) = obj.get("line_rate").and_then(|v| v.as_f64()) {
                return Some(n);
            }
        }
    }
    for line in text.lines() {
        for key in ["coverage_pct", "line_rate"] {
            if let Some(pos) = line.find(key) {
                let rest = line[pos + key.len()..].trim_start();
                let rest = rest
                    .strip_prefix(':')
                    .or_else(|| rest.strip_prefix('='))
                    .unwrap_or(rest)
                    .trim_start();
                if let Some(n) = parse_leading_number(rest) {
                    return Some(n);
                }
            }
        }
    }
    None
}

/// The leading number of `s` (an optional sign, digits, and at most one
/// `.`); `None` when there is no digit.
fn parse_leading_number(s: &str) -> Option<f64> {
    let bytes = s.as_bytes();
    let mut i = 0;
    if i < bytes.len() && (bytes[i] == b'-' || bytes[i] == b'+') {
        i += 1;
    }
    let mut seen_digit = false;
    let mut seen_dot = false;
    while i < bytes.len() {
        let b = bytes[i];
        if b.is_ascii_digit() {
            seen_digit = true;
            i += 1;
        } else if b == b'.' && !seen_dot {
            seen_dot = true;
            i += 1;
        } else {
            break;
        }
    }
    if !seen_digit {
        return None;
    }
    s[..i].parse::<f64>().ok()
}

/// The bench regressions: the metrics of `<scratch>/grinder-bench.json`
/// (a lenient JSON object; unknown keys and non-numeric values
/// ignored) that exceed the saved main baseline
/// `<state_root>/state/qa/grinder-baseline.json` (the same lenient
/// shape) by more than [`BENCH_MAX_REGRESSION_PCT`], in the fixed
/// [`BENCH_METRICS`] order. `[]` when the bench file or the baseline is
/// missing, unreadable, or malformed, or no metric exceeds.
fn bench_regressions(cfg: &Config, scratch: &Path) -> Vec<QaGrinderBenchRegression> {
    let Ok(bench_text) = std::fs::read_to_string(scratch.join("grinder-bench.json")) else {
        return Vec::new();
    };
    let Ok(bench) = serde_json::from_str::<serde_json::Value>(&bench_text) else {
        return Vec::new();
    };
    let Some(bench_obj) = bench.as_object() else {
        return Vec::new();
    };
    let baseline_path = cfg
        .factory
        .state_root
        .join("state")
        .join("qa")
        .join("grinder-baseline.json");
    let Ok(baseline_text) = std::fs::read_to_string(&baseline_path) else {
        return Vec::new();
    };
    let Ok(baseline) = serde_json::from_str::<serde_json::Value>(&baseline_text) else {
        return Vec::new();
    };
    let Some(baseline_obj) = baseline.as_object() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for &metric in BENCH_METRICS {
        let Some(actual) = bench_obj.get(metric).and_then(|v| v.as_f64()) else {
            continue;
        };
        let Some(baseline_value) = baseline_obj.get(metric).and_then(|v| v.as_f64()) else {
            continue;
        };
        if baseline_value <= 0.0 {
            continue;
        }
        if actual * 100.0 > baseline_value * (100.0 + BENCH_MAX_REGRESSION_PCT) {
            let pct = (actual - baseline_value) / baseline_value * 100.0;
            out.push(QaGrinderBenchRegression {
                metric: metric.to_owned(),
                baseline: baseline_value,
                actual,
                pct,
            });
        }
    }
    out
}

/// The defensive local audit for the configured `checks`, in config
/// order (a name the grinder does not implement produces no findings):
/// `headers`, `authz`, `secrets`, `owasp`.
fn security_findings(
    checks: &[String],
    files: &[(String, String)],
    scratch: &Path,
) -> Vec<QaGrinderSecurityFinding> {
    let mut out = Vec::new();
    for check in checks {
        match check.as_str() {
            "headers" => out.extend(headers_findings(scratch)),
            "authz" => out.extend(authz_findings(scratch)),
            "secrets" => out.extend(secrets_findings(files)),
            "owasp" => out.extend(owasp_findings(files)),
            _ => {}
        }
    }
    out
}

/// The `headers` findings: for each of [`REQUIRED_HEADERS`] absent
/// case-insensitively from the `<scratch>/grinder-security/headers.json`
/// object, one finding `missing <Header-Name>`; none when the file is
/// missing or malformed.
fn headers_findings(scratch: &Path) -> Vec<QaGrinderSecurityFinding> {
    let path = scratch.join("grinder-security").join("headers.json");
    let Ok(text) = std::fs::read_to_string(&path) else {
        return Vec::new();
    };
    let Ok(value) = serde_json::from_str::<serde_json::Value>(&text) else {
        return Vec::new();
    };
    let Some(obj) = value.as_object() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for header in REQUIRED_HEADERS {
        let present = obj.iter().any(|(k, _)| k.eq_ignore_ascii_case(header));
        if !present {
            out.push(QaGrinderSecurityFinding {
                check: "headers".to_owned(),
                message: format!("missing {header}"),
            });
        }
    }
    out
}

/// The `authz` findings: for each entry of the
/// `<scratch>/grinder-security/endpoints.json` array (lenient
/// `{path, protected, status, authenticated}`) in file order with
/// `protected == true`, `200 <= status < 300`, and
/// `authenticated == false`, one finding `protected endpoint <path>
/// answered <status> without credentials`; none when the file is
/// missing or malformed.
fn authz_findings(scratch: &Path) -> Vec<QaGrinderSecurityFinding> {
    let path = scratch.join("grinder-security").join("endpoints.json");
    let Ok(text) = std::fs::read_to_string(&path) else {
        return Vec::new();
    };
    let Ok(value) = serde_json::from_str::<serde_json::Value>(&text) else {
        return Vec::new();
    };
    let Some(arr) = value.as_array() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in arr {
        let Some(obj) = entry.as_object() else {
            continue;
        };
        let protected = obj
            .get("protected")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let status = obj.get("status").and_then(|v| v.as_i64()).unwrap_or(0);
        let authenticated = obj
            .get("authenticated")
            .and_then(|v| v.as_bool())
            .unwrap_or(true);
        let endpoint = obj.get("path").and_then(|v| v.as_str()).unwrap_or("");
        if protected && (200..300).contains(&status) && !authenticated {
            out.push(QaGrinderSecurityFinding {
                check: "authz".to_owned(),
                message: format!(
                    "protected endpoint {endpoint} answered {status} without credentials"
                ),
            });
        }
    }
    out
}

/// The `secrets` findings: the scanned files' lines matching a
/// secret-named key ([`SECRET_KEYS`], case-insensitive) assigned a
/// quoted value that is not a placeholder, one finding per line
/// `hardcoded secret at <relpath>:<line>: <name> = "[redacted]"` — the
/// value is never included, replaced by `[redacted]` — in scanned-file
/// order then line order.
fn secrets_findings(files: &[(String, String)]) -> Vec<QaGrinderSecurityFinding> {
    let mut out = Vec::new();
    for (rel, text) in files {
        for (line_no, line) in text.lines().enumerate() {
            for key in SECRET_KEYS {
                if let Some((name, value)) = find_secret_assignment(line, key) {
                    if is_placeholder(&value) {
                        continue;
                    }
                    out.push(QaGrinderSecurityFinding {
                        check: "secrets".to_owned(),
                        message: format!(
                            "hardcoded secret at {rel}:{}: {name} = \"[redacted]\"",
                            line_no + 1
                        ),
                    });
                    break;
                }
            }
        }
    }
    out
}

/// The secret-named `key` (case-insensitive, whole word) assigned a
/// quoted value in `line`, as `(the key as it appears, the quoted
/// value)`; `None` when the line does not carry such an assignment.
fn find_secret_assignment(line: &str, key: &str) -> Option<(String, String)> {
    let lower_line = line.to_ascii_lowercase();
    let lower_key = key.to_ascii_lowercase();
    let bytes = lower_line.as_bytes();
    let mut search_from = 0;
    while let Some(rel) = lower_line[search_from..].find(&lower_key) {
        let start = search_from + rel;
        let preceded_ok =
            start == 0 || !(bytes[start - 1].is_ascii_alphanumeric() || bytes[start - 1] == b'_');
        let after_key = start + key.len();
        let followed_ok = after_key >= bytes.len()
            || !(bytes[after_key].is_ascii_alphanumeric() || bytes[after_key] == b'_');
        if preceded_ok && followed_ok {
            let rest = line[after_key..].trim_start();
            if let Some(after_eq) = rest.strip_prefix('=') {
                let after_eq = after_eq.trim_start();
                if let Some(quote) = after_eq.chars().next() {
                    if quote == '"' || quote == '\'' {
                        let body = &after_eq[1..];
                        if let Some(end) = body.find(quote) {
                            let value = &body[..end];
                            return Some((line[start..after_key].to_owned(), value.to_owned()));
                        }
                    }
                }
            }
        }
        search_from = start + 1;
    }
    None
}

/// Whether `value` is a placeholder the `secrets` check does not flag:
/// `<...>`, all `x`/`X`/`*`, one of [`SECRET_PLACEHOLDERS`]
/// (case-insensitive), or an environment reference.
fn is_placeholder(value: &str) -> bool {
    let v = value.trim();
    if v.len() >= 2 && v.starts_with('<') && v.ends_with('>') {
        return true;
    }
    if !v.is_empty() && v.chars().all(|c| c == 'x' || c == 'X' || c == '*') {
        return true;
    }
    let lower = v.to_ascii_lowercase();
    if SECRET_PLACEHOLDERS.contains(&lower.as_str()) {
        return true;
    }
    v.starts_with('$') || v.contains("${")
}

/// The `owasp` findings: the scanned files' lines containing `eval(`,
/// or `dangerouslySetInnerHTML`, or a SQL keyword ([`SQL_KEYWORDS`],
/// case-insensitive, word boundary) together with a `+` outside quotes
/// and at least one quoted string, one finding per line `<pattern> at
/// <relpath>:<line>` with the pattern `eval`, `dangerouslySetInnerHTML`,
/// or `sql-concatenation`, in scanned-file order then line order.
fn owasp_findings(files: &[(String, String)]) -> Vec<QaGrinderSecurityFinding> {
    let mut out = Vec::new();
    for (rel, text) in files {
        for (line_no, line) in text.lines().enumerate() {
            if line.contains("eval(") {
                out.push(QaGrinderSecurityFinding {
                    check: "owasp".to_owned(),
                    message: format!("eval at {rel}:{}", line_no + 1),
                });
            }
            if line.contains("dangerouslySetInnerHTML") {
                out.push(QaGrinderSecurityFinding {
                    check: "owasp".to_owned(),
                    message: format!("dangerouslySetInnerHTML at {rel}:{}", line_no + 1),
                });
            }
            if sql_concatenation(line) {
                out.push(QaGrinderSecurityFinding {
                    check: "owasp".to_owned(),
                    message: format!("sql-concatenation at {rel}:{}", line_no + 1),
                });
            }
        }
    }
    out
}

/// Whether `line` carries a SQL keyword ([`SQL_KEYWORDS`],
/// case-insensitive, word boundary) together with a `+` outside quotes
/// and at least one quoted string.
fn sql_concatenation(line: &str) -> bool {
    let lower = line.to_ascii_lowercase();
    let has_sql_keyword = SQL_KEYWORDS.iter().any(|kw| {
        lower
            .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
            .any(|word| word == *kw)
    });
    if !has_sql_keyword {
        return false;
    }
    if !line.contains('"') && !line.contains('\'') {
        return false;
    }
    plus_outside_quotes(line)
}

/// Whether `line` carries a `+` outside single and double quotes.
fn plus_outside_quotes(line: &str) -> bool {
    let mut in_single = false;
    let mut in_double = false;
    for c in line.chars() {
        match c {
            '\'' if !in_double => in_single = !in_single,
            '"' if !in_single => in_double = !in_double,
            '+' if !in_single && !in_double => return true,
            _ => {}
        }
    }
    false
}
