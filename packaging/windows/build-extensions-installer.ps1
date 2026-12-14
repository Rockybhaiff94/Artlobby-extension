<#
.SYNOPSIS
Builds FilmCraft Extensions System binaries, repacks .fcex extensions, stages the installer payload,
and compiles the standalone Windows executable dist\installer\FilmCraft-Extensions-Setup.exe.
#>
param(
    [string]$ExtensionsVersion = "0.21.1-ext.2",
    [switch]$SkipMainBuild
)

$ErrorActionPreference = "Stop"

$Root = (Resolve-Path (Join-Path $PSScriptRoot "..\..")).Path
Set-Location $Root

$env:RUSTUP_TOOLCHAIN = "stable-x86_64-pc-windows-gnu"
$tc = "$env:USERPROFILE\.rustup\toolchains\stable-x86_64-pc-windows-gnu"
$lm = "$env:USERPROFILE\.llvm-mingw\bin"
$env:PATH = "$env:USERPROFILE\.cargo\bin;$lm;$tc\lib\rustlib\x86_64-pc-windows-gnullvm\bin;$tc\lib\rustlib\x86_64-pc-windows-gnu\bin;$env:PATH"
$env:CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER = "$tc\lib\rustlib\x86_64-pc-windows-gnu\bin\self-contained\x86_64-w64-mingw32-gcc.exe"
$env:CARGO_TARGET_X86_64_PC_WINDOWS_GNULLVM_LINKER = "$lm\x86_64-w64-mingw32-clang.exe"
$env:CARGO_NET_GIT_FETCH_WITH_CLI = "true"
$env:GIT_CONFIG_PARAMETERS = "'http.sslBackend=openssl'"
$env:CARGO_HTTP_CHECK_REVOKE = "false"
if ($env:SSL_CERT_FILE) { $env:CARGO_HTTP_CAINFO = $env:SSL_CERT_FILE }
$env:RUST_MIN_STACK = "8388608"

$libunwind = Join-Path $lm "libunwind.dll"
if (-not (Test-Path $libunwind)) {
    throw "Required runtime DLL not found: $libunwind"
}

$ReleaseDir = Join-Path $Root "target\x86_64-pc-windows-gnullvm\release"
if (-not $SkipMainBuild) {
    Write-Host "==> Building release filmcraft.exe and filmcraft-cli.exe..."
    cargo build --release --target x86_64-pc-windows-gnullvm -j 4 -p filmcraft -p filmcraft-cli
    if ($LASTEXITCODE -ne 0) { throw "Main release build failed" }
}

Copy-Item $libunwind (Join-Path $ReleaseDir "libunwind.dll") -Force

$CliExe = Join-Path $ReleaseDir "filmcraft-cli.exe"
$MainExe = Join-Path $ReleaseDir "filmcraft.exe"
if (-not (Test-Path $CliExe)) { throw "Missing $CliExe" }
if (-not (Test-Path $MainExe)) { throw "Missing $MainExe" }

Write-Host "==> Rebuilding and packing bundled .fcex extensions..."
$ExtDist = Join-Path $Root "dist\extensions"
New-Item -ItemType Directory -Force -Path $ExtDist | Out-Null

# Repack Caption Generator
Push-Location (Join-Path $Root "extensions\filmcraft-caption-generator")
cargo build --release --target x86_64-pc-windows-gnullvm
if ($LASTEXITCODE -ne 0) { Pop-Location; throw "Caption generator build failed" }
New-Item -ItemType Directory -Force -Path "bin" | Out-Null
Copy-Item "target\x86_64-pc-windows-gnullvm\release\filmcraft-caption-generator.exe" "bin\filmcraft-caption-generator.exe" -Force
Copy-Item $libunwind "bin\libunwind.dll" -Force
Pop-Location
& $CliExe ext pack (Join-Path $Root "extensions\filmcraft-caption-generator") --out (Join-Path $ExtDist "filmcraft-caption-generator-1.0.0.fcex")
if ($LASTEXITCODE -ne 0) { throw "Failed packing caption generator" }

# Repack Hello Timeline Inspector
Push-Location (Join-Path $Root "examples\hello-timeline-ext")
cargo build --release --target x86_64-pc-windows-gnullvm
if ($LASTEXITCODE -ne 0) { Pop-Location; throw "Hello timeline build failed" }
New-Item -ItemType Directory -Force -Path "bin" | Out-Null
Copy-Item "target\x86_64-pc-windows-gnullvm\release\hello-timeline-ext.exe" "bin\hello-timeline-ext.exe" -Force
Copy-Item $libunwind "bin\libunwind.dll" -Force
Pop-Location
& $CliExe ext pack (Join-Path $Root "examples\hello-timeline-ext") --out (Join-Path $ExtDist "hello-timeline-ext-1.0.0.fcex")
if ($LASTEXITCODE -ne 0) { throw "Failed packing hello timeline extension" }

Write-Host "==> Staging standalone installer payload..."
$PayloadDir = Join-Path $Root "dist\installer-payload"
if (Test-Path $PayloadDir) { Remove-Item $PayloadDir -Recurse -Force }
$RegPayload = Join-Path $PayloadDir "extensions-registry"
New-Item -ItemType Directory -Force -Path $RegPayload | Out-Null

Copy-Item $MainExe (Join-Path $PayloadDir "filmcraft.exe") -Force
Copy-Item $CliExe (Join-Path $PayloadDir "filmcraft-cli.exe") -Force
Copy-Item $libunwind (Join-Path $PayloadDir "libunwind.dll") -Force
Copy-Item (Join-Path $ExtDist "*.fcex") $RegPayload -Force
$ReleaseRegDir = Join-Path $ReleaseDir "extensions-registry"
New-Item -ItemType Directory -Force -Path $ReleaseRegDir | Out-Null
Copy-Item (Join-Path $ExtDist "*.fcex") $ReleaseRegDir -Force

Write-Host "==> Building standalone FilmCraft-Extensions-Setup.exe..."
$env:FILMCRAFT_INSTALLER_PAYLOAD_DIR = $PayloadDir
$env:FILMCRAFT_EXTENSIONS_SYSTEM_VERSION = $ExtensionsVersion

Push-Location (Join-Path $Root "installer\filmcraft-extensions-setup")
cargo build --release --target x86_64-pc-windows-gnu
if ($LASTEXITCODE -ne 0) { Pop-Location; throw "Installer build failed" }
Pop-Location

$OutDir = Join-Path $Root "dist\installer"
New-Item -ItemType Directory -Force -Path $OutDir | Out-Null
$BuiltSetup = Join-Path $Root "installer\filmcraft-extensions-setup\target\x86_64-pc-windows-gnu\release\filmcraft-extensions-setup.exe"
$FinalSetup = Join-Path $OutDir "FilmCraft-Extensions-Setup.exe"
Copy-Item $BuiltSetup $FinalSetup -Force

Write-Host "==> Built standalone installer: $FinalSetup ($((Get-Item $FinalSetup).Length) bytes)"
