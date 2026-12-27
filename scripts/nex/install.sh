#!/bin/sh
# Installs or updates nex, its workers and their .NET runtime for the current user. No root needed.
#   curl -fsSL https://github.com/Hack-Ray/Nex/releases/latest/download/install.sh | sh
# The files go to ~/.local/share/nex, and ~/.local/bin/nex is a link to them.
# Optional environment variables:
#   NEX_VERSION  install a specific release tag, for example v0.1.0
#   NEX_DIST     install from a local directory holding the archive and SHA256SUMS
set -eu

main() {
    if [ "$(uname -s)-$(uname -m)" != Linux-x86_64 ]; then
        echo "nex: no prebuilt package for $(uname -s) $(uname -m); only Linux x86_64 is supported" >&2
        exit 1
    fi
    if ! command -v flock >/dev/null; then
        echo "nex: the installer needs the flock command, usually from the package util-linux; nothing was installed" >&2
        exit 1
    fi
    archive=nex-x86_64-unknown-linux-musl.tar.gz
    install_dir=$HOME/.local/bin
    root=$HOME/.local/share/nex
    versions=$root/versions
    if [ -L "$versions" ]; then
        echo "nex: $versions is a link, but old versions in it get deleted; remove the link and retry. $root itself may be a link" >&2
        exit 1
    fi
    link=$install_dir/.nex.new.$$
    staged=
    work=$(mktemp -d)
    trap 'rm -rf "$work"; rm -f "$link"; if [ -n "$staged" ]; then rm -rf "$staged"; fi' EXIT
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
        # Only plain files and directories, and none outside the target.
        tar -tvzf "$archive" >list
        if grep -Eq '^[^-d]|[ /]\.\.(/|$)| /' list; then
            echo "nex: $archive has unexpected entries; nothing was installed" >&2
            exit 1
        fi
    )

    mkdir -p "$install_dir" "$versions"
    if [ -d "$install_dir/nex" ]; then
        echo "nex: $install_dir/nex is a directory; move it away and retry" >&2
        exit 1
    fi
    # The system drops the lock when this script ends, however it ends.
    exec 9>"$root/lock"
    flock -n 9 || {
        echo "nex: another install or uninstall is running; nothing was installed" >&2
        exit 1
    }
    # Every install gets a new directory, so the present one stays complete until the end.
    staged=$(mktemp -d "$versions/nex.XXXXXX")
    tar -xozf "$work/$archive" -C "$staged"
    for name in nex nex-sql-worker nex-csharp-worker; do
        if [ ! -x "$staged/$name" ]; then
            echo "nex: $archive has no $name; nothing was installed" >&2
            exit 1
        fi
    done
    chmod 755 "$staged"

    # Replacing the link switches nex and the workers in one step.
    ln -s "$staged/nex" "$link"
    installed=$staged
    # From here on an interruption must not remove what the link may already point to.
    staged=
    mv -f "$link" "$install_dir/nex" || {
        rm -rf "$installed"
        exit 1
    }
    # What is left are older versions and remains of interrupted installs. A scan holds a lock
    # on the VERSION of its workers, so a version in use stays until the next install.
    for old in "$versions"/nex.??????; do
        if [ "$old" = "$installed" ] || [ -L "$old" ]; then
            continue
        elif [ -f "$old/VERSION" ]; then
            flock -n "$old/VERSION" rm -rf "$old"
        else
            rm -rf "$old"
        fi || echo "nex: $old is still in use or cannot be removed; the next install tries again" >&2
    done
    rm -f "$install_dir"/.nex.new.*

    echo "Installed $install_dir/nex"
    case ":$PATH:" in
        *":$install_dir:"*) echo "Run: nex init" ;;
        *) echo "Add $install_dir to PATH, then run: nex init" ;;
    esac
}

main
