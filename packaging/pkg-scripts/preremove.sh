#!/bin/sh
# Before the package goes away: the .deb passes "remove" (not "upgrade"), the
# .rpm passes 0 when erased (1 on upgrade).
# rpm installs the other variant before it removes this one: leave its tdpd on.
if [ "$1" = 0 ] && [ -e /usr/bin/tdp-gui ] && [ -e /usr/share/ryzen-power-manager/nogui ]; then
  exit 0
fi
# Note that tdpd was on, so a reinstall or the other variant turns it on again:
# dpkg reports a removed package's reinstall as an upgrade, and zypper removes
# one variant, edited config included, before it installs the other.
if { [ "$1" = remove ] || [ "$1" = 0 ]; } && systemctl is-enabled --quiet tdpd.service 2>/dev/null; then
  mkdir -p /var/lib/ryzen-power-manager && touch /var/lib/ryzen-power-manager/was-enabled || true
fi
case "$1" in
remove | 0)
  systemctl --global disable tdp-tray.service >/dev/null 2>&1 || true
  systemctl disable tdpd.service >/dev/null 2>&1 || true
  if [ -d /run/systemd/system ]; then
    systemctl stop tdpd.service || true
  fi
  ;;
esac
