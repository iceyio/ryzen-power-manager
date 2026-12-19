#!/usr/bin/env bash
# Replaces the files of the OBS package with a make-obs-sources.sh output and
# commits them; OBS then rebuilds every repository. Needs osc logged in to
# api.opensuse.org. Usage: packaging/obs/upload.sh SOURCES-DIR [PROJECT]
set -euo pipefail

src=$(realpath "$1")
project=${2:-home:iceydev}
package=ryzen-power-manager
osc=(osc -A https://api.opensuse.org)
command -v osc >/dev/null || osc=(uvx osc -A https://api.opensuse.org)

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
cd "$work"
"${osc[@]}" checkout "$project" "$package" >/dev/null
cd "$project/$package"
find . -maxdepth 1 -type f ! -name '.*' -delete
cp "$src"/* .
"${osc[@]}" addremove >/dev/null
version=$(sed -n 's/^Version: *//p' ryzen-power-manager.spec)
"${osc[@]}" commit -m "Update to $version"
