# Exercises preview packaging with a synthetic desktop executable and the built bridge.
# Requires the same Node runtime and bridge build as package-desktop.ps1.
# Validates strict default rejection of desktop crate notice gaps before artifact
# publication, and successful -LocalSmokeOnly packaging with its distinct ZIP name,
# non-distributable marker, and included desktop-crates/manifest.json gap manifest.
# Runs the extracted FFmpeg tools with no third-party programs on PATH.
$ErrorActionPreference = 'Stop'
$repository = (Resolve-Path -LiteralPath (Join-Path $PSScriptRoot '..')).Path
$temp = Join-Path ([System.IO.Path]::GetTempPath()) ("whats-rs preview test " + [guid]::NewGuid())
$package = Join-Path $PSScriptRoot 'package-desktop.ps1'
$fixtureExe = Join-Path $temp 'fixture.exe'
$bridge = Join-Path $temp 'fixture-bridge'
$strictOutput = Join-Path $temp 'strict-artifacts'
$output = Join-Path $temp 'artifacts'
$unpacked = Join-Path $temp 'unpacked'
$zipName = 'whats-rs-desktop-preview-windows-x64-local-smoke-only.zip'
$previewZipName = 'whats-rs-desktop-preview-windows-x64.zip'
$zip = Join-Path $output $zipName

try {
    New-Item -ItemType Directory -Path $temp | Out-Null
    Set-Content -LiteralPath $fixtureExe -Value 'Synthetic, never executed'
    Copy-Item -LiteralPath (Join-Path $repository 'bridge/dist') -Destination $bridge -Recurse

    Push-Location -LiteralPath $temp
    try {
        # Default packaging must reject unresolved crate notice gaps before
        # publishing and must preserve an existing distribution artifact.
        New-Item -ItemType Directory -Path $strictOutput | Out-Null
        $existingPreview = Join-Path $strictOutput $previewZipName
        [System.IO.File]::WriteAllText($existingPreview, 'existing preview sentinel', [System.Text.UTF8Encoding]::new($false))
        $strictRejected = $false
        try {
            & $package -DesktopExe 'fixture.exe' -BridgeDist 'fixture-bridge' -OutputDirectory 'strict-artifacts'
        } catch {
            $message = $_.Exception.Message
            if ($message -notlike '*Desktop crate notice assembly rejected packaging*' -or
                $message -notlike '*Explicit notice/source gaps remain*' -or
                $message -notlike '*-LocalSmokeOnly*') {
                throw
            }
            $strictRejected = $true
        }
        if (!$strictRejected) {
            throw 'Default packaging did not reject unresolved desktop crate notice gaps.'
        }
        if ((Get-Content -LiteralPath $existingPreview -Raw) -cne 'existing preview sentinel') {
            throw 'Strict gap rejection modified the existing preview artifact.'
        }
        $strictFiles = @(Get-ChildItem -LiteralPath $strictOutput -Force)
        if ($strictFiles.Count -ne 1 -or $strictFiles[0].Name -ne $previewZipName) {
            throw 'Strict gap rejection published an unexpected artifact.'
        }
        if (Test-Path -LiteralPath (Join-Path $strictOutput $zipName)) {
            throw 'Strict gap rejection created a local smoke artifact.'
        }

        # Explicit -LocalSmokeOnly allows the synthetic fixture to be packaged as
        # an isolated, distinctly named, non-distributable smoke ZIP.
        & $package -DesktopExe 'fixture.exe' -BridgeDist 'fixture-bridge' -OutputDirectory 'artifacts' -LocalSmokeOnly
    } finally {
        Pop-Location
    }

    if (!(Test-Path -LiteralPath $zip -PathType Leaf)) {
        throw "Missing local smoke ZIP: $zipName"
    }
    if (Test-Path -LiteralPath (Join-Path $output $previewZipName)) {
        throw 'LocalSmokeOnly must not publish the default distribution preview ZIP name.'
    }
    $hash = (Get-FileHash -LiteralPath $zip -Algorithm SHA256).Hash.ToLowerInvariant()
    if ((Get-Content -LiteralPath "$zip.sha256" -Raw) -cne "$hash  $zipName`n") {
        throw 'The local smoke SHA-256 sidecar does not match the ZIP.'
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
        'bridge/node_modules/@node-datachannel/win32-x64-msvc/node_datachannel.node',
        'media/ffmpeg.exe',
        'media/ffplay.exe',
        'media/LICENSE.txt',
        'media/source.txt',
        'LOCAL-SMOKE-ONLY.txt',
        'desktop-crates/CRATE-NOTICES.md',
        'desktop-crates/SOURCE-AVAILABILITY.md',
        'desktop-crates/manifest.json',
        'desktop-crates/manifest.csv',
        'desktop-crates/MPL-SOURCES/LICENSE-MPL-2.0.txt'
    )) {
        if (!(Test-Path -LiteralPath (Join-Path $unpacked $file) -PathType Leaf)) {
            throw "Missing ZIP entry: $file"
        }
    }

    # The smoke ZIP must carry the gap manifest and non-distributable marker.
    $crateManifest = Get-Content -LiteralPath (Join-Path $unpacked 'desktop-crates/manifest.json') -Raw | ConvertFrom-Json
    $gaps = @($crateManifest.gaps)
    if ($gaps.Count -le 0) {
        throw 'Expected explicit desktop crate notice gaps in the local smoke manifest.'
    }
    if ($crateManifest.counts.activePackages -le 0 -or $crateManifest.counts.mplSourcePackages -le 0) {
        throw 'The local smoke crate manifest has unexpected counts.'
    }
    $gapPackages = @($gaps | ForEach-Object { $_.package } | Sort-Object -Unique)
    foreach ($expectedGap in @('crc32c', 'oncemutex', 'openh264')) {
        if ($gapPackages -notcontains $expectedGap) {
            throw "Expected gap package missing from smoke manifest: $expectedGap"
        }
    }
    $marker = Get-Content -LiteralPath (Join-Path $unpacked 'LOCAL-SMOKE-ONLY.txt') -Raw
    if ($marker -notmatch 'NOT FOR DISTRIBUTION' -or
        $marker -notmatch 'desktop-crates/manifest\.json' -or
        $marker -notmatch "gap entries included in this archive: $($gaps.Count)") {
        throw 'The LOCAL-SMOKE-ONLY marker is missing required non-distributable/gap details.'
    }
    if (@($crateManifest.mplSources).Count -gt 0) {
        $mpl = @($crateManifest.mplSources)[0]
        $mplArchive = Join-Path (Join-Path $unpacked 'desktop-crates') ($mpl.archive -replace '/', '\')
        if (!(Test-Path -LiteralPath $mplArchive -PathType Leaf)) {
            throw "Missing MPL source archive in smoke ZIP: $($mpl.archive)"
        }
        if ((Get-FileHash -LiteralPath $mplArchive -Algorithm SHA256).Hash.ToLowerInvariant() -ne $mpl.sha256) {
            throw 'MPL source archive in smoke ZIP does not match manifest SHA-256.'
        }
    }
    $noticeChecked = 0
    foreach ($cratePackage in @($crateManifest.packages)) {
        foreach ($notice in @($cratePackage.notices)) {
            $noticePath = Join-Path (Join-Path $unpacked 'desktop-crates') ($notice.path -replace '/', '\')
            if (!(Test-Path -LiteralPath $noticePath -PathType Leaf)) {
                throw "Missing crate notice in smoke ZIP: $($notice.path)"
            }
            if ((Get-FileHash -LiteralPath $noticePath -Algorithm SHA256).Hash.ToLowerInvariant() -ne $notice.sha256) {
                throw "Crate notice hash mismatch in smoke ZIP: $($notice.path)"
            }
            $noticeChecked++
            if ($noticeChecked -ge 12) { break }
        }
        if ($noticeChecked -ge 12) { break }
    }
    if ($noticeChecked -eq 0) { throw 'No crate notices were checked in the smoke ZIP.' }

    # Compare the extracted files with the pinned cache and exercise the shipped tools.
    $media = Join-Path $unpacked 'media'
    foreach ($file in Get-ChildItem -LiteralPath (Join-Path $repository 'target/ffmpeg') -File) {
        $extracted = Join-Path $media $file.Name
        if (!(Test-Path -LiteralPath $extracted -PathType Leaf) -or
            (Get-FileHash -LiteralPath $extracted).Hash -ne (Get-FileHash -LiteralPath $file.FullName).Hash) {
            throw "The extracted media file does not match the pinned FFmpeg cache: $($file.Name)"
        }
    }
    $ffmpeg = Join-Path $media 'ffmpeg.exe'
    $originalPath = $env:PATH
    try {
        $env:PATH = "$env:SystemRoot\System32"
        foreach ($tool in 'ffmpeg', 'ffplay') {
            & (Join-Path $media "$tool.exe") -hide_banner -version | Out-Null
            if ($LASTEXITCODE -ne 0) { throw "The extracted $tool does not run without a global install." }
        }
        $encoders = & $ffmpeg -hide_banner -encoders | Out-String
        if ($LASTEXITCODE -ne 0 -or $encoders -notmatch 'libopus' -or $encoders -notmatch 'libopenh264') {
            throw 'The extracted FFmpeg lacks a required Opus or H.264 encoder.'
        }

        $voice = Join-Path $temp 'synthetic-voice.ogg'
        & $ffmpeg -hide_banner -loglevel error -f lavfi -i 'anullsrc=r=48000:cl=mono' -t 1 -c:a libopus $voice
        if ($LASTEXITCODE -ne 0 -or !(Test-Path -LiteralPath $voice -PathType Leaf) -or
            (Get-Item -LiteralPath $voice).Length -eq 0) {
            throw 'The extracted FFmpeg did not encode the synthetic Opus voice fixture.'
        }
    } finally {
        $env:PATH = $originalPath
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

    # An incomplete bridge must fail without replacing an existing smoke package.
    $native = Join-Path $bridge 'node_modules/@node-datachannel/win32-x64-msvc/node_datachannel.node'
    Remove-Item -LiteralPath $native
    $missingNativeRejected = $false
    try {
        & $package -DesktopExe $fixtureExe -BridgeDist $bridge -OutputDirectory $output -LocalSmokeOnly
    } catch {
        if ($_.Exception.Message -notlike 'Bridge runtime file is missing: *node_datachannel.node*') { throw }
        $missingNativeRejected = $true
    }
    if (!$missingNativeRejected -or (Get-FileHash -LiteralPath $zip).Hash.ToLowerInvariant() -ne $hash) {
        throw 'Packaging with a missing native binding did not preserve the existing smoke ZIP.'
    }
    Write-Output 'Desktop preview packaging test passed.'
} finally {
    if (Test-Path -LiteralPath $temp) { Remove-Item -LiteralPath $temp -Recurse -Force }
}
