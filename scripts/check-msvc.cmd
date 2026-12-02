@echo off
rem 在 MSVC 环境里跑 cargo（绕开 Git Bash 里 GNU link.exe 遮蔽 MSVC link.exe 的问题）
call "C:\Program Files (x86)\Microsoft Visual Studio\2022\BuildTools\VC\Auxiliary\Build\vcvarsall.bat" x64
cd /d "%~dp0..\src-tauri"
cargo %*
