rem Included by updater.rs after a verified download. Paths are assigned by
rem the caller with delayed expansion off. Never terminate processes by name.
set "UI=%DIR%\exo-switch-ui.exe"
set "NEW_EXE="
set "NEW_UI="
set "EXTDIR=%STAGED%.unpack"
set "SAVED=%SWAP%.old"
set "INCOMING=%SWAP%.incoming"
set "UI_WAS_UP=0"
for /L %%i in (1,1,24) do (
    "%SystemRoot%\System32\tasklist.exe" /FI "PID eq %OWNER%" /NH /FO CSV 2>NUL | findstr /C:",\"%OWNER%\"," >NUL
    if errorlevel 1 goto swap
    ping -n 2 -w 250 127.0.0.1 >NUL
)
goto cleanup

:swap
if "%KIND%"=="installer" (
    "%STAGED%" /VERYSILENT /SUPPRESSMSGBOXES /NORESTART /DIR="%DIR%"
    goto restart
)
if "%KIND%"=="standalone" (
    for /L %%r in (1,1,10) do (
        move /Y "%STAGED%" "%TARGET%" >NUL 2>&1 && goto restart
        ping -n 2 -w 300 127.0.0.1 >NUL
    )
    goto restart
)

rem The directory belongs only to this staged ZIP. Never reuse an existing one.
mkdir "%EXTDIR%" >NUL 2>&1 || goto restart
if exist "%SystemRoot%\System32\tar.exe" (
    "%SystemRoot%\System32\tar.exe" -xf "%STAGED%" -C "%EXTDIR%" >NUL 2>&1
) else (
    "%SystemRoot%\System32\WindowsPowerShell\v1.0\powershell.exe" -NoProfile -NonInteractive -WindowStyle Hidden -Command "$ErrorActionPreference='Stop'; Expand-Archive -LiteralPath $env:STAGED -DestinationPath $env:EXTDIR" >NUL 2>&1
)
if errorlevel 1 goto finish
for /R "%EXTDIR%" %%F in (exo-switch.exe) do if exist "%%~fF" set "NEW_EXE=%%~fF"
for /R "%EXTDIR%" %%F in (exo-switch-ui.exe) do if exist "%%~fF" set "NEW_UI=%%~fF"
if not defined NEW_EXE goto finish

rem Stage both on the destination volume before replacing either. The shell
rem sees the local update marker and exits itself. A locked file aborts the swap.
copy /Y "%NEW_EXE%" "%TARGET%.%INCOMING%" >NUL 2>&1 || goto finish
if defined NEW_UI (
    copy /Y "%NEW_UI%" "%UI%.%INCOMING%" >NUL 2>&1 || goto finish
)
for /L %%r in (1,1,10) do (
    move /Y "%TARGET%" "%TARGET%.%SAVED%" >NUL 2>&1 && goto kept_exe
    ping -n 2 -w 300 127.0.0.1 >NUL
)
goto finish

:kept_exe
if not defined NEW_UI goto place
if not exist "%UI%" goto place
for /L %%r in (1,1,10) do (
    move /Y "%UI%" "%UI%.%SAVED%" >NUL 2>&1 && goto place
    ping -n 2 -w 300 127.0.0.1 >NUL
)
goto undo

:place
move /Y "%TARGET%.%INCOMING%" "%TARGET%" >NUL 2>&1 || goto undo
if not defined NEW_UI goto installed
move /Y "%UI%.%INCOMING%" "%UI%" >NUL 2>&1 || goto undo
:installed
del /F /Q "%TARGET%.%SAVED%" "%UI%.%SAVED%" >NUL 2>&1
goto finish

:undo
if exist "%TARGET%.%SAVED%" move /Y "%TARGET%.%SAVED%" "%TARGET%" >NUL 2>&1
if exist "%UI%.%SAVED%" move /Y "%UI%.%SAVED%" "%UI%" >NUL 2>&1
:finish
del /F /Q "%TARGET%.%INCOMING%" "%UI%.%INCOMING%" >NUL 2>&1
rmdir /S /Q "%EXTDIR%" >NUL 2>&1

:restart
if exist "%MARKER%.reopen" set "UI_WAS_UP=1"
del /F /Q "%MARKER%" "%MARKER%.reopen" >NUL 2>&1
if exist "%TARGET%" start "" "%TARGET%" %LAUNCH_ARGS%
if defined LAUNCH_ARGS if "%UI_WAS_UP%"=="1" if exist "%UI%" start "" "%UI%"
:cleanup
del /F /Q "%STAGED%" "%MARKER%" "%MARKER%.reopen" >NUL 2>&1
del /F /Q "%~f0" >NUL 2>&1
