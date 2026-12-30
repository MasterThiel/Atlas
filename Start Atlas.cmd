@echo off
setlocal
cd /d "%~dp0"
where py >nul 2>&1
if errorlevel 1 (
  python -B atlas.py --desktop
) else (
  py -3 -B atlas.py --desktop
)
if errorlevel 1 pause
