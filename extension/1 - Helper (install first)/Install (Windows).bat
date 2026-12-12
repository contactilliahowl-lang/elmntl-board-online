@echo off
title ELMNTL Grab - helper installer
cd /d "%~dp0"

where py >nul 2>nul
if %errorlevel%==0 (
    py -3 install.py %*
    goto end
)
where python >nul 2>nul
if %errorlevel%==0 (
    python install.py %*
    goto end
)

echo.
echo Python is not installed.
echo Install it with:   winget install Python.Python.3.13
echo (or from python.org - tick "Add python.exe to PATH"), then run this file again.

:end
echo.
pause
