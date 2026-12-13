@echo off
rem Run the desktop app on Windows with the right C++ environment.
rem
rem Two things every `cargo tauri dev` on this machine needs and a plain
rem Git Bash / PowerShell prompt does not provide:
rem
rem 1. The MSVC environment from vcvars64.bat. Without it, cc-rs compiles
rem    ring's C sources and cl.exe cannot even find stddef.h (C1083).
rem 2. CARGO_PROFILE_DEV_DEBUG=0. With dev debug info on, cc-rs adds /Z7 and
rem    cl.exe fails with D8050 ("failed to put command line into debug
rem    records") inside a cargo build's environment. Turning it off for dev
rem    builds only is enough; release builds already carry no debug info.
rem 3. A WebView2 user-data folder that is actually writable. On this machine the
rem    default one under %LOCALAPPDATA% fails (E_UNEXPECTED / 0x800700AA) and
rem    WebView2 then never starts, so no window appears at all. The app picks a
rem    fallback itself, but pinning it to the workspace keeps dev runs predictable.
setlocal

if not defined WEBVIEW2_USER_DATA_FOLDER set "WEBVIEW2_USER_DATA_FOLDER=%~dp0..\target\webview2"
if not exist "%WEBVIEW2_USER_DATA_FOLDER%" mkdir "%WEBVIEW2_USER_DATA_FOLDER%" >nul 2>&1

set "VSWHERE=%ProgramFiles(x86)%\Microsoft Visual Studio\Installer\vswhere.exe"
if not exist "%VSWHERE%" (
  echo Could not find vswhere.exe - install the Visual Studio C++ build tools first.
  exit /b 1
)

for /f "usebackq tokens=*" %%i in (`"%VSWHERE%" -latest -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath`) do set "VSPATH=%%i"
if not defined VSPATH (
  echo No Visual Studio installation with the C++ toolset was found.
  exit /b 1
)

call "%VSPATH%\VC\Auxiliary\Build\vcvars64.bat" >nul
if errorlevel 1 (
  echo vcvars64.bat failed.
  exit /b 1
)

set CARGO_PROFILE_DEV_DEBUG=0

cd /d "%~dp0.."
cargo tauri dev %*
