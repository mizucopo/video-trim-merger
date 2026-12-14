#!/usr/bin/env bash
set -euo pipefail

# Use pinned FFmpeg 8.1 builds with the encoders exercised by the media tests.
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
  aarch64-apple-darwin)
    platform=macarm64
    sha256=d898cc819e7c4e9219d6410ddbdaada0838f14bec6ff89e283639915394cb43f
    ;;
  *) echo "Unexpected native PR target: $NATIVE_PR_TARGET" >&2; exit 1 ;;
esac

case "${1:?}" in
  before)
    bash "$(dirname "$0")/native-release-hook.sh" before
    work_root=${RUNNER_TEMP:?}
    if [[ "$platform" == macarm64 ]]; then
      url=https://github.com/jellyfin/jellyfin-ffmpeg/releases/download/v8.1.3-2/jellyfin-ffmpeg_8.1.3-2_portable_macarm64-gpl.tar.xz
    else
      extension=tar.xz
      if [[ "$platform" == win* ]]; then
        work_root=$(cygpath -u "$work_root")
        extension=zip
      fi
      name="ffmpeg-n8.1.3-1018-g945159fc5b-$platform-gpl-8.1"
      url="https://github.com/FFmpeg-Builds/FFmpeg-Builds/releases/download/autobuild-2026-11-30-12-45/$name.$extension"
    fi
    workspace=$(mktemp -d "$work_root/video-trim-ffmpeg.XXXXXX")
    archive="$workspace/${url##*/}"
    bin="$workspace/bin"
    curl --fail --location --retry 3 --output "$archive" "$url"
    if [[ "$platform" == macarm64 ]]; then
      printf '%s  %s\n' "$sha256" "$archive" | shasum -a 256 -c -
      mkdir "$bin"
      tar -xJf "$archive" -C "$bin" ffmpeg ffprobe
    else
      printf '%s  %s\n' "$sha256" "$archive" | sha256sum --check
      if [[ "$platform" == win* ]]; then
        # Windows ships bsdtar with ZIP support. Git Bash need not provide unzip.
        "$(cygpath -u "${SYSTEMROOT:?}")/System32/tar.exe" -xf "$(cygpath -w "$archive")" \
          -C "$(cygpath -w "$workspace")" --strip-components=1 '*/bin/ffmpeg.exe' '*/bin/ffprobe.exe'
      else
        tar -xJf "$archive" -C "$workspace" --strip-components=1 \
          "$name/bin/ffmpeg" "$name/bin/ffprobe"
      fi
    fi
    "$bin/ffprobe" -version
    encoders=$("$bin/ffmpeg" -hide_banner -encoders)
    for encoder in libx264 libx264rgb libx265 aac alac; do
      if ! grep -Eq "[[:space:]]${encoder}[[:space:]]" <<< "$encoders"; then
        echo "FFmpeg encoder missing: $encoder" >&2
        exit 1
      fi
    done
    if [[ "$platform" == win* ]]; then
      cygpath -w "$bin" >> "$GITHUB_PATH"
    else
      printf '%s\n' "$bin" >> "$GITHUB_PATH"
      printf 'VIDEO_TRIM_TEST_FFMPEG_DIR=%s\n' "$bin" >> "$GITHUB_ENV"
    fi
    ;;
  after)
    cargo test --locked --manifest-path src-tauri/Cargo.toml \
      --target "$NATIVE_PR_TARGET" --all-features --lib -- --ignored
    ;;
  *) echo "Unexpected native PR hook phase: $1" >&2; exit 1 ;;
esac
