#!/usr/bin/env bash
# Installs ryzen-power-manager from the latest GitHub release on a systemd Linux
# distribution: the pacman package on Arch and its derivatives, static
# binaries under /usr/local everywhere else (Debian, Ubuntu, Fedora, openSUSE
# and their derivatives can also have ryzenadj built for them).
#
# It installs ryzenadj if it is missing (from the AUR on Arch, otherwise built
# from a pinned, checksummed source release), adds you to the 'tdp' group,
# checks that ryzenadj can reach the SMU (offering to add iomem=relaxed to
# GRUB) and starts the tdpd service. Run it as your normal user; it uses sudo.
#
# Usage: curl -fsSL https://github.com/isaiah76/ryzen-power-manager/releases/latest/download/install.sh | bash
#    or: bash install.sh [ryzen-power-manager-x86_64.pkg.tar.zst | ryzen-power-manager-x86_64-linux.tar.gz]
set -euo pipefail

RELEASE_URL=https://github.com/isaiah76/ryzen-power-manager/releases/latest/download
CONFIG=/etc/ryzen-power-manager/config.toml
PREFIX=/usr/local
SBIN_DIRS=${SBIN_DIRS:-/usr/sbin:/sbin}
RYZENADJ_VERSION=0.19.0
RYZENADJ_SHA256=d1998b6c2d1b564f5d43c786cbf764ca9a1d8bb213e2001f98f611ead3087c7e

has_cmd() { PATH="$PATH:$SBIN_DIRS" command -v "$1" >/dev/null; }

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
  # pacman would replace a config left by an earlier manual install; keep it.
  local kept=
  if [[ -e $CONFIG ]] && ! pacman -Qo "$CONFIG" &>/dev/null; then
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

# Installs the release tarball's files under $PREFIX and /etc.
# Moves an install from before 1.1.0, when the project was ryzen-tdp-manager.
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
    /usr/share/polkit-1/actions/io.github.isaiah76.ryzen-tdp-manager.policy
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

grub_has_iomem() {
  grep -qE '^GRUB_CMDLINE_LINUX_DEFAULT="([^"]*[[:space:]])?iomem=relaxed([[:space:]][^"]*)?"' "$1"
}

# Adds iomem=relaxed to GRUB_CMDLINE_LINUX_DEFAULT in a copy of
# /etc/default/grub. Returns 1 if that line is missing or not double-quoted.
add_iomem_param() {
  local file=$1
  grep -qE '^GRUB_CMDLINE_LINUX_DEFAULT="[^"]*"' "$file" || return 1
  grub_has_iomem "$file" && return 0
  sed -i -E \
    -e 's/^(GRUB_CMDLINE_LINUX_DEFAULT=")(")/\1iomem=relaxed\2/' \
    -e 't' \
    -e 's/^(GRUB_CMDLINE_LINUX_DEFAULT="[^"]+)"/\1 iomem=relaxed"/' \
    "$file"
}

# Rewrites grub.cfg after /etc/default/grub changed, the way the distro does.
regenerate_grub() {
  if has_cmd update-grub; then
    PATH="$PATH:$SBIN_DIRS" sudo update-grub
  elif has_cmd grub2-mkconfig; then
    PATH="$PATH:$SBIN_DIRS" sudo grub2-mkconfig -o /boot/grub2/grub.cfg
  else
    PATH="$PATH:$SBIN_DIRS" sudo grub-mkconfig -o /boot/grub/grub.cfg
  fi
}

# Explains how to give ryzenadj SMU access; may edit GRUB. Sets need_reboot.
smu_access_help() {
  if [[ -d /sys/kernel/ryzen_smu_drv ]] || grep -qw iomem=relaxed /proc/cmdline; then
    warn "ryzenadj still cannot read the power table; see Troubleshooting in the README."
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
    return
  fi
  if [[ -f /etc/default/grub ]] && grub_has_iomem /etc/default/grub; then
    say "iomem=relaxed is already in /etc/default/grub; reboot for it to take effect."
    need_reboot=1
    return
  fi
  if has_cmd grubby && PATH="$PATH:$SBIN_DIRS" sudo grubby --info=ALL 2>/dev/null |
    grep -qE '^[[:space:]]*args=.*(^|[[:space:]"])iomem=relaxed([[:space:]"]|$)'; then
    say "iomem=relaxed is already in your boot loader; reboot for it to take effect."
    need_reboot=1
    return
  fi
  local manual="Add iomem=relaxed to your kernel command line, or install the ryzen_smu kernel module, then reboot."
  local grubby=
  has_cmd grubby && grubby=1
  local grub_tool=
  has_cmd update-grub || has_cmd grub2-mkconfig ||
    has_cmd grub-mkconfig && grub_tool=1
  if [[ -z $grubby ]] && [[ ! -f /etc/default/grub || -z $grub_tool ]]; then
    warn "$manual"
    return
  fi
  echo "ryzenadj needs SMU access to read live values (and, on some chips, to apply limits)."
  echo "Adding iomem=relaxed lets root map more physical memory through /dev/mem."
  local answer=n
  read -rp "Add iomem=relaxed to your boot loader now? [y/N] " answer || answer=n
  if [[ $answer != [yY]* ]]; then
    warn "$manual"
    return
  fi
  if [[ -n $grubby ]]; then
    PATH="$PATH:$SBIN_DIRS" sudo grubby --update-kernel=ALL --args=iomem=relaxed
    say "Added iomem=relaxed to every installed kernel."
    need_reboot=1
    return
  fi
  local tmp
  tmp=$(mktemp)
  # The copy stays ours; only reading the original needs root.
  # shellcheck disable=SC2024
  sudo cat /etc/default/grub >"$tmp"
  if ! add_iomem_param "$tmp"; then
    rm -f "$tmp"
    warn "Could not edit GRUB_CMDLINE_LINUX_DEFAULT automatically. $manual"
    return
  fi
  if [[ ! -e /etc/default/grub.before-iomem ]]; then
    sudo cp -p /etc/default/grub /etc/default/grub.before-iomem
  fi
  sudo cp "$tmp" /etc/default/grub
  rm -f "$tmp"
  regenerate_grub
  say "Added iomem=relaxed (backup: /etc/default/grub.before-iomem)."
  need_reboot=1
}

POLICY=io.github.isaiah76.ryzen-power-manager.policy

# Installs the polkit policy with its exec.path pointing at tdpctl.
install_policy() {
  local src=$1 dest=$2 tdpctl=$3 tmp
  tmp=$(mktemp)
  sed "s|>/usr/bin/tdpctl<|>$tdpctl<|" "$src" >"$tmp"
  sudo install -Dm644 "$tmp" "$dest"
  rm -f "$tmp"
}

# Installs the settings window (tdp-gui) from its release tarball.
install_gui() {
  local work=$1
  local dir=$work/ryzen-power-manager-gui-x86_64-linux
  download_release ryzen-power-manager-gui-x86_64-linux.tar.gz "$work/gui.tar.gz"
  tar -C "$work" -xzf "$work/gui.tar.gz"
  [[ -x $dir/bin/tdp-gui ]] || die "The GUI tarball does not contain tdp-gui."
  sudo install -Dm755 "$dir/bin/tdp-gui" -t "$PREFIX/bin/"
  sudo install -Dm644 "$dir/tdp-gui.desktop" /usr/local/share/applications/tdp-gui.desktop
  install_policy "$dir/$POLICY" "/usr/share/polkit-1/actions/$POLICY" "$PREFIX/bin/tdpctl"
  say "Installed $PREFIX/bin/tdp-gui"
  if ! pgrep -f 'polkit.*agent|polkit-gnome|polkit-kde|hyprpolkitagent|lxpolkit|polkit-mate' >/dev/null; then
    warn "No polkit agent seems to be running; tdp-gui needs one to save settings."
  fi
}

start_service_if_supported() {
  tdpctl detect || true
  if tdpctl check-config >/dev/null 2>&1; then
    say "Starting tdpd"
    sudo systemctl enable tdpd.service
    sudo systemctl restart tdpd.service
  else
    warn "This CPU or config is not supported by default, so tdpd was not started."
    warn "Check with 'tdpctl check-config'. On a desktop/unknown CPU, set force = true under [advanced] in $CONFIG, then run:"
    warn "  sudo systemctl enable --now tdpd.service"
  fi
}

main() {
  [[ $EUID -ne 0 ]] || die "Run this as your normal user, not root; it uses sudo when needed."
  [[ $(uname -m) == x86_64 ]] || die "Only x86_64 is supported."
  grep -q '^vendor_id.*AuthenticAMD' /proc/cpuinfo || die "This is not an AMD CPU."
  [[ -d /run/systemd/system ]] || die "tdpd runs as a systemd service, and this system does not use systemd."
  command -v sudo >/dev/null || die "sudo is required."
  sudo -v

  local file=${1:-} work
  work=$(mktemp -d)
  # Expanded now: $work is gone by the time the trap runs.
  # shellcheck disable=SC2064
  trap "rm -rf '$work'" EXIT

  if [[ $file == *.pkg.tar.zst || (-z $file && $(package_manager) == pacman) ]]; then
    ensure_ryzenadj_arch "$work"
    if [[ -z $file ]]; then
      file=$work/ryzen-power-manager-x86_64.pkg.tar.zst
      download_release ryzen-power-manager-x86_64.pkg.tar.zst "$file"
    fi
    install_arch_package "$file" "$work"
  else
    ensure_ryzenadj "$work"
    local gui=
    if [[ -z $file ]]; then
      file=$work/ryzen-power-manager-x86_64-linux.tar.gz
      download_release ryzen-power-manager-x86_64-linux.tar.gz "$file"
      # A local tarball means an offline install: skip the GUI download.
      [[ -z ${WAYLAND_DISPLAY:-}${DISPLAY:-} ]] || gui=1
    fi
    install_tarball "$file" "$work"
    [[ -z $gui ]] || install_gui "$work"
  fi

  local need_relogin=
  need_reboot=
  case " $(id -nG "$USER") " in
  *" tdp "*) ;;
  *)
    sudo gpasswd -a "$USER" tdp
    need_relogin=1
    ;;
  esac

  say "Checking that ryzenadj can reach the SMU"
  local ryzenadj info
  ryzenadj=$(command -v ryzenadj)
  info=$(sudo "$ryzenadj" --info 2>&1 || true)
  if ! grep -qi 'STAPM LIMIT' <<<"$info" && [[ ! -d /sys/kernel/ryzen_smu_drv ]] && PATH="$PATH:$SBIN_DIRS" modinfo ryzen_smu >/dev/null 2>&1; then
    PATH="$PATH:$SBIN_DIRS" sudo modprobe ryzen_smu 2>/dev/null || true
    info=$(sudo "$ryzenadj" --info 2>&1 || true)
  fi
  if grep -qi 'STAPM LIMIT' <<<"$info"; then
    say "ryzenadj can read the power table."
  else
    smu_access_help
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
  [[ -z $need_reboot ]] || warn "Reboot so iomem=relaxed takes effect."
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
