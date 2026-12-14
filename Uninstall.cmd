@echo off
setlocal
cd /d "%~dp0"
powershell.exe -NoProfile -ExecutionPolicy Bypass -File "%~dp0scripts\setup.ps1" uninstall
if errorlevel 1 (
  pause
  exit /b 1
)
