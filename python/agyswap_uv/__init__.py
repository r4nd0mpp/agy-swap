"""Isolated uv / uvx launcher for the native agyswap Rust binary."""

from __future__ import annotations

import hashlib
import hmac
import io
import os
import platform
import sys
import tarfile
import tempfile
import urllib.error
import urllib.request
from pathlib import Path

__version__ = "0.3.0"

_GITHUB_RELEASES = "https://github.com/r4nd0mpp/agy-swap/releases"


def detect_target() -> str:
    if not sys.platform.startswith("linux"):
        raise RuntimeError(f"agyswap only supports Linux (detected {sys.platform})")
    machine = platform.machine().lower()
    if machine in ("x86_64", "amd64"):
        return "x86_64-unknown-linux-gnu"
    if machine in ("aarch64", "arm64"):
        return "aarch64-unknown-linux-gnu"
    raise RuntimeError(f"unsupported Linux architecture: {machine}")


def binary_path(prefix: Path | None = None) -> Path:
    base = prefix if prefix is not None else Path(sys.prefix)
    return base / "libexec" / "agyswap" / "agyswap"


def _fetch_bytes(url: str, timeout: int = 60) -> bytes:
    req = urllib.request.Request(
        url,
        headers={"User-Agent": f"agyswap/{__version__}"},
    )
    with urllib.request.urlopen(req, timeout=timeout) as resp:
        return resp.read()


def _parse_expected_sha256(sums_text: str, tarball_name: str) -> str:
    for line in sums_text.splitlines():
        parts = line.strip().split()
        if len(parts) >= 2 and parts[1].lstrip("*") == tarball_name:
            return parts[0].lower()
    raise RuntimeError(f"SHA256SUMS.txt is missing an entry for {tarball_name}")


def _release_bases() -> list[str]:
    override = os.environ.get("AGY_SWAP_RELEASE_URL", "").strip()
    if override:
        return [override.rstrip("/")]
    return [
        f"{_GITHUB_RELEASES}/download/v{__version__}",
        f"{_GITHUB_RELEASES}/latest/download",
    ]


def ensure_binary(prefix: Path | None = None) -> Path:
    dest = binary_path(prefix)
    if dest.is_file() and os.access(dest, os.X_OK):
        return dest

    target = detect_target()
    tarball_name = f"agyswap-{target}.tar.gz"

    tarball_bytes: bytes | None = None
    sums_bytes: bytes | None = None
    last_error: Exception | None = None

    for base in _release_bases():
        try:
            tarball_bytes = _fetch_bytes(f"{base}/{tarball_name}", timeout=60)
            sums_bytes = _fetch_bytes(f"{base}/SHA256SUMS.txt", timeout=30)
            break
        except (urllib.error.URLError, OSError) as exc:
            last_error = exc

    if tarball_bytes is None or sums_bytes is None:
        raise RuntimeError(
            f"failed to download {tarball_name} from GitHub Releases: {last_error}"
        )

    expected = _parse_expected_sha256(sums_bytes.decode("utf-8"), tarball_name)
    actual = hashlib.sha256(tarball_bytes).hexdigest().lower()
    if not hmac.compare_digest(actual, expected):
        raise RuntimeError(
            f"SHA-256 checksum verification failed for {tarball_name}"
        )

    extracted: bytes | None = None
    with tarfile.open(fileobj=io.BytesIO(tarball_bytes), mode="r:gz") as archive:
        for member in archive.getmembers():
            if member.isfile() and Path(member.name).name == "agyswap":
                stream = archive.extractfile(member)
                if stream is not None:
                    extracted = stream.read()
                    break

    if extracted is None:
        raise RuntimeError(f"archive {tarball_name} did not contain agyswap binary")

    dest.parent.mkdir(parents=True, exist_ok=True)
    fd, tmp_name = tempfile.mkstemp(prefix=".agyswap.", dir=str(dest.parent))
    tmp_path = Path(tmp_name)
    try:
        with os.fdopen(fd, "wb") as handle:
            handle.write(extracted)
        os.chmod(tmp_path, 0o755)
        os.replace(tmp_path, dest)
    except BaseException:
        tmp_path.unlink(missing_ok=True)
        raise

    return dest


def main() -> None:
    try:
        bin_path = ensure_binary()
    except Exception as exc:
        print(f"agyswap: {exc}", file=sys.stderr)
        raise SystemExit(1) from exc
    os.execv(str(bin_path), [str(bin_path), *sys.argv[1:]])
