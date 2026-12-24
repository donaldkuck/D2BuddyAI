@echo off
setlocal
cd /d "%~dp0.." || exit /b 1
if not exist target mkdir target
set "CSC=%SystemRoot%\Microsoft.NET\Framework64\v4.0.30319\csc.exe"
if not exist "%CSC%" set "CSC=%SystemRoot%\Microsoft.NET\Framework\v4.0.30319\csc.exe"
"%CSC%" /nologo /codepage:65001 /target:winexe /optimize+ /r:System.Windows.Forms.dll /r:System.Drawing.dll /r:System.Web.Extensions.dll /out:target\d2-overlay.exe scripts\Overlay.cs
exit /b %errorlevel%
