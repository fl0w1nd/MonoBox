@echo off
rem Double-click to start codex app-server (normal user, not "Run as administrator").
powershell.exe -NoProfile -ExecutionPolicy Bypass -File "%~dp0start-app-server.ps1" %*
if errorlevel 1 pause
