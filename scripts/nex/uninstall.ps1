# Removes nex for the current Windows user. Project .nex directories are kept.
#   irm https://github.com/Hack-Ray/Nex/releases/latest/download/uninstall.ps1 | iex
& {
    $ErrorActionPreference = 'Stop'
    $root = Join-Path $env:LOCALAPPDATA 'Nex'
    $installDir = Join-Path $root 'bin'

    foreach ($name in 'nex.exe', 'nex.exe.new') {
        $file = Join-Path $installDir $name
        if (Test-Path -LiteralPath $file) {
            try { Remove-Item -LiteralPath $file -Force }
            catch { throw "Could not remove $file. Close any running nex process and retry. $_" }
        }
    }
    # Remove only directories that are now empty.
    foreach ($dir in $installDir, $root) {
        if ((Test-Path -LiteralPath $dir) -and -not (Get-ChildItem -LiteralPath $dir -Force)) {
            Remove-Item -LiteralPath $dir -Force
        }
    }

    $key = [Microsoft.Win32.Registry]::CurrentUser.CreateSubKey('Environment')
    try {
        $path = [string]$key.GetValue('Path', '', [Microsoft.Win32.RegistryValueOptions]::DoNotExpandEnvironmentNames)
        $kept = @($path.Split(';') | Where-Object { $_.TrimEnd('\') -ine $installDir }) -join ';'
        if ($kept -cne $path) {
            $key.SetValue('Path', $kept, [Microsoft.Win32.RegistryValueKind]::ExpandString)
            [Environment]::SetEnvironmentVariable('NEX_PATH_REFRESH', '1', 'User')
            [Environment]::SetEnvironmentVariable('NEX_PATH_REFRESH', $null, 'User')
        }
    }
    finally { $key.Dispose() }

    Write-Host 'Uninstalled nex. Project .nex directories were kept.'
}
