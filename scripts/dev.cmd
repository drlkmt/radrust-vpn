@echo off
setlocal
rem Bypass only for this child Windows PowerShell process; does not change machine policy.
powershell.exe -NoProfile -ExecutionPolicy Bypass -File "%~dp0dev.ps1" %*
exit /b %ERRORLEVEL%
