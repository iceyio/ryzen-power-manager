#!/bin/sh
# After the .deb or .rpm is installed or upgraded. Containers and chroots run
# no systemd, so anything that talks to it only runs when it is up.
set -e
# A new install gets "configure" with no old version (.deb) or 1 (.rpm).
fresh=
case "$1" in
configure) [ -n "$2" ] || fresh=1 ;;
1) fresh=1 ;;
esac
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
  # An upgrade or a switch between variants takes effect at once, but never
  # starts a tdpd that is off.
  systemctl try-restart tdpd.service || true
fi
setup=
# Left by preremove.sh when tdpd was on.
was_on=/var/lib/ryzen-power-manager/was-enabled
if [ -n "$fresh" ]; then
  # The user who ran sudo or pkexec, picked as `tdpctl repair` picks it.
  uid=${PKEXEC_UID:-${SUDO_UID:-0}}
  user=
  # Only a plain positive number: "00" or a name must not reach id -nu.
  [ "$uid" -gt 0 ] 2>/dev/null && user=$(id -nu "$uid" 2>/dev/null) || true
  if [ -n "$user" ] && gpasswd -a "$user" tdp >/dev/null; then
    echo "ryzen-power-manager: added $user to the 'tdp' group; log out and back in to use it."
  else
    setup=1
  fi
  # tdpctl refuses check-config under pkexec; tdpd refuses unsupported CPUs.
  if [ -d /run/systemd/system ] &&
    { [ -e "$was_on" ] || env -u PKEXEC_UID /usr/bin/tdpctl check-config >/dev/null 2>&1; } &&
    systemctl enable --now tdpd.service; then
    echo "ryzen-power-manager: started tdpd."
  else
    setup=1
  fi
elif [ -e "$was_on" ]; then
  systemctl enable --now tdpd.service || setup=1
elif ! systemctl is-enabled --quiet tdpd.service 2>/dev/null; then
  setup=1
fi
rm -f "$was_on"
if [ -n "$setup" ]; then
  echo "ryzen-power-manager: check your CPU with 'tdpctl check-config', then run"
  echo "  sudo tdpctl repair"
  echo "to start tdpd and add yourself to the 'tdp' group (log in again after)."
fi
[ -z "$fresh" ] ||
  echo "ryzen-power-manager: if power limits do not apply, run 'sudo tdpctl repair' to set up SMU access."
