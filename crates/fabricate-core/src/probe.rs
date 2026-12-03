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
