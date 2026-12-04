#!/usr/bin/env bash
# Publish the npm packages that scripts/npm-packages.mjs packed.
#
#   scripts/npm-publish.sh OUT VERSION
#
# Publishes in the order of OUT/packages.txt: the five platform packages,
# then @nocal/cli, whose optionalDependencies name them. A package that npm
# already has at VERSION is skipped, so a run that failed half way can run
# again and finish. Only the release workflow runs this (npm trusted
# publishing, with provenance). Never run it by hand.
set -euo pipefail

out=${1:?usage: scripts/npm-publish.sh OUT VERSION}
version=${2:?usage: scripts/npm-publish.sh OUT VERSION}

while read -r name tgz; do
  [ -n "$name" ] || continue
  have=$(npm view "$name@$version" version 2>/dev/null || true)
  if [ "$have" = "$version" ]; then
    echo "$name@$version is on npm already: skipped."
    continue
  fi
  echo "Publishing $name@$version"
  npm publish "$tgz" --provenance --access public
done <"$out/packages.txt"
