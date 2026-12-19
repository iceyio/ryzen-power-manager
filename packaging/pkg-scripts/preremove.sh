#!/bin/sh
# Before the package goes away: the .deb passes "remove" (not "upgrade"), the
# .rpm passes 0 when erased (1 on upgrade).
case "$1" in
remove | 0)
  systemctl --global disable tdp-tray.service >/dev/null 2>&1 || true
  systemctl disable tdpd.service >/dev/null 2>&1 || true
  if [ -d /run/systemd/system ]; then
    systemctl stop tdpd.service || true
  fi
  ;;
esac
