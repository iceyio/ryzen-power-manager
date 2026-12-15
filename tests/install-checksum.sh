#!/usr/bin/env bash
# Tests install.sh's release checksum check on temp files. Usage: tests/install-checksum.sh
set -euo pipefail

root=$(cd "$(dirname "$0")/.." && pwd)
# shellcheck source=install.sh
source "$root/install.sh"
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

echo good >"$work/asset.tar.gz"
(cd "$work" && sha256sum asset.tar.gz >SHA256SUMS)
echo "0000000000000000000000000000000000000000000000000000000000000000  other.tar.gz" >>"$work/SHA256SUMS"

expect() {
  local name=$1 want=$2 got
  shift 2
  if ("$@") >/dev/null 2>&1; then got=accepted; else got=rejected; fi
  if [[ $got != "$want" ]]; then
    echo "FAIL $name: $got, want $want" >&2
    exit 1
  fi
}

expect match accepted check_sha256 "$work/asset.tar.gz" asset.tar.gz "$work/SHA256SUMS"
echo tampered >"$work/bad.tar.gz"
expect mismatch rejected check_sha256 "$work/bad.tar.gz" asset.tar.gz "$work/SHA256SUMS"
expect unlisted rejected check_sha256 "$work/asset.tar.gz" missing.tar.gz "$work/SHA256SUMS"
expect wrong-line rejected check_sha256 "$work/asset.tar.gz" other.tar.gz "$work/SHA256SUMS"
echo "PASS"
