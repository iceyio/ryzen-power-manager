#!/usr/bin/env bash
# Installs ryzen-power-manager from the latest GitHub release on a systemd Linux
# distribution: the pacman package on Arch and its derivatives, the .deb with
# apt (Debian, Ubuntu), the .rpm with dnf or zypper (Fedora, openSUSE), and
# static binaries under /usr/local everywhere else.
#
# The .deb and .rpm include ryzenadj. Elsewhere it installs ryzenadj if it is
# missing: from the AUR on Arch, otherwise built from a pinned, checksummed
# source release (packaging/make-packages.sh bundles the same pin). Then it
# adds you to the 'tdp' group, checks that ryzenadj can reach the SMU, starts
# the tdpd service and runs 'tdpctl repair' (which offers to add iomem=relaxed
# to the boot loader). Run it as your normal user; it uses sudo.
#
# Usage: curl -fsSL https://github.com/iceyio/ryzen-power-manager/releases/latest/download/install.sh | bash
#         (without the settings window: ... | bash -s -- --nogui)
#    or: bash install.sh [ryzen-power-manager[-nogui]-x86_64.{pkg.tar.zst,deb,rpm} |
#                         ryzen-power-manager-x86_64-linux.tar.gz [ryzen-power-manager-gui-x86_64-linux.tar.gz]]
set -euo pipefail

RELEASE_URL=https://github.com/iceyio/ryzen-power-manager/releases/latest/download
CONFIG=/etc/ryzen-power-manager/config.toml
PREFIX=/usr/local
SBIN_DIRS=${SBIN_DIRS:-/usr/sbin:/sbin}
RYZENADJ_VERSION=0.19.0
RYZENADJ_SHA256=d1998b6c2d1b564f5d43c786cbf764ca9a1d8bb213e2001f98f611ead3087c7e

say() { printf '\033[1;32m==>\033[0m \033[1m%s\033[0m\n' "$*"; }
warn() { printf '\033[1;33m==> %s\033[0m\n' "$*" >&2; }
die() {
  printf '\033[1;31m==> %s\033[0m\n' "$*" >&2
  exit 1
}

# Prints the package manager this script can install build tools with, or
# nothing.
package_manager() {
  local pm
  for pm in pacman apt-get dnf zypper; do
    if command -v "$pm" >/dev/null; then
      echo "$pm"
      return
    fi
  done
}

# Installs what building ryzenadj needs: C and C++ compilers, make, cmake,
# pkg-config and the libpci headers.
install_build_deps() {
  say "Installing the tools needed to build ryzenadj"
  case $1 in
  pacman) sudo pacman -S --needed --noconfirm base-devel cmake pciutils ;;
  apt-get)
    sudo apt-get update
    sudo env DEBIAN_FRONTEND=noninteractive apt-get install -y build-essential cmake pkg-config libpci-dev
    ;;
  dnf) sudo dnf install -y gcc gcc-c++ make cmake pkgconf-pkg-config pciutils-devel ;;
  zypper) sudo zypper --non-interactive install gcc gcc-c++ make cmake pkg-config pciutils-devel ;;
  *) die "Cannot install ryzenadj's build tools here. Install ryzenadj (https://github.com/FlyGoat/RyzenAdj), then run this again." ;;
  esac
}

# Builds ryzenadj from its pinned source release into $PREFIX/bin.
build_ryzenadj() {
  local work=$1
  local src=$work/ryzenadj-$RYZENADJ_VERSION.tar.gz
  say "Building ryzenadj $RYZENADJ_VERSION from source"
  curl -fsSL --proto '=https' -o "$src" \
    "https://github.com/FlyGoat/RyzenAdj/archive/refs/tags/v$RYZENADJ_VERSION.tar.gz"
  echo "$RYZENADJ_SHA256  $src" | sha256sum -c --quiet - ||
    die "The ryzenadj download does not match its checksum."
  tar -C "$work" -xzf "$src"
  cmake -S "$work/RyzenAdj-$RYZENADJ_VERSION" -B "$work/ryzenadj-build" -DCMAKE_BUILD_TYPE=Release >/dev/null
  cmake --build "$work/ryzenadj-build" -j "$(nproc)" >/dev/null
  sudo install -Dm755 "$work/ryzenadj-build/ryzenadj" "$PREFIX/bin/ryzenadj"
  say "Installed $PREFIX/bin/ryzenadj"
}

# Arch: the package depends on a pacman package that provides ryzenadj.
ensure_ryzenadj_arch() {
  local work=$1 helper
  if pacman -T ryzenadj >/dev/null; then
    return
  fi
  for helper in paru yay; do
    if command -v "$helper" >/dev/null; then
      say "Installing ryzenadj from the AUR with $helper"
      "$helper" -S --needed ryzenadj
      return
    fi
  done
  say "Building the ryzenadj AUR package"
  sudo pacman -S --needed --noconfirm base-devel
  curl -fsSL --proto '=https' -o "$work/ryzenadj-aur.tar.gz" \
    https://aur.archlinux.org/cgit/aur.git/snapshot/ryzenadj.tar.gz
  tar -C "$work" -xzf "$work/ryzenadj-aur.tar.gz"
  say "Review the ryzenadj AUR PKGBUILD before building:"
  cat "$work/ryzenadj/PKGBUILD"
  local answer=n
  read -rp "Build and install this AUR package? [y/N] " answer || answer=n
  [[ $answer == [yY]* ]] || die "Aborted ryzenadj AUR build. Install ryzenadj manually, then run this again."
  (cd "$work/ryzenadj" && makepkg -si --needed)
}

ensure_ryzenadj() {
  if ! command -v ryzenadj >/dev/null; then
    install_build_deps "$(package_manager)"
    build_ryzenadj "$1"
  fi
}

# Checks file $1 against the line for release asset $2 in the SHA256SUMS
# file $3.
check_sha256() {
  local sum
  sum=$(awk -v n="$2" '$2 == n || $2 == "*" n { print $1; exit }' "$3")
  [[ -n $sum ]] || die "SHA256SUMS lists no checksum for $2."
  echo "$sum  $1" | sha256sum -c --quiet - || die "$2 does not match the release's SHA256SUMS."
}

# Downloads release asset $1 to $2 and checks it against the release's
# SHA256SUMS. That catches corrupt or mismatched downloads; it cannot catch a
# tampered release, since the sums come from the same place.
download_release() {
  local name=$1 dest=$2
  say "Downloading the latest release"
  curl -fL --proto '=https' -o "$dest" "$RELEASE_URL/$name"
  curl -fsSL --proto '=https' -o "$dest.SHA256SUMS" "$RELEASE_URL/SHA256SUMS"
  check_sha256 "$dest" "$name" "$dest.SHA256SUMS"
}

install_arch_package() {
  local pkg=$1 work=$2
  # pacman would replace a config left by an earlier manual install, or by the
  # other variant (with or without tdp-gui); keep it.
  local kept=
  if [[ -e $CONFIG && $(pacman -Qqo "$CONFIG" 2>/dev/null) != "$(pacman -Qqp "$pkg")" ]]; then
    kept=$work/config.toml
    cp "$CONFIG" "$kept"
  fi
  say "Installing the package"
  # --overwrite only affects this package's own files (from a manual install).
  sudo pacman -U --needed --overwrite '*' "$pkg"
  if [[ -n $kept ]]; then
    sudo install -m644 "$kept" "$CONFIG"
    say "Kept your existing $CONFIG"
  fi
}

# Removes a tarball install (from before the .deb and .rpm) once the package is
# in: its unit in /etc/systemd/system would override the package's, and its
# binaries would come first on PATH. Keeps the config and ryzenadj.
remove_tarball_install() {
  [[ -e $PREFIX/bin/tdpd ]] || return 0
  say "Removing the old install under $PREFIX"
  local enabled=
  ! systemctl is-enabled --quiet tdpd.service 2>/dev/null || enabled=1
  # /etc/xdg/autostart/tdp-tray.desktop stays: the package owns that path too.
  sudo rm -f "$PREFIX"/bin/{tdpd,tdpctl,tdp-tray,tdp-gui} \
    /etc/systemd/system/tdpd.service /etc/systemd/user/tdp-tray.service \
    /etc/sysusers.d/ryzen-power-manager.conf \
    "$PREFIX/share/icons/hicolor/256x256/apps/ryzen-power-manager.png" \
    "$PREFIX/share/applications/tdp-gui.desktop"
  sudo systemctl daemon-reload
  # The enable links pointed at the removed units; point them at the package's.
  [[ -z $enabled ]] || sudo systemctl reenable tdpd.service
  sudo systemctl --global reenable tdp-tray.service
  hash -r
}

# Installs a .deb or .rpm with the system's package manager. An existing
# config is kept: apt is told to keep it, rpm saves the new one as .rpmnew.
# A failed install leaves an earlier tarball install as it was.
install_native_package() {
  local pkg other=ryzen-power-manager-nogui switch='' kept=''
  pkg=$(realpath "$1")
  # The variants with and without tdp-gui conflict. apt replaces one with the
  # other by itself; dnf and zypper have to be told.
  [[ ${pkg##*/} != *-nogui* ]] || other=ryzen-power-manager
  ! rpm -q "$other" &>/dev/null || switch=1
  migrate_old_name
  # zypper removes the old one first, which moves an edited config to .rpmsave.
  if [[ -n $switch && -e $CONFIG ]]; then
    kept=$(mktemp)
    cp "$CONFIG" "$kept"
  fi
  say "Installing the package"
  case $pkg in
  *.deb)
    sudo apt-get update
    sudo env DEBIAN_FRONTEND=noninteractive apt-get install -y \
      -o Dpkg::Options::=--force-confdef -o Dpkg::Options::=--force-confold "$pkg"
    ;;
  *.rpm)
    if command -v dnf >/dev/null; then
      sudo dnf install -y ${switch:+--allowerasing} "$pkg"
    else
      sudo zypper --non-interactive install --allow-unsigned-rpm "$pkg" ${switch:+"!$other"}
    fi
    ;;
  esac
  if [[ -n $kept ]]; then
    sudo install -m644 "$kept" "$CONFIG"
    rm -f "$kept"
  fi
  remove_tarball_install
}

# Installs the release tarball's files under $PREFIX and /etc.
# Moves an install from before 2.0.0, when the project was ryzen-tdp-manager.
migrate_old_name() {
  local old=/etc/ryzen-tdp-manager/config.toml
  if [[ -f $old && ! -e $CONFIG ]]; then
    sudo install -Dm644 "$old" "$CONFIG"
    say "Moved your config to $CONFIG"
  fi
  if [[ -d /var/lib/ryzen-tdp-manager && ! -e /var/lib/ryzen-power-manager ]]; then
    sudo mv /var/lib/ryzen-tdp-manager /var/lib/ryzen-power-manager
  fi
  sudo rm -rf /etc/ryzen-tdp-manager /var/lib/ryzen-tdp-manager \
    /etc/sysusers.d/ryzen-tdp-manager.conf \
    "$PREFIX/share/icons/hicolor/256x256/apps/ryzen-tdp-manager.png" \
    /usr/share/polkit-1/actions/io.github.isaiah76.ryzen-tdp-manager.policy \
    /usr/share/polkit-1/actions/io.github.isaiah76.ryzen-power-manager.policy
}

install_tarball() {
  local tarball=$1 work=$2
  local dir=$work/ryzen-power-manager-x86_64-linux
  tar -C "$work" -xzf "$tarball"
  [[ -x $dir/bin/tdpd ]] || die "$tarball is not a ryzen-power-manager release tarball."
  say "Installing to $PREFIX"
  migrate_old_name
  sudo install -Dm755 "$dir"/bin/{tdpd,tdpctl,tdp-tray} -t "$PREFIX/bin/"
  sed "s|/usr/bin/|$PREFIX/bin/|g" "$dir/tdpd.service" >"$work/tdpd.service"
  sudo install -Dm644 "$work/tdpd.service" /etc/systemd/system/tdpd.service
  sudo install -Dm644 "$dir/tdp.sysusers" /etc/sysusers.d/ryzen-power-manager.conf
  sudo install -Dm644 "$dir/tdp-tray.desktop" /etc/xdg/autostart/tdp-tray.desktop
  sed "s|/usr/bin/|$PREFIX/bin/|g" "$dir/tdp-tray.service" >"$work/tdp-tray.service"
  sudo install -Dm644 "$work/tdp-tray.service" /etc/systemd/user/tdp-tray.service
  sudo systemctl --global enable tdp-tray.service
  sudo install -Dm644 "$dir/ryzen-power-manager.png" "$PREFIX/share/icons/hicolor/256x256/apps/ryzen-power-manager.png"
  if [[ ! -e $CONFIG ]]; then
    sudo install -Dm644 "$dir/config.toml" "$CONFIG"
  elif ! cmp -s "$dir/config.toml" "$CONFIG"; then
    sudo install -m644 "$dir/config.toml" "$CONFIG.new"
    warn "Kept your $CONFIG; the new default config is in $CONFIG.new"
  fi
  sudo systemd-sysusers /etc/sysusers.d/ryzen-power-manager.conf
  sudo systemctl daemon-reload
}

# Hints for SMU access problems that tdpctl repair does not explain.
smu_hints() {
  if [[ -d /sys/kernel/ryzen_smu_drv ]] || grep -qw iomem=relaxed /proc/cmdline; then
    warn "ryzenadj cannot read the power table, so live power values will be missing."
    warn "Power limits may still work: check 'Last apply' in 'tdpctl status'."
    return
  fi
  if grep -qE '\[(integrity|confidentiality)\]' /sys/kernel/security/lockdown 2>/dev/null; then
    warn "Kernel lockdown is on (Secure Boot?), so iomem=relaxed will not help."
    if [[ $(package_manager) == pacman ]]; then
      warn "Install ryzen_smu-dkms-git from the AUR (https://github.com/amkillam/ryzen_smu) and sign it for Secure Boot (e.g. with MOK or sbctl),"
    else
      warn "Install the ryzen_smu kernel module (https://github.com/amkillam/ryzen_smu) and sign it for Secure Boot (e.g. with MOK),"
    fi
    warn "or disable Secure Boot to use iomem=relaxed."
  fi
}

POLICY=io.github.iceyio.ryzen-power-manager.policy

# Installs the polkit policy with its exec.path pointing at tdpctl.
install_policy() {
  local src=$1 dest=$2 tdpctl=$3 tmp
  tmp=$(mktemp)
  sed "s|>/usr/bin/tdpctl<|>$tdpctl<|" "$src" >"$tmp"
  sudo install -Dm644 "$tmp" "$dest"
  rm -f "$tmp"
}

# Installs the settings window (tdp-gui) from its tarball: $2, or else the
# latest release's.
install_gui() {
  local work=$1 tarball=${2:-}
  local dir=$work/ryzen-power-manager-gui-x86_64-linux
  if [[ -z $tarball ]]; then
    tarball=$work/gui.tar.gz
    download_release ryzen-power-manager-gui-x86_64-linux.tar.gz "$tarball"
  fi
  tar -C "$work" -xzf "$tarball"
  [[ -x $dir/bin/tdp-gui ]] || die "The GUI tarball does not contain tdp-gui."
  sudo install -Dm755 "$dir/bin/tdp-gui" -t "$PREFIX/bin/"
  sudo install -Dm644 "$dir/tdp-gui.desktop" /usr/local/share/applications/tdp-gui.desktop
  install_policy "$dir/$POLICY" "/usr/share/polkit-1/actions/$POLICY" "$PREFIX/bin/tdpctl"
  sudo rm -f /usr/share/polkit-1/actions/io.github.isaiah76.ryzen-power-manager.policy
  say "Installed $PREFIX/bin/tdp-gui"
  if ! pgrep -f 'polkit.*agent|polkit-gnome|polkit-kde|hyprpolkitagent|lxpolkit|polkit-mate' >/dev/null; then
    warn "No polkit agent seems to be running; tdp-gui needs one to save settings."
  fi
}

# Removes tdp-gui from an earlier tarball install.
remove_gui() {
  [[ -e $PREFIX/bin/tdp-gui ]] || return 0
  sudo rm -f "$PREFIX/bin/tdp-gui" /usr/local/share/applications/tdp-gui.desktop \
    "/usr/share/polkit-1/actions/$POLICY"
  say "Removed $PREFIX/bin/tdp-gui"
}

start_service_if_supported() {
  tdpctl detect || true
  if tdpctl check-config >/dev/null 2>&1; then
    say "Starting tdpd"
    sudo systemctl enable tdpd.service
    sudo systemctl restart tdpd.service
    # Full path: sudo's secure_path may lack $PREFIX/bin.
    sudo "$(command -v tdpctl)" repair ||
      warn "tdpctl repair failed; run 'sudo tdpctl repair' again later."
  else
    warn "This CPU or config is not supported by default, so tdpd was not started."
    warn "Check with 'tdpctl check-config'. On a desktop/unknown CPU, set force = true under [advanced] in $CONFIG, then run:"
    warn "  sudo tdpctl repair"
  fi
}

main() {
  local nogui=
  if [[ ${1:-} == --nogui ]]; then
    nogui=1
    shift
    [[ $# -eq 0 ]] || die "--nogui downloads the latest release; it takes no file."
  fi
  [[ ${1:-} != -* ]] || die "Unknown option: $1"
  [[ $EUID -ne 0 ]] || die "Run this as your normal user, not root; it uses sudo when needed."
  [[ $(uname -m) == x86_64 ]] || die "Only x86_64 is supported."
  grep -q '^vendor_id.*AuthenticAMD' /proc/cpuinfo || die "This is not an AMD CPU."
  [[ -d /run/systemd/system ]] || die "tdpd runs as a systemd service, and this system does not use systemd."
  command -v sudo >/dev/null || die "sudo is required."
  sudo -v

  local file=${1:-} gui_file=${2:-} work
  work=$(mktemp -d)
  # Expanded now: $work is gone by the time the trap runs.
  # shellcheck disable=SC2064
  trap "rm -rf '$work'" EXIT

  if [[ $file == *.pkg.tar.zst || (-z $file && $(package_manager) == pacman) ]]; then
    ensure_ryzenadj_arch "$work"
    if [[ -z $file ]]; then
      file=$work/ryzen-power-manager${nogui:+-nogui}-x86_64.pkg.tar.zst
      download_release "${file##*/}" "$file"
    fi
    install_arch_package "$file" "$work"
  elif [[ $file == *.deb || $file == *.rpm || (-z $file && $(package_manager) =~ ^(apt-get|dnf|zypper)$) ]]; then
    if [[ -z $file ]]; then
      local ext=rpm
      [[ $(package_manager) != apt-get ]] || ext=deb
      file=$work/ryzen-power-manager${nogui:+-nogui}-x86_64.$ext
      download_release "${file##*/}" "$file"
    fi
    install_native_package "$file"
  else
    ensure_ryzenadj "$work"
    local gui=$gui_file
    if [[ -z $file ]]; then
      file=$work/ryzen-power-manager-x86_64-linux.tar.gz
      download_release ryzen-power-manager-x86_64-linux.tar.gz "$file"
      # A local tarball means an offline install: skip the GUI download.
      [[ -n $nogui || -z ${WAYLAND_DISPLAY:-}${DISPLAY:-} ]] || gui=1
    fi
    install_tarball "$file" "$work"
    [[ -z $gui ]] || install_gui "$work" "$gui_file"
    [[ -z $nogui ]] || remove_gui
  fi

  local need_relogin=
  case " $(id -nG "$USER") " in
  *" tdp "*) ;;
  *)
    sudo gpasswd -a "$USER" tdp
    need_relogin=1
    ;;
  esac

  say "Checking that ryzenadj can reach the SMU"
  local ryzenadj info
  ryzenadj=/usr/libexec/ryzen-power-manager/ryzenadj
  [[ -x $ryzenadj ]] || ryzenadj=$(command -v ryzenadj)
  info=$(sudo "$ryzenadj" --info 2>&1 || true)
  if ! grep -qi 'STAPM LIMIT' <<<"$info" && [[ ! -d /sys/kernel/ryzen_smu_drv ]] && PATH="$PATH:$SBIN_DIRS" modinfo ryzen_smu >/dev/null 2>&1; then
    PATH="$PATH:$SBIN_DIRS" sudo modprobe ryzen_smu 2>/dev/null || true
    info=$(sudo "$ryzenadj" --info 2>&1 || true)
  fi
  if grep -qi 'STAPM LIMIT' <<<"$info"; then
    say "ryzenadj can read the power table."
  else
    smu_hints
  fi

  start_service_if_supported

  if [[ $(systemctl --user is-active graphical-session.target 2>/dev/null) != active ]]; then
    case ${XDG_CURRENT_DESKTOP:-} in
    *KDE* | *GNOME* | *XFCE* | *LXQt* | *Cinnamon* | *MATE* | *Budgie*) ;;
    *) warn "Your desktop may not start the tray at login: add 'tdp-tray' to its startup (see the README)." ;;
    esac
  fi

  say "Done. Check it with: tdpctl status"
  [[ -z $need_relogin ]] || warn "Log out and back in so your 'tdp' group membership applies."
}

# Run main unless sourced (tests source this file). When piped into bash, the
# script itself is on stdin, so commands get the terminal instead.
if [[ ${BASH_SOURCE[0]:-$0} == "$0" ]]; then
  if (: </dev/tty) 2>/dev/null; then
    main "$@" </dev/tty
  else
    main "$@" </dev/null
  fi
fi
