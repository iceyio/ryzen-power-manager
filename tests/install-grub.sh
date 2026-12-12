#!/usr/bin/env bash
# Tests install.sh's GRUB edit on temp files. Usage: tests/install-grub.sh
set -euo pipefail

root=$(cd "$(dirname "$0")/.." && pwd)
# shellcheck source=../install.sh
source "$root/install.sh"
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

check() {
  local name=$1 before=$2 want=$3 got
  printf 'GRUB_TIMEOUT=5\n%s\nGRUB_CMDLINE_LINUX=""\n' "$before" >"$work/grub"
  if add_iomem_param "$work/grub"; then
    got=$(grep '^GRUB_CMDLINE_LINUX_DEFAULT' "$work/grub")
  else
    got=refused
  fi
  if [[ $got != "$want" ]]; then
    echo "FAIL $name: got '$got', want '$want'" >&2
    exit 1
  fi
  grep -qx 'GRUB_CMDLINE_LINUX=""' "$work/grub" || {
    echo "FAIL $name: touched GRUB_CMDLINE_LINUX" >&2
    exit 1
  }
}

check empty 'GRUB_CMDLINE_LINUX_DEFAULT=""' 'GRUB_CMDLINE_LINUX_DEFAULT="iomem=relaxed"'
check append 'GRUB_CMDLINE_LINUX_DEFAULT="loglevel=3 quiet"' 'GRUB_CMDLINE_LINUX_DEFAULT="loglevel=3 quiet iomem=relaxed"'
check present 'GRUB_CMDLINE_LINUX_DEFAULT="quiet iomem=relaxed"' 'GRUB_CMDLINE_LINUX_DEFAULT="quiet iomem=relaxed"'
check single-quotes "GRUB_CMDLINE_LINUX_DEFAULT='quiet'" refused
check missing '# no default line' refused
check comment 'GRUB_CMDLINE_LINUX_DEFAULT="quiet" # note' 'GRUB_CMDLINE_LINUX_DEFAULT="quiet iomem=relaxed" # note'
check quoted-comment 'GRUB_CMDLINE_LINUX_DEFAULT="quiet" # keep "quiet"' 'GRUB_CMDLINE_LINUX_DEFAULT="quiet iomem=relaxed" # keep "quiet"'
check flag-in-comment 'GRUB_CMDLINE_LINUX_DEFAULT="quiet" # iomem=relaxed' 'GRUB_CMDLINE_LINUX_DEFAULT="quiet iomem=relaxed" # iomem=relaxed'
check trailing-space 'GRUB_CMDLINE_LINUX_DEFAULT="quiet"  ' 'GRUB_CMDLINE_LINUX_DEFAULT="quiet iomem=relaxed"  '
check empty-comment 'GRUB_CMDLINE_LINUX_DEFAULT="" # empty' 'GRUB_CMDLINE_LINUX_DEFAULT="iomem=relaxed" # empty'
check unclosed 'GRUB_CMDLINE_LINUX_DEFAULT="quiet' refused
echo "PASS"
