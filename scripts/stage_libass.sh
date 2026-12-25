#!/usr/bin/env bash
set -euo pipefail

PROFILE="${1:-release}"
DIR="target/${PROFILE}"

if [[ ! -f "${DIR}/libsubrs_capi.so" ]]; then
  echo "error: ${DIR}/libsubrs_capi.so not found; run cargo build -p subrs-capi --${PROFILE} first" >&2
  exit 1
fi

ln -sf libsubrs_capi.so "${DIR}/libass.so.9"
ln -sf libsubrs_capi.so "${DIR}/libass.so"
echo "staged ${DIR}/libass.so.9 -> libsubrs_capi.so"
