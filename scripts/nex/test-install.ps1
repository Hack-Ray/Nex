# Exercises install.ps1 and uninstall.ps1 against a local package. CI only: it edits the user PATH.
# The worker is one that needs an installed .NET. It must not start, which proves that the
# scans below use only what the package brings.
param([Parameter(Mandatory)][string]$Dist, [string]$Worker)
$ErrorActionPreference = 'Stop'
# Names of users have spaces and other scripts.
$name = 'nex ' + [char]0x5B89 + [char]0x88DD + ' ' + [Guid]::NewGuid().ToString('N')
$env:LOCALAPPDATA = Join-Path ([IO.Path]::GetTempPath()) $name
$exe = Join-Path $env:LOCALAPPDATA 'Nex\bin\nex.exe'
$binDir = Split-Path $exe
function Assert($condition, $message) { if (-not $condition) { throw "FAILED: $message" } }
function Get-RawPath {
    $key = [Microsoft.Win32.Registry]::CurrentUser.OpenSubKey('Environment')
    try { [string]$key.GetValue('Path', '', 'DoNotExpandEnvironmentNames') } finally { $key.Dispose() }
}
function Get-Names($path) { @(Get-ChildItem -LiteralPath $path -Force | ForEach-Object { $_.Name }) -join ' ' }
# Same execution path as the documented "irm ... | iex".
function Invoke-Script($name) { Get-Content -Raw -LiteralPath (Join-Path $PSScriptRoot $name) | Invoke-Expression }

if ($Worker) {
    Assert (Test-Path $Worker) "$Worker does not exist"
    $answer = '{"type":"hello","protocol":1}' | cmd /c "`"$Worker`" 2>nul"
    Assert ("$answer" -notlike '*hello*') 'this machine has .NET'
}
Remove-Item Env:NEX_SQL_WORKER, Env:NEX_CSHARP_WORKER -ErrorAction SilentlyContinue

$key = [Microsoft.Win32.Registry]::CurrentUser.CreateSubKey('Environment')
$key.SetValue('Path', '%USERPROFILE%\nex-path-probe;C:\nex-other', 'ExpandString')
$key.Dispose()
$before = Get-RawPath

$bad = Join-Path ([IO.Path]::GetTempPath()) 'nex-bad-dist'
New-Item -ItemType Directory -Path $bad -Force | Out-Null
Copy-Item (Join-Path $Dist '*') $bad
Add-Content -LiteralPath (Join-Path $bad 'nex-x86_64-pc-windows-msvc.zip') -Value 'tampered'
$env:NEX_DIST = $bad
$message = ''
try { Invoke-Script 'install.ps1' } catch { $message = "$_" }
Assert ($message -like '*Checksum mismatch*') "tampered package must be rejected, got: $message"
Assert (-not (Test-Path $exe)) 'tampered package must not be installed'

$env:NEX_DIST = $Dist
Invoke-Script 'install.ps1'
Invoke-Script 'install.ps1'
Assert (@((Get-RawPath).Split(';') | Where-Object { $_ -ieq $binDir }).Count -eq 1) 'PATH must contain nex exactly once after an update'
Assert ((Get-RawPath).StartsWith($before)) 'existing PATH entries must stay unexpanded'

$project = Join-Path $env:LOCALAPPDATA 'project'
New-Item -ItemType Directory -Path (Join-Path $project '.git') -Force | Out-Null
Push-Location $project
try { $report = & $exe init --json | ConvertFrom-Json } finally { Pop-Location }
Assert $report.created 'installed nex must initialize a project'

# A table, a procedure that writes it, C# that executes it, and a caller in another project.
$root = Split-Path $binDir
$versions = Join-Path $root 'versions'
$zipName = 'nex-x86_64-pc-windows-msvc.zip'
Add-Type -AssemblyName System.IO.Compression.FileSystem
function Write-File($path, $text) {
    New-Item -ItemType Directory -Path (Split-Path $path) -Force | Out-Null
    [IO.File]::WriteAllText($path, $text)
}
$csproj = '<Project Sdk="Microsoft.NET.Sdk"><PropertyGroup><TargetFramework>net8.0</TargetFramework></PropertyGroup>{0}</Project>'
Write-File "$project\db\orders.sql" "CREATE TABLE dbo.Orders (Id int, Total money)`nGO`nCREATE PROCEDURE dbo.SaveOrder AS UPDATE dbo.Orders SET Total = 1"
Write-File "$project\Shop\Shop.csproj" ($csproj -f '')
Write-File "$project\Shop\OrderService.cs" @'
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
'@
Write-File "$project\Tools\Tools.csproj" ($csproj -f '<ItemGroup><ProjectReference Include="..\Shop\Shop.csproj" /></ItemGroup>')
Write-File "$project\Tools\Checkout.cs" 'namespace Tools { public class Checkout { public void Submit() => new Shop.OrderService().Save(null); } }'

# Runs from the project, like a user does. Errors of nex go to a file: Windows PowerShell
# would turn them into exceptions.
function Invoke-Nex([string]$arguments) {
    Push-Location $project
    try { $output = cmd /c "`"$exe`" $arguments 2>nex-error.txt" } finally { Pop-Location }
    $script:exitCode = $LASTEXITCODE
    $script:nexError = Get-Content -Raw -LiteralPath (Join-Path $project 'nex-error.txt')
    $output
}
Invoke-Nex 'add db --as db' | Out-Null
Assert ($exitCode -eq 0) "add failed: $nexError"
Invoke-Nex 'bind local db' | Out-Null
Assert ($exitCode -eq 0) "bind failed: $nexError"

# The installed nex must analyze both languages, whatever was tried before.
function Assert-Healthy($step) {
    # New content, so that no earlier result can answer.
    Add-Content -LiteralPath "$project\db\orders.sql" "-- $step"
    Add-Content -LiteralPath "$project\Tools\Checkout.cs" "// $step"
    # Settings for another .NET must not reach the workers.
    $env:DOTNET_ROOT = 'C:\nowhere'
    $env:DOTNET_STARTUP_HOOKS = 'C:\nowhere\hook.dll'
    try { $report = Invoke-Nex 'scan --json' }
    finally { Remove-Item Env:DOTNET_ROOT, Env:DOTNET_STARTUP_HOOKS }
    Assert ($exitCode -eq 0) "${step}: scan failed: $nexError"
    Assert (($report | ConvertFrom-Json).gaps.Count -eq 0) "${step}: unexpected gaps in $report"
    Assert ("$report" -notlike '*"analyzed":0*') "${step}: a worker did not run"
    $refs = (Invoke-Nex 'refs db::dbo.Orders --depth 3') -join "`n"
    foreach ($relation in 'dbo:saveorder.*WRITES', 'Shop\.OrderService\.Save.*EXECUTES', 'Tools\.Checkout\.Submit.*CALLS') {
        Assert ($refs -match $relation) "${step}: no $relation in $refs"
    }
    Assert ((Get-Names $root) -ceq 'bin versions') "${step}: remains in $(Get-Names $root)"
    Assert ((Get-Names $versions) -ceq $version) "${step}: versions has $(Get-Names $versions)"
    Assert ((Get-Names $binDir) -ceq 'nex.exe') "${step}: bin has $(Get-Names $binDir)"
}
$version = Get-Names $versions
$installed = Join-Path $versions $version
Assert-Healthy 'after a reinstall'
foreach ($name in 'Microsoft.SqlServer.TransactSql.ScriptDom\LICENSE.TXT', 'Microsoft.NETCore.App.Ref\LICENSE.TXT', 'System.Collections.Immutable\LICENSE.TXT', 'System.Reflection.Metadata\LICENSE.TXT', 'nex\packages.txt', 'nex\rust-library.html') {
    Assert (Test-Path "$installed\licenses\$name") "licenses\$name is missing"
}

# Workers of another version are reported, and the snapshot stays. The text has the same length.
$index = Join-Path $project '.nex\index.db'
$snapshot = (Get-FileHash $index).Hash
$library = Join-Path $installed 'nex-csharp-worker.dll'
$latin1 = [Text.Encoding]::GetEncoding(28591)
$other = -join ($version.ToCharArray() | ForEach-Object { if ($_ -match '[0-9]') { ([int]"$_" + 1) % 10 } else { $_ } })
[IO.File]::WriteAllBytes($library, $latin1.GetBytes($latin1.GetString([IO.File]::ReadAllBytes($library)).Replace($version, $other)))
Invoke-Nex 'scan' | Out-Null
Assert ($exitCode -ne 0) 'a worker of another version must be rejected'
Assert ($nexError -like "*version $other but this is nex $version*") "unclear message: $nexError"
Rename-Item -LiteralPath $installed '0.0.0'
Invoke-Nex 'scan' | Out-Null
Assert ($exitCode -ne 0) 'missing workers must be reported'
Assert ($nexError -like '*install nex again*') "unclear message: $nexError"
Assert ((Get-FileHash $index).Hash -eq $snapshot) 'rejected workers must not change the snapshot'
Invoke-Script 'install.ps1'
Assert-Healthy 'after a repair'

# A worker that cannot load one of its libraries must not blame the file that needed it.
$snapshot = (Get-FileHash $index).Hash
foreach ($name in 'System.Runtime.Numerics.dll', 'System.Xml.ReaderWriter.dll') {
    $library = Join-Path $installed $name
    $saved = [IO.File]::ReadAllBytes($library)
    [IO.File]::WriteAllText($library, 'damaged')
    Invoke-Nex 'scan' | Out-Null
    Assert ($exitCode -ne 0) "scan with a damaged $name"
    Assert ($nexError -like '*a library that belongs to nex cannot be loaded*') "unclear message: $nexError"
    [IO.File]::Delete($library)
    Invoke-Nex 'scan' | Out-Null
    Assert ($exitCode -ne 0) "scan without $name"
    Assert ((Get-FileHash $index).Hash -eq $snapshot) "$name must not change the snapshot"
    [IO.File]::WriteAllBytes($library, $saved)
}
Assert-Healthy 'after damaged libraries'

# Failed updates leave the installed version alone.
$marker = Join-Path $installed 'present'
Set-Content -LiteralPath $marker 'old'
function Assert-UpdateFails($step, $from, $expected) {
    $env:NEX_DIST = $from
    $message = ''
    try { Invoke-Script 'install.ps1' } catch { $message = "$_" }
    finally { $env:NEX_DIST = $Dist }
    Assert ($message -like $expected) "${step}: got '$message'"
    Assert (Test-Path $marker) "${step}: another version was installed"
    Assert-Healthy $step
}
Assert-UpdateFails 'damaged download' $bad '*Checksum mismatch*'
Assert-UpdateFails 'missing download' "$bad-nowhere" '*nowhere*'
# Packages that are not what they should be, but have the right checksum.
function Edit-Package([scriptblock]$change) {
    $file = Join-Path $bad $zipName
    Copy-Item (Join-Path $Dist $zipName) $file -Force
    $zip = [IO.Compression.ZipFile]::Open($file, 'Update')
    try { & $change $zip } finally { $zip.Dispose() }
    Set-Content (Join-Path $bad 'SHA256SUMS') "$((Get-FileHash $file).Hash.ToLower())  $zipName"
}
foreach ($name in 'nex.exe', 'nex-sql-worker.exe', 'nex-csharp-worker.exe') {
    Edit-Package { param($zip) $zip.GetEntry($name).Delete() }
    Assert-UpdateFails "package without $name" $bad "*has no $name.*"
}
Edit-Package { param($zip) $zip.CreateEntry('../../escaped.txt').Open().Dispose() }
Assert-UpdateFails 'package with a file outside' $bad '?*'
Assert (-not (Test-Path (Join-Path $root 'escaped.txt'))) 'a file was written outside'
# Files in use stop the update first when the workers move, then when nex.exe is replaced.
foreach ($name in "versions\$version\coreclr.dll", 'bin\nex.exe') {
    $open = [IO.File]::Open((Join-Path $root $name), 'Open', 'Read', 'Read')
    try {
        $message = ''
        try { Invoke-Script 'install.ps1' } catch { $message = "$_" }
        Assert ($message -like '*Close any running nex process*') "$name in use: got '$message'"
        Assert (Test-Path $marker) "$name in use: another version was installed"
        Assert-Healthy "$name in use"
    }
    finally { $open.Dispose() }
}
$open = New-Object IO.FileStream((Join-Path $root 'install.lock'), [IO.FileMode]::OpenOrCreate, [IO.FileAccess]::ReadWrite, [IO.FileShare]::None, 1, [IO.FileOptions]::DeleteOnClose)
try {
    foreach ($name in 'install.ps1', 'uninstall.ps1') {
        $message = ''
        try { Invoke-Script $name } catch { $message = "$_" }
        Assert ($message -like '*Another install or uninstall*') "second ${name}: got '$message'"
    }
}
finally { $open.Dispose() }
Assert (Test-Path $marker) 'a second install must not change anything'
Assert-Healthy 'second install'

# An update replaces all files, and removes older versions and remains of a killed install.
$killed = Join-Path $versions ('new-' + [Guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path "$versions\0.0.1", $killed | Out-Null
Set-Content -LiteralPath "$versions\0.0.1\VERSION", "$versions\0.0.1\file", "$killed\file", "$binDir\nex.exe.new" 'old'
# An older version in use stays complete until the next install.
$open = [IO.File]::Open("$versions\0.0.1\VERSION", [IO.FileMode]::Open, [IO.FileAccess]::Read, [IO.FileShare]::ReadWrite -bor [IO.FileShare]::Delete)
try { Invoke-Script 'install.ps1' } finally { $open.Dispose() }
Assert ((Get-Names $versions) -ceq "0.0.1 $version") "an older version in use must stay: $(Get-Names $versions)"
Assert ((Get-Names "$versions\0.0.1") -ceq 'file VERSION') 'an older version in use must stay complete'
Set-Content -LiteralPath $marker 'old'
Edit-Package { param($zip) $zip.CreateEntry('updated').Open().Dispose() }
$env:NEX_DIST = $bad
Invoke-Script 'install.ps1'
$env:NEX_DIST = $Dist
Assert-Healthy 'after an update'
Assert (Test-Path "$installed\updated") 'the update must be installed'
Assert (-not (Test-Path $marker)) 'files of the old version must be gone'

Invoke-Script 'uninstall.ps1'
Invoke-Script 'uninstall.ps1'
Assert (-not (Test-Path (Split-Path $binDir))) 'install directory must be removed'
Assert ((Get-RawPath) -ceq $before) 'PATH must be restored exactly'
Assert (Test-Path (Join-Path $project '.nex\config.toml')) 'project data must be kept'

# The first packages had only bin\nex.exe. Other files are not touched.
$firstLayout = {
    New-Item -ItemType Directory -Path $binDir -Force | Out-Null
    $zip = [IO.Compression.ZipFile]::OpenRead((Join-Path $Dist $zipName))
    try { [IO.Compression.ZipFileExtensions]::ExtractToFile($zip.GetEntry('nex.exe'), $exe) } finally { $zip.Dispose() }
}
$xscanner = Join-Path $env:LOCALAPPDATA 'XScanner\bin\xscanner.exe'
Write-File $xscanner 'other program'
& $firstLayout
Invoke-Script 'install.ps1'
Assert-Healthy 'after an update from the first layout'
Set-Content -LiteralPath "$binDir\mine.txt" 'mine'
Invoke-Script 'uninstall.ps1'
& $firstLayout
Invoke-Script 'uninstall.ps1'
Assert ((Get-Names $root) -ceq 'bin') 'only files of nex may be removed'
Assert ((Get-Names $binDir) -ceq 'mine.txt') 'only files of nex may be removed'
Remove-Item -LiteralPath $root -Recurse
Assert ((Get-RawPath) -ceq $before) 'PATH must be restored exactly'
Assert (Test-Path $index) 'project data must be kept'
Assert (Test-Path $xscanner) 'XScanner must be kept'

# Only what the installer made is deleted, also when somebody uses its folders.
Invoke-Script 'install.ps1'
Write-File "$versions\mine\file" 'mine'
Write-File "$versions\1.0\file" 'mine'
Invoke-Script 'install.ps1'
Invoke-Script 'uninstall.ps1'
Assert ((Get-Names $root) -ceq 'versions') "only files of nex may be removed, left: $(Get-Names $root)"
foreach ($name in 'mine', '1.0') { Assert (Test-Path "$versions\$name\file") "the folder $name of the user is gone" }
Remove-Item -LiteralPath $versions -Recurse
$elsewhere = Join-Path $env:LOCALAPPDATA 'elsewhere'
$mine = Join-Path $elsewhere ('old-' + [Guid]::NewGuid().ToString('N') + '\file')
Write-File $mine 'mine'
New-Item -ItemType Junction -Path $versions -Target $elsewhere | Out-Null
foreach ($name in 'install.ps1', 'uninstall.ps1') {
    $message = ''
    try { Invoke-Script $name } catch { $message = "$_" }
    Assert ($message -like '*versions is a link*') "${name} with a junction: got '$message'"
    Assert (Test-Path $mine) "${name}: a file of the user is gone"
}
[IO.Directory]::Delete($versions)
[IO.Directory]::Delete($root)
# The whole directory can be on another disk.
$disk = Join-Path $env:LOCALAPPDATA 'disk'
New-Item -ItemType Directory -Path $disk | Out-Null
New-Item -ItemType Junction -Path $root -Target $disk | Out-Null
Invoke-Script 'install.ps1'
Assert-Healthy 'installed to another disk'
Invoke-Script 'uninstall.ps1'
Assert (-not (Get-ChildItem -LiteralPath $disk -Force)) 'files are left on the other disk'
Assert ((Get-RawPath) -ceq $before) 'PATH must be restored exactly'
Write-Host 'Install, update and uninstall passed.'
