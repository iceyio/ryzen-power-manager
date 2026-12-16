#!/usr/bin/env bash
# Builds the settings window tarball: tdp-gui (glibc, it loads the system's
# graphics libraries), its desktop entry and the polkit policy. tdpctl comes
# from the main tarball. Usage: packaging/make-gui-tarball.sh [output-dir]
set -euo pipefail

root=$(cd "$(dirname "$0")/.." && pwd)
out=${1:-$root/dist}
name=ryzen-power-manager-gui-x86_64-linux

cd "$root"
cargo build --release --locked -p tdp-gui

stage=$(mktemp -d)
trap 'rm -rf "$stage"' EXIT
dir=$stage/$name
install -Dm755 target/release/tdp-gui -t "$dir/bin/"
install -Dm644 packaging/{tdp-gui.desktop,io.github.isaiah76.ryzen-power-manager.policy} -t "$dir/"

mkdir -p "$out"
tar -C "$stage" -czf "$out/$name.tar.gz" "$name"
echo "$out/$name.tar.gz"
