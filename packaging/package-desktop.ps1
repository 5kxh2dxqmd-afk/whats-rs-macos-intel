# Packages the already-built Windows x64 desktop preview.
# Build the bridge with npm ci and npm run build in bridge/ (include optional dependencies).
# Build the desktop with cargo build --locked --release in desktop/.
# Run with PowerShell 7 and Node.js 26.3.1 x64 (the version covered by the bundled notices).
# Reuses the pinned FFmpeg tools from target\ffmpeg (fetched on demand).
# Extract the ZIP before running whats-rs.exe; keep the sibling directories in place.
# Default builds fail closed before publishing an artifact while desktop crate
# notice/source gaps or legal-review items remain. -LocalSmokeOnly permits those
# pending items and produces a distinctly named, non-distributable smoke ZIP with
# LOCAL-SMOKE-ONLY.txt and the desktop-crates/manifest.json records included.
# Usage: .\packaging\package-desktop.ps1 [-DesktopExe <file>] [-BridgeDist <dir>]
#          [-NodeExe <file>] [-OutputDirectory <dir>] [-LocalSmokeOnly]
# Default output: target\desktop-preview\whats-rs-desktop-preview-windows-x64.zip[.sha256]
# Local smoke output: whats-rs-desktop-preview-windows-x64-local-smoke-only.zip[.sha256]
[CmdletBinding()]
param(
    [string]$DesktopExe = (Join-Path $PSScriptRoot '..\desktop\target\release\zapfast.exe'),
    [string]$BridgeDist = (Join-Path $PSScriptRoot '..\bridge\dist'),
    [string]$NodeExe,
    [string]$OutputDirectory = (Join-Path $PSScriptRoot '..\target\desktop-preview'),
    [switch]$LocalSmokeOnly
)

$ErrorActionPreference = 'Stop'

if (!(Test-Path -LiteralPath $DesktopExe -PathType Leaf)) {
    throw "Desktop executable is missing: $DesktopExe. Build it in desktop/ with cargo build --locked --release, or pass -DesktopExe."
}
if (!$NodeExe) {
    $node = Get-Command node.exe -CommandType Application -ErrorAction SilentlyContinue | Select-Object -First 1
    if (!$node) { throw 'Install Node.js 26.3.1 x64 or pass -NodeExe.' }
    $NodeExe = $node.Source
}
if (!(Test-Path -LiteralPath $NodeExe -PathType Leaf)) {
    throw "Node executable is missing: $NodeExe"
}

if (!$LocalSmokeOnly -and (Test-Path -LiteralPath (Join-Path $BridgeDist 'BAILEYS-PREVIEW.txt'))) {
    throw 'The candidate bridge is restricted to -LocalSmokeOnly packaging.'
}
$bridgeFiles = @(
    'bridge.mjs',
    'baileys_voip_bg.wasm',
    'wasm/nosimd.wasm',
    'wasm/simd.wasm',
    'node_modules/node-datachannel/package.json',
    'node_modules/detect-libc/package.json',
    'node_modules/@node-datachannel/win32-x64-msvc/package.json',
    'node_modules/@node-datachannel/win32-x64-msvc/node_datachannel.node'
)
foreach ($file in $bridgeFiles) {
    $source = Join-Path $BridgeDist $file
    if (!(Test-Path -LiteralPath $source -PathType Leaf)) {
        throw "Bridge runtime file is missing: $source. Run npm ci and npm run build in bridge/ on Windows x64 with optional dependencies enabled."
    }
}

$OutputDirectory = [System.IO.Path]::GetFullPath($OutputDirectory, (Get-Location).ProviderPath)
$zipName = if ($LocalSmokeOnly) {
    'whats-rs-desktop-preview-windows-x64-local-smoke-only.zip'
} else {
    'whats-rs-desktop-preview-windows-x64.zip'
}
$temp = Join-Path ([System.IO.Path]::GetTempPath()) ("whats-rs-package-" + [guid]::NewGuid())
$stage = Join-Path $temp 'stage'
try {
    # Keep the notice paths at the archive root so their relative links still work.
    & "$PSScriptRoot\desktop-notices.ps1" -OutputDirectory $stage

    # Assemble Rust crate notices/sources before any artifact is published.
    # By default both explicit notice/source gaps and unresolved legal-review
    # items are fatal unless -LocalSmokeOnly was requested.
    $crateNotices = Join-Path $stage 'desktop-crates'
    try {
        if ($LocalSmokeOnly) {
            & "$PSScriptRoot\desktop-crate-notices.ps1" -OutputDirectory $crateNotices
        } else {
            & "$PSScriptRoot\desktop-crate-notices.ps1" -OutputDirectory $crateNotices -FailOnGaps -FailOnLegalReview
        }
    } catch {
        if ($LocalSmokeOnly) { throw }
        throw "Desktop crate notice assembly rejected packaging: $($_.Exception.Message) Use -LocalSmokeOnly to create a distinct non-distributable smoke ZIP."
    }

    if ($LocalSmokeOnly) {
        $crateManifestPath = Join-Path $crateNotices 'manifest.json'
        if (!(Test-Path -LiteralPath $crateManifestPath -PathType Leaf)) {
            throw 'Desktop crate notice assembly did not produce manifest.json.'
        }
        $crateManifest = Get-Content -LiteralPath $crateManifestPath -Raw | ConvertFrom-Json
        $gapEntries = @($crateManifest.gaps)
        $legalReviewEntries = @($crateManifest.legalReviewItems)
        $markerLines = @(
            'LOCAL SMOKE TEST ONLY - NOT FOR DISTRIBUTION',
            '',
            'This archive was produced by packaging/package-desktop.ps1 -LocalSmokeOnly.',
            'It is an isolated smoke-test artifact, not a distribution preview or release.',
            '',
            "Desktop crate notice/source gap entries included in this archive: $($gapEntries.Count)",
            "Desktop crate legal-review items pending in this archive: $($legalReviewEntries.Count)",
            'Default distribution packaging remains blocked while explicit gaps or legal-review items remain.',
            'See desktop-crates/manifest.json and desktop-crates/CRATE-NOTICES.md for the complete',
            'manifest, notice texts, MPL sources, gaps and legal-review items.',
            ''
        )
        if ($gapEntries.Count -gt 0) {
            $markerLines += 'Explicit notice/source gaps:'
            foreach ($gap in $gapEntries) {
                $markerLines += "- $($gap.package) $($gap.version) [$($gap.code)] $($gap.message)"
            }
            $markerLines += ''
        }
        if ($legalReviewEntries.Count -gt 0) {
            $markerLines += 'Legal-review items (not legal clearance):'
            foreach ($review in $legalReviewEntries) {
                if ($review.package) {
                    $markerLines += "- $($review.package) $($review.version): $($review.item)"
                } else {
                    $markerLines += "- General: $($review.item)"
                }
            }
            $markerLines += ''
        }
        [System.IO.File]::WriteAllText(
            (Join-Path $stage 'LOCAL-SMOKE-ONLY.txt'),
            (($markerLines -join "`n") + "`n"),
            [System.Text.UTF8Encoding]::new($false))
    }

    $runtime = Join-Path $stage 'runtime'
    New-Item -ItemType Directory -Path $runtime | Out-Null
    $stagedNode = Join-Path $runtime 'node.exe'
    $stagedBridge = Join-Path $stage 'bridge'
    Copy-Item -LiteralPath $NodeExe -Destination $stagedNode
    Copy-Item -LiteralPath $DesktopExe -Destination (Join-Path $stage 'whats-rs.exe')
    Copy-Item -LiteralPath $BridgeDist -Destination $stagedBridge -Recurse

    # The fetch script changes location; restore it for callers using relative paths.
    Push-Location
    try {
        & "$PSScriptRoot\fetch-ffmpeg.ps1"
    } finally {
        Pop-Location
    }
    $ffmpeg = Join-Path $PSScriptRoot '..\target\ffmpeg'
    foreach ($file in @(
        'ffmpeg.exe', 'ffplay.exe',
        'avcodec-62.dll', 'avdevice-62.dll', 'avfilter-11.dll', 'avformat-62.dll',
        'avutil-60.dll', 'swresample-6.dll', 'swscale-9.dll',
        'LICENSE.txt', 'source.txt'
    )) {
        $source = Join-Path $ffmpeg $file
        if (!(Test-Path -LiteralPath $source -PathType Leaf)) {
            throw "The pinned FFmpeg cache is incomplete: $source is missing. Remove target\ffmpeg\source.txt and rerun packaging\fetch-ffmpeg.ps1."
        }
    }
    Copy-Item -LiteralPath $ffmpeg -Destination (Join-Path $stage 'media') -Recurse

    # Exercise the same module resolution and native binding the bundle will use.
    $platform = & $stagedNode -p 'process.platform + "/" + process.arch + "/" + process.version'
    if ($LASTEXITCODE -ne 0 -or $platform -ne 'win32/x64/v26.3.1') {
        throw "Expected Windows x64 Node.js 26.3.1; runtime reported '$platform'."
    }
    Push-Location -LiteralPath $stagedBridge
    try {
        & $stagedNode --input-type=module -e 'await import("node-datachannel")'
        if ($LASTEXITCODE -ne 0) { throw 'The packaged Node runtime could not load node-datachannel.' }
    } finally {
        Pop-Location
    }

    $zip = Join-Path $temp $zipName
    $checksum = "$zip.sha256"
    Add-Type -AssemblyName System.IO.Compression.FileSystem
    [System.IO.Compression.ZipFile]::CreateFromDirectory(
        $stage, $zip, [System.IO.Compression.CompressionLevel]::Optimal, $false)
    $hash = (Get-FileHash -LiteralPath $zip -Algorithm SHA256).Hash.ToLowerInvariant()
    [System.IO.File]::WriteAllText($checksum, "$hash  $zipName`n", [System.Text.Encoding]::ASCII)

    New-Item -ItemType Directory -Force -Path $OutputDirectory | Out-Null
    $lockPath = Join-Path $OutputDirectory '.package-desktop.lock'
    $lock = [System.IO.FileStream]::new(
        $lockPath, [System.IO.FileMode]::OpenOrCreate, [System.IO.FileAccess]::Write,
        [System.IO.FileShare]::None, 4096, [System.IO.FileOptions]::DeleteOnClose)
    try {
        Move-Item -LiteralPath $zip, $checksum -Destination $OutputDirectory -Force
    } finally {
        $lock.Dispose()
    }
    if ($LocalSmokeOnly) {
        Write-Output 'Built a LOCAL SMOKE ONLY artifact (not for distribution; includes LOCAL-SMOKE-ONLY.txt and desktop-crates/manifest.json with explicit gaps/legal-review items).'
    }
    Write-Output "Built $(Join-Path $OutputDirectory $zipName)"
    Write-Output "Wrote $(Join-Path $OutputDirectory "$zipName.sha256") ($hash)"
} finally {
    if (Test-Path -LiteralPath $temp) { Remove-Item -LiteralPath $temp -Recurse -Force }
}
