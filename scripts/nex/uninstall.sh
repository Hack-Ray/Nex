#!/bin/sh
# Removes nex from ~/.local/bin. Project .nex directories are kept.
#   curl -fsSL https://github.com/Hack-Ray/Nex/releases/latest/download/uninstall.sh | sh
set -eu

rm -f "$HOME/.local/bin/nex"
echo "Uninstalled nex. Project .nex directories were kept."
