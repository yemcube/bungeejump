# cmake-rs replaces CMake's MSVC Release flags without /O2, leaving whisper.cpp unoptimised.
# Restore them (this file is read during project(), after cmake-rs's -D values).
set(CMAKE_C_FLAGS_RELEASE "-nologo -MD -Brepro -W0 /O2 /Ob2 /DNDEBUG" CACHE STRING "" FORCE)
set(CMAKE_CXX_FLAGS_RELEASE "-nologo -MD -Brepro -W0 /O2 /Ob2 /DNDEBUG /utf-8" CACHE STRING "" FORCE)
# CUDA build (bj-voice "cuda" feature): this PC's RTX 4060 Ti is sm_89; build only that.
set(CMAKE_CUDA_ARCHITECTURES 89 CACHE STRING "" FORCE)
set(CMAKE_CUDA_FLAGS_RELEASE "-Xcompiler=\"-MD -O2 -Ob2\" -O3 -DNDEBUG" CACHE STRING "" FORCE)
