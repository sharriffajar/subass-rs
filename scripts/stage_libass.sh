#!/usr/bin/env bash
set -euo pipefail

PROFILE="${1:-release}"
DIR="target/${PROFILE}"

if [[ ! -f "${DIR}/libass_capi.so" ]]; then
  echo "error: ${DIR}/libass_capi.so not found; run cargo build -p ass-capi --${PROFILE} first" >&2
  exit 1
fi

ln -sf libass_capi.so "${DIR}/libass.so.9"
ln -sf libass_capi.so "${DIR}/libass.so"
echo "staged ${DIR}/libass.so.9 -> libass_capi.so"
