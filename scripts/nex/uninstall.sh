#!/bin/sh
# Removes nex, its workers and their .NET runtime. Project .nex directories are kept.
#   curl -fsSL https://github.com/Hack-Ray/Nex/releases/latest/download/uninstall.sh | sh
set -eu

root=$HOME/.local/share/nex
if [ -d "$root" ]; then
    exec 9>"$root/lock"
    flock -n 9 || {
        echo "nex: another install or uninstall is running; nothing was removed" >&2
        exit 1
    }
fi
rm -f "$HOME/.local/bin/nex" "$HOME"/.local/bin/.nex.new.*
rm -rf "$root/versions"
rm -f "$root/lock"
# Keeps the directory when something else is in it.
rmdir "$root" 2>/dev/null || :
echo "Uninstalled nex. Project .nex directories were kept."
