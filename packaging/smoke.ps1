$ErrorActionPreference = 'Stop'
$root = Join-Path $env:TEMP ("dak-test-" + [guid]::NewGuid())
$oldRoot = $env:DAK_TEST_ROOT
$oldData = $env:DAK_DATA
try {
    $env:DAK_TEST_ROOT = $root
    $env:DAK_DATA = Join-Path $root 'profile'
    Expand-Archive "$PSScriptRoot\..\dist\Dak-Windows-x64.zip" "$root\package"
    & "$root\package\install.cmd"
    if ($LASTEXITCODE) { throw 'Installation failed' }
    $app = Start-Process "$root\Dak\dak.exe" -PassThru
    if (!$app.WaitForInputIdle(20000)) { throw 'No window event loop' }
    if ($app.WaitForExit(8000)) { throw "Unexpected exit: $($app.ExitCode)" }
    $app.Refresh()
    $node = Get-Process node -ErrorAction SilentlyContinue | Where-Object Path -eq "$root\Dak\runtime\node.exe"
    if (!$app.MainWindowHandle -or !$app.Responding -or !$node -or !(Test-Path "$root\profile\dak.db")) {
        throw 'Window, bridge or local store missing'
    }
    'Working set (MiB): Dak {0:N1}, Node {1:N1}' -f ($app.WorkingSet64/1MB),($node.WorkingSet64/1MB)
    if (!$app.CloseMainWindow() -or !$app.WaitForExit(10000) -or $app.ExitCode -ne 0) { throw 'Failed clean shutdown' }
    if (!$node.WaitForExit(5000)) { throw 'Orphaned Node process' }
} finally {
    if ($app -and !$app.HasExited) { $app.Kill() }
    $env:DAK_TEST_ROOT = $oldRoot
    $env:DAK_DATA = $oldData
    if (Test-Path $root) { Remove-Item -Recurse -Force $root }
}
