@echo off
setlocal
cd /d "%~dp0" || exit /b 1
set "D2BUDDY_OVERLAY="
set "APP=%CD%\target\debug\d2buddy-ai.exe"
if exist "%APP%" goto panel
cargo build --locked -p d2buddy-app
if errorlevel 1 goto failed
:panel
if "%D2BUDDY_NO_OVERLAY%"=="1" goto run
call scripts\build-overlay.cmd
if errorlevel 1 (
    echo Overlay unavailable. Continuing in console mode.
    goto run
)
set "D2BUDDY_OVERLAY=%CD%\target\d2-overlay.exe"
:run
"%APP%" --watch-dota
if not errorlevel 1 exit /b 0
:failed
pause
exit /b 1
