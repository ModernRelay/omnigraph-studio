#!/usr/bin/env python3
"""Add a release's version-free copies and its update manifest to its files (specs 017, 057).

    script/release-files.py dist 0.3.0 crates/studio_update/update-key.pub

`releases/latest/download/<name>` then always serves the newest first-install file, and
`latest.json` tells Studio's updater on the stable channel the newest build (its version and the
commit it was made from) and, for macOS, the signed update
(`Omnigraph-Studio-<version>-arm64.app.tar.gz` with its `.sig`, which `cargo packager signer
sign` writes as base64). While the committed update key is empty no platform is offered an
update to install, and Studio offers the download instead; once it holds the key, a release
without the `.sig` stops here, since every Studio would otherwise stop updating without a
word. GITHUB_REPOSITORY names the repository; the commit is the checkout's HEAD.

    script/release-files.py --edge built 0.4.0 dist crates/studio_update/edge-key.pub

writes the `edge` release's files into `dist`: the version-free first-install files and, when
edge's key is committed and the macOS update in `built` is signed with it, that update, its
`.sig` and a `latest.json` naming them in the `edge` release, which Studio's updater on the edge
channel reads. An edge build that is not signed gets no latest.json, so no updater is offered
it: an unsigned app never reaches anyone through the updater.
"""
import datetime
import json
import os
import pathlib
import shutil
import subprocess
import sys

# Version-free name, then the release's own; `{v}` is the version.
FIRST_INSTALL = [
    ("Omnigraph-Studio-arm64.dmg", "Omnigraph-Studio-{v}-arm64.dmg"),
    ("omnigraph-studio-linux-x86_64.tar.gz", "omnigraph-studio-{v}-linux-x86_64.tar.gz"),
    ("omnigraph-studio-linux-aarch64.tar.gz", "omnigraph-studio-{v}-linux-aarch64.tar.gz"),
    ("omnigraph-studio-windows-x86_64-setup.exe", "omnigraph-studio-{v}-windows-x86_64-setup.exe"),
    ("omnigraph-studio-windows-x86_64.zip", "omnigraph-studio-{v}-windows-x86_64.zip"),
]

# The updater's platform key, its update file, and the crate's format for it.
UPDATES = [
    ("macos-aarch64", "Omnigraph-Studio-{v}-arm64.app.tar.gz", "app"),
]

# The release each channel's update files are published in, as Studio's `Feed` rows name it
# (`crates/studio_update/src/feed.rs`); `{v}` is the version.
RELEASE = {
    "stable": "v{v}",
    "edge": "edge",
}


def stable_copies(dist, version, into=None):
    """Copy each first-install file to its version-free name, in `into` (default `dist`)."""
    into = into or dist
    for stable, versioned in FIRST_INSTALL:
        source = dist / versioned.format(v=version)
        if not source.is_file():
            sys.exit(f"release-files: {source.name} is missing; every release carries it")
        shutil.copyfile(source, into / stable)


def unsigned(dist, version):
    """The update files in `dist` without their signature beside them."""
    missing = []
    for _, name, _ in UPDATES:
        update = dist / name.format(v=version)
        if not (update.is_file() and update.with_name(update.name + ".sig").is_file()):
            missing.append(update.name)
    return missing


def manifest(dist, version, repository, date, commit, keyed=False, channel="stable"):
    """The manifest for the files in `dist`, for `channel`'s release; `keyed` when the update key
    is committed, which makes every update's signature required. `commit` is the build's
    `{"sha", "time"}`, the commit's committer time, which orders the builds of one version."""
    releases = f"https://github.com/{repository}/releases"
    release = RELEASE[channel].format(v=version)
    platforms = {}
    for key, name, kind in UPDATES:
        update = dist / name.format(v=version)
        signature = update.with_name(update.name + ".sig")
        if update.is_file() and signature.is_file():
            platforms[key] = {
                "url": f"{releases}/download/{release}/{update.name}",
                "signature": signature.read_text().strip(),
                "format": kind,
            }
        elif keyed:
            sys.exit(f"release-files: the update key is committed, but {signature.name} or its "
                     "update is missing; every Studio would refuse or miss this release")
    return {
        "version": version,
        "commit": commit,
        "pub_date": date,
        "platforms": platforms,
    }


def edge(built, version, into, keyed, repository, date, commit):
    """The edge release's files, in `into`; its manifest, or None when the build is not signed
    with edge's key."""
    stable_copies(built, version, into)
    missing = unsigned(built, version)
    if not keyed or missing:
        why = "edge's update key is not committed" if not keyed else \
            f"{', '.join(missing)} has no signature"
        print(f"edge: {why}; no latest.json, so no updater is offered this build")
        return None
    for _, name, _ in UPDATES:
        update = built / name.format(v=version)
        shutil.copyfile(update, into / update.name)
        shutil.copyfile(update.with_name(update.name + ".sig"), into / (update.name + ".sig"))
    written = manifest(built, version, repository, date, commit, keyed=True, channel="edge")
    (into / "latest.json").write_text(json.dumps(written, indent=2) + "\n")
    return written


def head_commit():
    """The checkout's HEAD: its hash and its committer time."""
    sha, time = subprocess.run(["git", "log", "-1", "--format=%H %ct"], check=True,
                               capture_output=True, text=True).stdout.split()
    return {"sha": sha, "time": int(time)}


def main():
    repository = os.environ.get("GITHUB_REPOSITORY", "ModernRelay/omnigraph-studio")
    date = datetime.datetime.now(datetime.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")
    if len(sys.argv) == 6 and sys.argv[1] == "--edge":
        built, version, into = pathlib.Path(sys.argv[2]), sys.argv[3], pathlib.Path(sys.argv[4])
        keyed = bool(pathlib.Path(sys.argv[5]).read_text().strip())
        into.mkdir(parents=True, exist_ok=True)
        written = edge(built, version, into, keyed, repository, date, head_commit())
        print(f"edge: {len(FIRST_INSTALL)} version-free files of {version}"
              + (", and latest.json with the signed update for macOS" if written else ""))
        return
    if len(sys.argv) != 4:
        sys.exit("usage: script/release-files.py <dist> <version> <update-key.pub>\n"
                 "       script/release-files.py --edge <built> <version> <dist> <edge-key.pub>")
    dist, version = pathlib.Path(sys.argv[1]), sys.argv[2]
    keyed = bool(pathlib.Path(sys.argv[3]).read_text().strip())
    stable_copies(dist, version)
    written = manifest(dist, version, repository, date, head_commit(), keyed)
    (dist / "latest.json").write_text(json.dumps(written, indent=2) + "\n")
    offered = ", ".join(written["platforms"]) or "no platform"
    print(f"latest.json: {version}, an update to install for {offered}")


if __name__ == "__main__":
    main()
