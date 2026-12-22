#!/usr/bin/env bash
# Installs the .deb or .rpm in a distro container the way install.sh does,
# over an old tarball install and an edited config, checks the result, then
# checks that `tdpctl uninstall` removes the package. Run as root. Containers
# run no systemd: the package scripts skip what needs it, and install.sh's own
# systemctl calls and uninstall get stubs.
# Usage: tests/install-package.sh path/to/ryzen-power-manager[-nogui]-x86_64.{deb,rpm}
# Set NO_GUI=1 for a package built without tdp-gui (Rust older than 1.88).
set -euo pipefail

root=$(cd "$(dirname "$0")/.." && pwd)
pkg=$(realpath "$1")
name=ryzen-power-manager
if [[ ${pkg##*/} == *-nogui* ]]; then
  name+=-nogui
  NO_GUI=1
fi
# shellcheck source=install.sh
source "$root/install.sh"

sudo() { "$@"; }
# sudo is a function here too, so this stub does run through it.
# shellcheck disable=SC2032
systemctl() { echo "stub: systemctl $*"; }

fail() {
  echo "FAIL: $*" >&2
  exit 1
}

# What a tarball install from before the packages leaves behind.
mkdir -p /usr/local/bin /etc/systemd/system /etc/ryzen-power-manager
for bin in tdpd tdpctl tdp-tray; do
  printf '#!/bin/sh\nexit 1\n' >"/usr/local/bin/$bin"
  chmod 755 "/usr/local/bin/$bin"
done
printf '[Service]\nExecStart=/usr/local/bin/tdpd\n' >/etc/systemd/system/tdpd.service
{
  cat "$root/packaging/config.toml"
  echo "# edited"
} >"$CONFIG"

# A new install adds the user who ran sudo to the tdp group.
if ! command -v useradd >/dev/null; then
  if command -v zypper >/dev/null; then
    zypper --non-interactive install shadow
  else
    dnf install -y shadow-utils
  fi
fi
for user in alice bob; do
  id "$user" &>/dev/null || useradd "$user"
done
SUDO_UID=$(id -u alice) SUDO_USER=alice
export SUDO_UID SUDO_USER
install_native_package "$pkg"

for p in /usr/local/bin/tdpd /usr/local/bin/tdpctl /etc/systemd/system/tdpd.service; do
  [[ ! -e $p ]] || fail "$p from the tarball install is still there"
done
bins=(/usr/bin/tdpd /usr/bin/tdpctl /usr/bin/tdp-tray)
if [[ -z ${NO_GUI:-} ]]; then
  bins+=(/usr/bin/tdp-gui)
else
  [[ ! -e /usr/bin/tdp-gui ]] || fail "a package without the GUI has tdp-gui"
fi
for bin in "${bins[@]}"; do
  [[ -x $bin ]] || fail "$bin missing"
done
ryzenadj=/usr/libexec/ryzen-power-manager/ryzenadj
for bin in "${bins[@]}" "$ryzenadj"; do
  missing=$(ldd "$bin" | grep 'not found' || true)
  [[ -z $missing ]] || fail "$bin cannot load: $missing"
done
# --help exits before ryzenadj touches the hardware.
help=$("$ryzenadj" --help 2>&1 || true)
grep -qi usage <<<"$help" || fail "bundled ryzenadj --help printed: $help"
getent group tdp >/dev/null || fail "no tdp group"
[[ -e /etc/systemd/user/graphical-session.target.wants/tdp-tray.service ]] || fail "tray not enabled"
grep -qx '# edited' "$CONFIG" || fail "the package replaced an edited config"
# CI runners have server CPUs, which tdpd refuses unless forced.
work=$(mktemp -d)
# shellcheck disable=SC2064
trap "rm -rf '$work'" EXIT
sed 's/^force = false/force = true/' /etc/ryzen-power-manager/config.toml >"$work/forced.toml"
tdpctl check-config "$work/forced.toml" || fail "installed config is invalid"
[[ " $(id -nG alice) " == *" tdp "* ]] || fail "the install did not add alice to the tdp group"

# The fresh-install script with systemd faked: tdpd starts only when check-config passes.
if command -v dpkg >/dev/null; then
  cp "/var/lib/dpkg/info/$name.postinst" "$work/postinst"
  fresh_args=(configure '')
else
  rpm -q --qf '%{POSTIN}' "$name" >"$work/postinst"
  fresh_args=(1)
fi
mkdir -p "$work/fake-bin" /run/systemd/system
printf '#!/bin/sh\necho "$*" >>"%s/systemctl.log"\n' "$work" >"$work/fake-bin/systemctl"
chmod +x "$work/fake-bin/systemctl"
out=$(PATH="$work/fake-bin:$PATH" sh "$work/postinst" "${fresh_args[@]}" 2>&1)
! grep -q 'enable --now tdpd' "$work/systemctl.log" || fail "tdpd started on an unsupported CPU"
grep -q 'sudo tdpctl repair' <<<"$out" || fail "no repair hint when tdpd cannot start: $out"
cp -a "$CONFIG" "$work/config.saved"
cp "$work/forced.toml" "$CONFIG"
PATH="$work/fake-bin:$PATH" sh "$work/postinst" "${fresh_args[@]}" >/dev/null 2>&1
cp -a "$work/config.saved" "$CONFIG"
grep -q 'enable --now tdpd.service' "$work/systemctl.log" || fail "tdpd not started on a supported CPU"
rmdir /run/systemd/system

# A reinstall runs the upgrade path, which adds no one.
SUDO_UID=$(id -u bob) SUDO_USER=bob
if command -v apt-get >/dev/null; then
  DEBIAN_FRONTEND=noninteractive apt-get install -y --reinstall \
    -o Dpkg::Options::=--force-confdef -o Dpkg::Options::=--force-confold "$pkg"
elif command -v dnf >/dev/null; then
  dnf reinstall -y "$pkg"
else
  zypper --non-interactive install --force --allow-unsigned-rpm "$pkg"
fi
[[ " $(id -nG bob) " != *" tdp "* ]] || fail "the reinstall added bob to the tdp group"
unset SUDO_UID SUDO_USER

# Uninstall removes the package through its package manager.
mkdir -p "$work/stub-bin"
printf '#!/bin/sh\necho "stub: systemctl $*"\n' >"$work/stub-bin/systemctl"
chmod +x "$work/stub-bin/systemctl"
if ! command -v groupdel >/dev/null; then
  printf '#!/bin/sh\necho "stub: groupdel $*"\n' >"$work/stub-bin/groupdel"
  chmod +x "$work/stub-bin/groupdel"
fi
PATH="$work/stub-bin:$PATH" /usr/bin/tdpctl uninstall --yes
if command -v dpkg >/dev/null; then
  ! dpkg -s "$name" >/dev/null 2>&1 || fail "dpkg still lists the package"
else
  ! rpm -q "$name" >/dev/null 2>&1 || fail "rpm still lists the package"
fi
for p in /usr/bin/tdpd /usr/bin/tdpctl "$ryzenadj" /etc/ryzen-power-manager /usr/lib/systemd/system/tdpd.service; do
  [[ ! -e $p ]] || fail "$p still exists after uninstall"
done

echo "PASS"
