#!/usr/bin/env python3
"""Tests for script/release-files.py: the version-free copies and latest.json a release, and
the edge build, publish (specs 017, 057). Run: python3 script/test_release_files.py"""
import importlib.util
import json
import pathlib
import tempfile
import unittest

HERE = pathlib.Path(__file__).resolve().parent
spec = importlib.util.spec_from_file_location("release_files", HERE / "release-files.py")
release_files = importlib.util.module_from_spec(spec)
spec.loader.exec_module(release_files)

COMMIT = {"sha": "21c82e48b9236d5e4594c9d483445ed605c2e125", "time": 1797505852}
REPOSITORY = "ModernRelay/omnigraph-studio"
DATE = "2026-11-02T10:00:00Z"
FIXTURES = HERE.parent / "crates/studio_update/tests/fixtures"

FILES = [
    "Omnigraph-Studio-0.3.0-arm64.dmg",
    "Omnigraph-Studio-0.3.0-arm64.app.tar.gz",
    "omnigraph-studio-0.3.0-linux-x86_64.tar.gz",
    "omnigraph-studio-0.3.0-linux-aarch64.tar.gz",
    "omnigraph-studio-0.3.0-windows-x86_64-setup.exe",
    "omnigraph-studio-0.3.0-windows-x86_64.zip",
]


class ReleaseFiles(unittest.TestCase):
    def setUp(self):
        self.dir = tempfile.TemporaryDirectory()
        self.dist = pathlib.Path(self.dir.name)
        for name in FILES:
            (self.dist / name).write_bytes(name.encode())

    def tearDown(self):
        self.dir.cleanup()

    def test_each_first_install_file_gets_a_version_free_copy(self):
        release_files.stable_copies(self.dist, "0.3.0")
        for stable, versioned in [
            ("Omnigraph-Studio-arm64.dmg", "Omnigraph-Studio-0.3.0-arm64.dmg"),
            ("omnigraph-studio-linux-x86_64.tar.gz", "omnigraph-studio-0.3.0-linux-x86_64.tar.gz"),
            ("omnigraph-studio-linux-aarch64.tar.gz", "omnigraph-studio-0.3.0-linux-aarch64.tar.gz"),
            ("omnigraph-studio-windows-x86_64-setup.exe",
             "omnigraph-studio-0.3.0-windows-x86_64-setup.exe"),
            ("omnigraph-studio-windows-x86_64.zip", "omnigraph-studio-0.3.0-windows-x86_64.zip"),
        ]:
            self.assertEqual((self.dist / stable).read_bytes(), versioned.encode(), stable)
        self.assertFalse((self.dist / "Omnigraph-Studio-arm64.app.tar.gz").exists(),
                         "the update file is found through latest.json, not by name")

    def edge(self, keyed=True):
        into = self.dist / "edge"
        into.mkdir()
        written = release_files.edge(self.dist, "0.3.0", into, keyed, REPOSITORY, DATE, COMMIT)
        return written, sorted(p.name for p in into.iterdir())

    def test_an_unsigned_edge_build_publishes_no_manifest(self):
        written, names = self.edge()
        self.assertIsNone(written)
        self.assertEqual(names, sorted(stable for stable, _ in release_files.FIRST_INSTALL),
                         "no update archive and no latest.json, so no updater installs it")

    def test_without_edges_key_the_edge_build_publishes_no_manifest(self):
        (self.dist / "Omnigraph-Studio-0.3.0-arm64.app.tar.gz.sig").write_text("c2lnbmF0dXJl")
        written, names = self.edge(keyed=False)
        self.assertIsNone(written)
        self.assertNotIn("latest.json", names)

    def test_a_signed_edge_build_publishes_its_manifest_beside_its_update(self):
        (self.dist / "Omnigraph-Studio-0.3.0-arm64.app.tar.gz.sig").write_text("c2lnbmF0dXJl")
        written, names = self.edge()
        self.assertEqual(names, sorted(
            [stable for stable, _ in release_files.FIRST_INSTALL]
            + ["Omnigraph-Studio-0.3.0-arm64.app.tar.gz",
               "Omnigraph-Studio-0.3.0-arm64.app.tar.gz.sig", "latest.json"]))
        self.assertEqual(written["platforms"]["macos-aarch64"]["url"],
                         "https://github.com/ModernRelay/omnigraph-studio/releases/download/"
                         "edge/Omnigraph-Studio-0.3.0-arm64.app.tar.gz",
                         "the update is the edge release's own file")
        on_disk = json.loads((self.dist / "edge" / "latest.json").read_text())
        self.assertEqual(on_disk, written)
        self.assertEqual(on_disk, json.loads((FIXTURES / "edge.json").read_text()),
                         "Studio's parse test reads this fixture")

    def test_a_missing_first_install_file_stops_the_release(self):
        (self.dist / "omnigraph-studio-0.3.0-windows-x86_64.zip").unlink()
        with self.assertRaises(SystemExit):
            release_files.stable_copies(self.dist, "0.3.0")

    def test_a_missing_windows_installer_stops_the_release(self):
        (self.dist / "omnigraph-studio-0.3.0-windows-x86_64-setup.exe").unlink()
        with self.assertRaises(SystemExit):
            release_files.stable_copies(self.dist, "0.3.0")

    def test_a_signed_update_is_offered_to_macos(self):
        (self.dist / "Omnigraph-Studio-0.3.0-arm64.app.tar.gz.sig").write_text("c2lnbmF0dXJl")
        manifest = release_files.manifest(self.dist, "0.3.0", REPOSITORY, DATE, COMMIT)
        self.assertEqual(manifest["version"], "0.3.0")
        self.assertEqual(manifest["pub_date"], "2026-11-02T10:00:00Z")
        self.assertEqual(manifest["commit"], COMMIT, "the build's commit orders one version's builds")
        self.assertNotIn("notes", manifest, "no Studio reads it")
        self.assertEqual(manifest["platforms"], {
            "macos-aarch64": {
                "url": "https://github.com/ModernRelay/omnigraph-studio/releases/download/"
                       "v0.3.0/Omnigraph-Studio-0.3.0-arm64.app.tar.gz",
                "signature": "c2lnbmF0dXJl",
                "format": "app",
            }
        })

    def test_without_its_signature_the_update_is_not_offered(self):
        manifest = release_files.manifest(self.dist, "0.3.0", REPOSITORY, DATE, COMMIT)
        self.assertEqual(manifest["platforms"], {})
        self.assertEqual(manifest["version"], "0.3.0", "Linux and Windows still learn of it")

    def test_with_the_key_committed_a_missing_signature_stops_the_release(self):
        with self.assertRaises(SystemExit):
            release_files.manifest(self.dist, "0.3.0", REPOSITORY, DATE, COMMIT, keyed=True)
        (self.dist / "Omnigraph-Studio-0.3.0-arm64.app.tar.gz.sig").write_text("c2lnbmF0dXJl")
        manifest = release_files.manifest(self.dist, "0.3.0", REPOSITORY, DATE, COMMIT,
                                          keyed=True)
        self.assertIn("macos-aarch64", manifest["platforms"])

    def test_the_manifest_studio_reads_is_this_scripts(self):
        (self.dist / "Omnigraph-Studio-0.3.0-arm64.app.tar.gz.sig").write_text("c2lnbmF0dXJl")
        manifest = release_files.manifest(self.dist, "0.3.0", REPOSITORY, DATE, COMMIT)
        self.assertEqual(manifest, json.loads((FIXTURES / "latest.json").read_text()),
                         "Studio's parse test reads this fixture")


if __name__ == "__main__":
    unittest.main()
