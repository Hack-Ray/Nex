# Installs or updates nex for the current Windows user. No administrator rights needed.
#   irm https://github.com/Hack-Ray/Nex/releases/latest/download/install.ps1 | iex
# Optional environment variables:
#   NEX_VERSION  install a specific release tag, for example v0.1.0
#   NEX_DIST     install from a local directory holding the archive and SHA256SUMS
& {
    $ErrorActionPreference = 'Stop'
    $ProgressPreference = 'SilentlyContinue'
    $archive = 'nex-x86_64-pc-windows-msvc.zip'
    $installDir = Join-Path $env:LOCALAPPDATA 'Nex\bin'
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

        Expand-Archive -LiteralPath (Join-Path $work $archive) -DestinationPath (Join-Path $work 'package')
        New-Item -ItemType Directory -Path $installDir -Force | Out-Null
        $target = Join-Path $installDir 'nex.exe'
        $staged = Join-Path $installDir 'nex.exe.new'
        Copy-Item -LiteralPath (Join-Path $work 'package\nex.exe') -Destination $staged -Force
        try { Move-Item -LiteralPath $staged -Destination $target -Force }
        catch {
            Remove-Item -LiteralPath $staged -Force -ErrorAction SilentlyContinue
            throw "Could not replace $target. Close any running nex process and retry. $_"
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
    finally { Remove-Item -LiteralPath $work -Recurse -Force -ErrorAction SilentlyContinue }
}
