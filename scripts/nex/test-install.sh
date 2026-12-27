#!/bin/sh
# Exercises install.sh and uninstall.sh against a local package, inside a throwaway HOME.
# Usage: test-install.sh <directory with the archive and SHA256SUMS> [worker]
# The worker is one that needs an installed .NET. It must not start, which proves that the
# scans below use only what the package brings.
set -eu
dist=$(cd "$1" && pwd)
scripts=$(cd "$(dirname "$0")" && pwd)
root=$(mktemp -d)
trap 'rm -rf "$root"' EXIT
fail() { echo "FAILED: $1" >&2; exit 1; }
if [ -n "${2:-}" ]; then
    [ -x "$2" ] || fail "$2 is not a program"
    if echo '{"type":"hello","protocol":1}' | "$2" 2>/dev/null | grep -q hello; then fail "this machine has .NET"; fi
fi
unset NEX_SQL_WORKER NEX_CSHARP_WORKER
# Names of users have spaces and other scripts.
export HOME="$root/home 安裝 é"
mkdir -p "$HOME" "$root/bad" "$root/project/.git"

cp "$dist/nex-x86_64-unknown-linux-musl.tar.gz" "$dist/SHA256SUMS" "$root/bad/"
echo tampered >>"$root/bad/nex-x86_64-unknown-linux-musl.tar.gz"
if NEX_DIST="$root/bad" sh <"$scripts/install.sh" 2>"$root/error"; then fail "tampered package must be rejected"; fi
grep -q 'checksum mismatch' "$root/error" || fail "tampered package must be rejected by its checksum"
[ ! -e "$HOME/.local/bin/nex" ] || fail "tampered package must not be installed"

mkdir -p "$HOME/.local/bin/nex"
if NEX_DIST=$dist sh <"$scripts/install.sh" 2>/dev/null; then fail "a directory named nex must be reported"; fi
rmdir "$HOME/.local/bin/nex"

NEX_DIST=$dist sh <"$scripts/install.sh"
NEX_DIST=$dist sh <"$scripts/install.sh"
[ "$(ls -A "$HOME/.local/bin")" = nex ] || fail "only nex may be left in the install directory"
(cd "$root/project" && "$HOME/.local/bin/nex" init --json) | grep -q '"created":true' || fail "installed nex must initialize a project"

# A table, a procedure that writes it, C# that executes it, and a caller in another project.
nex="$HOME/.local/bin/nex"
share="$HOME/.local/share/nex"
mkdir -p "$root/db" "$root/project/Shop" "$root/project/Tools"
cat >"$root/db/orders.sql" <<'SQL'
CREATE TABLE dbo.Orders (Id int, Total money)
GO
CREATE PROCEDURE dbo.SaveOrder AS UPDATE dbo.Orders SET Total = 1
SQL
cat >"$root/project/Shop/Shop.csproj" <<'XML'
<Project Sdk="Microsoft.NET.Sdk">
  <PropertyGroup><TargetFramework>net8.0</TargetFramework></PropertyGroup>
</Project>
XML
cat >"$root/project/Shop/OrderService.cs" <<'CS'
using System.Data;
using System.Data.SqlClient;
namespace Shop
{
    public class OrderService
    {
        public void Save(SqlConnection connection)
        {
            var command = new SqlCommand("dbo.SaveOrder", connection);
            command.CommandType = CommandType.StoredProcedure;
            command.ExecuteNonQuery();
        }
    }
}
CS
cat >"$root/project/Tools/Tools.csproj" <<'XML'
<Project Sdk="Microsoft.NET.Sdk">
  <PropertyGroup><TargetFramework>net8.0</TargetFramework></PropertyGroup>
  <ItemGroup>
    <ProjectReference Include="../Shop/Shop.csproj" />
    <Reference Include="Library"><HintPath>Library.dll</HintPath></Reference>
  </ItemGroup>
</Project>
XML
# Any library will do. The worker reads it.
cp "$share"/versions/*/nex-sql-worker.dll "$root/project/Tools/Library.dll"
cat >"$root/project/Tools/Checkout.cs" <<'CS'
namespace Tools { public class Checkout { public void Submit() => new Shop.OrderService().Save(null); } }
CS
(cd "$root/project" && "$nex" add ../db --as db --allow-external && "$nex" bind local db) >/dev/null

mkdir "$root/tmp"
export TMPDIR="$root/tmp"

# The installed nex must analyze both languages, whatever was tried before.
healthy() {
    # New content, so that no earlier result can answer.
    echo "-- $1" >>"$root/db/orders.sql"
    echo "// $1" >>"$root/project/Tools/Checkout.cs"
    # Settings for another .NET must not reach the workers.
    (cd "$root/project" && DOTNET_ROOT=/nowhere DOTNET_STARTUP_HOOKS=/nowhere/hook.dll \
        "${2:-$nex}" scan --json) >"$root/report" || fail "$1: scan failed"
    grep -q '"gaps":\[\]' "$root/report" || fail "$1: unexpected gaps in $(cat "$root/report")"
    if grep -q '"analyzed":0' "$root/report"; then fail "$1: a worker did not run"; fi
    (cd "$root/project" && "$nex" refs db::dbo.Orders --depth 3) >"$root/refs" || fail "$1: query failed"
    for relation in 'dbo:saveorder.*WRITES' 'Shop.OrderService.Save(.*EXECUTES' 'Tools.Checkout.Submit.*CALLS'; do
        grep -q "$relation" "$root/refs" || fail "$1: no $relation in $(cat "$root/refs")"
    done
    [ "$(ls -A "$share")" = "$(printf 'lock\nversions')" ] || fail "$1: remains in $share"
    [ "$(ls -A "$share/versions" | wc -l)" -eq 1 ] || fail "$1: more than one version is left"
    [ "$(ls -A "$HOME/.local/bin")" = nex ] || fail "$1: remains in ~/.local/bin"
    [ -z "$(ls -A "$root/tmp")" ] || fail "$1: remains in the temporary directory"
}
healthy "after a reinstall"
for file in Microsoft.SqlServer.TransactSql.ScriptDom/LICENSE.TXT Microsoft.NETCore.App.Ref/LICENSE.TXT System.Collections.Immutable/LICENSE.TXT System.Reflection.Metadata/LICENSE.TXT nex/packages.txt nex/rust-library.html nex/musl.txt; do
    [ -s "$share"/versions/*/licenses/$file ] || fail "licenses/$file is missing"
done

# The libraries of the workers are in the directory of .NET, but are not a part of it. So a
# project that uses Roslyn without a reference has an unknown type here, like with any worker.
mkdir -p "$root/other/.git"
cat >"$root/other/Tree.cs" <<'CS'
class Tree
{
    void GetRoot() { }
    void Read(Microsoft.CodeAnalysis.SyntaxTree tree) => tree.GetRoot();
}
CS
(cd "$root/other" && "$nex" init >/dev/null && "$nex" scan --json) >"$root/report" || fail "the other project cannot be scanned"
grep -q '"unresolved_call"' "$root/report" || fail "Roslyn must not count as a part of .NET: $(cat "$root/report")"

ln -s "$nex" "$root/nex-link"
healthy "started by a link" "$root/nex-link"

# Workers of another version are reported, and the snapshot stays. The text has the same length.
before=$(cksum <"$root/project/.nex/index.db")
version=$(cat "$share"/versions/*/VERSION)
other=$(printf %s "$version" | tr 0-9 1-90)
LC_ALL=C sed -i "s/$version/$other/g" "$share"/versions/*/nex-csharp-worker.dll
if (cd "$root/project" && "$nex" scan) >/dev/null 2>"$root/error"; then fail "a worker of another version must be rejected"; fi
grep -q "version $other but this is nex $version" "$root/error" || fail "unclear message: $(cat "$root/error")"
[ "$(cksum <"$root/project/.nex/index.db")" = "$before" ] || fail "a rejected worker must not change the snapshot"
NEX_DIST=$dist sh <"$scripts/install.sh" >/dev/null
healthy "after a repair"

# A worker that cannot load one of its libraries must not blame the file that needed it.
unchanged() {
    [ "$(cksum <"$root/$folder/.nex/index.db")" = "$before" ] || fail "$1: the index has changed"
}
# The last one is needed by both workers, so it takes a project without C# to see the other.
mkdir -p "$root/scripts/.git"
echo 'CREATE TABLE dbo.Orders (Id int)' >"$root/scripts/orders.sql"
(cd "$root/scripts" && "$nex" init && "$nex" scan) >/dev/null || fail "scripts alone cannot be scanned"
for library in System.Runtime.Numerics System.Xml.ReaderWriter System.IO.MemoryMappedFiles System.Text.RegularExpressions; do
    folder=project
    [ "$library" != System.Text.RegularExpressions ] || folder=scripts
    before=$(cksum <"$root/$folder/.nex/index.db")
    file=$(echo "$share"/versions/*/$library.dll)
    mv "$file" "$root/library"
    if (cd "$root/$folder" && "$nex" scan) >/dev/null 2>&1; then fail "scan without $library"; fi
    unchanged "scan without $library"
    echo damaged >"$file"
    if (cd "$root/$folder" && "$nex" scan) >/dev/null 2>"$root/error"; then fail "scan with a damaged $library"; fi
    grep -q 'a library that belongs to nex cannot be loaded' "$root/error" || fail "unclear message: $(cat "$root/error")"
    unchanged "scan with a damaged $library"
    mv "$root/library" "$file"
done
folder=project
healthy "after damaged libraries"

# A worker that has started, but gets its files only when the test says so.
cat >"$root/slow" <<'SH'
#!/bin/sh
{
    IFS= read -r hello
    printf '%s\n' "$hello"
    : >"$SLOW/started"
    until [ -e "$SLOW/go" ]; do sleep 0.1; done
    cat
} | "$SLOW_WORKER"
SH
chmod +x "$root/slow"
slow_scan() {
    rm -f "$root/started" "$root/go"
    echo "-- $1" >>"$root/db/orders.sql"
    echo "// $1" >>"$root/project/Tools/Checkout.cs"
    before=$(cksum <"$root/project/.nex/index.db")
    old=$(dirname "$(readlink "$nex")")
    (cd "$root/project" && SLOW=$root SLOW_WORKER=$old/$3 exec env "$2=$root/slow" "$nex" scan --json) >"$root/report" 2>"$root/error" &
    scan=$!
    until [ -e "$root/started" ]; do
        kill -0 "$scan" 2>/dev/null || fail "$1: the scan ended early: $(cat "$root/error")"
        sleep 0.1
    done
}
# An update keeps the version that a scan uses, and nex is not removed meanwhile.
slow_scan "during a scan" NEX_SQL_WORKER nex-sql-worker
NEX_DIST=$dist sh <"$scripts/install.sh" >/dev/null 2>"$root/output"
grep -q "$old is still in use" "$root/output" || fail "unclear message: $(cat "$root/output")"
[ "$(readlink "$nex")" != "$old/nex" ] || fail "the update must be installed during a scan"
diff -r "$old" "$(dirname "$(readlink "$nex")")" >/dev/null || fail "the version in use must stay complete"
if sh <"$scripts/uninstall.sh" >/dev/null 2>"$root/output"; then fail "uninstall during a scan"; fi
grep -q 'a scan is running' "$root/output" || fail "unclear message: $(cat "$root/output")"
[ -x "$nex" ] && [ -x "$old/nex-csharp-worker" ] || fail "a refused uninstall must not remove anything"
: >"$root/go"
wait "$scan" || fail "a scan must survive an update: $(cat "$root/error")"
grep -q '"gaps":\[\]' "$root/report" || fail "a scan must be complete after an update: $(cat "$root/report")"
NEX_DIST=$dist sh <"$scripts/install.sh" >/dev/null
healthy "after an update during a scan"
# When the files go away in spite of that, nothing is published.
gone() {
    slow_scan "without $3" "$1" "$2"
    rm "$old/$3"
    : >"$root/go"
    if wait "$scan"; then fail "a scan that loses $3 must fail: $(cat "$root/report")"; fi
    unchanged "a scan that loses $3"
    NEX_DIST=$dist sh <"$scripts/install.sh" >/dev/null
    healthy "after a scan that lost $3"
}
gone NEX_CSHARP_WORKER nex-csharp-worker System.Runtime.Numerics.dll
gone NEX_CSHARP_WORKER nex-csharp-worker System.Xml.ReaderWriter.dll
gone NEX_SQL_WORKER nex-sql-worker System.Collections.Immutable.dll
gone NEX_SQL_WORKER nex-sql-worker nex-csharp-worker

# Failed updates leave the installed version alone.
present=$(readlink "$nex")
update_fails() {
    if NEX_DIST=$2 PATH="$shims:$PATH" sh <"$scripts/install.sh" >/dev/null 2>"$root/error"; then fail "$1: update must fail"; fi
    [ -z "$3" ] || grep -q "$3" "$root/error" || fail "$1: unclear message: $(cat "$root/error")"
    [ "$(readlink "$nex")" = "$present" ] || fail "$1: another version was installed"
    healthy "$1"
    shims=/nowhere
}
shims=/nowhere
# A program that stands in for one the installer uses, until the next update.
shim() {
    shims=$(mktemp -d "$root/shims.XXXXXX")
    printf '#!/bin/sh\n%s\n' "$2" >"$shims/$1"
    chmod +x "$shims/$1"
}
seal() { (cd "$root/bad" && sha256sum -- *.tar.gz >SHA256SUMS); }
update_fails "damaged download" "$root/bad" 'checksum mismatch'
update_fails "missing download" "$root/nowhere" 'nowhere'
package="$root/package"
mkdir "$package"
tar -xzf "$dist/nex-x86_64-unknown-linux-musl.tar.gz" -C "$package"
# Packages that are not what they should be, but have the right checksum.
repack() { tar -czf "$root/bad/nex-x86_64-unknown-linux-musl.tar.gz" -C "$package" "$@" && seal; }
for name in nex nex-sql-worker nex-csharp-worker; do
    repack --exclude "./$name" .
    update_fails "package without $name" "$root/bad" "has no $name;"
done
ln -s /etc "$package/link"
repack .
rm "$package/link"
update_fails "package with a link" "$root/bad" 'unexpected entries'
repack -P --transform 's,VERSION,../../../escaped,' VERSION
update_fails "package with a file outside" "$root/bad" 'unexpected entries'
[ ! -e "$HOME/.local/escaped" ] || fail "a file was written outside"
head -c 20000000 "$dist/nex-x86_64-unknown-linux-musl.tar.gz" >"$root/bad/nex-x86_64-unknown-linux-musl.tar.gz"
seal
update_fails "package that ends early" "$root/bad" ''
# Unpacks, but not everything, and then stops.
tar=$(command -v tar)
stop_unpacking() {
    shim tar "case \$1 in -x*) \"$tar\" \"\$@\"; rm \"\$4/libcoreclr.so\"; $1; exit 2;; esac; exec \"$tar\" \"\$@\""
}
stop_unpacking 'echo "No space left on device" >&2'
update_fails "full disk" "$dist" 'No space left'
for signal in INT TERM HUP; do
    stop_unpacking "kill -$signal \$PPID"
    update_fails "interrupted by $signal" "$dist" ''
done
shim ln 'echo "no links here" >&2; exit 1'
update_fails "no link" "$dist" 'no links here'
shim mv 'echo "cannot switch" >&2; exit 1'
update_fails "no switch" "$dist" 'cannot switch'
# Holds the lock itself, so ending it is enough to free the lock.
(exec 9>"$share/lock"; flock 9; : >"$root/locked"; exec sleep 60) &
holder=$!
until [ -e "$root/locked" ]; do sleep 0.1; done
update_fails "second install" "$dist" 'another install'
if sh <"$scripts/uninstall.sh" >/dev/null 2>&1; then fail "uninstall must wait for an install"; fi
healthy "refused uninstall"
kill "$holder"
wait "$holder" 2>/dev/null || :

# A killed install cannot clean up, but the next one does.
stop_unpacking "kill -9 \$PPID"
mkdir "$root/killed"
if NEX_DIST=$dist TMPDIR="$root/killed" PATH="$shims:$PATH" sh <"$scripts/install.sh" >/dev/null 2>&1; then fail "a killed install cannot succeed"; fi
shims=/nowhere
[ "$(ls -A "$share/versions" | wc -l)" -eq 2 ] || fail "the killed install must have left something"
[ "$(readlink "$nex")" = "$present" ] || fail "a killed install must not switch"
: >"$HOME/.local/bin/.nex.new.1"

# An update replaces all files.
echo new >"$package/marker"
echo old >"$(dirname "$present")/outdated"
repack .
NEX_DIST="$root/bad" sh <"$scripts/install.sh" >/dev/null
healthy "after an update"
[ "$(cat "$share"/versions/*/marker)" = new ] || fail "the update must be installed"
[ -z "$(find "$share" -name outdated)" ] || fail "files of the old version must be gone"

# Two at the same time: one can be refused, and the result is complete.
NEX_DIST=$dist sh <"$scripts/install.sh" >/dev/null 2>&1 &
first=$!
second=0
NEX_DIST=$dist sh <"$scripts/install.sh" >/dev/null 2>&1 || second=1
if ! wait "$first" && [ "$second" -ne 0 ]; then fail "one of two installs must succeed"; fi
healthy "after two installs at once"

sh <"$scripts/uninstall.sh"
sh <"$scripts/uninstall.sh"
[ ! -e "$HOME/.local/bin/nex" ] || fail "nex must be removed"
[ -f "$root/project/.nex/config.toml" ] || fail "project data must be kept"
[ -z "$(find "$HOME" ! -type d)" ] || fail "files are left: $(find "$HOME" ! -type d)"
[ ! -e "$share" ] || fail "$share must be removed"

# The first packages had only nex, as a plain file. Other programs and files are not touched.
echo other >"$HOME/.local/bin/other"
mkdir -p "$HOME/.xscanner" "$share"
echo mine >"$share/notes"
echo data >"$HOME/.xscanner/config.json"
cp "$package/nex" "$HOME/.local/bin/nex"
NEX_DIST=$dist sh <"$scripts/install.sh" >/dev/null
[ -L "$HOME/.local/bin/nex" ] || fail "the old nex must be replaced"
(cd "$root/project" && "$nex" scan --json) | grep -q '"gaps":\[\]' || fail "scan after an update from the first layout"
sh <"$scripts/uninstall.sh" >/dev/null
cp "$package/nex" "$HOME/.local/bin/nex"
sh <"$scripts/uninstall.sh" >/dev/null
[ "$(ls -A "$HOME/.local/bin")" = other ] || fail "only nex may be removed"
[ "$(ls -A "$share")" = notes ] || fail "only files of nex may be removed"
[ -s "$HOME/.xscanner/config.json" ] || fail "XScanner must be kept"
[ -f "$root/project/.nex/index.db" ] || fail "project data must be kept"

# Only what the installer made is deleted, also when somebody uses its folders.
rm "$HOME/.local/bin/other"
mkdir -p "$share/versions/mine" "$root/elsewhere/nex.abcdef"
echo mine >"$share/versions/mine/file"
NEX_DIST=$dist sh <"$scripts/install.sh" >/dev/null
NEX_DIST=$dist sh <"$scripts/install.sh" >/dev/null
[ "$(ls -A "$share/versions" | wc -l)" -eq 2 ] || fail "one version and the folder of the user must be left"
sh <"$scripts/uninstall.sh" >/dev/null
[ "$(find "$share/versions" -type f)" = "$share/versions/mine/file" ] || fail "only files of nex may be removed"
rm -r "$share/versions"
echo mine >"$root/elsewhere/nex.abcdef/file"
ln -s "$root/elsewhere" "$share/versions"
for script in install.sh uninstall.sh; do
    if NEX_DIST=$dist sh <"$scripts/$script" >/dev/null 2>"$root/error"; then fail "$script: versions must not be a link"; fi
    grep -q 'versions is a link' "$root/error" || fail "$script: unclear message: $(cat "$root/error")"
    [ "$(cat "$root/elsewhere/nex.abcdef/file")" = mine ] || fail "$script: a file of the user is gone"
done
# The whole directory can be on another disk.
rm -r "$share"
mkdir "$root/disk"
ln -s "$root/disk" "$share"
NEX_DIST=$dist sh <"$scripts/install.sh" >/dev/null
NEX_DIST=$dist sh <"$scripts/install.sh" >/dev/null
healthy "installed to another disk"
sh <"$scripts/uninstall.sh" >/dev/null
[ -z "$(ls -A "$root/disk")" ] || fail "files are left on the other disk"

# Without flock an install stops with a message of its own, but nex can still be removed.
rm "$share"
NEX_DIST=$dist sh <"$scripts/install.sh" >/dev/null
mkdir "$root/tools"
for folder in /bin /usr/bin; do
    for tool in "$folder"/*; do
        case $tool in */flock) ;; *) ln -sf "$tool" "$root/tools/" ;; esac
    done
done
if NEX_DIST=$dist PATH="$root/tools" sh <"$scripts/install.sh" >/dev/null 2>"$root/error"; then fail "install without flock"; fi
grep -q 'needs the flock command' "$root/error" || fail "unclear message: $(cat "$root/error")"
healthy "refused without flock"
PATH="$root/tools" sh <"$scripts/uninstall.sh" >/dev/null 2>"$root/error" || fail "uninstall without flock"
grep -q 'without the flock command' "$root/error" || fail "unclear message: $(cat "$root/error")"
[ ! -e "$share" ] && [ -z "$(ls -A "$HOME/.local/bin")" ] || fail "nex must be removed without flock"
echo "Install, update and uninstall passed."
