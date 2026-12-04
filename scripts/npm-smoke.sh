#!/usr/bin/env bash
# Smoke test the npm packages before they are published (macOS and Linux).
#
#   scripts/npm-smoke.sh OUT VERSION
#
# OUT is the folder scripts/npm-packages.mjs wrote. A small registry on
# 127.0.0.1 (scripts/npm-local-registry.mjs) serves its tarballs, so npm
# installs them as from npmjs.com: it picks the platform package by "os"
# and "cpu". Nothing comes from the real registry, and npm's cache, config
# and global folder are temp folders. Checks:
#   1. `npm install -g --prefix <tmp> @nocal/cli` puts the program in
#      @nocal/cli/node_modules/@nocal/cli-<os>-<cpu>/, and the npm bin shim
#      runs it: scripts/release-smoke.sh (--version, --help, setup --json,
#      completion) through the shim,
#   2. the shim passes on the exit code (whoami with no login exits 3),
#   3. `nocal update --json` sees an npm install (method "npm"),
#   4. npx runs it, and nocal knows it runs from npx (setup --json lists the
#      npm install command; update refuses),
#   5. with optional dependencies turned off (in a project), the launcher
#      says how to fix it.
set -euo pipefail

out=${1:?usage: scripts/npm-smoke.sh OUT VERSION}
version=${2:?usage: scripts/npm-smoke.sh OUT VERSION}
here=$(cd "$(dirname "$0")" && pwd)
out=$(cd "$out" && pwd)

tmp=$(mktemp -d)
registry_pid=""
cleanup() {
  if [ -n "$registry_pid" ]; then kill "$registry_pid" 2>/dev/null || true; fi
  rm -rf "$tmp"
}
trap cleanup EXIT

fail() {
  echo "::error::$1"
  exit 1
}

node "$here/npm-local-registry.mjs" "$out" >"$tmp/registry.out" &
registry_pid=$!
disown "$registry_pid"
for _ in $(seq 1 50); do
  [ -s "$tmp/registry.out" ] && break
  sleep 0.1
done
registry=$(head -n 1 "$tmp/registry.out")
[ -n "$registry" ] || fail "The local registry did not start."
echo "Local registry: $registry"

# npm reads no user or global config (no tokens), and writes only in $tmp.
# Drop npm settings from the environment first (setup-node sets
# NPM_CONFIG_USERCONFIG, for one).
while IFS= read -r name; do
  unset "$name"
done < <(env | grep -i '^npm_config_' | cut -d= -f1)
: >"$tmp/npmrc"
: >"$tmp/global-npmrc"
export npm_config_registry="$registry"
export npm_config_userconfig="$tmp/npmrc"
export npm_config_globalconfig="$tmp/global-npmrc"
export npm_config_cache="$tmp/cache"
export npm_config_audit=false
export npm_config_fund=false
export npm_config_update_notifier=false
# nocal: a fresh config folder, no colour, and not counted as an AI agent's
# run (update and setup refuse those).
export NOCAL_CONFIG_DIR="$tmp/config"
export NO_COLOR=1
export NOCAL_AGENT=0
export NOCAL_UPDATE_SITE="$registry"
mkdir -p "$NOCAL_CONFIG_DIR"

case "$(uname -s)" in
  Darwin) os=darwin ;;
  Linux) os=linux ;;
  *) fail "npm-smoke.sh runs on macOS and Linux only." ;;
esac
cpu=$(node -p 'process.arch')

# 1. A global install, and the release smoke test through the npm bin shim.
npm install -g --prefix "$tmp/prefix" "@nocal/cli@$version" >/dev/null
shim="$tmp/prefix/bin/nocal"
[ -e "$shim" ] || fail "npm did not write the nocal bin shim."
program="$tmp/prefix/lib/node_modules/@nocal/cli/node_modules/@nocal/cli-$os-$cpu/bin/nocal"
[ -x "$program" ] || fail "The program is not at $program, or can't run."
echo "Installed: $program"
"$here/release-smoke.sh" "$shim" "$version"

# 2. The exit code: whoami with no login exits 3.
set +e
"$shim" whoami >/dev/null 2>&1
code=$?
set -e
[ "$code" -eq 3 ] || fail "nocal whoami through the shim exited $code, not 3."
echo "exit code through the shim: ok"

# 3. An npm install: update names npm.
got=$("$shim" update --json)
case "$got" in
  *'"method":"npm"'*) echo "update sees npm: ok" ;;
  *) fail "nocal update --json from npm said: $got" ;;
esac

# 4. npx: setup without a terminal lists the npm install, and update refuses.
# Run npx from an empty folder: in a checkout of this repo, npx would find
# the package.json there instead.
export npm_config_cache="$tmp/npx-cache"
cd "$tmp"
got=$(npx --yes "@nocal/cli@$version" setup --json </dev/null)
case "$got" in
  *"npm install -g @nocal/cli@$version"*) echo "setup from npx: ok" ;;
  *) fail "nocal setup --json from npx said: $got" ;;
esac
set +e
got=$(npx --yes "@nocal/cli@$version" update --json 2>&1)
code=$?
set -e
case "$got" in
  *update_failed*npx*) [ "$code" -ne 0 ] || fail "nocal update from npx exited 0." ;;
  *) fail "nocal update --json from npx said: $got" ;;
esac
echo "update from npx: ok"
export npm_config_cache="$tmp/cache"

# 5. No platform package: the launcher says how to fix it. (npm installs
# optional dependencies for -g even with --omit=optional, so use a project.)
mkdir -p "$tmp/project"
cd "$tmp/project"
echo '{"name":"smoke","private":true}' >package.json
npm install --omit=optional "@nocal/cli@$version" >/dev/null
[ ! -e "node_modules/@nocal/cli-$os-$cpu" ] || fail "npm installed the platform package with --omit=optional."
set +e
got=$(node_modules/.bin/nocal --version 2>&1)
code=$?
set -e
[ "$code" -eq 1 ] || fail "The launcher exited $code without its program, not 1."
case "$got" in
  *"--omit=optional"*"install.sh"*) echo "launcher without its program: ok" ;;
  *) fail "The launcher without its program said: $got" ;;
esac
