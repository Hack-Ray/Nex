# Removes nex, its workers and their .NET runtime for the current Windows user. Project .nex directories are kept.
#   irm https://github.com/Hack-Ray/Nex/releases/latest/download/uninstall.ps1 | iex
& {
    $ErrorActionPreference = 'Stop'
    $root = Join-Path $env:LOCALAPPDATA 'Nex'
    $installDir = Join-Path $root 'bin'

    $lock = $null
    try {
        if (Test-Path -LiteralPath $root) {
            try { $lock = New-Object IO.FileStream((Join-Path $root 'install.lock'), [IO.FileMode]::OpenOrCreate, [IO.FileAccess]::ReadWrite, [IO.FileShare]::None, 1, [IO.FileOptions]::DeleteOnClose) }
            catch { throw "Another install or uninstall of nex is running. Nothing was removed. $_" }
        }
        foreach ($name in 'bin\nex.exe', 'bin\nex.exe.new', 'versions') {
            $item = Join-Path $root $name
            if (Test-Path -LiteralPath $item) {
                try { Remove-Item -LiteralPath $item -Recurse -Force }
                catch { throw "Could not remove $item. Close any running nex process and retry. $_" }
            }
        }
    }
    finally { if ($lock) { $lock.Dispose() } }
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
