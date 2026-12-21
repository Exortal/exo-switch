@echo off
setlocal
cd /d "%~dp0"

set "INSTALL_DIR=%LOCALAPPDATA%\ExoSwitch"
if exist "%INSTALL_DIR%\exo-switch.exe" (
    set "EXE_PATH=%INSTALL_DIR%\exo-switch.exe"
    set "WORK_DIR=%INSTALL_DIR%"
    if exist "%INSTALL_DIR%\icon.ico" (
        set "ICON_PATH=%INSTALL_DIR%\icon.ico"
    ) else (
        set "ICON_PATH=%~dp0assets\icon.ico"
    )
) else (
    set "EXE_PATH=%~dp0target\release\exo-switch.exe"
    set "WORK_DIR=%~dp0target\release"
    set "ICON_PATH=%~dp0assets\icon.ico"
)

if not exist "%EXE_PATH%" (
    echo exo-switch.exe not found at "%EXE_PATH%". Run build.bat first.
    if /i not "%~1"=="--quiet" pause
    exit /b 1
)

powershell.exe -NoProfile -ExecutionPolicy Bypass -Command ^
  "$ws = New-Object -ComObject WScript.Shell; " ^
  "$exe = '%EXE_PATH%'; $wd = '%WORK_DIR%'; $ico = '%ICON_PATH%'; " ^
  "$desktop = [Environment]::GetFolderPath('Desktop'); " ^
  "$startMenu = Join-Path ([Environment]::GetFolderPath('Programs')) 'Exo Switch.lnk'; " ^
  "foreach ($lnkPath in @((Join-Path $desktop 'Exo Switch.lnk'), $startMenu)) { " ^
  "  $sc = $ws.CreateShortcut($lnkPath); " ^
  "  $sc.TargetPath = $exe; " ^
  "  $sc.WorkingDirectory = $wd; " ^
  "  if (Test-Path -LiteralPath $ico) { $sc.IconLocation = ($ico + ',0'); } " ^
  "  $sc.Description = 'Exo Switch — Codex Switcher & Local AI Proxy'; " ^
  "  $sc.Save(); " ^
  "} " ^
  "Write-Host ('Shortcuts updated to ' + $exe)"

if /i not "%~1"=="--quiet" pause
endlocal
