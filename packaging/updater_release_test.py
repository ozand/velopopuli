import base64
from pathlib import Path
from subprocess import CalledProcessError
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch

from updater_release import manifest


class StableManifestTest(unittest.TestCase):
    def setUp(self):
        directory = TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.out = Path(directory.name)
        verifier = patch("updater_release.subprocess.run")
        self.verify = verifier.start()
        self.addCleanup(verifier.stop)
        self.signature = base64.b64encode(b"untrusted comment: fixture\nRWR\ntrusted comment: timestamp:0\tversion:0.4.1\nXYZ").decode()
        for name in (
            "VeloPopuli_0.4.1_x64_en-US.msi",
            "VeloPopuli_0.4.1_x64-setup.exe",
            "VeloPopuli_0.4.1_amd64.AppImage",
            "VeloPopuli.app.tar.gz",
        ):
            (self.out / name).write_bytes(b"fixture artifact")
            (self.out / (name + ".sig")).write_text(self.signature, encoding="ascii")

    def generate(self, tag="v0.4.1"):
        return manifest(self.out, "ozand/velopopuli", tag, "## What's new\n\n- Fix\n\n## Download\nIgnore", "Zml4dHVyZQ==")

    def test_selects_each_installer_and_both_mac_architectures(self):
        result = self.generate()
        self.assertEqual(result["version"], "0.4.1")
        self.assertEqual(result["notes"], "- Fix")
        platforms = result["platforms"]
        downloads = "https://github.com/ozand/velopopuli/releases/download/v0.4.1/"
        self.assertEqual(set(platforms), {
            "windows-x86_64-msi", "windows-x86_64-nsis", "linux-x86_64-appimage",
            "darwin-x86_64-app", "darwin-aarch64-app",
        })
        self.assertEqual(platforms["windows-x86_64-msi"]["url"], downloads + "VeloPopuli_0.4.1_x64_en-US.msi")
        self.assertEqual(platforms["windows-x86_64-nsis"]["url"], downloads + "VeloPopuli_0.4.1_x64-setup.exe")
        self.assertEqual(platforms["linux-x86_64-appimage"]["url"], downloads + "VeloPopuli_0.4.1_amd64.AppImage")
        self.assertEqual(platforms["darwin-aarch64-app"]["url"], downloads + "VeloPopuli.app.tar.gz")
        self.assertEqual(platforms["darwin-aarch64-app"], platforms["darwin-x86_64-app"])
        self.assertTrue(all(entry["signature"] == self.signature for entry in platforms.values()))
        self.assertEqual(self.verify.call_count, 4)

    def test_rejects_an_incomplete_release(self):
        (self.out / "VeloPopuli_0.4.1_amd64.AppImage").unlink()
        with self.assertRaisesRegex(ValueError, "Missing update artifact"):
            self.generate()

    def test_requires_signature_files(self):
        (self.out / "VeloPopuli.app.tar.gz.sig").unlink()
        with self.assertRaises(FileNotFoundError):
            self.generate()

    def test_rejects_empty_signatures(self):
        (self.out / "VeloPopuli.app.tar.gz.sig").write_text("", encoding="ascii")
        with self.assertRaisesRegex(ValueError, "Invalid updater signature"):
            self.generate()

    def test_rejects_prerelease_tags(self):
        with self.assertRaisesRegex(ValueError, "not a Stable version tag"):
            self.generate("v0.4.1-rc.1")

    def test_signature_verification_failure_blocks_the_release(self):
        self.verify.side_effect = CalledProcessError(1, ["minisign"])
        with self.assertRaises(CalledProcessError):
            self.generate()

    def test_rejects_mismatched_signed_version(self):
        wrong = base64.b64encode(b"untrusted comment: fixture\nRWR\ntrusted comment: timestamp:0\tversion:0.4.0\nXYZ").decode()
        (self.out / "VeloPopuli.app.tar.gz.sig").write_text(wrong, encoding="ascii")
        with self.assertRaisesRegex(ValueError, "not signed for version 0.4.1"):
            self.generate()
