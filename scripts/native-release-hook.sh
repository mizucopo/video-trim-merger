#!/usr/bin/env bash
set -euo pipefail

if [[ ${1:?} == before && ${RUNNER_OS:-} == Linux ]]; then
  sudo apt-get install -y --no-install-recommends libasound2-dev
fi

if [[ ${1:?} == before && ${ARTIFACT_PLATFORM:-} == linux-x86_64 ]]; then
  sudo apt-get install -y --no-install-recommends gstreamer1.0-plugins-good gstreamer1.0-libav
fi
