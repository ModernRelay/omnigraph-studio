//! The update manifest each channel publishes, `latest.json`, in Tauri's format with the build's
//! commit beside its version (spec 017, "What the releases serve"; spec 057). Only this
//! platform's entry is decoded, so an entry a later release adds for another platform, in a
//! format this Studio does not know, never stops it learning of a newer build.

use std::collections::HashMap;

use anyhow::{Context as _, Result, bail};
use semver::Version;
use serde::Deserialize;

use crate::build::{Build, Commit};
use crate::feed::Feed;

/// The most of a manifest Studio reads; today's is under 1 KiB.
pub const MAX_MANIFEST_BYTES: usize = 64 * 1024;

/// The platform Studio installs updates on in place, and the only one the manifest's
/// `app` entry is read for.
const MAC: &str = "macos-aarch64";

/// A channel's newest build, as this platform sees it.
#[derive(Debug, Clone, PartialEq)]
pub struct Release {
    pub build: Build,
    /// The file this platform installs, when Studio installs updates here.
    pub update: Option<PlatformUpdate>,
}

/// A signed update file for one platform.
#[derive(Debug, Clone, PartialEq)]
pub struct PlatformUpdate {
    pub url: String,
    /// Base64 of the file's minisign `.sig`.
    pub signature: String,
}

#[derive(Deserialize)]
struct Manifest {
    version: String,
    /// The commit the build was made from; absent in a manifest from before channels.
    #[serde(default)]
    commit: Option<Commit>,
    #[serde(default)]
    platforms: HashMap<String, serde_json::Value>,
}

#[derive(Deserialize)]
struct Entry {
    url: String,
    signature: String,
    format: String,
}

/// Reads `feed`'s manifest for `platform` (`macos-aarch64`, `linux-x86_64`, …). Only a macOS
/// bundle (`format: app`) is installed in place today; other platforms learn the build alone.
/// The macOS file must be the one the release workflow uploads for that version in the
/// channel's release: a manifest naming any other file is refused.
pub fn parse(bytes: &[u8], platform: &str, feed: &Feed) -> Result<Release> {
    let manifest: Manifest =
        serde_json::from_slice(bytes).context("the answer is not an update manifest")?;
    let version = Version::parse(&manifest.version).with_context(|| {
        format!(
            "the manifest's version {:?} is not semver",
            manifest.version
        )
    })?;
    let update = match manifest.platforms.get(platform) {
        Some(entry) if platform == MAC => {
            let entry: Entry = serde_json::from_value(entry.clone())
                .with_context(|| format!("the manifest's {platform} entry"))?;
            if entry.format != "app" {
                None
            } else if entry.url != feed.update_url(&version) {
                bail!("the update for {platform} is not this release's file");
            } else {
                Some(PlatformUpdate {
                    url: entry.url,
                    signature: entry.signature,
                })
            }
        }
        _ => None,
    };
    Ok(Release {
        build: Build {
            version,
            commit: manifest.commit,
        },
        update,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use studio_settings::UpdateChannel;

    const MANIFEST: &str = r#"{
      "version": "0.3.0",
      "pub_date": "2026-11-02T10:00:00Z",
      "platforms": {
        "macos-aarch64": {
          "url": "https://github.com/ModernRelay/omnigraph-studio/releases/download/v0.3.0/Omnigraph-Studio-0.3.0-arm64.app.tar.gz",
          "signature": "c2lnbmF0dXJl",
          "format": "app"
        }
      }
    }"#;

    fn stable() -> Feed {
        Feed::of(UpdateChannel::Stable)
    }

    fn edge() -> Feed {
        Feed::of(UpdateChannel::Edge)
    }

    #[test]
    fn a_platform_with_an_entry_gets_its_update() {
        let release = parse(MANIFEST.as_bytes(), "macos-aarch64", &stable()).unwrap();
        assert_eq!(release.build, Build::of(Version::new(0, 3, 0)));
        let update = release.update.expect("an update for macOS");
        assert!(
            update
                .url
                .ends_with("/v0.3.0/Omnigraph-Studio-0.3.0-arm64.app.tar.gz")
        );
        assert_eq!(update.signature, "c2lnbmF0dXJl");
    }

    /// The manifest `script/release-files.py` writes, which its own test compares with.
    #[test]
    fn the_manifest_a_release_publishes_is_read() {
        let written = include_str!("../tests/fixtures/latest.json");
        let release = parse(written.as_bytes(), "macos-aarch64", &stable()).unwrap();
        assert_eq!(release.build.version, Version::new(0, 3, 0));
        assert_eq!(
            release.build.commit,
            Some(Commit {
                sha: "21c82e48b9236d5e4594c9d483445ed605c2e125".into(),
                time: 1797505852
            })
        );
        let update = release.update.expect("macOS is offered the update");
        assert_eq!(
            update.url,
            "https://github.com/ModernRelay/omnigraph-studio/releases/download/v0.3.0/Omnigraph-Studio-0.3.0-arm64.app.tar.gz"
        );
        assert_eq!(update.signature, "c2lnbmF0dXJl");
        assert!(
            parse(written.as_bytes(), "linux-x86_64", &stable())
                .unwrap()
                .update
                .is_none()
        );
    }

    /// The edge job's manifest names its update in the `edge` release, and is read only on the
    /// edge channel: stable refuses a file outside the version's own release.
    #[test]
    fn the_manifest_the_edge_build_publishes_is_read_on_edge() {
        let written = include_str!("../tests/fixtures/edge.json");
        let release = parse(written.as_bytes(), "macos-aarch64", &edge()).unwrap();
        assert_eq!(release.build.version, Version::new(0, 3, 0));
        assert_eq!(release.build.commit.as_ref().unwrap().time, 1797505852);
        assert_eq!(
            release.update.unwrap().url,
            "https://github.com/ModernRelay/omnigraph-studio/releases/download/edge/Omnigraph-Studio-0.3.0-arm64.app.tar.gz"
        );
        let error = parse(written.as_bytes(), "macos-aarch64", &stable()).unwrap_err();
        assert!(error.to_string().contains("not this release's file"));
        let error = parse(
            include_str!("../tests/fixtures/latest.json").as_bytes(),
            "macos-aarch64",
            &edge(),
        )
        .unwrap_err();
        assert!(error.to_string().contains("not this release's file"));
    }

    #[test]
    fn a_platform_without_an_entry_only_learns_the_build() {
        let release = parse(MANIFEST.as_bytes(), "linux-x86_64", &stable()).unwrap();
        assert_eq!(release.build.version, Version::new(0, 3, 0));
        assert!(release.update.is_none());
    }

    /// Only the file the release workflow uploads for that version is installed: not one
    /// served in the clear, from another host, or of another version.
    #[test]
    fn an_update_from_anywhere_but_its_release_is_refused() {
        for elsewhere in [
            MANIFEST.replace("https://github.com", "http://github.com"),
            MANIFEST.replace("https://github.com", "https://example.com"),
            MANIFEST.replace("download/v0.3.0", "download/v0.2.9"),
            MANIFEST.replace(".app.tar.gz", ".app.tar.gz?x=1"),
        ] {
            let error = parse(elsewhere.as_bytes(), "macos-aarch64", &stable()).unwrap_err();
            assert!(
                error.to_string().contains("not this release's file"),
                "{error}"
            );
        }
    }

    /// An entry a later release adds for another platform, in a shape this Studio does not
    /// know, leaves the check working.
    #[test]
    fn another_platforms_entry_of_any_shape_is_not_read() {
        let later = MANIFEST.replace(
            r#""platforms": {"#,
            r#""platforms": {
              "linux-x86_64": {"format": "deb", "url": "not a url"},
              "windows-x86_64": "an installer, one day","#,
        );
        let release = parse(later.as_bytes(), "macos-aarch64", &stable()).unwrap();
        assert!(release.update.is_some());
        let linux = parse(later.as_bytes(), "linux-x86_64", &stable()).unwrap();
        assert_eq!(linux.build.version, Version::new(0, 3, 0));
        assert!(linux.update.is_none());
    }

    #[test]
    fn an_update_of_another_format_is_not_installed_here() {
        let nsis = MANIFEST.replace(r#""format": "app""#, r#""format": "nsis""#);
        assert!(
            parse(nsis.as_bytes(), "macos-aarch64", &stable())
                .unwrap()
                .update
                .is_none()
        );
    }

    #[test]
    fn a_manifest_that_is_not_one_is_refused() {
        assert!(parse(b"<html>Not Found</html>", "macos-aarch64", &stable()).is_err());
        assert!(parse(br#"{"version": "soon"}"#, "macos-aarch64", &stable()).is_err());
    }
}
