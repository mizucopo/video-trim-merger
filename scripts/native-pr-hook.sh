#!/usr/bin/env bash
set -euo pipefail

# The retained November monthly build has native Windows binaries and libx264/libx265.
release=autobuild-2026-11-30-12-45
case "${NATIVE_PR_TARGET:?}" in
  x86_64-pc-windows-msvc)
    platform=win64
    sha256=69f58130894c67902d03a475cc3faec8ed621118f803b32a954d430035762264
    ;;
  aarch64-pc-windows-msvc)
    platform=winarm64
    sha256=2c33782b84f6f6693a6a850a0905cfe570cc49016514c72c4c20b71ae52bfdd8
    ;;
  *) echo "Unexpected native PR target: $NATIVE_PR_TARGET" >&2; exit 1 ;;
esac

case "${1:?}" in
  before)
    workspace=$(mktemp -d "$(cygpath -u "$RUNNER_TEMP")/video-trim-ffmpeg.XXXXXX")
    filename="ffmpeg-n8.1.3-1018-g945159fc5b-$platform-gpl-8.1.zip"
    archive="$workspace/$filename"
    curl --fail --location --retry 3 --output "$archive" \
      "https://github.com/FFmpeg-Builds/FFmpeg-Builds/releases/download/$release/$filename"
    printf '%s  %s\n' "$sha256" "$archive" | sha256sum --check
    unzip -q -j "$archive" '*/bin/ffmpeg.exe' '*/bin/ffprobe.exe' -d "$workspace/bin"
    cygpath -w "$workspace/bin" >> "$GITHUB_PATH"
    ;;
  after)
    cargo test --locked --manifest-path src-tauri/Cargo.toml \
      --target "$NATIVE_PR_TARGET" --all-features --lib -- --ignored
    ;;
  *) echo "Unexpected native PR hook phase: $1" >&2; exit 1 ;;
esac
