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
#   2. `--help` exits 0,
#   3. `completion bash` exits 0 and prints a script, when the program has a
#      completion command (the Rust CLI does not have it yet: then it is skipped).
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

help=$("$@" "$program" --help | tr -d '\r')
echo "$name --help: ok"

# Commander-style help lists each command at the start of an indented line.
if printf '%s\n' "$help" | grep -Eq '^ +completion( |$)'; then
  script=$("$@" "$program" completion bash)
  if [ -z "$script" ]; then
    echo "::error::$name completion bash printed nothing."
    exit 1
  fi
  echo "$name completion bash: ok"
else
  echo "::notice::$name has no completion command yet, so completion bash was not run."
fi
