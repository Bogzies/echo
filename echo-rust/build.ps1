# Builds the Rust Echo's installer.
#   .\build.ps1          "Echo Rust": a separate app to compare with the Python Echo  (dist\Echo-Rust-Setup.exe)
#   .\build.ps1 -Ship    the real Echo, an ordinary update for people who have the Python one  (dist\ship\Echo-Setup.exe)
# Needs: Rust (https://rustup.rs) with Microsoft's C++ build tools, Inno Setup 6, ffmpeg (winget install Gyan.FFmpeg).
param([switch]$Ship, [string]$TestDir = "", [string]$Ffmpeg = "", [string]$Cargo = "$env:USERPROFILE\.cargo\bin\cargo.exe")
$ErrorActionPreference = "Stop"
$root = $PSScriptRoot
$iscc = "$env:LOCALAPPDATA\Programs\Inno Setup 6\ISCC.exe"
if (-not (Test-Path $iscc)) { $iscc = "${env:ProgramFiles(x86)}\Inno Setup 6\ISCC.exe" }
if (-not (Test-Path $iscc)) { throw "Inno Setup 6 not found" }
if (-not $Ffmpeg) { $Ffmpeg = (Get-Command ffmpeg).Source }

$find = if ($Ship) { 'VERSION: &str = "(Beta [^"]+)"' } else { 'VERSION: &str = "(Rust [^"]+)"' }
$version = (Select-String -Path "$root\src\config.rs" -Pattern $find).Matches[0].Groups[1].Value
Write-Host "Building $version"
$target = "$env:USERPROFILE\.cargo\echo-target" + $(if ($Ship) { "-ship" } else { "" })   # (short: long paths break the linker)
$more = if ($TestDir) { @("--features", "shiptest") } elseif ($Ship) { @("--features", "ship") } else { @() }
Push-Location $root
try { & $Cargo build --release --target-dir $target @more; if ($LASTEXITCODE) { throw "cargo failed" } } finally { Pop-Location }

$files = Join-Path $env:TEMP $(if ($TestDir) { "echo-rust-shiptest" } elseif ($Ship) { "echo-rust-ship" } else { "echo-rust-build" })
New-Item -ItemType Directory -Force $files | Out-Null
Copy-Item "$target\release\EchoRust.exe" "$files\$(if ($TestDir) { 'EchoShipTest.exe' } elseif ($Ship) { 'Echo.exe' } else { 'EchoRust.exe' })" -Force
Copy-Item $Ffmpeg "$files\ffmpeg.exe" -Force
$out = Join-Path $root $(if ($TestDir) { "dist\test" } elseif ($Ship) { "dist\ship" } else { "dist" })
$defs = @("/Q", "/DSrcDir=$files", "/DOutDir=$out", "/DAppVersion=$version")
if ($Ship) { $defs += "/DShip" }
if ($TestDir) { $defs += "/DTestDir=$TestDir" }
& $iscc @defs "$root\installer\Echo.iss"
if ($LASTEXITCODE) { throw "Inno Setup failed" }
Write-Host "Done: $out"
