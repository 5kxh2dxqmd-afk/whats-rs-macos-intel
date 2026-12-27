# Exercises preview packaging with a synthetic desktop executable and the built bridge.
# Requires the same Node runtime and bridge build as package-desktop.ps1.
$ErrorActionPreference = 'Stop'
$repository = (Resolve-Path -LiteralPath (Join-Path $PSScriptRoot '..')).Path
$temp = Join-Path ([System.IO.Path]::GetTempPath()) ("whats-rs preview test " + [guid]::NewGuid())
$package = Join-Path $PSScriptRoot 'package-desktop.ps1'
$fixtureExe = Join-Path $temp 'fixture.exe'
$bridge = Join-Path $temp 'fixture-bridge'
$output = Join-Path $temp 'artifacts'
$unpacked = Join-Path $temp 'unpacked'
$zipName = 'whats-rs-desktop-preview-windows-x64.zip'
$zip = Join-Path $output $zipName

try {
    New-Item -ItemType Directory -Path $temp | Out-Null
    Set-Content -LiteralPath $fixtureExe -Value 'Synthetic, never executed'
    Copy-Item -LiteralPath (Join-Path $repository 'bridge/dist') -Destination $bridge -Recurse

    Push-Location -LiteralPath $temp
    try {
        & $package -DesktopExe 'fixture.exe' -BridgeDist 'fixture-bridge' -OutputDirectory 'artifacts'
    } finally {
        Pop-Location
    }
    $hash = (Get-FileHash -LiteralPath $zip -Algorithm SHA256).Hash.ToLowerInvariant()
    if ((Get-Content -LiteralPath "$zip.sha256" -Raw) -cne "$hash  $zipName`n") {
        throw 'The SHA-256 sidecar does not match the ZIP.'
    }
    Expand-Archive -LiteralPath $zip -DestinationPath $unpacked
    $exe = Join-Path $unpacked 'whats-rs.exe'
    if ((Get-FileHash -LiteralPath $exe).Hash -ne (Get-FileHash -LiteralPath $fixtureExe).Hash) {
        throw 'The renamed executable does not match the input.'
    }
    foreach ($file in @(
        'THIRD_PARTY_NOTICES.md',
        'licenses/Node.js-LICENSE.txt',
        'desktop/THIRD-PARTY-NOTICES.md',
        'desktop/assets/sounds/README.md',
        'bridge/baileys_voip_bg.wasm',
        'bridge/wasm/simd.wasm',
        'bridge/node_modules/@node-datachannel/win32-x64-msvc/node_datachannel.node'
    )) {
        if (!(Test-Path -LiteralPath (Join-Path $unpacked $file) -PathType Leaf)) {
            throw "Missing ZIP entry: $file"
        }
    }

    # Call only hello, using the extracted runtime and an empty synthetic profile.
    $node = Join-Path $unpacked 'runtime/node.exe'
    $script = Join-Path $unpacked 'bridge/bridge.mjs'
    $state = Join-Path $temp 'synthetic-bridge-state'
    $hello = '{"id":1,"method":"hello","params":{"protocol":1}}' |
        & $node --no-warnings $script $state | ConvertFrom-Json
    if ($LASTEXITCODE -ne 0 -or $hello.id -ne 1 -or $hello.ok.protocol -ne 1 -or !$hello.ok.store) {
        throw 'The extracted bridge did not return a compatible hello response.'
    }

    # An incomplete bridge must fail without replacing an existing package.
    $native = Join-Path $bridge 'node_modules/@node-datachannel/win32-x64-msvc/node_datachannel.node'
    Remove-Item -LiteralPath $native
    $missingNativeRejected = $false
    try {
        & $package -DesktopExe $fixtureExe -BridgeDist $bridge -OutputDirectory $output
    } catch {
        if ($_.Exception.Message -notlike 'Bridge runtime file is missing: *node_datachannel.node*') { throw }
        $missingNativeRejected = $true
    }
    if (!$missingNativeRejected -or (Get-FileHash -LiteralPath $zip).Hash.ToLowerInvariant() -ne $hash) {
        throw 'Packaging with a missing native binding did not preserve the existing ZIP.'
    }
    Write-Output 'Desktop preview packaging test passed.'
} finally {
    if (Test-Path -LiteralPath $temp) { Remove-Item -LiteralPath $temp -Recurse -Force }
}
