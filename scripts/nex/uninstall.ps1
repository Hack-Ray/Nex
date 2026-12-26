# Removes nex, its workers and their .NET runtime for the current Windows user. Project .nex directories are kept.
#   irm https://github.com/Hack-Ray/Nex/releases/latest/download/uninstall.ps1 | iex
& {
    $ErrorActionPreference = 'Stop'
    $root = Join-Path $env:LOCALAPPDATA 'Nex'
    $installDir = Join-Path $root 'bin'
    $versions = Join-Path $root 'versions'
    $item = Get-Item -LiteralPath $versions -Force -ErrorAction SilentlyContinue
    if ($item -and ($item.Attributes -band [IO.FileAttributes]::ReparsePoint)) {
        throw "$versions is a link, and nex did not make it. Remove the link and retry. Nothing was removed."
    }

    $lock = $null
    try {
        if (Test-Path -LiteralPath $root) {
            try { $lock = New-Object IO.FileStream((Join-Path $root 'install.lock'), [IO.FileMode]::OpenOrCreate, [IO.FileAccess]::ReadWrite, [IO.FileShare]::None, 1, [IO.FileOptions]::DeleteOnClose) }
            catch { throw "Another install or uninstall of nex is running. Nothing was removed. $_" }
        }
        foreach ($name in 'nex.exe', 'nex.exe.new') {
            $item = Join-Path $installDir $name
            if (Test-Path -LiteralPath $item) {
                try { Remove-Item -LiteralPath $item -Force }
                catch { throw "Could not remove $item. Close any running nex process and retry. $_" }
            }
        }
        # Only folders that nex made. Whatever else is in there belongs to the user.
        $folders = @(if (Test-Path -LiteralPath $versions) {
            Get-ChildItem -LiteralPath $versions -Directory -Force | Where-Object {
                -not ($_.Attributes -band [IO.FileAttributes]::ReparsePoint) -and
                ($_.Name -match '^(new|old)-[0-9a-f]{32}$' -or
                    ($_.Name -match '^[0-9]+\.[0-9A-Za-z.+-]+$' -and (Test-Path -LiteralPath (Join-Path $_.FullName 'VERSION') -PathType Leaf)))
            }
        })
        foreach ($folder in $folders) {
            # A folder with a file in use cannot be moved and so stays complete.
            $gone = Join-Path $versions ('old-' + [Guid]::NewGuid().ToString('N'))
            try {
                [IO.Directory]::Move($folder.FullName, $gone)
                Remove-Item -LiteralPath $gone -Recurse -Force
            }
            catch { throw "Could not remove $($folder.FullName). Close any running nex process and retry. $_" }
        }
    }
    finally { if ($lock) { $lock.Dispose() } }
    # Remove only directories that are now empty.
    foreach ($dir in $installDir, $versions, $root) {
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
