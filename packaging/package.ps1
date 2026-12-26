# Builds the single-file Windows release: dist\whats-rs.exe.
# The bridge must already be built (cd bridge; npm ci; npm run build).
$ErrorActionPreference = 'Stop'
Set-Location "$PSScriptRoot\.."

if (!(Test-Path 'bridge\dist\bridge.mjs')) {
    throw 'bridge\dist\bridge.mjs is missing. Run: cd bridge; npm ci; npm run build'
}
$cargo = Join-Path $env:USERPROFILE '.cargo\bin\cargo.exe'
if (!(Test-Path $cargo)) {
    $cmd = Get-Command cargo -ErrorAction SilentlyContinue
    if (!$cmd) { throw 'cargo was not found on PATH or in ~/.cargo/bin' }
    $cargo = $cmd.Source
}

& "$PSScriptRoot\fetch-ffmpeg.ps1"

# Stage exactly what a standalone install needs and compress it. build.rs embeds
# the archive into dak.exe, so the resulting binary runs without Node or an installer.
$stage = 'target\bundle-stage'
$zip = Join-Path (Get-Location) 'target\bundle.zip'
if (Test-Path $stage) { Remove-Item -Recurse -Force $stage }
if (Test-Path $zip) { Remove-Item -Force $zip }
New-Item -ItemType Directory -Force $stage | Out-Null
Copy-Item (Get-Command node.exe).Source "$stage\node.exe"
Copy-Item -Recurse 'bridge\dist' "$stage\bridge"
Copy-Item -Recurse 'target\ffmpeg' "$stage\media"
Copy-Item -Recurse 'licenses' "$stage\licenses"
Copy-Item 'LICENSE', 'THIRD_PARTY_NOTICES.md' $stage
Add-Type -AssemblyName System.IO.Compression.FileSystem
[System.IO.Compression.ZipFile]::CreateFromDirectory(
    (Resolve-Path $stage).Path, $zip,
    [System.IO.Compression.CompressionLevel]::Optimal, $false)

$env:WHATS_RS_BUNDLE_ZIP = $zip
try {
    & $cargo build --release --locked
    if ($LASTEXITCODE -ne 0) { throw 'cargo build failed' }
} finally {
    Remove-Item Env:\WHATS_RS_BUNDLE_ZIP -ErrorAction SilentlyContinue
}

if (Test-Path dist) { Remove-Item -Recurse -Force dist }
New-Item -ItemType Directory -Force dist | Out-Null
Copy-Item 'target\release\dak.exe' 'dist\whats-rs.exe'
$hash = (Get-FileHash 'dist\whats-rs.exe' -Algorithm SHA256).Hash.ToLowerInvariant()
$checksum = Join-Path (Get-Location) 'dist\whats-rs.exe.sha256'
[System.IO.File]::WriteAllText($checksum, "$hash  whats-rs.exe`n", [System.Text.Encoding]::ASCII)
$mb = (Get-Item 'dist\whats-rs.exe').Length / 1MB
'Built dist\whats-rs.exe ({0:N1} MB)' -f $mb
'Wrote dist\whats-rs.exe.sha256 ({0})' -f $hash
