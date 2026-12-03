//! The spec format and its lint (docs/specs.md, docs/RULES.md §1 and §5).
//!
//! A spec is one small markdown file per slice. The lint is deterministic
//! and needs no repository: it checks the shape and the size limits. Checks
//! against the real code (do the files exist, is the acceptance test really
//! new) are the grill's job, in [`crate::grill`].

/// Size limits for one spec.
///
/// `max_code_files` and `max_listed_files` come from measured data, not
/// taste: 322 first-try local-coder runs on Thicket (472 runs in total,
/// 2026-10-14 to 2026-11-03), recorded in docs/RULES.md §5. First-try pass
/// rate was 83% with 1–2 code files, 72% with 3–4 and 58% with 5 or more;
/// 86% with 7 or fewer files listed, 52% with 8 or more.
///
/// The wiring limits are a Fabricate default, not a measurement: wiring is
/// its own spec, and it should be the smallest kind there is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    pub max_code_files: usize,
    pub max_listed_files: usize,
    pub max_wiring_code_files: usize,
    pub max_wiring_listed_files: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Limits {
            max_code_files: 2,
            max_listed_files: 7,
            max_wiring_code_files: 1,
            max_wiring_listed_files: 3,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileEntry {
    pub path: String,
    /// Marked `(new)`: the spec creates it.
    pub new: bool,
    /// A guard test (on a `Guard:` line or marked `(guard)`): related tests
    /// that must keep passing. Listed, but not counted against the limit.
    pub guard: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TestRef {
    pub file: String,
    pub test: String,
}

impl TestRef {
    fn parse(s: &str) -> Option<TestRef> {
        let s = first_token(s);
        let (file, test) = s.split_once("::")?;
        (!file.is_empty() && !test.is_empty()).then(|| TestRef {
            file: file.to_owned(),
            test: test.to_owned(),
        })
    }
}

/// A parsed spec. Parsing never fails; the lint says what is wrong.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Spec {
    pub name: Option<String>,
    pub title: Option<String>,
    pub behaviours: Vec<String>,
    pub wiring: Option<String>,
    pub kind: Option<String>,
    pub depends: Vec<String>,
    pub files: Vec<FileEntry>,
    /// `Files:` entries that are not paths (a bare `-`, a stray word).
    pub bad_files: Vec<String>,
    pub has_files_line: bool,
    /// Every `Acceptance:` line, raw.
    pub acceptance_lines: Vec<String>,
    /// The first acceptance test, if it parses as `file::test`.
    pub acceptance: Option<TestRef>,
    pub new_tests: Vec<String>,
    pub update_tests: Vec<String>,
    pub has_new_line: bool,
    pub has_update_line: bool,
    pub has_tests_section: bool,
    pub text: String,
}

fn strip_ticks(s: &str) -> &str {
    s.trim().trim_matches('`').trim()
}

fn first_token(s: &str) -> &str {
    strip_ticks(s.split_whitespace().next().unwrap_or(""))
}

/// `Key: value` where the key matches case-insensitively, after any list
/// marker. Returns the value.
fn field<'a>(line: &'a str, keys: &[&str]) -> Option<&'a str> {
    let l = line
        .trim_start()
        .trim_start_matches(['-', '*'])
        .trim_start();
    let (k, v) = l.split_once(':')?;
    keys.iter()
        .any(|key| k.trim().eq_ignore_ascii_case(key))
        .then_some(v.trim())
}

fn list(v: &str) -> Vec<String> {
    v.split(',')
        .map(strip_ticks)
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("none") && *s != "-")
        .map(str::to_owned)
        .collect()
}

fn looks_like_path(p: &str) -> bool {
    p.contains('/')
        || p.rsplit_once('.')
            .is_some_and(|(a, b)| !a.is_empty() && !b.is_empty())
}

pub(crate) const CODE_EXTS: &[&str] = &[
    "rs", "py", "ts", "tsx", "js", "jsx", "mjs", "go", "sh", "rb", "java", "kt", "swift", "c",
    "cc", "cpp", "h", "hpp", "cs", "php",
];

/// A test file: under a `tests`/`test`/`__tests__` directory, or named like
/// `test_x.py`, `x_test.go`, `x.test.ts` or `x.spec.ts`.
pub fn is_test_path(p: &str) -> bool {
    let mut parts: Vec<&str> = p.split('/').collect();
    let file = parts.pop().unwrap_or("");
    if parts
        .iter()
        .any(|d| matches!(*d, "tests" | "test" | "__tests__"))
    {
        return true;
    }
    let stem = file.split('.').next().unwrap_or("");
    stem.starts_with("test_")
        || stem.ends_with("_test")
        || stem.ends_with("_spec")
        || file.contains(".test.")
        || file.contains(".spec.")
}

/// Source code that is not a test. Docs and config files are not code.
pub fn is_code_path(p: &str) -> bool {
    let ext = p.rsplit_once('.').map(|(_, e)| e).unwrap_or("");
    CODE_EXTS.contains(&ext) && !is_test_path(p)
}

impl Spec {
    pub fn parse(text: &str) -> Spec {
        let mut s = Spec {
            text: text.to_owned(),
            ..Spec::default()
        };
        let lines: Vec<&str> = text.lines().collect();
        let mut i = 0;
        while i < lines.len() {
            let line = lines[i];
            let t = line.trim();
            i += 1;
            if let Some(rest) = t.strip_prefix("# ").filter(|_| s.title.is_none()) {
                let rest = rest.trim();
                match rest.split_once(':') {
                    Some((n, title)) if is_slug(n.trim()) => {
                        s.name = Some(n.trim().to_owned());
                        s.title = Some(title.trim().to_owned());
                    }
                    _ => s.title = Some(rest.to_owned()),
                }
                continue;
            }
            if let Some(h) = t.strip_prefix("## ") {
                if h.trim().to_ascii_lowercase().starts_with("tests") {
                    s.has_tests_section = true;
                }
                continue;
            }
            if let Some(v) = field(line, &["Behaviour", "Behavior"]) {
                s.behaviours.push(v.to_owned());
            } else if let Some(v) = field(line, &["Wiring"]) {
                s.wiring = Some(v.to_owned());
            } else if let Some(v) = field(line, &["Kind"]) {
                s.kind = Some(v.to_ascii_lowercase());
            } else if let Some(v) = field(line, &["Depends"]) {
                s.depends.extend(list(v));
            } else if let Some(v) = field(line, &["Guard"]) {
                for p in list(v) {
                    s.push_file(&p, true);
                }
            } else if let Some(v) = field(line, &["Acceptance"]) {
                s.acceptance_lines.push(v.to_owned());
                if s.acceptance.is_none() {
                    s.acceptance = TestRef::parse(v);
                }
            } else if let Some(v) = field(line, &["New"]) {
                s.has_new_line = true;
                s.new_tests.extend(list(v));
            } else if let Some(v) = field(line, &["Update"]) {
                s.has_update_line = true;
                s.update_tests.extend(list(v));
            } else if let Some(inline) = t.strip_prefix("Files:") {
                s.has_files_line = true;
                for p in list(inline) {
                    s.push_file(&p, false);
                }
                while i < lines.len() {
                    let b = lines[i].trim();
                    if !(b.starts_with('-') || b.starts_with('*')) {
                        break;
                    }
                    i += 1;
                    let entry = b[1..].trim();
                    if entry.is_empty() {
                        s.bad_files.push(b.to_owned());
                    } else {
                        s.push_file(entry, false);
                    }
                }
            }
        }
        s
    }

    fn push_file(&mut self, raw: &str, guard_line: bool) {
        let path = first_token(raw);
        let notes = raw.to_ascii_lowercase();
        if path.is_empty() || path == "-" || !looks_like_path(path) {
            self.bad_files.push(raw.to_owned());
            return;
        }
        self.files.push(FileEntry {
            path: path.to_owned(),
            new: notes.contains("(new"),
            guard: guard_line || notes.contains("(guard"),
        });
    }

    /// Non-test source files the spec edits or creates.
    pub fn code_files(&self) -> Vec<&FileEntry> {
        self.files
            .iter()
            .filter(|f| !f.guard && is_code_path(&f.path))
            .collect()
    }

    /// Files counted against the limit: everything listed but guard tests.
    pub fn counted_files(&self) -> Vec<&FileEntry> {
        self.files.iter().filter(|f| !f.guard).collect()
    }

    pub fn is_wiring(&self) -> bool {
        self.kind.as_deref() == Some("wiring")
    }
}

fn is_slug(n: &str) -> bool {
    !n.is_empty()
        && n.len() <= 64
        && n.starts_with(|c: char| c.is_ascii_lowercase() || c.is_ascii_digit())
        && n.chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct Finding {
    /// Stable id: `title`, `behaviour`, `files`, `code-files`,
    /// `listed-files`, `wiring-size`, `acceptance`, `tests`, `wiring`, `timer`.
    pub rule: &'static str,
    pub message: String,
}

fn f(rule: &'static str, message: impl Into<String>) -> Finding {
    Finding {
        rule,
        message: message.into(),
    }
}

/// Everything wrong with a spec's shape and size. Empty means clean.
pub fn lint(spec: &Spec, limits: &Limits) -> Vec<Finding> {
    let mut out = Vec::new();
    if spec.name.is_none() {
        out.push(f(
            "title",
            "the first heading must be `# <name>: <title>`, with a lowercase name like `close-ticket`",
        ));
    }
    match spec.behaviours.len() {
        0 => out.push(f(
            "behaviour",
            "no `Behaviour:` line: say the one behaviour this spec adds",
        )),
        1 => {}
        n => out.push(f(
            "behaviour",
            format!("{n} `Behaviour:` lines: one behaviour per spec, so split it"),
        )),
    }
    if !spec.has_files_line || spec.files.iter().all(|f| f.guard) {
        out.push(f(
            "files",
            "no `Files:` entries: list every file the spec touches",
        ));
    }
    for b in &spec.bad_files {
        out.push(f(
            "files",
            format!("`Files:` entry `{b}` is not a path (a bare `-` or a stray word)"),
        ));
    }
    let code = spec.code_files().len();
    let counted = spec.counted_files().len();
    if code > limits.max_code_files {
        out.push(f(
            "code-files",
            format!(
                "{code} code files, at most {} (RULES.md §5, measured: first-try pass 83% at 1–2 \
                 code files, 72% at 3–4, 58% at 5+): split this spec, one behaviour per spec and \
                 wiring in its own spec",
                limits.max_code_files
            ),
        ));
    }
    if counted > limits.max_listed_files {
        out.push(f(
            "listed-files",
            format!(
                "{counted} listed files, at most {} with guard tests not counted (RULES.md §5, \
                 measured: 86% first-try pass with 7 or fewer listed, 52% with 8 or more): split \
                 this spec",
                limits.max_listed_files
            ),
        ));
    }
    if spec.is_wiring()
        && (code > limits.max_wiring_code_files || counted > limits.max_wiring_listed_files)
    {
        out.push(f(
            "wiring-size",
            format!(
                "a wiring spec is its own tiny spec: {code} code and {counted} listed files, at \
                 most {} and {} (Fabricate default, not measured)",
                limits.max_wiring_code_files, limits.max_wiring_listed_files
            ),
        ));
    }
    out.extend(lint_acceptance(spec));
    if code > 0 && (!spec.has_new_line || !spec.has_update_line) {
        out.push(f(
            "tests",
            "the tests need `New:` and `Update:` lists (write `Update: none` if empty), so the \
             coder writes the failing test first",
        ));
    }
    if spec.wiring.as_deref().is_none_or(str::is_empty) {
        out.push(f(
            "wiring",
            "no `Wiring:` line: name who reaches the new code (caller, route or event, and which \
             spec owns it), or write `Wiring: none`",
        ));
    }
    out.extend(timer_findings(&spec.text));
    out
}

fn lint_acceptance(spec: &Spec) -> Vec<Finding> {
    let n = spec.acceptance_lines.len();
    if n == 0 {
        return vec![f(
            "acceptance",
            "no `Acceptance:` line: name one test, `file::test`, that fails before the change and \
             passes after (trigger → handler → effect)",
        )];
    }
    if n > 1 {
        return vec![f(
            "acceptance",
            format!("{n} acceptance tests: one acceptance test per spec, so split it"),
        )];
    }
    let Some(acc) = &spec.acceptance else {
        return vec![f(
            "acceptance",
            format!(
                "`Acceptance: {}` must be `file::test`",
                spec.acceptance_lines[0]
            ),
        )];
    };
    let mut out = Vec::new();
    if !spec.counted_files().iter().any(|f| f.path == acc.file) {
        out.push(f(
            "acceptance",
            format!("acceptance test file {} is not in `Files:`", acc.file),
        ));
    }
    if !is_test_path(&acc.file) {
        out.push(f(
            "acceptance",
            format!("acceptance test file {} is not a test file", acc.file),
        ));
    }
    let id = format!("{}::{}", acc.file, acc.test);
    let is_new = spec.new_tests.iter().any(|t| first_token(t) == id);
    let marked = spec
        .update_tests
        .iter()
        .any(|t| first_token(t) == id && t.to_ascii_lowercase().contains("(fails first)"));
    if !is_new && !marked {
        out.push(f(
            "acceptance",
            format!(
                "acceptance test {id} must fail first: list it on `New:`, or mark its `Update:` \
                 entry `(fails first)`"
            ),
        ));
    }
    out
}

const TIME_UNITS: &[&str] = &[
    "ms", "s", "sec", "secs", "second", "seconds", "min", "mins", "minute", "minutes", "h", "hr",
    "hrs", "hour", "hours", "day", "days",
];
const TIMER_WORDS: &[&str] = &[
    "cron",
    "crontab",
    "polling",
    "poll",
    "polls",
    "sleep",
    "sleeps",
    "setinterval",
    "settimeout",
    "timer",
    "timers",
];
const NEGATIONS: &[&str] = &["no", "not", "never", "without", "nor"];

/// RULES.md §1: a spec or plan that proposes a timer is rejected. A line
/// that negates (`no polling`, `never sleeps`) is not a proposal.
pub fn timer_findings(text: &str) -> Vec<Finding> {
    let mut out = Vec::new();
    for (n, line) in text.lines().enumerate() {
        let lower = line.to_ascii_lowercase();
        let words: Vec<&str> = lower
            .split(|c: char| !c.is_ascii_alphanumeric())
            .filter(|w| !w.is_empty())
            .collect();
        if words.iter().any(|w| NEGATIONS.contains(w)) {
            continue;
        }
        let mut hit: Option<String> = words
            .iter()
            .find(|w| TIMER_WORDS.contains(w))
            .map(|w| (*w).to_owned());
        for win in words.windows(3) {
            if hit.is_some() {
                break;
            }
            if matches!(win[0], "every" | "after" | "within")
                && win[1].chars().all(|c| c.is_ascii_digit())
                && TIME_UNITS.contains(&win[2])
            {
                hit = Some(win.join(" "));
            }
        }
        if let Some(h) = hit {
            out.push(f(
                "timer",
                format!(
                    "line {} proposes a timer (`{h}`): the factory is event-driven, so ask what \
                     event tells us this (RULES.md §1)",
                    n + 1
                ),
            ));
        }
    }
    out
}
