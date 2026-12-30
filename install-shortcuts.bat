@echo off
setlocal DisableDelayedExpansion
cd /d "%~dp0"

rem A portable copy takes precedence even if another copy is installed.
set "EXE_PATH=%~dp0exo-switch.exe"
if not exist "%EXE_PATH%" set "EXE_PATH=%LOCALAPPDATA%\ExoSwitch\exo-switch.exe"
if not exist "%EXE_PATH%" set "EXE_PATH=%~dp0target\release\exo-switch.exe"
if not exist "%EXE_PATH%" (
    echo Exo Switch was not found. Extract the complete portable package or run build.bat.
    if "%~1"=="" pause
    exit /b 1
)
for %%F in ("%EXE_PATH%") do set "WORK_DIR=%%~dpF"
set "ICON_PATH=%WORK_DIR%icon.ico"
if not exist "%ICON_PATH%" set "ICON_PATH=%~dp0assets\icon.ico"
if not exist "%ICON_PATH%" set "ICON_PATH=%EXE_PATH%"

if /i "%~1"=="--dry-run" (
    echo "%EXE_PATH%"
    exit /b 0
)

powershell.exe -NoProfile -NonInteractive -Command ^
  "$ErrorActionPreference = 'Stop'; $ws = New-Object -ComObject WScript.Shell; " ^
  "foreach ($folder in 'Desktop', 'Programs') { " ^
  "  $path = Join-Path ([Environment]::GetFolderPath($folder)) 'Exo Switch.lnk'; " ^
  "  $sc = $ws.CreateShortcut($path); " ^
  "  $sc.TargetPath = $env:EXE_PATH; " ^
  "  $sc.WorkingDirectory = $env:WORK_DIR; " ^
  "  $sc.IconLocation = $env:ICON_PATH + ',0'; " ^
  "  $sc.Description = 'Exo Switch - local AI proxy'; " ^
  "  $sc.Save(); " ^
  "} " ^
  "Write-Host ('Shortcuts updated to ' + $env:EXE_PATH)"
set "RESULT=%ERRORLEVEL%"
if /i not "%~1"=="--quiet" pause
exit /b %RESULT%
