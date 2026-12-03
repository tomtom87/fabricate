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
