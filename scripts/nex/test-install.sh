#!/bin/sh
# Exercises install.sh and uninstall.sh against a local package, inside a throwaway HOME.
# Usage: test-install.sh <directory with the archive and SHA256SUMS>
set -eu
dist=$(cd "$1" && pwd)
scripts=$(cd "$(dirname "$0")" && pwd)
root=$(mktemp -d)
trap 'rm -rf "$root"' EXIT
fail() { echo "FAILED: $1" >&2; exit 1; }
export HOME="$root/home"
mkdir -p "$HOME" "$root/bad" "$root/project/.git"

cp "$dist/nex-x86_64-unknown-linux-musl.tar.gz" "$dist/SHA256SUMS" "$root/bad/"
echo tampered >>"$root/bad/nex-x86_64-unknown-linux-musl.tar.gz"
if NEX_DIST="$root/bad" sh <"$scripts/install.sh"; then fail "tampered package must be rejected"; fi
[ ! -e "$HOME/.local/bin/nex" ] || fail "tampered package must not be installed"

NEX_DIST=$dist sh <"$scripts/install.sh"
NEX_DIST=$dist sh <"$scripts/install.sh"
[ "$(ls -A "$HOME/.local/bin")" = nex ] || fail "only nex may be left in the install directory"
(cd "$root/project" && "$HOME/.local/bin/nex" init --json) | grep -q '"created":true' || fail "installed nex must initialize a project"

sh <"$scripts/uninstall.sh"
sh <"$scripts/uninstall.sh"
[ ! -e "$HOME/.local/bin/nex" ] || fail "nex must be removed"
[ -f "$root/project/.nex/config.toml" ] || fail "project data must be kept"
echo "Install, update and uninstall passed."
