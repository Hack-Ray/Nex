[CmdletBinding()]
param(
    [string]$Dotnet = 'dotnet',
    [string]$Output = (Join-Path $PSScriptRoot '..\artifacts\win-x64')
)

$ErrorActionPreference = 'Stop'
$project = Join-Path $PSScriptRoot '..\src\XScanner.Cli\XScanner.Cli.csproj'
& $Dotnet publish $project `
    --configuration Release `
    --runtime win-x64 `
    --self-contained true `
    --output $Output `
    -p:UseAppHost=true `
    -p:PublishSingleFile=false
if ($LASTEXITCODE -ne 0) { throw "XScanner publish failed with exit code $LASTEXITCODE." }

Copy-Item -LiteralPath (Join-Path $PSScriptRoot 'install.ps1') -Destination $Output -Force
Copy-Item -LiteralPath (Join-Path $PSScriptRoot 'uninstall.ps1') -Destination $Output -Force
$checksumPath = Join-Path $Output 'SHA256SUMS.txt'
if (Test-Path -LiteralPath $checksumPath) { Remove-Item -LiteralPath $checksumPath -Force }
$manifest = Get-ChildItem -LiteralPath $Output -File | Sort-Object Name | ForEach-Object {
    $hash = (Get-FileHash -LiteralPath $_.FullName -Algorithm SHA256).Hash
    "$hash  $($_.Name)"
}
Set-Content -LiteralPath $checksumPath -Value $manifest -Encoding utf8

$exe = Join-Path $Output 'xscanner.exe'
if (-not (Test-Path -LiteralPath $exe)) { throw "Published executable was not found: $exe" }
Write-Host "Published XScanner self-contained package: $Output"
