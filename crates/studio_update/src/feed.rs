//! Where each update channel's builds are published (spec 057): one row of data per channel.
//! A channel is only which signed manifest the updater reads; the check, the download, the
//! signature check and the install are the same for every channel.

use semver::Version;
use studio_settings::UpdateChannel;

const RELEASES: &str = "https://github.com/ModernRelay/omnigraph-studio/releases";

/// One channel's row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Feed {
    pub channel: UpdateChannel,
    /// The path under the releases that always serves the channel's newest files: its
    /// manifest, `latest.json`, and its first-install files under their version-free names.
    newest: &'static str,
    /// The release a build's update file is published in; `{version}` is the build's version.
    release: &'static str,
    /// The public half of the key the channel's updates are signed with, as `cargo packager
    /// signer generate` writes it: base64 of a minisign public key. Without it Studio tells of a
    /// newer build and installs nothing from the channel.
    pub public_key: Option<String>,
}

/// The channels: stable's releases each carry their own version's tag, and `latest` names the
/// newest; the `edge` release holds main's newest build, replaced at each (spec 017, "What the
/// releases serve"). Each signs with a key of its own, so the key that signs a build of main
/// can sign no stable release (spec 057, Decisions).
const FEEDS: [(UpdateChannel, &str, &str, &str); 2] = [
    (
        UpdateChannel::Stable,
        "latest/download",
        "v{version}",
        include_str!("../update-key.pub"),
    ),
    (
        UpdateChannel::Edge,
        "download/edge",
        "edge",
        include_str!("../edge-key.pub"),
    ),
];

fn key_from(text: &str) -> Option<String> {
    let key = text.trim();
    (!key.is_empty()).then(|| key.to_owned())
}

impl Feed {
    /// The channel's row, with the key this Studio was built with.
    pub fn of(channel: UpdateChannel) -> Self {
        let (channel, newest, release, key) = FEEDS
            .into_iter()
            .find(|(row, ..)| *row == channel)
            .expect("every channel has a row");
        Self {
            channel,
            newest,
            release,
            public_key: key_from(key),
        }
    }

    /// Where the channel's newest manifest is read.
    pub fn manifest_url(&self) -> String {
        format!("{RELEASES}/{}/latest.json", self.newest)
    }

    fn release_of(&self, version: &Version) -> String {
        self.release.replace("{version}", &version.to_string())
    }

    /// The macOS update file the release workflow uploads for `version` in this channel.
    pub fn update_url(&self, version: &Version) -> String {
        format!(
            "{RELEASES}/download/{}/Omnigraph-Studio-{version}-arm64.app.tar.gz",
            self.release_of(version)
        )
    }

    /// The channel's newest download for a platform, under its version-free name; the releases
    /// page for a platform Studio does not build.
    pub fn download_url(&self, platform: &str) -> String {
        let file = match platform {
            "macos-aarch64" => "Omnigraph-Studio-arm64.dmg",
            "linux-x86_64" => "omnigraph-studio-linux-x86_64.tar.gz",
            "linux-aarch64" => "omnigraph-studio-linux-aarch64.tar.gz",
            "windows-x86_64" => "omnigraph-studio-windows-x86_64-setup.exe",
            _ => return format!("{RELEASES}/latest"),
        };
        format!("{RELEASES}/{}/{file}", self.newest)
    }

    /// The page, with its notes, of the release `version` is published in.
    pub fn release_page(&self, version: &Version) -> String {
        format!("{RELEASES}/tag/{}", self.release_of(version))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BASE: &str = "https://github.com/ModernRelay/omnigraph-studio/releases";

    /// The channel picks the manifest, and nothing else does.
    #[test]
    fn the_channel_picks_the_manifest() {
        assert_eq!(
            Feed::of(UpdateChannel::Stable).manifest_url(),
            format!("{BASE}/latest/download/latest.json"),
            "stable reads the manifest every Studio before channels reads"
        );
        assert_eq!(
            Feed::of(UpdateChannel::Edge).manifest_url(),
            format!("{BASE}/download/edge/latest.json")
        );
    }

    #[test]
    fn each_channels_update_is_its_own_releases_file() {
        let version = Version::new(0, 3, 0);
        assert_eq!(
            Feed::of(UpdateChannel::Stable).update_url(&version),
            format!("{BASE}/download/v0.3.0/Omnigraph-Studio-0.3.0-arm64.app.tar.gz")
        );
        assert_eq!(
            Feed::of(UpdateChannel::Edge).update_url(&version),
            format!("{BASE}/download/edge/Omnigraph-Studio-0.3.0-arm64.app.tar.gz")
        );
        assert_eq!(
            Feed::of(UpdateChannel::Stable).release_page(&version),
            format!("{BASE}/tag/v0.3.0")
        );
        assert_eq!(
            Feed::of(UpdateChannel::Edge).release_page(&version),
            format!("{BASE}/tag/edge")
        );
    }

    #[test]
    fn each_platform_downloads_its_channels_version_free_file() {
        let stable = Feed::of(UpdateChannel::Stable);
        let base = format!("{BASE}/latest/download/");
        assert_eq!(
            stable.download_url("macos-aarch64"),
            format!("{base}Omnigraph-Studio-arm64.dmg")
        );
        assert_eq!(
            stable.download_url("linux-x86_64"),
            format!("{base}omnigraph-studio-linux-x86_64.tar.gz")
        );
        assert_eq!(
            stable.download_url("linux-aarch64"),
            format!("{base}omnigraph-studio-linux-aarch64.tar.gz")
        );
        assert_eq!(
            stable.download_url("windows-x86_64"),
            format!("{base}omnigraph-studio-windows-x86_64-setup.exe")
        );
        assert_eq!(
            stable.download_url("macos-x86_64"),
            format!("{BASE}/latest")
        );
        assert_eq!(
            Feed::of(UpdateChannel::Edge).download_url("linux-x86_64"),
            format!("{BASE}/download/edge/omnigraph-studio-linux-x86_64.tar.gz")
        );
    }

    #[test]
    fn an_empty_key_file_means_no_key() {
        assert_eq!(key_from(""), None);
        assert_eq!(key_from(" \n"), None);
        assert_eq!(key_from("dW50cnVzdGVk\n").as_deref(), Some("dW50cnVzdGVk"));
    }

    /// Stable carries the key Studio has shipped since 0.4.2; edge's own key is committed once
    /// it is made, and until then edge installs nothing (spec 057, Prerequisites).
    #[test]
    fn each_channel_carries_its_own_key() {
        let stable = Feed::of(UpdateChannel::Stable).public_key;
        assert!(stable.is_some());
        let edge = Feed::of(UpdateChannel::Edge).public_key;
        assert_ne!(
            edge, stable,
            "the key that signs main's builds signs no release"
        );
    }
}
