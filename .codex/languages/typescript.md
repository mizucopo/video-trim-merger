# TypeScript guidance

From the repository root, use the Node.js version in `.node-version`.
Run `npm ci` with an existing `package-lock.json`. For a new project without one,
run `npm install` and commit the lockfile.

## Tauri

- Frontend sources live in `src/` and the Rust application shell lives in `src-tauri/`.
- Treat `dist/` and `src-tauri/target/` as generated output.
- Start the desktop app with `npm run tauri -- dev`.
- Run the separate [credential storage check](../../docs/tauri-credentials.md) with `python3 .github/scripts/check-credential-contract.py`.

Run the frontend and Rust checks together, even for Rust-only shell changes.

```bash
npm run check
```

See [language configuration](../../docs/language-configuration.md) for the boundary between the shared baseline and project settings.
