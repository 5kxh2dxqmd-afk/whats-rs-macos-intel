# Builds the current source and installs it over the installed Dak: the app and
# its connection service together, so the two never disagree. If the new build
# does not start, both go back to what they were. Chats and the login are kept.
param([switch]$SkipBridge)

$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot
$home_ = Join-Path $env:LOCALAPPDATA 'Programs\Dak'
$exe = Join-Path $home_ 'dak.exe'
$bridge = Join-Path $home_ 'bridge'
if (!(Test-Path $exe)) { throw 'Install Dak before running the preview updater.' }

function Close-Dak {
    $running = Get-Process dak -ErrorAction SilentlyContinue | Where-Object Path -eq $exe
    foreach ($p in $running) {
        if (!$p.CloseMainWindow() -or !$p.WaitForExit(10000)) { throw 'Dak did not close.' }
    }
}
function Switch-In($next, $live) {
    $old = "$live.previous"
    if (Test-Path $old) { Remove-Item -Recurse -Force $old }
    Move-Item $live $old
    Move-Item $next $live
}
function Switch-Back($live) {
    if (!(Test-Path "$live.previous")) { return }
    if (Test-Path $live) { Remove-Item -Recurse -Force $live }
    Move-Item "$live.previous" $live
}

$cargo = (Get-Command cargo.exe -ErrorAction SilentlyContinue).Source
if (!$cargo) { $cargo = Join-Path $HOME '.cargo\bin\cargo.exe' }
$target = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { Join-Path $root 'target' }

Push-Location $root
try {
    & $cargo build --locked --profile preview --features preview
    if ($LASTEXITCODE) { throw 'Preview build failed. The installed app was not changed.' }
    if (Test-Path "$exe.next") { Remove-Item -Force "$exe.next" }
    Copy-Item (Join-Path $target 'preview\dak.exe') "$exe.next"
    if (!$SkipBridge) {
        Push-Location bridge
        try { & npm.cmd run build } finally { Pop-Location }
        if ($LASTEXITCODE) { throw 'Bridge build failed. The installed app was not changed.' }
        if (Test-Path "$bridge.next") { Remove-Item -Recurse -Force "$bridge.next" }
        Copy-Item -Recurse bridge\dist "$bridge.next"
    }

    Close-Dak
    $changed = @()
    try {
        $changed += $exe; Switch-In "$exe.next" $exe
        if (!$SkipBridge) { $changed += $bridge; Switch-In "$bridge.next" $bridge }
        $app = Start-Process $exe -PassThru
        if (!$app.WaitForInputIdle(10000)) { throw 'Preview window did not start.' }
        Start-Sleep 3
        $app.Refresh()
        if ($app.HasExited -or !$app.MainWindowHandle -or !$app.Responding) { throw 'Preview window did not respond.' }
        'Dak preview updated and running.'
    } catch {
        if ($app -and !$app.HasExited) { $app.Kill(); $app.WaitForExit(5000) | Out-Null }
        $changed | ForEach-Object { Switch-Back $_ }
        Start-Process $exe
        throw
    }
} finally {
    Pop-Location
}
