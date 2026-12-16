#!/usr/bin/env bash
# Runs install.sh's non-Arch install path in a distro container, as root:
# installs build tools with the distro's package manager, builds ryzenadj from
# its pinned source, installs the release tarball, then checks the result.
# Containers do not run systemd, so systemctl and systemd-sysusers are stubs.
# Usage: tests/install-distro.sh path/to/ryzen-power-manager-x86_64-linux.tar.gz
set -euo pipefail

root=$(cd "$(dirname "$0")/.." && pwd)
tarball=$(realpath "$1")
# shellcheck source=install.sh
source "$root/install.sh"

sudo() { "$@"; }
# sudo is a function here too, so these stubs do run through it.
# shellcheck disable=SC2032
systemctl() { echo "stub: systemctl $*"; }
# shellcheck disable=SC2032
systemd-sysusers() { echo "stub: systemd-sysusers $*"; }

fail() {
  echo "FAIL: $*" >&2
  exit 1
}

work=$(mktemp -d)
# shellcheck disable=SC2064
trap "rm -rf '$work'" EXIT

[[ -n $(package_manager) ]] || fail "no supported package manager found"
ensure_ryzenadj "$work"
install_tarball "$tarball" "$work"

for bin in ryzenadj tdpd tdpctl tdp-tray; do
  [[ -x /usr/local/bin/$bin ]] || fail "/usr/local/bin/$bin missing"
done
found=$(command -v ryzenadj || true)
# Fedora links /usr/local/sbin to /usr/local/bin, which comes first on PATH.
[[ -n $found && $(realpath "$found") == /usr/local/bin/ryzenadj ]] || fail "ryzenadj resolves to '$found' with PATH=$PATH"
# --help exits before ryzenadj touches the hardware.
help=$(ryzenadj --help 2>&1 || true)
grep -qi usage <<<"$help" || fail "ryzenadj --help printed: $help"
grep -qx 'ExecStart=/usr/local/bin/tdpd' /etc/systemd/system/tdpd.service || fail "unit ExecStart"
grep -qx 'ExecReload=/usr/local/bin/tdpctl reload' /etc/systemd/system/tdpd.service || fail "unit ExecReload"
grep -qx 'ExecStart=/usr/local/bin/tdp-tray' /etc/systemd/user/tdp-tray.service || fail "tray unit ExecStart"
for f in /etc/sysusers.d/ryzen-power-manager.conf /etc/xdg/autostart/tdp-tray.desktop \
  /usr/local/share/icons/hicolor/256x256/apps/ryzen-power-manager.png; do
  [[ -f $f ]] || fail "$f missing"
done
# CI runners have server CPUs, which tdpd refuses unless forced.
sed 's/^force = false/force = true/' "$CONFIG" >"$work/forced.toml"
tdpctl check-config "$work/forced.toml" || fail "installed config is invalid"

# A second install keeps an edited config and leaves the new default beside it.
echo "# edited" >>"$CONFIG"
install_tarball "$tarball" "$work"
grep -qx '# edited' "$CONFIG" || fail "reinstall replaced an edited config"
[[ -f $CONFIG.new ]] || fail "reinstall did not write $CONFIG.new"

# Verify tarball uninstall removes every installed binary, unit and config.
mkdir -p "$work/stub-bin"
cat <<'EOF' >"$work/stub-bin/systemctl"
#!/bin/sh
echo "stub: systemctl $*"
EOF
chmod +x "$work/stub-bin/systemctl"
if ! command -v groupdel >/dev/null; then
  cat <<'EOF' >"$work/stub-bin/groupdel"
#!/bin/sh
echo "stub: groupdel $*"
EOF
  chmod +x "$work/stub-bin/groupdel"
fi
PATH="$work/stub-bin:$PATH" /usr/local/bin/tdpctl uninstall --yes
for p in /usr/local/bin/tdpd /usr/local/bin/tdpctl /usr/local/bin/tdp-tray \
  /etc/systemd/system/tdpd.service /etc/sysusers.d/ryzen-power-manager.conf \
  /etc/xdg/autostart/tdp-tray.desktop /etc/systemd/user/tdp-tray.service \
  /usr/local/share/icons/hicolor/256x256/apps/ryzen-power-manager.png \
  /etc/ryzen-power-manager; do
  [[ ! -e $p ]] || fail "$p still exists after uninstall"
done

echo "PASS"
