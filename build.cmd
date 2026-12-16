@echo off
rem Release build with GPU (CUDA) speech recognition.
rem whisper.cpp's CUDA part needs Ninja + the MSVC environment (VS Build Tools has no CUDA MSBuild integration).
setlocal
set "VSDIR=C:\Program Files (x86)\Microsoft Visual Studio\2022\BuildTools"
call "%VSDIR%\VC\Auxiliary\Build\vcvars64.bat" >nul || exit /b 1
set "PATH=%VSDIR%\Common7\IDE\CommonExtensions\Microsoft\CMake\Ninja;%USERPROFILE%\.cargo\bin;%PATH%"
set "CMAKE_GENERATOR=Ninja"
set "CUDA_PATH=C:\Program Files\NVIDIA GPU Computing Toolkit\CUDA\v11.8"
set "CMAKE_CUDA_ARCHITECTURES=89"
cd /d "%~dp0"
rem "build.cmd test -p bj-voice" runs tests with the same environment (and reuses the build).
if /i "%~1"=="test" (
  shift
  cargo test --release %2 %3 %4 %5 %6 %7 %8 %9
) else (
  cargo build --release %*
)
