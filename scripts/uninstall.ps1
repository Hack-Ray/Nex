[CmdletBinding(SupportsShouldProcess)]
param(
    [string]$InstallPath = (Join-Path $env:LOCALAPPDATA 'XScanner\bin'),
    [switch]$SkipPathUpdate
)

$ErrorActionPreference = 'Stop'
$expected = [IO.Path]::GetFullPath((Join-Path $env:LOCALAPPDATA 'XScanner\bin')).TrimEnd('\')
$resolved = [IO.Path]::GetFullPath($InstallPath).TrimEnd('\')
if ($resolved -ine $expected) { throw "Refusing to uninstall an unexpected path: $resolved" }

if ($PSCmdlet.ShouldProcess($resolved, 'Remove XScanner installation and current-user PATH entry'))
{
    if (-not $SkipPathUpdate)
    {
        $userPath = [Environment]::GetEnvironmentVariable('Path', 'User')
        $updated = @($userPath -split ';' | Where-Object {
            -not [string]::IsNullOrWhiteSpace($_) -and $_.TrimEnd('\') -ine $resolved
        }) -join ';'
        [Environment]::SetEnvironmentVariable('Path', $updated, 'User')
    }
    if (Test-Path -LiteralPath $resolved) { Remove-Item -LiteralPath $resolved -Recurse -Force }
}
Write-Host 'XScanner was removed for the current user. Open a new PowerShell to observe the PATH change.'
