#Requires -Version 7.0
[CmdletBinding(DefaultParameterSetName = 'Preview')]
param(
    [Parameter(Mandatory, ParameterSetName = 'Preview')][string]$ZipPath,
    [Parameter(Mandatory, ParameterSetName = 'Preview')]
    [ValidatePattern('\A[0-9a-fA-F]{64}\z')][string]$ExpectedSha256,
    [Parameter(ParameterSetName = 'Preview')][switch]$TwoHours,
    [Parameter(Mandatory, ParameterSetName = 'Fixture')][switch]$FixtureOnly
)

$ErrorActionPreference = 'Stop'
$fixtures = Join-Path $PSScriptRoot 'desktop-preview-fixtures'
$temp = [IO.Path]::GetTempPath()
if ($env:LOCALAPPDATA) {
    $agentTemp = Join-Path $env:LOCALAPPDATA 'Temp/opencode'
    if (Test-Path -LiteralPath $agentTemp -PathType Container) { $temp = $agentTemp }
}
$root = Join-Path $temp ("whats-rs-preview-soak-" + [guid]::NewGuid())
$profile = Join-Path $root 'profile'
$settings = Join-Path $profile 'whats-rs-preview/config'
$archive = Join-Path $profile 'whats-rs-preview/state/accounts/1/baileys'
$markers = Join-Path $root 'markers'
$stage = Join-Path $root 'preview'
$node = Join-Path $stage 'runtime/node.exe'
$bridgeFile = Join-Path $stage 'bridge/bridge.mjs'
$credential = $null
$app = $null
$bridge = $null
$result = $null

function New-TestProcessInfo([string]$Executable) {
    $info = [Diagnostics.ProcessStartInfo]::new($Executable)
    $info.UseShellExecute = $false
    $info.CreateNoWindow = $true
    $info.Environment['DAK_DATA'] = $profile
    $info.Environment['DAK_PREVIEW_TEST_ROOT'] = $root
    foreach ($variable in 'DAK_BRIDGE', 'DAK_NODE', 'NODE_OPTIONS', 'NODE_PATH', 'NODE_V8_COVERAGE', 'NODE_COMPILE_CACHE') {
        [void]$info.Environment.Remove($variable)
    }
    return $info
}

function Get-TestBridge([string]$RunDirectory) {
    $pidFile = Join-Path $RunDirectory 'pid'
    if (!(Test-Path -LiteralPath $pidFile -PathType Leaf)) { return }
    $bridgeId = [int](Get-Content -LiteralPath $pidFile -Raw)
    $process = Get-Process -Id $bridgeId -ErrorAction SilentlyContinue
    if (!$process) { return }
    if ([string]::Equals($process.Path, [IO.Path]::GetFullPath($node), [StringComparison]::OrdinalIgnoreCase)) {
        # Retain the OS process handle across exit; do not rely on a reusable PID.
        [void]$process.Handle
        return $process
    }
    $process.Dispose()
}

function Assert-TestPreviewAlive {
    if ($app.HasExited) { throw "Preview exited early (code $($app.ExitCode))." }
    if (Test-Path -LiteralPath (Join-Path $profile 'whats-rs-preview/state/panic.log')) {
        throw 'The isolated preview recorded a panic.'
    }
}

function Wait-TestConnection([int]$Generation) {
    $run = Join-Path $markers "bridge-$Generation"
    $timer = [Diagnostics.Stopwatch]::StartNew()
    do {
        Assert-TestPreviewAlive
        $problem = Join-Path $run 'error'
        if (Test-Path -LiteralPath $problem) { throw "Bridge $Generation`: $(Get-Content -LiteralPath $problem -Raw)" }
        if (Test-Path -LiteralPath (Join-Path $markers "bridge-$($Generation + 1)")) {
            throw "Bridge $Generation restarted unexpectedly."
        }
        if (Test-Path -LiteralPath (Join-Path $run 'ready')) {
            $app.Refresh()
            if ($app.MainWindowHandle -ne [IntPtr]::Zero -and $app.Responding) {
                $process = Get-TestBridge $run
                if (!$process) { throw "Fixture $Generation is not running from the bundled Node path." }
                return $process
            }
        }
        Start-Sleep -Milliseconds 100
    } while ($timer.Elapsed.TotalSeconds -lt 45)
    throw "Timed out waiting for the preview window and synthetic connection $Generation."
}

function Stop-TestProcess($Process) {
    if ($Process -and !$Process.HasExited) {
        $Process.Kill($true)
        if (!$Process.WaitForExit(5000)) { throw 'Timed out cleaning up a test process.' }
    }
}

try {
    New-Item -ItemType Directory -Path $settings, $archive, $markers | Out-Null
    foreach ($file in 'accounts.json', 'settings.json') {
        Copy-Item -LiteralPath (Join-Path $fixtures $file) -Destination $settings
    }

    if ($FixtureOnly) {
        $info = New-TestProcessInfo (Get-Command node -CommandType Application | Select-Object -First 1).Source
        $info.ArgumentList.Add((Join-Path $fixtures 'check.mjs'))
        $app = [Diagnostics.Process]::Start($info)
        if (!$app.WaitForExit(20000) -or $app.ExitCode -ne 0) { throw 'Offline fixture check failed.' }
    } else {
        if (!$IsWindows -or ![Environment]::UserInteractive) {
            throw 'The packaged soak needs an interactive Windows session. Use -FixtureOnly for headless CI.'
        }
        $zip = Join-Path $root 'preview.zip'
        Copy-Item -LiteralPath $ZipPath -Destination $zip
        $hash = (Get-FileHash -LiteralPath $zip -Algorithm SHA256).Hash.ToLowerInvariant()
        if ($hash -ne $ExpectedSha256) { throw 'Preview ZIP SHA-256 does not match the supplied hash.' }
        [IO.Compression.ZipFile]::ExtractToDirectory($zip, $stage)
        $exe = Join-Path $stage 'whats-rs.exe'
        foreach ($file in $exe, $node, $bridgeFile) {
            if (!(Test-Path -LiteralPath $file -PathType Leaf)) { throw "Preview ZIP is missing $file." }
        }

        # Replace the staged bridge as well as setting the override: even the
        # bundled fallback must only be able to run the offline fixture.
        Copy-Item -LiteralPath (Join-Path $fixtures 'bridge.mjs') -Destination $bridgeFile -Force
        if (!('PreviewSoakCredential' -as [type])) {
            Add-Type -LiteralPath (Join-Path $fixtures 'ArchiveCredential.cs')
        }
        $credential = [PreviewSoakCredential]::Target($profile, $archive)
        $info = New-TestProcessInfo $exe
        $info.WorkingDirectory = $stage
        $info.Environment['DAK_BRIDGE'] = $bridgeFile
        $info.Environment['DAK_PREVIEW_TEST_NODE'] = $node
        $info.Environment['RUST_LOG'] = 'off'
        $app = [Diagnostics.Process]::Start($info)

        $generation = 1
        $bridge = Wait-TestConnection $generation
        $app.Refresh()
        $bridge.Refresh()
        $initial = $app.WorkingSet64 + $bridge.WorkingSet64
        $peak = $initial
        $duration = if ($TwoHours) { 7200 } else { 5 }
        $timer = [Diagnostics.Stopwatch]::StartNew()
        $nextDrop = 0
        do {
            if ($timer.Elapsed.TotalSeconds -ge $nextDrop) {
                # Abruptly end only the verified child so the app has to
                # reconnect on its own. No UI input or real transport link.
                if ($bridge.HasExited) { throw 'Fixture exited before the planned disconnect.' }
                $bridge.Kill()
                if (!$bridge.WaitForExit(5000)) { throw 'Timed out simulating a bridge disconnect.' }
                $bridge.Dispose()
                $bridge = $null
                $generation++
                $bridge = Wait-TestConnection $generation
                $nextDrop = $timer.Elapsed.TotalSeconds + 300
                $seen = [Diagnostics.Stopwatch]::StartNew()
                $heartbeatTime = $null
                $heartbeat = Join-Path (Join-Path $markers "bridge-$generation") 'heartbeat'
            }
            Assert-TestPreviewAlive
            $app.Refresh()
            $bridge.Refresh()
            if ($bridge.HasExited) { throw "Bridge $generation exited unexpectedly." }
            if ($app.MainWindowHandle -eq [IntPtr]::Zero -or !$app.Responding) {
                throw 'The preview window stopped responding.'
            }
            $recentBeat = Get-Item -LiteralPath $heartbeat -ErrorAction SilentlyContinue
            if ($recentBeat -and $heartbeatTime -ne $recentBeat.LastWriteTimeUtc) {
                $heartbeatTime = $recentBeat.LastWriteTimeUtc
                $seen.Restart()
            }
            if ($seen.Elapsed.TotalSeconds -gt 45) { throw "Bridge $generation stopped receiving heartbeats." }
            $final = $app.WorkingSet64 + $bridge.WorkingSet64
            $peak = [Math]::Max($peak, $final)
            Start-Sleep -Seconds 1
        } while ($timer.Elapsed.TotalSeconds -lt $duration)

        if (!$app.CloseMainWindow() -or !$app.WaitForExit(15000) -or $app.ExitCode -ne 0) {
            throw 'The preview did not exit cleanly when its window was closed.'
        }
        $shutdown = Join-Path (Join-Path $markers "bridge-$generation") 'shutdown'
        if (!$bridge.WaitForExit(5000) -or $bridge.ExitCode -ne 0 -or !(Test-Path -LiteralPath $shutdown)) {
            throw 'The final fixture did not acknowledge shutdown and exit cleanly.'
        }
        if (Test-Path -LiteralPath (Join-Path $markers "bridge-$($generation + 1)")) {
            throw 'An unexpected replacement bridge started before shutdown.'
        }
        if (Test-Path -LiteralPath (Join-Path $profile 'whats-rs-preview/state/panic.log')) {
            throw 'The isolated preview recorded a panic during shutdown.'
        }
        $result = [ordered]@{
            result = 'pass'
            mode = if ($TwoHours) { 'two-hour-soak' } else { 'smoke' }
            zipSha256 = $hash
            windowsVersion = [Environment]::OSVersion.Version.ToString()
            runSeconds = [Math]::Round($timer.Elapsed.TotalSeconds, 1)
            reconnects = $generation - 1
            combinedWorkingSetMiB = [ordered]@{
                initial = [Math]::Round($initial / 1MB, 1)
                peak = [Math]::Round($peak / 1MB, 1)
                final = [Math]::Round($final / 1MB, 1)
            }
            gracefulShutdown = $true
        }
    }
} finally {
    $cleanupErrors = [System.Collections.Generic.List[string]]::new()
    foreach ($process in $app, $bridge) {
        try { Stop-TestProcess $process } catch { $cleanupErrors.Add($_.Exception.Message) }
        finally { if ($process) { $process.Dispose() } }
    }
    # If startup or recovery failed before obtaining a handle, find any
    # remaining children by PID marker and exact per-run executable path.
    foreach ($run in Get-ChildItem -LiteralPath $markers -Directory -ErrorAction SilentlyContinue) {
        $process = $null
        try {
            $process = Get-TestBridge $run.FullName
            Stop-TestProcess $process
        } catch { $cleanupErrors.Add($_.Exception.Message) }
        finally { if ($process) { $process.Dispose() } }
    }
    for ($i = 0; $i -lt 10 -and (Test-Path -LiteralPath $root); $i++) {
        Remove-Item -LiteralPath $root -Recurse -Force -ErrorAction SilentlyContinue
        if (Test-Path -LiteralPath $root) { Start-Sleep -Milliseconds 300 }
    }
    if (Test-Path -LiteralPath $root) {
        $cleanupErrors.Add("Could not remove temporary directory $root.")
    } elseif ($credential) {
        try { [PreviewSoakCredential]::Remove($credential) } catch { $cleanupErrors.Add($_.Exception.Message) }
    }
    if ($cleanupErrors.Count) { throw ('Preview smoke cleanup failed: ' + ($cleanupErrors -join ' ')) }
}
if ($result) { $result | ConvertTo-Json -Depth 3 }
