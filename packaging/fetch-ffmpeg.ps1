# Puts the FFmpeg programs that ship inside whats-rs.exe in target\ffmpeg.
# An LGPL build with shared libraries, pinned by hash. BtbN keeps the last build
# of each month for two years, so the address stays valid.
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
Set-Location "$PSScriptRoot\.."

$tag = 'autobuild-2026-11-30-12-45'
$name = 'ffmpeg-n8.1.3-1018-g945159fc5b-win64-lgpl-shared-8.1'
$sha256 = 'ee25bbe9f737686b2184ff119cada3f3db3371e73d9a5839c63feaee84537d4e'
$out = 'target\ffmpeg'
if ((Test-Path "$out\source.txt") -and (Get-Content "$out\source.txt" -Raw).Trim() -eq $sha256) { return }

New-Item -ItemType Directory -Force target | Out-Null
$zip = Join-Path (Get-Location) 'target\ffmpeg.zip'
if (!(Test-Path $zip) -or (Get-FileHash $zip -Algorithm SHA256).Hash -ne $sha256) {
    Invoke-WebRequest "https://github.com/BtbN/FFmpeg-Builds/releases/download/$tag/$name.zip" -OutFile $zip
    if ((Get-FileHash $zip -Algorithm SHA256).Hash -ne $sha256) { Remove-Item $zip; throw 'The FFmpeg download does not have the expected hash' }
}
foreach ($dir in $out, 'target\ffmpeg-unpacked') { if (Test-Path $dir) { Remove-Item -Recurse -Force $dir } }
Add-Type -AssemblyName System.IO.Compression.FileSystem
[System.IO.Compression.ZipFile]::ExtractToDirectory($zip, (Join-Path (Get-Location) 'target\ffmpeg-unpacked'))
New-Item -ItemType Directory -Force $out | Out-Null
Get-ChildItem "target\ffmpeg-unpacked\$name\bin" | Where-Object { $_.Name -ne 'ffprobe.exe' } | Copy-Item -Destination $out
Copy-Item "target\ffmpeg-unpacked\$name\LICENSE.txt" "$out\LICENSE.txt"
Remove-Item -Recurse -Force 'target\ffmpeg-unpacked'
Set-Content "$out\source.txt" $sha256
