# Regenerates the white-box shim for crates/dak/src/ui/mod.rs and runs the
# windowless iced interaction regression harness.
#
# The shim is a copy of the current production ui/mod.rs written under
# crates/dak/tests/, with only its three asset include paths rebased one level
# deeper. Production sources are never modified.
#
# Usage:
#   powershell -NoProfile -ExecutionPolicy Bypass -File packaging/ui-regression.ps1
#   powershell -NoProfile -ExecutionPolicy Bypass -File packaging/ui-regression.ps1 -Filter explore
param(
    [string]$Filter = 'ui::view::harness::tests::',
    [switch]$NoCapture
)

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$src = Join-Path $root 'crates\dak\src\ui\mod.rs'
$shimDir = Join-Path $root 'crates\dak\tests\ui_interaction\ui'
$shim = Join-Path $shimDir 'mod.rs'

if (!(Test-Path $src)) { throw "Missing production UI module: $src" }
New-Item -ItemType Directory -Force $shimDir | Out-Null
$text = [System.IO.File]::ReadAllText($src)
# The shim lives at crates/dak/tests/ui_interaction/ui, three directories below
# crates/dak, while production ui/mod.rs is two directories below it.
$text = $text.Replace('include_bytes!("../../assets/', 'include_bytes!("../../../assets/')
[System.IO.File]::WriteAllText($shim, $text, [System.Text.UTF8Encoding]::new($false))

$cargo = Join-Path $env:USERPROFILE '.cargo\bin\cargo.exe'
if (!(Test-Path $cargo)) {
    $cmd = Get-Command cargo -ErrorAction SilentlyContinue
    if (!$cmd) { throw 'cargo was not found on PATH or in ~/.cargo/bin' }
    $cargo = $cmd.Source
}

$testArgs = @('test', '--locked', '--offline', '--test', 'ui_interaction', '--', $Filter)
if (!$NoCapture) { $testArgs += '--nocapture' }
& $cargo @testArgs
exit $LASTEXITCODE
