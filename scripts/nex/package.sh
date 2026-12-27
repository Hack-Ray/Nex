#!/bin/sh
# Collects what a nex package holds: nex, both workers with one .NET runtime, and licenses.
# Usage: package.sh <linux-x64 | win-x64> <nex binary> <new directory>
# Needs the .NET SDK, cargo and jq, for Linux also the package musl-dev. The caller compresses the directory.
set -eu
rid=$1
nex=$2
out=$3
licenses=$(cd "$(dirname "$0")/licenses" && pwd)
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
# Check each manifest separately. With set -e only the last command of a pipeline
# decides its status, so a failed jq or msbuild must not feed a successful sort.
for worker in nex-sql-worker nex-csharp-worker; do
    jq -e '.runtimeOptions | .tfm == "net10.0" and any(.includedFrameworks[];
        .name == "Microsoft.NETCore.App" and (.version | startswith("10.0.")))' \
        "$out/$worker.runtimeconfig.json" >/dev/null || fail "$worker must include .NET 10"
    jq -er '.targets[] | to_entries[] | select(.value.runtime or .value.native) | .key' \
        "$out/$worker.deps.json" >"$parts/$worker.packages" || fail "cannot read $worker dependencies"
done
cat "$parts"/nex-*-worker.packages | tr -d '\r' >"$parts/runtime"
sed '/^nex-/d; s/^runtimepack\.//' "$parts/runtime" | sort -u >"$parts/packages"
[ -s "$parts/packages" ] || fail "no packages found"
# The declarations of .NET are embedded in a worker, so no list of files names them.
dotnet msbuild "$workers/Nex.CSharp" -getItem:PackageDownload >"$parts/downloads.json"
jq -er '.Items.PackageDownload[] | "\(.Identity)/\(.Version | ltrimstr("[") | rtrimstr("]"))"' \
    "$parts/downloads.json" >"$parts/downloads"
tr -d '\r' <"$parts/downloads" >"$parts/embedded"
grep -q '^Microsoft.NETCore.App.Ref/' "$parts/embedded" || fail "the declarations of .NET were not found"
cat "$parts/embedded" >>"$parts/packages"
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
permission=$(sed -n '/^Permission is hereby granted/,$p' "$out/licenses/Microsoft.NETCore.App.Ref/LICENSE.TXT")
[ -n "$permission" ] || fail "the text of the MIT license was not found"
for notices in "$out"/licenses/*; do
    [ ! -f "$notices/LICENSE.TXT" ] || continue
    copyright=$(sed -n 's:.*<copyright>\(.*\)</copyright>.*:\1:p' "$notices"/*.nuspec)
    [ -n "$copyright" ] || fail "no copyright notice in $notices"
    printf 'MIT License\n\n%s\n\n%s\n' "$copyright" "$permission" >"$notices/LICENSE.TXT"
done

# The same for what is compiled into nex, without what only runs during the build. A package
# has the texts of all licenses it offers, or its texts are in the directory licenses here.
case $rid in
    linux-x64) target=x86_64-unknown-linux-musl ;;
    win-x64) target=x86_64-pc-windows-msvc ;;
esac
tab=$(printf '\t')
cargo metadata --format-version 1 --locked --manifest-path "$workers/../Cargo.toml" --filter-platform "$target" >"$parts/metadata"
cargo tree --locked --manifest-path "$workers/../Cargo.toml" -p nex-cli --target "$target" --edges normal \
    --prefix none --format '{p}' >"$parts/tree"
tr -d '\r' <"$parts/tree" | awk '{ print $1 " " substr($2, 2) }' | sort -u >"$parts/linked"
jq -r --rawfile linked "$parts/linked" '($linked | split("\n")) as $linked | .packages[] |
    select(.source and ("\(.name) \(.version)" | IN($linked[]))) |
    [.name, .version, .license, .manifest_path] | @tsv' "$parts/metadata" |
    tr -d '\r' | tr '\\' / >"$parts/crates"
for id in libsqlite3-sys pg_query ruff_python_parser; do
    grep -q "^$id$tab" "$parts/crates" || fail "the Rust package $id was not found"
done
notices=$out/licenses/nex
mkdir "$notices"
while IFS=$tab read -r id number license manifest; do
    case $license in
        MIT | "MIT OR Apache-2.0" | "Apache-2.0 OR MIT" | MIT/Apache-2.0 | "Unlicense OR MIT" | \
            "Zlib OR Apache-2.0 OR MIT") texts=MIT ;;
        Apache-2.0 | "Apache-2.0 OR BSL-1.0") texts=APACHE ;;
        "(MIT OR Apache-2.0) AND Unicode-3.0" | \
            "(MIT OR Apache-2.0) AND Unicode-DFS-2016") texts="MIT UNICODE" ;;
        *) fail "check the license $license of $id $number" ;;
    esac
    for text in $texts; do
        file=${manifest%/*}/LICENSE-$text
        [ -f "$file" ] || file=$file.md
        [ -f "$file" ] || file=${manifest%/*}/LICENSE
        [ -f "$file" ] || file=$licenses/$id-$number.txt
        # All parts of Ruff have the license of the whole, which its source package has.
        [ -f "$file" ] || file=$licenses/${id%%_*}-$number.txt
        [ -f "$file" ] || fail "no license text for $id $number"
        printf '==== %s %s ====\n\n' "$id" "$number"
        cat "$file"
        echo
    done
done <"$parts/crates" >"$notices/packages.txt"
printf '==== SQLite ====\n\nSQLite is in the public domain, see https://sqlite.org/copyright.html\n' >>"$notices/packages.txt"
# The standard library of Rust, and on Linux the C library.
cp "$(rustc --print sysroot | tr -d '\r' | tr '\\' /)/share/doc/rust/COPYRIGHT-library.html" "$notices/rust-library.html"
[ "$rid" != linux-x64 ] || cp /usr/share/doc/musl-dev/copyright "$notices/musl.txt"

find "$out" -type f -exec chmod 644 {} +
chmod 755 "$out/nex$exe" "$out"/nex-*-worker"$exe"
rm -rf "$parts"
