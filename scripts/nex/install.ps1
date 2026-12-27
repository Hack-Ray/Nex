# Installs or updates nex, its workers and their .NET runtime for the current Windows user.
# No administrator rights needed.
#   irm https://github.com/Hack-Ray/Nex/releases/latest/download/install.ps1 | iex
# The files go to %LOCALAPPDATA%\Nex: nex.exe to bin, everything else to versions\<version>.
# nex.exe only uses the directory of its own version, so replacing it switches everything.
# Optional environment variables:
#   NEX_VERSION  install a specific release tag, for example v0.1.0
#   NEX_DIST     install from a local directory holding the archive and SHA256SUMS
& {
    $ErrorActionPreference = 'Stop'
    $ProgressPreference = 'SilentlyContinue'
    $archive = 'nex-x86_64-pc-windows-msvc.zip'
    $root = Join-Path $env:LOCALAPPDATA 'Nex'
    $installDir = Join-Path $root 'bin'
    $versions = Join-Path $root 'versions'
    $lock = $null
    $staged = $null
    # A virus scanner can keep new files open for a moment.
    function Move-Directory($from, $to) {
        for ($try = 1; ; $try++) {
            try { [IO.Directory]::Move($from, $to); return }
            catch { if ($try -eq 20) { throw }; Start-Sleep -Milliseconds 100 }
        }
    }
    # Folders that nex made. Whatever else is in there belongs to the user.
    function Get-Versions {
        Get-ChildItem -LiteralPath $versions -Directory -Force | Where-Object {
            -not ($_.Attributes -band [IO.FileAttributes]::ReparsePoint) -and
            ($_.Name -match '^(new|old)-[0-9a-f]{32}$' -or
                ($_.Name -match '^[0-9]+\.[0-9A-Za-z.+-]+$' -and (Test-Path -LiteralPath (Join-Path $_.FullName 'VERSION') -PathType Leaf)))
        }
    }
    $item = Get-Item -LiteralPath $versions -Force -ErrorAction SilentlyContinue
    if ($item -and ($item.Attributes -band [IO.FileAttributes]::ReparsePoint)) {
        throw "$versions is a link, but old versions in it get deleted. Remove the link and retry. $root itself may be a link. Nothing was installed."
    }
    $work = Join-Path ([IO.Path]::GetTempPath()) ('nex-install-' + [Guid]::NewGuid().ToString('N'))
    New-Item -ItemType Directory -Path $work | Out-Null
    try {
        if ($env:NEX_DIST) {
            foreach ($name in $archive, 'SHA256SUMS') {
                Copy-Item -LiteralPath (Join-Path $env:NEX_DIST $name) -Destination $work
            }
        }
        else {
            [Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12
            $releases = 'https://github.com/Hack-Ray/Nex/releases'
            $base = if ($env:NEX_VERSION) { "$releases/download/$env:NEX_VERSION" } else { "$releases/latest/download" }
            foreach ($name in $archive, 'SHA256SUMS') {
                Invoke-WebRequest -UseBasicParsing -Uri "$base/$name" -OutFile (Join-Path $work $name)
            }
        }

        $entry = @(Get-Content -LiteralPath (Join-Path $work 'SHA256SUMS') | Where-Object { $_ -match "^[0-9a-fA-F]{64}  $([regex]::Escape($archive))$" })
        if ($entry.Count -ne 1) { throw "SHA256SUMS has no single entry for $archive." }
        $actual = (Get-FileHash -LiteralPath (Join-Path $work $archive) -Algorithm SHA256).Hash
        if ($actual -ine $entry[0].Substring(0, 64)) { throw "Checksum mismatch for $archive. Nothing was installed." }

        New-Item -ItemType Directory -Path $installDir, $versions -Force | Out-Null
        # The system drops the lock when this process ends, however it ends.
        # PowerShell 5.1 needs the types: .NET Framework has another constructor with six arguments.
        try { $lock = New-Object IO.FileStream((Join-Path $root 'install.lock'), [IO.FileMode]::OpenOrCreate, [IO.FileAccess]::ReadWrite, [IO.FileShare]::None, 1, [IO.FileOptions]::DeleteOnClose) }
        catch { throw "Another install or uninstall of nex is running. Nothing was installed. $_" }

        $id = [Guid]::NewGuid().ToString('N')
        $staged = Join-Path $versions "new-$id"
        Add-Type -AssemblyName System.IO.Compression.FileSystem, Microsoft.VisualBasic
        # Refuses entries outside of the directory.
        [IO.Compression.ZipFile]::ExtractToDirectory((Join-Path $work $archive), $staged)
        foreach ($name in 'nex.exe', 'nex-sql-worker.exe', 'nex-csharp-worker.exe', 'VERSION') {
            if (-not (Test-Path -LiteralPath (Join-Path $staged $name) -PathType Leaf)) { throw "$archive has no $name. Nothing was installed." }
        }
        $version = (Get-Content -LiteralPath (Join-Path $staged 'VERSION') -TotalCount 1).Trim()
        if ($version -notmatch '^[0-9]+\.[0-9A-Za-z.+-]+$') { throw "$archive has an invalid version. Nothing was installed." }

        $target = Join-Path $installDir 'nex.exe'
        $newExe = Join-Path $installDir 'nex.exe.new'
        $current = Join-Path $versions $version
        $replaced = Join-Path $versions "old-$id"
        Move-Item -LiteralPath (Join-Path $staged 'nex.exe') -Destination $newExe -Force
        try {
            # Only a reinstall finds its own version. Other versions stay as they are until the end.
            if (Test-Path -LiteralPath $current) { Move-Directory $current $replaced }
            Move-Directory $staged $current
            # Replaces the file in one step, which Move-Item does not.
            [Microsoft.VisualBasic.FileIO.FileSystem]::MoveFile($newExe, $target, $true)
        }
        catch { throw "Could not replace the installed version, which stays in use. Close any running nex process and retry. $_" }
        finally {
            # nex.exe.new is gone once nex.exe is replaced. Before that, also after Ctrl+C,
            # what was moved goes back.
            if (Test-Path -LiteralPath $newExe) {
                if (-not (Test-Path -LiteralPath $staged)) { Move-Directory $current $staged }
                if (Test-Path -LiteralPath $replaced) { Move-Directory $replaced $current }
                Remove-Item -LiteralPath $newExe -Force -ErrorAction SilentlyContinue
            }
        }
        # Older versions and remains of interrupted installs. A folder with a file in use cannot
        # be moved and so stays complete. The next install tries again.
        foreach ($old in @(Get-Versions | Where-Object { $_.Name -ne $version })) {
            $gone = Join-Path $versions ('old-' + [Guid]::NewGuid().ToString('N'))
            try {
                [IO.Directory]::Move($old.FullName, $gone)
                Remove-Item -LiteralPath $gone -Recurse -Force
            }
            catch { Write-Host "$($old.FullName) is still in use. The next install tries again to remove it." }
        }

        # Read the raw registry value so entries such as %USERPROFILE% stay unexpanded.
        $key = [Microsoft.Win32.Registry]::CurrentUser.CreateSubKey('Environment')
        try {
            $path = [string]$key.GetValue('Path', '', [Microsoft.Win32.RegistryValueOptions]::DoNotExpandEnvironmentNames)
            $known = $path.Split(';') | Where-Object { $_.TrimEnd('\') -ieq $installDir }
            if (-not $known) {
                $updated = if ($path.Trim(';')) { $path.TrimEnd(';') + ';' + $installDir } else { $installDir }
                $key.SetValue('Path', $updated, [Microsoft.Win32.RegistryValueKind]::ExpandString)
                # Setting any user variable through .NET tells running programs to reload PATH.
                [Environment]::SetEnvironmentVariable('NEX_PATH_REFRESH', '1', 'User')
                [Environment]::SetEnvironmentVariable('NEX_PATH_REFRESH', $null, 'User')
            }
        }
        finally { $key.Dispose() }

        Write-Host "Installed $target"
        Write-Host 'Open a new terminal, then run: nex init'
    }
    finally {
        Remove-Item -LiteralPath $work -Recurse -Force -ErrorAction SilentlyContinue
        if ($staged -and (Test-Path -LiteralPath $staged)) { Remove-Item -LiteralPath $staged -Recurse -Force -ErrorAction SilentlyContinue }
        if ($lock) { $lock.Dispose() }
    }
}
