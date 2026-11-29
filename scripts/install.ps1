# Installs the latest Termada release on Windows:
#
#   irm https://termada.dev/install.ps1 | iex
#
# TERMADA_VERSION=v0.2.0 installs that release instead of the latest, and
# TERMADA_INSTALL_DIR (default %LOCALAPPDATA%\Programs\termada) is where
# termada.exe goes. TERMADA_RELEASE_URL names another folder of release
# files, such as a mirror. The archive must match the release's SHA256SUMS
# and its binary must run here before anything is installed. Later releases
# come with `termada update`, which also checks each one's signature.

# A function, so a truncated download runs nothing. It throws instead of
# exiting because `iex` runs in the caller's shell.
function Install-Termada {
    $ErrorActionPreference = 'Stop'
    $repo = 'termada/termada'
    $target = 'x86_64-pc-windows-msvc'

    $arch = if ($env:PROCESSOR_ARCHITEW6432) { $env:PROCESSOR_ARCHITEW6432 } else { $env:PROCESSOR_ARCHITECTURE }
    if ($arch -ne 'AMD64') {
        throw "termada install: no release is built for Windows on $arch; build from source: https://github.com/$repo/blob/main/guide/install.md#install-from-source"
    }

    $dir = if ($env:TERMADA_INSTALL_DIR) { $env:TERMADA_INSTALL_DIR } else { Join-Path $env:LOCALAPPDATA 'Programs\termada' }
    $version = if ($env:TERMADA_VERSION) { $env:TERMADA_VERSION } else { 'latest' }
    $base = if ($env:TERMADA_RELEASE_URL) {
        $env:TERMADA_RELEASE_URL.TrimEnd('/')
    } elseif ($version -eq 'latest') {
        "https://github.com/$repo/releases/latest/download"
    } else {
        "https://github.com/$repo/releases/download/$version"
    }
    if ($base -notmatch '^(https|file)://') {
        throw "termada install: $base is not an https:// or file:// address"
    }

    $tar = Join-Path $env:SystemRoot 'System32\tar.exe'
    if (-not (Test-Path $tar)) {
        throw 'termada install: Windows 10 version 1803 or later is needed, for its tar.exe'
    }

    [Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12
    $tmp = Join-Path ([IO.Path]::GetTempPath()) "termada-install-$([guid]::NewGuid())"
    New-Item -ItemType Directory -Path $tmp | Out-Null
    $client = New-Object System.Net.WebClient
    try {
        $archive = "termada-$target.tar.gz"
        foreach ($name in @($archive, 'SHA256SUMS')) {
            try {
                $client.DownloadFile("$base/$name", (Join-Path $tmp $name))
            } catch {
                throw "termada install: cannot download $base/${name}: $($_.Exception.Message)"
            }
        }

        $want = $null
        foreach ($line in Get-Content (Join-Path $tmp 'SHA256SUMS')) {
            $fields = $line -split '\s+', 2
            if ($fields.Count -eq 2 -and $fields[1].TrimStart('*') -eq $archive) { $want = $fields[0] }
        }
        if (-not $want) { throw "termada install: SHA256SUMS does not list $archive" }
        $got = (Get-FileHash -Algorithm SHA256 -Path (Join-Path $tmp $archive)).Hash
        if ($got -ine $want) {
            throw "termada install: $archive does not match SHA256SUMS; nothing was installed"
        }

        $member = "termada-$target/termada.exe"
        & $tar -xzf (Join-Path $tmp $archive) -C $tmp $member
        if ($LASTEXITCODE -ne 0) { throw "termada install: $archive has no $member" }
        $new = Join-Path $tmp $member
        & $new --version | Out-Null
        if ($LASTEXITCODE -ne 0) {
            throw 'termada install: the downloaded termada does not run on this machine; nothing was installed'
        }

        New-Item -ItemType Directory -Force -Path $dir | Out-Null
        $installed = Join-Path $dir 'termada.exe'
        $placed = "$installed.install"
        Copy-Item -Force $new $placed
        # A running binary can be moved but not replaced.
        if (Test-Path $installed) {
            $aside = Join-Path $dir 'termada.old'
            Remove-Item -Force -ErrorAction SilentlyContinue $aside
            if (Test-Path $aside) { $aside = Join-Path $dir "termada.old-$PID" }
            Move-Item -Force $installed $aside
        }
        Move-Item $placed $installed
        # Best-effort cleanup of previous displaced binaries that are no longer running.
        Get-ChildItem -Path $dir -Filter 'termada.old*' -ErrorAction SilentlyContinue |
            Remove-Item -Force -ErrorAction SilentlyContinue
        Write-Output "Installed $(& $installed --version) at $installed"

        $normDir = $dir.TrimEnd('\')
        $inPath = ($env:Path -split ';') | ForEach-Object { $_.TrimEnd('\') } | Where-Object { $_ -ieq $normDir }
        if (-not $inPath) {
            Write-Output "Add $dir to your PATH to run termada."
        }
        Write-Output 'Run termada to start. If it was running already, termada upgrade moves its daemon onto this binary, keeping every pane.'
    } finally {
        $client.Dispose()
        Remove-Item -Recurse -Force -ErrorAction SilentlyContinue $tmp
    }
}

Install-Termada
