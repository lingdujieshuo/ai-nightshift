# Windows 本地打包。用法（在项目根目录）：
#   powershell -ExecutionPolicy Bypass -File scripts\build-windows.ps1
$ErrorActionPreference = "Stop"
Set-Location (Join-Path $PSScriptRoot "..")
npm install
npx tauri build
Write-Host ""
Write-Host "打包完成：src-tauri\target\release\bundle\nsis\" -ForegroundColor Green
