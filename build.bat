@echo off
rem Builds the release version and puts it into dist\NightDB.exe
rem Usage: build.bat [patch^|minor^|major^|nobump] [nopause]
rem The version in Cargo.toml is raised first (patch by default) and put back if the build fails.
setlocal
set "BUMP=patch"
set "NOPAUSE="
for %%a in (%*) do (
    if /i "%%a"=="nopause" (set "NOPAUSE=1") else set "BUMP=%%a"
)
cd /d "%~dp0"
set "PATH=%USERPROFILE%\.cargo\bin;%PATH%"

where cargo >nul 2>nul
if errorlevel 1 (
    echo ERROR: Rust ^(cargo^) not found. Install it from https://rustup.rs
    goto :fail
)

copy /y Cargo.toml "%TEMP%\nightdb-Cargo.toml.bak" >nul
if exist Cargo.lock copy /y Cargo.lock "%TEMP%\nightdb-Cargo.lock.bak" >nul
powershell -NoProfile -ExecutionPolicy Bypass -File tools\bump-version.ps1 %BUMP%
if errorlevel 1 goto :fail

cargo build --release -p nightdb-app
if errorlevel 1 goto :restore

if not exist dist mkdir dist
copy /y target\release\nightdb-app.exe dist\NightDB.exe >nul
if errorlevel 1 (
    echo ERROR: could not overwrite dist\NightDB.exe - close the running NightDB and try again.
    goto :restore
)

echo.
echo DONE: %~dp0dist\NightDB.exe
if not defined NOPAUSE pause
exit /b 0

:restore
copy /y "%TEMP%\nightdb-Cargo.toml.bak" Cargo.toml >nul
if exist "%TEMP%\nightdb-Cargo.lock.bak" copy /y "%TEMP%\nightdb-Cargo.lock.bak" Cargo.lock >nul

:fail
echo.
echo BUILD FAILED
if not defined NOPAUSE pause
exit /b 1
