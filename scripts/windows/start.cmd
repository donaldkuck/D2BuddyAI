@echo off
setlocal
cd /d "%~dp0" || exit /b 1
set "D2BUDDY_OVERLAY="
if "%D2BUDDY_NO_OVERLAY%"=="1" goto run
if exist "d2-overlay.exe" (
    set "D2BUDDY_OVERLAY=%CD%\d2-overlay.exe"
) else (
    echo Missing d2-overlay.exe. Continuing in console mode.
)
:run
".\d2buddy-ai.exe" --watch-dota
if not errorlevel 1 exit /b 0
pause
exit /b 1
