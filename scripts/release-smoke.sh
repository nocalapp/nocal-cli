#!/usr/bin/env bash
# Smoke test one built nocal program before it goes into a release.
#
#   scripts/release-smoke.sh PROGRAM VERSION [RUNNER...]
#
# RUNNER is an optional command to run the program with, like `arch -x86_64`
# for the macOS x64 program on an arm64 Mac.
#
# Checks, with no saved login and no network:
#   1. `--version` prints exactly VERSION (install.sh and `nocal update` run it
#      and compare the output),
#   2. `--help` exits 0, and `setup`, `update` and `completion` exist (their
#      own help prints): the installers run `nocal setup`, users run
#      `nocal update`, and setup installs completion,
#   3. `setup --json` exits 0 with an empty config folder and no terminal,
#   4. `completion bash` exits 0 and prints a script.
set -euo pipefail

program=${1:?usage: scripts/release-smoke.sh PROGRAM VERSION [RUNNER...]}
want=${2:?usage: scripts/release-smoke.sh PROGRAM VERSION [RUNNER...]}
shift 2
name=$(basename "$program")

# A fresh config folder: the smoke test must not read or write a real login.
NOCAL_CONFIG_DIR=$(mktemp -d)
export NOCAL_CONFIG_DIR
export NO_COLOR=1

got=$("$@" "$program" --version | tr -d '\r')
if [ "$got" != "$want" ]; then
  echo "::error::$name --version printed '$got', not '$want'."
  exit 1
fi
echo "$name --version: $got"

"$@" "$program" --help >/dev/null
echo "$name --help: ok"

# An unknown command with --help may print the top-level help and exit 0, so
# check that the help is the command's own.
for cmd in setup update completion; do
  help=$("$@" "$program" "$cmd" --help 2>&1 | tr -d '\r') || true
  if ! printf '%s\n' "$help" | grep -q "^Usage: nocal $cmd"; then
    echo "::error::$name has no $cmd command."
    exit 1
  fi
  echo "$name $cmd --help: ok"
done

if ! "$@" "$program" setup --json </dev/null >/dev/null; then
  echo "::error::$name setup --json failed with an empty config folder."
  exit 1
fi
echo "$name setup --json: ok"

script=$("$@" "$program" completion bash)
if [ -z "$script" ]; then
  echo "::error::$name completion bash printed nothing."
  exit 1
fi
echo "$name completion bash: ok"
