#!/bin/sh
# Removes nex, its workers and their .NET runtime. Project .nex directories are kept.
#   curl -fsSL https://github.com/Hack-Ray/Nex/releases/latest/download/uninstall.sh | sh
set -eu

root=$HOME/.local/share/nex
versions=$root/versions
if [ -L "$versions" ]; then
    echo "nex: $versions is a link, and nex did not make it; remove the link and retry. Nothing was removed" >&2
    exit 1
fi
if ! command -v flock >/dev/null; then
    echo "nex: without the flock command nobody can tell whether nex is in use; a running scan or install will fail" >&2
elif [ -d "$root" ]; then
    exec 9>"$root/lock"
    flock -n 9 || {
        echo "nex: another install or uninstall is running; nothing was removed" >&2
        exit 1
    }
    for version in "$versions"/nex.??????; do
        # A scan holds a lock on the VERSION of its workers.
        if [ -f "$version/VERSION" ] && ! flock -n "$version/VERSION" true; then
            echo "nex: a scan is running; nothing was removed. Retry when it has finished" >&2
            exit 1
        fi
    done
fi
rm -f "$HOME/.local/bin/nex" "$HOME"/.local/bin/.nex.new.*
for version in "$versions"/nex.??????; do
    [ -L "$version" ] || rm -rf "$version"
done
rm -f "$root/lock"
# Keeps the directories when something else is in them.
rmdir "$versions" 2>/dev/null || :
rmdir "$root" 2>/dev/null || :
echo "Uninstalled nex. Project .nex directories were kept."
