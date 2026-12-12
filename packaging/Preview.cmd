@echo off
setlocal
set "TUCKPANE_TEST_ROOT="
start "" "%~dp0TuckDesk.exe" --sandbox-demo
endlocal
