# Build the Windows release: a portable zip with work-chat.exe. See
# docs/RELEASING.md.
#
#   pwsh scripts/release-windows.ps1
#   -> target/release-windows/WorkChat-<version>-windows-x64.zip (and .sha256)
#      target/release-windows/WorkChat-<version>-windows-x64.exe (for the updater)
#
# The C runtime is linked statically, so the exe needs no Visual C++
# Redistributable. Calls need the WebView2 runtime, which Windows 10 and 11
# ship.
$ErrorActionPreference = 'Stop'
Set-Location (Join-Path $PSScriptRoot '..')

$version = ((cargo metadata --locked --no-deps --format-version 1 | ConvertFrom-Json).packages |
    Where-Object name -eq 'work-chat').version
if (-not $version) { throw 'no version for work-chat in cargo metadata' }

$env:CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUSTFLAGS = '-C target-feature=+crt-static'
cargo build --locked --release -p work-chat --target x86_64-pc-windows-msvc
if ($LASTEXITCODE) { throw "cargo build failed ($LASTEXITCODE)" }

$exe = 'target/x86_64-pc-windows-msvc/release/work-chat.exe'
# Check the static C runtime took: no VCRUNTIME*.dll among the imports.
$dumpbin = (Get-Command dumpbin -ErrorAction SilentlyContinue).Source
if (-not $dumpbin) {
    $vswhere = "${env:ProgramFiles(x86)}\Microsoft Visual Studio\Installer\vswhere.exe"
    $dumpbin = & $vswhere -latest -find 'VC\Tools\MSVC\**\bin\Hostx64\x64\dumpbin.exe' | Select-Object -First 1
}
if (-not $dumpbin) { throw 'dumpbin not found (Visual Studio C++ build tools)' }
$imports = & $dumpbin /nologo /dependents $exe
$imports | Write-Host
if ($imports -match 'VCRUNTIME|MSVCP|api-ms-win-crt') { throw 'work-chat.exe still imports the C runtime' }

$out = 'target/release-windows'
if (Test-Path $out) { Remove-Item -Recurse -Force $out }
$name = "WorkChat-$version-windows-x64"
$stage = Join-Path $out $name
New-Item -ItemType Directory -Force $stage | Out-Null
Copy-Item $exe (Join-Path $stage 'work-chat.exe')

$zip = Join-Path $out "$name.zip"
Compress-Archive -Path $stage -DestinationPath $zip
Remove-Item -Recurse -Force $stage

# For the app's updater (crates/core/src/update.rs): the bare exe, which the
# release workflow signs and lists in latest.json.
Copy-Item $exe (Join-Path $out "$name.exe")

$hash = (Get-FileHash -Algorithm SHA256 $zip).Hash.ToLower()
# Two spaces and LF, as sha256sum writes it, so `sha256sum -c` reads it.
[IO.File]::WriteAllText("$zip.sha256", "$hash  $name.zip`n")
Get-ChildItem $out
