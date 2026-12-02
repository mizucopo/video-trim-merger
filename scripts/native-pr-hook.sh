#!/usr/bin/env bash
set -euo pipefail

# Test all native targets with the same retained FFmpeg build and encoders.
release=autobuild-2026-11-30-12-45
case "${NATIVE_PR_TARGET:?}" in
  x86_64-unknown-linux-gnu)
    platform=linux64
    sha256=3bd3f0fbc19de29dc1ab395ca8539cd4f202d6a95be6a7ff7a8e2ddb966f92da
    ;;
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
    work_root=${RUNNER_TEMP:?}
    extension=tar.xz
    if [[ "$platform" == win* ]]; then
      work_root=$(cygpath -u "$work_root")
      extension=zip
    fi
    workspace=$(mktemp -d "$work_root/video-trim-ffmpeg.XXXXXX")
    name="ffmpeg-n8.1.3-1018-g945159fc5b-$platform-gpl-8.1"
    filename="$name.$extension"
    archive="$workspace/$filename"
    curl --fail --location --retry 3 --output "$archive" \
      "https://github.com/FFmpeg-Builds/FFmpeg-Builds/releases/download/$release/$filename"
    printf '%s  %s\n' "$sha256" "$archive" | sha256sum --check
    if [[ "$platform" == win* ]]; then
      unzip -q -j "$archive" '*/bin/ffmpeg.exe' '*/bin/ffprobe.exe' -d "$workspace/bin"
      cygpath -w "$workspace/bin" >> "$GITHUB_PATH"
    else
      tar -xJf "$archive" -C "$workspace" --strip-components=1 \
        "$name/bin/ffmpeg" "$name/bin/ffprobe"
      printf '%s\n' "$workspace/bin" >> "$GITHUB_PATH"
    fi
    ;;
  after)
    cargo test --locked --manifest-path src-tauri/Cargo.toml \
      --target "$NATIVE_PR_TARGET" --all-features --lib -- --ignored
    ;;
  *) echo "Unexpected native PR hook phase: $1" >&2; exit 1 ;;
esac
