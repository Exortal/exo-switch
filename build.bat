@echo off
setlocal DisableDelayedExpansion
cd /d "%~dp0"

set "INSTALL_DIR=%LOCALAPPDATA%\ExoSwitch"
set "INSTALLED_EXE=%INSTALL_DIR%\exo-switch.exe"

echo Close your installed Exo Switch window and quit its tray before installing.
echo Building Exo Switch backend and Tauri window...
powershell.exe -NoProfile -ExecutionPolicy Bypass -Command ^
  ". .\scripts\release-env.ps1; cargo build --release --locked --target-dir target; " ^
  "if ($LASTEXITCODE) { exit $LASTEXITCODE }; " ^
  "cargo build --release --locked --manifest-path src-tauri\Cargo.toml --target-dir src-tauri\target; exit $LASTEXITCODE"
if errorlevel 1 goto build_failed

echo.
echo Updating installed Exo Switch in place at "%INSTALL_DIR%"...
powershell.exe -NoProfile -NonInteractive -ExecutionPolicy Bypass -File "%~dp0scripts\install-build.ps1"
if errorlevel 1 goto install_failed

echo Refreshing Desktop and Start Menu shortcuts...
call install-shortcuts.bat --quiet
if errorlevel 1 goto install_failed

echo Launching updated Exo Switch...
start "" "%INSTALLED_EXE%"
endlocal
exit /b 0

:build_failed
echo.
echo Build failed. Make sure Rust is installed: https://rustup.rs
pause
exit /b 1

:install_failed
echo.
echo Could not copy the new files to "%INSTALL_DIR%". Close Exo Switch and run this again.
pause
exit /b 1
