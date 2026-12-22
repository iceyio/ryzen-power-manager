#!/usr/bin/env bash
# Tests install.sh's polkit policy rewrite on temp files, and that a local GUI
# tarball is installed without a download. Usage: tests/install-gui.sh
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

policy=$root/packaging/io.github.iceyio.ryzen-power-manager.policy
install_policy "$policy" "$work/out.policy" /usr/local/bin/tdpctl >/dev/null
actions=$(grep -c '<action id=' "$policy")
[[ $(grep -c '>/usr/local/bin/tdpctl<' "$work/out.policy") -eq $actions ]] || fail "exec.path not rewritten"
# Without argv1 an action would cover every tdpctl command.
[[ $(grep -c 'exec.argv1' "$policy") -eq $actions ]] || fail "an action has no exec.argv1"
for cmd in repair uninstall; do
  grep -q '<allow_active>auth_admin</allow_active>' < <(grep -A8 "ryzen-power-manager.$cmd\"" "$policy") ||
    fail "$cmd must always ask for the password"
done
grep -q '/usr/bin/tdpctl' "$work/out.policy" && fail "old path left"
grep -q '<action id="io.github.iceyio.ryzen-power-manager.apply-config">' "$work/out.policy" ||
  fail "action id changed"
# A local GUI tarball (from packaging/make-gui-tarball.sh) is used as is.
download_release() { fail "downloaded although a local GUI tarball was given"; }
calls=$work/calls
sudo() { echo "$*" >>"$calls"; }
gui=$work/src/ryzen-power-manager-gui-x86_64-linux
mkdir -p "$gui/bin" "$work/extract"
install -m755 /dev/null "$gui/bin/tdp-gui"
cp "$root/packaging/tdp-gui.desktop" "$policy" "$gui/"
tar -C "$work/src" -czf "$work/gui.tar.gz" ryzen-power-manager-gui-x86_64-linux
install_gui "$work/extract" "$work/gui.tar.gz" >/dev/null
grep -q "install -Dm755 $work/extract/ryzen-power-manager-gui-x86_64-linux/bin/tdp-gui -t /usr/local/bin/" "$calls" ||
  fail "tdp-gui not installed from the local tarball: $(cat "$calls")"
echo "PASS"
