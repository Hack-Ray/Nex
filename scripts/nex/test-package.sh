#!/bin/sh
# Run with sh scripts/nex/test-package.sh. No SDK, network or real package cache needed.
set -eu
scripts=$(cd "$(dirname "$0")" && pwd)
root=$(mktemp -d)
trap 'rm -rf "$root"' EXIT
cd "$root"
export PATH="$root:$PATH"
cat >cargo <<'EOF'
#!/bin/sh
[ "$1" = pkgid ] || exit 1
echo nex-cli@0.1.0
EOF
cat >dotnet <<'EOF'
#!/bin/sh
set -eu
case $1 in
    publish)
        case $2 in *SqlServer) name=nex-sql-worker ;; *) name=nex-csharp-worker ;; esac
        for out do :; done
        mkdir -p "$out"
        echo '{"runtimeOptions":{"tfm":"net10.0","includedFrameworks":[{"name":"Microsoft.NETCore.App","version":"10.0.1"}]}}' >"$out/$name.runtimeconfig.json"
        echo '{"targets":{"net10.0":{"Example/1.0.0":{"runtime":{}}}}}' >"$out/$name.deps.json"
        case "$scenario/$name" in
            old/nex-csharp-worker) echo '{"runtimeOptions":{"tfm":"net8.0"}}' >"$out/$name.runtimeconfig.json" ;;
            broken/nex-sql-worker) echo 'invalid' >"$out/$name.deps.json" ;;
        esac ;;
    nuget) echo "global-packages: $PWD/cache" ;;
    msbuild)
        echo '{"Items":{"PackageDownload":[{"Identity":"Microsoft.NETCore.App.Ref","Version":"[8.0.34]"}]}}'
        [ "$scenario" != partial ] || { echo "incomplete manifest" >&2; exit 42; } ;;
    *) exit 1 ;;
esac
EOF
chmod +x dotnet cargo
mkdir -p cache/example/1.0.0 cache/microsoft.netcore.app.ref/8.0.34
echo '<license type="expression">MIT</license>' >cache/example/1.0.0/example.nuspec
echo '<license type="expression">Unknown</license>' >cache/microsoft.netcore.app.ref/8.0.34/ref.nuspec
reject() {
    result=0
    scenario=$1 sh "$scripts/package.sh" linux-x64 cargo "$1" >log 2>&1 || result=$?
    if [ "$result" -eq 0 ] || ! grep -Fq "$2" log; then
        cat log >&2
        echo "Expected rejection of $1 ($2), got $result" >&2
        exit 1
    fi
}
reject old 'nex-csharp-worker must include .NET 10'
reject broken 'cannot read nex-sql-worker dependencies'
reject partial 'incomplete manifest'
[ "$result" -eq 42 ]
reject unknown 'check the license of Microsoft.NETCore.App.Ref 8.0.34'
