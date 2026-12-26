# Exercises install.ps1 and uninstall.ps1 against a local package. CI only: it edits the user PATH.
param([Parameter(Mandatory)][string]$Dist)
$ErrorActionPreference = 'Stop'
$exe = Join-Path $env:LOCALAPPDATA 'Nex\bin\nex.exe'
$binDir = Split-Path $exe
function Assert($condition, $message) { if (-not $condition) { throw "FAILED: $message" } }
function Get-RawPath {
    $key = [Microsoft.Win32.Registry]::CurrentUser.OpenSubKey('Environment')
    try { [string]$key.GetValue('Path', '', 'DoNotExpandEnvironmentNames') } finally { $key.Dispose() }
}
# Same execution path as the documented "irm ... | iex".
function Invoke-Script($name) { Get-Content -Raw -LiteralPath (Join-Path $PSScriptRoot $name) | Invoke-Expression }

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

$project = Join-Path ([IO.Path]::GetTempPath()) ('nex-project-' + [Guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path (Join-Path $project '.git') -Force | Out-Null
Push-Location $project
try { $report = & $exe init --json | ConvertFrom-Json } finally { Pop-Location }
Assert $report.created 'installed nex must initialize a project'

Invoke-Script 'uninstall.ps1'
Invoke-Script 'uninstall.ps1'
Assert (-not (Test-Path (Split-Path $binDir))) 'install directory must be removed'
Assert ((Get-RawPath) -ceq $before) 'PATH must be restored exactly'
Assert (Test-Path (Join-Path $project '.nex\config.toml')) 'project data must be kept'
Write-Host 'Install, update and uninstall passed.'
