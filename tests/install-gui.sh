#!/usr/bin/env bash
# Tests install.sh's polkit policy rewrite on temp files. Usage: tests/install-gui.sh
set -euo pipefail

root=$(cd "$(dirname "$0")/.." && pwd)
# shellcheck source=install.sh
source "$root/install.sh"
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
sudo() { "$@"; }

fail() {
  echo "FAIL $*" >&2
  exit 1
}

policy=$root/packaging/io.github.isaiah76.ryzen-power-manager.policy
install_policy "$policy" "$work/out.policy" /usr/local/bin/tdpctl >/dev/null
[[ $(grep -c '>/usr/local/bin/tdpctl<' "$work/out.policy") -eq 1 ]] || fail "exec.path not rewritten"
grep -q '/usr/bin/tdpctl' "$work/out.policy" && fail "old path left"
grep -q '<action id="io.github.isaiah76.ryzen-power-manager.apply-config">' "$work/out.policy" ||
  fail "action id changed"
echo "PASS"
