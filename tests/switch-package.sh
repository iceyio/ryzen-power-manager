#!/usr/bin/env bash
# Installs the .deb or .rpm with tdp-gui, switches to the one without it and
# back, the way install.sh does, in a distro container as root. Each switch
# must replace the other package, keep an edited config and leave tdpd enabled.
# Usage: tests/switch-package.sh FULL.{deb,rpm} NOGUI.{deb,rpm}
set -euo pipefail

root=$(cd "$(dirname "$0")/.." && pwd)
full=$(realpath "$1")
nogui=$(realpath "$2")
# shellcheck source=install.sh
source "$root/install.sh"

sudo() { "$@"; }

fail() {
  echo "FAIL: $*" >&2
  exit 1
}

has_package() {
  if command -v dpkg >/dev/null; then
    [[ $(dpkg-query -W -f '${db:Status-Status}' "$1" 2>/dev/null) == installed ]]
  else
    rpm -q "$1" >/dev/null 2>&1
  fi
}

install_native_package "$full"
# CI runners have server CPUs, which tdpd refuses unless forced.
sed -i 's/^force = false/force = true/' "$CONFIG"
echo '# edited' >>"$CONFIG"

# From here the package scripts see a running systemd whose systemctl only
# records whether tdpd is enabled. It replaces the real file because rpm gives
# scripts its own PATH.
enabled=/run/tdpd-enabled
cat >/usr/bin/systemctl <<STUB
#!/bin/sh
case "\$*" in
"enable --now tdpd.service") touch $enabled ;;
"disable tdpd.service" | "stop tdpd.service") rm -f $enabled ;;
"is-enabled --quiet tdpd.service") [ -e $enabled ] ;;
esac
STUB
chmod 755 /usr/bin/systemctl
mkdir -p /run/systemd/system
touch "$enabled"

check() {
  local want=$1 other=$2
  has_package "$want" || fail "$want is not installed"
  ! has_package "$other" || fail "$other is still installed beside $want"
  grep -qx '# edited' "$CONFIG" || fail "switching to $want lost the edited config"
  [[ -e $enabled ]] || fail "switching to $want left tdpd off"
  tdpctl check-config || fail "check-config fails after switching to $want"
}

install_native_package "$nogui"
check ryzen-power-manager-nogui ryzen-power-manager
[[ ! -e /usr/bin/tdp-gui ]] || fail "tdp-gui is still there"

install_native_package "$full"
check ryzen-power-manager ryzen-power-manager-nogui

echo "PASS"
