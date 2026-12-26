# Launches dist\whats-rs.exe from a clean folder with no Node or bridge beside
# it, proving the embedded runtime unpacks and the window, bridge and store work.
param([switch]$Mcp)
$ErrorActionPreference = 'Stop'
$root = Join-Path $env:TEMP ("whats-rs-test-" + [guid]::NewGuid())
$oldData = $env:DAK_DATA
$oldBridge = $env:DAK_BRIDGE
$app = $null
$node = $null
try {
    New-Item -ItemType Directory -Force $root | Out-Null
    $exe = Join-Path $root 'whats-rs.exe'
    $profile = Join-Path $root 'profile'
    Copy-Item "$PSScriptRoot\..\dist\whats-rs.exe" $exe
    $env:DAK_DATA = $profile
    Remove-Item Env:\DAK_BRIDGE -ErrorAction SilentlyContinue

    if ($Mcp) {
        $info = [System.Diagnostics.ProcessStartInfo]::new($exe, '--mcp')
        $info.UseShellExecute = $false
        $info.RedirectStandardInput = $true
        $info.RedirectStandardOutput = $true
        $app = [System.Diagnostics.Process]::Start($info)
    } else {
        $app = Start-Process $exe -PassThru
    }
    if (!$app.WaitForInputIdle(30000)) { throw 'No window event loop' }
    if ($app.WaitForExit(8000)) { throw "Unexpected exit: $($app.ExitCode)" }
    $app.Refresh()
    if ($Mcp) {
        foreach ($request in @(
            '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"smoke","version":"1"}}}',
            '{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"read_recent","arguments":{}}}'
        )) {
            $app.StandardInput.WriteLine($request)
            $line = $app.StandardOutput.ReadLineAsync()
            if (!$line.Wait(10000)) { throw 'MCP response timed out' }
            $reply = $line.Result | ConvertFrom-Json
            if ($reply.id -ne ($request | ConvertFrom-Json).id) { throw 'Unexpected MCP response' }
            if ($reply.id -eq 1) {
                if ($reply.result.serverInfo.name -ne 'whats-rs') { throw 'Unexpected server' }
                Write-Host "MCP version $($reply.result.serverInfo.version)"
                $app.StandardInput.WriteLine('{"jsonrpc":"2.0","method":"notifications/initialized"}')
            } elseif ($reply.result.isError -ne $true) { throw 'Unapproved read succeeded' }
        }
    }

    for ($i = 0; $i -lt 120 -and !$node; $i++) {
        $node = Get-Process node -ErrorAction SilentlyContinue |
            Where-Object { $_.Path -and $_.Path.StartsWith($profile, [StringComparison]::OrdinalIgnoreCase) } |
            Select-Object -First 1
        if (!$node) { Start-Sleep -Milliseconds 250 }
    }
    $bridge = Get-ChildItem (Join-Path $profile 'bundles') -Recurse -Filter 'bridge.mjs' -ErrorAction SilentlyContinue | Select-Object -First 1
    if (!$app.MainWindowHandle -or !$app.Responding -or !$node -or !$bridge -or !(Test-Path (Join-Path $profile 'dak.db'))) {
        throw 'Window, embedded bridge or local store missing'
    }
    # Voice messages, videos and calls must work on a PC without FFmpeg.
    $media = Join-Path (Split-Path (Split-Path $bridge.FullName)) 'media'
    $oldPath = $env:PATH
    try {
        $env:PATH = "$env:SystemRoot\System32"
        foreach ($tool in 'ffmpeg', 'ffplay') {
            & (Join-Path $media "$tool.exe") -hide_banner -version | Out-Null
            if ($LASTEXITCODE -ne 0) { throw "The bundled $tool does not run" }
        }
        $encoders = & (Join-Path $media 'ffmpeg.exe') -hide_banner -encoders | Out-String
        if ($encoders -notmatch 'libopus' -or $encoders -notmatch 'libopenh264') { throw 'The bundled FFmpeg lacks an encoder' }
    } finally { $env:PATH = $oldPath }
    'Working set (MiB): whats-rs {0:N1}, bridge {1:N1}' -f ($app.WorkingSet64 / 1MB), ($node.WorkingSet64 / 1MB)

    if (!$app.CloseMainWindow() -or !$app.WaitForExit(10000) -or $app.ExitCode -ne 0) { throw 'Failed clean shutdown' }
    if (!$node.WaitForExit(5000)) { throw 'Orphaned bundled Node process' }
} finally {
    if ($app -and !$app.HasExited) { $app.Kill(); $app.WaitForExit(5000) | Out-Null }
    if ($node -and !$node.HasExited) { $node.Kill(); $node.WaitForExit(5000) | Out-Null }
    $env:DAK_DATA = $oldData
    $env:DAK_BRIDGE = $oldBridge
    # Windows can hold the extracted node.exe for a moment after exit.
    for ($i = 0; $i -lt 10 -and (Test-Path $root); $i++) {
        Remove-Item -Recurse -Force $root -ErrorAction SilentlyContinue
        if (Test-Path $root) { Start-Sleep -Milliseconds 300 }
    }
}
