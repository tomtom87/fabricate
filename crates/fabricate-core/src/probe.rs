//! Machine probes: what this host can do, so the factory picks the right
//! backends (docs/PLAN.md §3.7, §3.10). Probes only read; nothing here
//! needs a timer.

use std::fmt;

/// Smallest git that `git-coworktree` supports copy-on-write checkouts with.
pub const COWORKTREE_MIN_GIT: GitVersion = GitVersion {
    major: 2,
    minor: 36,
    patch: 0,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct GitVersion {
    pub major: u32,
    pub minor: u32,
    pub patch: u32,
}

impl GitVersion {
    /// Parse the output of `git --version`, such as `git version 2.34.1`,
    /// `git version 2.39.3 (Apple Git-145)` or `git version 2.43.0.windows.1`.
    pub fn parse(text: &str) -> Option<Self> {
        let rest = text.trim().strip_prefix("git version ")?;
        let token = rest.split_whitespace().next()?;
        // Leading digits of each dotted part: "0-rc1" is 0, "windows" is nothing.
        let mut nums = token.split('.').map(|p| {
            p.chars()
                .take_while(char::is_ascii_digit)
                .collect::<String>()
        });
        let major = nums.next()?.parse().ok()?;
        let minor = nums.next()?.parse().ok()?;
        let patch = nums.next().and_then(|s| s.parse().ok()).unwrap_or(0);
        Some(GitVersion {
            major,
            minor,
            patch,
        })
    }

    pub fn supports_coworktree(&self) -> bool {
        *self >= COWORKTREE_MIN_GIT
    }
}

impl fmt::Display for GitVersion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

// ---- filesystem type ----

use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FsType {
    Apfs,
    Btrfs,
    Xfs,
    Ext4,
    Other(String),
}

impl FsType {
    pub fn from_name(name: &str) -> Self {
        match name {
            "apfs" => FsType::Apfs,
            "btrfs" => FsType::Btrfs,
            "xfs" => FsType::Xfs,
            "ext4" => FsType::Ext4,
            other => FsType::Other(other.to_owned()),
        }
    }

    /// APFS, btrfs and XFS are the filesystems git-coworktree targets. This
    /// is a hint for reports; whether reflinks really work is decided by
    /// [`probe_reflink`], because an XFS made without reflink cannot.
    pub fn is_known_cow(&self) -> bool {
        matches!(self, FsType::Apfs | FsType::Btrfs | FsType::Xfs)
    }
}

impl fmt::Display for FsType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            FsType::Apfs => f.write_str("apfs"),
            FsType::Btrfs => f.write_str("btrfs"),
            FsType::Xfs => f.write_str("xfs"),
            FsType::Ext4 => f.write_str("ext4"),
            FsType::Other(name) => f.write_str(name),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mount {
    pub mount_point: PathBuf,
    pub fstype: String,
}

/// Undo the octal escapes `/proc/self/mountinfo` uses (`\040` is a space).
fn unescape_mountinfo(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\\'
            && i + 3 < bytes.len()
            && bytes[i + 1..i + 4].iter().all(u8::is_ascii_digit)
        {
            if let Ok(v) = u8::from_str_radix(&s[i + 1..i + 4], 8) {
                out.push(v);
                i += 4;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Parse Linux `/proc/self/mountinfo`.
pub fn parse_mountinfo(text: &str) -> Vec<Mount> {
    text.lines()
        .filter_map(|line| {
            let (left, right) = line.split_once(" - ")?;
            let mount_point = left.split(' ').nth(4)?;
            let fstype = right.split(' ').next().filter(|s| !s.is_empty())?;
            Some(Mount {
                mount_point: unescape_mountinfo(mount_point).into(),
                fstype: fstype.to_owned(),
            })
        })
        .collect()
}

/// Parse macOS `mount` output: `<device> on <mount point> (<fstype>, <opts>)`.
pub fn parse_mount_output(text: &str) -> Vec<Mount> {
    text.lines()
        .filter_map(|line| {
            let (_, rest) = line.split_once(" on ")?;
            let open = rest.rfind(" (")?;
            let mount_point = &rest[..open];
            let opts = rest[open + 2..].strip_suffix(')')?;
            let fstype = opts.split(',').next()?.trim();
            (!fstype.is_empty()).then(|| Mount {
                mount_point: mount_point.into(),
                fstype: fstype.to_owned(),
            })
        })
        .collect()
}

/// The filesystem `path` lives on: the mount with the most path components
/// that contains it; a later mount on the same point shadows an earlier one.
pub fn fs_for_path(mounts: &[Mount], path: &Path) -> Option<FsType> {
    let mut best: Option<(usize, &Mount)> = None;
    for m in mounts {
        if path.starts_with(&m.mount_point) {
            let depth = m.mount_point.components().count();
            if best.is_none_or(|(d, _)| depth >= d) {
                best = Some((depth, m));
            }
        }
    }
    best.map(|(_, m)| FsType::from_name(&m.fstype))
}

/// The filesystem `path` is on, from the OS mount table. `None` where the
/// platform has no table we can read (the reflink probe is the real test).
pub fn fs_type_of(path: &Path) -> Option<FsType> {
    let path = path.canonicalize().ok()?;
    let mounts = if cfg!(target_os = "linux") {
        parse_mountinfo(&std::fs::read_to_string("/proc/self/mountinfo").ok()?)
    } else if cfg!(target_os = "macos") {
        let out = std::process::Command::new("/sbin/mount").output().ok()?;
        parse_mount_output(&String::from_utf8_lossy(&out.stdout))
    } else {
        return None;
    };
    fs_for_path(&mounts, &path)
}

// ---- copy-on-write: can this directory reflink? ----

use std::ffi::OsStr;
use std::process::{Command, Stdio};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CowSupport {
    Yes,
    No(String),
}

/// Ask the OS: can `cp` clone a file inside `dir`? This is the real test of
/// reflink support, since it holds for APFS, btrfs and an XFS made with
/// reflink, and fails for ext4 or an XFS without it. Probe files are removed.
pub fn probe_reflink(dir: &Path, cp_program: &str) -> CowSupport {
    let id = format!("{}-{}", std::process::id(), unique());
    let src = dir.join(format!(".fabricate-probe-{id}-src"));
    let dst = dir.join(format!(".fabricate-probe-{id}-dst"));
    let result = (|| {
        std::fs::write(&src, vec![b'f'; 8192])
            .map_err(|e| format!("cannot write a probe file in {}: {e}", dir.display()))?;
        let flag = if cfg!(target_os = "macos") {
            "-c"
        } else {
            "--reflink=always"
        };
        let out = Command::new(cp_program)
            .arg(flag)
            .arg(&src)
            .arg(&dst)
            .stdin(Stdio::null())
            .output()
            .map_err(|e| format!("cannot run `{cp_program}`: {e}"))?;
        if out.status.success() {
            Ok(())
        } else {
            let msg = String::from_utf8_lossy(&out.stderr);
            let first = msg.lines().next().unwrap_or("").trim();
            Err(if first.is_empty() {
                format!("`{cp_program}` exited with {}", out.status)
            } else {
                first.to_owned()
            })
        }
    })();
    let _ = std::fs::remove_file(&src);
    let _ = std::fs::remove_file(&dst);
    match result {
        Ok(()) => CowSupport::Yes,
        Err(why) => CowSupport::No(why),
    }
}

fn unique() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static N: AtomicU64 = AtomicU64::new(0);
    N.fetch_add(1, Ordering::Relaxed)
}

// ---- finding programs and filesystems ----

fn is_executable(p: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(p) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

/// Resolve a program like a shell would: a name with a path separator is
/// taken as a path; a bare name is searched for in `path_var`.
pub fn resolve_program(name: &str, path_var: &OsStr) -> Option<PathBuf> {
    if name.contains(std::path::MAIN_SEPARATOR) || name.contains('/') {
        let p = PathBuf::from(name);
        return is_executable(&p).then_some(p);
    }
    std::env::split_paths(path_var)
        .map(|dir| dir.join(name))
        .find(|p| is_executable(p))
}

/// Whether two paths are on the same filesystem (reflinks cannot cross
/// filesystems). Assumed true where the platform cannot tell.
pub fn same_filesystem(a: &Path, b: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        match (std::fs::metadata(a), std::fs::metadata(b)) {
            (Ok(x), Ok(y)) => x.dev() == y.dev(),
            _ => true,
        }
    }
    #[cfg(not(unix))]
    {
        let _ = (a, b);
        true
    }
}

fn nearest_existing_dir(path: &Path) -> PathBuf {
    path.ancestors()
        .find(|p| p.is_dir())
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."))
}

// ---- the decision ----

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Backend {
    /// `git-coworktree`: copy-on-write worktrees.
    Coworktree,
    /// Plain `git worktree add`.
    Plain,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BackendPreference {
    /// Use coworktree when this machine can, plain otherwise.
    #[default]
    Auto,
    /// Always plain `git worktree add`.
    Plain,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackendChoice {
    pub backend: Backend,
    pub reason: String,
}

const PLAIN: &str = "using plain `git worktree add`";

/// Coworktree only when git is new enough, the worktrees directory can
/// reflink, it is on the checkout's filesystem, and `git-coworktree` is
/// installed. Otherwise plain, with the first reason that failed.
pub fn choose_backend(
    git: Option<GitVersion>,
    cow: &CowSupport,
    same_fs: bool,
    coworktree: Option<&Path>,
) -> BackendChoice {
    let plain = |reason: String| BackendChoice {
        backend: Backend::Plain,
        reason,
    };
    let Some(git) = git else {
        return plain(format!(
            "git was not found or did not report a version; {PLAIN}"
        ));
    };
    if !git.supports_coworktree() {
        return plain(format!(
            "git {git} is older than {COWORKTREE_MIN_GIT}, which git-coworktree needs; {PLAIN}"
        ));
    }
    if let CowSupport::No(why) = cow {
        return plain(format!(
            "the worktrees directory does not support reflinks ({why}); {PLAIN}"
        ));
    }
    if !same_fs {
        return plain(format!(
            "the worktrees directory is on a different filesystem than the repo checkout, \
             and reflinks cannot cross filesystems; {PLAIN}"
        ));
    }
    let Some(tool) = coworktree else {
        return plain(format!("git-coworktree is not installed; {PLAIN}"));
    };
    BackendChoice {
        backend: Backend::Coworktree,
        reason: format!(
            "git {git}, reflinks work here, and git-coworktree is at {}: \
             copy-on-write worktrees",
            tool.display()
        ),
    }
}

// ---- the machine profile ----

pub struct ProbeInput<'a> {
    pub git_program: &'a str,
    pub cp_program: &'a str,
    pub coworktree_program: &'a str,
    pub worktrees_root: &'a Path,
    pub checkout: Option<&'a Path>,
    pub preference: BackendPreference,
}

/// What this machine can do for worktrees, and the backend chosen. Written
/// to `state/machine.json` so the GUI and a person can see what is active.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct MachineProfile {
    pub git_version: Option<String>,
    pub fs_type: Option<String>,
    pub known_cow_fs: bool,
    pub reflink: bool,
    pub reflink_note: Option<String>,
    pub same_filesystem: bool,
    pub coworktree: Option<PathBuf>,
    pub backend: Backend,
    pub reason: String,
    /// What the hardware wizard measured (docs/wizard.md). Absent until it
    /// has run; the dispatcher's own re-probe at start keeps it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hardware: Option<crate::hardware::Hardware>,
    /// The tier the wizard assigned from `hardware`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tier: Option<crate::hardware::Tier>,
}

/// `<state_root>/state/machine.json`
pub fn machine_profile_path(state_root: &Path) -> PathBuf {
    state_root.join("state").join("machine.json")
}

impl MachineProfile {
    /// Read the last recorded profile, or `None` if none was recorded yet.
    pub fn read(state_root: &Path) -> std::io::Result<Option<Self>> {
        match std::fs::read_to_string(machine_profile_path(state_root)) {
            Ok(text) => serde_json::from_str(&text)
                .map(Some)
                .map_err(std::io::Error::other),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// Record this git and copy-on-write probe. Crate-private: the
    /// dispatcher, which holds the writer lock, calls it. The hardware and
    /// tier the wizard recorded are kept, so a daemon restart does not lose
    /// them.
    pub(crate) fn write(&self, state_root: &Path) -> std::io::Result<()> {
        self.write_locked(state_root, true)
    }

    /// Record this probe together with the wizard's hardware and tier,
    /// replacing what was there. The wizard runs outside the dispatcher's
    /// writer lock, so the file has its own lock and both writers read the
    /// file under it before they write.
    pub(crate) fn write_with_hardware(&self, state_root: &Path) -> std::io::Result<()> {
        self.write_locked(state_root, false)
    }

    fn write_locked(&self, state_root: &Path, keep_hardware: bool) -> std::io::Result<()> {
        let path = machine_profile_path(state_root);
        let dir = path.parent().map(Path::to_path_buf).unwrap_or_default();
        std::fs::create_dir_all(&dir)?;
        let lock = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(dir.join(".machine.lock"))?;
        lock.lock()?;
        let mut next = self.clone();
        if keep_hardware && next.hardware.is_none() && next.tier.is_none() {
            if let Ok(Some(old)) = Self::read(state_root) {
                next.hardware = old.hardware;
                next.tier = old.tier;
            }
        }
        crate::atomic::write_json_atomic(&path, &next)
    }

    /// Probe this machine. Read-only apart from a probe file that is removed
    /// at once: a worktrees root that does not exist yet is probed through
    /// its nearest existing parent and is not created.
    pub fn probe(input: &ProbeInput) -> Self {
        let git = Command::new(input.git_program)
            .arg("--version")
            .stdin(Stdio::null())
            .output()
            .ok()
            .filter(|o| o.status.success())
            .and_then(|o| GitVersion::parse(&String::from_utf8_lossy(&o.stdout)));
        let probe_dir = nearest_existing_dir(input.worktrees_root);
        let fs = fs_type_of(&probe_dir);
        let cow = probe_reflink(&probe_dir, input.cp_program);
        let same_fs = input
            .checkout
            .is_none_or(|c| same_filesystem(&probe_dir, c));
        let path_var = std::env::var_os("PATH").unwrap_or_default();
        let coworktree = resolve_program(input.coworktree_program, &path_var);

        let mut choice = choose_backend(git, &cow, same_fs, coworktree.as_deref());
        if input.preference == BackendPreference::Plain {
            choice = BackendChoice {
                backend: Backend::Plain,
                reason: format!("configured: worktrees.backend = \"plain\"; {PLAIN}"),
            };
        }
        MachineProfile {
            git_version: git.map(|v| v.to_string()),
            known_cow_fs: fs.as_ref().is_some_and(FsType::is_known_cow),
            fs_type: fs.map(|f| f.to_string()),
            reflink: cow == CowSupport::Yes,
            reflink_note: match &cow {
                CowSupport::Yes => None,
                CowSupport::No(why) => Some(why.clone()),
            },
            same_filesystem: same_fs,
            coworktree,
            backend: choice.backend,
            reason: choice.reason,
            hardware: None,
            tier: None,
        }
    }
}
