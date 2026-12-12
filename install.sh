#!/usr/bin/env bash
# Installs ryzen-tdp-manager on Arch Linux from the latest GitHub release.
#
# It installs the package with pacman, adds you to the 'tdp' group, checks
# that ryzenadj can reach the SMU (offering to add iomem=relaxed to GRUB),
# and starts the tdpd service. Run it as your normal user; it uses sudo.
#
# Usage: ./install.sh [path/to/ryzen-tdp-manager-x86_64.pkg.tar.zst]
set -euo pipefail

PKG_URL=https://github.com/isaiah76/ryzen-tdp-manager/releases/latest/download/ryzen-tdp-manager-x86_64.pkg.tar.zst
CONFIG=/etc/ryzen-tdp-manager/config.toml

say() { printf '\033[1;32m==>\033[0m \033[1m%s\033[0m\n' "$*"; }
warn() { printf '\033[1;33m==> %s\033[0m\n' "$*" >&2; }
die() {
  printf '\033[1;31m==> %s\033[0m\n' "$*" >&2
  exit 1
}

# Adds iomem=relaxed to GRUB_CMDLINE_LINUX_DEFAULT in a copy of
# /etc/default/grub. Returns 1 if that line is missing or not double-quoted.
add_iomem_param() {
  local file=$1
  grep -qE '^GRUB_CMDLINE_LINUX_DEFAULT="[^"]*"' "$file" || return 1
  grep -qE '^GRUB_CMDLINE_LINUX_DEFAULT="([^"]*[[:space:]])?iomem=relaxed([[:space:]][^"]*)?"' "$file" && return 0
  sed -i -E \
    -e 's/^(GRUB_CMDLINE_LINUX_DEFAULT=")(")/\1iomem=relaxed\2/' \
    -e 't' \
    -e 's/^(GRUB_CMDLINE_LINUX_DEFAULT="[^"]+)"/\1 iomem=relaxed"/' \
    "$file"
}

# Explains how to give ryzenadj SMU access; may edit GRUB. Sets need_reboot.
smu_access_help() {
  if [[ -d /sys/kernel/ryzen_smu_drv ]] || grep -qw iomem=relaxed /proc/cmdline; then
    warn "ryzenadj still cannot read the power table; see Troubleshooting in the README."
    return
  fi
  if grep -qE '\[(integrity|confidentiality)\]' /sys/kernel/security/lockdown 2>/dev/null; then
    warn "Kernel lockdown is on (Secure Boot?), so iomem=relaxed will not help."
    warn "Install the ryzen_smu module instead (AUR: ryzen_smu-dkms-git)."
    return
  fi
  local manual="Add iomem=relaxed to your kernel command line, or install ryzen_smu-dkms-git, then reboot."
  if [[ ! -f /etc/default/grub ]] || ! command -v grub-mkconfig >/dev/null; then
    warn "$manual"
    return
  fi
  echo "ryzenadj needs SMU access to read live values (and, on some chips, to apply limits)."
  echo "Adding iomem=relaxed lets root map more physical memory through /dev/mem."
  local answer=n
  if (: </dev/tty) 2>/dev/null; then
    read -rp "Add iomem=relaxed to GRUB now? [y/N] " answer </dev/tty || answer=n
  fi
  if [[ $answer != [yY]* ]]; then
    warn "$manual"
    return
  fi
  local tmp
  tmp=$(mktemp)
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
  sudo grub-mkconfig -o /boot/grub/grub.cfg
  say "Added iomem=relaxed (backup: /etc/default/grub.before-iomem)."
  need_reboot=1
}

main() {
  [[ $EUID -ne 0 ]] || die "Run this as your normal user, not root; it uses sudo when needed."
  command -v pacman >/dev/null || die "This installer is for Arch Linux. See the README for a manual install."
  command -v ryzenadj >/dev/null || die "ryzenadj is not installed. Install it from the AUR first, e.g.: yay -S ryzenadj"
  sudo -v

  local pkg=${1:-} workdir
  workdir=$(mktemp -d)
  trap 'rm -rf "$workdir"' EXIT
  if [[ -z $pkg ]]; then
    pkg=$workdir/ryzen-tdp-manager-x86_64.pkg.tar.zst
    say "Downloading the latest release"
    curl -fL --proto '=https' -o "$pkg" "$PKG_URL"
  fi

  # pacman would replace a config left by an earlier manual install; keep it.
  local kept=
  if [[ -e $CONFIG ]] && ! pacman -Qo "$CONFIG" &>/dev/null; then
    kept=$workdir/config.toml
    cp "$CONFIG" "$kept"
  fi
  say "Installing the package"
  # --overwrite only affects this package's own files (from a manual install).
  sudo pacman -U --needed --overwrite '*' "$pkg"
  if [[ -n $kept ]]; then
    sudo install -m644 "$kept" "$CONFIG"
    say "Kept your existing $CONFIG"
  fi

  local need_relogin=
  need_reboot=
  case " $(id -nG "$USER") " in
  *" tdp "*) ;;
  *)
    sudo usermod -aG tdp "$USER"
    need_relogin=1
    ;;
  esac

  say "Checking that ryzenadj can reach the SMU"
  local info
  info=$(sudo ryzenadj --info 2>&1 || true)
  if grep -qi 'STAPM LIMIT' <<<"$info"; then
    say "ryzenadj can read the power table."
  else
    smu_access_help
  fi

  say "Starting tdpd"
  sudo systemctl enable tdpd.service
  sudo systemctl restart tdpd.service

  case ${XDG_CURRENT_DESKTOP:-} in
  *KDE* | *GNOME* | *XFCE* | *LXQt* | *Cinnamon* | *MATE* | *Budgie*) ;;
  *) warn "Your desktop may ignore XDG autostart: add 'tdp-tray' to its startup (see the README)." ;;
  esac

  say "Done. Check it with: tdpctl status"
  [[ -z $need_relogin ]] || warn "Log out and back in so your 'tdp' group membership applies."
  [[ -z $need_reboot ]] || warn "Reboot so iomem=relaxed takes effect."
}

# Run main unless sourced (tests source this file for add_iomem_param).
if [[ ${BASH_SOURCE[0]:-$0} == "$0" ]]; then
  main "$@"
fi
