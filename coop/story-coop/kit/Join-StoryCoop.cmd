@echo off
title GTA VI Story Co-op - JOIN
powershell -NoProfile -ExecutionPolicy Bypass -File "%~dp0Join-StoryCoop.ps1"
if errorlevel 1 pause
