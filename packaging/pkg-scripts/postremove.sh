#!/bin/sh
# After removal; `dpkg --purge` also drops tdpd's saved state.
if [ "$1" = purge ]; then
  rm -rf /var/lib/ryzen-power-manager
fi
if [ -d /run/systemd/system ]; then
  systemctl daemon-reload || true
fi
