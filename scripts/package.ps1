# Build a release and pack it as dist/VISOR-<version>.zip.
#
# Windows PowerShell 5.1 compatible. Run from anywhere:
#   powershell -ExecutionPolicy Bypass -File scripts/package.ps1
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
Set-Location $root

$version = (Select-String -Path Cargo.toml -Pattern '^version\s*=\s*"([^"]+)"' |
    Select-Object -First 1).Matches[0].Groups[1].Value

cargo build --release
if ($LASTEXITCODE -ne 0) { throw "cargo build --release failed" }

$exe = Join-Path $root 'target\release\visor.exe'
# build.rs only warns when windres is missing; a release without its icon
# and version is not one to ship.
$info = (Get-Item $exe).VersionInfo
if ($info.ProductName -ne 'VISOR' -or $info.ProductVersion -ne $version) {
    throw "visor.exe has no version resource (is windres on PATH?)"
}

$name = "VISOR-$version"
$dist = Join-Path $root 'dist'
$stage = Join-Path $dist $name
if (Test-Path $stage) { Remove-Item -Recurse -Force $stage }
New-Item -ItemType Directory -Force $stage | Out-Null

Copy-Item $exe $stage
New-Item -ItemType File -Path (Join-Path $stage 'visor.portable') | Out-Null
Copy-Item README.md, LICENSE, LICENSE-JPEG-XL $stage
# The person model is built into the exe; its licence travels with it.
Copy-Item models\LICENSE-YOLOX $stage

$zip = Join-Path $dist "$name.zip"
if (Test-Path $zip) { Remove-Item -Force $zip }
Compress-Archive -Path (Join-Path $stage '*') -DestinationPath $zip
Write-Host "Packed $zip"
