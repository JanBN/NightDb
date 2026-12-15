@echo off
rem Builds (debug) and runs nightdb-app
rem Usage: build_and_run.bat [nopause]
setlocal
set "NOPAUSE="
for %%a in (%*) do (
    if /i "%%a"=="nopause" set "NOPAUSE=1"
)
cd /d "%~dp0"
set "PATH=%USERPROFILE%\.cargo\bin;%PATH%"

where cargo >nul 2>nul
if errorlevel 1 (
    echo ERROR: Rust ^(cargo^) not found. Install it from https://rustup.rs
    goto :fail
)

cargo run -p nightdb-app
if errorlevel 1 goto :fail

exit /b 0

:fail
echo.
echo BUILD OR RUN FAILED
if not defined NOPAUSE pause
exit /b 1
