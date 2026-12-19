#!/bin/sh
# After the .deb or .rpm is installed or upgraded. Containers and chroots run
# no systemd, so anything that talks to it only runs when it is up.
set -e
# Without the group the socket is owner-only; that beats a half-installed package.
systemd-sysusers ryzen-power-manager.conf ||
  echo "ryzen-power-manager: could not create the 'tdp' group" >&2
# A tarball install's unit overrides this package's; install.sh removes it.
if [ -f /etc/systemd/system/tdpd.service ]; then
  echo "ryzen-power-manager: /etc/systemd/system/tdpd.service overrides this package's tdpd;" >&2
  echo "  remove it and /usr/local/bin/{tdpd,tdpctl,tdp-tray,tdp-gui}, then: sudo systemctl daemon-reload" >&2
fi
# The tray starts at login for every user; each can turn it off in tdp-gui.
systemctl --global enable tdp-tray.service >/dev/null 2>&1 || true
if [ -d /run/systemd/system ]; then
  systemctl daemon-reload || true
  # An upgrade takes effect at once; a new install does not start tdpd.
  systemctl try-restart tdpd.service || true
fi
if ! systemctl is-enabled --quiet tdpd.service 2>/dev/null; then
  echo "ryzen-power-manager: check your CPU with 'tdpctl check-config', then run"
  echo "  sudo tdpctl repair"
  echo "to start tdpd and add yourself to the 'tdp' group (log in again after)."
fi
