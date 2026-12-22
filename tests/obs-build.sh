#!/usr/bin/env bash
# Builds the Open Build Service recipes as OBS would, in a distro container
# run as root: installs the build dependencies, builds from the files
# make-obs-sources.sh wrote, then runs tests/install-package.sh on the result
# (Arch: installs it and runs tdpctl). Usage: tests/obs-build.sh SOURCES-DIR
set -euo pipefail

root=$(cd "$(dirname "$0")/.." && pwd)
src=$(realpath "$1")
work=$(mktemp -d)
. /etc/os-release

case $ID in
fedora | opensuse-*)
  if command -v dnf >/dev/null; then
    dnf install -y rpm-build 'dnf-command(builddep)'
    dnf builddep -y "$src/ryzen-power-manager.spec"
  else
    zypper --non-interactive install rpm-build
    mapfile -t deps < <(rpmspec -q --buildrequires "$src/ryzen-power-manager.spec")
    zypper --non-interactive install "${deps[@]}"
  fi
  rpmbuild -bb --define "_sourcedir $src" --define "_topdir $work" "$src/ryzen-power-manager.spec"
  full=$(find "$work/RPMS" -name 'ryzen-power-manager-[0-9]*.rpm')
  nogui=$(find "$work/RPMS" -name 'ryzen-power-manager-nogui-*.rpm')
  "$root/tests/install-package.sh" "$full"
  "$root/tests/install-package.sh" "$nogui"
  "$root/tests/switch-package.sh" "$full" "$nogui"
  ;;
debian | ubuntu)
  export DEBIAN_FRONTEND=noninteractive
  apt-get update
  read -ra bdeps < <(sed -n 's/^Build-Depends: //p' "$src/debian.control" | sed 's/ *([^)]*)//g; s/,/ /g')
  apt-get install -y --no-install-recommends build-essential dpkg-dev fakeroot xz-utils ca-certificates "${bdeps[@]}"
  # What OBS's debtransform does: the debian.* files become debian/.
  tar -C "$work" -xJf "$src"/ryzen-power-manager-*.tar.xz
  dir=$(echo "$work"/ryzen-power-manager-*)
  mkdir "$dir/debian"
  for f in "$src"/debian.*; do
    cp "$f" "$dir/debian/${f##*/debian.}"
  done
  chmod +x "$dir/debian/rules"
  (cd "$dir" && dpkg-buildpackage -b -us -uc)
  gui=
  grep -q usr/bin/tdp-gui < <(dpkg-deb -c "$work"/ryzen-power-manager_*.deb) || gui=1
  NO_GUI=$gui "$root/tests/install-package.sh" "$work"/ryzen-power-manager_*.deb
  "$root/tests/install-package.sh" "$work"/ryzen-power-manager-nogui_*.deb
  "$root/tests/switch-package.sh" "$work"/ryzen-power-manager_*.deb "$work"/ryzen-power-manager-nogui_*.deb
  ;;
arch)
  pacman -Syu --noconfirm --needed base-devel
  useradd -m builder
  cp "$src"/{PKGBUILD,ryzen-power-manager.install,ryzen-power-manager-*.tar.xz} "$work/"
  chown -R builder "$work"
  # makepkg refuses root; -s would need sudo, so install the deps here.
  mapfile -t deps < <(cd "$work" && sudo -u builder bash -c '. PKGBUILD; printf "%s\n" "${depends[@]}" "${makedepends[@]}"')
  pacman -S --noconfirm --needed "${deps[@]}"
  (cd "$work" && sudo -u builder makepkg --noconfirm)
  # As if run through sudo: a new install adds that user to the tdp group,
  # a reinstall (pacman's upgrade path) adds no one.
  useradd alice
  useradd bob
  SUDO_UID=$(id -u alice) SUDO_USER=alice pacman -U --noconfirm "$work"/ryzen-power-manager-[0-9]*.pkg.tar.zst
  grep -qi usage <<<"$(/usr/libexec/ryzen-power-manager/ryzenadj --help 2>&1 || true)"
  tdpctl --version
  getent group tdp >/dev/null
  [[ " $(id -nG alice) " == *" tdp "* ]]
  SUDO_UID=$(id -u bob) SUDO_USER=bob pacman -U --noconfirm "$work"/ryzen-power-manager-[0-9]*.pkg.tar.zst
  [[ " $(id -nG bob) " != *" tdp "* ]]
  # Switch to the package without tdp-gui; --noconfirm would refuse to replace.
  (yes || true) | pacman -U "$work"/ryzen-power-manager-nogui-*.pkg.tar.zst
  [[ ! -e /usr/bin/tdp-gui ]]
  ! pacman -Q ryzen-power-manager
  tdpctl --version
  ;;
*)
  echo "unsupported distro: $ID" >&2
  exit 1
  ;;
esac
echo "PASS ($ID $VERSION_ID)"
