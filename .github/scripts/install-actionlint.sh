#!/usr/bin/env bash
set -euo pipefail

# Upstream PRs #654 and #745 supply concurrency.queue and cache-mode support.
# Use the pinned revisions until an official release includes both.
revision=644076a59742c2d1540ebd4686eab3c308f0e562
cache_mode_revision=5dc52e8daa4ef51bfd76a648128474bd41d65df0
output_dir="${1:-}"
if [[ -z "$output_dir" ]]; then
  output_dir="$(git rev-parse --show-toplevel)/.tools/bin"
fi

build_dir="$(mktemp -d)"
trap 'rm -rf "$build_dir"' EXIT
git init --quiet "$build_dir/source"
git -C "$build_dir/source" fetch --quiet --depth=2 \
  https://github.com/rhysd/actionlint.git "$revision" "$cache_mode_revision"
git -C "$build_dir/source" checkout --quiet --detach "$revision"
test "$(git -C "$build_dir/source" rev-parse HEAD)" = "$revision"
git -C "$build_dir/source" show --format= "$cache_mode_revision" -- ast.go parse.go \
  | git -C "$build_dir/source" apply

(
  cd "$build_dir/source"
  GOTOOLCHAIN=local GOWORK=off go build -mod=readonly -trimpath \
    -ldflags "-X github.com/rhysd/actionlint.version=pr654-$revision-pr745-$cache_mode_revision" \
    -o "$build_dir/actionlint" ./cmd/actionlint
)

mkdir -p "$output_dir"
mv "$build_dir/actionlint" "$output_dir/actionlint"
"$output_dir/actionlint" -version
