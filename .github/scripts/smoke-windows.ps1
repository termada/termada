# Smoke test for Windows: a pane through a daemon crash, the terminal window,
# a plugin pane, and the installer. Each runs on a private home.
#
#   ./.github/scripts/smoke-windows.ps1 -Binary target\debug\termada.exe

param([Parameter(Mandatory)][string]$Binary)

$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true
$termada = (Resolve-Path $Binary).Path
$temp = Join-Path ([IO.Path]::GetTempPath()) "termada-smoke-$PID"
New-Item -ItemType Directory -Path $temp | Out-Null

function Stop-Home([string]$Root) {
    $env:TERMADA_HOME = $Root
    $pidFile = Join-Path $Root 'run\daemon.pid'
    if (-not (Test-Path $pidFile)) { return }
    foreach ($open in (& $termada pane list --json | ConvertFrom-Json)) {
        & $termada pane close $open.id
    }
    Stop-Process -Id (Get-Content $pidFile) -Force -ErrorAction SilentlyContinue
}

function Invoke-Check([string]$Name, [scriptblock]$Check) {
    $script:root = Join-Path $temp $Name
    $script:inner = "$script:root-inner"
    $script:pane = $null
    $env:TERMADA_HOME = $script:root
    Write-Output "--- $Name"
    try {
        & $Check
    } catch {
        $ErrorActionPreference = 'Continue'
        $PSNativeCommandUseErrorActionPreference = $false
        if ($script:pane) { & $termada pane read $script:pane }
        foreach ($folder in @($script:root, $script:inner)) {
            Get-ChildItem (Join-Path $folder 'logs') -File -ErrorAction SilentlyContinue |
                ForEach-Object { Write-Output "--- $($_.FullName)"; Get-Content $_.FullName -Tail 40 }
        }
        throw
    } finally {
        $ErrorActionPreference = 'Continue'
        $PSNativeCommandUseErrorActionPreference = $false
        Stop-Home $script:inner
        Stop-Home $script:root
        $ErrorActionPreference = 'Stop'
        $PSNativeCommandUseErrorActionPreference = $true
    }
}

function New-Pane {
    $script:pane = (& $termada workspace new --json | ConvertFrom-Json).pane
}

Invoke-Check 'crash' {
    New-Pane
    & $termada pane run $script:pane 'Write-Output ("first-" + (40 + 2))'
    & $termada pane wait-output $script:pane --match first-42 --timeout 30000
    Stop-Process -Id (Get-Content (Join-Path $script:root 'run\daemon.pid')) -Force
    Start-Sleep -Seconds 1
    & $termada pane run $script:pane 'Write-Output ("second-" + (40 + 3))'
    & $termada pane wait-output $script:pane --match second-43 --timeout 30000
}

Invoke-Check 'window' {
    New-Item -ItemType Directory -Path (Join-Path $temp 'win-box') | Out-Null
    New-Pane
    # The folder's name is split so the typed command cannot match it.
    $line = "cd (Join-Path '$temp' ('win' + '-box')); `$env:TERMADA_HOME = '$script:inner'; " +
        'Remove-Item Env:TERMADA_ENV, Env:TERMADA_PANE_ID, Env:TERMADA_SOCKET_PATH; ' +
        "& '$termada' --local; Write-Output ('left-' + (40 + 4))"
    & $termada pane run $script:pane $line
    & $termada pane wait-output $script:pane --match win-box --timeout 60000
    & $termada pane send-keys $script:pane C-b q
    & $termada pane wait-output $script:pane --match left-44 --timeout 30000
}

Invoke-Check 'plugin' {
    New-Pane
    Push-Location $temp
    try {
        & $termada plugin new hello
        $opened = & $termada plugin pane open --plugin hello --entrypoint main --target-pane $script:pane |
            ConvertFrom-Json
    } finally {
        Pop-Location
    }
    $script:pane = $opened.result.plugin_pane.pane.pane_id
    & $termada pane wait-output $script:pane --match 'This pane belongs to hello' --timeout 30000
}

Write-Output '--- install'
$target = 'x86_64-pc-windows-msvc'
$dist = Join-Path $temp 'dist'
$folder = Join-Path $dist "termada-$target"
New-Item -ItemType Directory -Force -Path $folder | Out-Null
Copy-Item $termada $folder
$bytes = [IO.File]::ReadAllBytes((Join-Path $folder 'termada.exe'))
$text = [Text.Encoding]::Latin1.GetString($bytes)
if ($text.Contains('VCRUNTIME140', [StringComparison]::OrdinalIgnoreCase)) {
    throw 'the binary needs the Visual C++ runtime'
}
$archive = "termada-$target.tar.gz"
& "$env:SystemRoot\System32\tar.exe" -czf (Join-Path $dist $archive) -C $dist "termada-$target"
$hash = (Get-FileHash -Algorithm SHA256 -Path (Join-Path $dist $archive)).Hash.ToLower()
Set-Content -Path (Join-Path $dist 'SHA256SUMS') -Value "$hash  $archive" -Encoding Ascii
$env:TERMADA_RELEASE_URL = ([Uri]$dist).AbsoluteUri
$env:TERMADA_INSTALL_DIR = Join-Path $temp 'installed'
& powershell.exe -NoProfile -ExecutionPolicy Bypass -File (Join-Path $PSScriptRoot '..\..\scripts\install.ps1')
& (Join-Path $env:TERMADA_INSTALL_DIR 'termada.exe') --version
