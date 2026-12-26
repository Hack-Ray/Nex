#!/bin/sh
# Collects what a nex package holds: nex, both workers with one .NET runtime, and licenses.
# Usage: package.sh <linux-x64 | win-x64> <nex binary> <new directory>
# Needs the .NET SDK, cargo and jq. The caller compresses the directory.
set -eu
rid=$1
nex=$2
out=$3
workers=$(cd "$(dirname "$0")/../../workers" && pwd)
parts=$out.parts
fail() { echo "package.sh: $1" >&2; exit 1; }
case $rid in
    linux-x64) exe= ;;
    win-x64) exe=.exe ;;
    *) fail "unknown runtime $rid" ;;
esac
rm -rf "$parts"
mkdir "$out"

for worker in SqlServer CSharp; do
    dotnet publish "$workers/Nex.$worker" --configuration Release --runtime "$rid" --self-contained true \
        -p:DebugType=None --output "$parts/$worker"
    # Both workers use the files of one folder, so none may need another version of a file.
    (cd "$parts/$worker" && find . -type f) >"$parts/files"
    while IFS= read -r file; do
        if [ -e "$out/$file" ] && ! cmp -s "$parts/$worker/$file" "$out/$file"; then
            fail "the workers need different versions of $file"
        fi
    done <"$parts/files"
    cp -R "$parts/$worker/." "$out/"
done
cp "$nex" "$out/nex$exe"
version=$(cargo pkgid --manifest-path "$workers/../Cargo.toml" -p nex-cli | tr -d '\r' | sed 's/.*[#@]//')
echo "$version" >"$out/VERSION"

# The notices come from the packages themselves. An unknown license stops the packaging.
cache=$(dotnet nuget locals global-packages --list | tr -d '\r' | sed 's/^[^:]*: *//' | tr '\\' /)
jq -r '.targets[] | to_entries[] | select(.value.runtime or .value.native) | .key' "$out"/nex-*-worker.deps.json |
    tr -d '\r' | sed '/^nex-/d; s/^runtimepack\.//' | sort -u >"$parts/packages"
[ -s "$parts/packages" ] || fail "no packages found"
while IFS=/ read -r id number; do
    package=$cache/$(echo "$id" | tr '[:upper:]' '[:lower:]')/$number
    notices=$out/licenses/$id
    mkdir -p "$notices"
    cp "$package"/*.nuspec "$notices/"
    grep -q '<license type="expression">MIT</license>' "$notices"/*.nuspec || fail "check the license of $id $number"
    for file in "$package"/LICENSE.TXT "$package"/THIRD-PARTY-NOTICES.TXT "$package"/ThirdPartyNotices.rtf; do
        [ ! -f "$file" ] || cp "$file" "$notices/"
    done
done <"$parts/packages"
# Some packages only name the license, so add its text below their own copyright notice.
permission=$(sed -n '/^Permission is hereby granted/,$p' "$out/licenses/System.Collections.Immutable/LICENSE.TXT")
[ -n "$permission" ] || fail "the text of the MIT license was not found"
for notices in "$out"/licenses/*; do
    [ ! -f "$notices/LICENSE.TXT" ] || continue
    copyright=$(sed -n 's:.*<copyright>\(.*\)</copyright>.*:\1:p' "$notices"/*.nuspec)
    [ -n "$copyright" ] || fail "no copyright notice in $notices"
    printf 'MIT License\n\n%s\n\n%s\n' "$copyright" "$permission" >"$notices/LICENSE.TXT"
done

find "$out" -type f -exec chmod 644 {} +
chmod 755 "$out/nex$exe" "$out"/nex-*-worker"$exe"
rm -rf "$parts"
