"""Stage and verify the signed assets of a numbered stable Tauri release."""

import argparse
import base64
import hashlib
import json
import os
import re
import shutil
import stat
import subprocess  # nosec B404
import sys
import tarfile
import tempfile
from pathlib import Path
from urllib.parse import quote
from zipfile import BadZipFile, ZipFile


REPOSITORY = "mizucopo/video-trim-merger"
ENDPOINT = f"https://github.com/{REPOSITORY}/releases/latest/download/latest.json"
TARGETS = {

    "x86_64-unknown-linux-gnu": ("linux-x86_64", "appimage", "*.AppImage", ".AppImage"),

    "aarch64-apple-darwin": ("darwin-aarch64", "macos", "*.app.tar.gz", ".app.tar.gz"),

}
ZIP_PLATFORMS = [

    "windows-x64",

    "windows-arm64",

    "macos-arm64",

]
STABLE = (
    r"(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)"
    r"(?:\+[0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*)?"
)


def require(condition, message):
    if not condition:
        raise ValueError(message)


def stable_version(version):
    match = re.fullmatch(STABLE, version)
    require(match, "Expected a stable SemVer version")
    return tuple(map(int, match.groups()))


def load(path):
    return json.loads(path.read_text(encoding="utf-8"))


def write_json(path, data):
    path.write_text(json.dumps(data, indent=2) + "\n", encoding="utf-8")


# Use the runner's gh, cargo and minisign binaries with argument lists.
# Release data and file paths are never interpolated into shell commands.
def gh_api(*arguments):
    return json.loads(subprocess.check_output(["gh", "api", *arguments]))  # nosec B603, B607


def public_key(version):
    config = load(Path("src-tauri/tauri.conf.json"))
    updater = config["plugins"]["updater"]
    require(
        config["version"] == version
        and updater.get("endpoints") == []
        and updater.get("requireSignedVersion") is True,
        "The numbered base config must use the planned version and an empty updater endpoint list",
    )
    public = base64.b64decode(updater["pubkey"], validate=True)
    lines = public.splitlines()
    require(len(lines) == 2 and lines[0].startswith(b"untrusted comment: minisign public key"),
            "Expected a Minisign public key in plugins.updater.pubkey")
    packet = base64.b64decode(lines[1], validate=True)
    require(len(packet) == 42 and packet.startswith(b"Ed"), "Expected an Ed25519 updater public key")
    return public


def build_config(version, destination):
    key = base64.b64encode(public_key(version)).decode("ascii")
    write_json(
        destination,
        {
            "version": version,
            "bundle": {"createUpdaterArtifacts": True},
            "plugins": {
                "updater": {
                    "pubkey": key,
                    "endpoints": [ENDPOINT],
                    "requireSignedVersion": True,
                    "allowDowngrades": False,
                    "dangerousInsecureTransportProtocol": False,
                    "dangerousAcceptInvalidCerts": False,
                    "dangerousAcceptInvalidHostnames": False,
                }
            },
        },
    )


def asset_name(prefix, target):
    return prefix + "-" + TARGETS[target][0] + TARGETS[target][3]


def stage_assets(prefix, directory, *, unsigned_appimage=False):
    target = os.environ["RUST_TARGET"]
    _, bundle, pattern, _ = TARGETS[target]
    require(not unsigned_appimage or bundle == "appimage", "Only Linux AppImages can be staged unsigned")
    metadata = subprocess.check_output([  # nosec B603, B607
        "cargo", "metadata", "--manifest-path", "src-tauri/Cargo.toml",
        "--no-deps", "--format-version", "1",
    ])
    bundles = Path(json.loads(metadata)["target_directory"]) / target / "release" / "bundle"
    packages = list((bundles / bundle).glob(pattern))
    require(len(packages) == 1, f"Expected one official updater bundle for {target}")
    package = packages[0]
    directory.mkdir(parents=True, exist_ok=True)
    name = asset_name(prefix, target)
    suffixes = ("",) if unsigned_appimage else ("", ".sig")
    for suffix in suffixes:
        source = package.with_name(package.name + suffix)
        destination = directory / (name + suffix)
        require(source.is_file() and source.stat().st_size > 0, f"Missing updater file: {source.name}")
        shutil.copyfile(source, destination)
    if bundle == "appimage":
        (directory / name).chmod(0o755)
    return directory / name


def verify_signature(package, signature, key, version):
    require(package.is_file() and package.stat().st_size > 0, f"Missing updater package: {package.name}")
    encoded = signature.read_text(encoding="ascii")
    decoded = base64.b64decode(encoded, validate=True)
    with tempfile.TemporaryDirectory() as scratch:
        public = Path(scratch) / "updater.pub"
        signed = Path(scratch) / "updater.minisig"
        public.write_bytes(key)
        signed.write_bytes(decoded)
        subprocess.run(  # nosec B603, B607
            ["minisign", "-Vm", str(package), "-p", str(public), "-x", str(signed), "-q"],
            check=True,
        )
    trusted_comment = decoded.decode("utf-8").splitlines()[2].removeprefix("trusted comment: ")
    versions = [part.removeprefix("version:") for part in trusted_comment.split("\t") if part.startswith("version:")]
    require(versions == [version], f"Updater signature version differs for {package.name}")
    return encoded


def same_mac_bundle(package, zip_path):
    """Compare the signed .app file data and modes across both archive formats."""
    entries = {}
    with tarfile.open(package, "r:gz") as archive:
        for entry in archive:
            mode = entry.mode & 0o777
            if entry.isdir():
                value = ("directory", mode)
            elif entry.issym():
                value = ("symlink", entry.linkname.encode())
            else:
                require(entry.isfile(), f"Unexpected macOS tar entry: {entry.name}")
                with archive.extractfile(entry) as item:
                    value = ("file", mode, hashlib.file_digest(item, "sha256").digest())
            require(entry.name not in entries, f"Duplicate macOS tar entry: {entry.name}")
            entries[entry.name] = value

    zipped = {}
    with ZipFile(zip_path) as archive:
        for entry in archive.infolist():
            name = entry.filename.rstrip("/")
            mode = entry.external_attr >> 16
            if entry.is_dir():
                value = ("directory", mode & 0o777)
            elif stat.S_ISLNK(mode):
                value = ("symlink", archive.read(entry))
            else:
                with archive.open(entry) as item:
                    # ditto stores AppleDouble metadata alongside the app payload.
                    if Path(name).name.startswith("._") and name not in entries:
                        if item.read(4) == b"\x00\x05\x16\x07":
                            continue
                        item.seek(0)
                    value = ("file", mode & 0o777, hashlib.file_digest(item, "sha256").digest())
            require(name not in zipped, f"Duplicate macOS ZIP entry: {name}")
            zipped[name] = value
    return entries == zipped


class ReleaseUpdater:
    def __init__(self, plan, prefix):
        self.version = plan["generated_version"]
        publication = plan["publication"]
        self.tag = publication["release_tag"]
        require(publication["is_prerelease"] is False, "Updater publication requires a stable release")
        stable_version(self.version)
        require(self.tag in (self.version, "v" + self.version), "Updater tag does not match version")
        self.key = public_key(self.version)
        self.zips = [f"{prefix}-{platform}.zip" for platform in ZIP_PLATFORMS]
        self.packages = {TARGETS[target][0]: asset_name(prefix, target) for target in TARGETS}
        self.mac_package = self.packages["darwin-aarch64"]
        self.mac_zip = f"{prefix}-macos-arm64.zip"
        self.download_base = f"https://github.com/{REPOSITORY}/releases/download/{quote(self.tag, safe='')}"

    def manifest(self, directory):
        return {
            "version": self.version,
            "platforms": {
                platform: {
                    "signature": verify_signature(
                        directory / name, directory / (name + ".sig"), self.key, self.version
                    ),
                    "url": self.url(name),
                }
                for platform, name in self.packages.items()
            },
        }

    def url(self, name):
        return f"{self.download_base}/{quote(name, safe='')}"

    def validate_release(self, release, *, draft):
        require(
            type(release.get("id")) is int and release["id"] > 0
            and release["tag_name"] == self.tag and release["draft"] is draft
            # The final PATCH corrects a stale draft flag. Public releases are immutable.
            and type(release["prerelease"]) is bool and (draft or not release["prerelease"]),
            "Unexpected updater release identity or publication state",
        )

    def uploaded_asset(self, release, name):
        matches = [asset for asset in release["assets"] if asset["name"] == name]
        require(len(matches) <= 1, f"Duplicate release asset: {name}")
        if not matches:
            return None
        asset = matches[0]
        require(type(asset.get("id")) is int and asset["id"] > 0, f"Invalid asset ID: {name}")
        if asset.get("state") != "uploaded" or not asset.get("size", 0) > 0:
            return None
        url = asset.get("browser_download_url")
        if url == self.url(name):
            return asset
        # GitHub uses a temporary release name for draft browser URLs.
        release_base = f"https://github.com/{REPOSITORY}/releases"
        draft_ref = re.fullmatch(
            re.escape(f"{release_base}/tag/") + r"(untagged-[0-9a-f]+)",
            str(release.get("html_url", "")),
        )
        require(
            release["draft"] is True
            and draft_ref is not None
            and url == f"{release_base}/download/{draft_ref[1]}/{quote(name, safe='')}",
            f"Unexpected distribution URL: {name}",
        )
        return asset

    def read_release(self, release_id, *, draft):
        release = gh_api(f"/repos/{REPOSITORY}/releases/{release_id}")
        self.validate_release(release, draft=draft)
        require(release["id"] == release_id, "GitHub returned a different release ID")
        return release

    def download(self, release, name, directory):
        asset = self.uploaded_asset(release, name)
        require(asset, f"Missing uploaded updater asset: {name}")
        path = directory / name
        with path.open("wb") as output:
            subprocess.run(  # nosec B603, B607
                ["gh", "api", f"/repos/{REPOSITORY}/releases/assets/{asset['id']}",
                 "-H", "Accept: application/octet-stream"],
                stdout=output,
                check=True,
            )
        require(path.stat().st_size == asset["size"], f"Downloaded asset size differs: {name}")
        return path

    def verify_local(self, directory, mac_zip=None):
        expected = self.manifest(directory)
        mac_zip = mac_zip or directory / self.mac_zip
        require(
            same_mac_bundle(directory / self.mac_package, mac_zip),
            "macOS ZIP and updater archive contain different application bundles",
        )
        return expected

    def verify_uploaded(self, release, directory, *, create_manifest=False):
        for name in self.packages.values():
            self.download(release, name, directory)
            self.download(release, name + ".sig", directory)
        self.download(release, self.mac_zip, directory)
        expected = self.verify_local(directory)
        if create_manifest and not self.uploaded_asset(release, "latest.json"):
            path = directory / "latest.json"
            write_json(path, expected)
            self.upload(release["id"], path)
            release = self.read_release(release["id"], draft=True)
        manifest = self.download(release, "latest.json", directory)
        require(load(manifest) == expected, "Uploaded latest.json differs from verified updater assets")

    def upload(self, release_id, path, *, replace=False):
        release = self.read_release(release_id, draft=True)
        complete = self.uploaded_asset(release, path.name)
        require(not complete or replace, f"Updater asset already uploaded: {path.name}")
        for asset in release["assets"]:
            if asset["name"] == path.name:
                self.delete_draft_asset(release_id, asset)
        url = f"https://uploads.github.com/repos/{REPOSITORY}/releases/{release_id}/assets"
        subprocess.run(  # nosec B603, B607
            ["gh", "api", "--method", "POST", f"{url}?name={quote(path.name, safe='')}",
             "-H", "Content-Type: application/octet-stream", "--input", str(path)],
            stdout=subprocess.DEVNULL,
            check=True,
        )

    def delete_draft_asset(self, release_id, asset):
        require(type(asset.get("id")) is int and asset["id"] > 0, "Invalid draft asset ID")
        self.read_release(release_id, draft=True)
        subprocess.run(  # nosec B603, B607
            ["gh", "api", "--method", "DELETE", f"/repos/{REPOSITORY}/releases/assets/{asset['id']}"],
            check=True,
        )

    def update_draft(self, release, build_dir, directory):
        self.validate_release(release, draft=True)
        pending = {}
        mac_zip_retained = self.uploaded_asset(release, self.mac_zip)
        mac_zip = (
            self.download(release, self.mac_zip, directory)
            if mac_zip_retained else build_dir / self.mac_zip
        )
        for name in self.packages.values():
            pair = (name, name + ".sig")
            retained = [self.uploaded_asset(release, leaf) is not None for leaf in pair]
            keep_pair = all(retained)
            if keep_pair:
                for leaf in pair:
                    self.download(release, leaf, directory)
                # Before the ZIP is uploaded, recover both macOS outputs from the
                # same new build if the retained updater belongs to an earlier build.
                if name == self.mac_package and not mac_zip_retained:
                    verify_signature(directory / name, directory / (name + ".sig"), self.key, self.version)
                    keep_pair = same_mac_bundle(directory / name, mac_zip)
            if not keep_pair:
                for leaf, uploaded in zip(pair, retained, strict=True):
                    shutil.copyfile(build_dir / leaf, directory / leaf)
                    pending[leaf] = uploaded

        # Verify the entire set before changing a draft. Once it has a manifest,
        # all its updater files must already exist and agree with the manifest.
        expected = self.verify_local(directory, mac_zip)
        if self.uploaded_asset(release, "latest.json"):
            require(not pending, "Draft with a manifest is missing matching updater files")
            path = self.download(release, "latest.json", directory)
            require(load(path) == expected, "Draft latest.json differs from verified updater assets")
        for name, replace in pending.items():
            self.upload(release["id"], directory / name, replace=replace)

    def promote(self, release, latest):
        self.validate_release(release, draft=False)
        if latest is not None:
            require(latest["draft"] is False and latest["prerelease"] is False, "Invalid current Latest release")
            current = stable_version(latest["tag_name"].removeprefix("v"))
            if current > stable_version(self.version):
                return False
            if current == stable_version(self.version):
                require(latest["id"] == release["id"], "Current Latest refers to a different release of the same version")
                return True
        updated = gh_api(
            "--method", "PATCH", f"/repos/{REPOSITORY}/releases/{release['id']}",
            "-f", "make_latest=true",
        )
        self.validate_release(updated, draft=False)
        require(updated["id"] == release["id"], "Unexpected promoted release identity")
        return True


def read_release_api(path, *, missing=False):
    command = [sys.executable, "-I", ".github/scripts/release.py", "read-api", "--path", path]
    if missing:
        command.append("--missing")
    return json.loads(subprocess.check_output(command))  # nosec B603


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("action", choices=("config", "stage", "stage-unsigned-appimage", "verify-local", "draft", "verify-draft", "promote"))
    parser.add_argument("input")
    args = parser.parse_args()
    require(
        os.environ["GITHUB_SERVER_URL"] == "https://github.com"
        and os.environ["GITHUB_REPOSITORY"] == REPOSITORY,
        "The updater repository must match the GitHub.com release repository",
    )
    if args.action == "config":
        version = os.environ["VERSION"]
        stable_version(version)
        build_config(version, Path(args.input))
        return
    prefix = os.environ["ZIP_PREFIX"]
    require(re.fullmatch(r"[A-Za-z0-9_.+-]+", prefix), "Invalid updater asset prefix")
    if args.action in ("stage", "stage-unsigned-appimage"):
        package = stage_assets(prefix, Path(args.input), unsigned_appimage=args.action != "stage")
        if output := os.environ.get("GITHUB_OUTPUT"):
            with Path(output).open("a", encoding="utf-8", newline="\n") as stream:
                print(f"package={package}", f"package_name={package.name}", sep="\n", file=stream)
                if args.action == "stage":
                    print(f"signature={package}.sig", f"signature_name={package.name}.sig", sep="\n", file=stream)
        return
    updater = ReleaseUpdater(load(Path(os.environ["RELEASE_PLAN_OUTPUT"])), prefix)
    if args.action == "verify-local":
        updater.verify_local(Path(args.input))
        return
    with tempfile.TemporaryDirectory() as scratch:
        directory = Path(scratch)
        if args.action == "promote":
            require(args.input == updater.tag, "Promotion tag differs from the verified plan")
            release = read_release_api("/releases/tags/" + updater.tag)
            updater.validate_release(release, draft=False)
            for name in updater.zips:
                require(updater.uploaded_asset(release, name), f"Missing published Tauri ZIP: {name}")
            updater.verify_uploaded(release, directory)
            latest = read_release_api("/releases/latest", missing=True)
            promoted = updater.promote(release, latest)
            if promoted:
                observed = read_release_api("/releases/latest")
                updater.validate_release(observed, draft=False)
                require(observed["id"] == release["id"], "Could not confirm the promoted Latest release")
            print(f"promoted={str(promoted).lower()}")
        else:
            release = load(Path(args.input))
            updater.validate_release(release, draft=True)
            if args.action == "draft":
                updater.update_draft(release, Path(os.environ["RUNNER_TEMP"]) / "release-assets", directory)
            else:
                updater.verify_uploaded(release, directory, create_manifest=True)


if __name__ == "__main__":
    try:
        main()
    except (ValueError, KeyError, OSError, tarfile.TarError, BadZipFile, subprocess.SubprocessError) as exc:
        raise SystemExit(f"Tauri updater: {exc}") from None
