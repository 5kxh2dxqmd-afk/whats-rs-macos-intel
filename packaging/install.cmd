@echo off
setlocal
set "dest=%LOCALAPPDATA%\Programs\Dak"
if defined DAK_TEST_ROOT set "dest=%DAK_TEST_ROOT%\Dak"
if not exist "%dest%" mkdir "%dest%" || exit /b 1
robocopy "%~dp0app" "%dest%" /E /R:1 /W:1 >nul
if errorlevel 8 (
  echo Close Dak and try installing again.
  exit /b 1
)
if defined DAK_TEST_ROOT exit /b 0
powershell.exe -NoProfile -Command "$ErrorActionPreference='Stop'; $link=(New-Object -ComObject WScript.Shell).CreateShortcut((Join-Path ([Environment]::GetFolderPath('Programs')) 'Dak.lnk')); $link.TargetPath=Join-Path $env:dest 'dak.exe'; $link.Save()"
if errorlevel 1 exit /b 1
start "" "%dest%\dak.exe"
