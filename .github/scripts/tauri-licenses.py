"""Stage and verify Tauri license files after the project's native build hooks."""
import argparse
import filecmp
import json
import os
from pathlib import Path
import re
import shutil
import subprocess  # nosec B404
import tempfile


FILENAME = r"[A-Za-z0-9_-][A-Za-z0-9_.-]*\.(?:txt|md)"
SOURCE = re.compile(r"(?:\.\.?/)?(?:[A-Za-z0-9_-]+/)*" + FILENAME)


def unique_keys(pairs):
    # JSON's default last-key-wins behavior can silently drop a license.
    result = {}
    for key, value in pairs:
        if key in result:
            raise ValueError(f"Duplicate Tauri configuration key: {key!r}")
        result[key] = value
    return result


def license_files():
    root = Path.cwd().resolve()
    tauri = root / "src-tauri"
    config = json.loads((tauri / "tauri.conf.json").read_text(encoding="utf-8"), object_pairs_hook=unique_keys)
    bundle = config.get("bundle", {})
    resources = bundle.get("resources")
    if resources is None:
        resources = {}
    if isinstance(resources, list):
        # Plain array entries retain their src-tauri-relative destination.
        entries = ((path, path) for path in resources)
    else:
        entries = ((dest, src) for src, dest in resources.items())
    mac_files = (bundle.get("macOS") or {}).get("files") or {}
    files = {}
    seen = set()
    # macOS.files maps destinations to sources, the reverse of bundle.resources.
    for folder, mappings in (("licenses", entries), ("Resources/licenses", mac_files.items())):
        for dest, src in mappings:
            target = dest.removeprefix("./")
            if not target.startswith(folder + "/"):
                if target == folder or target.startswith(folder + "\\"):
                    raise ValueError(f"Expected an explicit license destination: {dest!r}")
                continue
            name = target[len(folder) + 1:]
            if not re.fullmatch(FILENAME, name) or not isinstance(src, str) or not SOURCE.fullmatch(src):
                raise ValueError(f"Invalid license mapping: {src!r} -> {dest!r}")
            if name.casefold() in seen:
                raise ValueError(f"Duplicate distribution filename: {name}")
            seen.add(name.casefold())
            # Tauri resolves ../ from src-tauri. Never follow links into other files.
            path = root / src[3:] if src.startswith("../") else tauri / src
            if not path.is_file() or path.resolve() != path:
                raise ValueError(f"Missing or unsafe license source: {src}")
            files[name] = path
    return files


def stage(files, directory):
    directory.mkdir(exist_ok=True)
    existing = {item.name.casefold() for item in directory.iterdir()}
    for name, source in files.items():
        if name.casefold() in existing:
            raise ValueError(f"Distribution filename collision: {name}")
        target = directory / name
        shutil.copyfile(source, target)
        target.chmod(0o644)


def verify(files, directory):
    for name, source in files.items():
        target = directory / name
        if not target.is_file() or target.is_symlink() or not filecmp.cmp(source, target, shallow=False):
            raise ValueError(f"Missing or different bundled license: {name}")


def verify_appimage(files, package):
    if not files:
        return
    with tempfile.TemporaryDirectory(dir=os.environ.get("RUNNER_TEMP")) as scratch:
        # Use the same staged AppImage that is launched in the following smoke step.
        subprocess.run(  # nosec B603
            [str(package.resolve(strict=True)), "--appimage-extract", "usr/lib/*/licenses/*"],
            cwd=scratch, check=True,
        )
        directories = list(Path(scratch).glob("squashfs-root/usr/lib/*/licenses"))
        if len(directories) != 1:
            raise ValueError("Expected one Linux AppImage license directory")
        verify(files, directories[0])


if __name__ == "__main__":
    actions = {"stage": stage, "verify": verify, "appimage": verify_appimage}
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("action", choices=actions)
    parser.add_argument("path", type=Path)
    args = parser.parse_args()
    try:
        if args.path.is_symlink():
            raise ValueError(f"Unexpected symlink: {args.path}")
        actions[args.action](license_files(), args.path)
    except (ValueError, OSError, subprocess.CalledProcessError) as error:
        raise SystemExit(f"Tauri licenses: {error}") from error
