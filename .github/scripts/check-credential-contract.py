"""Require and execute the product's credential contract, including ignored tests."""
import json
from pathlib import Path
import shutil
import subprocess  # nosec B404

# Run the fixed Cargo test command on the runner without a shell.
MANIFEST = Path("src-tauri/Cargo.toml")
CONTRACT = MANIFEST.parent / "tests/credential_contract/contract.rs"
TARGET = "credential_store_contract"
STORES = {"keyring", "keyring-core", "secret-service", "security-framework", "tauri-plugin-stronghold"}
REQUIRED = {
    "platform_storage_layout_and_restore",
    "application_and_storage_areas_remain_separate",
    "individual_update_and_explicit_delete",
    "unapproved_legacy_store_is_untouched",
    "concurrent_new_versions_preserve_both_updates",
    "hidden_or_disabled_fields_are_preserved",
    "unavailable_store_preserves_values",
    "windows_oversize_preserves_existing_values",
}


def requires_contract(cargo):
    # Cargo resolves dependency aliases, workspace inheritance and target-specific
    # tables without needing to download dependencies or run a build script.
    result = subprocess.run(  # nosec B603
        [cargo, "metadata", "--format-version", "1", "--no-deps", "--manifest-path", str(MANIFEST)],
        check=True, stdout=subprocess.PIPE, text=True,
    )
    packages = json.loads(result.stdout)["packages"]
    app = next((p for p in packages if Path(p["manifest_path"]).resolve() == MANIFEST.resolve()), None)
    if app is None:
        raise SystemExit(f"Cannot identify Tauri package in {MANIFEST}")
    stores = any(d["kind"] is None and d["name"] in STORES for d in app["dependencies"])
    tests = [t for t in app["targets"] if "test" in t["kind"] and t["name"] == TARGET]
    if not stores and not tests:
        return False
    if len(tests) != 1 or Path(tests[0]["src_path"]).resolve() != CONTRACT.resolve():
        raise SystemExit(f"Register {TARGET} at {CONTRACT} as described in docs/tauri-credentials.md")
    return True


def main():
    executable = shutil.which("cargo")
    if not executable:
        raise SystemExit("Cargo is required to check credential storage")
    # Keep the cargo filename for rustup, whose proxies can be symbolic links.
    cargo = str(Path(executable).absolute())
    if not requires_contract(cargo):
        print("No credential storage dependency or contract target detected.")
        return
    command = [cargo, "test", "--manifest-path", str(MANIFEST), "--test", TARGET]
    listed = subprocess.run([*command, "--", "--list"], check=True, stdout=subprocess.PIPE, text=True)  # nosec B603
    tests = {line.removesuffix(": test") for line in listed.stdout.splitlines() if line.endswith(": test")}
    missing = REQUIRED - tests
    if missing:
        raise SystemExit("Missing credential contract tests: " + ", ".join(sorted(missing)))
    subprocess.run([*command, "--", "--include-ignored"], check=True)  # nosec B603


if __name__ == "__main__":
    main()
