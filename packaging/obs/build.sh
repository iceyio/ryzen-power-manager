#!/bin/sh
# Builds and installs from the source tarball that make-obs-sources.sh writes:
# the project, its crates in vendor/ and ryzenadj's source, so it needs no
# network. The .spec, debian.rules and PKGBUILD all call it.
# Usage: packaging/obs/build.sh build
#        [NOGUI=1] packaging/obs/build.sh install DESTDIR
set -eu

# tdp-gui needs Rust 1.88; an older Rust (Debian 13) builds the rest.
gui() {
  minor=$(rustc -V | sed -n 's/^rustc 1\.\([0-9]*\).*/\1/p')
  [ "${minor:-0}" -ge 88 ]
}

case $1 in
build)
  set -- --offline --locked --release \
    --config 'source.crates-io.replace-with="vendored"' \
    --config 'source.vendored.directory="vendor"'
  if gui; then
    cargo build "$@"
  else
    cargo build "$@" --workspace --exclude tdp-gui
  fi
  cmake -S ryzenadj -B target/ryzenadj -DCMAKE_BUILD_TYPE=Release
  cmake --build target/ryzenadj
  ;;
install)
  d=$2
  doc=$d/usr/share/doc/ryzen-power-manager${NOGUI:+-nogui}
  install -Dm755 target/release/tdpd target/release/tdpctl target/release/tdp-tray -t "$d/usr/bin/"
  if [ -z "${NOGUI:-}" ] && [ -e target/release/tdp-gui ]; then
    install -Dm755 target/release/tdp-gui -t "$d/usr/bin/"
    install -Dm644 packaging/tdp-gui.desktop -t "$d/usr/share/applications/"
  fi
  install -Dm755 target/ryzenadj/ryzenadj -t "$d/usr/libexec/ryzen-power-manager/"
  install -Dm644 packaging/tdpd.service -t "$d/usr/lib/systemd/system/"
  install -Dm644 packaging/tdp-tray.service -t "$d/usr/lib/systemd/user/"
  install -Dm644 packaging/tdp.sysusers "$d/usr/lib/sysusers.d/ryzen-power-manager.conf"
  install -Dm644 packaging/config.toml -t "$d/etc/ryzen-power-manager/"
  install -Dm644 packaging/tdp-tray.desktop -t "$d/etc/xdg/autostart/"
  if [ -n "${NOGUI:-}" ]; then
    # Tells pkg-scripts/preremove.sh which variant this is.
    install -Dm644 /dev/null "$d/usr/share/ryzen-power-manager/nogui"
  else
    # Only tdp-gui runs tdpctl through pkexec.
    install -Dm644 packaging/io.github.iceyio.ryzen-power-manager.policy -t "$d/usr/share/polkit-1/actions/"
  fi
  install -Dm644 crates/tdp-tray/assets/ryzen-power-manager.png -t "$d/usr/share/icons/hicolor/256x256/apps/"
  install -Dm644 README.md LICENSE-MIT LICENSE-APACHE -t "$doc/"
  install -Dm644 ryzenadj/LICENSE "$doc/ryzenadj-LICENSE"
  ;;
*)
  echo "usage: $0 build | install DESTDIR" >&2
  exit 2
  ;;
esac
