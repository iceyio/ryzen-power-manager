#!/bin/sh
# After removal; `dpkg --purge` also drops tdpd's saved state, unless the other
# variant (with or without tdp-gui) has taken over.
if [ "$1" = purge ] && [ ! -e /usr/bin/tdpd ]; then
  rm -rf /var/lib/ryzen-power-manager
fi
if [ -d /run/systemd/system ]; then
  systemctl daemon-reload || true
fi
