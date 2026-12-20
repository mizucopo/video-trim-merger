# Rust guidance

Run commands from the repository root.

## Tauri

For a new app without `src-tauri/Cargo.lock`, run `cargo generate-lockfile --manifest-path src-tauri/Cargo.toml` and commit the lockfile.

Read `.codex/languages/typescript.md` for the Tauri quality gate, including Rust-only shell changes. It runs the Rust checks against `src-tauri/Cargo.toml`.

See [language configuration](../../docs/language-configuration.md) for the boundary between the shared baseline and project settings.
