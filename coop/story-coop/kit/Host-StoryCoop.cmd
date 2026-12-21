@echo off
title GTA VI Story Co-op - HOST
powershell -NoProfile -ExecutionPolicy Bypass -File "%~dp0Host-StoryCoop.ps1"
if errorlevel 1 pause
