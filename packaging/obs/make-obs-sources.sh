#!/usr/bin/env bash
# Writes everything the Open Build Service package needs into an output
# directory: one source tarball (the project at HEAD, its crates in vendor/
# and ryzenadj's source, so builds need no network) plus the .spec, the
# Debian files and the PKGBUILD. Usage: packaging/obs/make-obs-sources.sh [output-dir]
set -euo pipefail

root=$(cd "$(dirname "$0")/../.." && pwd)
out=$(mkdir -p "${1:-$root/dist/obs}" && cd "${1:-$root/dist/obs}" && pwd)
cd "$root"
eval "$(grep -E '^RYZENADJ_(VERSION|SHA256)=' install.sh)"
version=$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml | head -n1)
[[ -n $version && -n $RYZENADJ_VERSION ]] || {
  echo "cannot read the versions" >&2
  exit 1
}
name=ryzen-power-manager-$version
# The tarball is HEAD and the recipes are the working tree: they must agree.
git diff --quiet HEAD || {
  echo "commit or stash your changes first" >&2
  exit 1
}

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
git archive --prefix="$name/" HEAD | tar -C "$work" -x
cargo vendor --locked --manifest-path "$work/$name/Cargo.toml" "$work/$name/vendor" >/dev/null
curl -fsSL --proto '=https' -o "$work/ryzenadj.tar.gz" \
  "https://github.com/FlyGoat/RyzenAdj/archive/refs/tags/v$RYZENADJ_VERSION.tar.gz"
echo "$RYZENADJ_SHA256  $work/ryzenadj.tar.gz" | sha256sum -c --quiet -
mkdir "$work/$name/ryzenadj"
tar -C "$work/$name/ryzenadj" --strip-components=1 -xzf "$work/ryzenadj.tar.gz"
tar -C "$work" --sort=name --owner=0 --group=0 -cJf "$out/$name.tar.xz" "$name"
sha=$(sha256sum "$out/$name.tar.xz" | cut -d' ' -f1)

# Puts a maintainer script, minus its #! line, where its @NAME@ line is.
inline() {
  [[ -r $2 ]] || {
    echo "cannot read $2" >&2
    exit 1
  }
  awk -v tag="$1" -v file="$2" '
    $0 == tag { while ((getline l < file) > 0) if (l !~ /^#!/) print l; close(file); next }
    { print }'
}
s=packaging/pkg-scripts
sed "s/@VERSION@/$version/g" packaging/obs/ryzen-power-manager.spec.in |
  inline @POSTINSTALL@ $s/postinstall.sh | inline @PREREMOVE@ $s/preremove.sh |
  inline @POSTREMOVE@ $s/postremove.sh >"$out/ryzen-power-manager.spec"
sed "s/@VERSION@/$version/g" packaging/obs/ryzen-power-manager.dsc.in >"$out/ryzen-power-manager.dsc"
sed "s/@VERSION@/$version/g; s/@SHA256@/$sha/" packaging/obs/PKGBUILD.in >"$out/PKGBUILD"
cat >"$out/debian.changelog" <<CHANGELOG
ryzen-power-manager ($version-1) unstable; urgency=medium

  * Release $version.

 -- iceyio <136171343+iceyio@users.noreply.github.com>  $(LC_ALL=C date -R)
CHANGELOG
cp packaging/obs/debian.control packaging/obs/debian.rules packaging/obs/ryzen-power-manager-rpmlintrc \
  packaging/ryzen-power-manager.install "$out/"
# debian/postinst is the first package's; the other one needs its name in front.
for pkg in '' ryzen-power-manager-nogui.; do
  cp $s/postinstall.sh "$out/debian.${pkg}postinst"
  cp $s/preremove.sh "$out/debian.${pkg}prerm"
  cp $s/postremove.sh "$out/debian.${pkg}postrm"
done
ls "$out"
