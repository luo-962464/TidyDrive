@echo off
setlocal
set "ROOT=%~dp0.."
set "CSC=%SystemRoot%\Microsoft.NET\Framework64\v4.0.30319\csc.exe"
if not exist "%CSC%" set "CSC=%SystemRoot%\Microsoft.NET\Framework\v4.0.30319\csc.exe"
if not exist "%CSC%" (
    echo [TidyDrive] .NET Framework csc.exe not found on this machine.
    exit /b 1
)
"%CSC%" /nologo /target:winexe /optimize+ /utf8output ^
  "/win32icon:%ROOT%\src\disk_cleaner\ui\app_icon.ico" ^
  "/out:%ROOT%\TidyDrive.exe" ^
  /reference:System.Windows.Forms.dll ^
  "%~dp0TidyDriveLauncher.cs"
exit /b %errorlevel%
