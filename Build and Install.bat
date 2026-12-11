@echo off
title ELMNTL Board - build portable zip
echo Building the portable ELMNTL Board zip for teammates. This window will tell you when it is done.
powershell -NoProfile -ExecutionPolicy Bypass -File "%~dp0scripts\build-portable.ps1"
if errorlevel 1 (
  echo.
  echo Something went wrong - scroll up to see the error, or send a screenshot.
)
pause
