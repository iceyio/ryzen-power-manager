#!/bin/sh
# Before the package goes away: the .deb passes "remove" (not "upgrade"), the
# .rpm passes 0 when erased (1 on upgrade).
# rpm installs the other variant before it removes this one: leave its tdpd on.
if [ "$1" = 0 ] && [ -e /usr/bin/tdp-gui ] && [ -e /usr/share/doc/ryzen-power-manager-nogui ]; then
  exit 0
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
