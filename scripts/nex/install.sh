#!/bin/sh
# Installs or updates nex in ~/.local/bin. No root needed.
#   curl -fsSL https://github.com/Hack-Ray/Nex/releases/latest/download/install.sh | sh
# Optional environment variables:
#   NEX_VERSION  install a specific release tag, for example v0.1.0
#   NEX_DIST     install from a local directory holding the archive and SHA256SUMS
set -eu

main() {
    if [ "$(uname -s)-$(uname -m)" != Linux-x86_64 ]; then
        echo "nex: no prebuilt package for $(uname -s) $(uname -m); only Linux x86_64 is supported" >&2
        exit 1
    fi
    archive=nex-x86_64-unknown-linux-musl.tar.gz
    install_dir=$HOME/.local/bin
    staged=$install_dir/.nex.new.$$
    work=$(mktemp -d)
    trap 'rm -rf "$work"; rm -f "$staged"' EXIT
    trap 'exit 1' HUP INT TERM

    if [ -n "${NEX_DIST:-}" ]; then
        cp "$NEX_DIST/$archive" "$NEX_DIST/SHA256SUMS" "$work/"
    else
        releases=https://github.com/Hack-Ray/Nex/releases
        if [ -n "${NEX_VERSION:-}" ]; then
            base=$releases/download/$NEX_VERSION
        else
            base=$releases/latest/download
        fi
        for name in "$archive" SHA256SUMS; do
            curl -fsSL --proto '=https' "$base/$name" -o "$work/$name"
        done
    fi

    (
        cd "$work"
        grep -E "^[0-9a-f]{64}  $archive\$" SHA256SUMS >expected || {
            echo "nex: SHA256SUMS has no entry for $archive" >&2
            exit 1
        }
        sha256sum -c expected >/dev/null 2>&1 || {
            echo "nex: checksum mismatch for $archive; nothing was installed" >&2
            exit 1
        }
        tar -xzf "$archive" nex
    )

    mkdir -p "$install_dir"
    if [ -d "$install_dir/nex" ]; then
        echo "nex: $install_dir/nex is a directory; move it away and retry" >&2
        exit 1
    fi
    # Rename within one directory so an interrupted update keeps the old binary.
    cp "$work/nex" "$staged"
    chmod 755 "$staged"
    mv -f "$staged" "$install_dir/nex"

    echo "Installed $install_dir/nex"
    case ":$PATH:" in
        *":$install_dir:"*) echo "Run: nex init" ;;
        *) echo "Add $install_dir to PATH, then run: nex init" ;;
    esac
}

main
