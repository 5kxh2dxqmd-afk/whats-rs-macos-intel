$ErrorActionPreference = 'Stop'
Set-Location "$PSScriptRoot\.."
$stage = 'target\windows-package'
if (Test-Path $stage) { Remove-Item -Recurse -Force $stage }
New-Item -Type Directory -Force "$stage\app\runtime",dist | Out-Null
Copy-Item target\release\dak.exe,LICENSE "$stage\app"
Copy-Item (Get-Command node.exe).Source "$stage\app\runtime"
Copy-Item -Recurse bridge\dist "$stage\app\bridge"
Copy-Item packaging\install.cmd $stage
Compress-Archive "$stage\*" dist\Dak-Windows-x64.zip -Force
