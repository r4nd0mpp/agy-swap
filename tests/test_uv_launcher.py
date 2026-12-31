import hashlib
import os
import re
import subprocess
import sys
import tarfile
import tempfile
import unittest
from pathlib import Path
from unittest import mock

REPO_ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(REPO_ROOT / "python"))

import agyswap_uv  # noqa: E402


def _read_toml_version(path: Path) -> str:
    text = path.read_text(encoding="utf-8")
    match = re.search(r'^version\s*=\s*"([^"]+)"', text, flags=re.MULTILINE)
    if not match:
        raise AssertionError(f"version not found in {path}")
    return match.group(1)


class UvLauncherTests(unittest.TestCase):
    def test_versions_stay_in_sync(self) -> None:
        cargo_ver = _read_toml_version(REPO_ROOT / "Cargo.toml")
        pyproject_ver = _read_toml_version(REPO_ROOT / "pyproject.toml")
        self.assertEqual(cargo_ver, pyproject_ver)
        self.assertEqual(cargo_ver, agyswap_uv.__version__)

    def test_ensure_binary_downloads_verifies_and_caches(self) -> None:
        target = agyswap_uv.detect_target()
        tarball_name = f"agyswap-{target}.tar.gz"
        payload = b"#!/bin/sh\nprintf 'uv-ok %s\\n' \"$*\"\n"

        with tempfile.TemporaryDirectory() as tmp:
            tmp_path = Path(tmp)
            release_dir = tmp_path / "release"
            release_dir.mkdir()
            prefix = tmp_path / "uv-venv"

            bin_src = tmp_path / "agyswap"
            bin_src.write_bytes(payload)
            tarball_path = release_dir / tarball_name
            with tarfile.open(tarball_path, "w:gz") as tar:
                tar.add(bin_src, arcname="agyswap")

            digest = hashlib.sha256(tarball_path.read_bytes()).hexdigest()
            (release_dir / "SHA256SUMS.txt").write_text(
                f"{digest}  {tarball_name}\n", encoding="utf-8"
            )

            with mock.patch.dict(
                os.environ, {"AGY_SWAP_RELEASE_URL": release_dir.as_uri()}
            ):
                installed = agyswap_uv.ensure_binary(prefix=prefix)
                self.assertEqual(installed, prefix / "libexec" / "agyswap" / "agyswap")
                self.assertTrue(os.access(installed, os.X_OK))

                out = subprocess.check_output([str(installed), "hello"], text=True)
                self.assertEqual(out, "uv-ok hello\n")

            # Second call uses cached binary without touching the network/release dir.
            tarball_path.unlink()
            with mock.patch.dict(
                os.environ, {"AGY_SWAP_RELEASE_URL": release_dir.as_uri()}
            ):
                cached = agyswap_uv.ensure_binary(prefix=prefix)
                self.assertEqual(cached, installed)

    def test_checksum_mismatch_rejected(self) -> None:
        target = agyswap_uv.detect_target()
        tarball_name = f"agyswap-{target}.tar.gz"

        with tempfile.TemporaryDirectory() as tmp:
            tmp_path = Path(tmp)
            release_dir = tmp_path / "release"
            release_dir.mkdir()
            prefix = tmp_path / "uv-venv"

            bin_src = tmp_path / "agyswap"
            bin_src.write_bytes(b"#!/bin/sh\necho bad\n")
            tarball_path = release_dir / tarball_name
            with tarfile.open(tarball_path, "w:gz") as tar:
                tar.add(bin_src, arcname="agyswap")

            (release_dir / "SHA256SUMS.txt").write_text(
                f"{'0' * 64}  {tarball_name}\n", encoding="utf-8"
            )

            with mock.patch.dict(
                os.environ, {"AGY_SWAP_RELEASE_URL": release_dir.as_uri()}
            ):
                with self.assertRaisesRegex(RuntimeError, "checksum verification failed"):
                    agyswap_uv.ensure_binary(prefix=prefix)
                self.assertFalse((prefix / "libexec" / "agyswap" / "agyswap").exists())


if __name__ == "__main__":
    unittest.main()
