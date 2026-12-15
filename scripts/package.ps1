# Builds release binaries and puts download archives in website/downloads.
# Run from the repository root:  powershell -ExecutionPolicy Bypass -File scripts\package.ps1
# Add -Server chat.example.com to build an app that connects to that server by default
# (the HEARTH_DEFAULT_SERVER environment variable does the same).
param([string]$Server = $env:HEARTH_DEFAULT_SERVER)
$ErrorActionPreference = "Stop"
if ($Server) { $env:HEARTH_DEFAULT_SERVER = $Server; "Default server: $Server" }
else { Remove-Item Env:HEARTH_DEFAULT_SERVER -ErrorAction SilentlyContinue; "No default server: the app will ask for an address." }
$root = Split-Path -Parent $PSScriptRoot
Set-Location $root

# Opus is compiled with CMake; Visual Studio ships one.
$vsCmake = "C:\Program Files\Microsoft Visual Studio\2022\Community\Common7\IDE\CommonExtensions\Microsoft\CMake\CMake\bin"
if (-not (Get-Command cmake -ErrorAction SilentlyContinue) -and (Test-Path $vsCmake)) { $env:PATH += ";$vsCmake" }

cargo build --release --workspace
if ($LASTEXITCODE -ne 0) { throw "cargo build failed" }

$out = Join-Path $root "website\downloads"
$stage = Join-Path ([System.IO.Path]::GetTempPath()) "hearth-package"
New-Item -ItemType Directory -Force $out | Out-Null
Remove-Item -Recurse -Force $stage -ErrorAction SilentlyContinue

function New-Archive($name, $files, $readme) {
    $dir = Join-Path $stage $name
    New-Item -ItemType Directory -Force $dir | Out-Null
    foreach ($f in $files) { Copy-Item $f $dir }
    Set-Content -Path (Join-Path $dir "README.txt") -Value $readme -Encoding utf8
    $zip = Join-Path $out "$name.zip"
    Remove-Item $zip -ErrorAction SilentlyContinue
    Compress-Archive -Path (Join-Path $dir "*") -DestinationPath $zip
    "{0}  {1:N1} MB" -f $zip, ((Get-Item $zip).Length / 1MB)
}

New-Archive "Hearth-windows-x64" @("target\release\hearth.exe", "LICENSE") @"
Hearth for Windows

Run hearth.exe and create an account. Then make a space for your friends with the +
button, or join one with an invite code. To use a server you run yourself, click
"Run your own server? Connect to it" on the sign-in screen.
No installer: the app keeps its settings in %APPDATA%\Hearth.

Source code and license: MIT, see LICENSE.
"@

New-Archive "Hearth-server-windows-x64" @("target\release\hearth-server.exe", "LICENSE") @"
Hearth server for Windows

1. Open a terminal in this folder and run:
     hearth-server.exe --name "Friends"
2. Allow TCP and UDP port 7310 in Windows Firewall and forward both on your router.
3. Share your public address. Everyone creates an account, makes spaces and invites
   friends with codes; people only see the spaces they belong to.
For a server that is always on, use a Linux VPS: see install-server.sh in the
Linux download or the README.

Options: --port, --bind, --data, --name, --closed (run with --help for details).
Data (database and TLS identity) is stored in .\hearth-data by default. Back it up.
"@
