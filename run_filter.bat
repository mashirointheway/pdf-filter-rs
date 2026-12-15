@echo off
rem Double-click to open the GUI, or select several PDFs in File Explorer
rem and drag-and-drop them all onto this file at once.
rem Each result goes into a "result" folder next to its source file.
cd /d "%~dp0"
if exist "target\release\pdf-filter-next.exe" (
    "target\release\pdf-filter-next.exe" %*
) else (
    cargo run --release --bin pdf-filter -- %*
)
echo.
pause
