[CmdletBinding()]
param(
    [string]$PackagePath,
    [string]$InstallPath = (Join-Path $env:LOCALAPPDATA 'XScanner\bin'),
    [switch]$SkipPathUpdate
)

$ErrorActionPreference = 'Stop'
if ([string]::IsNullOrWhiteSpace($PackagePath)) { $PackagePath = $PSScriptRoot }
if ([string]::IsNullOrWhiteSpace($PackagePath)) { throw "Unable to resolve the XScanner package directory." }
$PackagePath = [IO.Path]::GetFullPath($PackagePath)
$expectedInstallPath = [IO.Path]::GetFullPath((Join-Path $env:LOCALAPPDATA 'XScanner\bin')).TrimEnd('\')
$resolvedInstallPath = [IO.Path]::GetFullPath($InstallPath).TrimEnd('\')
if ($resolvedInstallPath -ine $expectedInstallPath) { throw "InstallPath must be the current-user XScanner directory: $expectedInstallPath" }
$InstallPath = $resolvedInstallPath
$sourceExe = Join-Path $PackagePath 'xscanner.exe'
if (-not (Test-Path -LiteralPath $sourceExe)) { throw "xscanner.exe was not found in package: $PackagePath" }
$checksumFile = Join-Path $PackagePath 'SHA256SUMS.txt'
if (-not (Test-Path -LiteralPath $checksumFile)) { throw "Package checksum manifest was not found: $checksumFile" }
foreach ($line in Get-Content -LiteralPath $checksumFile)
{
    if ($line -notmatch '^([0-9A-Fa-f]{64})  (.+)$') { throw "Invalid checksum manifest entry." }
    $file = Join-Path $PackagePath $Matches[2]
    if (-not (Test-Path -LiteralPath $file) -or (Get-FileHash -LiteralPath $file -Algorithm SHA256).Hash -ine $Matches[1])
    { throw "Package checksum validation failed: $($Matches[2])" }
}

$installRoot = [IO.Path]::GetDirectoryName($InstallPath)
if ([string]::IsNullOrWhiteSpace($installRoot)) { throw "Unable to resolve the XScanner installation parent directory." }
New-Item -ItemType Directory -Path $installRoot -Force | Out-Null
$stage = Join-Path $installRoot ('.install-' + [Guid]::NewGuid().ToString('N'))
$backup = Join-Path $installRoot ('.backup-' + [Guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $stage -Force | Out-Null
try
{
    Copy-Item -Path (Join-Path $PackagePath '*') -Destination $stage -Recurse -Force
    if (Test-Path -LiteralPath $InstallPath) { Move-Item -LiteralPath $InstallPath -Destination $backup }
    Move-Item -LiteralPath $stage -Destination $InstallPath
    if (Test-Path -LiteralPath $backup) { Remove-Item -LiteralPath $backup -Recurse -Force }
}
catch
{
    if ((-not (Test-Path -LiteralPath $InstallPath)) -and (Test-Path -LiteralPath $backup))
    {
        Move-Item -LiteralPath $backup -Destination $InstallPath
    }
    if (Test-Path -LiteralPath $stage) { Remove-Item -LiteralPath $stage -Recurse -Force }
    throw
}

if (-not $SkipPathUpdate)
{
    $userPath = [Environment]::GetEnvironmentVariable('Path', 'User')
    $entries = if ([string]::IsNullOrWhiteSpace($userPath)) { @() } else {
        @($userPath.Split(';') | Where-Object { -not [string]::IsNullOrWhiteSpace($_) })
    }
    if (-not ($entries | Where-Object { $_.TrimEnd('\') -ieq $InstallPath.TrimEnd('\') }))
    {
        $updated = if ($entries.Count -eq 0) { $InstallPath } else { (@($entries) + $InstallPath) -join ';' }
        if ([string]::IsNullOrWhiteSpace($updated)) { throw "Refusing to write an empty current-user PATH." }
        [Environment]::SetEnvironmentVariable('Path', $updated, 'User')
    }
}

Write-Host "Installed XScanner for the current user: $InstallPath"
Write-Host "Open a new PowerShell and run: xscanner --version"
