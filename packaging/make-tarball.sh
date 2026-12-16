#!/usr/bin/env bash
# Builds the distro-independent release tarball: static (musl) binaries plus
# the files install.sh puts in place. Needs the x86_64-unknown-linux-musl
# Rust target. Usage: packaging/make-tarball.sh [output-dir]
set -euo pipefail

root=$(cd "$(dirname "$0")/.." && pwd)
out=${1:-$root/dist}
target=x86_64-unknown-linux-musl
name=ryzen-power-manager-x86_64-linux

cd "$root"
# tdp-gui needs glibc (graphics libraries), so it is not in this static tarball.
cargo build --release --locked --target "$target" -p tdpd -p tdpctl -p tdp-tray

stage=$(mktemp -d)
trap 'rm -rf "$stage"' EXIT
dir=$stage/$name
install -Dm755 target/$target/release/{tdpd,tdpctl,tdp-tray} -t "$dir/bin/"
install -Dm644 packaging/{tdpd.service,tdp-tray.service,tdp.sysusers,config.toml,tdp-tray.desktop} -t "$dir/"
install -Dm644 crates/tdp-tray/assets/ryzen-power-manager.png README.md LICENSE-MIT LICENSE-APACHE -t "$dir/"

mkdir -p "$out"
tar -C "$stage" -czf "$out/$name.tar.gz" "$name"
echo "$out/$name.tar.gz"
