#!/usr/bin/env bash
# Publish the npm packages that scripts/npm-packages.mjs packed.
#
#   scripts/npm-publish.sh OUT VERSION
#
# Publishes in the order of OUT/packages.txt: the five platform packages,
# then @nocal/cli, whose optionalDependencies name them. When npm already
# has a package at VERSION, it compares npm's integrity (sha512) with the
# local tarball's: the same bytes are skipped, so a run that failed half
# way can run again and finish; other bytes (a tag made again on another
# commit, say) fail the run, as npm can never replace a version.
# The release workflow runs it (npm trusted publishing, with provenance);
# scripts/npm-smoke.sh runs it against its local registry, where every
# package is there already. Never run it by hand against npmjs.com.
set -euo pipefail

out=${1:?usage: scripts/npm-publish.sh OUT VERSION}
# An absolute path: npm reads a relative "dir/file.tgz" as a GitHub
# "user/repo" and tries git, which failed the v0.3.1 publish.
out=$(cd "$out" && pwd)
version=${2:?usage: scripts/npm-publish.sh OUT VERSION}
err=$(mktemp)
trap 'rm -f "$err"' EXIT

integrity() {
  node -e 'const b = require("fs").readFileSync(process.argv[1]);
    console.log("sha512-" + require("crypto").createHash("sha512").update(b).digest("base64"));' "$1"
}

while read -r name file; do
  [ -n "$name" ] || continue
  tgz="$out/$file"
  local_sum=$(integrity "$tgz")
  if have=$(npm view "$name@$version" dist.integrity 2>"$err"); then
    if [ -n "$have" ]; then
      if [ "$have" = "$local_sum" ]; then
        echo "$name@$version is on npm already, with the same bytes: skipped."
        continue
      fi
      echo "::error::$name@$version is on npm already, with other bytes ($have, not $local_sum). npm can't replace a version: release a new one."
      exit 1
    fi
  elif ! grep -q E404 "$err"; then
    cat "$err" >&2
    echo "::error::Could not ask npm about $name@$version."
    exit 1
  fi
  echo "Publishing $name@$version"
  if [ -n "${NOCAL_NPM_PUBLISH_DRY_RUN:-}" ]; then
    npm publish "$tgz" --dry-run --access public
  else
    npm publish "$tgz" --provenance --access public
  fi
done <"$out/packages.txt"
