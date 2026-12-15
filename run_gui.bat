@echo off
rem Launch the GUI: double-click this file.
cd /d "%~dp0"
if exist "target\release\pdf-filter-next-gui.exe" (
    "target\release\pdf-filter-next-gui.exe" %*
) else (
    cargo run --release --features gui --bin pdf-filter-gui -- %*
)
