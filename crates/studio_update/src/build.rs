//! Which build of Studio this is, and how two builds are ordered (spec 057).

use std::cmp::Ordering;

use semver::Version;
use serde::Deserialize;

/// One build of Studio: its version and, when it was built from a Git checkout, the commit.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Build {
    pub version: Version,
    pub commit: Option<Commit>,
}

/// The commit a build was made from.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Deserialize)]
pub struct Commit {
    /// The full hash.
    pub sha: String,
    /// The commit's committer time, in seconds since 1970: the order of main's commits, which
    /// GitHub writes as each pull request is merged.
    pub time: u64,
}

impl Build {
    /// The running build: the workspace's version and the commit `build.rs` found.
    pub fn this() -> Self {
        let commit = option_env!("STUDIO_COMMIT")
            .zip(option_env!("STUDIO_COMMIT_TIME").and_then(|time| time.parse().ok()))
            .map(|(sha, time)| Commit {
                sha: sha.to_owned(),
                time,
            });
        Self {
            version: Version::parse(env!("CARGO_PKG_VERSION"))
                .expect("the workspace version is semver"),
            commit,
        }
    }

    /// A build known by its version alone.
    pub fn of(version: Version) -> Self {
        Self {
            version,
            commit: None,
        }
    }

    /// Whether this build is newer than `other`: a greater version by semver precedence (build
    /// metadata counts for nothing), or, of one version, a later commit. Of one version, a build
    /// whose commit is not known is newer than none and none is newer than it, so an update is
    /// never a guess, and never older than the build it replaces.
    pub fn is_newer_than(&self, other: &Build) -> bool {
        match self.version.cmp_precedence(&other.version) {
            Ordering::Greater => true,
            Ordering::Less => false,
            Ordering::Equal => match (&self.commit, &other.commit) {
                (Some(this), Some(other)) => this.time > other.time,
                _ => false,
            },
        }
    }

    /// The first seven characters of the commit's hash, as Git shortens it.
    pub fn short_commit(&self) -> Option<&str> {
        self.commit
            .as_ref()
            .map(|commit| commit.sha.get(..7).unwrap_or(&commit.sha))
    }

    /// The build's name where `other` is named too: its version, and its short commit beside it
    /// when the version alone does not tell the two apart (`0.5.0 (1a2b3c4)`).
    pub fn name_beside(&self, other: &Build) -> String {
        match self.short_commit() {
            Some(commit) if self.version.cmp_precedence(&other.version).is_eq() => {
                format!("{} ({commit})", self.version)
            }
            _ => self.version.to_string(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn build(version: &str, time: Option<u64>) -> Build {
        Build {
            version: Version::parse(version).unwrap(),
            commit: time.map(|time| Commit {
                sha: format!("{time:0>40}"),
                time,
            }),
        }
    }

    #[test]
    fn a_greater_version_is_newer_whatever_its_commit() {
        let running = build("0.2.1", Some(200));
        assert!(build("0.3.0", Some(100)).is_newer_than(&running));
        assert!(build("0.2.2", None).is_newer_than(&running));
        assert!(!build("0.2.0", Some(300)).is_newer_than(&running));
        assert!(!build("0.2.2-beta.1", Some(300)).is_newer_than(&build("0.2.2", Some(1))));
        assert!(
            !build("0.2.1+rebuilt", Some(200)).is_newer_than(&running),
            "build metadata is not a newer version"
        );
    }

    /// Edge's version may stay put for many builds: of one version, the later commit is newer.
    #[test]
    fn of_one_version_the_later_commit_is_newer() {
        let running = build("0.5.0", Some(200));
        assert!(build("0.5.0", Some(201)).is_newer_than(&running));
        assert!(!build("0.5.0", Some(200)).is_newer_than(&running));
        assert!(!build("0.5.0", Some(199)).is_newer_than(&running));
    }

    /// A build whose commit is unknown (a manifest from before channels, or a build from a
    /// source without Git) is neither newer nor older than another of its version.
    #[test]
    fn an_unknown_commit_orders_nothing_within_its_version() {
        assert!(!build("0.5.0", None).is_newer_than(&build("0.5.0", Some(200))));
        assert!(!build("0.5.0", Some(200)).is_newer_than(&build("0.5.0", None)));
    }

    #[test]
    fn a_build_is_named_by_its_commit_only_beside_one_of_its_version() {
        let edge = build("0.5.0", Some(1797505852));
        assert_eq!(
            edge.name_beside(&build("0.5.0", Some(1))),
            "0.5.0 (0000000)"
        );
        assert_eq!(edge.name_beside(&build("0.4.17", Some(1))), "0.5.0");
        assert_eq!(build("0.5.0", None).name_beside(&edge), "0.5.0");
    }

    #[test]
    fn this_build_is_the_workspaces_version() {
        let this = Build::this();
        assert_eq!(this.version.to_string(), env!("CARGO_PKG_VERSION"));
        if let Some(commit) = &this.commit {
            assert_eq!(commit.sha.len(), 40);
            assert_eq!(this.short_commit().map(str::len), Some(7));
        }
    }
}
