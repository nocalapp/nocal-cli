#!/usr/bin/env bash
# Package the five nocal programs in a folder for a GitHub release.
#
#   scripts/release-package.sh DIR
#
# DIR must hold the five programs, with the names that install.sh, install.ps1
# and `nocal update` download. This script:
#   1. fails when a program is missing or larger than NOCAL_MAX_BYTES (8 MB),
#   2. writes <name>.gz next to each program (gzip -9 -n, so no name or time),
#   3. writes SHA256SUMS: one "<sha256>  <name>" line for each program, then
#      one for each .gz, in the order below,
#   4. prints a size table, and adds it to the job summary in GitHub Actions.
#
# The release.yml release job runs it. Run it locally on your own builds to
# check names and checksums before a tag.
set -euo pipefail

dir=${1:?usage: scripts/release-package.sh DIR}
max_bytes=${NOCAL_MAX_BYTES:-$((8 * 1024 * 1024))}

# Keep this list and its order: SHA256SUMS has listed the files this way since 0.2.3.
programs=(nocal-macos-arm64 nocal-macos-x64 nocal-linux-x64 nocal-linux-arm64 nocal-windows-x64.exe)

cd "$dir"

size_of() { wc -c <"$1" | tr -d ' '; }
mb() { awk -v b="$1" 'BEGIN { printf "%.2f MB", b / 1048576 }'; }
sha256() { if command -v sha256sum >/dev/null 2>&1; then sha256sum "$@"; else shasum -a 256 "$@"; fi; }

failed=0
for f in "${programs[@]}"; do
  if [ ! -f "$f" ]; then
    echo "::error::$f is missing from $dir."
    failed=1
    continue
  fi
  size=$(size_of "$f")
  if [ "$size" -gt "$max_bytes" ]; then
    echo "::error::$f is $(mb "$size"), over the $(mb "$max_bytes") limit."
    failed=1
  fi
done
[ "$failed" -eq 0 ] || exit 1

for f in "${programs[@]}"; do
  chmod 755 "$f"
  rm -f "$f.gz"
  gzip -9 -k -n "$f"
done
sha256 "${programs[@]}" "${programs[@]/%/.gz}" >SHA256SUMS

table="| Program | Size | .gz size |
| --- | ---: | ---: |"
for f in "${programs[@]}"; do
  table="$table
| \`$f\` | $(mb "$(size_of "$f")") | $(mb "$(size_of "$f.gz")") |"
done
echo "$table"
echo
cat SHA256SUMS
if [ -n "${GITHUB_STEP_SUMMARY:-}" ]; then
  {
    echo "### nocal programs (limit $(mb "$max_bytes") each)"
    echo
    echo "$table"
  } >>"$GITHUB_STEP_SUMMARY"
fi
