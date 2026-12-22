#!/usr/bin/env bash
# Builds the .deb and .rpm, each also as -nogui without tdp-gui: glibc builds of all four binaries plus ryzenadj,
# built from the version install.sh pins. Run it on the oldest glibc the
# packages support (Ubuntu 22.04 in CI). Needs cmake, pkg-config and the libpci
# headers; downloads a checksummed nfpm when it is not on PATH. Also writes
# ryzenadj's source tarball, which its license (LGPL-3.0) says to offer beside
# the binary. Usage: packaging/make-packages.sh [output-dir]
set -euo pipefail

NFPM_VERSION=2.49.2
NFPM_SHA256=494554fc9105c0bcea5c5e8e6cb9b4ac155ff5b22f27501c9e9e8d8803ca1c15

root=$(cd "$(dirname "$0")/.." && pwd)
out=$(mkdir -p "${1:-$root/dist}" && cd "${1:-$root/dist}" && pwd)
cd "$root"
# One pin for ryzenadj: the one install.sh builds on other distributions.
eval "$(grep -E '^RYZENADJ_(VERSION|SHA256)=' install.sh)"
version=$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml | head -n1)
[[ -n $version && -n $RYZENADJ_VERSION ]] || {
  echo "cannot read the versions" >&2
  exit 1
}

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
# nfpm.yaml names this path; nfpm does not expand variables in file paths.
stage=target/pkg-stage
rm -rf "$stage"
mkdir -p "$stage"

cargo build --release --locked
install -m755 target/release/{tdpd,tdpctl,tdp-tray,tdp-gui} "$stage/"

src=$out/ryzenadj-$RYZENADJ_VERSION-source.tar.gz
curl -fsSL --proto '=https' -o "$src" \
  "https://github.com/FlyGoat/RyzenAdj/archive/refs/tags/v$RYZENADJ_VERSION.tar.gz"
echo "$RYZENADJ_SHA256  $src" | sha256sum -c --quiet -
tar -C "$work" -xzf "$src"
cmake -S "$work/RyzenAdj-$RYZENADJ_VERSION" -B "$work/ryzenadj-build" -DCMAKE_BUILD_TYPE=Release >/dev/null
cmake --build "$work/ryzenadj-build" -j "$(nproc)" >/dev/null
install -m755 "$work/ryzenadj-build/ryzenadj" "$stage/"
install -m644 "$work/RyzenAdj-$RYZENADJ_VERSION/LICENSE" "$stage/ryzenadj-LICENSE"

nfpm=$(command -v nfpm || true)
if [[ -z $nfpm ]]; then
  curl -fsSL --proto '=https' -o "$work/nfpm.tar.gz" \
    "https://github.com/goreleaser/nfpm/releases/download/v$NFPM_VERSION/nfpm_${NFPM_VERSION}_Linux_x86_64.tar.gz"
  echo "$NFPM_SHA256  $work/nfpm.tar.gz" | sha256sum -c --quiet -
  tar -C "$work" -xzf "$work/nfpm.tar.gz" nfpm
  nfpm=$work/nfpm
fi
# The two variants own the same files, so they cannot be installed together.
# The empty nogui file tells preremove.sh which variant is which.
touch "$stage/nogui"
sed '/# gui$/d
  s/^name: .*/&-nogui\nconflicts: [ryzen-power-manager]/
  s/, tray and settings window/ and tray/
  s|/usr/share/doc/ryzen-power-manager/|/usr/share/doc/ryzen-power-manager-nogui/|
  s|^contents:$|&\n  - src: target/pkg-stage/nogui\n    dst: /usr/share/ryzen-power-manager/nogui|
  s/^  deb:$/&\n    replaces: [ryzen-power-manager]/' packaging/nfpm.yaml >"$work/nogui.yaml"
for format in deb rpm; do
  VERSION=$version "$nfpm" package -f packaging/nfpm.yaml -p "$format" \
    -t "$out/ryzen-power-manager-x86_64.$format"
  VERSION=$version "$nfpm" package -f "$work/nogui.yaml" -p "$format" \
    -t "$out/ryzen-power-manager-nogui-x86_64.$format"
done
ls "$out"
