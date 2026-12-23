@echo off
setlocal
cd /d "%~dp0"

set "INSTALL_DIR=%LOCALAPPDATA%\ExoSwitch"
set "INSTALLED_EXE=%INSTALL_DIR%\exo-switch.exe"
set "INSTALLED_ICO=%INSTALL_DIR%\icon.ico"

echo Stopping any running Exo Switch or old proxy on port 8791...
taskkill /F /IM exo-switch-ui.exe >nul 2>&1
taskkill /F /IM exo-switch.exe >nul 2>&1
powershell.exe -NoProfile -Command "Get-NetTCPConnection -LocalPort 8791 -State Listen -ErrorAction SilentlyContinue | Select-Object -ExpandProperty OwningProcess -Unique | ForEach-Object { Stop-Process -Id $_ -Force -ErrorAction SilentlyContinue }" >nul 2>&1

echo Building Exo Switch backend (Rust Release - LTO Optimized)...
cargo build --release --locked
if errorlevel 1 goto build_failed

echo Building Exo Switch window (Tauri)...
cargo build --release --locked --manifest-path src-tauri\Cargo.toml --target-dir src-tauri\target
if errorlevel 1 goto build_failed

echo.
echo Updating installed Exo Switch in place (%INSTALL_DIR%)...
if not exist "%INSTALL_DIR%" mkdir "%INSTALL_DIR%"
copy /Y "%~dp0target\release\exo-switch.exe" "%INSTALLED_EXE%" >nul
if errorlevel 1 goto install_failed
copy /Y "%~dp0src-tauri\target\release\exo-switch-ui.exe" "%INSTALL_DIR%\exo-switch-ui.exe" >nul
if errorlevel 1 goto install_failed
if exist "%~dp0assets\icon.ico" copy /Y "%~dp0assets\icon.ico" "%INSTALLED_ICO%" >nul

rem If an existing Desktop/Start Menu shortcut or taskbar pin pointed to an older exo-switch.exe, update it in place too
powershell.exe -NoProfile -ExecutionPolicy Bypass -Command ^
  "$ws = New-Object -ComObject WScript.Shell; " ^
  "$newExe = '%INSTALLED_EXE%'; " ^
  "$desktopLnk = Join-Path ([Environment]::GetFolderPath('Desktop')) 'Exo Switch.lnk'; " ^
  "$startLnk = Join-Path ([Environment]::GetFolderPath('Programs')) 'Exo Switch.lnk'; " ^
  "$seen = @(); " ^
  "foreach ($lnk in @($desktopLnk, $startLnk)) { " ^
  "  if (Test-Path -LiteralPath $lnk) { " ^
  "    try { " ^
  "      $oldTarget = $ws.CreateShortcut($lnk).TargetPath; " ^
  "      if ($oldTarget -and ($oldTarget -ne $newExe) -and ($seen -notcontains $oldTarget) -and (Test-Path -LiteralPath $oldTarget) -and ($oldTarget -like '*exo-switch.exe')) { " ^
  "        Copy-Item -LiteralPath $newExe -Destination $oldTarget -Force -ErrorAction SilentlyContinue; " ^
  "        $seen += $oldTarget; " ^
  "        Write-Host ('Updated previous binary in place: ' + $oldTarget); " ^
  "      } " ^
  "    } catch {} " ^
  "  } " ^
  "}"

echo Refreshing Desktop and Start Menu shortcuts...
call "%~dp0install-shortcuts.bat" --quiet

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
echo Could not copy the new files to %INSTALL_DIR%. Close Exo Switch and run this again.
pause
exit /b 1
