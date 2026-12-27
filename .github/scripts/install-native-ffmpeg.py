"""Install a pinned, CI-only Windows FFmpeg build from a native before hook."""

import argparse
import hashlib
import os
import re
import shutil
import subprocess  # nosec B404
import sys
import tempfile
from pathlib import Path
from typing import NamedTuple
from zipfile import ZipFile


REVISION = "n8.1.3-1018-g945159fc5b"
VARIANT = "gpl-8.1"
VERSION = f"{REVISION}-20261130"
RELEASE = "https://github.com/FFmpeg-Builds/FFmpeg-Builds/releases/download/autobuild-2026-11-30-12-45"


class Pin(NamedTuple):
    arch: str
    platform: str
    machine: int
    sha256: str


PINS = {
    "x86_64-pc-windows-msvc": Pin(
        "X64", "win64", 0x8664, "69f58130894c67902d03a475cc3faec8ed621118f803b32a954d430035762264",
    ),
    "aarch64-pc-windows-msvc": Pin(
        "ARM64", "winarm64", 0xAA64, "2c33782b84f6f6693a6a850a0905cfe570cc49016514c72c4c20b71ae52bfdd8",
    ),
}


def check_machine(executable, machine):
    # ARM64 runners can run x64 binaries under emulation. Check the PE header first.
    with executable.open("rb") as stream:
        header = stream.read(64)
        if len(header) != 64 or header[:2] != b"MZ":
            raise ValueError(f"Invalid executable: {executable.name}")
        stream.seek(int.from_bytes(header[60:64], "little"))
        if stream.read(6) != b"PE\0\0" + machine.to_bytes(2, "little"):
            raise ValueError(f"Unexpected architecture: {executable.name}")


def fetch(directory, pin):
    name = f"ffmpeg-{REVISION}-{pin.platform}-{VARIANT}"
    archive = directory / "download.zip"
    curl = Path(os.environ["SYSTEMROOT"]) / "System32/curl.exe"
    subprocess.run(  # nosec B603
        [curl, "--disable", "--proto", "=https", "--proto-redir", "=https", "--fail",
         "--location", "--retry", "3", "--silent", "--show-error", "--output", archive,
         f"{RELEASE}/{name}.zip"],
        check=True, timeout=210,
    )
    with archive.open("rb") as stream:
        if hashlib.file_digest(stream, "sha256").hexdigest() != pin.sha256:
            raise ValueError(f"SHA-256 mismatch: {name}.zip")

    # Only copy the two exact members. Never use ZIP paths as local filenames.
    with ZipFile(archive) as zipped:
        for tool in ("ffmpeg.exe", "ffprobe.exe"):
            executable = directory / tool
            with zipped.open(f"{name}/bin/{tool}") as source, executable.open("xb") as output:
                shutil.copyfileobj(source, output)
            check_machine(executable, pin.machine)
    archive.unlink()


def verify(directory, required):
    def run(tool, *args):
        # Execute only the checksum- and architecture-verified pair, before updating PATH.
        return subprocess.run(  # nosec B603
            [directory / f"{tool}.exe", *args], check=True, stdout=subprocess.PIPE,
            encoding="utf-8", timeout=15,
        ).stdout

    for tool in ("ffmpeg", "ffprobe"):
        if run(tool, "-version").split()[:3] != [tool, "version", VERSION]:
            raise ValueError(f"Unexpected {tool} version, expected {VERSION}")
    if required:
        listing = run("ffmpeg", "-hide_banner", "-encoders")
        available = set(re.findall(r"^ +[VAS][A-Z.]{5} +(\S+)", listing, re.MULTILINE))
        missing = sorted(set(required) - available)
        if missing:
            raise ValueError(f"Missing FFmpeg encoders: {', '.join(missing)}")


def main(argv):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--build", required=True, choices=[f"{REVISION}-{VARIANT}"])
    parser.add_argument("--encoders", nargs="+", default=[])
    args = parser.parse_args(argv)
    if any(not re.fullmatch(r"[A-Za-z0-9_]+", name) for name in args.encoders):
        raise ValueError("Expected literal encoder names")
    pin = PINS.get(os.getenv("NATIVE_PR_TARGET"))
    if (os.getenv("GITHUB_ACTIONS") != "true" or os.getenv("RUNNER_OS") != "Windows"
            or not pin or pin.arch != os.getenv("RUNNER_ARCH")):
        raise ValueError("Expected a matching Windows X64 or ARM64 GitHub Actions runner and target")
    temp = Path(os.environ["RUNNER_TEMP"])
    github_path = Path(os.environ["GITHUB_PATH"])
    if not temp.is_absolute() or not github_path.is_absolute():
        raise ValueError("Expected absolute RUNNER_TEMP and GITHUB_PATH")

    directory = Path(tempfile.mkdtemp(prefix="native-ffmpeg-", dir=temp))
    try:
        fetch(directory, pin)
        verify(directory, args.encoders)
        with github_path.open("a", encoding="utf-8") as output:
            print(directory, file=output)
        return directory
    except BaseException:
        shutil.rmtree(directory)
        raise


if __name__ == "__main__":
    # Bash command substitution needs just the native path without a trailing CR.
    sys.stdout.write(str(main(sys.argv[1:])))
