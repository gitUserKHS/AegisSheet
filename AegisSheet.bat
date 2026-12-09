@echo off
setlocal
set "aegis_exe=%~dp0aegis_gui.exe"
if not exist "%aegis_exe%" set "aegis_exe=%~dp0target\release\aegis-gui.exe"
if not exist "%aegis_exe%" set "aegis_exe=%~dp0build\aegis_gui.exe"
if not exist "%aegis_exe%" set "aegis_exe=%~dp0build\visual-studio\aegis_gui.exe"
if not exist "%aegis_exe%" (
    echo Build AegisSheet with "cargo build --release -p aegis-gui" before launching it.
    exit /b 1
)
start "" "%aegis_exe%" %*
