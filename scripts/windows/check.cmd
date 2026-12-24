@echo off
setlocal
cd /d "%~dp0" || exit /b 1
".\d2buddy-ai.exe" --check-gsi
pause
